//! Normal forms, for `import` only (M7 spec §3.5, §4): conformance rule 12 with a variant per
//! row, and what stays a difference.

use escadre_codex::Codex;
use escadre_provider::testing::{Case, conformance};
use escadre_provider::{AgentSpec, BuiltinRight, Provider, Right, Rights, ToolSpec};
use indexmap::IndexMap;

const W: &str = "/home/test/agents/helper";

fn agent() -> AgentSpec {
    let mcp = |tool: &str, name: &str| Right::Mcp {
        tool: tool.into(),
        name: name.into(),
    };
    AgentSpec {
        name: "helper".into(),
        provider: "codex".into(),
        model: Some("gpt-5.5".into()),
        workspace: Some(W.into()),
        role: "Help.\n".into(),
        tools: vec![
            ToolSpec::Stdio {
                name: "github".into(),
                command: "npx".into(),
                args: vec!["-y".into(), "@modelcontextprotocol/server-github".into()],
                env: IndexMap::from([
                    ("GITHUB_TOKEN".to_string(), "${GITHUB_TOKEN}".to_string()),
                    ("LOG_LEVEL".to_string(), "debug".to_string()),
                ]),
            },
            ToolSpec::Http {
                name: "docs".into(),
                url: "https://mcp.example.com/mcp".into(),
                headers: IndexMap::from([(
                    "Authorization".to_string(),
                    "Bearer ${DOCS_TOKEN}".to_string(),
                )]),
            },
        ],
        rights: Rights {
            allow: vec![
                Right::Builtin(BuiltinRight::Shell),
                Right::Builtin(BuiltinRight::FilesWrite),
                mcp("github", "get_pull_request"),
            ],
            ask: vec![
                Right::Builtin(BuiltinRight::WebFetch),
                mcp("github", "add_issue_comment"),
            ],
            deny: vec![mcp("docs", "*")],
        },
        ..AgentSpec::default()
    }
}

fn id(file: &str) -> String {
    format!("file:{W}/{file}")
}

/// The rendered config with its keys reordered, comments, other quoting and spacing, dotted and
/// multi-line values, the tool tables swapped, and no trailing newline.
const CONFIG: &str = r#"# my notes
web_search = "disabled"   # off
sandbox_workspace_write.network_access = false
sandbox_mode="workspace-write"
model = 'gpt-5.5'
approvals_reviewer = "user"
approval_policy = "on-request"

[mcp_servers.github]
default_tools_approval_mode = "prompt"
env_vars = [ "GITHUB_TOKEN" ]
env.LOG_LEVEL = "debug"
args = [
  "-y",
  "@modelcontextprotocol/server-github",
]
command = "npx"

[mcp_servers.github.tools.add_issue_comment]
approval_mode = "prompt"

[mcp_servers.github.tools.get_pull_request]
approval_mode = "approve"

[mcp_servers.docs]
enabled = false
bearer_token_env_var = "DOCS_TOKEN"
url = "https://mcp.example.com/mcp""#;

#[test]
fn passes_rule_12_with_a_variant_per_row() {
    conformance(
        &Codex,
        &[Case::new("helper", agent())
            .with_variant(id("AGENTS.md"), "Help.")
            .with_variant(id(".codex/config.toml"), CONFIG)
            .with_variant(id(".codex/config.toml"), CONFIG.replace('\n', "\r\n"))],
    );
}

#[test]
fn keeps_what_the_model_doesnt_hold_as_a_difference() {
    let normalize = |text: &str| Codex.normalize(&id(".codex/config.toml"), text).unwrap();
    for text in [
        "approval_policy = \"untrusted\"\n",
        "model_reasoning_effort = \"high\"\n",
        "web_search = \"cached\"\n",
        "[profiles.fast]\nmodel = \"o3\"\n",
        "[mcp_servers.github]\ncommand = \"npx\"\nstartup_timeout_sec = 10\n",
        "[features]\nshell_tool = true\n",
        "[sandbox_workspace_write]\nnetwork_access = \"yes\"\n",
        "[mcp_servers.github]\ncommand = \"npx\"\nenabled = true\n",
        "[mcp_servers.github.tools.x]\napproval_mode = \"auto\"\n",
        "model = [1, 2\n",
    ] {
        assert_eq!(normalize(text), text, "{text}");
    }
    // TOML 1.1 syntax: the installed Codex may read TOML 1.0 only, so these stay a difference.
    for text in [
        "model = \"gpt-5.\\x35\"\n",
        "model = \"gpt\\e\"\n",
        "\"\\x6dodel\" = \"o3\"\n",
        "[mcp_servers.\"\\x78\"]\ncommand = \"x\"\n",
        "[mcp_servers.x]\ncommand = \"x\"\nenv = {\n  A = \"b\"\n}\n",
        "[mcp_servers.x]\ncommand = \"x\"\nenv = { A = \"b\", }\n",
        "[mcp_servers.x]\ncommand = \"x\"\nenv = { A = \"\\e\" }\n",
    ] {
        assert_eq!(normalize(text), text, "{text}");
    }
    assert_eq!(
        normalize("web_search = \"live\"\n[mcp_servers.x]\ncommand = \"x\"\nargs = []\n"),
        "# Managed by Escadre. Edit escadre.yaml instead.\n\nweb_search = \"live\"\n\n[mcp_servers.x]\ncommand = \"x\"\n",
        "an absent value stays absent; empty lists go"
    );
    let trust = "file:/home/test/.codex/config.toml#projects:/home/test/agents/helper";
    assert_eq!(
        Codex.normalize(trust, " x\n").unwrap(),
        " x\n",
        "the trust table as it is"
    );
    let rendered = "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nHelp.\n";
    let agents = Codex.normalize(&id("AGENTS.md"), &rendered.replace('\n', "\r\n"));
    assert_ne!(agents.unwrap(), rendered, "CRLF stays a difference");
    let skill = id(".agents/skills/x/AGENTS.md");
    assert_eq!(Codex.normalize(&skill, " a\n\n").unwrap(), " a\n\n");
}
