use std::collections::BTreeMap;

use escadre_provider::{
    AgentSpec, Budget, BuiltinRight, Diagnostic, Error, FileSystem, HostInfo, Location, Provider,
    ProviderContext, Resource, Result, Right, Rights, ToolSpec,
};
use indexmap::IndexMap;
use serde_json::json;

struct Minimal;
struct NoFs;

impl FileSystem for NoFs {
    fn read(&self, _path: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn write(&self, _path: &str, _content: &str) -> Result<()> {
        Ok(())
    }
    fn remove(&self, _path: &str, _prune_up_to: Option<&str>) -> Result<()> {
        Ok(())
    }
}

impl Provider for Minimal {
    fn name(&self) -> &str {
        "minimal"
    }
    fn check(&self, _agent: &AgentSpec) -> Vec<Diagnostic> {
        Vec::new()
    }
    fn render(&self, _agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
        Ok(Vec::new())
    }
    fn read(&self, _id: &str, _ctx: &ProviderContext) -> Result<Option<String>> {
        Ok(None)
    }
    fn write(&self, _resource: &Resource, _ctx: &ProviderContext) -> Result<()> {
        Ok(())
    }
    fn remove(&self, _id: &str, _ctx: &ProviderContext) -> Result<()> {
        Ok(())
    }
}

fn agent() -> AgentSpec {
    AgentSpec {
        name: "reviewer".into(),
        provider: "minimal".into(),
        model: None,
        workspace: None,
        role: "Review.\n".into(),
        skills: vec![],
        tools: vec![],
        rights: Rights::default(),
        budget: None,
    }
}

#[test]
fn a_provider_only_implements_the_required_methods() {
    let provider: Box<dyn Provider> = Box::new(Minimal);
    let ctx = ProviderContext {
        fs: &NoFs,
        home: "/home/test".into(),
        env: Default::default(),
    };
    assert_eq!(provider.name(), "minimal");
    assert_eq!(provider.inspect(&agent(), &ctx), Ok(vec![]));
    assert!(provider.owns("mem:/anything"));
}

#[test]
fn serializes_contract_types_with_the_spec_field_names() {
    let mut env = IndexMap::new();
    env.insert("TOKEN".to_string(), "${GITHUB_TOKEN}".to_string());
    let spec = AgentSpec {
        model: Some("opus".into()),
        workspace: Some("/w".into()),
        tools: vec![
            ToolSpec::Stdio {
                name: "github".into(),
                command: "npx".into(),
                args: vec![],
                env,
            },
            ToolSpec::Http {
                name: "docs".into(),
                url: "https://x".into(),
                headers: IndexMap::new(),
            },
        ],
        rights: Rights {
            allow: vec![Right::Builtin(BuiltinRight::FilesRead)],
            ask: vec![Right::Mcp {
                tool: "github".into(),
                name: "*".into(),
            }],
            deny: vec![],
        },
        budget: Some(Budget {
            amount: 50.0,
            currency: "usd".into(),
            period: "month".into(),
        }),
        ..agent()
    };
    let value = serde_json::to_value(&spec).unwrap();
    assert_eq!(
        value,
        json!({
            "name": "reviewer", "provider": "minimal", "model": "opus", "workspace": "/w",
            "role": "Review.\n", "skills": [],
            "tools": [
                { "transport": "stdio", "name": "github", "command": "npx", "args": [], "env": { "TOKEN": "${GITHUB_TOKEN}" } },
                { "transport": "http", "name": "docs", "url": "https://x", "headers": {} }
            ],
            "rights": {
                "allow": [{ "kind": "builtin", "name": "files.read" }],
                "ask": [{ "kind": "mcp", "tool": "github", "name": "*" }],
                "deny": []
            },
            "budget": { "amount": 50.0, "currency": "usd", "period": "month" }
        })
    );
    assert_eq!(serde_json::from_value::<AgentSpec>(value).unwrap(), spec);
    assert_eq!(serde_json::to_value(agent()).unwrap().get("model"), None);
}

#[test]
fn builds_diagnostics_and_skips_unset_fields() {
    let d = Diagnostic::error(
        "claude-code/needs-workspace",
        "claude-code needs a workspace",
    )
    .with_fix("add workspace: ./agents/reviewer")
    .with_agent("reviewer")
    .with_path(vec!["agents".into(), "reviewer".into(), 0.into()])
    .with_location(Location {
        file: "escadre.yaml".into(),
        line: 4,
        col: 5,
    });
    assert_eq!(
        serde_json::to_value(&d).unwrap(),
        json!({
            "severity": "error", "code": "claude-code/needs-workspace", "message": "claude-code needs a workspace",
            "fix": "add workspace: ./agents/reviewer", "agent": "reviewer", "path": ["agents", "reviewer", 0],
            "location": { "file": "escadre.yaml", "line": 4, "col": 5 }
        })
    );
    assert_eq!(
        serde_json::to_value(Diagnostic::warning("x/y", "careful")).unwrap(),
        json!({ "severity": "warning", "code": "x/y", "message": "careful" })
    );
    assert!(d.is_error());
}

#[test]
fn turns_errors_into_diagnostics() {
    let diagnostic = Diagnostic::error("state/version", "too new");
    assert_eq!(Error::from(diagnostic.clone()).to_string(), "too new");
    assert_eq!(
        Error::from(diagnostic.clone()).into_diagnostic("io/failed"),
        diagnostic
    );
    assert_eq!(
        Error::Message("disk full".into()).into_diagnostic("apply/failed"),
        Diagnostic::error("apply/failed", "disk full")
    );
}

#[test]
fn adds_an_optional_host_to_diagnostics() {
    let d = Diagnostic::error("ssh/failed", "command failed on ci-1.internal: boom")
        .with_agent("reviewer")
        .with_host("ci-1.internal");
    assert_eq!(d.host.as_deref(), Some("ci-1.internal"));
    assert_eq!(
        serde_json::to_value(&d).unwrap(),
        json!({
            "severity": "error", "code": "ssh/failed", "message": "command failed on ci-1.internal: boom",
            "agent": "reviewer", "host": "ci-1.internal"
        })
    );
    let m1: Diagnostic =
        serde_json::from_value(json!({ "severity": "warning", "code": "x/y", "message": "m" }))
            .unwrap();
    assert_eq!(m1, Diagnostic::warning("x/y", "m"));
}

#[test]
fn providers_read_no_environment_unless_they_say_so() {
    let provider: Box<dyn Provider> = Box::new(Minimal);
    assert!(provider.env().is_empty());
}

#[test]
fn renders_for_the_host_a_context_describes() {
    let env = BTreeMap::from([("CODEX_HOME".to_string(), "/opt/codex".to_string())]);
    let ctx = ProviderContext {
        fs: &NoFs,
        home: "/home/test".into(),
        env: env.clone(),
    };
    let host = ctx.host();
    assert_eq!(
        host,
        HostInfo {
            home: "/home/test".into(),
            env
        }
    );
    assert_eq!(
        serde_json::to_value(&host).unwrap(),
        json!({ "home": "/home/test", "env": { "CODEX_HOME": "/opt/codex" } })
    );
    let provider: Box<dyn Provider> = Box::new(Minimal);
    assert_eq!(provider.render(&agent(), &host), Ok(vec![]));
}
