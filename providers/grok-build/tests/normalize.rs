//! Normal forms, for `import` only (M8 spec §9.9, M7 spec §3.5, §4): the instruction rule for
//! `AGENTS.md`, the model rule for `.grok/config.toml`, and skill files as they are.

mod common;

use escadre_grok_build::GrokBuild;
use escadre_provider::Provider;

use common::*;

fn id(label: &str) -> String {
    format!("file:{W}/{label}")
}

fn normalize(label: &str, text: &str) -> String {
    GrokBuild.normalize(&id(label), text).unwrap()
}

#[test]
fn normalizes_agents_md_by_the_instruction_rule() {
    let rendered =
        "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nYou review pull requests.\n";
    for text in [
        rendered,
        ROLE_VARIANT,
        "You review pull requests.\n\n\n",
        "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nYou review pull requests.",
    ] {
        assert_eq!(normalize("AGENTS.md", text), rendered, "{text:?}");
    }
}

#[test]
fn normalizes_the_config_by_the_model_rule() {
    let rendered = config(&example()).unwrap();
    assert_eq!(normalize(".grok/config.toml", &rendered), rendered);
    assert_eq!(
        normalize(".grok/config.toml", CONFIG_VARIANT),
        rendered,
        "reordered keys, other indentation and quoting, comments, no header, no trailing newline"
    );
    assert_eq!(
        normalize(".grok/config.toml", rendered.trim_end_matches('\n')),
        rendered,
        "no trailing newline"
    );
    assert_eq!(
        normalize(".grok/config.toml", rendered.strip_prefix(HEADER).unwrap()),
        rendered,
        "header removed"
    );
}

#[test]
fn normalizes_a_server_turned_off() {
    let rendered = config(&with_tools(
        agent(&["web.search"], &[], &["github.*"]),
        vec![github()],
    ))
    .unwrap();
    assert_eq!(
        normalize(
            ".grok/config.toml",
            "[mcp_servers.github]\nenabled = false\nargs = [\"-y\", \"@modelcontextprotocol/server-github\"]\ncommand = \"npx\"\n\n[permission]\ndeny = [\"MCPTool(github__*)\"]"
        ),
        rendered
    );
}

#[test]
fn puts_bare_rules_first_and_drops_what_render_omits() {
    assert_eq!(
        normalize(
            ".grok/config.toml",
            "[permission]\nallow = [\"MCPTool(docs__*)\", \"Edit\", \"Bash\"]\nask = []\n\n[mcp_servers.x]\ncommand = \"x\"\nargs = []\nenv = {}\n"
        ),
        format!(
            "{HEADER}[permission]\nallow = [\"Bash\", \"Edit\", \"MCPTool(docs__*)\"]\n\n[mcp_servers.x]\ncommand = \"x\"\n"
        )
    );
    assert_eq!(
        normalize(
            ".grok/config.toml",
            "[permission]\nallow = [\"Bash\", \"MCPTool(x__a)\", \"Bash\", \"MCPTool(x__a)\"]\n"
        ),
        format!("{HEADER}[permission]\nallow = [\"Bash\", \"MCPTool(x__a)\"]\n"),
        "a rule twice in one list is the same rule, as cursor reads it (DECISIONS 103)"
    );
}

#[test]
fn keeps_what_the_model_does_not_hold_as_it_is() {
    for text in [
        "model = \"grok-4.7\"\n",
        "[plugins]\nlint = true\n",
        "[permission]\nrules = []\n",
        "[permission]\nallow = \"Bash\"\n",
        "[permission]\nallow = [\"Bash(git *)\"]\n",
        "[permission]\nallow = [\"MCPTool\"]\n",
        "[permission]\nallow = [\"Bash\", \"MCPTool(x__ghp_canaryAAAAAAAAAAAAAAAAAAAAAAAA)\"]\n",
        "[permission]\nask = [\"Bash\"]\n",
        "[permission]\ndeny = [\"MCPTool(x__get_*)\"]\n",
        "[permission]\ndeny = [\"MCPTool(x__*)\"]\n\n[mcp_servers.x]\ncommand = \"x\"\n",
        "[mcp_servers.x]\ncommand = \"x\"\nenabled = false\n",
        "[permission]\ndeny = [\"MCPTool(x__*)\"]\n\n[mcp_servers.x]\ncommand = \"x\"\nenv = { A = \"b\" }\nenabled = false\n",
        "[mcp_servers.x]\ncommand = \"x\"\nenabled = true\n",
        "[mcp_servers.x]\ncommand = \"x\"\ncwd = \"/tmp\"\n",
        "[mcp_servers.x]\ncommand = \"x\"\nurl = \"https://x.example.com\"\n",
        "[mcp_servers.x]\nargs = [\"a\"]\n",
        "[mcp_servers.x]\ncommand = \"x\"\nargs = [1]\n",
        "[permission]\nallow = [\"Bash\"]\n\n[mcp_servers.\"My Server\"]\ncommand = \"x\"\n",
        "[mcp_servers.sk-canaryAAAAAAAAAAAAAAAAAAAAAAAA]\ncommand = \"x\"\n",
        "# Managed by Escadre. Edit escadre.yaml instead.\n\n",
        "[permission\n",
    ] {
        assert_eq!(normalize(".grok/config.toml", text), text, "{text}");
    }
}

#[test]
fn keeps_skill_files_as_they_are() {
    for label in [
        ".grok/skills/code-review/SKILL.md",
        ".grok/skills/notes/AGENTS.md",
        ".grok/skills/notes/.grok/config.toml",
    ] {
        assert_eq!(
            normalize(label, "[permission]\n x"),
            "[permission]\n x",
            "{label}"
        );
    }
}
