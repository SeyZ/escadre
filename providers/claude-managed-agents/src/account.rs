//! Requests to the account (M6 spec §5.7, §5.8) and its listing (§5.1): every agent and custom
//! skill, read once per account and command, then kept up to date by Escadre's own writes.

use escadre_provider::http::{HttpRequest, Method};
use escadre_provider::{Diagnostic, Error, ProviderContext, Result};
use serde_json::Value;

use crate::{AGENTS_BETA, ANTHROPIC_VERSION, P};

/// What one account holds, as listed.
#[derive(Clone, Debug, Default)]
pub struct Listing {
    /// Live agents, as the API returned them.
    pub agents: Vec<Value>,
    /// Custom skills, as the API returned them.
    pub skills: Vec<Value>,
}

impl Listing {
    /// The one live agent tagged `escadre_agent: <agent>`: `None` without one, `duplicate-agent`
    /// with several.
    pub fn agent(&self, agent: &str) -> Result<Option<&Value>> {
        let tagged: Vec<&Value> = self
            .agents
            .iter()
            .filter(|a| a["metadata"]["escadre_agent"].as_str() == Some(agent))
            .collect();
        match tagged.as_slice() {
            [] => Ok(None),
            [one] => Ok(Some(one)),
            many => Err(duplicate(agent, many).into()),
        }
    }

    pub fn skill(&self, id: &str) -> Option<&Value> {
        self.skills.iter().find(|s| s["id"].as_str() == Some(id))
    }

    /// Replaces the listed agent with `agent`'s id, or adds it.
    pub fn put_agent(&mut self, agent: Value) {
        self.agents.retain(|a| a["id"] != agent["id"]);
        self.agents.push(agent);
    }
}

/// `claude-managed-agents/duplicate-agent` (M6 spec §5.9).
fn duplicate(agent: &str, many: &[&Value]) -> Diagnostic {
    let ids: Vec<&str> = many.iter().filter_map(|a| a["id"].as_str()).collect();
    Diagnostic::error(
        format!("{P}/duplicate-agent"),
        format!(
            "{} agents in this account are tagged escadre_agent={agent}: {}",
            ids.len(),
            ids.join(", ")
        ),
    )
    .with_fix("archive the extra ones in the account")
    .with_path(vec!["agents".into(), agent.into()])
}

/// `claude-managed-agents/api` for a body that isn't the JSON expected.
pub fn unreadable(status: u16) -> Error {
    Diagnostic::error(
        format!("{P}/api"),
        format!("the Claude API sent a response Escadre can't read (status {status})"),
    )
    .into()
}

/// Whether `item` is an object with an id: the shape of every listed agent and skill, which
/// Escadre compares by id.
pub fn has_id(item: &Value) -> bool {
    item["id"].as_str().is_some_and(|id| !id.is_empty())
}

/// Whether `id` can go in a path: letters, digits, `_` and `-`, so no id an answer holds can take
/// a request out of `/v1/agents` or `/v1/skills`.
pub fn is_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Object keys sorted by code point at every depth, compact: request bodies.
pub fn sorted_json(value: &Value) -> Vec<u8> {
    fn sorted(value: &Value) -> Value {
        match value {
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                Value::Object(
                    keys.into_iter()
                        .map(|k| (k.clone(), sorted(&map[k])))
                        .collect(),
                )
            }
            Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
            other => other.clone(),
        }
    }
    // A `Value` always serializes.
    serde_json::to_vec(&sorted(value)).unwrap_or_default()
}

/// What a request is for, so its failure reads right.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Purpose<'a> {
    Other,
    /// A versioned update of this agent: a `409` is `conflict`.
    Update(&'a str),
}

/// Sends a request with the headers of M6 spec §5.7 and returns the JSON object of a `2xx`
/// answer. `body` is its content type and bytes.
pub fn send(
    ctx: &ProviderContext,
    method: Method,
    path: &str,
    query: &[(&str, &str)],
    body: Option<(&str, Vec<u8>)>,
    purpose: Purpose,
) -> Result<Value> {
    let account = ctx
        .account
        .as_ref()
        .ok_or_else(|| Error::Message(format!("{P} reaches agents only in an account")))?;
    let http = ctx.http.ok_or_else(|| {
        Error::Message(format!(
            "{P} needs the value of {} to reach the account",
            account.key_var
        ))
    })?;
    let mut headers = vec![
        (
            "anthropic-version".to_string(),
            ANTHROPIC_VERSION.to_string(),
        ),
        ("accept".to_string(), "application/json".to_string()),
    ];
    if path.starts_with("/v1/agents") {
        headers.push(("anthropic-beta".into(), AGENTS_BETA.into()));
    }
    let mut bytes = Vec::new();
    if let Some((content_type, body)) = body {
        headers.push(("content-type".into(), content_type.into()));
        bytes = body;
    }
    let response = http.send(&HttpRequest {
        method,
        path: path.into(),
        query: query
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        headers,
        body: bytes,
    })?;
    let status = response.status;
    let json = serde_json::from_slice::<Value>(&response.body).ok();
    if (200..300).contains(&status) {
        return json
            .filter(Value::is_object)
            .ok_or_else(|| unreadable(status));
    }
    if status == 401 {
        return Err(Diagnostic::error(
            format!("{P}/unauthorized"),
            format!("the Claude API rejected the key in {}", account.key_var),
        )
        .with_fix("check its value in your environment or .env")
        .into());
    }
    if let (409, Purpose::Update(agent)) = (status, purpose) {
        return Err(Diagnostic::error(
            format!("{P}/conflict"),
            format!("{agent} changed in the account while Escadre was applying"),
        )
        .with_fix("run escadre plan again")
        .into());
    }
    let json = json.unwrap_or_default();
    let (Some(kind), Some(message)) = (
        json["error"]["type"].as_str(),
        json["error"]["message"].as_str(),
    ) else {
        return Err(unreadable(status));
    };
    let request = json["request_id"]
        .as_str()
        .map(|id| format!(" (request {id})"))
        .unwrap_or_default();
    let d = Diagnostic::error(
        format!("{P}/api"),
        format!("the Claude API answered {status} {kind}: {message}{request}"),
    );
    Err(match message.to_ascii_lowercase().contains("workspace") {
        true => d.with_fix("use an API key created for that workspace"),
        false => d,
    }
    .into())
}

/// The message of a failed request, for a warning.
pub fn message_of(error: &Error) -> String {
    match error {
        Error::Diagnostic(d) => d.message.clone(),
        Error::Message(m) => m.clone(),
    }
}

/// The most pages one listing reads: 100,000 agents or skills at 100 a page. A server that keeps
/// sending new cursors past it would never let a command end.
const MAX_PAGES: usize = 1000;

/// Every page of `path` with `query`, then `page=<next_page>` while there is one (M6 spec §5.1).
fn pages(ctx: &ProviderContext, path: &str, query: &[(&str, &str)]) -> Result<Vec<Value>> {
    let mut items = Vec::new();
    let mut used: Vec<String> = Vec::new();
    loop {
        let mut q: Vec<(&str, &str)> = query.to_vec();
        if let Some(cursor) = used.last() {
            q.push(("page", cursor));
        }
        let page = send(ctx, Method::Get, path, &q, None, Purpose::Other)?;
        let Some(data) = page["data"].as_array() else {
            return Err(unreadable(200));
        };
        items.extend(data.iter().cloned());
        match page.get("next_page") {
            Some(Value::String(next)) if !next.is_empty() => {
                if used.contains(next) {
                    return Err(Diagnostic::error(
                        format!("{P}/api"),
                        "the Claude API returned the same page twice",
                    )
                    .into());
                }
                if used.len() + 1 >= MAX_PAGES {
                    return Err(Diagnostic::error(
                        format!("{P}/api"),
                        format!("the Claude API returned more than {MAX_PAGES} pages"),
                    )
                    .into());
                }
                used.push(next.clone());
            }
            None | Some(Value::Null) | Some(Value::String(_)) => return Ok(items),
            Some(_) => return Err(unreadable(200)),
        }
    }
}

/// Lists the account: live agents, then custom skills. Every item must be an object with an id,
/// or the listing can't be used; whether an id can go in a path is checked where it would.
pub fn list(ctx: &ProviderContext) -> Result<Listing> {
    let agents = pages(ctx, "/v1/agents", &[("limit", "100")])?;
    let skills = pages(ctx, "/v1/skills", &[("source", "custom"), ("limit", "100")])?;
    let usable = |list: &[Value]| list.iter().all(has_id);
    if !usable(&agents) || !usable(&skills) {
        return Err(unreadable(200));
    }
    Ok(Listing { agents, skills })
}
