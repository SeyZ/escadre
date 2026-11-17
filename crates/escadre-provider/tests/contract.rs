use std::collections::BTreeMap;

use escadre_provider::{
    AgentSpec, Budget, BuiltinRight, Capabilities, ChangeAction, ChannelKind, ChannelSpec,
    ChannelSupport, ChannelTypeSupport, Diagnostic, Error, FileSystem, HostInfo, Location,
    Provider, ProviderContext, Resource, Result, Right, Rights, Secret, Support, ToolSpec,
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
        ..Default::default()
    }
}

#[test]
fn a_provider_only_implements_the_required_methods() {
    let provider: Box<dyn Provider> = Box::new(Minimal);
    let ctx = ProviderContext {
        env_present: Default::default(),
        fs: &NoFs,
        home: "/home/test".into(),
        env: Default::default(),
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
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
        env_present: Default::default(),
        fs: &NoFs,
        home: "/home/test".into(),
        env: env.clone(),
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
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

fn slack(name: &str) -> ChannelSpec {
    ChannelSpec::Slack {
        name: name.into(),
        token: "SLACK_BOT_TOKEN".into(),
        app_token: "SLACK_APP_TOKEN".into(),
        channel: None,
        users: vec![],
        dm_only: false,
    }
}

#[test]
fn describes_channels_by_their_variable_names() {
    let support = slack("support");
    assert_eq!(
        serde_json::to_value(&support).unwrap(),
        json!({ "type": "slack", "name": "support", "token": "SLACK_BOT_TOKEN", "appToken": "SLACK_APP_TOKEN" })
    );
    let alerts = ChannelSpec::Telegram {
        name: "alerts".into(),
        token: "ALERTS_BOT_TOKEN".into(),
        chats: vec!["-1001234567890".into()],
        users: vec!["123456789".into()],
        dm_only: true,
    };
    let wire = json!({ "type": "telegram", "name": "alerts", "token": "ALERTS_BOT_TOKEN", "chats": ["-1001234567890"], "users": ["123456789"], "dmOnly": true });
    assert_eq!(serde_json::to_value(&alerts).unwrap(), wire);
    assert_eq!(serde_json::from_value::<ChannelSpec>(wire).unwrap(), alerts);
    assert_eq!(
        (support.name(), support.kind(), support.bot()),
        ("support", ChannelKind::Slack, "SLACK_BOT_TOKEN")
    );
    assert_eq!(
        support.secret_vars(),
        ["SLACK_BOT_TOKEN", "SLACK_APP_TOKEN"]
    );
    assert!(support.places().is_empty() && support.users().is_empty() && !support.dm_only());
    assert_eq!(alerts.secret_vars(), ["ALERTS_BOT_TOKEN"]);
    assert_eq!(alerts.places(), ["-1001234567890"]);
    assert_eq!(alerts.users(), ["123456789"]);
    assert!(alerts.dm_only());
    assert_eq!(alerts.kind().as_str(), "telegram");
    assert_eq!(alerts.kind().title(), "Telegram");
    let limited = ChannelSpec::Slack {
        name: "help".into(),
        token: "HELP_BOT_TOKEN".into(),
        app_token: "HELP_APP_TOKEN".into(),
        channel: Some("C0123456789".into()),
        users: vec!["U024BE7LH".into()],
        dm_only: false,
    };
    assert_eq!(limited.places(), ["C0123456789"]);
    assert_eq!(limited.users(), ["U024BE7LH"]);
}

#[test]
fn never_shows_a_secret() {
    let token = Secret::new("xoxb-canary-4f1d9c".into());
    assert_eq!(format!("{token:?}"), "Secret(***)");
    assert_eq!(token.expose(), "xoxb-canary-4f1d9c");
    assert!(!token.is_placeholder());
    let placeholder = Secret::placeholder("SLACK_BOT_TOKEN");
    assert_eq!(placeholder.expose(), "${SLACK_BOT_TOKEN}");
    assert!(placeholder.is_placeholder());
    assert_eq!(
        serde_json::to_value(&token).unwrap(),
        json!("xoxb-canary-4f1d9c")
    );

    let resource = Resource {
        id: "file:/w/a.json".into(),
        label: "a.json".into(),
        content: "xoxb-canary-4f1d9c".into(),
        channel: Some("support".into()),
        uploads: Vec::new(),
    };
    assert_eq!(
        format!("{resource:?}"),
        r#"Resource { id: "file:/w/a.json", label: "a.json", content: <18 bytes>, channel: Some("support"), uploads: <0 uploads> }"#
    );
    let mut spec = agent();
    spec.vars.insert("SLACK_BOT_TOKEN".into(), token);
    assert!(!format!("{spec:?}").contains("canary"));
}

#[test]
fn adds_channels_and_vars_to_the_agent_only_when_set() {
    let plain = serde_json::to_value(agent()).unwrap();
    assert!(plain.get("channels").is_none() && plain.get("vars").is_none());
    let mut spec = agent();
    spec.channels.push(slack("support"));
    spec.vars.insert(
        "SLACK_BOT_TOKEN".into(),
        Secret::placeholder("SLACK_BOT_TOKEN"),
    );
    let wire = serde_json::to_value(&spec).unwrap();
    assert_eq!(wire["channels"][0]["name"], "support");
    assert_eq!(
        wire["vars"],
        json!({ "SLACK_BOT_TOKEN": "${SLACK_BOT_TOKEN}" })
    );
    assert_eq!(serde_json::from_value::<AgentSpec>(wire).unwrap(), spec);

    let resource = Resource {
        id: "file:/w/a".into(),
        label: "a".into(),
        content: "x".into(),
        channel: None,
        uploads: Vec::new(),
    };
    assert_eq!(
        serde_json::to_value(&resource).unwrap(),
        json!({ "id": "file:/w/a", "label": "a", "content": "x" })
    );
    let bound = Resource {
        channel: Some("support".into()),
        ..resource
    };
    assert_eq!(serde_json::to_value(&bound).unwrap()["channel"], "support");
}

#[test]
fn declares_capabilities_with_the_spec_field_names() {
    let caps = Capabilities {
        channels: Some(ChannelSupport {
            types: vec![ChannelTypeSupport {
                kind: ChannelKind::Slack,
                listen: Support::Yes,
                places: Support::Experimental {
                    feature: "Slack channel limits".into(),
                },
                users: Support::Required,
                dm_only: Support::No,
            }],
        }),
        ..Capabilities::default()
    };
    let wire = json!({ "channels": { "types": [{
        "kind": "slack",
        "listen": { "level": "yes" },
        "places": { "level": "experimental", "feature": "Slack channel limits" },
        "users": { "level": "required" },
        "dmOnly": { "level": "no" }
    }] } });
    assert_eq!(serde_json::to_value(&caps).unwrap(), wire);
    assert_eq!(serde_json::from_value::<Capabilities>(wire).unwrap(), caps);
    let channels = caps.channels.as_ref().unwrap();
    assert_eq!(
        channels.get(ChannelKind::Slack).unwrap().users,
        Support::Required
    );
    assert!(channels.get(ChannelKind::Telegram).is_none());
    assert_eq!(
        serde_json::to_value(Capabilities::default()).unwrap(),
        json!({})
    );
    assert_eq!(
        serde_json::to_value(ChangeAction::Destroy).unwrap(),
        json!("destroy")
    );
}

#[test]
fn providers_have_no_channels_secrets_or_gateway_unless_they_say_so() {
    let provider: Box<dyn Provider> = Box::new(Minimal);
    let resource = Resource {
        id: "file:/w/a".into(),
        label: "a".into(),
        content: String::new(),
        channel: None,
        uploads: Vec::new(),
    };
    assert_eq!(provider.capabilities(), Capabilities::default());
    assert!(provider.materializes(&agent()).is_empty());
    assert!(provider.env_presence().is_empty());
    assert_eq!(provider.gateway_name("support"), Ok(None));
    assert_eq!(
        provider.gateway_hint("support", ChangeAction::Create),
        Ok(None)
    );
    assert_eq!(provider.unmanaged_fix(&agent(), &resource), Ok(None));
}

#[test]
fn lists_the_variables_an_agent_references() {
    let mut spec = agent();
    spec.channels = vec![
        slack("support"),
        ChannelSpec::Telegram {
            name: "alerts".into(),
            token: "ALERTS_BOT_TOKEN".into(),
            chats: vec![],
            users: vec![],
            dm_only: false,
        },
    ];
    spec.tools = vec![
        ToolSpec::Stdio {
            name: "github".into(),
            command: "npx".into(),
            args: vec!["--token=${GITHUB_TOKEN}".into()],
            env: IndexMap::from([("TOKEN".to_string(), "${GITHUB_TOKEN}".to_string())]),
        },
        ToolSpec::Http {
            name: "docs".into(),
            url: "https://docs.example/mcp".into(),
            headers: IndexMap::from([(
                "Authorization".to_string(),
                "Bearer ${DOCS_TOKEN} ${SLACK_BOT_TOKEN} ${UNCLOSED".to_string(),
            )]),
        },
    ];
    assert_eq!(
        spec.referenced_variables(),
        [
            "SLACK_BOT_TOKEN",
            "SLACK_APP_TOKEN",
            "ALERTS_BOT_TOKEN",
            "GITHUB_TOKEN",
            "DOCS_TOKEN"
        ]
    );
    assert!(agent().referenced_variables().is_empty());
}
