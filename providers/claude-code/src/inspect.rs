use escadre_provider::{AgentSpec, Diagnostic, ProviderContext};
use serde_json::Value;

/// Read-only warnings about host settings that widen or override what Escadre writes.
pub fn inspect(agent: &AgentSpec, ctx: &ProviderContext) -> Vec<Diagnostic> {
    let name = agent.name.as_str();
    let warn = |code: &str, message: String, fix: String| {
        Diagnostic::warning(code, message)
            .with_fix(fix)
            .with_agent(name)
            .with_path(vec!["agents".into(), name.into()])
    };
    let mut found = Vec::new();
    if let Some(workspace) = &agent.workspace {
        if let Ok(Some(_)) = ctx
            .fs
            .read(&format!("{workspace}/.claude/settings.local.json"))
        {
            found.push(warn(
                "claude-code/local-settings",
                ".claude/settings.local.json overrides what Escadre writes in this workspace"
                    .into(),
                "delete it, or move its rules into escadre.yaml".into(),
            ));
        }
    }
    let dir = match ctx.env.get("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        Some(dir) => dir.trim_end_matches('/').to_string(),
        None => format!("{}/.claude", ctx.home.trim_end_matches('/')),
    };
    let path = format!("{dir}/settings.json");
    let rules = match ctx.fs.read(&path) {
        Ok(Some(text)) => user_rules(&text),
        _ => Vec::new(),
    };
    if !rules.is_empty() {
        found.push(warn(
            "claude-code/user-rights",
            format!("your user settings also allow: {}", rules.join(", ")),
            format!("remove them from {path}, or deny them in escadre.yaml"),
        ));
    }
    found
}

/// `permissions.allow` and `permissions.ask` rules in file order, deduplicated. Invalid JSON gives none.
fn user_rules(text: &str) -> Vec<String> {
    let Ok(settings) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let Some(permissions) = settings.get("permissions").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut rules: Vec<String> = Vec::new();
    for (key, list) in permissions {
        if key != "allow" && key != "ask" {
            continue;
        }
        for rule in list
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if !rules.iter().any(|r| r == rule) {
                rules.push(rule.to_string());
            }
        }
    }
    rules
}
