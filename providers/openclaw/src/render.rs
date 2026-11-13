//! What an OpenClaw agent is made of (M4 spec §7.2): its workspace files, its entry in
//! `openclaw.json`, and per channel an account and the bindings that route it to the agent.

use escadre_provider::kit::json_keys::{Pointer, Segment, canonical, key_id};
use escadre_provider::{
    AgentSpec, ChannelSpec, Diagnostic, Error, HostInfo, Resource, Result, Secret,
};
use serde_json::{Map, Value, json};

use crate::check;
use crate::paths::{config_file, tilde};

pub const AGENTS_MD_HEADER: &str = "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\n";

pub fn render(agent: &AgentSpec, host: &HostInfo) -> Result<Vec<Resource>> {
    let name = agent.name.as_str();
    let workspace = agent.workspace.as_deref().ok_or_else(|| {
        Error::from(Diagnostic::error(
            "openclaw/needs-workspace",
            "openclaw needs a workspace",
        ))
    })?;
    let config = config_file(&host.home, &host.env).map_err(|variable| {
        Error::from(
            Diagnostic::error(
                "openclaw/relative-home",
                format!("{variable} on this host isn't an absolute path"),
            )
            .with_fix("set it to an absolute path")
            .with_agent(name)
            .with_path(vec!["agents".into(), name.into()]),
        )
    })?;
    let shown = tilde(&config, &host.home);
    // Only key ids hold a `#` (`target`): a workspace file whose id would hold one is refused, never
    // written, with `check`'s diagnostic for it.
    let file = |label: String, content: String, refused: &dyn Fn() -> Diagnostic| {
        let id = format!("file:{workspace}/{label}");
        if id.contains('#') {
            return Err(Error::from(refused()));
        }
        Ok(Resource {
            id,
            label,
            content,
            channel: None,
            uploads: Vec::new(),
        })
    };
    let key = |segments: Vec<Segment>, content: Value, channel: Option<&str>| -> Result<Resource> {
        let at = Pointer(segments);
        let label = match &at.0[..] {
            [Segment::Key(bindings), Segment::Select { value, .. }] if bindings == "bindings" => {
                let marker = value.strip_prefix("escadre:").unwrap_or(value);
                format!("{shown} (bindings: {})", marker.replacen(':', " ", 1))
            }
            _ => format!("{shown} ({})", at.dotted()),
        };
        Ok(Resource {
            id: key_id(&config, &at)?,
            label,
            content: canonical(&content),
            channel: channel.map(str::to_string),
            uploads: Vec::new(),
        })
    };
    let k = |s: &str| Segment::Key(s.to_string());

    let mut resources = vec![file(
        "AGENTS.md".into(),
        format!("{AGENTS_MD_HEADER}{}\n", agent.role.trim_end_matches('\n')),
        &|| check::workspace_hash(name),
    )?];
    for (index, skill) in agent.skills.iter().enumerate() {
        for skill_file in &skill.files {
            resources.push(file(
                format!("skills/{}/{}", skill.name, skill_file.path),
                skill_file.content.clone(),
                &|| check::skill_hash(name, index, skill, skill_file),
            )?);
        }
    }
    let mut entry = Map::new();
    entry.insert("contextInjection".into(), json!("always"));
    if let Some(model) = &agent.model {
        entry.insert("model".into(), json!(model));
    }
    entry.insert("workspace".into(), json!(workspace));
    resources.push(key(
        vec![k("agents"), k("entries"), k(name)],
        Value::Object(entry),
        None,
    )?);

    // A variable missing from `vars` renders its placeholder, which never holds a value.
    let value = |var: &str| match agent.vars.get(var) {
        Some(secret) => secret.expose().to_string(),
        None => Secret::placeholder(var).expose().to_string(),
    };
    for channel in &agent.channels {
        let c = channel.name();
        let kind = channel.kind().as_str();
        let account = match channel {
            ChannelSpec::Slack {
                token, app_token, ..
            } => json!({ "appToken": value(app_token), "botToken": value(token) }),
            ChannelSpec::Telegram { token, .. } => json!({ "botToken": value(token) }),
        };
        resources.push(key(
            vec![k("channels"), k(kind), k("accounts"), k(c)],
            account,
            Some(c),
        )?);
        let binding = |marker: String, peer: Option<Value>| {
            let mut matched = json!({ "accountId": c, "channel": kind });
            if let (Some(peer), Value::Object(map)) = (peer, &mut matched) {
                map.insert("peer".into(), peer);
            }
            let content = json!({ "agentId": name, "comment": marker, "match": matched });
            let at = vec![
                k("bindings"),
                Segment::Select {
                    member: "comment".into(),
                    value: marker,
                },
            ];
            key(at, content, Some(c))
        };
        let places = channel.places();
        if places.is_empty() {
            resources.push(binding(format!("escadre:{c}"), None)?);
        }
        let peer_kind = match channel {
            ChannelSpec::Slack { .. } => "channel",
            ChannelSpec::Telegram { .. } => "group",
        };
        for place in places {
            resources.push(binding(
                format!("escadre:{c}:{place}"),
                Some(json!({ "id": place, "kind": peer_kind })),
            )?);
        }
    }
    Ok(resources)
}
