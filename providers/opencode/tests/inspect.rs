//! `inspect` for `opencode` (M8 spec §6.8, with §2.5 and §2.7): what OpenCode loads besides the
//! agent's workspace, read through `ctx.fs` only, on `MemoryFs` with home `/home/me` and the
//! system root `/sys-root`. Every run asserts that `inspect` wrote and removed nothing.

mod common;

use std::collections::BTreeSet;

use common::*;
use escadre_opencode::Opencode;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, Diagnostic, DirEntry, Error, FileSystem, InspectState, Provider, ProviderContext,
    ReadOnlyFs, Result,
};

const SYSTEM_ROOT: &str = "/sys-root";
/// `G` without `XDG_CONFIG_HOME`.
const G: &str = "/home/me/.config/opencode";

/// What `inspect` sees of a host besides its files.
#[derive(Default)]
struct Host {
    env: Vec<(&'static str, &'static str)>,
    present: Vec<&'static str>,
    state: Option<InspectState>,
    /// `/home/me` when `None`.
    home: Option<&'static str>,
}

fn run(agent: &AgentSpec, fs: &MemoryFs, host: &Host) -> Vec<Diagnostic> {
    run_on(agent, fs, fs, host)
}

/// `inspect` reading through `through`, whose files are `fs`'s.
fn run_on(
    agent: &AgentSpec,
    through: &dyn FileSystem,
    fs: &MemoryFs,
    host: &Host,
) -> Vec<Diagnostic> {
    let ctx = ProviderContext {
        fs: through,
        home: host.home.unwrap_or("/home/me").into(),
        env: host
            .env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        env_present: host.present.iter().map(|n| n.to_string()).collect(),
        http: None,
        account: None,
        system_root: SYSTEM_ROOT.into(),
        state: host.state.clone(),
    };
    let found = Opencode.inspect(agent, &ctx).unwrap();
    assert_eq!(fs.ops(), Vec::<String>::new(), "inspect never writes");
    found
}

fn inspect(agent: &AgentSpec, fs: &MemoryFs) -> Vec<Diagnostic> {
    run(agent, fs, &Host::default())
}

fn with_env(env: &[(&'static str, &'static str)]) -> Host {
    Host {
        env: env.to_vec(),
        ..Host::default()
    }
}

/// An agent with no rules: every built-in allowed, no tools, so `permission` stays empty.
fn open() -> AgentSpec {
    AgentSpec {
        rights: rights(&allowing_all_but(&[]), &[], &[]),
        ..reviewer()
    }
}

/// An agent whose rules only deny: every built-in allowed but `web.search`, which unlisted
/// writes `websearch: deny` (and `task: deny`), with no ask.
fn deny_only() -> AgentSpec {
    AgentSpec {
        rights: rights(&allowing_all_but(&["web.search"]), &[], &[]),
        ..reviewer()
    }
}

/// `W/<label>`.
fn in_w(label: &str) -> String {
    format!("{W}/{label}")
}

/// A file system holding what `apply` writes for `agent`, and the ids state records for it.
fn applied(agent: &AgentSpec) -> (MemoryFs, BTreeSet<String>) {
    let fs = MemoryFs::new();
    let mut ids = BTreeSet::new();
    for resource in render(agent) {
        fs.set(
            resource.id.strip_prefix("file:").unwrap(),
            &resource.content,
        );
        ids.insert(resource.id);
    }
    (fs, ids)
}

fn error(code: &str, message: &str, fix: &str) -> Diagnostic {
    Diagnostic::error(code, message)
        .with_fix(fix)
        .with_agent("reviewer")
        .with_path(at(&[]))
}

fn warning(code: &str, message: &str, fix: &str) -> Diagnostic {
    Diagnostic::warning(code, message)
        .with_fix(fix)
        .with_agent("reviewer")
        .with_path(at(&[]))
}

fn other_rights(file: &str, keys: &str) -> Diagnostic {
    error(
        "opencode/other-rights",
        &format!(
            "{file} also sets permission rules ({keys}), and OpenCode combines them with Escadre's in an order Escadre can't check"
        ),
        "move them into escadre.yaml, or remove them",
    )
}

fn unparsable(file: &str, line: usize, column: usize) -> Diagnostic {
    error(
        "opencode/other-rights",
        &format!(
            "can't read {file}: line {line}, column {column}, and OpenCode would combine any permission rules there with Escadre's in an order Escadre can't check"
        ),
        "move them into escadre.yaml, or remove them",
    )
}

fn two_files() -> Diagnostic {
    error(
        "opencode/two-files",
        "reviewer's workspace has opencode.jsonc next to Escadre's opencode.json, and opencode reads both",
        "move its settings into escadre.yaml, then delete it",
    )
}

fn inline_config() -> Diagnostic {
    error(
        "opencode/inline-config",
        "OPENCODE_CONFIG_CONTENT is set on this host, and it overrides reviewer's rules in ways Escadre can't check",
        "unset it where you run opencode",
    )
}

fn managed(dir: &str) -> Diagnostic {
    error(
        "opencode/managed",
        &format!(
            "{dir} holds managed settings that override what Escadre writes, and Escadre can't read them"
        ),
        "review them with whoever manages this machine, then move reviewer to a machine without them",
    )
}

fn other_tools(file: &str, servers: &str) -> Diagnostic {
    warning(
        "opencode/other-tools",
        &format!("{file} also loads MCP servers: {servers}"),
        "remove them there, or add them to escadre.yaml",
    )
}

fn overrides(file: &str, keys: &str) -> Diagnostic {
    warning(
        "opencode/override",
        &format!("{file} sets {keys}, which can replace what Escadre writes for reviewer"),
        "remove it there",
    )
}

fn plugins(place: &str) -> Diagnostic {
    warning(
        "opencode/plugins",
        &format!(
            "{place} loads OpenCode plugins, which can add tools escadre.yaml doesn't describe"
        ),
        "review them, since Escadre's rights don't cover what plugins add",
    )
}

/// `opencode/plugins` while the agent asks (DECISIONS 105 (a), P1).
fn plugins_ask(place: &str) -> Diagnostic {
    error(
        "opencode/plugins",
        &format!(
            "{place} loads OpenCode plugins, which can approve what reviewer would otherwise ask you about"
        ),
        "remove them, or allow or deny those rights in escadre.yaml",
    )
}

/// `opencode/plugins` while the agent only denies (P2).
fn plugins_deny(place: &str) -> Diagnostic {
    error(
        "opencode/plugins",
        &format!("{place} loads OpenCode plugins, which may approve what reviewer denies"),
        "remove them",
    )
}

fn user_instructions(file: &str) -> Diagnostic {
    warning(
        "opencode/user-instructions",
        &format!("{file} adds instructions to every agent on this machine"),
        "empty it, or move its content into a role file",
    )
}

/// A project layer's `instructions`, which only the agents under its directory get.
fn project_instructions(file: &str) -> Diagnostic {
    warning(
        "opencode/user-instructions",
        &format!("{file} also gives reviewer instructions"),
        "empty it, or move its content into a role file",
    )
}

fn parent_instructions(dir: &str) -> Diagnostic {
    let file = if dir == "/" {
        "/AGENTS.md".to_string()
    } else {
        format!("{dir}/AGENTS.md")
    };
    warning(
        "opencode/parent-instructions",
        &format!("{file} also gives reviewer instructions"),
        &format!("move it, or move reviewer's workspace out of {dir}"),
    )
}

fn other_skills(place: &str, skills: &str) -> Diagnostic {
    warning(
        "opencode/other-skills",
        &format!("{place} adds skills escadre.yaml doesn't describe: {skills}"),
        "remove them, or add them to escadre.yaml",
    )
}

fn relative_home(var: &str) -> Diagnostic {
    warning(
        "opencode/relative-home",
        &format!(
            "{var} on this host isn't an absolute path, so Escadre reads it in reviewer's workspace, where opencode opens it"
        ),
        "set it to an absolute path",
    )
}

fn codes(found: &[Diagnostic]) -> Vec<&str> {
    found.iter().map(|d| d.code.as_str()).collect()
}

#[test]
fn is_quiet_on_a_host_without_opencode_settings() {
    for agent in [example(), reviewer(), open()] {
        assert_eq!(inspect(&agent, &MemoryFs::new()), vec![]);
        let (fs, _) = applied(&agent);
        assert_eq!(inspect(&agent, &fs), vec![]);
    }
}

#[test]
fn skips_an_agent_without_a_workspace() {
    let fs = MemoryFs::new();
    fs.set(&format!("{G}/opencode.json"), r#"{"permission": "deny"}"#);
    fs.set("/home/me/agents/AGENTS.md", "Be brief.\n");
    let agent = AgentSpec {
        workspace: None,
        ..example()
    };
    assert_eq!(inspect(&agent, &fs), vec![]);
}

#[test]
fn gives_no_diagnostic_for_the_section_6_3_example_on_its_first_plan_and_the_next() {
    let agent = example();
    assert_eq!(Opencode.check(&agent), vec![]);
    let first = Host {
        state: Some(InspectState::default()),
        ..Host::default()
    };
    assert_eq!(run(&agent, &MemoryFs::new(), &first), vec![]);
    let (fs, recorded) = applied(&agent);
    let second = Host {
        state: Some(InspectState {
            managed: true,
            recorded,
        }),
        ..Host::default()
    };
    assert_eq!(run(&agent, &fs, &second), vec![]);
}

#[test]
fn refuses_permission_rules_in_every_other_layer_whatever_the_agent_s_rights() {
    let host = with_env(&[
        ("XDG_CONFIG_HOME", "/home/me/xdg"),
        ("OPENCODE_CONFIG_DIR", "/home/me/oc-dir"),
        ("OPENCODE_CONFIG", "/home/me/oc.json"),
    ]);
    for (path, shown) in [
        (
            "/home/me/xdg/opencode/config.json",
            "~/xdg/opencode/config.json",
        ),
        (
            "/home/me/xdg/opencode/opencode.jsonc",
            "~/xdg/opencode/opencode.jsonc",
        ),
        (
            "/home/me/.config/opencode/config.json",
            "~/.config/opencode/config.json",
        ),
        (
            "/home/me/.config/opencode/opencode.json",
            "~/.config/opencode/opencode.json",
        ),
        (
            "/home/me/.config/opencode/opencode.jsonc",
            "~/.config/opencode/opencode.jsonc",
        ),
        ("/home/me/oc-dir/config.json", "~/oc-dir/config.json"),
        ("/home/me/oc-dir/opencode.json", "~/oc-dir/opencode.json"),
        ("/home/me/oc-dir/opencode.jsonc", "~/oc-dir/opencode.jsonc"),
        ("/home/me/oc.json", "~/oc.json"),
        ("/home/me/agents/opencode.json", "~/agents/opencode.json"),
        ("/home/me/agents/opencode.jsonc", "~/agents/opencode.jsonc"),
        ("/home/me/opencode.json", "~/opencode.json"),
        ("/opencode.jsonc", "/opencode.jsonc"),
        (
            "/home/me/agents/reviewer/.opencode/opencode.json",
            "~/agents/reviewer/.opencode/opencode.json",
        ),
        (
            "/home/me/agents/.opencode/opencode.jsonc",
            "~/agents/.opencode/opencode.jsonc",
        ),
        (
            "/home/me/.opencode/opencode.json",
            "~/.opencode/opencode.json",
        ),
        (
            "/home/.opencode/opencode.json",
            "/home/.opencode/opencode.json",
        ),
    ] {
        let fs = MemoryFs::new();
        fs.set(path, r#"{"permission": {"bash": "allow"}}"#);
        for agent in [example(), open()] {
            assert_eq!(
                run(&agent, &fs, &host),
                vec![other_rights(shown, "permission")],
                "{path}"
            );
        }
    }
}

#[test]
fn names_each_key_that_sets_permission_rules_in_file_order() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{G}/opencode.json"),
        r#"{
  "tools": {"bash": false},
  "agent": {
    "build": {"permission": {"edit": "allow"}},
    "helper": {"model": "anthropic/claude-sonnet-4-20250514", "tools": {"write": true}}
  },
  "agents": {"reviewer": {"permissions": []}},
  "permission": "allow",
  "permissions": []
}"#,
    );
    assert_eq!(
        inspect(&example(), &fs),
        vec![other_rights(
            "~/.config/opencode/opencode.json",
            "tools, agent.build.permission, agent.helper.tools, agents.reviewer.permissions, permission, permissions"
        )]
    );
}

#[test]
fn refuses_permission_rules_in_a_markdown_agent_s_front_matter() {
    let host = with_env(&[("OPENCODE_CONFIG_DIR", "/opt/oc")]);
    for (path, shown) in [
        (
            "/home/me/.config/opencode/agents/helper.md",
            "~/.config/opencode/agents/helper.md",
        ),
        (
            "/home/me/.config/opencode/agent/helper.md",
            "~/.config/opencode/agent/helper.md",
        ),
        (
            "/home/me/.config/opencode/mode/helper.md",
            "~/.config/opencode/mode/helper.md",
        ),
        (
            "/home/me/.config/opencode/modes/team/helper.md",
            "~/.config/opencode/modes/team/helper.md",
        ),
        (
            "/home/me/agents/reviewer/.opencode/agents/helper.md",
            "~/agents/reviewer/.opencode/agents/helper.md",
        ),
        (
            "/home/me/agents/.opencode/agent/helper.md",
            "~/agents/.opencode/agent/helper.md",
        ),
        (
            "/home/me/.opencode/agents/helper.md",
            "~/.opencode/agents/helper.md",
        ),
        ("/opt/oc/agents/helper.md", "/opt/oc/agents/helper.md"),
    ] {
        for key in ["permission", "permissions", "tools"] {
            let fs = MemoryFs::new();
            fs.set(
                path,
                &format!("---\ndescription: Helps.\n{key}:\n  bash: allow\n---\n\nHelp.\n"),
            );
            for agent in [example(), open()] {
                assert_eq!(
                    run(&agent, &fs, &host),
                    vec![other_rights(shown, "front matter")],
                    "{path} {key}"
                );
            }
        }
    }
}

#[test]
fn reads_markdown_agents_without_rules_quietly() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{G}/agents/helper.md"),
        "---\ndescription: Helps.\nmode: subagent\nmodel: anthropic/claude-sonnet-4-20250514\n---\n\nHelp.\n",
    );
    fs.set(
        &format!("{G}/agents/plain.md"),
        "Help.\n\npermission:\n  bash: allow\n",
    );
    fs.set(
        &format!("{G}/agents/notes.txt"),
        "---\npermission:\n  bash: allow\n---\n",
    );
    fs.set(
        &format!("{G}/commands/review.md"),
        "---\npermission:\n  bash: allow\n---\n",
    );
    assert_eq!(inspect(&example(), &fs), vec![]);
}

#[test]
fn refuses_a_layer_or_a_markdown_agent_that_doesn_t_parse_instead_of_skipping_it() {
    for (path, text, shown, line, column) in [
        (
            "/home/me/.config/opencode/opencode.json",
            "{\n  \"permission\": \n}\n",
            "~/.config/opencode/opencode.json",
            3,
            1,
        ),
        (
            "/home/me/.config/opencode/opencode.json",
            "// mine\n{}\n",
            "~/.config/opencode/opencode.json",
            1,
            1,
        ),
        (
            "/home/me/.config/opencode/opencode.json",
            "\n  [\"permission\"]\n",
            "~/.config/opencode/opencode.json",
            2,
            3,
        ),
        (
            "/home/me/agents/opencode.jsonc",
            "{\n  // mine\n  permission: {bash: 'allow'},\n  model: ,\n}\n",
            "~/agents/opencode.jsonc",
            4,
            10,
        ),
        (
            "/home/me/.opencode/agents/helper.md",
            "---\ndescription: Helps.\npermission: [bash\n---\n\nHelp.\n",
            "~/.opencode/agents/helper.md",
            4,
            1,
        ),
    ] {
        let fs = MemoryFs::new();
        fs.set(path, text);
        for agent in [example(), open()] {
            let found = inspect(&agent, &fs);
            assert_eq!(
                found,
                vec![unparsable(shown, line, column)],
                "{path}: {text}"
            );
            assert!(!codes(&found).contains(&"opencode/unreadable"));
        }
    }
}

#[test]
fn reads_jsonc_layers_with_comments_and_trailing_commas() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{G}/opencode.jsonc"),
        "{\n  // mine\n  \"permission\": {\"bash\": \"allow\",},\n}\n",
    );
    assert_eq!(
        inspect(&example(), &fs),
        vec![other_rights(
            "~/.config/opencode/opencode.jsonc",
            "permission"
        )]
    );
}

#[test]
fn never_reads_escadre_s_own_opencode_json_as_another_layer() {
    let fs = MemoryFs::new();
    fs.set(
        &in_w("opencode.json"),
        r#"{"permission": {"bash": "allow"}, "mcp": {"jira": {}}, "plugin": ["x"], "instructions": ["y.md"], "default_agent": "build"}"#,
    );
    let host = with_env(&[("OPENCODE_CONFIG", "/home/me/agents/reviewer/opencode.json")]);
    assert_eq!(run(&example(), &fs, &host), vec![]);
}

#[test]
fn refuses_an_opencode_jsonc_next_to_escadre_s_opencode_json() {
    let fs = MemoryFs::new();
    fs.set(&in_w("opencode.jsonc"), "{}\n");
    for agent in [example(), open()] {
        assert_eq!(inspect(&agent, &fs), vec![two_files()]);
    }
    fs.set(
        &in_w("opencode.jsonc"),
        "{\"permission\": {\"edit\": \"allow\"}}\n",
    );
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            other_rights("~/agents/reviewer/opencode.jsonc", "permission"),
            two_files()
        ]
    );
}

#[test]
fn refuses_opencode_config_content_while_the_agent_has_rules() {
    let host = Host {
        present: vec!["OPENCODE_CONFIG_CONTENT"],
        ..Host::default()
    };
    let fs = MemoryFs::new();
    assert_eq!(run(&example(), &fs, &host), vec![inline_config()]);
    // Unlisted rights ask, so an agent without rights has rules too.
    assert_eq!(run(&reviewer(), &fs, &host), vec![inline_config()]);
    // An agent whose rules only deny has rules too.
    assert_eq!(run(&deny_only(), &fs, &host), vec![inline_config()]);
    assert_eq!(run(&open(), &fs, &host), vec![]);
}

#[test]
fn refuses_managed_settings_under_the_system_root_while_the_agent_has_rules() {
    let fs = MemoryFs::new();
    fs.set("/sys-root/etc/opencode/opencode.json", "{}");
    assert_eq!(inspect(&example(), &fs), vec![managed("/etc/opencode")]);
    assert_eq!(inspect(&deny_only(), &fs), vec![managed("/etc/opencode")]);
    assert_eq!(inspect(&open(), &fs), vec![]);

    let fs = MemoryFs::new();
    fs.set_dir("/sys-root/Library/Application Support/opencode/policies");
    assert_eq!(
        inspect(&example(), &fs),
        vec![managed("/Library/Application Support/opencode")]
    );

    // An empty managed directory holds nothing, and the real system paths are never read.
    let fs = MemoryFs::new();
    fs.set_dir("/sys-root/etc/opencode");
    fs.set("/etc/opencode/opencode.json", "{}");
    fs.set("/Library/Application Support/opencode/opencode.json", "{}");
    assert_eq!(inspect(&example(), &fs), vec![]);
}

#[test]
fn warns_about_mcp_servers_another_layer_loads() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{G}/opencode.json"),
        r#"{"mcp": {"jira": {"type": "remote", "url": "https://jira.example.com/mcp"}, "github": {"enabled": false}}}"#,
    );
    fs.set(&in_w(".opencode/opencode.json"), r#"{"mcp": {}}"#);
    for agent in [example(), open()] {
        assert_eq!(
            inspect(&agent, &fs),
            vec![other_tools(
                "~/.config/opencode/opencode.json",
                "jira, github"
            )]
        );
    }
}

#[test]
fn warns_when_a_layer_above_escadre_s_file_sets_the_model_the_default_agent_or_the_agent() {
    let host = with_env(&[("OPENCODE_CONFIG_DIR", "/opt/oc")]);
    let fs = MemoryFs::new();
    fs.set(
        "/home/me/.opencode/opencode.json",
        r#"{"default_agent": "build"}"#,
    );
    fs.set(
        &in_w(".opencode/opencode.jsonc"),
        r#"{"agent": {"reviewer": {"mode": "subagent"}, "helper": {}}, "theme": "x", "model": "openai/gpt-5"}"#,
    );
    fs.set("/opt/oc/opencode.json", r#"{"model": "openai/gpt-5"}"#);
    // Layers below Escadre's file: the global one and the ancestors' direct files.
    fs.set(
        &format!("{G}/opencode.json"),
        r#"{"default_agent": "build", "model": "openai/gpt-5", "agent": {"reviewer": {}}}"#,
    );
    fs.set(
        "/home/me/agents/opencode.json",
        r#"{"default_agent": "build"}"#,
    );
    // A markdown agent named like the agent, in any config directory; a nested one isn't.
    fs.set(
        &format!("{G}/agents/reviewer.md"),
        "---\ndescription: Mine.\n---\n\nReview.\n",
    );
    fs.set(&format!("{G}/agents/team/reviewer.md"), "Review.\n");
    assert_eq!(
        run(&example(), &fs, &host),
        vec![
            overrides("/opt/oc/opencode.json", "model"),
            overrides(
                "~/agents/reviewer/.opencode/opencode.jsonc",
                "agent.reviewer, model"
            ),
            overrides("~/.opencode/opencode.json", "default_agent"),
            overrides("~/.config/opencode/agents/reviewer.md", "agent.reviewer"),
        ]
    );
}

#[test]
fn warns_about_plugins_a_layer_or_a_config_directory_loads() {
    let host = with_env(&[("OPENCODE_CONFIG_DIR", "/opt/oc")]);
    let fs = MemoryFs::new();
    fs.set(
        "/home/me/agents/opencode.json",
        r#"{"plugin": ["opencode-guard"]}"#,
    );
    fs.set(&format!("{G}/opencode.jsonc"), r#"{"plugin": []}"#);
    fs.set(&format!("{G}/plugins/guard.ts"), "export default {}\n");
    fs.set(&in_w(".opencode/plugins/lint.js"), "export default {}\n");
    fs.set("/opt/oc/plugins/x.js", "export default {}\n");
    fs.set_dir("/home/me/.opencode/plugins");
    // `plugin/` is read like `plugins/`; a folder holding both is one row.
    fs.set(&format!("{G}/plugin/other.ts"), "export default {}\n");
    fs.set("/home/me/.opencode/plugin/x.js", "export default {}\n");
    let places = [
        "~/agents/opencode.json",
        "~/.config/opencode",
        "~/agents/reviewer/.opencode",
        "~/.opencode",
        "/opt/oc",
    ];
    // Plugins can approve what an agent with rules would ask about or deny (DECISIONS 105 (a)).
    for (agent, row) in [
        (example(), plugins_ask as fn(&str) -> Diagnostic),
        (deny_only(), plugins_deny),
        (open(), plugins),
    ] {
        assert_eq!(
            run(&agent, &fs, &host),
            places.iter().map(|place| row(place)).collect::<Vec<_>>()
        );
    }
}

#[test]
fn warns_about_instructions_every_agent_on_this_machine_gets() {
    let host = with_env(&[
        ("XDG_CONFIG_HOME", "/home/me/xdg"),
        ("OPENCODE_CONFIG_DIR", "/opt/oc"),
    ]);
    let fs = MemoryFs::new();
    fs.set("/home/me/xdg/opencode/AGENTS.md", "Be brief.\n");
    fs.set(&format!("{G}/AGENTS.md"), "Be brief.\n");
    fs.set("/opt/oc/AGENTS.md", "Be brief.\n");
    fs.set("/home/me/.claude/CLAUDE.md", "Be brief.\n");
    for agent in [example(), open()] {
        assert_eq!(
            run(&agent, &fs, &host),
            vec![
                user_instructions("~/xdg/opencode/AGENTS.md"),
                user_instructions("~/.config/opencode/AGENTS.md"),
                user_instructions("/opt/oc/AGENTS.md"),
                user_instructions("~/.claude/CLAUDE.md"),
            ]
        );
    }
    // Blank files add nothing.
    for path in [
        "/home/me/xdg/opencode/AGENTS.md",
        "/home/me/.config/opencode/AGENTS.md",
        "/opt/oc/AGENTS.md",
        "/home/me/.claude/CLAUDE.md",
    ] {
        fs.set(path, " \n\n");
    }
    assert_eq!(run(&example(), &fs, &host), vec![]);
}

#[test]
fn reads_your_claude_md_only_without_opencode_disable_claude_code_prompt() {
    let fs = MemoryFs::new();
    fs.set("/home/me/.claude/CLAUDE.md", "Be brief.\n");
    assert_eq!(
        inspect(&example(), &fs),
        vec![user_instructions("~/.claude/CLAUDE.md")]
    );
    let host = Host {
        present: vec!["OPENCODE_DISABLE_CLAUDE_CODE_PROMPT"],
        ..Host::default()
    };
    assert_eq!(run(&example(), &fs, &host), vec![]);
}

#[test]
fn warns_about_a_layer_s_instructions_naming_who_gets_them() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{G}/opencode.json"),
        r#"{"instructions": ["~/notes/*.md"]}"#,
    );
    fs.set(
        "/home/me/agents/opencode.json",
        r#"{"instructions": ["STYLE.md"]}"#,
    );
    fs.set(&in_w(".opencode/opencode.json"), r#"{"instructions": []}"#);
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            user_instructions("~/.config/opencode/opencode.json"),
            project_instructions("~/agents/opencode.json"),
        ]
    );
}

#[test]
fn warns_about_agents_md_in_each_ancestor_nearest_first() {
    let (fs, _) = applied(&example());
    fs.set("/home/me/agents/AGENTS.md", "Be brief.\n");
    fs.set("/home/me/AGENTS.md", "");
    fs.set("/AGENTS.md", "Be brief.\n");
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            parent_instructions("~/agents"),
            parent_instructions("~"),
            parent_instructions("/"),
        ]
    );
}

#[test]
fn warns_about_skills_in_the_other_sources_opencode_reads() {
    let (fs, _) = applied(&example());
    fs.set(&in_w(".claude/skills/lint/SKILL.md"), SKILL_MD);
    fs.set(&in_w(".agents/skills/lint/SKILL.md"), SKILL_MD);
    fs.set(&in_w(".opencode/skill/lint/SKILL.md"), SKILL_MD);
    fs.set("/home/me/.claude/skills/triage/SKILL.md", SKILL_MD);
    fs.set("/home/me/.agents/skills/triage/SKILL.md", SKILL_MD);
    fs.set(&format!("{G}/skills/deploy/SKILL.md"), SKILL_MD);
    fs.set_symlink(&format!("{G}/skills/release"), "/opt/skills/release");
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            other_skills(".claude/skills in reviewer's workspace", "lint"),
            other_skills(".agents/skills in reviewer's workspace", "lint"),
            other_skills(".opencode/skill in reviewer's workspace", "lint"),
            other_skills("~/.claude/skills", "triage"),
            other_skills("~/.agents/skills", "triage"),
            other_skills("~/.config/opencode/skills", "deploy, release"),
        ]
    );
}

#[test]
fn lists_the_ancestors_skill_sources_only_up_to_the_repository_root() {
    let skills = |fs: &MemoryFs| {
        fs.set("/home/me/agents/.claude/skills/lint/SKILL.md", SKILL_MD);
        fs.set("/home/me/agents/.agents/skills/lint/SKILL.md", SKILL_MD);
        fs.set("/home/me/agents/.opencode/skill/lint/SKILL.md", SKILL_MD);
        fs.set("/home/.agents/skills/lint/SKILL.md", SKILL_MD);
    };
    let in_agents = vec![
        other_skills("~/agents/.claude/skills", "lint"),
        other_skills("~/agents/.agents/skills", "lint"),
        other_skills("~/agents/.opencode/skill", "lint"),
    ];

    // No repository: the ancestors up to `R` are none.
    let fs = MemoryFs::new();
    skills(&fs);
    assert_eq!(inspect(&example(), &fs), vec![]);

    // `R` is `W`: none either.
    fs.set_dir(&in_w(".git"));
    assert_eq!(inspect(&example(), &fs), vec![]);

    // `R` is `~/agents`, with `.git` a worktree's file.
    let fs = MemoryFs::new();
    skills(&fs);
    fs.set(
        "/home/me/agents/.git",
        "gitdir: /src/main/.git/worktrees/agents\n",
    );
    assert_eq!(inspect(&example(), &fs), in_agents);

    // `R` is the home: its skill sources are listed once.
    let fs = MemoryFs::new();
    skills(&fs);
    fs.set_dir("/home/me/.git");
    fs.set("/home/me/.agents/skills/triage/SKILL.md", SKILL_MD);
    let mut expected = in_agents.clone();
    expected.push(other_skills("~/.agents/skills", "triage"));
    assert_eq!(inspect(&example(), &fs), expected);
}

#[test]
fn checks_instruction_file_names_exactly_on_a_case_insensitive_file_system() {
    let fs = MemoryFs::case_insensitive();
    for resource in render(&example()) {
        fs.set(
            resource.id.strip_prefix("file:").unwrap(),
            &resource.content,
        );
    }
    fs.set("/home/me/agents/Agents.md", "Be brief.\n");
    fs.set(&format!("{G}/Agents.md"), "Be brief.\n");
    fs.set(&in_w("OpenCode.jsonc"), "{}\n");
    // `exists` ignores case here, so it would find files OpenCode's names don't match.
    assert!(fs.exists("/home/me/agents/AGENTS.md").unwrap());
    assert!(fs.exists(&in_w("opencode.jsonc")).unwrap());
    assert_eq!(inspect(&example(), &fs), vec![]);

    fs.delete("/home/me/agents/Agents.md");
    fs.set("/home/me/agents/AGENTS.md", "Be brief.\n");
    fs.delete(&format!("{G}/Agents.md"));
    fs.set(&format!("{G}/AGENTS.md"), "Be brief.\n");
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            user_instructions("~/.config/opencode/AGENTS.md"),
            parent_instructions("~/agents"),
        ]
    );
}

#[test]
fn gives_the_same_diagnostics_whatever_state_says_since_no_row_waits_for_the_first_apply() {
    let (fs, recorded) = applied(&example());
    fs.set("/home/me/agents/AGENTS.md", "Be brief.\n");
    fs.set(&in_w(".agents/skills/lint/SKILL.md"), SKILL_MD);
    let expected = vec![
        parent_instructions("~/agents"),
        other_skills(".agents/skills in reviewer's workspace", "lint"),
    ];
    for state in [
        None,
        Some(InspectState::default()),
        Some(InspectState {
            managed: true,
            recorded,
        }),
    ] {
        let host = Host {
            state,
            ..Host::default()
        };
        assert_eq!(run(&example(), &fs, &host), expected);
    }
}

#[test]
fn never_reports_another_provider_s_files_while_state_records_them_after_a_switch() {
    let (fs, _) = applied(&example());
    // `codex`'s and `claude-code`'s files, still there after a switch to `opencode`.
    let old = [
        (in_w("AGENTS.md"), AGENTS_MD),
        (in_w(".codex/config.toml"), "model = \"o3\"\n"),
        (in_w(".agents/skills/code-review/SKILL.md"), SKILL_MD),
        (in_w("CLAUDE.md"), AGENTS_MD),
        (in_w(".mcp.json"), "{}\n"),
        (in_w(".claude/skills/code-review/SKILL.md"), SKILL_MD),
    ];
    for (path, content) in &old {
        fs.set(path, content);
    }
    let recorded = old.iter().map(|(path, _)| format!("file:{path}")).collect();
    let switch = Host {
        state: Some(InspectState {
            managed: false,
            recorded,
        }),
        ..Host::default()
    };
    assert_eq!(run(&example(), &fs, &switch), vec![]);
    // Once state no longer records them, they're someone else's.
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            other_skills(".claude/skills in reviewer's workspace", "code-review"),
            other_skills(".agents/skills in reviewer's workspace", "code-review"),
        ]
    );
}

#[test]
fn ignores_relative_home_variables_with_a_warning() {
    let host = with_env(&[
        ("OPENCODE_CONFIG", "oc.json"),
        ("OPENCODE_CONFIG_DIR", "opencode"),
        ("XDG_CONFIG_HOME", "$HOME/.config"),
    ]);
    let fs = MemoryFs::new();
    fs.set(&in_w("oc.json"), r#"{"permission": "deny"}"#);
    fs.set(&in_w("opencode/opencode.json"), r#"{"permission": "deny"}"#);
    fs.set(&format!("{G}/opencode.json"), r#"{"permission": "deny"}"#);
    fs.set(
        &in_w("$HOME/.config/opencode/opencode.json"),
        r#"{"tools": {}}"#,
    );
    // Still warned about, and also read against the workspace, where opencode runs
    // (DECISIONS 105 (b)).
    assert_eq!(
        run(&example(), &fs, &host),
        vec![
            relative_home("OPENCODE_CONFIG"),
            relative_home("OPENCODE_CONFIG_DIR"),
            relative_home("XDG_CONFIG_HOME"),
            other_rights(
                "~/agents/reviewer/$HOME/.config/opencode/opencode.json",
                "tools"
            ),
            other_rights("~/.config/opencode/opencode.json", "permission"),
            other_rights("~/agents/reviewer/opencode/opencode.json", "permission"),
            other_rights("~/agents/reviewer/oc.json", "permission"),
        ]
    );

    // A secret-looking relative value is named by what it is, read in the workspace.
    let dir = format!("{TOKEN}/oc");
    let host = with_env(&[("OPENCODE_CONFIG_DIR", dir.clone().leak())]);
    let fs = MemoryFs::new();
    fs.set(&in_w(&format!("{dir}/opencode.json")), r#"{"tools": {}}"#);
    let found = run(&example(), &fs, &host);
    shows_no_token(&found);
    assert_eq!(
        found,
        vec![
            relative_home("OPENCODE_CONFIG_DIR"),
            not_shown(other_rights(
                "the opencode.json in OPENCODE_CONFIG_DIR, read in reviewer's workspace",
                "tools"
            )),
        ]
    );
}

#[test]
fn expands_a_leading_tilde_in_home_variables_and_trims_them() {
    let host = with_env(&[
        ("OPENCODE_CONFIG", " ~/oc.json "),
        ("OPENCODE_CONFIG_DIR", "~/oc/"),
        ("XDG_CONFIG_HOME", "~/xdg"),
    ]);
    let fs = MemoryFs::new();
    fs.set("/home/me/xdg/opencode/opencode.json", r#"{"tools": {}}"#);
    fs.set("/home/me/oc/opencode.jsonc", r#"{"tools": {}}"#);
    fs.set("/home/me/oc.json", r#"{"tools": {}}"#);
    assert_eq!(
        run(&example(), &fs, &host),
        vec![
            other_rights("~/xdg/opencode/opencode.json", "tools"),
            other_rights("~/oc/opencode.jsonc", "tools"),
            other_rights("~/oc.json", "tools"),
        ]
    );
}

#[test]
fn gives_its_rows_in_the_order_of_section_6_8() {
    let host = Host {
        env: vec![("XDG_CONFIG_HOME", "xdg")],
        present: vec!["OPENCODE_CONFIG_CONTENT"],
        state: None,
        home: None,
    };
    let (fs, _) = applied(&example());
    fs.set(
        &format!("{G}/opencode.json"),
        r#"{"permission": {}, "mcp": {"jira": {}}, "plugin": ["x"], "instructions": ["y.md"]}"#,
    );
    fs.set(&in_w("opencode.jsonc"), "{}");
    fs.set("/sys-root/etc/opencode/opencode.json", "{}");
    fs.set(
        &in_w(".opencode/opencode.json"),
        r#"{"default_agent": "build"}"#,
    );
    fs.set("/home/me/agents/AGENTS.md", "Be brief.\n");
    fs.set("/home/me/.agents/skills/lint/SKILL.md", SKILL_MD);
    assert_eq!(
        codes(&run(&example(), &fs, &host)),
        vec![
            "opencode/relative-home",
            "opencode/other-rights",
            "opencode/two-files",
            "opencode/inline-config",
            "opencode/managed",
            "opencode/other-tools",
            "opencode/override",
            "opencode/plugins",
            "opencode/user-instructions",
            "opencode/parent-instructions",
            "opencode/other-skills",
        ]
    );
}

const NOT_SHOWN: &str = "(it looks like it holds a secret, so it isn't shown)";
const READABLE: &str = "make it readable, then rerun escadre plan";
/// A text `kit::import::looks_secret` flags.
const TOKEN: &str = "ghp_testtoken0123456789";

/// `row` with [`NOT_SHOWN`] at the end of its message.
fn not_shown(row: Diagnostic) -> Diagnostic {
    Diagnostic {
        message: format!("{} {NOT_SHOWN}", row.message),
        ..row
    }
}

/// Asserts that no message or fix of `found` holds `testtoken`.
fn shows_no_token(found: &[Diagnostic]) {
    for diagnostic in found {
        let text = format!("{} {:?}", diagnostic.message, diagnostic.fix);
        assert!(!text.contains("testtoken"), "{text}");
    }
}

/// A `MemoryFs` whose `read`, `exists`, `list_dir` and `entries` fail on `failing`, as a file or
/// folder you can't read does.
struct Failing<'a> {
    fs: &'a MemoryFs,
    failing: Vec<String>,
}

impl Failing<'_> {
    fn check(&self, path: &str) -> Result<()> {
        match self.failing.iter().any(|p| p == path) {
            true => Err(Error::Message(format!(
                "can't open {path}: permission denied"
            ))),
            false => Ok(()),
        }
    }
}

impl FileSystem for Failing<'_> {
    fn read(&self, path: &str) -> Result<Option<String>> {
        self.check(path)?;
        self.fs.read(path)
    }
    fn write(&self, path: &str, content: &str) -> Result<()> {
        self.fs.write(path, content)
    }
    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> Result<()> {
        self.fs.remove(path, prune_up_to)
    }
    fn exists(&self, path: &str) -> Result<bool> {
        self.check(path)?;
        self.fs.exists(path)
    }
    fn list_dir(&self, path: &str) -> Result<Option<Vec<String>>> {
        self.check(path)?;
        self.fs.list_dir(path)
    }
    fn entries(&self, path: &str) -> Result<Option<Vec<DirEntry>>> {
        self.check(path)?;
        self.fs.entries(path)
    }
}

fn unreadable(message: &str) -> Diagnostic {
    warning("opencode/unreadable", message, READABLE)
}

#[test]
fn never_quotes_a_server_name_or_a_key_that_looks_like_a_secret() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{G}/opencode.json"),
        &format!(
            r#"{{"agent": {{"{TOKEN}": {{"permission": {{}}}}}}, "permission": {{}}, "mcp": {{"jira": {{}}, "{TOKEN}": {{}}}}}}"#
        ),
    );
    fs.set(
        "/home/me/agents/opencode.json",
        &format!(r#"{{"agents": {{"{TOKEN}": {{"tools": {{}}}}}}, "mcp": {{"{TOKEN}": {{}}}}}}"#),
    );
    let found = inspect(&example(), &fs);
    shows_no_token(&found);
    let combined = "and OpenCode combines them with Escadre's in an order Escadre can't check";
    assert_eq!(
        found,
        vec![
            not_shown(other_rights(
                "~/.config/opencode/opencode.json",
                "permission"
            )),
            error(
                "opencode/other-rights",
                &format!(
                    "~/agents/opencode.json also sets permission rules, {combined} {NOT_SHOWN}"
                ),
                "move them into escadre.yaml, or remove them",
            ),
            warning(
                "opencode/other-tools",
                &format!(
                    "~/.config/opencode/opencode.json also loads MCP servers: jira {NOT_SHOWN}"
                ),
                "remove them there, or add them to escadre.yaml",
            ),
            warning(
                "opencode/other-tools",
                &format!("~/agents/opencode.json also loads MCP servers {NOT_SHOWN}"),
                "remove them there, or add them to escadre.yaml",
            ),
        ]
    );
}

#[test]
fn names_files_a_secret_looking_home_variable_locates_by_what_they_are() {
    let dir = format!("/opt/{TOKEN}/oc");
    let file = format!("/opt/{TOKEN}.json");
    let xdg = format!("/opt/{TOKEN}/xdg");
    let host = Host {
        env: vec![
            ("OPENCODE_CONFIG_DIR", dir.clone().leak()),
            ("OPENCODE_CONFIG", file.clone().leak()),
            ("XDG_CONFIG_HOME", xdg.clone().leak()),
        ],
        ..Host::default()
    };
    let fs = MemoryFs::new();
    fs.set(&format!("{xdg}/opencode/opencode.json"), r#"{"tools": {}}"#);
    fs.set(
        &format!("{xdg}/opencode/plugins/x.js"),
        "export default {}\n",
    );
    fs.set(
        &format!("{dir}/opencode.json"),
        &format!(
            r#"{{"permission": {{}}, "mcp": {{"jira": {{}}, "{TOKEN}": {{}}}}, "model": "x/y", "plugin": ["p"], "instructions": ["i.md"]}}"#
        ),
    );
    fs.set(
        &format!("{dir}/agents/helper.md"),
        "---\npermission:\n  bash: allow\n---\n",
    );
    fs.set(&format!("{dir}/plugins/x.js"), "export default {}\n");
    fs.set(&format!("{dir}/AGENTS.md"), "Be brief.\n");
    fs.set(&format!("{dir}/skills/lint/SKILL.md"), SKILL_MD);
    fs.set(&file, r#"{"tools": {}}"#);
    let found = run(&example(), &fs, &host);
    shows_no_token(&found);
    let in_dir = "the opencode.json in OPENCODE_CONFIG_DIR";
    assert_eq!(
        found,
        vec![
            not_shown(other_rights(
                "the opencode/opencode.json in XDG_CONFIG_HOME",
                "tools"
            )),
            not_shown(other_rights(in_dir, "permission")),
            not_shown(other_rights("the file OPENCODE_CONFIG names", "tools")),
            not_shown(other_rights(
                "the agents/helper.md in OPENCODE_CONFIG_DIR",
                "front matter"
            )),
            not_shown(other_tools(in_dir, "jira")),
            not_shown(overrides(in_dir, "model")),
            not_shown(plugins_ask(in_dir)),
            not_shown(plugins_ask("the opencode folder in XDG_CONFIG_HOME")),
            not_shown(plugins_ask("the folder OPENCODE_CONFIG_DIR names")),
            not_shown(user_instructions(in_dir)),
            not_shown(user_instructions("the AGENTS.md in OPENCODE_CONFIG_DIR")),
            not_shown(other_skills(
                "the skills folder in OPENCODE_CONFIG_DIR",
                "lint"
            )),
        ]
    );
}

#[test]
fn reads_a_tilde_in_a_home_variable_against_the_home_and_in_the_workspace() {
    let host = with_env(&[
        ("OPENCODE_CONFIG", "~/oc.json"),
        ("OPENCODE_CONFIG_DIR", "~"),
        ("XDG_CONFIG_HOME", "~/xdg/"),
    ]);
    let fs = MemoryFs::new();
    // Whether opencode expands `~` isn't documented: in the workspace, where it runs, `~` is a
    // folder.
    fs.set(&in_w("~/xdg/opencode/opencode.jsonc"), r#"{"tools": {}}"#);
    fs.set(&in_w("~/opencode.json"), r#"{"permission": {}}"#);
    fs.set(&in_w("~/oc.json"), r#"{"tools": {}}"#);
    fs.set(&in_w("~/plugins/x.js"), "export default {}\n");
    assert_eq!(
        run(&example(), &fs, &host),
        vec![
            other_rights("~/agents/reviewer/~/xdg/opencode/opencode.jsonc", "tools"),
            other_rights("~/agents/reviewer/~/opencode.json", "permission"),
            other_rights("~/agents/reviewer/~/oc.json", "tools"),
            plugins_ask("~/agents/reviewer/~"),
        ]
    );

    // Read in both places, a secret-looking one named by what it is.
    let xdg = format!("~/{TOKEN}/");
    let host = with_env(&[("XDG_CONFIG_HOME", xdg.leak())]);
    let fs = MemoryFs::new();
    fs.set(
        &format!("/home/me/{TOKEN}/opencode/opencode.json"),
        r#"{"tools": {}}"#,
    );
    fs.set(
        &in_w(&format!("~/{TOKEN}/opencode/opencode.json")),
        r#"{"tools": {}}"#,
    );
    let found = run(&example(), &fs, &host);
    shows_no_token(&found);
    assert_eq!(
        found,
        vec![
            not_shown(other_rights(
                "the opencode/opencode.json in XDG_CONFIG_HOME",
                "tools"
            )),
            not_shown(other_rights(
                "the opencode/opencode.json in XDG_CONFIG_HOME, read in reviewer's workspace",
                "tools"
            )),
        ]
    );
}

#[test]
fn turns_what_it_can_t_read_into_rows() {
    let (fs, _) = applied(&example());
    fs.set(&format!("{G}/opencode.json"), "{}");
    fs.set(&format!("{G}/agents/helper.md"), "Help.\n");
    fs.set("/home/me/.opencode/agents/helper.md", "Help.\n");
    fs.set("/sys-root/etc/opencode/opencode.json", "{}");
    fs.set(&in_w(".opencode/plugins/x.js"), "export default {}\n");
    fs.set("/home/me/.claude/CLAUDE.md", "Be brief.\n");
    fs.set("/home/me/agents/AGENTS.md", "Be brief.\n");
    fs.set("/home/me/.agents/skills/lint/SKILL.md", SKILL_MD);
    let failing = Failing {
        fs: &fs,
        failing: vec![
            format!("{G}/opencode.json"),
            format!("{G}/agents"),
            "/home/me/.opencode/agents/helper.md".into(),
            W.into(),
            "/sys-root/etc/opencode".into(),
            in_w(".opencode/plugins"),
            "/home/me/.claude/CLAUDE.md".into(),
            "/home/me/agents".into(),
            "/home/me/agents/.git".into(),
            "/home/me/.agents/skills".into(),
        ],
    };
    let any_rules = "and OpenCode would combine any permission rules";
    let can_t = |message: String| error("opencode/other-rights", &message, READABLE);
    let mut expected = vec![
        can_t(format!(
            "can't read ~/.config/opencode/opencode.json, {any_rules} there with Escadre's in an order Escadre can't check"
        )),
        can_t(format!(
            "can't list ~/.config/opencode/agents, {any_rules} in the agents there with Escadre's in an order Escadre can't check"
        )),
        can_t(format!(
            "can't read ~/.opencode/agents/helper.md, {any_rules} there with Escadre's in an order Escadre can't check"
        )),
        unreadable("can't list ~/agents/reviewer, so Escadre skipped its checks"),
        error(
            "opencode/managed",
            "can't check /etc/opencode, and managed settings there would override what Escadre writes",
            READABLE,
        ),
        error(
            "opencode/plugins",
            "can't list ~/agents/reviewer/.opencode/plugins, and plugins there can approve what reviewer would otherwise ask you about",
            READABLE,
        ),
        unreadable("can't read ~/.claude/CLAUDE.md, so Escadre skipped its checks"),
        unreadable("can't list ~/agents, so Escadre skipped its checks"),
        unreadable("can't check ~/agents/.git, so Escadre skipped its checks"),
        unreadable("can't list ~/.agents/skills, so Escadre skipped its checks"),
    ];
    assert_eq!(
        run_on(&example(), &failing, &fs, &Host::default()),
        expected
    );
    // Deny-only: the plugins row takes the deny form.
    expected[5] = error(
        "opencode/plugins",
        "can't list ~/agents/reviewer/.opencode/plugins, and plugins there may approve what reviewer denies",
        READABLE,
    );
    assert_eq!(
        run_on(&deny_only(), &failing, &fs, &Host::default()),
        expected
    );
    // Without rules, the managed directories don't matter and plugins only warn.
    expected[5] =
        unreadable("can't list ~/agents/reviewer/.opencode/plugins, so Escadre skipped its checks");
    expected.remove(4);
    assert_eq!(run_on(&open(), &failing, &fs, &Host::default()), expected);
}

#[test]
fn follows_folder_links_in_an_agent_folder_up_to_eight_deep() {
    let fs = MemoryFs::new();
    // A link whose target holds a markdown agent: on a real file system its files show through
    // the link.
    fs.set_symlink(&format!("{G}/agents/team"), "/opt/team");
    fs.set(
        &format!("{G}/agents/team/helper.md"),
        "---\npermission:\n  bash: allow\n---\n",
    );
    fs.set_symlink(&format!("{G}/agents/linked.md"), "/opt/linked.md");
    fs.set("/opt/linked.md", "---\ntools:\n  bash: true\n---\n");
    // A link to a file that isn't markdown, and one to nothing.
    fs.set_symlink(&format!("{G}/agents/notes"), "/opt/notes.txt");
    fs.set("/opt/notes.txt", "---\npermission: {}\n---\n");
    fs.set_symlink(&format!("{G}/agents/gone"), "/opt/gone");
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            other_rights("~/.config/opencode/agents/linked.md", "front matter"),
            other_rights("~/.config/opencode/agents/team/helper.md", "front matter"),
        ]
    );

    // Links in links, as a loop gives: the ninth isn't followed.
    let fs = MemoryFs::new();
    let mut dir = format!("{G}/agents");
    for _ in 0..9 {
        dir = format!("{dir}/a");
        fs.set_symlink(&dir, "/opt/a");
    }
    fs.set(&format!("{dir}/helper.md"), "Help.\n");
    assert_eq!(
        inspect(&example(), &fs),
        vec![error(
            "opencode/other-rights",
            &format!(
                "{} leads through more than 8 folder links, and OpenCode would combine any permission rules in the agents there with Escadre's in an order Escadre can't check",
                dir.replace("/home/me", "~")
            ),
            "replace the links with folders, then rerun escadre plan",
        )]
    );
}

#[test]
fn lists_at_most_256_folders_under_an_agent_folder_then_fails_closed() {
    // The agent folder and 255 below it: 256 listed, all checked.
    let wide = |folders: usize| {
        let fs = MemoryFs::new();
        for i in 0..folders {
            fs.set(&format!("{G}/agents/d{i:03}/helper.md"), "Help.\n");
        }
        fs.set(
            &format!("{G}/agents/d000/rules.md"),
            "---\npermission: {}\n---\n",
        );
        fs
    };
    assert_eq!(
        inspect(&example(), &wide(255)),
        vec![other_rights(
            "~/.config/opencode/agents/d000/rules.md",
            "front matter"
        )]
    );
    // One more folder than that: what it found still counts, then it stops (DECISIONS 105 (c)).
    assert_eq!(
        inspect(&example(), &wide(256)),
        vec![
            error(
                "opencode/other-rights",
                "~/.config/opencode/agents holds more folders than Escadre checks, and OpenCode would combine any permission rules in the agents there with Escadre's in an order Escadre can't check",
                "move what isn't an agent out of it, then rerun escadre plan",
            ),
            other_rights("~/.config/opencode/agents/d000/rules.md", "front matter"),
        ]
    );
}

#[test]
fn reads_v2_mcp_servers_as_servers() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{G}/opencode.json"),
        r#"{"mcp": {"timeout": {"startup": 1}, "servers": {"jira": {}, "github": {}}, "docs": {}}}"#,
    );
    fs.set(
        "/home/me/agents/opencode.json",
        r#"{"mcp": {"servers": {}, "timeout": {"startup": 1}}}"#,
    );
    fs.set(
        &in_w(".opencode/opencode.json"),
        r#"{"mcp": {"servers": "x"}}"#,
    );
    assert_eq!(
        inspect(&example(), &fs),
        vec![other_tools(
            "~/.config/opencode/opencode.json",
            "jira, github, docs"
        )]
    );
}

#[test]
fn reads_v2_agents_and_v1_mode_entries_like_agent_entries() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{G}/opencode.json"),
        r#"{"mode": {"build": {"permission": {}}, "plan": {"model": "x/y"}}, "agents": {"helper": {"permissions": []}}}"#,
    );
    fs.set(
        &in_w(".opencode/opencode.json"),
        r#"{"mode": {"reviewer": {}}, "agents": {"reviewer": {}, "helper": {}}}"#,
    );
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            other_rights(
                "~/.config/opencode/opencode.json",
                "mode.build.permission, agents.helper.permissions"
            ),
            overrides(
                "~/agents/reviewer/.opencode/opencode.json",
                "mode.reviewer, agents.reviewer"
            ),
        ]
    );
}

#[test]
fn warns_about_skills_in_every_config_folder_opencode_reads() {
    let host = with_env(&[
        ("XDG_CONFIG_HOME", "/home/me/xdg"),
        ("OPENCODE_CONFIG_DIR", "/opt/oc"),
    ]);
    let fs = MemoryFs::new();
    fs.set_dir("/home/me/agents/.git");
    fs.set("/home/me/agents/.opencode/skills/a/SKILL.md", SKILL_MD);
    fs.set("/home/me/xdg/opencode/skills/b/SKILL.md", SKILL_MD);
    fs.set("/home/me/xdg/opencode/skill/c/SKILL.md", SKILL_MD);
    fs.set(&format!("{G}/skill/d/SKILL.md"), SKILL_MD);
    fs.set("/home/me/.opencode/skills/e/SKILL.md", SKILL_MD);
    fs.set("/home/me/.opencode/skill/f/SKILL.md", SKILL_MD);
    fs.set("/opt/oc/skills/g/SKILL.md", SKILL_MD);
    fs.set("/opt/oc/skill/h/SKILL.md", SKILL_MD);
    // Above the repository root, `.opencode/skills` isn't a skill source.
    fs.set("/home/.opencode/skills/i/SKILL.md", SKILL_MD);
    assert_eq!(
        run(&example(), &fs, &host),
        vec![
            other_skills("~/agents/.opencode/skills", "a"),
            other_skills("~/xdg/opencode/skills", "b"),
            other_skills("~/xdg/opencode/skill", "c"),
            other_skills("~/.config/opencode/skill", "d"),
            other_skills("~/.opencode/skills", "e"),
            other_skills("~/.opencode/skill", "f"),
            other_skills("/opt/oc/skills", "g"),
            other_skills("/opt/oc/skill", "h"),
        ]
    );
}

#[test]
fn reads_a_blank_layer_as_one_without_settings() {
    let fs = MemoryFs::new();
    fs.set(&format!("{G}/opencode.json"), " \n\n");
    fs.set(&in_w(".opencode/opencode.jsonc"), "");
    assert_eq!(inspect(&example(), &fs), vec![]);
}

#[test]
fn inspects_through_a_file_system_that_refuses_writes() {
    let (fs, _) = applied(&example());
    fs.set(
        &format!("{G}/opencode.json"),
        r#"{"permission": {}, "mcp": {"jira": {}}, "plugin": ["x"], "instructions": ["y.md"]}"#,
    );
    fs.set(&in_w(".opencode/opencode.json"), r#"{"model": "x/y"}"#);
    fs.set("/home/me/agents/AGENTS.md", "Be brief.\n");
    fs.set("/home/me/.agents/skills/lint/SKILL.md", SKILL_MD);
    let before = fs.files();
    let expected = inspect(&example(), &fs);
    assert_eq!(
        codes(&expected),
        vec![
            "opencode/other-rights",
            "opencode/other-tools",
            "opencode/override",
            "opencode/plugins",
            "opencode/user-instructions",
            "opencode/parent-instructions",
            "opencode/other-skills",
        ]
    );
    // The core hands inspect a file system that refuses writes; every reader works through it.
    let read_only = ReadOnlyFs::new(&fs, "opencode", "inspecting");
    assert_eq!(
        run_on(&example(), &read_only, &fs, &Host::default()),
        expected
    );
    let refused = read_only
        .write(&in_w("AGENTS.md"), "changed\n")
        .expect_err("the file system refuses writes");
    assert_eq!(
        refused.to_string(),
        "opencode tried to write while inspecting"
    );
    assert_eq!(fs.ops(), Vec::<String>::new());
    assert_eq!(fs.files(), before);
}

#[test]
fn reads_plugin_and_instructions_only_when_they_hold_something() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{G}/opencode.json"),
        r#"{"plugin": null, "instructions": ""}"#,
    );
    fs.set(
        "/home/me/agents/opencode.json",
        r#"{"plugin": {}, "instructions": "STYLE.md"}"#,
    );
    fs.set(
        "/home/me/.opencode/opencode.json",
        r#"{"plugin": "guard", "instructions": 1}"#,
    );
    fs.set(&in_w(".opencode/opencode.json"), r#"{"plugin": {"a": 1}}"#);
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            plugins_ask("~/agents/reviewer/.opencode/opencode.json"),
            plugins_ask("~/.opencode/opencode.json"),
            project_instructions("~/agents/opencode.json"),
            user_instructions("~/.opencode/opencode.json"),
        ]
    );
}

#[test]
fn reads_a_file_two_layers_share_once_with_both_meanings() {
    // `~/.config/opencode` is `G` and `OPENCODE_CONFIG_DIR`, so its file is merged above
    // Escadre's; `~/.opencode` is the home's and an ancestor's, so its file reaches every agent.
    let host = with_env(&[("OPENCODE_CONFIG_DIR", G)]);
    let fs = MemoryFs::new();
    fs.set(&format!("{G}/opencode.json"), r#"{"model": "x/y"}"#);
    fs.set(
        "/home/me/.opencode/opencode.json",
        r#"{"instructions": ["a.md"]}"#,
    );
    assert_eq!(
        run(&example(), &fs, &host),
        vec![
            overrides("~/.config/opencode/opencode.json", "model"),
            user_instructions("~/.opencode/opencode.json"),
        ]
    );
}

#[test]
fn never_reports_files_state_records_as_layers_agents_or_instructions() {
    let (fs, _) = applied(&example());
    let old = [
        (in_w("opencode.jsonc"), r#"{"permission": {}}"#),
        (in_w(".opencode/opencode.json"), r#"{"model": "x/y"}"#),
        (
            in_w(".opencode/agents/helper.md"),
            "---\npermission: {}\n---\n",
        ),
        (format!("{G}/AGENTS.md"), "Be brief.\n"),
    ];
    for (path, content) in &old {
        fs.set(path, content);
    }
    let recorded = old.iter().map(|(path, _)| format!("file:{path}")).collect();
    let state = Host {
        state: Some(InspectState {
            managed: true,
            recorded,
        }),
        ..Host::default()
    };
    assert_eq!(run(&example(), &fs, &state), vec![]);
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            other_rights("~/agents/reviewer/opencode.jsonc", "permission"),
            other_rights(
                "~/agents/reviewer/.opencode/agents/helper.md",
                "front matter"
            ),
            two_files(),
            overrides("~/agents/reviewer/.opencode/opencode.json", "model"),
            user_instructions("~/.config/opencode/AGENTS.md"),
        ]
    );
}

/// A file system where every folder under `~/.config/opencode/agents` holds the links `a` and
/// `b` back to itself, and a `helper.md` that sets rules: two links back to one folder, as a
/// real file system shows them.
struct Looping<'a> {
    fs: &'a MemoryFs,
}

impl Looping<'_> {
    fn inside(path: &str) -> bool {
        path == format!("{G}/agents") || path.starts_with(&format!("{G}/agents/"))
    }
}

impl FileSystem for Looping<'_> {
    fn read(&self, path: &str) -> Result<Option<String>> {
        match Looping::inside(path) && path.ends_with("/helper.md") {
            true => Ok(Some("---\npermission: {}\n---\n".into())),
            false => self.fs.read(path),
        }
    }
    fn write(&self, path: &str, content: &str) -> Result<()> {
        self.fs.write(path, content)
    }
    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> Result<()> {
        self.fs.remove(path, prune_up_to)
    }
    fn exists(&self, path: &str) -> Result<bool> {
        self.fs.exists(path)
    }
    fn list_dir(&self, path: &str) -> Result<Option<Vec<String>>> {
        self.fs.list_dir(path)
    }
    fn entries(&self, path: &str) -> Result<Option<Vec<DirEntry>>> {
        match Looping::inside(path) && !path.ends_with(".md") {
            true => Ok(Some(vec![
                DirEntry::new("a", escadre_provider::EntryKind::Symlink),
                DirEntry::new("b", escadre_provider::EntryKind::Symlink),
                DirEntry::new("helper.md", escadre_provider::EntryKind::File),
            ])),
            false => self.fs.entries(path),
        }
    }
}

#[test]
fn gives_one_row_for_a_folder_its_links_loop_back_to() {
    // Each looped path reaches the same `helper.md`: it counts once, and the folder fails closed
    // with one row (DECISIONS 105, amended).
    let fs = MemoryFs::new();
    let looping = Looping { fs: &fs };
    assert_eq!(
        run_on(&example(), &looping, &fs, &Host::default()),
        vec![
            error(
                "opencode/other-rights",
                "~/.config/opencode/agents holds more folders than Escadre checks, and OpenCode would combine any permission rules in the agents there with Escadre's in an order Escadre can't check",
                "move what isn't an agent out of it, then rerun escadre plan",
            ),
            other_rights("~/.config/opencode/agents/helper.md", "front matter"),
        ]
    );
}

#[test]
fn counts_a_markdown_agent_a_link_reaches_again_once_but_keeps_distinct_ones() {
    let fs = MemoryFs::new();
    let rules = "---\npermission: {}\n---\n";
    fs.set(&format!("{G}/agents/helper.md"), rules);
    // The same folder through a link: its `helper.md` is the one above.
    fs.set_symlink(&format!("{G}/agents/again"), &format!("{G}/agents"));
    fs.set(&format!("{G}/agents/again/helper.md"), rules);
    // A different file under a link, and a copy outside any link, still count.
    fs.set_symlink(&format!("{G}/agents/team"), "/opt/team");
    fs.set(
        &format!("{G}/agents/team/helper.md"),
        "---\ntools: {}\n---\n",
    );
    fs.set(&format!("{G}/agents/copy/helper.md"), rules);
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            other_rights("~/.config/opencode/agents/copy/helper.md", "front matter"),
            other_rights("~/.config/opencode/agents/helper.md", "front matter"),
            other_rights("~/.config/opencode/agents/team/helper.md", "front matter"),
        ]
    );
}

#[test]
fn reads_a_tilde_without_a_home_in_the_workspace() {
    let host = Host {
        env: vec![("OPENCODE_CONFIG", "~/oc.json")],
        home: Some(""),
        ..Host::default()
    };
    let fs = MemoryFs::new();
    fs.set(&in_w("~/oc.json"), r#"{"tools": {}}"#);
    assert_eq!(
        run(&example(), &fs, &host),
        vec![
            relative_home("OPENCODE_CONFIG"),
            other_rights("/home/me/agents/reviewer/~/oc.json", "tools"),
        ]
    );
}

#[test]
fn reads_a_relative_home_variable_with_dots_as_the_path_it_names() {
    let host = with_env(&[
        ("OPENCODE_CONFIG", "./oc.json"),
        ("OPENCODE_CONFIG_DIR", "../oc/./x/.."),
    ]);
    let fs = MemoryFs::new();
    fs.set("/home/me/agents/oc/opencode.json", r#"{"tools": {}}"#);
    fs.set(&in_w("oc.json"), r#"{"tools": {}}"#);
    assert_eq!(
        run(&example(), &fs, &host),
        vec![
            relative_home("OPENCODE_CONFIG"),
            relative_home("OPENCODE_CONFIG_DIR"),
            other_rights("~/agents/oc/opencode.json", "tools"),
            other_rights("~/agents/reviewer/oc.json", "tools"),
        ]
    );
}

/// Like [`Looping`], but every folder under `~/.config/opencode/agents` holds the links `a` and
/// `b` back to itself, a `broken.md` it can't read and a `locked` folder it can't list.
struct LoopingUnreadable<'a> {
    fs: &'a MemoryFs,
}

impl FileSystem for LoopingUnreadable<'_> {
    fn read(&self, path: &str) -> Result<Option<String>> {
        match Looping::inside(path) && path.ends_with("/broken.md") {
            true => Err(Error::Message(format!(
                "can't open {path}: permission denied"
            ))),
            false => self.fs.read(path),
        }
    }
    fn write(&self, path: &str, content: &str) -> Result<()> {
        self.fs.write(path, content)
    }
    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> Result<()> {
        self.fs.remove(path, prune_up_to)
    }
    fn exists(&self, path: &str) -> Result<bool> {
        self.fs.exists(path)
    }
    fn list_dir(&self, path: &str) -> Result<Option<Vec<String>>> {
        self.fs.list_dir(path)
    }
    fn entries(&self, path: &str) -> Result<Option<Vec<DirEntry>>> {
        if !Looping::inside(path) || path.ends_with(".md") {
            return self.fs.entries(path);
        }
        if path.ends_with("/locked") {
            return Err(Error::Message(format!(
                "can't open {path}: permission denied"
            )));
        }
        Ok(Some(vec![
            DirEntry::new("a", escadre_provider::EntryKind::Symlink),
            DirEntry::new("b", escadre_provider::EntryKind::Symlink),
            DirEntry::new("broken.md", escadre_provider::EntryKind::File),
            DirEntry::new("locked", escadre_provider::EntryKind::Dir),
        ]))
    }
}

#[test]
fn gives_one_row_per_problem_in_a_folder_its_links_loop_back_to() {
    // Each looped path reaches the same unreadable file and the same unlistable folder: one row
    // each, beside the folder's own (DECISIONS 105, amended).
    let fs = MemoryFs::new();
    let looping = LoopingUnreadable { fs: &fs };
    let any_rules = "and OpenCode would combine any permission rules";
    assert_eq!(
        run_on(&example(), &looping, &fs, &Host::default()),
        vec![
            error(
                "opencode/other-rights",
                &format!(
                    "~/.config/opencode/agents holds more folders than Escadre checks, {any_rules} in the agents there with Escadre's in an order Escadre can't check"
                ),
                "move what isn't an agent out of it, then rerun escadre plan",
            ),
            error(
                "opencode/other-rights",
                &format!(
                    "can't read ~/.config/opencode/agents/broken.md, {any_rules} there with Escadre's in an order Escadre can't check"
                ),
                READABLE,
            ),
            error(
                "opencode/other-rights",
                &format!(
                    "can't list ~/.config/opencode/agents/locked, {any_rules} in the agents there with Escadre's in an order Escadre can't check"
                ),
                READABLE,
            ),
        ]
    );
}
