//! What `grok-build`'s `inspect` reports (M8 spec §9.8, §2.5, §2.7): one fixture per row of
//! §9.8's table on `MemoryFs`, with home `/home/me` and system root `/sys-root`, plus first
//! applies, a provider switch, repositories, exact names, files that don't parse or can't be
//! read, home variables, macOS managed preferences and text that looks like a secret. Every run
//! checks that `inspect` wrote and removed nothing.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};

use escadre_grok_build::GrokBuild;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, Diagnostic, DirEntry, Error, FileSystem, InspectState, Provider, ProviderContext,
    Result,
};

use common::*;

/// The user config, `H/config.toml` with `H` = `~/.grok`.
const USER: &str = "/home/me/.grok/config.toml";

/// The host `inspect` looks at.
struct Host {
    fs: MemoryFs,
    home: String,
    env: BTreeMap<String, String>,
    present: BTreeSet<String>,
    state: Option<InspectState>,
}

impl Host {
    /// An empty host where state already records `reviewer`, so the first-apply row stays quiet.
    fn new() -> Host {
        Host::on(MemoryFs::new())
    }

    fn on(fs: MemoryFs) -> Host {
        Host {
            fs,
            home: "/home/me".into(),
            env: BTreeMap::new(),
            present: BTreeSet::new(),
            state: Some(managed(&[])),
        }
    }

    fn file(self, path: &str, content: &str) -> Host {
        self.fs.set(path, content);
        self
    }

    fn dir(self, path: &str) -> Host {
        self.fs.set_dir(path);
        self
    }

    /// `/home/me/agents` is a repository, so it's `R` and the only ancestor up to it.
    fn in_repo(self) -> Host {
        self.dir("/home/me/agents/.git")
    }

    fn env(mut self, name: &str, value: &str) -> Host {
        self.env.insert(name.into(), value.into());
        self
    }

    fn home(mut self, home: &str) -> Host {
        self.home = home.into();
        self
    }

    fn present(mut self, name: &str) -> Host {
        self.present.insert(name.into());
        self
    }

    fn state(mut self, state: Option<InspectState>) -> Host {
        self.state = state;
        self
    }

    /// `inspect` of `agent`, which must not write or remove anything.
    fn inspect(&self, agent: &AgentSpec) -> Vec<Diagnostic> {
        self.inspect_through(&self.fs, agent)
    }

    /// `inspect` of `agent` reading through `fs`, a view of this host's files.
    fn inspect_through(&self, fs: &dyn FileSystem, agent: &AgentSpec) -> Vec<Diagnostic> {
        let ctx = ProviderContext {
            fs,
            home: self.home.clone(),
            env: self.env.clone(),
            env_present: self.present.clone(),
            http: None,
            account: None,
            system_root: "/sys-root".into(),
            state: self.state.clone(),
        };
        let found = GrokBuild.inspect(agent, &ctx).unwrap();
        assert_eq!(self.fs.ops(), Vec::<String>::new(), "inspect wrote");
        found
    }
}

/// State that records `reviewer` on `grok-build` here, with the files `recorded` (paths).
fn managed(recorded: &[&str]) -> InspectState {
    InspectState {
        managed: true,
        recorded: recorded.iter().map(|p| format!("file:{p}")).collect(),
    }
}

/// A `grok-build/<code>` error about `reviewer`, at `["agents", "reviewer"]`.
fn err(code: &str, message: &str, fix: &str) -> Diagnostic {
    error(&format!("grok-build/{code}"), message, fix, &[])
}

/// A `grok-build/<code>` warning about `reviewer`, at `["agents", "reviewer"]`.
fn warn(code: &str, message: &str, fix: &str) -> Diagnostic {
    warning(&format!("grok-build/{code}"), message, fix, &[])
}

/// `reviewer` relying on asking: `shell`, `files.write` and `web.fetch` are unlisted.
fn asking() -> AgentSpec {
    agent(&["files.read", "web.search"], &[], &[])
}

/// `reviewer` relying on nothing grok-build asks about: every built-in allowed, no tool.
fn settled() -> AgentSpec {
    agent(
        &[
            "shell",
            "files.read",
            "files.write",
            "web.fetch",
            "web.search",
        ],
        &[],
        &[],
    )
}

/// `settled` with `github`, its tools at `level`.
fn settled_with_github(allow: &[&str], ask: &[&str], deny: &[&str]) -> AgentSpec {
    let mut all = vec![
        "shell",
        "files.read",
        "files.write",
        "web.fetch",
        "web.search",
    ];
    all.extend_from_slice(allow);
    with_tools(agent(&all, ask, deny), vec![github()])
}

fn needs_trust() -> Diagnostic {
    warn(
        "needs-trust",
        "grok-build loads reviewer's AGENTS.md, skills and MCP servers only once you trust ~/agents/reviewer",
        "trust the folder when grok asks, or start it with grok --trust",
    )
}

fn managed_settings(file: &str) -> Diagnostic {
    warn(
        "managed",
        &format!("{file} holds managed settings that can override what Escadre writes"),
        "review them with whoever manages this machine",
    )
}

fn parent_config(file: &str) -> Diagnostic {
    warn(
        "parent-config",
        &format!("{file} also applies to reviewer"),
        "move its settings into escadre.yaml, or remove it",
    )
}

fn defined_twice(file: &str, tool: &str) -> Diagnostic {
    err(
        "tool-defined-twice",
        &format!(
            "{file} also defines {tool}, and Escadre can't tell how grok-build combines it with reviewer's, so its rules on {tool} may not hold"
        ),
        &format!("remove or rename {tool} in {file}"),
    )
}

/// The error a row gives for `file`, which doesn't parse at `at`.
fn cant_tell(code: &str, file: &str, at: &str, what: &str) -> Diagnostic {
    err(
        code,
        &format!("can't read {file}: {at}, so Escadre can't tell {what}"),
        "fix that line, then rerun",
    )
}

fn unreadable(file: &str, at: &str) -> Diagnostic {
    warn(
        "unreadable",
        &format!("can't read {file}: {at}, so Escadre skipped its checks"),
        "fix that line, then rerun",
    )
}

fn user_rights(rule: &str, runs: &str, fix: &str) -> Diagnostic {
    err(
        "user-rights",
        &format!("your grok-build config allows {rule}, so reviewer {runs} without asking"),
        fix,
    )
}

fn also_allows(rules: &str) -> Diagnostic {
    warn(
        "user-rights",
        &format!("your grok-build config also allows: {rules}"),
        "remove them, or deny them in escadre.yaml",
    )
}

fn mode(file: &str, mode: &str, where_: &str) -> Diagnostic {
    err(
        "permission-mode",
        &format!(
            "{file} starts grok-build in {mode} mode, where {where_}, so reviewer may change files without asking"
        ),
        &format!("remove permission_mode from {file}, or allow those rights in escadre.yaml"),
    )
}

fn sandbox_bash() -> Diagnostic {
    err(
        "sandbox-bash",
        "grok-build skips bash prompts while its sandbox is on (sandbox.auto_allow_bash), so reviewer may run shell commands without asking",
        "set auto_allow_bash = false under [sandbox] in ~/.grok/config.toml, or allow shell in escadre.yaml",
    )
}

#[test]
fn rejects_a_stored_permission_mode_that_runs_what_the_agent_relies_on_asking_for() {
    for (name, where_) in [
        ("acceptEdits", "edits run without asking"),
        ("bypassPermissions", "only some ask rules hold"),
        ("auto", "a safety check decides instead of you"),
    ] {
        let host = Host::new().file(USER, &format!("permission_mode = \"{name}\"\n"));
        assert_eq!(
            host.inspect(&asking()),
            vec![mode("~/.grok/config.toml", name, where_)],
            "{name}"
        );
        assert_eq!(host.inspect(&settled()), Vec::new(), "{name}");
    }
}

#[test]
fn counts_an_mcp_right_at_ask_or_an_unlisted_tool_as_relying_on_asking() {
    let host = Host::new().file(USER, "permission_mode = \"acceptEdits\"\n");
    let acceptance = vec![mode(
        "~/.grok/config.toml",
        "acceptEdits",
        "edits run without asking",
    )];
    assert_eq!(
        host.inspect(&settled_with_github(
            &["github.*"],
            &["github.add_issue_comment"],
            &[]
        )),
        acceptance
    );
    assert_eq!(
        host.inspect(&settled_with_github(&["github.get_pull_request"], &[], &[])),
        acceptance
    );
    assert_eq!(
        host.inspect(&settled_with_github(&["github.*"], &[], &[])),
        Vec::new()
    );
    assert_eq!(
        host.inspect(&settled_with_github(&[], &[], &["github.*"])),
        Vec::new()
    );
}

#[test]
fn accepts_the_default_plan_and_dont_ask_modes() {
    for name in ["default", "plan", "dontAsk"] {
        let host = Host::new().file(USER, &format!("permission_mode = \"{name}\"\n"));
        assert_eq!(host.inspect(&asking()), Vec::new(), "{name}");
    }
}

#[test]
fn takes_permission_mode_from_the_last_layer_that_sets_it() {
    let lower = Host::new()
        .file(
            "/sys-root/etc/grok/managed_config.toml",
            "permission_mode = \"acceptEdits\"\n",
        )
        .file(USER, "permission_mode = \"default\"\n");
    assert_eq!(
        lower.inspect(&asking()),
        vec![managed_settings("/etc/grok/managed_config.toml")]
    );
    let pinned = Host::new()
        .file(USER, "permission_mode = \"default\"\n")
        .file("/home/me/.grok/requirements.toml", "[sandbox]\n")
        .file(
            "/sys-root/etc/grok/requirements.toml",
            "permission_mode = \"bypassPermissions\"\n",
        );
    assert_eq!(
        pinned.inspect(&asking()),
        vec![
            mode(
                "/etc/grok/requirements.toml",
                "bypassPermissions",
                "only some ask rules hold"
            ),
            managed_settings("~/.grok/requirements.toml"),
            managed_settings("/etc/grok/requirements.toml"),
        ]
    );
}

#[test]
fn counts_a_permission_mode_key_in_any_table() {
    let host = Host::new().file(
        USER,
        "model = \"grok-4\"\n\n[ui]\ntheme = \"dark\"\npermission_mode = \"auto\"\n",
    );
    assert_eq!(
        host.inspect(&asking()),
        vec![mode(
            "~/.grok/config.toml",
            "auto",
            "a safety check decides instead of you"
        )]
    );
    let nested = Host::new().file(
        USER,
        "[[profiles]]\nname = \"ci\"\nsettings = { permission_mode = \"bypassPermissions\" }\n",
    );
    assert_eq!(
        nested.inspect(&asking()),
        vec![mode(
            "~/.grok/config.toml",
            "bypassPermissions",
            "only some ask rules hold"
        )]
    );
}

#[test]
fn names_a_mode_it_does_not_know_as_written() {
    for (text, shown) in [
        ("\"yolo\"", "yolo"),
        ("true", "true"),
        ("1 # my note here", "1"),
    ] {
        let host = Host::new().file(USER, &format!("permission_mode = {text}\n"));
        assert_eq!(
            host.inspect(&asking()),
            vec![mode(
                "~/.grok/config.toml",
                shown,
                "Escadre can't tell what runs without asking"
            )],
            "{text}"
        );
    }
}

#[test]
fn rejects_a_sandbox_that_skips_bash_prompts_while_shell_is_unlisted() {
    let profile = Host::new().file(USER, "[sandbox]\nprofile = \"workspace\"\n");
    assert_eq!(profile.inspect(&asking()), vec![sandbox_bash()]);
    let variable = Host::new().env("GROK_SANDBOX", "strict");
    assert_eq!(variable.inspect(&asking()), vec![sandbox_bash()]);
    let shell = agent(&["shell", "files.read", "web.search"], &[], &[]);
    assert_eq!(profile.inspect(&shell), Vec::new());
    assert_eq!(variable.inspect(&shell), Vec::new());
}

#[test]
fn keeps_bash_prompts_when_the_last_layer_turns_auto_allow_bash_off_or_no_sandbox_is_on() {
    let off = Host::new().file(
        USER,
        "[sandbox]\nprofile = \"workspace\"\nauto_allow_bash = false\n",
    );
    assert_eq!(off.inspect(&asking()), Vec::new());
    let back_on = Host::new()
        .file(
            USER,
            "[sandbox]\nprofile = \"workspace\"\nauto_allow_bash = false\n",
        )
        .file(
            "/sys-root/etc/grok/requirements.toml",
            "[sandbox]\nauto_allow_bash = true\n",
        );
    assert_eq!(
        back_on.inspect(&asking()),
        vec![
            sandbox_bash(),
            managed_settings("/etc/grok/requirements.toml")
        ]
    );
    let profile_off = Host::new().file(USER, "[sandbox]\nprofile = \"off\"\n");
    assert_eq!(profile_off.inspect(&asking()), Vec::new());
    let variable_off = Host::new().env("GROK_SANDBOX", " off ");
    assert_eq!(variable_off.inspect(&asking()), Vec::new());
    let not_a_boolean = Host::new().file(
        USER,
        "[sandbox]\nprofile = \"workspace\"\nauto_allow_bash = \"false\"\n",
    );
    assert_eq!(not_a_boolean.inspect(&asking()), vec![sandbox_bash()]);
    let turned_off = Host::new()
        .file(USER, "[sandbox]\nprofile = \"workspace\"\n")
        .file(
            "/home/me/.grok/requirements.toml",
            "sandbox = { profile = \"off\" }\n",
        );
    assert_eq!(
        turned_off.inspect(&asking()),
        vec![managed_settings("~/.grok/requirements.toml")]
    );
}

#[test]
fn rejects_another_definition_of_a_server_the_agent_restricts() {
    let mcp =
        r#"{"mcpServers": {"github": {"command": "gh-mcp"}, "docs": {"url": "https://docs"}}}"#;
    let host = Host::new()
        .in_repo()
        .file(USER, "[mcp_servers.github]\ncommand = \"gh-mcp\"\n")
        .file("/home/me/.claude.json", mcp)
        .file(&format!("{W}/.mcp.json"), mcp)
        .file(&format!("{W}/.cursor/mcp.json"), mcp)
        .file(
            "/home/me/agents/.grok/config.toml",
            "[mcp_servers.github]\ncommand = \"gh-mcp\"\n",
        );
    assert_eq!(
        host.inspect(&example()),
        vec![
            defined_twice("~/.grok/config.toml", "github"),
            defined_twice("~/.claude.json", "github"),
            defined_twice("~/agents/reviewer/.mcp.json", "github"),
            defined_twice("~/agents/reviewer/.cursor/mcp.json", "github"),
            defined_twice("~/agents/.grok/config.toml", "github"),
            parent_config("~/agents/.grok/config.toml"),
        ]
    );
    let denies = with_tools(
        settled_with_github(&["github.*", "docs.*"], &[], &["github.merge_pull_request"]),
        vec![github(), docs()],
    );
    assert_eq!(host.inspect(&denies), host.inspect(&example()));
}

#[test]
fn leaves_other_definitions_of_a_server_the_agent_does_not_restrict_alone() {
    let host = Host::new()
        .file(USER, "[mcp_servers.github]\ncommand = \"gh-mcp\"\n")
        .file(
            "/home/me/.claude.json",
            r#"{"mcpServers": {"github": {"command": "gh-mcp"}}}"#,
        );
    assert_eq!(
        host.inspect(&settled_with_github(&["github.*"], &[], &[])),
        Vec::new()
    );
    assert_eq!(
        host.inspect(&settled_with_github(&[], &[], &[])),
        Vec::new()
    );
}

#[test]
fn rejects_allow_rules_elsewhere_that_match_what_the_agent_relies_on_asking_for() {
    let host = Host::new().file(
        USER,
        "[permission]\nallow = [\"Bash(git *)\", \"Edit(**/*.rs)\", \"WebFetch(domain:example.com)\", \"MCPTool(github__merge_pull_request)\", \"MCPTool(*__*)\"]\n",
    );
    let agent = with_tools(asking(), vec![github()]);
    assert_eq!(
        host.inspect(&agent),
        vec![
            user_rights(
                "Bash(git *)",
                "runs git commands",
                "remove it there, or allow shell in escadre.yaml"
            ),
            user_rights(
                "Edit(**/*.rs)",
                "edits files",
                "remove it there, or allow files.write in escadre.yaml"
            ),
            user_rights(
                "WebFetch(domain:example.com)",
                "fetches web pages",
                "remove it there"
            ),
            user_rights(
                "MCPTool(github__merge_pull_request)",
                "uses github.merge_pull_request",
                "remove it there, or allow github.merge_pull_request in escadre.yaml"
            ),
            user_rights(
                "MCPTool(*__*)",
                "uses github's tools",
                "remove it there, or allow github.* in escadre.yaml"
            ),
        ]
    );
}

#[test]
fn says_shell_commands_for_a_rule_that_names_no_command() {
    let host = Host::new().file(USER, "[permission]\nallow = [\"Bash\", \"Bash(*)\"]\n");
    let shell = "remove it there, or allow shell in escadre.yaml";
    assert_eq!(
        host.inspect(&asking()),
        vec![
            user_rights("Bash", "runs shell commands", shell),
            user_rights("Bash(*)", "runs shell commands", shell),
        ]
    );
}

#[test]
fn reads_allow_rules_from_every_layer_a_parent_config_and_claude_local_settings() {
    let host = Host::new()
        .in_repo()
        .file(
            "/sys-root/etc/grok/managed_config.toml",
            "[permission]\nallow = [\"Bash(make *)\"]\n",
        )
        .file(
            USER,
            "[permission]\nrules = [\n  { action = \"deny\", tool = \"bash\", pattern = \"rm *\" },\n  { action = \"allow\", tool = \"bash\", pattern = \"git *\" },\n  { action = \"allow\", tool = \"read\" },\n]\n",
        )
        .file(
            "/home/me/agents/.grok/config.toml",
            "[[permission.rules]]\naction = \"allow\"\ntool = \"edit\"\n",
        )
        .file(
            &format!("{W}/.claude/settings.local.json"),
            r#"{"permissions": {"allow": ["Bash(npm run test:*)", "Bash(git *)"], "deny": ["Edit"]}}"#,
        );
    let shell = "remove it there, or allow shell in escadre.yaml";
    assert_eq!(
        host.inspect(&asking()),
        vec![
            user_rights("Bash(make *)", "runs make commands", shell),
            user_rights("Bash(git *)", "runs git commands", shell),
            user_rights(
                "Edit",
                "edits files",
                "remove it there, or allow files.write in escadre.yaml"
            ),
            user_rights("Bash(npm run test:*)", "runs npm commands", shell),
            also_allows("Read"),
            parent_config("~/agents/.grok/config.toml"),
            managed_settings("/etc/grok/managed_config.toml"),
        ]
    );
}

#[test]
fn warns_about_other_allow_rules_there() {
    let host = Host::new().file(
        USER,
        "[permission]\nallow = [\"Read(src/**)\", \"Grep\", \"Read(src/**)\", \"Bash(git *)\", \"MCPTool(github__get_pull_request)\"]\n",
    );
    assert_eq!(
        host.inspect(&settled_with_github(&["github.*"], &[], &[])),
        vec![also_allows(
            "Read(src/**), Grep, Bash(git *), MCPTool(github__get_pull_request)"
        )]
    );
}

#[test]
fn matches_mcp_rules_against_the_tools_the_agent_relies_on_asking_for() {
    let host = Host::new().file(
        USER,
        "[permission]\nallow = [\"MCPTool(github__get_pull_request)\", \"MCPTool(github__merge_pull_request)\", \"MCPTool(github__*)\", \"MCPTool(jira__*)\", \"MCPTool(github__add_issue_comment)\"]\n",
    );
    let agent = settled_with_github(
        &["github.*"],
        &["github.merge_pull_request"],
        &["github.add_issue_comment"],
    );
    assert_eq!(
        host.inspect(&agent),
        vec![
            user_rights(
                "MCPTool(github__merge_pull_request)",
                "uses github.merge_pull_request",
                "remove it there, or allow github.merge_pull_request in escadre.yaml"
            ),
            user_rights(
                "MCPTool(github__*)",
                "uses github's tools",
                "remove it there, or allow github.* in escadre.yaml"
            ),
            also_allows(
                "MCPTool(github__get_pull_request), MCPTool(jira__*), MCPTool(github__add_issue_comment)"
            ),
        ]
    );
    // A bare `MCPTool` is a tool-wide wildcard (DECISIONS 119 (a)), compact or structured.
    let bare = user_rights(
        "MCPTool",
        "uses github's tools",
        "remove it there, or allow github.* in escadre.yaml",
    );
    let compact = Host::new().file(USER, "[permission]\nallow = [\"MCPTool\"]\n");
    assert_eq!(compact.inspect(&agent), vec![bare.clone()]);
    let structured = Host::new().file(
        USER,
        "[[permission.rules]]\naction = \"allow\"\ntool = \"mcptool\"\n",
    );
    assert_eq!(structured.inspect(&agent), vec![bare]);
    assert_eq!(
        compact.inspect(&settled_with_github(&["github.*"], &[], &[])),
        vec![also_allows("MCPTool")]
    );
}

#[test]
fn rejects_a_config_overlay_while_the_agent_relies_on_asking() {
    let host = Host::new()
        .present("GROK_CONFIG")
        .present("GROK_CONFIG_PATH");
    let overlay = |var: &str| {
        err(
            "config-overlay",
            &format!(
                "{var} is set on this host, and it can change grok-build's settings in ways Escadre can't check"
            ),
            "unset it where you run grok",
        )
    };
    assert_eq!(
        host.inspect(&asking()),
        vec![overlay("GROK_CONFIG"), overlay("GROK_CONFIG_PATH")]
    );
    assert_eq!(host.inspect(&settled()), Vec::new());
}

#[test]
fn warns_on_a_first_apply_that_grok_build_needs_the_folder_trusted() {
    assert_eq!(
        Host::new().state(None).inspect(&asking()),
        vec![needs_trust()]
    );
    assert_eq!(
        Host::new()
            .state(Some(InspectState::default()))
            .inspect(&asking()),
        vec![needs_trust()]
    );
    assert_eq!(Host::new().inspect(&asking()), Vec::new());
}

#[test]
fn warns_about_other_servers_in_the_user_config() {
    let host = Host::new().file(
        USER,
        "[mcp_servers.jira]\ncommand = \"jira-mcp\"\n\n[mcp_servers.github]\ncommand = \"gh-mcp\"\n\n[mcp_servers.sentry]\nurl = \"https://mcp.sentry.dev/mcp\"\n",
    );
    assert_eq!(
        host.inspect(&settled_with_github(&["github.*"], &[], &[])),
        vec![warn(
            "user-tools",
            "your grok-build config also loads MCP servers: jira, sentry",
            "remove them from ~/.grok/config.toml, or add them to escadre.yaml",
        )]
    );
}

#[test]
fn warns_about_other_servers_in_compat_sources() {
    let host = Host::new()
        .file(
            "/home/me/.claude.json",
            r#"{"projects": {}, "mcpServers": {"jira": {"command": "jira-mcp"}, "github": {"command": "gh-mcp"}}}"#,
        )
        .file(
            &format!("{W}/.mcp.json"),
            r#"{"mcpServers": {"lint": {"command": "lint-mcp"}}}"#,
        )
        .file(
            &format!("{W}/.cursor/mcp.json"),
            r#"{"mcpServers": {"sentry": {"url": "https://mcp.sentry.dev/mcp"}}}"#,
        );
    let claude = "remove them there, or turn off grok-build's Claude compatibility for MCP servers";
    assert_eq!(
        host.inspect(&settled_with_github(&["github.*"], &[], &[])),
        vec![
            warn(
                "compat-tools",
                "grok-build also loads MCP servers from ~/.claude.json: jira",
                claude
            ),
            warn(
                "compat-tools",
                "grok-build also loads MCP servers from ~/agents/reviewer/.mcp.json: lint",
                claude
            ),
            warn(
                "compat-tools",
                "grok-build also loads MCP servers from ~/agents/reviewer/.cursor/mcp.json: sentry",
                "remove them there, or turn off grok-build's Cursor compatibility for MCP servers"
            ),
        ]
    );
}

#[test]
fn warns_about_instructions_every_grok_build_agent_on_this_machine_gets() {
    let host = Host::new()
        .file("/home/me/.grok/rules/style.md", "Use tabs.\n")
        .file("/home/me/.claude/rules/team/review.md", "Be kind.\n")
        .file("/home/me/.cursor/rules/go.mdc", "Run gofmt.\n")
        .file("/home/me/.claude/CLAUDE.md", "Be brief.\n")
        .file("/home/me/.claude/Claude.md", "Be precise.\n")
        .file("/home/me/.claude/AGENTS.md", " \n")
        .dir("/home/me/.claude/AGENT.md");
    let adds =
        |file: &str| format!("{file} adds instructions to every grok-build agent on this machine");
    let claude = "empty it, or turn off grok-build's Claude compatibility for instructions";
    assert_eq!(
        host.inspect(&settled()),
        vec![
            warn(
                "user-instructions",
                &adds("~/.grok/rules"),
                "empty it, or move its content into a role file"
            ),
            warn("user-instructions", &adds("~/.claude/rules"), claude),
            warn(
                "user-instructions",
                &adds("~/.cursor/rules"),
                "empty it, or turn off grok-build's Cursor compatibility for instructions"
            ),
            warn("user-instructions", &adds("~/.claude/Claude.md"), claude),
            warn("user-instructions", &adds("~/.claude/CLAUDE.md"), claude),
        ]
    );
}

#[test]
fn warns_about_other_instruction_files_and_rules_in_the_workspace() {
    let host = Host::new()
        .file(&format!("{W}/AGENTS.md"), "Escadre's own.\n")
        .file(&format!("{W}/CLAUDE.md"), "More rules.\n")
        .file(&format!("{W}/CLAUDE.local.md"), "")
        .file(&format!("{W}/.grok/rules/style.md"), "Use tabs.\n")
        .file(&format!("{W}/.cursor/rules/go.mdc"), "Run gofmt.\n")
        .dir(&format!("{W}/.claude/rules"));
    let adds = |what: &str| {
        warn(
            "workspace-instructions",
            &format!(
                "{what} in reviewer's workspace adds instructions that aren't in escadre.yaml"
            ),
            "delete it, or move its content into the role file",
        )
    };
    assert_eq!(
        host.inspect(&settled()),
        vec![
            adds("CLAUDE.md"),
            adds("CLAUDE.local.md"),
            adds(".grok/rules"),
            adds(".cursor/rules"),
        ]
    );
}

#[test]
fn warns_about_instructions_in_each_parent_up_to_the_repository_root() {
    let host = Host::new()
        .dir("/home/me/.git")
        .file("/home/me/agents/AGENTS.md", "Parent rules.\n")
        .file("/home/me/agents/.claude/rules/review.md", "Be kind.\n")
        .file("/home/me/CLAUDE.md", "Home rules.\n")
        .file("/home/AGENTS.md", "Above the repository.\n")
        .file("/AGENTS.md", "Above the repository.\n");
    let gives = |file: &str| {
        warn(
            "parent-instructions",
            &format!("{file} also gives reviewer instructions"),
            "move it, or move reviewer's workspace",
        )
    };
    assert_eq!(
        host.inspect(&settled()),
        vec![
            gives("~/agents/AGENTS.md"),
            gives("~/agents/.claude/rules"),
            gives("~/CLAUDE.md"),
        ]
    );
}

#[test]
fn reads_no_parent_outside_a_repository_or_when_the_workspace_is_its_root() {
    let parents = |host: Host| {
        host.file("/home/me/agents/AGENTS.md", "Parent rules.\n")
            .file(
                "/home/me/agents/.grok/config.toml",
                "[permission]\nallow = [\"Bash\"]\n",
            )
            .file("/home/me/agents/.claude/rules/review.md", "Be kind.\n")
    };
    assert_eq!(parents(Host::new()).inspect(&asking()), Vec::new());
    assert_eq!(
        parents(Host::new().dir(&format!("{W}/.git"))).inspect(&asking()),
        Vec::new()
    );
}

#[test]
fn warns_about_a_grok_config_in_a_parent() {
    let host = Host::new().in_repo().file(
        "/home/me/agents/.grok/config.toml",
        "[mcp_servers.jira]\ncommand = \"jira-mcp\"\n",
    );
    assert_eq!(
        host.inspect(&asking()),
        vec![parent_config("~/agents/.grok/config.toml")]
    );
}

#[test]
fn warns_about_managed_settings_and_requirements() {
    let host = Host::new()
        .file("/sys-root/etc/grok/managed_config.toml", "")
        .file("/home/me/.grok/managed_config.toml", "")
        .file(USER, "")
        .file("/home/me/.grok/requirements.toml", "")
        .file("/sys-root/etc/grok/requirements.toml", "");
    assert_eq!(
        host.inspect(&asking()),
        vec![
            managed_settings("/etc/grok/managed_config.toml"),
            managed_settings("~/.grok/managed_config.toml"),
            managed_settings("~/.grok/requirements.toml"),
            managed_settings("/etc/grok/requirements.toml"),
        ]
    );
}

#[test]
fn warns_about_skills_from_other_sources() {
    let host = Host::new()
        .file(&format!("{W}/.grok/skills/code-review/SKILL.md"), SKILL_MD)
        .file(&format!("{W}/.grok/skills/extra/SKILL.md"), SKILL_MD)
        .file(&format!("{W}/.claude/skills/lint/SKILL.md"), SKILL_MD)
        .file(&format!("{W}/.cursor/skills/fmt/SKILL.md"), SKILL_MD)
        .file("/home/me/.grok/skills/deploy/SKILL.md", SKILL_MD)
        .file("/home/me/.agents/skills/notes/SKILL.md", SKILL_MD);
    let adds = |dir: &str, skill: &str| {
        warn(
            "other-skills",
            &format!("{dir} adds skills escadre.yaml doesn't describe: {skill}"),
            "remove them, or add them to escadre.yaml",
        )
    };
    assert_eq!(
        host.inspect(&example()),
        vec![
            adds(".claude/skills in reviewer's workspace", "lint"),
            adds(".cursor/skills in reviewer's workspace", "fmt"),
            adds("~/.grok/skills", "deploy"),
            adds("~/.agents/skills", "notes"),
        ]
    );
}

#[test]
fn never_reports_the_files_state_records_for_the_agent() {
    let old = [
        format!("{W}/CLAUDE.md"),
        format!("{W}/.mcp.json"),
        format!("{W}/.claude/settings.local.json"),
        format!("{W}/.claude/skills/code-review/SKILL.md"),
        format!("{W}/.claude/rules/review.md"),
        format!("{W}/.cursor/mcp.json"),
        format!("{W}/.cursor/skills/code-review/SKILL.md"),
    ];
    let mcp =
        r#"{"mcpServers": {"github": {"command": "gh-mcp"}, "jira": {"command": "jira-mcp"}}}"#;
    let switch = |state: InspectState| {
        Host::new()
            .file(&old[0], "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nYou review pull requests.\n")
            .file(&old[1], mcp)
            .file(&old[2], r#"{"permissions": {"allow": ["Bash(git *)"]}}"#)
            .file(&old[3], SKILL_MD)
            .file(&old[4], "Be kind.\n")
            .file(&old[5], mcp)
            .file(&old[6], SKILL_MD)
            .state(Some(state))
    };
    let recorded: Vec<&str> = old.iter().map(String::as_str).collect();
    let mut state = managed(&recorded);
    state.managed = false;
    assert_eq!(switch(state).inspect(&example()), vec![needs_trust()]);

    let compat = |file: &str| {
        warn(
            "compat-tools",
            &format!("grok-build also loads MCP servers from {file}: jira"),
            "remove them there, or turn off grok-build's Claude compatibility for MCP servers",
        )
    };
    let workspace = |what: &str| {
        warn(
            "workspace-instructions",
            &format!(
                "{what} in reviewer's workspace adds instructions that aren't in escadre.yaml"
            ),
            "delete it, or move its content into the role file",
        )
    };
    let skills = |dir: &str| {
        warn(
            "other-skills",
            &format!(
                "{dir} in reviewer's workspace adds skills escadre.yaml doesn't describe: code-review"
            ),
            "remove them, or add them to escadre.yaml",
        )
    };
    let mut cursor = compat("~/agents/reviewer/.cursor/mcp.json");
    cursor.fix = Some(
        "remove them there, or turn off grok-build's Cursor compatibility for MCP servers".into(),
    );
    assert_eq!(
        switch(InspectState::default()).inspect(&example()),
        vec![
            defined_twice("~/agents/reviewer/.mcp.json", "github"),
            defined_twice("~/agents/reviewer/.cursor/mcp.json", "github"),
            user_rights(
                "Bash(git *)",
                "runs git commands",
                "remove it there, or allow shell in escadre.yaml"
            ),
            needs_trust(),
            compat("~/agents/reviewer/.mcp.json"),
            cursor,
            workspace("CLAUDE.md"),
            workspace(".claude/rules"),
            skills(".claude/skills"),
            skills(".cursor/skills"),
        ]
    );
}

#[test]
fn checks_the_home_once_when_it_is_the_repository_root() {
    let host = Host::new()
        .dir("/home/me/.git")
        .file(USER, "[mcp_servers.jira]\ncommand = \"jira-mcp\"\n")
        .file("/home/me/.grok/rules/style.md", "Use tabs.\n")
        .file("/home/me/.claude/rules/review.md", "Be kind.\n");
    let adds =
        |file: &str| format!("{file} adds instructions to every grok-build agent on this machine");
    assert_eq!(
        host.inspect(&settled()),
        vec![
            warn(
                "user-tools",
                "your grok-build config also loads MCP servers: jira",
                "remove them from ~/.grok/config.toml, or add them to escadre.yaml",
            ),
            warn(
                "user-instructions",
                &adds("~/.grok/rules"),
                "empty it, or move its content into a role file"
            ),
            warn(
                "user-instructions",
                &adds("~/.claude/rules"),
                "empty it, or turn off grok-build's Claude compatibility for instructions"
            ),
        ]
    );
}

#[test]
fn checks_instruction_file_names_exactly_on_a_case_insensitive_file_system() {
    let host = Host::on(MemoryFs::case_insensitive())
        .in_repo()
        .file(&format!("{W}/AGENTS.md"), "Escadre's own.\n")
        .file("/home/me/agents/AGENTS.md", "Parent rules.\n")
        .file("/home/me/.claude/AGENTS.md", "Home rules.\n");
    assert!(host.fs.exists(&format!("{W}/Agents.md")).unwrap());
    assert_eq!(
        host.inspect(&settled()),
        vec![
            warn(
                "user-instructions",
                "~/.claude/AGENTS.md adds instructions to every grok-build agent on this machine",
                "empty it, or turn off grok-build's Claude compatibility for instructions",
            ),
            warn(
                "parent-instructions",
                "~/agents/AGENTS.md also gives reviewer instructions",
                "move it, or move reviewer's workspace",
            ),
        ]
    );
    let other_case =
        Host::on(MemoryFs::case_insensitive()).file(&format!("{W}/Agents.md"), "Mine.\n");
    assert_eq!(
        other_case.inspect(&settled()),
        vec![warn(
            "workspace-instructions",
            "Agents.md in reviewer's workspace adds instructions that aren't in escadre.yaml",
            "delete it, or move its content into the role file",
        )]
    );
}

#[test]
fn skips_a_file_that_does_not_parse_with_a_warning_when_no_row_relies_on_it() {
    let host = Host::new()
        .in_repo()
        .file("/sys-root/etc/grok/requirements.toml", "[sandbox\n")
        .file(USER, "permission_mode = \n")
        .file("/home/me/.claude.json", "{\"mcpServers\": ")
        .file("/home/me/agents/.grok/config.toml", "[[permission.rules]\n")
        .file(
            &format!("{W}/.claude/settings.local.json"),
            "{\n  \"permissions\": [\n}\n",
        );
    assert_eq!(
        host.inspect(&settled()),
        vec![
            parent_config("~/agents/.grok/config.toml"),
            managed_settings("/etc/grok/requirements.toml"),
            unreadable("~/.grok/config.toml", "line 1, column 19"),
            unreadable("/etc/grok/requirements.toml", "line 1, column 9"),
            unreadable("~/.claude.json", "line 1, column 15"),
            unreadable("~/agents/.grok/config.toml", "line 1, column 20"),
            unreadable(
                "~/agents/reviewer/.claude/settings.local.json",
                "line 3, column 1"
            ),
        ]
    );
}

#[test]
fn turns_a_config_layer_that_does_not_parse_into_the_errors_of_the_rows_that_read_it() {
    let user = Host::new().file(USER, "permission_mode = \n");
    let at = "line 1, column 19";
    assert_eq!(
        user.inspect(&example()),
        vec![
            cant_tell(
                "permission-mode",
                "~/.grok/config.toml",
                at,
                "which mode it starts grok-build in"
            ),
            cant_tell(
                "sandbox-bash",
                "~/.grok/config.toml",
                at,
                "whether grok-build skips bash prompts"
            ),
            cant_tell(
                "tool-defined-twice",
                "~/.grok/config.toml",
                at,
                "which MCP servers it defines"
            ),
            cant_tell("user-rights", "~/.grok/config.toml", at, "what it allows"),
        ]
    );
    let requirements = Host::new().file("/sys-root/etc/grok/requirements.toml", "[sandbox\n");
    let at = "line 1, column 9";
    let file = "/etc/grok/requirements.toml";
    let shell = agent(&["shell", "files.read", "web.search"], &[], &[]);
    assert_eq!(
        requirements.inspect(&shell),
        vec![
            cant_tell(
                "permission-mode",
                file,
                at,
                "which mode it starts grok-build in"
            ),
            cant_tell("user-rights", file, at, "what it allows"),
            managed_settings(file),
        ]
    );
}

#[test]
fn turns_compat_and_parent_files_that_do_not_parse_into_the_errors_of_their_rows() {
    let host = Host::new()
        .in_repo()
        .file("/home/me/.claude.json", "{\"mcpServers\": ")
        .file("/home/me/agents/.grok/config.toml", "[[permission.rules]\n")
        .file(
            &format!("{W}/.claude/settings.local.json"),
            "{\n  \"permissions\": [\n}\n",
        );
    let parent = "~/agents/.grok/config.toml";
    let local = "~/agents/reviewer/.claude/settings.local.json";
    assert_eq!(
        host.inspect(&example()),
        vec![
            cant_tell(
                "tool-defined-twice",
                "~/.claude.json",
                "line 1, column 15",
                "which MCP servers it defines"
            ),
            cant_tell(
                "tool-defined-twice",
                parent,
                "line 1, column 20",
                "which MCP servers it defines"
            ),
            cant_tell("user-rights", parent, "line 1, column 20", "what it allows"),
            cant_tell("user-rights", local, "line 3, column 1", "what it allows"),
            parent_config(parent),
        ]
    );
}

#[test]
fn reads_a_relative_grok_home_in_the_workspace_with_a_warning() {
    // Grok Build takes `GROK_HOME` as it is (`xai-dirs`), so a relative one is a folder of the
    // directory it runs in, `W`, and `~/.grok` isn't read.
    let host = Host::new()
        .env("GROK_HOME", "grok")
        .file(USER, "permission_mode = \"auto\"\n")
        .file("/home/me/.grok/rules/style.md", "Use tabs.\n")
        .file("/home/me/.grok/skills/deploy/SKILL.md", SKILL_MD)
        .file(
            &format!("{W}/grok/config.toml"),
            "permission_mode = \"acceptEdits\"\n",
        );
    let relative = warn(
        "relative-home",
        "GROK_HOME on this host isn't an absolute path, so Escadre reads it in reviewer's workspace, where grok-build opens it",
        "set it to an absolute path",
    );
    let accepts = mode(
        "~/agents/reviewer/grok/config.toml",
        "acceptEdits",
        "edits run without asking",
    );
    assert_eq!(
        host.inspect(&asking()),
        vec![accepts.clone(), relative.clone()]
    );
    let mut sandbox = sandbox_bash();
    sandbox.fix = Some(
        "set auto_allow_bash = false under [sandbox] in ~/agents/reviewer/grok/config.toml, or allow shell in escadre.yaml"
            .into(),
    );
    assert_eq!(
        host.env("GROK_SANDBOX", "workspace").inspect(&asking()),
        vec![accepts, sandbox, relative]
    );
}

#[test]
fn reads_grok_home_as_written_with_blanks_around_it() {
    // Grok Build reads a non-empty `GROK_HOME` verbatim (DECISIONS 119 (b)): ` ~/grok-home/ `
    // is a relative path, a folder of `W`, and `~/grok-home` isn't read.
    let host = Host::new()
        .env("GROK_HOME", " ~/grok-home/ ")
        .file(
            "/home/me/grok-home/config.toml",
            "permission_mode = \"auto\"\n",
        )
        .file(
            &format!("{W}/ ~/grok-home/ /config.toml"),
            "permission_mode = \"acceptEdits\"\n",
        );
    let relative = warn(
        "relative-home",
        "GROK_HOME on this host isn't an absolute path, so Escadre reads it in reviewer's workspace, where grok-build opens it",
        "set it to an absolute path",
    );
    assert_eq!(
        host.inspect(&asking()),
        vec![
            mode(
                "~/agents/reviewer/ ~/grok-home/ /config.toml",
                "acceptEdits",
                "edits run without asking"
            ),
            relative.clone(),
        ]
    );
    let blanks = Host::new().env("GROK_HOME", "  ").file(
        &format!("{W}/  /config.toml"),
        "permission_mode = \"acceptEdits\"\n",
    );
    assert_eq!(
        blanks.inspect(&asking()),
        vec![
            mode(
                "~/agents/reviewer/  /config.toml",
                "acceptEdits",
                "edits run without asking"
            ),
            relative,
        ]
    );
}

#[test]
fn inspects_nothing_without_a_workspace() {
    let mut agent = asking();
    agent.workspace = None;
    let host = Host::new()
        .state(None)
        .file(USER, "permission_mode = \"acceptEdits\"\n");
    assert_eq!(host.inspect(&agent), Vec::new());
}

#[test]
fn gives_the_diagnostics_section_9_3_lists_for_the_first_and_the_second_plan() {
    let first = Host::new().state(Some(InspectState::default()));
    assert_eq!(first.inspect(&example()), vec![needs_trust()]);
    let rendered: Vec<String> = GrokBuild
        .render(&example(), &host())
        .unwrap()
        .into_iter()
        .map(|r| r.id.trim_start_matches("file:").to_string())
        .collect();
    let rendered: Vec<&str> = rendered.iter().map(String::as_str).collect();
    let second = Host::new().state(Some(managed(&rendered)));
    assert_eq!(second.inspect(&example()), Vec::new());
}

/// A token-shaped canary: text holding it must never reach a row.
const TOKEN: &str = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";

/// What a row says instead of quoting something that looks like a secret.
const NOT_SHOWN: &str = "(it looks like it holds a secret, so it isn't shown)";

/// The fix of every row for something `inspect` couldn't open.
const READABLE: &str = "make it readable, then rerun escadre plan";

/// Asserts that no message, fix or path of `found` holds `secret`.
fn shows_no(found: &[Diagnostic], secret: &str) {
    for d in found {
        let text = format!("{} {:?} {:?}", d.message, d.fix, d.path);
        assert!(!text.contains(secret), "{text}");
    }
}

#[test]
fn reads_a_tilde_grok_home_in_the_home_and_as_a_folder_of_the_workspace() {
    // Grok Build doesn't expand `~`, so `~/grok-home` may also be `W/~/grok-home`.
    let host = Host::new()
        .env("GROK_HOME", "~/grok-home")
        .file(
            "/home/me/grok-home/config.toml",
            "permission_mode = \"acceptEdits\"\n",
        )
        .file(
            &format!("{W}/~/grok-home/config.toml"),
            "permission_mode = \"bypassPermissions\"\n",
        );
    assert_eq!(
        host.inspect(&asking()),
        vec![
            mode(
                "~/grok-home/config.toml",
                "acceptEdits",
                "edits run without asking"
            ),
            mode(
                "~/agents/reviewer/~/grok-home/config.toml",
                "bypassPermissions",
                "only some ask rules hold"
            ),
        ]
    );
    // A sandbox only the copy in `W` turns on still skips bash prompts there.
    let sandbox = Host::new().env("GROK_HOME", "~/grok-home").file(
        &format!("{W}/~/grok-home/config.toml"),
        "[sandbox]\nprofile = \"workspace\"\n",
    );
    let mut skips = sandbox_bash();
    skips.fix = Some(
        "set auto_allow_bash = false under [sandbox] in ~/grok-home/config.toml, or allow shell in escadre.yaml"
            .into(),
    );
    assert_eq!(sandbox.inspect(&asking()), vec![skips]);
}

#[test]
fn never_quotes_a_rule_a_mode_or_a_server_name_that_looks_like_a_secret() {
    let host = Host::new()
        .file(
            USER,
            &format!(
                "permission_mode = \"{TOKEN}\"\n\n[permission]\nallow = [\"Bash({TOKEN} *)\", \"Edit({TOKEN})\", \"WebFetch(domain:{TOKEN})\", \"MCPTool(github__{TOKEN})\", \"MCPTool(*__{TOKEN}*)\", \"Read({TOKEN})\", \"Grep\"]\n\n[mcp_servers.jira]\ncommand = \"jira-mcp\"\n\n[mcp_servers.{TOKEN}]\ncommand = \"x\"\n"
            ),
        )
        .file(
            "/home/me/.claude.json",
            &format!(r#"{{"mcpServers": {{"{TOKEN}": {{"command": "x"}}}}}}"#),
        );
    let agent = with_tools(asking(), vec![github()]);
    let hidden = |runs: &str, fix: &str| {
        err(
            "user-rights",
            &format!(
                "your grok-build config allows a rule {NOT_SHOWN}, so reviewer may {runs} without asking"
            ),
            fix,
        )
    };
    let found = host.inspect(&agent);
    assert_eq!(
        found,
        vec![
            err(
                "permission-mode",
                &format!(
                    "~/.grok/config.toml starts grok-build in a mode where Escadre can't tell what runs without asking, so reviewer may change files without asking {NOT_SHOWN}"
                ),
                "remove permission_mode from ~/.grok/config.toml, or allow those rights in escadre.yaml",
            ),
            hidden(
                "run shell commands",
                "remove it there, or allow shell in escadre.yaml"
            ),
            hidden(
                "edit files",
                "remove it there, or allow files.write in escadre.yaml"
            ),
            hidden("fetch web pages", "remove it there"),
            hidden("use one of github's tools", "remove it there"),
            hidden(
                "use github's tools",
                "remove it there, or allow github.* in escadre.yaml"
            ),
            warn(
                "user-rights",
                &format!("your grok-build config also allows: Grep {NOT_SHOWN}"),
                "remove them, or deny them in escadre.yaml",
            ),
            warn(
                "user-tools",
                &format!("your grok-build config also loads MCP servers: jira {NOT_SHOWN}"),
                "remove them from ~/.grok/config.toml, or add them to escadre.yaml",
            ),
            warn(
                "compat-tools",
                &format!("grok-build also loads MCP servers from ~/.claude.json {NOT_SHOWN}"),
                "remove them there, or turn off grok-build's Claude compatibility for MCP servers",
            ),
        ]
    );
    shows_no(&found, TOKEN);

    let only_hidden = Host::new().file(
        USER,
        &format!(
            "[permission]\nallow = [\"Read({TOKEN})\"]\n\n[mcp_servers.{TOKEN}]\ncommand = \"x\"\n"
        ),
    );
    let found = only_hidden.inspect(&settled());
    assert_eq!(
        found,
        vec![
            warn(
                "user-rights",
                &format!("your grok-build config also allows other rules {NOT_SHOWN}"),
                "remove them, or deny them in escadre.yaml",
            ),
            warn(
                "user-tools",
                &format!("your grok-build config also loads MCP servers {NOT_SHOWN}"),
                "remove them from ~/.grok/config.toml, or add them to escadre.yaml",
            ),
        ]
    );
    shows_no(&found, TOKEN);
}

#[test]
fn names_a_grok_home_that_looks_like_a_secret_through_its_variable() {
    let h = format!("/home/me/{TOKEN}");
    let host = Host::new()
        .env("GROK_HOME", &h)
        .env("GROK_SANDBOX", "workspace")
        .file(
            &format!("{h}/config.toml"),
            "permission_mode = \"acceptEdits\"\n",
        )
        .file(&format!("{h}/managed_config.toml"), "")
        .file(&format!("{h}/requirements.toml"), "[sandbox\n")
        .file(&format!("{h}/rules/style.md"), "Use tabs.\n")
        .file(&format!("{h}/skills/deploy/SKILL.md"), SKILL_MD);
    let found = host.inspect(&asking());
    assert_eq!(
        found,
        vec![
            err(
                "permission-mode",
                &format!(
                    "the config.toml in GROK_HOME starts grok-build in acceptEdits mode, where edits run without asking, so reviewer may change files without asking {NOT_SHOWN}"
                ),
                "remove permission_mode from the config.toml in GROK_HOME, or allow those rights in escadre.yaml",
            ),
            err(
                "permission-mode",
                &format!(
                    "can't read the requirements.toml in GROK_HOME: line 1, column 9, so Escadre can't tell which mode it starts grok-build in {NOT_SHOWN}"
                ),
                "fix that line, then rerun",
            ),
            err(
                "sandbox-bash",
                &format!(
                    "can't read the requirements.toml in GROK_HOME: line 1, column 9, so Escadre can't tell whether grok-build skips bash prompts {NOT_SHOWN}"
                ),
                "fix that line, then rerun",
            ),
            err(
                "sandbox-bash",
                "grok-build skips bash prompts while its sandbox is on (sandbox.auto_allow_bash), so reviewer may run shell commands without asking",
                "set auto_allow_bash = false under [sandbox] in the config.toml in GROK_HOME, or allow shell in escadre.yaml",
            ),
            err(
                "user-rights",
                &format!(
                    "can't read the requirements.toml in GROK_HOME: line 1, column 9, so Escadre can't tell what it allows {NOT_SHOWN}"
                ),
                "fix that line, then rerun",
            ),
            warn(
                "user-instructions",
                &format!(
                    "the rules folder in GROK_HOME adds instructions to every grok-build agent on this machine {NOT_SHOWN}"
                ),
                "empty it, or move its content into a role file",
            ),
            warn(
                "managed",
                &format!(
                    "the managed_config.toml in GROK_HOME holds managed settings that can override what Escadre writes {NOT_SHOWN}"
                ),
                "review them with whoever manages this machine",
            ),
            warn(
                "managed",
                &format!(
                    "the requirements.toml in GROK_HOME holds managed settings that can override what Escadre writes {NOT_SHOWN}"
                ),
                "review them with whoever manages this machine",
            ),
            warn(
                "other-skills",
                &format!(
                    "the skills folder in GROK_HOME adds skills escadre.yaml doesn't describe: deploy {NOT_SHOWN}"
                ),
                "remove them, or add them to escadre.yaml",
            ),
        ]
    );
    shows_no(&found, TOKEN);
    let unparsed = host.inspect(&settled());
    assert_eq!(
        unparsed.last(),
        Some(&warn(
            "unreadable",
            &format!(
                "can't read the requirements.toml in GROK_HOME: line 1, column 9, so Escadre skipped its checks {NOT_SHOWN}"
            ),
            "fix that line, then rerun",
        ))
    );
    shows_no(&unparsed, TOKEN);
    let tools = Host::new().env("GROK_HOME", &h).file(
        &format!("{h}/config.toml"),
        "[mcp_servers.jira]\ncommand = \"jira-mcp\"\n",
    );
    let found = tools.inspect(&settled());
    assert_eq!(
        found,
        vec![warn(
            "user-tools",
            &format!("your grok-build config also loads MCP servers: jira {NOT_SHOWN}"),
            "remove them from the config.toml in GROK_HOME, or add them to escadre.yaml",
        )]
    );
    shows_no(&found, TOKEN);
    // A sibling of the hidden home keeps its own path.
    let next_to_it = Host::new()
        .env("GROK_HOME", &h)
        .file(&format!("{h}x/AGENTS.md"), "Mine.\n")
        .dir(&format!("{h}x/.git"));
    let mut agent = settled();
    agent.workspace = Some(format!("{h}x/agent"));
    assert_eq!(
        next_to_it.inspect(&agent),
        vec![warn(
            "parent-instructions",
            &format!("~/{TOKEN}x/AGENTS.md also gives reviewer instructions"),
            "move it, or move reviewer's workspace",
        )]
    );
}

#[test]
fn warns_about_macos_managed_preferences_it_cannot_read() {
    let prefs = "/sys-root/Library/Managed Preferences";
    let host = Host::new()
        .file("/sys-root/etc/grok/requirements.toml", "")
        .file(&format!("{prefs}/ai.x.grok.plist"), "bplist00")
        .file(&format!("{prefs}/alice/ai.x.grok.plist"), "bplist00")
        .file(&format!("{prefs}/bob/com.example.plist"), "bplist00")
        .file(&format!("{prefs}/{TOKEN}/ai.x.grok.plist"), "bplist00");
    let holds = |file: &str| {
        warn(
            "managed",
            &format!(
                "{file} holds managed settings that can override what Escadre writes, and Escadre can't read them"
            ),
            "review them with whoever manages this machine",
        )
    };
    let mut hidden = holds("a user's ai.x.grok.plist in /Library/Managed Preferences");
    hidden.message = format!("{} {NOT_SHOWN}", hidden.message);
    let found = host.inspect(&settled());
    assert_eq!(
        found,
        vec![
            managed_settings("/etc/grok/requirements.toml"),
            holds("/Library/Managed Preferences/ai.x.grok.plist"),
            holds("/Library/Managed Preferences/alice/ai.x.grok.plist"),
            hidden,
        ]
    );
    shows_no(&found, TOKEN);
    assert_eq!(
        Host::new()
            .file(&format!("{prefs}/com.example.plist"), "bplist00")
            .inspect(&settled()),
        Vec::new()
    );
}

/// `fs`, but the operations `failing` names (`read`, `exists`, `list`, `entries`) fail on their
/// paths.
struct Failing<'a> {
    fs: &'a MemoryFs,
    failing: Vec<(&'static str, String)>,
}

impl Failing<'_> {
    fn check(&self, op: &str, path: &str) -> Result<()> {
        match self.failing.iter().any(|(o, p)| *o == op && p == path) {
            true => Err(Error::Message(format!(
                "can't {op} {path}: permission denied"
            ))),
            false => Ok(()),
        }
    }
}

impl FileSystem for Failing<'_> {
    fn read(&self, path: &str) -> Result<Option<String>> {
        self.check("read", path)?;
        self.fs.read(path)
    }
    fn write(&self, path: &str, _content: &str) -> Result<()> {
        panic!("inspect wrote {path}")
    }
    fn remove(&self, path: &str, _prune_up_to: Option<&str>) -> Result<()> {
        panic!("inspect removed {path}")
    }
    fn exists(&self, path: &str) -> Result<bool> {
        self.check("exists", path)?;
        self.fs.exists(path)
    }
    fn list_dir(&self, path: &str) -> Result<Option<Vec<String>>> {
        self.check("list", path)?;
        self.fs.list_dir(path)
    }
    fn entries(&self, path: &str) -> Result<Option<Vec<DirEntry>>> {
        self.check("entries", path)?;
        self.fs.entries(path)
    }
}

#[test]
fn turns_a_config_layer_it_cannot_read_into_the_errors_of_the_rows_that_read_it() {
    let host = Host::new()
        .file(USER, "permission_mode = \"default\"\n")
        .file("/sys-root/etc/grok/requirements.toml", "");
    let failing = Failing {
        fs: &host.fs,
        failing: vec![
            ("read", USER.into()),
            ("read", "/sys-root/etc/grok/requirements.toml".into()),
        ],
    };
    let cant = |code: &str, file: &str, what: &str| {
        err(
            code,
            &format!("can't read {file}, so Escadre can't tell {what}"),
            READABLE,
        )
    };
    let user = "~/.grok/config.toml";
    let system = "/etc/grok/requirements.toml";
    assert_eq!(
        host.inspect_through(&failing, &example()),
        vec![
            cant(
                "permission-mode",
                user,
                "which mode it starts grok-build in"
            ),
            cant(
                "permission-mode",
                system,
                "which mode it starts grok-build in"
            ),
            cant(
                "sandbox-bash",
                user,
                "whether grok-build skips bash prompts"
            ),
            cant(
                "sandbox-bash",
                system,
                "whether grok-build skips bash prompts"
            ),
            cant("tool-defined-twice", user, "which MCP servers it defines"),
            cant("user-rights", user, "what it allows"),
            cant("user-rights", system, "what it allows"),
            managed_settings(system),
        ]
    );
    let skipped = |file: &str| {
        warn(
            "unreadable",
            &format!("can't read {file}, so Escadre skipped its checks"),
            READABLE,
        )
    };
    assert_eq!(
        host.inspect_through(&failing, &settled()),
        vec![managed_settings(system), skipped(user), skipped(system)]
    );
}

#[test]
fn turns_files_and_folders_it_cannot_read_list_or_check_into_rows() {
    let host = Host::new()
        .file("/home/me/.claude.json", r#"{"mcpServers": {}}"#)
        .file("/home/me/.grok/rules/style.md", "Use tabs.\n")
        .file("/home/me/.claude/CLAUDE.md", "Be brief.\n")
        .file(&format!("{W}/.claude/skills/lint/SKILL.md"), SKILL_MD)
        .file("/home/me/agents/AGENTS.md", "Parent rules.\n")
        .file(
            "/sys-root/Library/Managed Preferences/ai.x.grok.plist",
            "bplist00",
        );
    let failing = Failing {
        fs: &host.fs,
        failing: vec![
            ("read", "/home/me/.claude.json".into()),
            ("entries", "/home/me/.grok/rules".into()),
            ("entries", "/home/me/.claude".into()),
            ("list", W.into()),
            ("exists", "/home/me/agents/.git".into()),
            ("entries", format!("{W}/.claude/skills")),
            ("entries", "/sys-root/Library/Managed Preferences".into()),
        ],
    };
    let skipped = |what: &str| {
        warn(
            "unreadable",
            &format!("can't {what}, so Escadre skipped its checks"),
            READABLE,
        )
    };
    // The `.git` it can't check may make `~/agents` the repository root, so `~/agents` is read.
    assert_eq!(
        host.inspect_through(&failing, &settled()),
        vec![
            skipped("list ~/.grok/rules"),
            skipped("list ~/.claude"),
            skipped("list ~/agents/reviewer"),
            warn(
                "parent-instructions",
                "~/agents/AGENTS.md also gives reviewer instructions",
                "move it, or move reviewer's workspace",
            ),
            warn(
                "managed",
                "/Library/Managed Preferences/ai.x.grok.plist holds managed settings that can override what Escadre writes, and Escadre can't read them",
                "review them with whoever manages this machine",
            ),
            skipped("list /Library/Managed Preferences"),
            skipped("list ~/agents/reviewer/.claude/skills"),
            skipped("read ~/.claude.json"),
            skipped("check ~/agents/.git"),
        ]
    );
}

/// `fs` as a disk that lists and reads through the symlinks `links` (link, target), as
/// `read_dir` does, failing once `inspect` has listed 64 folders.
struct Following<'a> {
    fs: &'a MemoryFs,
    links: Vec<(String, String)>,
    listed: AtomicUsize,
}

impl Following<'_> {
    fn through(&self, path: &str) -> String {
        for (link, target) in &self.links {
            if let Some(rest) = path.strip_prefix(link.as_str())
                && (rest.is_empty() || rest.starts_with('/'))
            {
                return self.through(&format!("{target}{rest}"));
            }
        }
        path.to_string()
    }
}

impl FileSystem for Following<'_> {
    fn read(&self, path: &str) -> Result<Option<String>> {
        self.fs.read(&self.through(path))
    }
    fn write(&self, path: &str, _content: &str) -> Result<()> {
        panic!("inspect wrote {path}")
    }
    fn remove(&self, path: &str, _prune_up_to: Option<&str>) -> Result<()> {
        panic!("inspect removed {path}")
    }
    fn exists(&self, path: &str) -> Result<bool> {
        self.fs.exists(&self.through(path))
    }
    fn list_dir(&self, path: &str) -> Result<Option<Vec<String>>> {
        self.fs.list_dir(&self.through(path))
    }
    fn entries(&self, path: &str) -> Result<Option<Vec<DirEntry>>> {
        let listed = self.listed.fetch_add(1, Ordering::SeqCst);
        assert!(listed < 64, "inspect keeps listing through links");
        self.fs.entries(&self.through(path))
    }
}

#[test]
fn counts_a_link_in_a_rules_folder_as_a_file_without_walking_through_it() {
    let rules = "/home/me/.grok/rules";
    let host = Host::new();
    host.fs.set_symlink(&format!("{rules}/loop"), rules);
    let reader = Following {
        fs: &host.fs,
        links: vec![(format!("{rules}/loop"), rules.into())],
        listed: AtomicUsize::new(0),
    };
    assert_eq!(
        host.inspect_through(&reader, &settled()),
        vec![warn(
            "user-instructions",
            "~/.grok/rules adds instructions to every grok-build agent on this machine",
            "empty it, or move its content into a role file",
        )]
    );
}

#[test]
fn checks_a_folder_once_when_grok_home_is_one_it_already_reads() {
    let claude = Host::new()
        .env("GROK_HOME", "/home/me/.claude")
        .file("/home/me/.claude/rules/review.md", "Be kind.\n");
    assert_eq!(
        claude.inspect(&settled()),
        vec![warn(
            "user-instructions",
            "~/.claude/rules adds instructions to every grok-build agent on this machine",
            "empty it, or move its content into a role file",
        )]
    );
    let agents = Host::new()
        .env("GROK_HOME", "/home/me/.agents")
        .file("/home/me/.agents/skills/notes/SKILL.md", SKILL_MD);
    assert_eq!(
        agents.inspect(&settled()),
        vec![warn(
            "other-skills",
            "~/.agents/skills adds skills escadre.yaml doesn't describe: notes",
            "remove them, or add them to escadre.yaml",
        )]
    );
}

#[test]
fn reads_a_blank_json_file_as_holding_nothing() {
    let host = Host::new()
        .file("/home/me/.claude.json", "")
        .file(&format!("{W}/.mcp.json"), " \n")
        .file(&format!("{W}/.claude/settings.local.json"), "\n");
    assert_eq!(host.inspect(&example()), Vec::new());
}

#[test]
fn checks_a_managed_preferences_user_folder_that_is_a_link() {
    let prefs = "/sys-root/Library/Managed Preferences";
    let host = Host::new().file("/elsewhere/carol/ai.x.grok.plist", "bplist00");
    host.fs
        .set_symlink(&format!("{prefs}/carol"), "/elsewhere/carol");
    let reader = Following {
        fs: &host.fs,
        links: vec![(format!("{prefs}/carol"), "/elsewhere/carol".into())],
        listed: AtomicUsize::new(0),
    };
    assert_eq!(
        host.inspect_through(&reader, &settled()),
        vec![warn(
            "managed",
            "/Library/Managed Preferences/carol/ai.x.grok.plist holds managed settings that can override what Escadre writes, and Escadre can't read them",
            "review them with whoever manages this machine",
        )]
    );
}

#[test]
fn reads_a_tilde_grok_home_only_in_the_workspace_without_a_home() {
    // With no home, `~` can't be expanded, so the folder `~` in `W` is all Grok Build can mean.
    let host = Host::new().home("").env("GROK_HOME", "~/grok").file(
        &format!("{W}/~/grok/config.toml"),
        "permission_mode = \"acceptEdits\"\n",
    );
    assert_eq!(
        host.inspect(&asking()),
        vec![
            mode(
                "/home/me/agents/reviewer/~/grok/config.toml",
                "acceptEdits",
                "edits run without asking"
            ),
            warn(
                "relative-home",
                "GROK_HOME on this host isn't an absolute path, so Escadre reads it in reviewer's workspace, where grok-build opens it",
                "set it to an absolute path",
            ),
        ]
    );
}
