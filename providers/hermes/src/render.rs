//! What a Hermes agent is made of (M5 spec §4): `SOUL.md`, Escadre's block of `config.yaml`, the
//! agent's skills, and one block of `.env` per channel, all in its profile.

use std::collections::BTreeMap;

use escadre_provider::{
    AgentSpec, ChannelSpec, Error, HostInfo, Resource, Result, Secret, ToolSpec, block_id,
};

use crate::check;
use crate::paths::{RESERVED, profile, tilde};
use crate::rights::{kept_tools, platform_toolsets, toolsets_off};
use crate::yaml::{self, Yaml};

pub const MANAGED_HEADER: &str = "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\n";
/// The block of `config.yaml` Escadre owns.
pub const SETTINGS: &str = "settings";

/// Refuses, with `check`'s diagnostic, what `check` refuses and Hermes's ids can't hold: the
/// `default` profile, and a skill file whose path holds a `#`, which would read as a block id.
pub fn render(agent: &AgentSpec, host: &HostInfo) -> Result<Vec<Resource>> {
    let name = agent.name.as_str();
    let profile = profile(name, &host.home, &host.env).map_err(Error::Diagnostic)?;
    if name == RESERVED {
        return Err(Error::from(check::reserved_name(name)));
    }
    let dir = profile.dir.as_str();
    let shown = tilde(dir, &host.home);
    let file = |relative: String, content: String| Resource {
        id: format!("file:{dir}/{relative}"),
        label: format!("{shown}/{relative}"),
        content,
        channel: None,
        uploads: Vec::new(),
    };
    let mut resources = vec![
        file(
            "SOUL.md".into(),
            format!("{MANAGED_HEADER}{}\n", agent.role.trim_end_matches('\n')),
        ),
        Resource {
            id: block_id(&format!("{dir}/config.yaml"), SETTINGS),
            label: format!("{shown}/config.yaml ({SETTINGS})"),
            content: yaml::mapping(&settings(agent, dir)),
            channel: None,
            uploads: Vec::new(),
        },
    ];
    for (index, skill) in agent.skills.iter().enumerate() {
        for skill_file in &skill.files {
            if skill.name.contains('#') || skill_file.path.contains('#') {
                return Err(Error::from(check::skill_hash(
                    name, index, skill, skill_file,
                )));
            }
            resources.push(file(
                format!("escadre-skills/{}/{}", skill.name, skill_file.path),
                skill_file.content.clone(),
            ));
        }
    }
    for channel in &agent.channels {
        let block = format!("channels.{}", channel.name());
        resources.push(Resource {
            id: block_id(&format!("{dir}/.env"), &block),
            label: format!("{shown}/.env ({block})"),
            content: env_block(channel, &agent.vars),
            channel: Some(channel.name().to_string()),
            uploads: Vec::new(),
        });
    }
    Ok(resources)
}

/// The top-level keys of the block, in order, each only when it applies.
pub fn settings(agent: &AgentSpec, profile: &str) -> Vec<(String, Yaml)> {
    let section = |name: &str, key: &str, value: Yaml| {
        (name.to_string(), Yaml::Map(vec![(key.to_string(), value)]))
    };
    let mut block = Vec::new();
    if let Some(model) = &agent.model {
        block.push(section("model", "default", Yaml::Str(model.clone())));
    }
    if let Some(workspace) = &agent.workspace {
        block.push(section("terminal", "cwd", Yaml::Str(workspace.clone())));
    }
    if !agent.skills.is_empty() {
        let dir = format!("{profile}/escadre-skills");
        block.push(section("skills", "external_dirs", Yaml::List(vec![dir])));
    }
    let off = toolsets_off(agent);
    if !off.is_empty() {
        let platforms = platform_toolsets(&off)
            .into_iter()
            .map(|(platform, sets)| {
                let sets = sets.into_iter().map(str::to_string).collect();
                (platform.to_string(), Yaml::List(sets))
            })
            .collect();
        block.push(("platform_toolsets".into(), Yaml::Map(platforms)));
    }
    let servers: Vec<(String, Yaml)> = kept_tools(agent)
        .map(|tool| (tool.name().to_string(), server(tool, &agent.vars)))
        .collect();
    if !servers.is_empty() {
        block.push(("mcp_servers".into(), Yaml::Map(servers)));
    }
    block
}

/// One `mcp_servers` entry. Variables in `env` and `headers` values are written in.
fn server(tool: &ToolSpec, vars: &BTreeMap<String, Secret>) -> Yaml {
    let mut entries = Vec::new();
    match tool {
        ToolSpec::Stdio {
            command, args, env, ..
        } => {
            entries.push(("command".to_string(), Yaml::Str(command.clone())));
            if !args.is_empty() {
                entries.push(("args".into(), Yaml::List(args.clone())));
            }
            if !env.is_empty() {
                entries.push(("env".into(), filled(env, vars)));
            }
        }
        ToolSpec::Http { url, headers, .. } => {
            entries.push(("url".to_string(), Yaml::Str(url.clone())));
            if !headers.is_empty() {
                entries.push(("headers".into(), filled(headers, vars)));
            }
        }
    }
    Yaml::Map(entries)
}

/// `values` with their variables written in.
fn filled<'a>(
    values: impl IntoIterator<Item = (&'a String, &'a String)>,
    vars: &BTreeMap<String, Secret>,
) -> Yaml {
    let entries = values
        .into_iter()
        .map(|(k, v)| (k.clone(), Yaml::Str(fill(v, vars))));
    Yaml::Map(entries.collect())
}

/// `value` with each `${NAME}` replaced by `vars[NAME]`: the value, or its placeholder.
fn fill(value: &str, vars: &BTreeMap<String, Secret>) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else { break };
        out.push_str(&rest[..start]);
        match vars.get(&after[..end]) {
            Some(secret) => out.push_str(secret.expose()),
            None => out.push_str(&rest[start..start + end + 3]),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// A channel's lines in the profile's `.env` (M5 spec §4.3), values unquoted.
pub(crate) fn env_block(channel: &ChannelSpec, vars: &BTreeMap<String, Secret>) -> String {
    let value = |var: &str| {
        vars.get(var)
            .cloned()
            .unwrap_or_else(|| Secret::placeholder(var))
            .expose()
            .to_string()
    };
    let users = channel.users().join(",");
    match channel {
        ChannelSpec::Slack {
            token, app_token, ..
        } => format!(
            "SLACK_BOT_TOKEN={}\nSLACK_APP_TOKEN={}\nSLACK_ALLOWED_USERS={users}\n",
            value(token),
            value(app_token)
        ),
        ChannelSpec::Telegram { token, .. } => format!(
            "TELEGRAM_BOT_TOKEN={}\nTELEGRAM_ALLOWED_USERS={users}\n",
            value(token)
        ),
    }
}
