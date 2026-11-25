use std::collections::BTreeMap;

use escadre_codex::Codex;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, Diagnostic, Error, FileSystem, Provider, ProviderContext, Result, Rights,
};

const WS: &str = "/home/me/agents/reviewer";
const CONFIG: &str = "/home/me/.codex/config.toml";

fn agent() -> AgentSpec {
    AgentSpec {
        name: "reviewer".into(),
        provider: "codex".into(),
        model: None,
        workspace: Some(WS.into()),
        role: "Review.\n".into(),
        skills: vec![],
        tools: vec![],
        rights: Rights::default(),
        budget: None,
        ..Default::default()
    }
}

fn inspect(fs: &dyn FileSystem, env: &[(&str, &str)]) -> Result<Vec<Diagnostic>> {
    let ctx = ProviderContext {
        env_present: Default::default(),
        fs,
        home: "/home/me".into(),
        env: env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<BTreeMap<_, _>>(),
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
    };
    Codex.inspect(&agent(), &ctx)
}

fn on_agent(d: Diagnostic) -> Diagnostic {
    d.with_agent("reviewer")
        .with_path(vec!["agents".into(), "reviewer".into()])
}

fn conflict(config: &str) -> Diagnostic {
    on_agent(
        Diagnostic::error(
            "codex/trust-conflict",
            format!("{config} already has an entry for ~/agents/reviewer"),
        )
        .with_fix(
            "remove that [projects.\"/home/me/agents/reviewer\"] table, Escadre adds its own",
        ),
    )
}

fn codes(found: &[Diagnostic]) -> Vec<&str> {
    found.iter().map(|d| d.code.as_str()).collect()
}

#[test]
fn is_quiet_on_a_clean_host() {
    assert_eq!(inspect(&MemoryFs::new(), &[]), Ok(vec![]));
}

#[test]
fn refuses_a_trust_entry_you_wrote_yourself() {
    let fs = MemoryFs::new();
    // With extra keys
    fs.set(
        CONFIG,
        "[projects.\"/home/me/agents/reviewer\"]\ntrust_level = \"trusted\"\nextra = \"key\"\n",
    );
    assert_eq!(
        inspect(&fs, &[]),
        Ok(vec![conflict("~/.codex/config.toml")])
    );
    // With wrong value
    fs.set(
        CONFIG,
        "[projects.\"/home/me/agents/reviewer\"]\ntrust_level = \"untrusted\"\n",
    );
    assert_eq!(
        inspect(&fs, &[]),
        Ok(vec![conflict("~/.codex/config.toml")])
    );
    // With sub-table
    fs.set(
        CONFIG,
        "[projects.\"/home/me/agents/reviewer\"]\ntrust_level = \"trusted\"\n\n[projects.\"/home/me/agents/reviewer\".sub]\nkey = \"value\"\n",
    );
    assert_eq!(
        inspect(&fs, &[]),
        Ok(vec![conflict("~/.codex/config.toml")])
    );
    // Exact canonical table (any formatting): no conflict
    fs.set(
        CONFIG,
        "[projects.\"/home/me/agents/reviewer\"]\ntrust_level = \"trusted\"\n",
    );
    assert_eq!(inspect(&fs, &[]), Ok(vec![]));
    // Unusual formatting but same structure: also no conflict
    fs.set(
        CONFIG,
        "model = \"o3\"\n\n  [ projects . \"/home/me/agents/reviewer\" ] # comment\ntrust_level = \"trusted\"\n",
    );
    assert_eq!(inspect(&fs, &[]), Ok(vec![]));
}

#[test]
fn accepts_a_trust_entry_for_a_sibling_folder() {
    let fs = MemoryFs::new();
    let sibling = "[projects.\"/home/me/agents/reviewer.old\"]\ntrust_level = \"trusted\"\n";
    fs.set(CONFIG, sibling);
    assert_eq!(inspect(&fs, &[]), Ok(vec![]));
    fs.set(
        CONFIG,
        &format!("{sibling}\n[projects.\"/home/me/agents/reviewer\"]\ntrust_level = \"trusted\"\n"),
    );
    assert_eq!(inspect(&fs, &[]), Ok(vec![]));
}

#[test]
fn follows_codex_home() {
    let fs = MemoryFs::new();
    fs.set(
        "/opt/codex/config.toml",
        "[projects.\"/home/me/agents/reviewer\"]\n",
    );
    assert_eq!(
        inspect(&fs, &[("CODEX_HOME", "/opt/codex")]),
        Ok(vec![conflict("/opt/codex/config.toml")])
    );
}

#[test]
fn warns_about_mcp_servers_in_your_user_config() {
    let fs = MemoryFs::new();
    fs.set(
        CONFIG,
        "[mcp_servers.github]\ncommand = \"x\"\n\n[mcp_servers.github.tools.list]\napproval_mode = \"approve\"\n\n[mcp_servers.\"docs\"]\nurl = \"u\"\n\n# BEGIN escadre:triager\n[mcp_servers.inside]\n# END escadre:triager\n",
    );
    assert_eq!(
        inspect(&fs, &[]),
        Ok(vec![on_agent(
            Diagnostic::warning(
                "codex/user-tools",
                "your user config also loads MCP servers: github, docs"
            )
            .with_fix("remove them from ~/.codex/config.toml, or add them to escadre.yaml")
        )])
    );
}

#[test]
fn warns_about_rules_that_can_run_commands_outside_the_sandbox() {
    let fs = MemoryFs::new();
    let rules = "/home/me/.codex/rules/default.rules";
    fs.set(rules, "# nothing yet\n");
    assert_eq!(inspect(&fs, &[]), Ok(vec![]));
    fs.set(
        rules,
        "prefix_rule(pattern = [\"git\"], decision = \"allow\")\n",
    );
    assert_eq!(
        inspect(&fs, &[]),
        Ok(vec![on_agent(
            Diagnostic::warning(
                "codex/user-rules",
                "~/.codex/rules/default.rules can let commands run outside the sandbox"
            )
            .with_fix("review its rules, or deny shell in escadre.yaml")
        )])
    );
}

#[test]
fn warns_about_instructions_for_every_agent_on_the_machine() {
    let fs = MemoryFs::new();
    let warning = |file: &str| {
        on_agent(
            Diagnostic::warning(
                "codex/user-instructions",
                format!("~/.codex/{file} adds instructions to every agent on this machine"),
            )
            .with_fix("empty it, or move its content into a role file"),
        )
    };
    fs.set("/home/me/.codex/AGENTS.md", "\n");
    fs.set("/home/me/.codex/AGENTS.override.md", "  \n");
    assert_eq!(inspect(&fs, &[]), Ok(vec![]));
    fs.set("/home/me/.codex/AGENTS.md", "Be terse.\n");
    assert_eq!(inspect(&fs, &[]), Ok(vec![warning("AGENTS.md")]));
    fs.set("/home/me/.codex/AGENTS.override.md", "Be brief.\n");
    assert_eq!(inspect(&fs, &[]), Ok(vec![warning("AGENTS.override.md")]));
}

#[test]
fn warns_about_an_override_in_the_workspace() {
    let fs = MemoryFs::new();
    fs.set(&format!("{WS}/AGENTS.override.md"), "");
    assert_eq!(
        inspect(&fs, &[]),
        Ok(vec![on_agent(
            Diagnostic::warning(
                "codex/instructions-override",
                "AGENTS.override.md replaces what Escadre writes in this workspace"
            )
            .with_fix("delete it")
        )])
    );
}

#[test]
fn reports_everything_in_order() {
    let fs = MemoryFs::new();
    fs.set(
        CONFIG,
        "[mcp_servers.github]\n[projects.\"/home/me/agents/reviewer\"]\n",
    );
    fs.set("/home/me/.codex/rules/default.rules", "prefix_rule(\n");
    fs.set("/home/me/.codex/AGENTS.md", "x\n");
    fs.set(&format!("{WS}/AGENTS.override.md"), "x\n");
    assert_eq!(
        codes(&inspect(&fs, &[]).unwrap()),
        [
            "codex/trust-conflict",
            "codex/user-tools",
            "codex/user-rules",
            "codex/user-instructions",
            "codex/instructions-override"
        ]
    );
}

/// A file system that can't read anything.
struct Unreadable;

impl FileSystem for Unreadable {
    fn read(&self, path: &str) -> Result<Option<String>> {
        Err(Error::Message(format!(
            "can't read {path}: permission denied"
        )))
    }
    fn write(&self, _path: &str, _content: &str) -> Result<()> {
        Ok(())
    }
    fn remove(&self, _path: &str, _prune_up_to: Option<&str>) -> Result<()> {
        Ok(())
    }
}

#[test]
fn fails_when_it_cant_read_your_config() {
    assert_eq!(
        inspect(&Unreadable, &[]),
        Err(Error::Message(
            "can't read /home/me/.codex/config.toml: permission denied".into()
        ))
    );
}

#[test]
fn deduplicates_mcp_servers_across_multiple_table_references() {
    let fs = MemoryFs::new();
    fs.set(
        CONFIG,
        "[mcp_servers.github]\ncommand = \"x\"\n\n[mcp_servers.github.tools]\n\n[mcp_servers.github.tools.list]\napproval_mode = \"approve\"\n\n[mcp_servers.docs]\nurl = \"u\"\n",
    );
    assert_eq!(
        inspect(&fs, &[]),
        Ok(vec![on_agent(
            Diagnostic::warning(
                "codex/user-tools",
                "your user config also loads MCP servers: github, docs"
            )
            .with_fix("remove them from ~/.codex/config.toml, or add them to escadre.yaml")
        )])
    );
}

#[test]
fn combines_task_5_errors_with_task_8_warnings() {
    let fs = MemoryFs::new();
    fs.set(CONFIG, "[mcp_servers.github]\n");
    fs.set("/home/me/.codex/AGENTS.md", "Be brief.\n");
    assert_eq!(
        codes(
            &Codex
                .inspect(
                    &agent(),
                    &ProviderContext {
                        env_present: Default::default(),
                        fs: &fs,
                        home: "/home/me".into(),
                        env: [("CODEX_HOME", "relative")]
                            .iter()
                            .map(|(k, v)| (k.to_string(), v.to_string()))
                            .collect(),
                        http: None,
                        account: None,
                        system_root: "/".into(),
                        state: None,
                    }
                )
                .unwrap()
        ),
        ["codex/relative-home"]
    );
}
