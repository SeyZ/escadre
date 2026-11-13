//! Fakes for tests (feature `testing`, M6 spec §10): [`FakeAccount`], an in-memory account with
//! the verified semantics of the Claude API, and [`serve`], an HTTP/1.1 server in front of one
//! or more of them on `127.0.0.1`. No test ever reaches the real API.

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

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
/// without the headers of M6 spec §5.7.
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
                let latest = inner
                    .skills
                    .iter()
                    .find(|s| Some(s.id.as_str()) == skill["skill_id"].as_str())
                    .and_then(|s| s.versions.first().cloned());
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

    fn handle(&self, request: &HttpRequest) -> (u16, Value, Option<String>) {
        let mut inner = self.lock();
        inner.requests.push(request.clone());
        if let Some(problem) = missing_headers(request) {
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
            (Method::Delete, ["v1", "skills", id]) => {
                match inner.skills.iter().position(|s| s.id == *id) {
                    Some(at) => {
                        inner.skills.remove(at);
                        (200, json!({ "id": id, "type": "skill_deleted" }), None)
                    }
                    None => error(404, "skill not found"),
                }
            }
            _ => error(404, "not found"),
        }
    }

    fn list_agents(&self, inner: &Inner, request: &HttpRequest) -> (u16, Value, Option<String>) {
        let archived = query(request, "include_archived") == Some("true");
        let live: Vec<Value> = inner
            .agents
            .iter()
            .filter(|a| archived || !a.archived)
            .map(|a| self.show(a, inner))
            .collect();
        self.page(request, live, 100)
    }

    fn list_skills(&self, inner: &Inner, request: &HttpRequest) -> (u16, Value, Option<String>) {
        let skills = match query(request, "source") {
            Some("custom") | None => inner.skills.iter().map(show_skill).collect(),
            Some(_) => Vec::new(),
        };
        self.page(request, skills, 1000)
    }

    /// One page of `items`: `limit` (default 20, from 1 to `max`) from the cursor's offset. A
    /// cursor holds the offset and the query it was issued for, and is refused with another query.
    fn page(
        &self,
        request: &HttpRequest,
        items: Vec<Value>,
        max: usize,
    ) -> (u16, Value, Option<String>) {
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
                    Ok(offset) => offset,
                    Err(_) => return error(400, "invalid page cursor"),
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

    fn create(
        &self,
        inner: &mut Inner,
        config: Map<String, Value>,
    ) -> (u16, Value, Option<String>) {
        if config
            .get("name")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
        {
            return error(400, "name: field required");
        }
        if config.get("model").is_none_or(Value::is_null) {
            return error(400, "model: field required");
        }
        let config = with_defaults(config);
        if let Some(problem) = invalid(&config, inner) {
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

    fn update(
        &self,
        inner: &mut Inner,
        id: &str,
        update: Map<String, Value>,
    ) -> (u16, Value, Option<String>) {
        let Some(at) = inner.agents.iter().position(|a| a.id == id) else {
            return error(404, "agent not found");
        };
        let agent = &inner.agents[at];
        if agent.archived {
            return error(400, "archived agents are read-only");
        }
        if let Some(version) = update.get("version")
            && version.as_u64() != Some(agent.version)
        {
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
        if let Some(problem) = invalid(&next, inner) {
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

    fn upload(&self, inner: &mut Inner, request: &HttpRequest) -> (u16, Value, Option<String>) {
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
        let top: Vec<&str> = files
            .iter()
            .filter_map(|(p, _)| p.split('/').next())
            .collect();
        let one_dir = top.first().is_some_and(|dir| top.iter().all(|d| d == dir));
        let has_skill_md = files.iter().any(|(p, _)| {
            p.split_once('/')
                .is_some_and(|(_, rest)| rest == "SKILL.md")
        });
        if !one_dir || !has_skill_md {
            return error(400, "a skill is one directory holding SKILL.md");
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
        let (status, body, retry_after) = self.handle(request);
        let mut headers = vec![("content-type".to_string(), "application/json".to_string())];
        headers.extend(retry_after.map(|v| ("retry-after".to_string(), v)));
        Ok(HttpResponse {
            status,
            headers,
            body: serde_json::to_vec(&body).unwrap_or_default(),
        })
    }
}

/// An agent's members a create leaves out, filled with their defaults.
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
        config.entry(key).or_insert(default);
    }
    config
}

/// Why the API would refuse `config`: an MCP server no toolset references, or a skill reference
/// to a skill or version that doesn't exist.
fn invalid(config: &Map<String, Value>, inner: &Inner) -> Option<String> {
    let referenced: Vec<&str> = config
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|t| t["type"] == "mcp_toolset")
        .filter_map(|t| t["mcp_server_name"].as_str())
        .collect();
    for server in config
        .get("mcp_servers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let name = server["name"].as_str().unwrap_or_default();
        if !referenced.contains(&name) {
            return Some(format!(
                "mcp_servers: {name} isn't referenced by an mcp_toolset"
            ));
        }
    }
    for skill in config
        .get("skills")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if skill["type"] != "custom" {
            continue;
        }
        let Some(found) = inner
            .skills
            .iter()
            .find(|s| Some(s.id.as_str()) == skill["skill_id"].as_str())
        else {
            return Some("skills: skill not found".into());
        };
        if let Some(version) = skill["version"].as_str()
            && !found.versions.iter().any(|v| v == version)
        {
            return Some("skills: version not found".into());
        }
    }
    None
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

/// The API's error body (M6 spec §5.8).
fn error(status: u16, message: &str) -> (u16, Value, Option<String>) {
    let kind = match status {
        400 => "invalid_request_error",
        401 => "authentication_error",
        403 => "permission_error",
        404 => "not_found_error",
        409 => "conflict_error",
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

/// What's wrong with `request`'s headers (M6 spec §5.7), if anything.
fn missing_headers(request: &HttpRequest) -> Option<String> {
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
        let disposition = head
            .lines()
            .find_map(|l| l.strip_prefix("Content-Disposition: form-data; "))?;
        let field = |key: &str| {
            disposition
                .split("; ")
                .find_map(|kv| kv.strip_prefix(&format!("{key}=\"")))
                .and_then(|v| v.strip_suffix('"'))
                .map(str::to_string)
        };
        parts.push((field("name")?, field("filename"), content.to_string()));
    }
    Some(parts)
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

/// An HTTP/1.1 server on `127.0.0.1:0`, answering every request with `connection: close` and a
/// `content-length`, from a thread of the test. It routes each request by its bearer key, and
/// records every request it receives, in order. It stops when dropped.
pub struct FakeServer {
    url: String,
    workspaces: Arc<Vec<(Option<String>, Arc<FakeAccount>)>>,
    log: Arc<Mutex<Vec<HttpRequest>>>,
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

    /// Every request it received, in order, with every header (`authorization` included).
    pub fn requests(&self) -> Vec<HttpRequest> {
        self.log.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Every request it received as `METHOD path?query`.
    pub fn calls(&self) -> Vec<String> {
        self.requests().iter().map(call_line).collect()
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

fn answer(
    mut stream: TcpStream,
    workspaces: &[(Option<String>, Arc<FakeAccount>)],
    log: &Mutex<Vec<HttpRequest>>,
) {
    let Ok(reader) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(reader);
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let mut words = line.split_whitespace();
    let (method, target) = (
        words.next().unwrap_or_default(),
        words.next().unwrap_or_default(),
    );
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.trim_end().split_once(':') {
            headers.push((name.to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    let length = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    let (path, raw_query) = target.split_once('?').unwrap_or((target, ""));
    let query = raw_query
        .split('&')
        .filter(|kv| !kv.is_empty())
        .map(|kv| {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            (decode(k), decode(v))
        })
        .collect();
    let method = match method {
        "GET" => Method::Get,
        "POST" => Method::Post,
        _ => Method::Delete,
    };
    let request = HttpRequest {
        method,
        path: path.to_string(),
        query,
        headers,
        body,
    };
    log.lock()
        .unwrap_or_else(|p| p.into_inner())
        .push(request.clone());
    let key = header(&request, "authorization").and_then(|v| v.strip_prefix("Bearer "));
    let account = workspaces
        .iter()
        .find(|(k, _)| k.is_none() || k.as_deref() == key)
        .map(|(_, a)| a);
    let (status, headers, body) = match account {
        Some(account) => match account.send(&request) {
            Ok(response) => (response.status, response.headers, response.body),
            Err(_) => (500, Vec::new(), Vec::new()),
        },
        None => {
            let (status, body, _) = error(401, "invalid x-api-key");
            (
                status,
                vec![("content-type".into(), "application/json".into())],
                serde_json::to_vec(&body).unwrap_or_default(),
            )
        }
    };
    let mut out = format!("HTTP/1.1 {status} {}\r\n", reason(status));
    for (name, value) in headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str(&format!(
        "content-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    ));
    let _ = stream.write_all(out.as_bytes());
    let _ = stream.write_all(&body);
    let _ = stream.flush();
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        529 => "Overloaded",
        _ => "Status",
    }
}
