use escadre_provider::{AgentSpec, BuiltinRight, Diagnostic, Error, Resource, Result, Right};
use serde_json::{Map, Value};

pub fn to_permission_rule(right: &Right) -> String {
    match right {
        Right::Builtin(BuiltinRight::Shell) => "Bash".to_string(),
        Right::Builtin(BuiltinRight::FilesRead) => "Read".to_string(),
        Right::Builtin(BuiltinRight::FilesWrite) => "Edit".to_string(),
        Right::Builtin(BuiltinRight::WebFetch) => "WebFetch".to_string(),
        Right::Builtin(BuiltinRight::WebSearch) => "WebSearch".to_string(),
        Right::Mcp { tool, name } if name == "*" => format!("mcp__{tool}"),
        Right::Mcp { tool, name } => format!("mcp__{tool}__{name}"),
    }
}

pub fn render(agent: &AgentSpec) -> Result<Vec<Resource>> {
    let workspace = agent.workspace.as_ref().ok_or_else(|| {
        Error::Diagnostic(Box::new(
            Diagnostic::error(
                "claude-code/needs-workspace",
                "claude-code needs a workspace",
            )
            .with_agent(&agent.name)
            .with_path(vec!["agents".into(), agent.name.clone().into()]),
        ))
    })?;

    let mut resources = Vec::new();

    // 1. CLAUDE.md
    let role = agent.role.trim_end_matches('\n');
    let claude_md = format!("<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\n{role}\n");
    resources.push(Resource {
        id: format!("file:{workspace}/CLAUDE.md"),
        label: "CLAUDE.md".into(),
        content: claude_md,
    });

    // 2. .claude/settings.json
    let mut settings = Map::new();
    if let Some(model) = &agent.model {
        settings.insert("model".into(), Value::String(model.clone()));
    }
    let mut permissions = Map::new();
    permissions.insert("defaultMode".into(), Value::String("default".into()));
    if !agent.rights.allow.is_empty() {
        let allow: Vec<Value> = agent
            .rights
            .allow
            .iter()
            .map(|r| Value::String(to_permission_rule(r)))
            .collect();
        permissions.insert("allow".into(), Value::Array(allow));
    }
    if !agent.rights.ask.is_empty() {
        let ask: Vec<Value> = agent
            .rights
            .ask
            .iter()
            .map(|r| Value::String(to_permission_rule(r)))
            .collect();
        permissions.insert("ask".into(), Value::Array(ask));
    }
    if !agent.rights.deny.is_empty() {
        let deny: Vec<Value> = agent
            .rights
            .deny
            .iter()
            .map(|r| Value::String(to_permission_rule(r)))
            .collect();
        permissions.insert("deny".into(), Value::Array(deny));
    }
    settings.insert("permissions".into(), Value::Object(permissions));
    if !agent.tools.is_empty() {
        let enabled: Vec<Value> = agent
            .tools
            .iter()
            .map(|t| Value::String(t.name().into()))
            .collect();
        settings.insert("enabledMcpjsonServers".into(), Value::Array(enabled));
    }
    resources.push(Resource {
        id: format!("file:{workspace}/.claude/settings.json"),
        label: ".claude/settings.json".into(),
        content: serde_json::to_string_pretty(&Value::Object(settings))
            .map_err(|e| Error::Message(e.to_string()))?
            + "\n",
    });

    // 3. .mcp.json
    if !agent.tools.is_empty() {
        let mut mcp_servers = Map::new();
        for tool in &agent.tools {
            let mut server = Map::new();
            match tool {
                escadre_provider::ToolSpec::Stdio {
                    name,
                    command,
                    args,
                    env,
                } => {
                    server.insert("command".into(), Value::String(command.clone()));
                    if !args.is_empty() {
                        let args_array: Vec<Value> =
                            args.iter().map(|a| Value::String(a.clone())).collect();
                        server.insert("args".into(), Value::Array(args_array));
                    }
                    if !env.is_empty() {
                        let env_obj: Map<String, Value> = env
                            .iter()
                            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                            .collect();
                        server.insert("env".into(), Value::Object(env_obj));
                    }
                    mcp_servers.insert(name.clone(), Value::Object(server));
                }
                escadre_provider::ToolSpec::Http { name, url, headers } => {
                    server.insert("type".into(), Value::String("http".into()));
                    server.insert("url".into(), Value::String(url.clone()));
                    if !headers.is_empty() {
                        let headers_obj: Map<String, Value> = headers
                            .iter()
                            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                            .collect();
                        server.insert("headers".into(), Value::Object(headers_obj));
                    }
                    mcp_servers.insert(name.clone(), Value::Object(server));
                }
            }
        }
        let mut mcp_json = Map::new();
        mcp_json.insert("mcpServers".into(), Value::Object(mcp_servers));
        resources.push(Resource {
            id: format!("file:{workspace}/.mcp.json"),
            label: ".mcp.json".into(),
            content: serde_json::to_string_pretty(&Value::Object(mcp_json))
                .map_err(|e| Error::Message(e.to_string()))?
                + "\n",
        });
    }

    // 4. Skills
    for skill in &agent.skills {
        for file in &skill.files {
            resources.push(Resource {
                id: format!(
                    "file:{workspace}/.claude/skills/{}/{}",
                    skill.name, file.path
                ),
                label: format!(".claude/skills/{}/{}", skill.name, file.path),
                content: file.content.clone(),
            });
        }
    }

    Ok(resources)
}
