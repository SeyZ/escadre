//! Fakes for tests (feature `testing`, M6 spec §10): [`FakeAccount`], an in-memory account with
//! the verified semantics of the Claude API, and [`serve`], an HTTP/1.1 server in front of one
//! or more of them on `127.0.0.1`. No test ever reaches the real API.

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use escadre_provider::Result;
use escadre_provider::http::{HttpRequest, HttpResponse, HttpTransport, Method};
use serde_json::{Map, Value, json};

use crate::{AGENTS_BETA, ANTHROPIC_VERSION, normalize_url};

const NOW: &str = "2026-11-10T09:00:00Z";
/// The built-in tools of `agent_toolset_20260401`, as resolved responses list them.
const BUILT_INS: [&str; 8] = [
    "bash",
    "edit",
    "read",
    "write",
    "glob",
    "grep",
    "web_fetch",
    "web_search",
];
/// The permission policies a tool can have.
const POLICIES: [&str; 3] = ["always_allow", "always_ask", "auto"];
/// The members of an agent object a create or an update can set (M6 spec §12).
const MEMBERS: [&str; 10] = [
    "name",
    "model",
    "system",
    "description",
    "tools",
    "mcp_servers",
    "skills",
    "metadata",
    "multiagent",
    "execution_identity",
];
/// Anthropic's pre-built skills, which every account lists and any agent can reference.
const PREBUILT: [&str; 4] = ["xlsx", "pptx", "docx", "pdf"];
/// A skill's files total less than this many bytes (M6 spec §5.4).
const SKILL_BYTES: usize = 30_000_000;
/// The largest body the server reads: a whole skill plus room for the multipart framing.
const MAX_BODY: usize = SKILL_BYTES + 1_000_000;
/// How long the server waits on a client that stops sending, so it can't hold up the next
/// request or `Drop`.
const IDLE: Duration = Duration::from_secs(3);

/// A status, the JSON body and, for a forced `429`, its `retry-after`.
type Answer = (u16, Value, Option<String>);
/// What the API says when it refuses an agent or a skill.
type Check = std::result::Result<(), String>;

struct Agent {
    id: String,
    version: u64,
    archived: bool,
    /// Every member a create or update sets, as sent.
    config: Map<String, Value>,
}

struct Skill {
    id: String,
    display_name: String,
    /// Newest first.
    versions: Vec<String>,
    files: Vec<(String, String)>,
}

/// A response forced on the next request matching `method` and starting with `path`.
struct Failure {
    method: Method,
    path: String,
    status: u16,
    message: String,
    retry_after: Option<String>,
}

#[derive(Default)]
struct Inner {
    agents: Vec<Agent>,
    skills: Vec<Skill>,
    counters: BTreeMap<&'static str, u32>,
    requests: Vec<HttpRequest>,
    failures: VecDeque<Failure>,
}

/// An account in memory. Pages at the requested `limit` with opaque cursors tied to the query,
/// hides archived agents, increments `version` on each change and answers `409` on a version
/// mismatch, keeps the version of an update that changes nothing, refuses updates to archived
/// agents, patches `metadata`, replaces `tools`, `mcp_servers` and `skills` whole, keeps skills
/// with their versions and deletes every version with the skill. Refuses (`400`) any request
/// without the headers of M6 spec §5.7, a header sent twice, a body where none belongs, an agent
/// the API would refuse (unknown members, limits, servers and toolsets that don't match, unknown
/// tools and policies) and a skill bundle the Skills API would refuse. Agents can't be deleted
/// (`405`). Lists the pre-built skills (`xlsx`, `pptx`, `docx`, `pdf`) unless asked for custom
/// skills only.
pub struct FakeAccount {
    /// `test`: ids are `agent_test0001`, `skill_test0001`, `skver_test0001`...
    name: String,
    resolved: bool,
    echo_pinned: bool,
    normalize: bool,
    stuck: bool,
    inner: Mutex<Inner>,
}

impl Default for FakeAccount {
    fn default() -> FakeAccount {
        FakeAccount::new()
    }
}

impl FakeAccount {
    /// An empty account answering in the sparse shape of the docs' examples.
    pub fn new() -> FakeAccount {
        FakeAccount::named("test")
    }

    /// An empty account whose ids carry `name`, so two workspaces never share an id.
    pub fn named(name: &str) -> FakeAccount {
        FakeAccount {
            name: name.into(),
            resolved: false,
            echo_pinned: true,
            normalize: false,
            stuck: false,
            inner: Mutex::new(Inner::default()),
        }
    }

    /// Answers in the fully resolved shape of the SDK types: every tool config, every default.
    pub fn resolved(mut self) -> FakeAccount {
        self.resolved = true;
        self
    }

    /// Leaves the pinned `version` out of skill references it returns.
    pub fn without_pinned_versions(mut self) -> FakeAccount {
        self.echo_pinned = false;
        self
    }

    /// Returns `mcp_servers` urls normalized instead of as sent.
    pub fn normalizing_urls(mut self) -> FakeAccount {
        self.normalize = true;
        self
    }

    /// Returns the cursor it was given as `next_page`, as a broken server could.
    pub fn stuck_paging(mut self) -> FakeAccount {
        self.stuck = true;
        self
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // A panic while holding the lock can only come from a failing test.
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn issue(&self, inner: &mut Inner, kind: &'static str) -> String {
        let n = inner.counters.entry(kind).or_insert(0);
        *n += 1;
        format!("{kind}_{}{:04}", self.name, n)
    }

    /// Every request so far, headers included.
    pub fn requests(&self) -> Vec<HttpRequest> {
        self.lock().requests.clone()
    }

    /// Every request so far as `METHOD path?query`, the query encoded like the core does.
    pub fn calls(&self) -> Vec<String> {
        self.requests().iter().map(call_line).collect()
    }

    /// The next request with this method and a path starting with `path` gets `status`, with an
    /// error whose message is `message`, `{key}` replaced by the request's bearer key.
    pub fn fail(&self, method: Method, path: &str, status: u16, message: &str) {
        self.lock().failures.push_back(Failure {
            method,
            path: path.into(),
            status,
            message: message.into(),
            retry_after: None,
        });
    }

    /// Like `fail`, with a `retry-after` header.
    pub fn fail_retry(&self, method: Method, path: &str, status: u16, retry_after: &str) {
        self.lock().failures.push_back(Failure {
            method,
            path: path.into(),
            status,
            message: "try again later".into(),
            retry_after: Some(retry_after.into()),
        });
    }

    /// Creates an agent as someone else would, with `config` (`name` and `model` at least).
    pub fn create_agent(&self, config: Value) -> String {
        let mut inner = self.lock();
        let id = self.issue(&mut inner, "agent");
        let Value::Object(config) = config else {
            panic!("an agent is an object");
        };
        inner.agents.push(Agent {
            id: id.clone(),
            version: 1,
            archived: false,
            config: with_defaults(config),
        });
        id
    }

    /// Edits an agent as someone else would; its version goes up when something changed.
    pub fn edit_agent(&self, id: &str, edit: impl FnOnce(&mut Map<String, Value>)) {
        let mut inner = self.lock();
        let agent = inner.agents.iter_mut().find(|a| a.id == id).expect("agent");
        let before = agent.config.clone();
        edit(&mut agent.config);
        if agent.config != before {
            agent.version += 1;
        }
    }

    /// Archives an agent as someone else would.
    pub fn archive_agent(&self, id: &str) {
        let mut inner = self.lock();
        inner
            .agents
            .iter_mut()
            .find(|a| a.id == id)
            .expect("agent")
            .archived = true;
    }

    /// Uploads a custom skill as someone else would; returns its id and version.
    pub fn upload_skill(&self, display_name: &str, files: &[(&str, &str)]) -> (String, String) {
        let mut inner = self.lock();
        let id = self.issue(&mut inner, "skill");
        let version = self.issue(&mut inner, "skver");
        inner.skills.push(Skill {
            id: id.clone(),
            display_name: display_name.into(),
            versions: vec![version.clone()],
            files: files
                .iter()
                .map(|(p, c)| (p.to_string(), c.to_string()))
                .collect(),
        });
        (id, version)
    }

    /// Adds a version to a skill as someone else would; returns it.
    pub fn add_skill_version(&self, id: &str) -> String {
        let mut inner = self.lock();
        let version = self.issue(&mut inner, "skver");
        let skill = inner.skills.iter_mut().find(|s| s.id == id).expect("skill");
        skill.versions.insert(0, version.clone());
        version
    }

    /// Every agent, archived ones included, as a retrieve would show it, plus `archived`.
    pub fn agents(&self) -> Vec<Value> {
        let inner = self.lock();
        inner
            .agents
            .iter()
            .map(|a| {
                let mut shown = self.show(a, &inner);
                shown["archived"] = json!(a.archived);
                shown
            })
            .collect()
    }

    /// Every custom skill, as the API shows it.
    pub fn skills(&self) -> Vec<Value> {
        self.lock().skills.iter().map(show_skill).collect()
    }

    /// The files a skill was uploaded with, by path.
    pub fn skill_files(&self, id: &str) -> Vec<(String, String)> {
        let inner = self.lock();
        inner
            .skills
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.files.clone())
            .unwrap_or_default()
    }

    /// `agent` as the API returns it.
    fn show(&self, agent: &Agent, inner: &Inner) -> Value {
        let mut out = agent.config.clone();
        let model = match out.get("model") {
            Some(Value::String(id)) => json!({ "id": id, "speed": "standard" }),
            Some(other) => other.clone(),
            None => Value::Null,
        };
        out.insert("model".into(), model);
        if self.normalize
            && let Some(Value::Array(servers)) = out.get_mut("mcp_servers")
        {
            for server in servers {
                if let Some(Value::String(url)) = server.get("url") {
                    server["url"] = json!(normalize_url(url));
                }
            }
        }
        if let Some(Value::Array(skills)) = out.get_mut("skills") {
            for skill in skills.iter_mut() {
                let id = skill["skill_id"].as_str().unwrap_or_default();
                let latest = match inner.skills.iter().find(|s| s.id == id) {
                    Some(custom) => custom.versions.first().cloned(),
                    None => PREBUILT.contains(&id).then(|| prebuilt_version(id)),
                };
                let Some(reference) = skill.as_object_mut() else {
                    continue;
                };
                if !self.echo_pinned {
                    reference.remove("version");
                } else if self.resolved && !reference.contains_key("version") {
                    reference.insert("version".into(), json!(latest));
                }
            }
        }
        if self.resolved
            && let Some(Value::Array(tools)) = out.get_mut("tools")
        {
            for tool in tools.iter_mut() {
                *tool = resolve_toolset(tool);
            }
        }
        out.insert("id".into(), json!(agent.id));
        out.insert("type".into(), json!("agent"));
        out.insert("version".into(), json!(agent.version));
        out.insert("created_at".into(), json!(NOW));
        out.insert("updated_at".into(), json!(NOW));
        out.insert(
            "archived_at".into(),
            if agent.archived {
                json!(NOW)
            } else {
                Value::Null
            },
        );
        Value::Object(out)
    }

    fn handle(&self, request: &HttpRequest) -> Answer {
        let mut inner = self.lock();
        inner.requests.push(request.clone());
        if let Some(problem) = malformed(request) {
            return error(400, &problem);
        }
        let forced = inner
            .failures
            .iter()
            .position(|f| f.method == request.method && request.path.starts_with(&f.path));
        if let Some(at) = forced {
            let failure = inner.failures.remove(at).unwrap_or_else(|| unreachable!());
            let key = header(request, "authorization")
                .and_then(|v| v.strip_prefix("Bearer "))
                .unwrap_or_default();
            let (status, body, _) = error(failure.status, &failure.message.replace("{key}", key));
            return (status, body, failure.retry_after);
        }
        let segments: Vec<&str> = request.path.trim_start_matches('/').split('/').collect();
        let body = || serde_json::from_slice::<Value>(&request.body).ok();
        match (request.method, segments.as_slice()) {
            (Method::Get, ["v1", "agents"]) => self.list_agents(&inner, request),
            (Method::Post, ["v1", "agents"]) => match body() {
                Some(Value::Object(config)) => self.create(&mut inner, config),
                _ => error(400, "the body isn't a JSON object"),
            },
            (Method::Get, ["v1", "agents", id]) => {
                match inner.agents.iter().find(|a| a.id == *id) {
                    Some(agent) => (200, self.show(agent, &inner), None),
                    None => error(404, "agent not found"),
                }
            }
            (Method::Post, ["v1", "agents", id]) => match body() {
                Some(Value::Object(update)) => self.update(&mut inner, id, update),
                _ => error(400, "the body isn't a JSON object"),
            },
            (Method::Post, ["v1", "agents", id, "archive"]) => {
                match inner.agents.iter().position(|a| a.id == *id) {
                    Some(at) => {
                        inner.agents[at].archived = true;
                        (200, self.show(&inner.agents[at], &inner), None)
                    }
                    None => error(404, "agent not found"),
                }
            }
            (Method::Get, ["v1", "skills"]) => self.list_skills(&inner, request),
            (Method::Post, ["v1", "skills"]) => self.upload(&mut inner, request),
            (Method::Get, ["v1", "skills", id]) => {
                match inner.skills.iter().find(|s| s.id == *id) {
                    Some(skill) => (200, show_skill(skill), None),
                    None if PREBUILT.contains(id) => (200, show_prebuilt(id), None),
                    None => error(404, "skill not found"),
                }
            }
            (Method::Delete, ["v1", "skills", id]) => {
                match inner.skills.iter().position(|s| s.id == *id) {
                    Some(at) => {
                        inner.skills.remove(at);
                        (200, json!({ "id": id, "type": "skill_deleted" }), None)
                    }
                    None => error(404, "skill not found"),
                }
            }
            // Agents have no delete, and the other routes take only the methods above.
            (
                _,
                ["v1", "agents"]
                | ["v1", "agents", _]
                | ["v1", "agents", _, "archive"]
                | ["v1", "skills"]
                | ["v1", "skills", _],
            ) => error(405, "method not allowed"),
            _ => error(404, "not found"),
        }
    }

    fn list_agents(&self, inner: &Inner, request: &HttpRequest) -> Answer {
        let archived = query(request, "include_archived") == Some("true");
        let live: Vec<Value> = inner
            .agents
            .iter()
            .filter(|a| archived || !a.archived)
            .map(|a| self.show(a, inner))
            .collect();
        self.page(request, live, 100)
    }

    fn list_skills(&self, inner: &Inner, request: &HttpRequest) -> Answer {
        let prebuilt = || PREBUILT.iter().map(|id| show_prebuilt(id));
        let custom = || inner.skills.iter().map(show_skill);
        let skills = match query(request, "source") {
            None => prebuilt().chain(custom()).collect(),
            Some("custom") => custom().collect(),
            Some("anthropic") => prebuilt().collect(),
            Some(_) => return error(400, "source: must be custom or anthropic"),
        };
        self.page(request, skills, 1000)
    }

    /// One page of `items`: `limit` (default 20, from 1 to `max`) from the cursor's offset. A
    /// cursor holds the offset and the query it was issued for, and is refused with another query.
    fn page(&self, request: &HttpRequest, items: Vec<Value>, max: usize) -> Answer {
        let others: Vec<String> = request
            .query
            .iter()
            .filter(|(k, _)| k != "page")
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        let others = others.join("&");
        let offset = match query(request, "page") {
            None => 0,
            Some(cursor) => match cursor.split_once('|') {
                Some((offset, issued)) if issued == others => match offset.parse::<usize>() {
                    Ok(offset) if offset <= items.len() => offset,
                    _ => return error(400, "invalid page cursor"),
                },
                _ => return error(400, "this page cursor belongs to another query"),
            },
        };
        let limit = match query(request, "limit").map(str::parse::<usize>) {
            None => 20,
            Some(Ok(limit)) if (1..=max).contains(&limit) => limit,
            Some(_) => return error(400, &format!("limit: must be from 1 to {max}")),
        };
        let end = (offset + limit).min(items.len());
        let next = if self.stuck {
            query(request, "page")
                .map(str::to_string)
                .or_else(|| Some(format!("{end}|{others}")))
        } else {
            (end < items.len()).then(|| format!("{end}|{others}"))
        };
        let data: Vec<Value> = items
            .get(offset..end)
            .map(<[Value]>::to_vec)
            .unwrap_or_default();
        (200, json!({ "data": data, "next_page": next }), None)
    }

    fn create(&self, inner: &mut Inner, config: Map<String, Value>) -> Answer {
        if let Some(key) = config.keys().find(|k| !MEMBERS.contains(&k.as_str())) {
            return error(400, &format!("{key}: unknown field"));
        }
        if !config.get("name").is_some_and(Value::is_string) {
            return error(400, "name: field required");
        }
        if config.get("model").is_none_or(Value::is_null) {
            return error(400, "model: field required");
        }
        let config = with_defaults(config);
        if let Err(problem) = check_agent(&config, inner) {
            return error(400, &problem);
        }
        let id = self.issue(inner, "agent");
        inner.agents.push(Agent {
            id,
            version: 1,
            archived: false,
            config,
        });
        let agent = inner.agents.last().unwrap_or_else(|| unreachable!());
        (200, self.show(agent, inner), None)
    }

    fn update(&self, inner: &mut Inner, id: &str, update: Map<String, Value>) -> Answer {
        let Some(at) = inner.agents.iter().position(|a| a.id == id) else {
            return error(404, "agent not found");
        };
        if let Some(key) = update
            .keys()
            .find(|k| *k != "version" && !MEMBERS.contains(&k.as_str()))
        {
            return error(400, &format!("{key}: unknown field"));
        }
        let version = match update.get("version") {
            None => None,
            Some(version) => match version.as_u64().filter(|v| *v >= 1) {
                Some(version) => Some(version),
                None => return error(400, "version: must be an integer of at least 1"),
            },
        };
        let agent = &inner.agents[at];
        if agent.archived {
            return error(400, "archived agents are read-only");
        }
        if version.is_some_and(|v| v != agent.version) {
            return error(409, "the agent's version is not the one given");
        }
        let mut next = agent.config.clone();
        for (key, value) in update {
            match key.as_str() {
                "version" => {}
                "metadata" => {
                    let Value::Object(patch) = value else {
                        return error(400, "metadata: must be an object");
                    };
                    let mut bag = next
                        .get("metadata")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default();
                    for (k, v) in patch {
                        match v {
                            Value::Null => bag.remove(&k),
                            v => bag.insert(k, v),
                        };
                    }
                    next.insert("metadata".into(), Value::Object(bag));
                }
                "model" | "name" if value.is_null() => {
                    return error(400, &format!("{key}: can't be cleared"));
                }
                "tools" | "mcp_servers" | "skills" if value.is_null() => {
                    next.insert(key, json!([]));
                }
                "execution_identity" if value.is_null() => {
                    next.insert(key, json!({ "type": "service_account" }));
                }
                _ => {
                    next.insert(key, value);
                }
            }
        }
        if let Err(problem) = check_agent(&next, inner) {
            return error(400, &problem);
        }
        let agent = &mut inner.agents[at];
        if next != agent.config {
            agent.config = next;
            agent.version += 1;
        }
        let agent = &inner.agents[at];
        (200, self.show(agent, inner), None)
    }

    fn upload(&self, inner: &mut Inner, request: &HttpRequest) -> Answer {
        let Some(boundary) = header(request, "content-type")
            .and_then(|t| t.strip_prefix("multipart/form-data; boundary="))
        else {
            return error(400, "uploads are multipart/form-data");
        };
        let Some(parts) = multipart(&request.body, boundary) else {
            return error(400, "the multipart body can't be read");
        };
        let mut display_name = None;
        let mut files = Vec::new();
        for (name, filename, content) in parts {
            match (name.as_str(), filename) {
                ("display_name", None) => display_name = Some(content),
                ("files[]", Some(path)) => files.push((path, content)),
                _ => return error(400, &format!("unexpected part {name}")),
            }
        }
        if display_name
            .as_ref()
            .is_some_and(|name| name.chars().count() > 255)
        {
            return error(400, "display_name: at most 255 characters");
        }
        let top: Vec<&str> = files
            .iter()
            .filter_map(|(p, _)| p.split('/').next())
            .collect();
        let one_dir = top.first().is_some_and(|dir| top.iter().all(|d| d == dir));
        let skill_md = files.iter().find_map(|(path, content)| {
            path.split_once('/')
                .is_some_and(|(_, rest)| rest == "SKILL.md")
                .then_some(content)
        });
        let (true, Some(skill_md)) = (one_dir, skill_md) else {
            return error(400, "a skill is one directory holding SKILL.md");
        };
        if let Err(problem) = check_front_matter(skill_md) {
            return error(400, &problem);
        }
        if files.iter().map(|(_, c)| c.len()).sum::<usize>() >= SKILL_BYTES {
            return error(400, "a skill holds under 30 MB");
        }
        let id = self.issue(inner, "skill");
        let version = self.issue(inner, "skver");
        let skill = Skill {
            id,
            display_name: display_name.unwrap_or_default(),
            versions: vec![version],
            files,
        };
        let shown = show_skill(&skill);
        inner.skills.push(skill);
        (200, shown, None)
    }
}

impl HttpTransport for FakeAccount {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse> {
        Ok(respond(self.handle(request)))
    }
}

/// `answer` as an HTTP response with a JSON body.
fn respond((status, body, retry_after): Answer) -> HttpResponse {
    let mut headers = vec![("content-type".to_string(), "application/json".to_string())];
    headers.extend(retry_after.map(|v| ("retry-after".to_string(), v)));
    HttpResponse {
        status,
        headers,
        body: serde_json::to_vec(&body).unwrap_or_default(),
    }
}

/// An agent's members a create leaves out or sends as `null`, filled with their defaults.
fn with_defaults(mut config: Map<String, Value>) -> Map<String, Value> {
    for (key, default) in [
        ("description", Value::Null),
        ("system", Value::Null),
        ("tools", json!([])),
        ("mcp_servers", json!([])),
        ("skills", json!([])),
        ("metadata", json!({})),
        ("multiagent", Value::Null),
        ("execution_identity", json!({ "type": "service_account" })),
    ] {
        if config.get(key).is_none_or(Value::is_null) {
            config.insert(key.into(), default);
        }
    }
    config
}

/// Refuses an agent holding `config` the way the API would (M6 spec §5.5, §5.6, §12).
fn check_agent(config: &Map<String, Value>, inner: &Inner) -> Check {
    let member = |key: &str| config.get(key).unwrap_or(&Value::Null);
    let list = |key: &str| match member(key) {
        Value::Array(items) => Ok(items.as_slice()),
        _ => Err(format!("{key}: must be a list")),
    };
    check_texts(config)?;
    check_model(member("model"))?;
    check_metadata(member("metadata"))?;
    let servers = list("mcp_servers")?;
    check_servers(servers)?;
    check_tools(list("tools")?, servers)?;
    check_skills(list("skills")?, inner)?;
    if !matches!(member("multiagent"), Value::Null | Value::Object(_)) {
        return Err("multiagent: must be an object or null".into());
    }
    check_identity(member("execution_identity"))
}

/// `name` has 1 to 256 characters, `system` at most 100,000 and `description` at most 2048.
fn check_texts(config: &Map<String, Value>) -> Check {
    let name = config.get("name").and_then(Value::as_str);
    if !name.is_some_and(|name| (1..=256).contains(&name.chars().count())) {
        return Err("name: must have 1 to 256 characters".into());
    }
    for (key, max) in [("system", 100_000), ("description", 2048)] {
        match config.get(key) {
            None | Some(Value::Null) => {}
            Some(Value::String(text)) if text.chars().count() <= max => {}
            _ => return Err(format!("{key}: must have at most {max} characters")),
        }
    }
    Ok(())
}

/// A model is an id, or an object holding one.
fn check_model(model: &Value) -> Check {
    let id = match model {
        Value::Object(config) => config.get("id").unwrap_or(&Value::Null),
        id => id,
    };
    match id.as_str() {
        Some(id) if !id.is_empty() => Ok(()),
        _ => Err("model: must be a model id or an object with an id".into()),
    }
}

/// At most 16 keys of 1 to 64 characters, with string values of at most 512.
fn check_metadata(metadata: &Value) -> Check {
    let Value::Object(bag) = metadata else {
        return Err("metadata: must be an object".into());
    };
    if bag.len() > 16 {
        return Err("metadata: at most 16 keys".into());
    }
    if bag
        .keys()
        .any(|key| !(1..=64).contains(&key.chars().count()))
    {
        return Err("metadata: keys have 1 to 64 characters".into());
    }
    if bag
        .values()
        .any(|value| value.as_str().is_none_or(|v| v.chars().count() > 512))
    {
        return Err("metadata: values are strings of at most 512 characters".into());
    }
    Ok(())
}

/// At most 20 servers, each `{name, type: "url", url}` with a url of at most 2048 characters,
/// and no name twice.
fn check_servers(servers: &[Value]) -> Check {
    if servers.len() > 20 {
        return Err("mcp_servers: at most 20 servers".into());
    }
    let mut names = Vec::new();
    for server in servers {
        let name = server["name"]
            .as_str()
            .filter(|name| (1..=255).contains(&name.chars().count()));
        let (Some(name), Some("url"), Some(url)) =
            (name, server["type"].as_str(), server["url"].as_str())
        else {
            return Err("mcp_servers: every server is {name, type: url, url}".into());
        };
        if url.chars().count() > 2048 {
            return Err("mcp_servers: a url has at most 2048 characters".into());
        }
        if names.contains(&name) {
            return Err(format!("mcp_servers: {name} is declared twice"));
        }
        names.push(name);
    }
    Ok(())
}

/// Every toolset is one the API knows, with built-in names and policies it knows, every MCP
/// toolset names a declared server, and every declared server has a toolset.
fn check_tools(tools: &[Value], servers: &[Value]) -> Check {
    let declared: Vec<&str> = servers.iter().filter_map(|s| s["name"].as_str()).collect();
    for tool in tools {
        let kind = tool["type"].as_str().unwrap_or_default();
        match kind {
            "agent_toolset_20260401" => {}
            "mcp_toolset" => {
                let server = tool["mcp_server_name"].as_str().unwrap_or_default();
                if !declared.contains(&server) {
                    return Err(format!(
                        "tools: mcp_toolset {server} names no server in mcp_servers"
                    ));
                }
            }
            "custom" if tool["name"].as_str().is_some_and(|n| !n.is_empty()) => continue,
            "custom" => return Err("tools: a custom tool needs a name".into()),
            other => return Err(format!("tools: {other} isn't a tool type")),
        }
        check_setting(&tool["default_config"])?;
        let configs = match &tool["configs"] {
            Value::Null => &[][..],
            Value::Array(configs) => configs.as_slice(),
            _ => return Err("tools: configs must be a list".into()),
        };
        for config in configs {
            let Some(name) = config["name"].as_str() else {
                return Err("tools: every config needs a name".into());
            };
            if kind == "agent_toolset_20260401" && !BUILT_INS.contains(&name) {
                return Err(format!(
                    "tools: {name} isn't a tool of agent_toolset_20260401"
                ));
            }
            check_setting(config)?;
        }
    }
    let referenced: Vec<&str> = tools
        .iter()
        .filter(|t| t["type"] == "mcp_toolset")
        .filter_map(|t| t["mcp_server_name"].as_str())
        .collect();
    match declared.iter().find(|name| !referenced.contains(name)) {
        Some(name) => Err(format!(
            "mcp_servers: {name} isn't referenced by an mcp_toolset"
        )),
        None => Ok(()),
    }
}

/// A `default_config` or a config entry: `enabled` a boolean, a policy the API knows.
fn check_setting(setting: &Value) -> Check {
    if !matches!(setting["enabled"], Value::Null | Value::Bool(_)) {
        return Err("tools: enabled is true or false".into());
    }
    match &setting["permission_policy"] {
        Value::Null => Ok(()),
        policy
            if policy["type"]
                .as_str()
                .is_some_and(|t| POLICIES.contains(&t)) =>
        {
            Ok(())
        }
        _ => Err("tools: permission_policy is always_allow, always_ask or auto".into()),
    }
}

/// Every reference names a custom skill of the account (at one of its versions) or a pre-built
/// skill.
fn check_skills(skills: &[Value], inner: &Inner) -> Check {
    for skill in skills {
        let kind = skill["type"].as_str();
        let id = skill["skill_id"].as_str().unwrap_or_default();
        let version = &skill["version"];
        if !matches!(kind, Some("custom" | "anthropic"))
            || id.is_empty()
            || !matches!(version, Value::Null | Value::String(_))
        {
            return Err(
                "skills: a reference is {type: custom or anthropic, skill_id, version}".into(),
            );
        }
        if kind == Some("anthropic") {
            if !PREBUILT.contains(&id) {
                return Err("skills: skill not found".into());
            }
            continue;
        }
        let Some(found) = inner.skills.iter().find(|s| s.id == id) else {
            return Err("skills: skill not found".into());
        };
        if let Some(version) = version.as_str()
            && !found.versions.iter().any(|v| v == version)
        {
            return Err("skills: version not found".into());
        }
    }
    Ok(())
}

/// The service account, or an AWS role with its ARN.
fn check_identity(identity: &Value) -> Check {
    match identity["type"].as_str() {
        Some("service_account") => Ok(()),
        Some("aws_role") if identity["role_arn"].is_string() => Ok(()),
        _ => Err("execution_identity: is service_account, or aws_role with a role_arn".into()),
    }
}

/// Refuses `skill_md` the way the Skills API would (M6 spec §5.4): it needs front matter with a
/// `name` of at most 64 lowercase letters, digits and hyphens, without `anthropic` or `claude`,
/// and a `description` of 1 to 1024 characters without XML tags.
fn check_front_matter(skill_md: &str) -> Check {
    let text = skill_md.replace("\r\n", "\n");
    let front = text
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---"))
        .map(|(front, _)| front);
    // A key as YAML reads it: not indented (that's a nested mapping), maybe quoted, maybe spaced
    // before its colon.
    let field = |key: &str| {
        front?.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            (!name.starts_with([' ', '\t']) && unquote(name) == key).then(|| unquote(value))
        })
    };
    let (Some(name), Some(description)) = (field("name"), field("description")) else {
        return Err("SKILL.md needs front matter with a name and a description".into());
    };
    let name_ok = (1..=64).contains(&name.chars().count())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.contains("anthropic")
        && !name.contains("claude");
    if !name_ok {
        return Err(
            "SKILL.md: name has at most 64 lowercase letters, digits and hyphens, without anthropic or claude"
                .into(),
        );
    }
    // An XML tag starts with `<` and a letter or `/`.
    let tag = description
        .as_bytes()
        .windows(2)
        .any(|pair| pair[0] == b'<' && (pair[1].is_ascii_alphabetic() || pair[1] == b'/'));
    if tag || !(1..=1024).contains(&description.chars().count()) {
        return Err("SKILL.md: description has 1 to 1024 characters and no XML tags".into());
    }
    Ok(())
}

/// A front matter value, trimmed and without one pair of matching quotes.
fn unquote(value: &str) -> &str {
    let value = value.trim();
    ['"', '\'']
        .iter()
        .find_map(|quote| value.strip_prefix(*quote)?.strip_suffix(*quote))
        .unwrap_or(value)
}

/// A toolset in the resolved shape: `default_config` with `enabled` and a policy, and for the
/// agent toolset one config per built-in tool (`web_fetch` with `url_sources: null`).
fn resolve_toolset(tool: &Value) -> Value {
    let kind = tool["type"].as_str().unwrap_or_default();
    let policy_default = if kind == "mcp_toolset" {
        "always_ask"
    } else {
        "always_allow"
    };
    let default_enabled = tool["default_config"]["enabled"].as_bool().unwrap_or(true);
    let default_policy = match &tool["default_config"]["permission_policy"] {
        Value::Null => json!({ "type": policy_default }),
        policy => policy.clone(),
    };
    let configs: Vec<Value> = tool["configs"].as_array().cloned().unwrap_or_default();
    let setting = |config: Option<&Value>| {
        let config = config.cloned().unwrap_or(Value::Null);
        let enabled = config["enabled"].as_bool().unwrap_or(default_enabled);
        let policy = match &config["permission_policy"] {
            Value::Null => default_policy.clone(),
            policy => policy.clone(),
        };
        (enabled, policy)
    };
    let resolved: Vec<Value> = match kind {
        "agent_toolset_20260401" => BUILT_INS
            .iter()
            .map(|name| {
                let (enabled, policy) = setting(configs.iter().find(|c| c["name"] == *name));
                let mut entry = json!({ "enabled": enabled, "name": name, "permission_policy": policy, "type": name });
                if *name == "web_fetch" {
                    entry["url_sources"] = Value::Null;
                }
                entry
            })
            .collect(),
        _ => configs
            .iter()
            .map(|c| {
                let (enabled, policy) = setting(Some(c));
                json!({ "enabled": enabled, "name": c["name"], "permission_policy": policy })
            })
            .collect(),
    };
    let mut out = tool.clone();
    out["configs"] = Value::Array(resolved);
    out["default_config"] =
        json!({ "enabled": default_enabled, "permission_policy": default_policy });
    out
}

fn show_skill(skill: &Skill) -> Value {
    json!({
        "id": skill.id,
        "type": "skill",
        "display_name": skill.display_name,
        "latest_version_id": skill.versions.first(),
        "source": { "type": "custom" },
        "created_at": NOW,
        "updated_at": NOW,
    })
}

/// The latest version of pre-built skill `id`.
fn prebuilt_version(id: &str) -> String {
    format!("skver_{id}0001")
}

fn show_prebuilt(id: &str) -> Value {
    json!({
        "id": id,
        "type": "skill",
        "display_name": id,
        "latest_version_id": prebuilt_version(id),
        "source": { "type": "anthropic" },
        "created_at": NOW,
        "updated_at": NOW,
    })
}

/// The API's error body (M6 spec §5.8). A `409` is an `invalid_request_error`, as the API sends
/// it: there is no conflict type.
fn error(status: u16, message: &str) -> Answer {
    let kind = match status {
        400 | 405 | 409 => "invalid_request_error",
        401 => "authentication_error",
        403 => "permission_error",
        404 => "not_found_error",
        413 => "request_too_large",
        429 => "rate_limit_error",
        529 => "overloaded_error",
        _ => "api_error",
    };
    let body = json!({
        "type": "error",
        "error": { "type": kind, "message": message },
        "request_id": format!("req_test{status}"),
    });
    (status, body, None)
}

fn header<'a>(request: &'a HttpRequest, name: &str) -> Option<&'a str> {
    request
        .headers
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

fn query<'a>(request: &'a HttpRequest, name: &str) -> Option<&'a str> {
    request
        .query
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

/// Why the API would refuse `request` before reading what it asks: a header sent twice, a header
/// of M6 spec §5.7 missing or wrong, or a body where none belongs.
fn malformed(request: &HttpRequest) -> Option<String> {
    let headers = &request.headers;
    for (i, (name, _)) in headers.iter().enumerate() {
        if headers[..i]
            .iter()
            .any(|(earlier, _)| earlier.eq_ignore_ascii_case(name))
        {
            return Some(format!("duplicate header {name}"));
        }
    }
    if header(request, "anthropic-version") != Some(ANTHROPIC_VERSION) {
        return Some(format!(
            "anthropic-version: {ANTHROPIC_VERSION} is required"
        ));
    }
    if header(request, "accept") != Some("application/json") {
        return Some("accept: application/json is required".into());
    }
    let agents = request.path.starts_with("/v1/agents");
    match (agents, header(request, "anthropic-beta")) {
        (true, Some(AGENTS_BETA)) | (false, None) => {}
        (true, _) => return Some(format!("anthropic-beta: {AGENTS_BETA} is required")),
        (false, Some(_)) => return Some("the Skills API takes no anthropic-beta".into()),
    }
    let takes_body = request.method == Method::Post && !request.path.ends_with("/archive");
    if !takes_body && !request.body.is_empty() {
        return Some("this request takes no body".into());
    }
    let content_type = header(request, "content-type");
    match (request.body.is_empty(), content_type) {
        (true, None) => None,
        (false, Some("application/json")) if agents => None,
        (false, Some(t)) if !agents && t.starts_with("multipart/form-data; boundary=") => None,
        _ => Some("the body's content-type is wrong or missing".into()),
    }
}

/// The parts of a `multipart/form-data` body: name, filename and content of each.
fn multipart(body: &[u8], boundary: &str) -> Option<Vec<(String, Option<String>, String)>> {
    let text = std::str::from_utf8(body).ok()?;
    let rest = text.strip_prefix(&format!("--{boundary}\r\n"))?;
    let rest = rest.strip_suffix(&format!("--{boundary}--\r\n"))?;
    let separator = format!("\r\n--{boundary}\r\n");
    let mut parts = Vec::new();
    for part in rest.strip_suffix("\r\n")?.split(&separator) {
        let (head, content) = part.split_once("\r\n\r\n")?;
        let disposition = head.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-disposition")
                .then(|| value.trim())
        })?;
        let params = form_data(disposition)?;
        let field = |key: &str| {
            params
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
        };
        parts.push((field("name")?, field("filename"), content.to_string()));
    }
    Some(parts)
}

/// The parameters of a `form-data` disposition (RFC 7578 §4.2): `; key=value` pairs whose value
/// is a token or a quoted string, which ends at the first `"` that `\` doesn't escape.
fn form_data(disposition: &str) -> Option<Vec<(String, String)>> {
    let mut rest = disposition.strip_prefix("form-data")?;
    let mut params = Vec::new();
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            return Some(params);
        }
        let (key, value) = rest.strip_prefix(';')?.split_once('=')?;
        let (value, after) = match value.strip_prefix('"') {
            Some(quoted) => quoted_string(quoted)?,
            None => {
                let end = value.find(';').unwrap_or(value.len());
                (value[..end].trim().to_string(), &value[end..])
            }
        };
        params.push((key.trim().to_ascii_lowercase(), value));
        rest = after;
    }
}

/// The value of a quoted string whose opening `"` is gone, and the text after its closing one.
fn quoted_string(text: &str) -> Option<(String, &str)> {
    let mut value = String::new();
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return Some((value, &text[at + 1..])),
            '\\' => value.push(chars.next()?.1),
            c => value.push(c),
        }
    }
    None
}

/// `METHOD path?query`, the query encoded keeping only RFC 3986 unreserved characters.
pub fn call_line(request: &HttpRequest) -> String {
    let mut line = format!("{} {}", request.method.as_str(), request.path);
    for (i, (key, value)) in request.query.iter().enumerate() {
        line.push(if i == 0 { '?' } else { '&' });
        line.push_str(&format!("{}={}", encode(key), encode(value)));
    }
    line
}

fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match (
            bytes[i],
            value
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok()),
        ) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (b'+', _) => {
                out.push(b' ');
                i += 1;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What one request this server received and could read: `METHOD target` as sent, and the
/// request.
type Logged = (String, HttpRequest);

/// An HTTP/1.1 server on `127.0.0.1:0`, answering every request with `connection: close` and a
/// `content-length`, from a thread of the test. It refuses (`401`) a request without
/// `authorization: Bearer <key>`, routes each one by its key, and records every request it can
/// read, in order. A request it can't read (a method the API doesn't have, a malformed head, a
/// body over 31 MB or without a `content-length`) gets `405`, `400` or `413` and isn't recorded;
/// a client that stalls is dropped after a few seconds. It stops when dropped.
pub struct FakeServer {
    url: String,
    workspaces: Arc<Vec<(Option<String>, Arc<FakeAccount>)>>,
    log: Arc<Mutex<Vec<Logged>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// Serves `account` to every key.
pub fn serve(account: FakeAccount) -> FakeServer {
    start(vec![(None, Arc::new(account))])
}

/// Serves each account to its keys only (one account may appear under several keys: one
/// workspace, two keys); any other key gets `401`.
pub fn serve_workspaces(workspaces: Vec<(&str, Arc<FakeAccount>)>) -> FakeServer {
    start(
        workspaces
            .into_iter()
            .map(|(key, account)| (Some(key.to_string()), account))
            .collect(),
    )
}

fn start(workspaces: Vec<(Option<String>, Arc<FakeAccount>)>) -> FakeServer {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a free port on 127.0.0.1");
    let url = format!("http://{}", listener.local_addr().expect("an address"));
    let workspaces = Arc::new(workspaces);
    let log = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let thread = {
        let (workspaces, log, stop) = (workspaces.clone(), log.clone(), stop.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                if let Ok(stream) = stream {
                    answer(stream, &workspaces, &log);
                }
            }
        })
    };
    FakeServer {
        url,
        workspaces,
        log,
        stop,
        thread: Some(thread),
    }
}

impl FakeServer {
    /// `http://127.0.0.1:<port>`.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The first account it serves.
    pub fn account(&self) -> &FakeAccount {
        &self.workspaces[0].1
    }

    fn log(&self) -> MutexGuard<'_, Vec<Logged>> {
        self.log.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Every request it received, in order, with every header (`authorization` included).
    pub fn requests(&self) -> Vec<HttpRequest> {
        self.log().iter().map(|(_, r)| r.clone()).collect()
    }

    /// Every request it received as `METHOD path?query`, the query exactly as sent.
    pub fn calls(&self) -> Vec<String> {
        self.log().iter().map(|(line, _)| line.clone()).collect()
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wakes the accept loop up so it sees `stop`.
        let _ = TcpStream::connect(self.url.trim_start_matches("http://"));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// What a client sent: no whole head (it closed or stalled first), a request the server can't
/// read, with its status and message, or a request it can.
enum Received {
    Nothing,
    Unreadable(u16, &'static str),
    Request(Logged),
}

fn answer(
    mut stream: TcpStream,
    workspaces: &[(Option<String>, Arc<FakeAccount>)],
    log: &Mutex<Vec<Logged>>,
) {
    // A client that stalls errors out after `IDLE`, so it can't hold up the next one or `Drop`.
    if stream.set_read_timeout(Some(IDLE)).is_err() || stream.set_write_timeout(Some(IDLE)).is_err()
    {
        return;
    }
    let Ok(reader) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(reader);
    let (response, unread) = match receive(&mut reader) {
        Received::Nothing => return,
        Received::Unreadable(status, message) => (respond(error(status, message)), true),
        Received::Request((line, request)) => {
            log.lock()
                .unwrap_or_else(|p| p.into_inner())
                .push((line, request.clone()));
            (route(&request, workspaces), false)
        }
    };
    let mut out = format!(
        "HTTP/1.1 {} {}\r\n",
        response.status,
        reason(response.status)
    );
    for (name, value) in &response.headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str(&format!(
        "content-length: {}\r\nconnection: close\r\n\r\n",
        response.body.len()
    ));
    let _ = stream.write_all(out.as_bytes());
    let _ = stream.write_all(&response.body);
    let _ = stream.flush();
    if unread {
        // Reads what the client still sends until it closes, so closing never resets the
        // connection before the client reads the answer.
        let _ = stream.shutdown(Shutdown::Write);
        let _ = std::io::copy(&mut reader, &mut std::io::sink());
    }
}

/// Reads one request: the request line, the head and a `content-length` body.
fn receive(reader: &mut impl BufRead) -> Received {
    let Some(line) = read_line(reader) else {
        return Received::Nothing;
    };
    let mut headers = Vec::new();
    let mut readable = true;
    loop {
        let Some(header) = read_line(reader) else {
            return Received::Nothing;
        };
        if header.is_empty() {
            break;
        }
        match header.split_once(':') {
            Some((name, value)) if !name.is_empty() && name.bytes().all(is_token) => {
                headers.push((name.to_ascii_lowercase(), value.trim().to_string()));
            }
            _ => readable = false,
        }
    }
    if !readable {
        return Received::Unreadable(400, "a header line can't be read");
    }
    let value = |name: &str| headers.iter().find(|(k, _)| k == name).map(|(_, v)| v);
    if value("transfer-encoding").is_some() {
        return Received::Unreadable(400, "send the body with a content-length");
    }
    let length = match value("content-length").map(|v| v.parse::<usize>()) {
        None => 0,
        Some(Ok(length)) if length <= MAX_BODY => length,
        Some(Ok(_)) => return Received::Unreadable(413, "the body is too large"),
        Some(Err(_)) => return Received::Unreadable(400, "content-length can't be read"),
    };
    let mut body = vec![0; length];
    if reader.read_exact(&mut body).is_err() {
        return Received::Nothing;
    }
    let words: Vec<&str> = line.split(' ').collect();
    let [method, target, version] = words[..] else {
        return Received::Unreadable(400, "the request line can't be read");
    };
    if !target.starts_with('/') || !version.starts_with("HTTP/1.") {
        return Received::Unreadable(400, "the request line can't be read");
    }
    let method = match method {
        "GET" => Method::Get,
        "POST" => Method::Post,
        "DELETE" => Method::Delete,
        _ => return Received::Unreadable(405, "method not allowed"),
    };
    let (path, raw_query) = target.split_once('?').unwrap_or((target, ""));
    let query = raw_query
        .split('&')
        .filter(|kv| !kv.is_empty())
        .map(|kv| {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            (decode(k), decode(v))
        })
        .collect();
    let request = HttpRequest {
        method,
        path: path.to_string(),
        query,
        headers,
        body,
    };
    Received::Request((format!("{} {target}", method.as_str()), request))
}

/// One line of the head without its line ending; `None` when the client closed or stalled
/// before ending it.
fn read_line(reader: &mut impl BufRead) -> Option<String> {
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let line = line.strip_suffix('\n')?;
    Some(line.strip_suffix('\r').unwrap_or(line).to_string())
}

/// Whether `byte` may appear in a header name (RFC 9110 `tchar`).
fn is_token(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}

/// The answer to `request`: `401` without a key or with a key no workspace has, else the
/// account's.
fn route(request: &HttpRequest, workspaces: &[(Option<String>, Arc<FakeAccount>)]) -> HttpResponse {
    let key = header(request, "authorization")
        .and_then(|v| v.strip_prefix("Bearer "))
        .filter(|key| !key.is_empty());
    let Some(key) = key else {
        return respond(error(401, "an API key is required"));
    };
    let account = workspaces
        .iter()
        .find(|(k, _)| k.as_deref().is_none_or(|k| k == key))
        .map(|(_, a)| a);
    match account {
        Some(account) => account.send(request).unwrap_or_else(|_| HttpResponse {
            status: 500,
            headers: Vec::new(),
            body: Vec::new(),
        }),
        None => respond(error(401, "invalid x-api-key")),
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        529 => "Overloaded",
        _ => "Status",
    }
}
