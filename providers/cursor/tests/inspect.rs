//! What `cursor`'s `inspect` reads besides the agent's workspace files (M8 spec §5.8, §2.5,
//! §2.7): the CLI configs of `L`, `~/.cursor/mcp.json`, every `hooks.json`, `.cursor/rules/` and
//! the other skills directories, on a `MemoryFs` with home `/home/me` and system root
//! `/sys-root`. Every test also asserts that `inspect` never writes.

use std::collections::{BTreeMap, BTreeSet};

use escadre_cursor::Cursor;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, BuiltinRight, Diagnostic, DirEntry, Error, FileSystem, HostInfo, InspectState,
    Provider, ProviderContext, ReadOnlyFs, Result, Right, Rights, ToolSpec,
};
use indexmap::IndexMap;

const HOME: &str = "/home/me";
const W: &str = "/home/me/agents/reviewer";
const SYSTEM_ROOT: &str = "/sys-root";
const CLI_CONFIG: &str = "/home/me/.cursor/cli-config.json";
const USER_MCP: &str = "/home/me/.cursor/mcp.json";
const ALLOWLIST: &str = "{\n  \"approvalMode\": \"allowlist\"\n}\n";
/// JSON that stops parsing at line 3, column 3: a missing comma.
const BROKEN: &str = "{\n  \"approvalMode\": \"allowlist\"\n  \"sandbox\": {}\n}\n";

/// `shell`, `files.read`, or `tool.name`.
fn right(text: &str) -> Right {
    BuiltinRight::from_name(text)
        .map(Right::Builtin)
        .unwrap_or_else(|| {
            let (tool, name) = text.split_once('.').unwrap();
            Right::Mcp {
                tool: tool.into(),
                name: name.into(),
            }
        })
}

fn github() -> ToolSpec {
    let mut env = IndexMap::new();
    env.insert(
        "GITHUB_PERSONAL_ACCESS_TOKEN".to_string(),
        "${GITHUB_TOKEN}".to_string(),
    );
    ToolSpec::Stdio {
        name: "github".into(),
        command: "npx".into(),
        args: vec!["-y".into(), "@modelcontextprotocol/server-github".into()],
        env,
    }
}

fn docs() -> ToolSpec {
    let mut headers = IndexMap::new();
    headers.insert(
        "Authorization".to_string(),
        "Bearer ${DOCS_TOKEN}".to_string(),
    );
    ToolSpec::Http {
        name: "docs".into(),
        url: "https://mcp.example.com/mcp".into(),
        headers,
    }
}

/// `reviewer` in `W` with these tools and rights.
fn agent(tools: Vec<ToolSpec>, allow: &[&str], ask: &[&str], deny: &[&str]) -> AgentSpec {
    let list = |texts: &[&str]| texts.iter().map(|t| right(t)).collect();
    AgentSpec {
        name: "reviewer".into(),
        provider: "cursor".into(),
        workspace: Some(W.into()),
        role: "You review pull requests.\n".into(),
        tools,
        rights: Rights {
            allow: list(allow),
            ask: list(ask),
            deny: list(deny),
        },
        ..AgentSpec::default()
    }
}

/// §5.3's example: tools `[github, docs]`, `allow: [web.fetch, github.get_pull_request]`,
/// `ask: [github.add_issue_comment]`, `deny: [github.merge_pull_request]`.
fn example() -> AgentSpec {
    agent(
        vec![github(), docs()],
        &["web.fetch", "github.get_pull_request"],
        &["github.add_issue_comment"],
        &["github.merge_pull_request"],
    )
}

/// An agent that relies on asking for nothing: every right that would be no rule is allowed.
/// (`check` rejects allowing `web.search`; `inspect` looks at the rights as given.)
fn relies_on_nothing() -> AgentSpec {
    agent(
        vec![],
        &["shell", "files.write", "web.fetch", "web.search"],
        &[],
        &[],
    )
}

/// An agent that relies on asking only for `shell` and `github.add_issue_comment`, as §5.8's
/// `cursor/approval-mode` message has it.
fn asks_before_shell_and_one_tool() -> AgentSpec {
    agent(
        vec![github()],
        &["files.write", "web.fetch", "github.*"],
        &["github.add_issue_comment"],
        &["web.search"],
    )
}

/// `reviewer` with the tools `github` and `docs` and no rights: every unlisted right that is
/// written as no rule relies on asking.
fn lists_no_rights() -> AgentSpec {
    agent(vec![github(), docs()], &[], &[], &[])
}

fn not_managed() -> Option<InspectState> {
    Some(InspectState::default())
}

fn context<'a>(
    fs: &'a MemoryFs,
    env: &[(&str, &str)],
    state: Option<InspectState>,
) -> ProviderContext<'a> {
    ProviderContext {
        fs,
        home: HOME.into(),
        env: env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<BTreeMap<_, _>>(),
        env_present: BTreeSet::new(),
        http: None,
        account: None,
        system_root: SYSTEM_ROOT.into(),
        state,
    }
}

/// `inspect` on `fs`, asserting it wrote and removed nothing.
fn inspect_with(
    agent: &AgentSpec,
    fs: &MemoryFs,
    env: &[(&str, &str)],
    state: Option<InspectState>,
) -> Vec<Diagnostic> {
    let found = Cursor.inspect(agent, &context(fs, env, state)).unwrap();
    assert_eq!(fs.ops(), Vec::<String>::new(), "inspect never writes");
    found
}

fn inspect(agent: &AgentSpec, fs: &MemoryFs) -> Vec<Diagnostic> {
    inspect_with(agent, fs, &[], not_managed())
}

fn on_agent(d: Diagnostic) -> Diagnostic {
    d.with_agent("reviewer")
        .with_path(vec!["agents".into(), "reviewer".into()])
}

fn error(code: &str, message: &str, fix: &str) -> Diagnostic {
    on_agent(Diagnostic::error(code, message).with_fix(fix))
}

fn warning(code: &str, message: &str, fix: &str) -> Diagnostic {
    on_agent(Diagnostic::warning(code, message).with_fix(fix))
}

fn approval_mode(rights: &str, file: &str) -> Diagnostic {
    error(
        "cursor/approval-mode",
        &format!(
            "cursor asks before {rights} only in allowlist mode, and {file} doesn't set approvalMode to \"allowlist\""
        ),
        &format!(
            "set \"approvalMode\": \"allowlist\" in {file}, or allow or deny those rights in escadre.yaml"
        ),
    )
}

/// What §5.3's example relies on asking for.
const EXAMPLE_ASKS: &str =
    "shell, files.write, web.search, github.add_issue_comment, github.*, docs.*";

fn editor_ignores_rights() -> Diagnostic {
    warning(
        "cursor/editor-ignores-rights",
        "Cursor's editor loads reviewer's MCP servers but not its rules, so they apply only to the agent command",
        "use reviewer with agent, not in the editor",
    )
}

fn user_rights(entry: &str, what: &str, file: &str, rights: &str) -> Diagnostic {
    error(
        "cursor/user-rights",
        &format!("your Cursor CLI config allows {entry}, so reviewer {what} without asking"),
        &format!("remove it from {file}, or allow {rights} in escadre.yaml"),
    )
}

fn unknown_user_right(entry: &str, file: &str) -> Diagnostic {
    error(
        "cursor/user-rights",
        &format!(
            "your Cursor CLI config allows {entry}, and Escadre can't tell what that lets reviewer run"
        ),
        &format!("remove it from {file}"),
    )
}

fn other_user_rights(entries: &str, file: &str) -> Diagnostic {
    warning(
        "cursor/user-rights",
        &format!("your Cursor CLI config also allows: {entries}"),
        &format!("remove them from {file}, or deny them in escadre.yaml"),
    )
}

fn hooks(file: &str) -> Diagnostic {
    error(
        "cursor/hooks",
        &format!("{file} runs hooks that can approve what reviewer would otherwise ask you about"),
        "remove it, or allow or deny those rights in escadre.yaml",
    )
}

fn sandbox_shell(file: &str) -> Diagnostic {
    error(
        "cursor/sandbox-shell",
        &format!(
            "{file} turns on cursor's sandbox (sandbox.mode), and whether allowlist mode then runs shell commands without asking isn't verified"
        ),
        "remove sandbox.mode there, or allow shell in escadre.yaml",
    )
}

fn project_root(repository: &str) -> Diagnostic {
    error(
        "cursor/project-root",
        &format!(
            "~/agents/reviewer is inside the repository {repository}, and cursor may read .cursor/cli.json from there instead, which would drop reviewer's deny rules"
        ),
        "give reviewer a workspace that is its own repository root",
    )
}

fn other_skills(place: &str, skills: &str) -> Diagnostic {
    warning(
        "cursor/other-skills",
        &format!("{place} adds skills escadre.yaml doesn't describe: {skills}"),
        "remove them, or add them to escadre.yaml",
    )
}

fn unreadable(file: &str, line: usize, column: usize) -> Diagnostic {
    warning(
        "cursor/unreadable",
        &format!("can't read {file}: line {line}, column {column}, so Escadre skipped its checks"),
        "fix that line, then rerun",
    )
}

fn relative_home(var: &str) -> Diagnostic {
    warning(
        "cursor/relative-home",
        &format!(
            "{var} on this host isn't an absolute path, so Escadre can't check cursor's own settings"
        ),
        "set it to an absolute path",
    )
}

#[test]
fn reports_nothing_on_a_clean_host_for_an_agent_that_relies_on_no_asking() {
    assert_eq!(inspect(&relies_on_nothing(), &MemoryFs::new()), vec![]);
}

#[test]
fn inspects_nothing_without_a_workspace() {
    let fs = MemoryFs::new();
    fs.set(CLI_CONFIG, "{}\n");
    fs.set("/home/me/.cursor/hooks.json", "{}\n");
    let agent = AgentSpec {
        workspace: None,
        ..example()
    };
    assert_eq!(inspect(&agent, &fs), vec![]);
}

#[test]
fn gives_the_example_s_plan_diagnostics_before_and_after_the_first_apply() {
    // §5.3: `plan` passes only once `~/.cursor/cli-config.json` sets allowlist mode, and warns
    // `cursor/editor-ignores-rights` either way.
    let fs = MemoryFs::new();
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            approval_mode(EXAMPLE_ASKS, "~/.cursor/cli-config.json"),
            editor_ignores_rights(),
        ]
    );

    fs.set(CLI_CONFIG, ALLOWLIST);
    let host = HostInfo {
        home: HOME.into(),
        env: BTreeMap::new(),
    };
    let recorded = Cursor
        .render(&example(), &host)
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    let managed = Some(InspectState {
        managed: true,
        recorded,
    });
    for state in [None, not_managed(), managed] {
        assert_eq!(
            inspect_with(&example(), &fs, &[], state),
            vec![editor_ignores_rights()]
        );
    }
}

#[test]
fn fires_the_same_rows_whether_or_not_the_agent_was_applied() {
    // No `cursor` row waits for the first apply: each one checks what Cursor loads every run.
    let fs = MemoryFs::new();
    fs.set("/home/me/.cursor/hooks.json", "{}\n");
    fs.set(&format!("{W}/.cursor/rules/style.mdc"), "Be terse.\n");
    fs.set(&format!("{W}/.claude/skills/lint/SKILL.md"), "---\n---\n");
    let expected = vec![
        approval_mode(EXAMPLE_ASKS, "~/.cursor/cli-config.json"),
        hooks("~/.cursor/hooks.json"),
        editor_ignores_rights(),
        warning(
            "cursor/workspace-instructions",
            ".cursor/rules in reviewer's workspace adds instructions that aren't in escadre.yaml: style.mdc",
            "remove them, or move their content into the role file",
        ),
        other_skills(".claude/skills in reviewer's workspace", "lint"),
    ];
    let managed = Some(InspectState {
        managed: true,
        recorded: BTreeSet::from([format!("file:{W}/AGENTS.md")]),
    });
    for state in [None, not_managed(), managed] {
        assert_eq!(inspect_with(&example(), &fs, &[], state), expected);
    }
}

#[test]
fn requires_allowlist_mode_when_the_agent_relies_on_asking() {
    assert_eq!(
        inspect(&asks_before_shell_and_one_tool(), &MemoryFs::new()),
        vec![
            error(
                "cursor/approval-mode",
                "cursor asks before shell, github.add_issue_comment only in allowlist mode, and ~/.cursor/cli-config.json doesn't set approvalMode to \"allowlist\"",
                "set \"approvalMode\": \"allowlist\" in ~/.cursor/cli-config.json, or allow or deny those rights in escadre.yaml",
            ),
            editor_ignores_rights(),
        ]
    );
}

#[test]
fn names_the_file_that_sets_another_approval_mode() {
    let fs = MemoryFs::new();
    fs.set(CLI_CONFIG, "{\"approvalMode\": \"auto-review\"}\n");
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            approval_mode(EXAMPLE_ASKS, "~/.cursor/cli-config.json"),
            editor_ignores_rights(),
        ]
    );

    // One file of `L` setting allowlist mode isn't enough while another sets something else.
    let fs = MemoryFs::new();
    fs.set("/home/me/.config/cursor-cli/cli-config.json", ALLOWLIST);
    fs.set(CLI_CONFIG, "{\"approvalMode\": \"unrestricted\"}\n");
    let env = [("CURSOR_CONFIG_DIR", "~/.config/cursor-cli")];
    assert_eq!(
        inspect_with(&example(), &fs, &env, not_managed()),
        vec![
            approval_mode(EXAMPLE_ASKS, "~/.cursor/cli-config.json"),
            editor_ignores_rights(),
        ]
    );

    let fs = MemoryFs::new();
    fs.set(
        "/home/me/.config/cursor/cli-config.json",
        "{\"approvalMode\": true}\n",
    );
    fs.set(CLI_CONFIG, ALLOWLIST);
    let env = [("XDG_CONFIG_HOME", "/home/me/.config/")];
    assert_eq!(
        inspect_with(&example(), &fs, &env, not_managed()),
        vec![
            approval_mode(EXAMPLE_ASKS, "~/.config/cursor/cli-config.json"),
            editor_ignores_rights(),
        ]
    );
}

#[test]
fn accepts_allowlist_mode_from_any_file_of_l() {
    for (env, path) in [
        (
            ("CURSOR_CONFIG_DIR", "/home/me/.config/cursor-cli"),
            "/home/me/.config/cursor-cli/cli-config.json",
        ),
        (
            ("XDG_CONFIG_HOME", "/home/me/.config"),
            "/home/me/.config/cursor/cli-config.json",
        ),
        (("XDG_CONFIG_HOME", "/home/me/.config"), CLI_CONFIG),
    ] {
        let fs = MemoryFs::new();
        fs.set(path, ALLOWLIST);
        assert_eq!(
            inspect_with(&example(), &fs, &[env], not_managed()),
            vec![editor_ignores_rights()],
            "{path}"
        );
    }
}

#[test]
fn names_the_last_candidate_when_no_file_of_l_sets_approval_mode() {
    let fs = MemoryFs::new();
    fs.set("/home/me/.config/cursor-cli/cli-config.json", "{}\n");
    fs.set(
        "/home/me/.config/cursor/cli-config.json",
        "{\"version\": 1}\n",
    );
    let env = [
        ("CURSOR_CONFIG_DIR", "/home/me/.config/cursor-cli"),
        ("XDG_CONFIG_HOME", "/home/me/.config"),
    ];
    assert_eq!(
        inspect_with(&example(), &fs, &env, not_managed()),
        vec![
            approval_mode(EXAMPLE_ASKS, "~/.cursor/cli-config.json"),
            editor_ignores_rights(),
        ]
    );
}

#[test]
fn refuses_a_user_allow_entry_that_runs_an_asked_right_without_asking() {
    let fs = MemoryFs::new();
    fs.set(
        CLI_CONFIG,
        r#"{
  "approvalMode": "allowlist",
  "permissions": {
    "allow": ["Shell(git)", "Read(src/**)"],
    "deny": []
  }
}
"#,
    );
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            error(
                "cursor/user-rights",
                "your Cursor CLI config allows Shell(git), so reviewer runs git commands without asking",
                "remove it from ~/.cursor/cli-config.json, or allow shell in escadre.yaml",
            ),
            warning(
                "cursor/user-rights",
                "your Cursor CLI config also allows: Read(src/**)",
                "remove them from ~/.cursor/cli-config.json, or deny them in escadre.yaml",
            ),
            editor_ignores_rights(),
        ]
    );
}

#[test]
fn refuses_every_kind_of_user_allow_entry_that_can_match_an_asked_right() {
    let fs = MemoryFs::new();
    fs.set(
        CLI_CONFIG,
        r#"{
  "approvalMode": "allowlist",
  "permissions": {
    "allow": [
      "Shell(git)",
      "Shell(*)",
      "Shell(curl:*)",
      "Write(src/**)",
      "WebFetch(docs.github.com)",
      "Mcp(github:create_issue)",
      "Mcp(*:search)",
      "Mcp(jira:search)",
      "Grep(*)",
      42,
      "Read(src/**)",
      "Shell(git)"
    ]
  }
}
"#,
    );
    let file = "~/.cursor/cli-config.json";
    assert_eq!(
        inspect(&lists_no_rights(), &fs),
        vec![
            user_rights("Shell(git)", "runs git commands", file, "shell"),
            user_rights("Shell(*)", "runs shell commands", file, "shell"),
            user_rights("Shell(curl:*)", "runs curl commands", file, "shell"),
            user_rights("Write(src/**)", "writes src/**", file, "files.write"),
            user_rights(
                "WebFetch(docs.github.com)",
                "fetches docs.github.com",
                file,
                "web.fetch"
            ),
            user_rights(
                "Mcp(github:create_issue)",
                "runs github.create_issue",
                file,
                "github.*"
            ),
            user_rights(
                "Mcp(*:search)",
                "runs github.search, docs.search",
                file,
                "github.*, docs.*"
            ),
            unknown_user_right("Grep(*)", file),
            unknown_user_right("an entry that isn't a string", file),
            other_user_rights("Mcp(jira:search), Read(src/**)", file),
            editor_ignores_rights(),
        ]
    );
}

#[test]
fn only_warns_about_user_allow_entries_the_agent_doesn_t_rely_on_asking_for() {
    let fs = MemoryFs::new();
    fs.set(
        CLI_CONFIG,
        r#"{"permissions": {"allow": ["Shell(git)", "Write(src/**)", "WebFetch(*)", "Mcp(*:*)", "Grep(*)", "Read(src/**)", "Shell(git)"]}}"#,
    );
    assert_eq!(
        inspect(&relies_on_nothing(), &fs),
        vec![other_user_rights(
            "Shell(git), Write(src/**), WebFetch(*), Mcp(*:*), Grep(*), Read(src/**)",
            "~/.cursor/cli-config.json"
        )]
    );

    // `github.*` allowed: no `github` tool relies on asking, so `Mcp(github:…)` can't widen one.
    let agent = agent(
        vec![github()],
        &[
            "shell",
            "files.write",
            "web.fetch",
            "web.search",
            "github.*",
        ],
        &[],
        &[],
    );
    fs.set(
        CLI_CONFIG,
        r#"{"permissions": {"allow": ["Mcp(github:create_issue)"]}}"#,
    );
    assert_eq!(
        inspect(&agent, &fs),
        vec![other_user_rights(
            "Mcp(github:create_issue)",
            "~/.cursor/cli-config.json"
        )]
    );
}

#[test]
fn checks_every_file_of_l_that_exists() {
    let fs = MemoryFs::new();
    fs.set(
        "/home/me/.config/cursor-cli/cli-config.json",
        r#"{"permissions": {"allow": ["Read(docs/**)", "Shell(git)"]}}"#,
    );
    fs.set(
        "/home/me/.config/cursor/cli-config.json",
        r#"{"permissions": {"allow": ["WebFetch(*)"]}}"#,
    );
    fs.set(
        CLI_CONFIG,
        r#"{"approvalMode": "allowlist", "permissions": {"allow": ["Read(docs/**)"]}}"#,
    );
    let env = [
        ("CURSOR_CONFIG_DIR", "/home/me/.config/cursor-cli"),
        ("XDG_CONFIG_HOME", "/home/me/.config"),
    ];
    assert_eq!(
        inspect_with(&example(), &fs, &env, not_managed()),
        vec![
            user_rights(
                "Shell(git)",
                "runs git commands",
                "~/.config/cursor-cli/cli-config.json",
                "shell"
            ),
            other_user_rights("Read(docs/**)", "~/.config/cursor-cli/cli-config.json"),
            other_user_rights("WebFetch(*)", "~/.config/cursor/cli-config.json"),
            other_user_rights("Read(docs/**)", "~/.cursor/cli-config.json"),
            editor_ignores_rights(),
        ]
    );
}

#[test]
fn refuses_hooks_that_can_approve_what_the_agent_would_ask_about() {
    let fs = MemoryFs::new();
    fs.set(CLI_CONFIG, ALLOWLIST);
    for path in [
        "/home/me/.cursor/hooks.json",
        "/sys-root/etc/cursor/hooks.json",
        "/sys-root/Library/Application Support/Cursor/hooks.json",
        "/home/me/agents/reviewer/.cursor/hooks.json",
    ] {
        fs.set(path, "{\"version\": 1, \"hooks\": {}}\n");
    }
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            hooks("~/.cursor/hooks.json"),
            hooks("/etc/cursor/hooks.json"),
            hooks("/Library/Application Support/Cursor/hooks.json"),
            hooks("~/agents/reviewer/.cursor/hooks.json"),
            editor_ignores_rights(),
        ]
    );
    assert_eq!(inspect(&relies_on_nothing(), &fs), vec![]);
}

#[test]
fn reads_enterprise_hooks_only_under_the_system_root() {
    let fs = MemoryFs::new();
    fs.set(CLI_CONFIG, ALLOWLIST);
    fs.set("/etc/cursor/hooks.json", "{}\n");
    fs.set("/Library/Application Support/Cursor/hooks.json", "{}\n");
    assert_eq!(inspect(&example(), &fs), vec![editor_ignores_rights()]);
}

#[test]
fn refuses_a_sandbox_mode_while_shell_relies_on_asking() {
    let fs = MemoryFs::new();
    fs.set(
        CLI_CONFIG,
        "{\"approvalMode\": \"allowlist\", \"sandbox\": {\"mode\": \"enabled\"}}\n",
    );
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            sandbox_shell("~/.cursor/cli-config.json"),
            editor_ignores_rights(),
        ]
    );

    let allows_shell = agent(
        vec![github(), docs()],
        &["shell", "web.fetch", "github.get_pull_request"],
        &["github.add_issue_comment"],
        &["github.merge_pull_request"],
    );
    assert_eq!(inspect(&allows_shell, &fs), vec![editor_ignores_rights()]);

    fs.set(
        CLI_CONFIG,
        "{\"approvalMode\": \"allowlist\", \"sandbox\": {\"readBoundary\": \"workspace\"}}\n",
    );
    assert_eq!(inspect(&example(), &fs), vec![editor_ignores_rights()]);
}

#[test]
fn refuses_deny_rules_in_a_workspace_inside_a_larger_repository() {
    let fs = MemoryFs::new();
    fs.set(CLI_CONFIG, ALLOWLIST);
    fs.set_dir("/home/me/agents/.git");
    assert_eq!(
        inspect(&example(), &fs),
        vec![project_root("~/agents"), editor_ignores_rights()]
    );

    // `R` is the nearest `.git`: a worktree's `.git` file counts, and `W` itself can be `R`.
    let fs = MemoryFs::new();
    fs.set(CLI_CONFIG, ALLOWLIST);
    fs.set("/home/me/.git", "gitdir: /src/dotfiles/.git/worktrees/me\n");
    assert_eq!(
        inspect(&example(), &fs),
        vec![project_root("~"), editor_ignores_rights()]
    );
    fs.set_dir(&format!("{W}/.git"));
    assert_eq!(inspect(&example(), &fs), vec![editor_ignores_rights()]);
}

#[test]
fn allows_a_larger_repository_when_cli_json_holds_no_deny_rule() {
    let fs = MemoryFs::new();
    fs.set(CLI_CONFIG, ALLOWLIST);
    fs.set_dir("/home/me/agents/.git");
    // `web.search` in deny is `cursor/cant-deny`, so `cli.json` holds no rule for it.
    let no_deny = agent(
        vec![github(), docs()],
        &["web.fetch", "github.get_pull_request"],
        &["github.add_issue_comment"],
        &["web.search"],
    );
    assert_eq!(inspect(&no_deny, &fs), vec![editor_ignores_rights()]);

    let denies_fetch = agent(vec![], &[], &[], &["web.fetch"]);
    assert_eq!(inspect(&denies_fetch, &fs), vec![project_root("~/agents")]);
}

#[test]
fn warns_that_the_editor_ignores_rights_only_when_mcp_json_has_a_restricted_tool() {
    let fs = MemoryFs::new();
    fs.set(CLI_CONFIG, ALLOWLIST);
    let all_allowed = agent(vec![github(), docs()], &["github.*", "docs.*"], &[], &[]);
    assert_eq!(inspect(&all_allowed, &fs), vec![]);

    let one_denied = agent(
        vec![github(), docs()],
        &["github.*", "docs.*"],
        &[],
        &["github.merge_pull_request"],
    );
    assert_eq!(inspect(&one_denied, &fs), vec![editor_ignores_rights()]);

    let one_unlisted = agent(vec![github(), docs()], &["github.*"], &[], &[]);
    assert_eq!(inspect(&one_unlisted, &fs), vec![editor_ignores_rights()]);

    // Every server denied by its `<tool>.*`: no `.cursor/mcp.json` is written.
    let none_written = agent(vec![github(), docs()], &[], &[], &["github.*", "docs.*"]);
    assert_eq!(inspect(&none_written, &fs), vec![]);
}

#[test]
fn warns_about_mcp_servers_in_the_user_config() {
    let fs = MemoryFs::new();
    fs.set(
        USER_MCP,
        r#"{"mcpServers": {"jira": {"url": "https://jira.example.com/mcp"}, "github": {"command": "gh-mcp"}}}"#,
    );
    assert_eq!(
        inspect(&relies_on_nothing(), &fs),
        vec![warning(
            "cursor/user-tools",
            "your user config also loads MCP servers: jira, github",
            "remove them from ~/.cursor/mcp.json, or add them to escadre.yaml",
        )]
    );

    fs.set(USER_MCP, "{\"mcpServers\": {}}\n");
    assert_eq!(inspect(&relies_on_nothing(), &fs), vec![]);
}

#[test]
fn warns_about_rules_in_the_workspace() {
    let fs = MemoryFs::new();
    fs.set(&format!("{W}/.cursor/rules/style.mdc"), "Be terse.\n");
    fs.set(&format!("{W}/.cursor/rules/notes.md"), "Not a rule.\n");
    fs.set(&format!("{W}/.cursor/rules/team/review.mdc"), "Ask why.\n");
    assert_eq!(
        inspect(&relies_on_nothing(), &fs),
        vec![warning(
            "cursor/workspace-instructions",
            ".cursor/rules in reviewer's workspace adds instructions that aren't in escadre.yaml: style.mdc, team/review.mdc",
            "remove them, or move their content into the role file",
        )]
    );
}

#[test]
fn warns_about_skills_in_every_directory_cursor_reads_them_from() {
    let fs = MemoryFs::new();
    for dir in [
        "/home/me/agents/reviewer/.agents/skills",
        "/home/me/agents/reviewer/.claude/skills",
        "/home/me/agents/reviewer/.codex/skills",
        "/home/me/.cursor/skills",
        "/home/me/.agents/skills",
        "/home/me/.claude/skills",
        "/home/me/.codex/skills",
    ] {
        fs.set(&format!("{dir}/lint/SKILL.md"), "---\nname: lint\n---\n");
    }
    // Escadre's own skills directory, and one the skills page doesn't list.
    fs.set(
        &format!("{W}/.cursor/skills/code-review/SKILL.md"),
        "---\n---\n",
    );
    fs.set("/home/me/.gemini/skills/notes/SKILL.md", "---\n---\n");
    assert_eq!(
        inspect(&relies_on_nothing(), &fs),
        vec![
            other_skills(".agents/skills in reviewer's workspace", "lint"),
            other_skills(".claude/skills in reviewer's workspace", "lint"),
            other_skills(".codex/skills in reviewer's workspace", "lint"),
            other_skills("~/.cursor/skills", "lint"),
            other_skills("~/.agents/skills", "lint"),
            other_skills("~/.claude/skills", "lint"),
            other_skills("~/.codex/skills", "lint"),
        ]
    );
}

#[test]
fn never_reports_the_files_of_the_provider_it_switches_from() {
    let fs = MemoryFs::new();
    fs.set(CLI_CONFIG, ALLOWLIST);
    let skill = "---\nname: code-review\ndescription: Review a pull request.\n---\n";
    // `codex`'s and `claude-code`'s files for `reviewer`, still there before the switch's
    // destroy, and in its record or its retiring one.
    let old = [
        (
            "AGENTS.md",
            "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nYou review pull requests.\n",
        ),
        (
            ".codex/config.toml",
            "# Managed by Escadre. Edit escadre.yaml instead.\n",
        ),
        (".agents/skills/code-review/SKILL.md", skill),
        ("CLAUDE.md", "You review pull requests.\n"),
        (".mcp.json", "{}\n"),
        (".claude/settings.json", "{}\n"),
        (".claude/skills/code-review/SKILL.md", skill),
    ];
    for (label, content) in old {
        fs.set(&format!("{W}/{label}"), content);
    }
    let recorded: BTreeSet<String> = old
        .iter()
        .map(|(label, _)| format!("file:{W}/{label}"))
        .collect();
    let switching = Some(InspectState {
        managed: false,
        recorded,
    });
    assert_eq!(
        inspect_with(&example(), &fs, &[], switching.clone()),
        vec![editor_ignores_rights()]
    );

    fs.set(&format!("{W}/.claude/skills/lint/SKILL.md"), "---\n---\n");
    assert_eq!(
        inspect_with(&example(), &fs, &[], switching),
        vec![
            editor_ignores_rights(),
            other_skills(".claude/skills in reviewer's workspace", "lint"),
        ]
    );
}

#[test]
fn checks_names_from_the_listing_on_a_case_insensitive_file_system() {
    // On a disk that ignores case, `Agents.md` is the file Cursor reads as `AGENTS.md`: no row
    // reports it. Names in messages are the listing's, compared bytewise.
    let fs = MemoryFs::case_insensitive();
    fs.set(&format!("{W}/Agents.md"), "You review pull requests.\n");
    fs.set(&format!("{W}/.cursor/rules/Style.mdc"), "Be terse.\n");
    fs.set(&format!("{W}/.cursor/rules/README.md"), "Rules.\n");
    assert_eq!(
        inspect(&relies_on_nothing(), &fs),
        vec![warning(
            "cursor/workspace-instructions",
            ".cursor/rules in reviewer's workspace adds instructions that aren't in escadre.yaml: Style.mdc",
            "remove them, or move their content into the role file",
        )]
    );
}

#[test]
fn treats_a_file_of_l_it_can_t_parse_as_setting_every_key_it_checks() {
    let fs = MemoryFs::new();
    fs.set("/home/me/.config/cursor-cli/cli-config.json", ALLOWLIST);
    fs.set(CLI_CONFIG, BROKEN);
    let env = [("CURSOR_CONFIG_DIR", "/home/me/.config/cursor-cli")];
    assert_eq!(
        inspect_with(&example(), &fs, &env, not_managed()),
        vec![
            approval_mode(EXAMPLE_ASKS, "~/.cursor/cli-config.json"),
            error(
                "cursor/user-rights",
                "can't read ~/.cursor/cli-config.json: line 3, column 3, so Escadre can't tell what it lets reviewer run",
                "fix that line, then rerun",
            ),
            sandbox_shell("~/.cursor/cli-config.json"),
            editor_ignores_rights(),
        ]
    );
}

#[test]
fn skips_a_file_of_l_it_can_t_parse_when_the_agent_relies_on_no_asking() {
    let fs = MemoryFs::new();
    fs.set(CLI_CONFIG, BROKEN);
    assert_eq!(
        inspect(&relies_on_nothing(), &fs),
        vec![unreadable("~/.cursor/cli-config.json", 3, 3)]
    );
}

#[test]
fn skips_a_user_mcp_json_it_can_t_parse() {
    let fs = MemoryFs::new();
    fs.set(USER_MCP, "{\n  \"mcpServers\": {\n    \"jira\": }\n}\n");
    assert_eq!(
        inspect(&relies_on_nothing(), &fs),
        vec![unreadable("~/.cursor/mcp.json", 3, 13)]
    );
}

#[test]
fn ignores_a_home_variable_that_isn_t_absolute() {
    let fs = MemoryFs::new();
    fs.set(
        "/home/me/cursor-config/cli-config.json",
        r#"{"permissions": {"allow": ["Read(src/**)"]}}"#,
    );
    fs.set(
        "/home/me/config/cursor/cli-config.json",
        r#"{"permissions": {"allow": ["Read(src/**)"]}}"#,
    );
    let env = [
        ("CURSOR_CONFIG_DIR", " cursor-config "),
        ("XDG_CONFIG_HOME", "$HOME/config"),
    ];
    assert_eq!(
        inspect_with(&relies_on_nothing(), &fs, &env, not_managed()),
        vec![
            relative_home("CURSOR_CONFIG_DIR"),
            relative_home("XDG_CONFIG_HOME"),
        ]
    );

    // The last candidate still decides allowlist mode.
    fs.set(CLI_CONFIG, ALLOWLIST);
    assert_eq!(
        inspect_with(&example(), &fs, &env, not_managed()),
        vec![
            relative_home("CURSOR_CONFIG_DIR"),
            relative_home("XDG_CONFIG_HOME"),
            editor_ignores_rights(),
        ]
    );
}

const NOT_SHOWN: &str = "(it looks like it holds a secret, so it isn't shown)";
const READABLE: &str = "make it readable, then rerun escadre plan";

/// A `MemoryFs` whose `exists` and `entries` fail on `failing`, as a folder you can't read does.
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

/// Asserts that no message or fix of `found` holds `testtoken`.
fn shows_no_token(found: &[Diagnostic]) {
    for diagnostic in found {
        let text = format!("{} {:?}", diagnostic.message, diagnostic.fix);
        assert!(!text.contains("testtoken"), "{text}");
    }
}

fn overrides_deny(entry: &str, rights: &str, file: &str) -> Diagnostic {
    error(
        "cursor/user-rights",
        &format!(
            "your Cursor CLI config allows {entry}, and cursor may let it override reviewer's deny of {rights}"
        ),
        &format!("remove it from {file}"),
    )
}

/// `reviewer` that relies on no asking but denies `web.fetch` and one `github` tool, both
/// written as deny rules in `cli.json`.
fn denies_without_asking() -> AgentSpec {
    agent(
        vec![github()],
        &["shell", "files.write", "web.search", "github.*"],
        &[],
        &["web.fetch", "github.merge_pull_request"],
    )
}

#[test]
fn refuses_a_user_allow_entry_that_can_override_a_deny() {
    // DECISIONS 101: how your allow rules and the workspace's deny rules merge isn't documented.
    let fs = MemoryFs::new();
    fs.set(
        CLI_CONFIG,
        r#"{"permissions": {"allow": ["WebFetch(docs.github.com)", "Mcp(github:merge_*)", "Mcp(*:*)", "Mcp(github:create_issue)", "Mcp(docs:merge_pull_request)", "Shell(git)", "Grep(*)"]}}"#,
    );
    let file = "~/.cursor/cli-config.json";
    assert_eq!(
        inspect(&denies_without_asking(), &fs),
        vec![
            overrides_deny("WebFetch(docs.github.com)", "web.fetch", file),
            overrides_deny("Mcp(github:merge_*)", "github.merge_pull_request", file),
            overrides_deny("Mcp(*:*)", "github.merge_pull_request", file),
            unknown_user_right("Grep(*)", file),
            other_user_rights(
                "Mcp(github:create_issue), Mcp(docs:merge_pull_request), Shell(git)",
                file
            ),
            editor_ignores_rights(),
        ]
    );

    // A file it can't parse could hold such an entry.
    fs.set(CLI_CONFIG, BROKEN);
    assert_eq!(
        inspect(&denies_without_asking(), &fs),
        vec![
            error(
                "cursor/user-rights",
                "can't read ~/.cursor/cli-config.json: line 3, column 3, so Escadre can't tell what it lets reviewer run",
                "fix that line, then rerun",
            ),
            editor_ignores_rights(),
        ]
    );

    // A deny of a whole server: any tool on it counts, though the server isn't written.
    let fs = MemoryFs::new();
    fs.set(
        CLI_CONFIG,
        r#"{"permissions": {"allow": ["Mcp(github:create_issue)"]}}"#,
    );
    let server_denied = agent(
        vec![github()],
        &["shell", "files.write", "web.fetch", "web.search"],
        &[],
        &["github.*"],
    );
    assert_eq!(
        inspect(&server_denied, &fs),
        vec![overrides_deny("Mcp(github:create_issue)", "github.*", file)]
    );
}

#[test]
fn never_quotes_an_allow_entry_that_looks_like_a_secret() {
    let fs = MemoryFs::new();
    fs.set(
        CLI_CONFIG,
        r#"{
  "approvalMode": "allowlist",
  "permissions": {
    "allow": [
      "Shell(ghp_testtoken0123456789)",
      "Write(ghp_testtoken0123456789/**)",
      "WebFetch(ghp_testtoken0123456789.example.com)",
      "Mcp(github:sk-testtoken9x4z)",
      "Grep(ghp_testtoken0123456789)",
      {"rule": "ghp_testtoken0123456789"},
      [1],
      "Read(src/**)",
      "Read(ghp_testtoken0123456789/**)"
    ]
  }
}
"#,
    );
    let file = "~/.cursor/cli-config.json";
    let hidden = |what: &str, rights: &str| {
        error(
            "cursor/user-rights",
            &format!(
                "your Cursor CLI config allows an entry, so reviewer {what} without asking {NOT_SHOWN}"
            ),
            &format!("remove it from {file}, or allow {rights} in escadre.yaml"),
        )
    };
    let found = inspect(&lists_no_rights(), &fs);
    assert_eq!(
        found,
        vec![
            hidden("runs shell commands", "shell"),
            hidden("writes files", "files.write"),
            hidden("fetches web pages", "web.fetch"),
            hidden("runs tools on github", "github.*"),
            error(
                "cursor/user-rights",
                &format!(
                    "your Cursor CLI config allows an entry, and Escadre can't tell what that lets reviewer run {NOT_SHOWN}"
                ),
                &format!("remove it from {file}"),
            ),
            unknown_user_right("an entry that isn't a string", file),
            warning(
                "cursor/user-rights",
                &format!("your Cursor CLI config also allows: Read(src/**) {NOT_SHOWN}"),
                &format!("remove them from {file}, or deny them in escadre.yaml"),
            ),
            editor_ignores_rights(),
        ]
    );
    shows_no_token(&found);

    // Only hidden ones left for the warning, and a hidden deny override.
    fs.set(
        CLI_CONFIG,
        r#"{"permissions": {"allow": ["Read(ghp_testtoken0123456789/**)", "WebFetch(ghp_testtoken0123456789.example.com)"]}}"#,
    );
    let found = inspect(&denies_without_asking(), &fs);
    assert_eq!(
        found,
        vec![
            error(
                "cursor/user-rights",
                &format!(
                    "your Cursor CLI config allows an entry, and cursor may let it override reviewer's deny of web.fetch {NOT_SHOWN}"
                ),
                &format!("remove it from {file}"),
            ),
            warning(
                "cursor/user-rights",
                &format!("your Cursor CLI config also allows other entries {NOT_SHOWN}"),
                &format!("remove them from {file}, or deny them in escadre.yaml"),
            ),
            editor_ignores_rights(),
        ]
    );
    shows_no_token(&found);

    // A server name in your own MCP config.
    fs.set(
        USER_MCP,
        r#"{"mcpServers": {"jira": {"url": "https://jira.example.com/mcp"}, "ghp_testtoken0123456789": {"command": "x"}}}"#,
    );
    fs.set(CLI_CONFIG, "{}\n");
    let found = inspect(&relies_on_nothing(), &fs);
    assert_eq!(
        found,
        vec![warning(
            "cursor/user-tools",
            &format!("your user config also loads MCP servers: jira {NOT_SHOWN}"),
            "remove them from ~/.cursor/mcp.json, or add them to escadre.yaml",
        )]
    );
    shows_no_token(&found);
}

#[test]
fn never_names_a_home_variable_path_that_looks_like_a_secret() {
    let fs = MemoryFs::new();
    let dir = "/opt/ghp_testtoken0123456789";
    fs.set(
        &format!("{dir}/cli-config.json"),
        r#"{"approvalMode": "auto-review", "sandbox": {"mode": "enabled"}, "permissions": {"allow": ["Shell(git)", "Read(src/**)"]}}"#,
    );
    fs.set(&format!("{dir}/hooks.json"), "{}\n");
    fs.set(
        &format!("{dir}/cursor/cli-config.json"),
        "{\n  \"approvalMode\":\n}\n",
    );
    let env = [("CURSOR_CONFIG_DIR", dir), ("XDG_CONFIG_HOME", dir)];
    let file = "the cli-config.json in CURSOR_CONFIG_DIR";
    let found = inspect_with(&example(), &fs, &env, not_managed());
    assert_eq!(
        found,
        vec![
            error(
                "cursor/approval-mode",
                &format!(
                    "cursor asks before {EXAMPLE_ASKS} only in allowlist mode, and {file} doesn't set approvalMode to \"allowlist\" {NOT_SHOWN}"
                ),
                &format!(
                    "set \"approvalMode\": \"allowlist\" in {file}, or allow or deny those rights in escadre.yaml"
                ),
            ),
            error(
                "cursor/user-rights",
                &format!(
                    "your Cursor CLI config allows Shell(git), so reviewer runs git commands without asking {NOT_SHOWN}"
                ),
                &format!("remove it from {file}, or allow shell in escadre.yaml"),
            ),
            error(
                "cursor/user-rights",
                &format!(
                    "can't read the cursor/cli-config.json in XDG_CONFIG_HOME: line 3, column 1, so Escadre can't tell what it lets reviewer run {NOT_SHOWN}"
                ),
                "fix that line, then rerun",
            ),
            warning(
                "cursor/user-rights",
                &format!("your Cursor CLI config also allows: Read(src/**) {NOT_SHOWN}"),
                &format!("remove them from {file}, or deny them in escadre.yaml"),
            ),
            error(
                "cursor/hooks",
                &format!(
                    "the hooks.json in CURSOR_CONFIG_DIR runs hooks that can approve what reviewer would otherwise ask you about {NOT_SHOWN}"
                ),
                "remove it, or allow or deny those rights in escadre.yaml",
            ),
            error(
                "cursor/sandbox-shell",
                &format!(
                    "{file} turns on cursor's sandbox (sandbox.mode), and whether allowlist mode then runs shell commands without asking isn't verified {NOT_SHOWN}"
                ),
                "remove sandbox.mode there, or allow shell in escadre.yaml",
            ),
            error(
                "cursor/sandbox-shell",
                &format!(
                    "the cursor/cli-config.json in XDG_CONFIG_HOME turns on cursor's sandbox (sandbox.mode), and whether allowlist mode then runs shell commands without asking isn't verified {NOT_SHOWN}"
                ),
                "remove sandbox.mode there, or allow shell in escadre.yaml",
            ),
            editor_ignores_rights(),
        ]
    );
    shows_no_token(&found);
    // For an agent that relies on nothing, the file it can't parse is skipped, still unnamed.
    let found = inspect_with(&relies_on_nothing(), &fs, &env, not_managed());
    assert_eq!(
        found,
        vec![
            warning(
                "cursor/user-rights",
                &format!(
                    "your Cursor CLI config also allows: Shell(git), Read(src/**) {NOT_SHOWN}"
                ),
                &format!("remove them from {file}, or deny them in escadre.yaml"),
            ),
            warning(
                "cursor/unreadable",
                &format!(
                    "can't read the cursor/cli-config.json in XDG_CONFIG_HOME: line 3, column 1, so Escadre skipped its checks {NOT_SHOWN}"
                ),
                "fix that line, then rerun",
            ),
        ]
    );
    shows_no_token(&found);
    // A `~` path read in the workspace is named the same way.
    let fs = MemoryFs::new();
    fs.set(CLI_CONFIG, ALLOWLIST);
    fs.set(&format!("{W}/~/ghp_testtoken0123456789/hooks.json"), "{}\n");
    fs.set("/home/me/ghp_testtoken0123456789/hooks.json", "{}\n");
    let env = [("CURSOR_CONFIG_DIR", "~/ghp_testtoken0123456789")];
    let hidden_hooks = |label: &str| {
        error(
            "cursor/hooks",
            &format!(
                "{label} runs hooks that can approve what reviewer would otherwise ask you about {NOT_SHOWN}"
            ),
            "remove it, or allow or deny those rights in escadre.yaml",
        )
    };
    let found = inspect_with(&example(), &fs, &env, not_managed());
    assert_eq!(
        found,
        vec![
            hidden_hooks("the hooks.json in CURSOR_CONFIG_DIR"),
            hidden_hooks("the hooks.json in CURSOR_CONFIG_DIR, read in reviewer's workspace"),
            editor_ignores_rights(),
        ]
    );
    shows_no_token(&found);
}

#[test]
fn reads_a_tilde_in_a_home_variable_against_your_home_and_the_workspace() {
    // Whether cursor expands `~` in CURSOR_CONFIG_DIR isn't documented: it may read the folder
    // `~` in the workspace it runs in. That file can only add errors.
    let fs = MemoryFs::new();
    fs.set("/home/me/.config/cursor-cli/cli-config.json", ALLOWLIST);
    let literal = format!("{W}/~/.config/cursor-cli");
    fs.set(
        &format!("{literal}/cli-config.json"),
        r#"{"approvalMode": "allowlist", "permissions": {"allow": ["Shell(git)"]}}"#,
    );
    fs.set(&format!("{literal}/hooks.json"), "{}\n");
    let env = [("CURSOR_CONFIG_DIR", "~/.config/cursor-cli")];
    assert_eq!(
        inspect_with(&example(), &fs, &env, not_managed()),
        vec![
            user_rights(
                "Shell(git)",
                "runs git commands",
                "~/agents/reviewer/~/.config/cursor-cli/cli-config.json",
                "shell"
            ),
            hooks("~/agents/reviewer/~/.config/cursor-cli/hooks.json"),
            editor_ignores_rights(),
        ]
    );
    // Allowlist mode set only there isn't enough.
    fs.delete("/home/me/.config/cursor-cli/cli-config.json");
    fs.set("/home/me/.config/cursor-cli/hooks.json", "{}\n");
    assert_eq!(
        inspect_with(&example(), &fs, &env, not_managed()),
        vec![
            approval_mode(EXAMPLE_ASKS, "~/.cursor/cli-config.json"),
            user_rights(
                "Shell(git)",
                "runs git commands",
                "~/agents/reviewer/~/.config/cursor-cli/cli-config.json",
                "shell"
            ),
            hooks("~/.config/cursor-cli/hooks.json"),
            hooks("~/agents/reviewer/~/.config/cursor-cli/hooks.json"),
            editor_ignores_rights(),
        ]
    );
    // XDG_CONFIG_HOME the same way.
    let fs = MemoryFs::new();
    fs.set(CLI_CONFIG, ALLOWLIST);
    fs.set(
        &format!("{W}/~/.config/cursor/cli-config.json"),
        "{\"approvalMode\": \"unrestricted\"}\n",
    );
    let env = [("XDG_CONFIG_HOME", "~/.config")];
    assert_eq!(
        inspect_with(&example(), &fs, &env, not_managed()),
        vec![
            approval_mode(
                EXAMPLE_ASKS,
                "~/agents/reviewer/~/.config/cursor/cli-config.json"
            ),
            editor_ignores_rights(),
        ]
    );
    // A lone `~` too.
    let fs = MemoryFs::new();
    fs.set(CLI_CONFIG, ALLOWLIST);
    fs.set(
        &format!("{W}/~/cli-config.json"),
        r#"{"permissions": {"allow": ["Shell(git)"]}}"#,
    );
    let env = [("CURSOR_CONFIG_DIR", "~")];
    assert_eq!(
        inspect_with(&example(), &fs, &env, not_managed()),
        vec![
            user_rights(
                "Shell(git)",
                "runs git commands",
                "~/agents/reviewer/~/cli-config.json",
                "shell"
            ),
            editor_ignores_rights(),
        ]
    );
}

#[test]
fn matches_mcp_entries_by_glob_and_in_any_case() {
    let fs = MemoryFs::new();
    fs.set(
        CLI_CONFIG,
        r#"{"approvalMode": "allowlist", "permissions": {"allow": ["Mcp(GitHub:create_issue)", "Mcp(git*:x)", "Mcp(d?cs:y)", "Mcp([gd]ocs:z)", "Mcp(jira*:x)"]}}"#,
    );
    let file = "~/.cursor/cli-config.json";
    let tools_only = agent(
        vec![github(), docs()],
        &["shell", "files.write", "web.fetch", "web.search"],
        &[],
        &[],
    );
    assert_eq!(
        inspect(&tools_only, &fs),
        vec![
            user_rights(
                "Mcp(GitHub:create_issue)",
                "runs github.create_issue",
                file,
                "github.*"
            ),
            user_rights("Mcp(git*:x)", "runs github.x", file, "github.*"),
            user_rights("Mcp(d?cs:y)", "runs docs.y", file, "docs.*"),
            user_rights(
                "Mcp([gd]ocs:z)",
                "runs github.z, docs.z",
                file,
                "github.*, docs.*"
            ),
            other_user_rights("Mcp(jira*:x)", file),
            editor_ignores_rights(),
        ]
    );
}

#[test]
fn refuses_a_cli_json_above_the_workspace_while_the_agent_relies_on_its_own() {
    // Which directory is cursor's project isn't documented: one up to the repository root may
    // be read instead of, or with, the workspace's own.
    let fs = MemoryFs::new();
    fs.set(CLI_CONFIG, ALLOWLIST);
    fs.set_dir("/home/me/agents/.git");
    fs.set(
        "/home/me/agents/.cursor/cli.json",
        "{\"permissions\": {\"allow\": [\"Shell(*)\"]}}\n",
    );
    let above = error(
        "cursor/project-root",
        "cursor may read ~/agents/.cursor/cli.json for reviewer, since ~/agents/reviewer is inside the repository ~/agents, and Escadre doesn't check what that file allows",
        "remove it, or give reviewer a workspace that is its own repository root",
    );
    let no_deny = agent(vec![], &["web.fetch"], &[], &["web.search"]);
    assert_eq!(inspect(&no_deny, &fs), vec![above.clone()]);
    let denies_fetch = agent(vec![], &[], &[], &["web.fetch"]);
    assert_eq!(
        inspect(&denies_fetch, &fs),
        vec![project_root("~/agents"), above]
    );
    assert_eq!(inspect(&relies_on_nothing(), &fs), vec![]);
    // Above the repository root, it isn't cursor's project.
    let fs = MemoryFs::new();
    fs.set(CLI_CONFIG, ALLOWLIST);
    fs.set_dir(&format!("{W}/.git"));
    fs.set("/home/me/agents/.cursor/cli.json", "{}\n");
    assert_eq!(inspect(&no_deny, &fs), vec![]);
}

#[test]
fn fails_closed_on_cli_config_shapes_it_can_t_read() {
    let fs = MemoryFs::new();
    fs.set(CLI_CONFIG, "[]\n");
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            approval_mode(EXAMPLE_ASKS, "~/.cursor/cli-config.json"),
            error(
                "cursor/user-rights",
                "~/.cursor/cli-config.json isn't a JSON object, so Escadre can't tell what it lets reviewer run",
                "make it a JSON object, then rerun",
            ),
            sandbox_shell("~/.cursor/cli-config.json"),
            editor_ignores_rights(),
        ]
    );
    assert_eq!(
        inspect(&relies_on_nothing(), &fs),
        vec![warning(
            "cursor/unreadable",
            "~/.cursor/cli-config.json isn't a JSON object, so Escadre skipped its checks",
            "make it a JSON object, then rerun",
        )]
    );

    let not_a_list = error(
        "cursor/user-rights",
        "~/.cursor/cli-config.json has a permissions.allow that isn't a list, so Escadre can't tell what it lets reviewer run",
        "make permissions.allow a list of rules, then rerun",
    );
    let not_an_object = error(
        "cursor/user-rights",
        "~/.cursor/cli-config.json has a permissions setting that isn't an object, so Escadre can't tell what it lets reviewer run",
        "make permissions an object with an allow list, then rerun",
    );
    for (text, row) in [
        (
            r#"{"approvalMode": "allowlist", "permissions": {"allow": "Shell(*)"}}"#,
            not_a_list,
        ),
        (
            r#"{"approvalMode": "allowlist", "permissions": ["Shell(*)"]}"#,
            not_an_object,
        ),
    ] {
        fs.set(CLI_CONFIG, text);
        assert_eq!(
            inspect(&example(), &fs),
            vec![row, editor_ignores_rights()],
            "{text}"
        );
        assert_eq!(inspect(&relies_on_nothing(), &fs), vec![], "{text}");
    }

    // A sandbox that isn't an object, or the dotted key, may turn the sandbox on.
    for text in [
        r#"{"approvalMode": "allowlist", "sandbox": "enabled"}"#,
        r#"{"approvalMode": "allowlist", "sandbox.mode": "enabled"}"#,
    ] {
        fs.set(CLI_CONFIG, text);
        assert_eq!(
            inspect(&example(), &fs),
            vec![
                sandbox_shell("~/.cursor/cli-config.json"),
                editor_ignores_rights()
            ],
            "{text}"
        );
    }
}

#[test]
fn turns_a_file_it_can_t_read_into_a_row() {
    let fs = MemoryFs::new();
    fs.set_symlink(CLI_CONFIG, "cli-config.json");
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            approval_mode(EXAMPLE_ASKS, "~/.cursor/cli-config.json"),
            error(
                "cursor/user-rights",
                "can't read ~/.cursor/cli-config.json, so Escadre can't tell what it lets reviewer run",
                READABLE,
            ),
            sandbox_shell("~/.cursor/cli-config.json"),
            editor_ignores_rights(),
        ]
    );
    fs.set_symlink(USER_MCP, "mcp.json");
    assert_eq!(
        inspect(&relies_on_nothing(), &fs),
        vec![
            warning(
                "cursor/unreadable",
                "can't read ~/.cursor/cli-config.json, so Escadre skipped its checks",
                READABLE,
            ),
            warning(
                "cursor/unreadable",
                "can't read ~/.cursor/mcp.json, so Escadre skipped its checks",
                READABLE,
            ),
        ]
    );

    // Folders it can't open.
    let fs = MemoryFs::new();
    fs.set(CLI_CONFIG, ALLOWLIST);
    let failing = Failing {
        fs: &fs,
        failing: vec![
            "/home/me/.cursor/hooks.json".into(),
            "/home/me/agents/.git".into(),
            format!("{W}/.cursor/rules"),
            "/home/me/.cursor/skills".into(),
        ],
    };
    let mut ctx = context(&fs, &[], not_managed());
    ctx.fs = &failing;
    let can_t_list = |place: &str| {
        warning(
            "cursor/unreadable",
            &format!("can't list {place}, so Escadre skipped its checks"),
            READABLE,
        )
    };
    let found = Cursor.inspect(&example(), &ctx).unwrap();
    assert_eq!(
        found,
        vec![
            error(
                "cursor/hooks",
                "can't check ~/.cursor/hooks.json, and hooks there can approve what reviewer would otherwise ask you about",
                READABLE,
            ),
            error(
                "cursor/project-root",
                "can't check ~/agents/.git, and a repository there could make cursor read .cursor/cli.json from there instead, which would drop reviewer's deny rules",
                READABLE,
            ),
            editor_ignores_rights(),
            can_t_list("~/agents/reviewer/.cursor/rules"),
            can_t_list("~/.cursor/skills"),
        ]
    );
    // A deeper rules folder it can't open.
    fs.set(&format!("{W}/.cursor/rules/team/review.mdc"), "Ask why.\n");
    fs.set(&format!("{W}/.cursor/rules/style.mdc"), "Be terse.\n");
    let failing = Failing {
        fs: &fs,
        failing: vec![format!("{W}/.cursor/rules/team")],
    };
    ctx.fs = &failing;
    assert_eq!(
        Cursor.inspect(&relies_on_nothing(), &ctx).unwrap(),
        vec![
            warning(
                "cursor/workspace-instructions",
                ".cursor/rules in reviewer's workspace adds instructions that aren't in escadre.yaml: style.mdc",
                "remove them, or move their content into the role file",
            ),
            can_t_list("~/agents/reviewer/.cursor/rules/team"),
        ]
    );
    // An ancestor `.cursor/cli.json` it can't check.
    let fs = MemoryFs::new();
    fs.set(CLI_CONFIG, ALLOWLIST);
    fs.set_dir("/home/me/agents/.git");
    let failing = Failing {
        fs: &fs,
        failing: vec!["/home/me/agents/.cursor/cli.json".into()],
    };
    ctx.fs = &failing;
    let no_deny = agent(vec![], &["web.fetch"], &[], &["web.search"]);
    assert_eq!(
        Cursor.inspect(&no_deny, &ctx).unwrap(),
        vec![error(
            "cursor/project-root",
            "can't check ~/agents/.cursor/cli.json, and cursor may read it for reviewer, since ~/agents/reviewer is inside the repository ~/agents",
            READABLE,
        )]
    );
    // A `.git` above `W` it can't check, while the agent only relies on asking.
    let fs = MemoryFs::new();
    fs.set(CLI_CONFIG, ALLOWLIST);
    let failing = Failing {
        fs: &fs,
        failing: vec!["/home/me/agents/.git".into()],
    };
    ctx.fs = &failing;
    assert_eq!(
        Cursor.inspect(&no_deny, &ctx).unwrap(),
        vec![error(
            "cursor/project-root",
            "can't check ~/agents/.git, and a repository there could make cursor read .cursor/cli.json and hooks.json from there for reviewer",
            READABLE,
        )]
    );
    // `W`'s own `.git` it can't check is no row: the walk goes on above it.
    let failing = Failing {
        fs: &fs,
        failing: vec![format!("{W}/.git")],
    };
    ctx.fs = &failing;
    assert_eq!(
        Cursor.inspect(&example(), &ctx).unwrap(),
        vec![editor_ignores_rights()]
    );
    // A hooks.json it can't check, for an agent that only denies.
    let failing = Failing {
        fs: &fs,
        failing: vec!["/home/me/.cursor/hooks.json".into()],
    };
    ctx.fs = &failing;
    assert_eq!(
        Cursor.inspect(&denies_without_asking(), &ctx).unwrap(),
        vec![
            error(
                "cursor/hooks",
                "can't check ~/.cursor/hooks.json, and hooks there may approve what reviewer denies",
                READABLE,
            ),
            editor_ignores_rights(),
        ]
    );
    assert_eq!(fs.ops(), Vec::<String>::new());
}

#[test]
fn inspects_through_a_file_system_that_refuses_writes() {
    let fs = MemoryFs::new();
    fs.set(
        CLI_CONFIG,
        r#"{"approvalMode": "auto-review", "sandbox": {"mode": "on"}, "permissions": {"allow": ["Shell(git)", "Read(src/**)"]}}"#,
    );
    fs.set("/home/me/.cursor/hooks.json", "{}\n");
    fs.set_dir("/home/me/agents/.git");
    fs.set(USER_MCP, r#"{"mcpServers": {"jira": {"command": "jira"}}}"#);
    fs.set(&format!("{W}/.cursor/rules/style.mdc"), "Be terse.\n");
    fs.set(&format!("{W}/.claude/skills/lint/SKILL.md"), "---\n---\n");
    let env = [("XDG_CONFIG_HOME", "config")];
    let before = fs.files();
    let expected = inspect_with(&example(), &fs, &env, not_managed());
    let codes: Vec<&str> = expected.iter().map(|d| d.code.as_str()).collect();
    assert_eq!(
        codes,
        [
            "cursor/relative-home",
            "cursor/approval-mode",
            "cursor/user-rights",
            "cursor/user-rights",
            "cursor/hooks",
            "cursor/sandbox-shell",
            "cursor/project-root",
            "cursor/editor-ignores-rights",
            "cursor/user-tools",
            "cursor/workspace-instructions",
            "cursor/other-skills",
        ]
    );
    // The core hands inspect a file system that refuses writes; every reader works through it.
    let read_only = ReadOnlyFs::new(&fs, "cursor", "inspecting");
    let ctx = context(&fs, &env, not_managed());
    let through = ctx.with_fs(&read_only);
    assert_eq!(Cursor.inspect(&example(), &through).unwrap(), expected);
    let refused = through
        .fs
        .write(&format!("{W}/AGENTS.md"), "changed\n")
        .expect_err("the file system refuses writes");
    assert_eq!(
        refused.to_string(),
        "cursor tried to write while inspecting"
    );
    assert_eq!(fs.ops(), Vec::<String>::new());
    assert_eq!(fs.files(), before);
}

fn hooks_above(file: &str) -> Diagnostic {
    error(
        "cursor/project-root",
        &format!(
            "cursor may run the hooks in {file} for reviewer, since ~/agents/reviewer is inside the repository ~/agents"
        ),
        "remove it, or give reviewer a workspace that is its own repository root",
    )
}

#[test]
fn refuses_hooks_in_a_folder_above_the_workspace() {
    // Which directory is cursor's project isn't documented, and "all sources run".
    let fs = MemoryFs::new();
    fs.set(CLI_CONFIG, ALLOWLIST);
    fs.set_dir("/home/me/agents/.git");
    fs.set("/home/me/agents/.cursor/hooks.json", "{}\n");
    fs.set(
        "/home/me/agents/.cursor/cli.json",
        "{\"permissions\": {\"allow\": []}}\n",
    );
    let cli_above = error(
        "cursor/project-root",
        "cursor may read ~/agents/.cursor/cli.json for reviewer, since ~/agents/reviewer is inside the repository ~/agents, and Escadre doesn't check what that file allows",
        "remove it, or give reviewer a workspace that is its own repository root",
    );
    let no_deny = agent(vec![], &["web.fetch"], &[], &["web.search"]);
    assert_eq!(
        inspect(&no_deny, &fs),
        vec![
            cli_above.clone(),
            hooks_above("~/agents/.cursor/hooks.json")
        ]
    );
    let denies_fetch = agent(vec![], &[], &[], &["web.fetch"]);
    assert_eq!(
        inspect(&denies_fetch, &fs),
        vec![
            project_root("~/agents"),
            cli_above,
            hooks_above("~/agents/.cursor/hooks.json"),
        ]
    );
    assert_eq!(inspect(&relies_on_nothing(), &fs), vec![]);

    // One it can't check.
    let fs = MemoryFs::new();
    fs.set(CLI_CONFIG, ALLOWLIST);
    fs.set_dir("/home/me/agents/.git");
    let failing = Failing {
        fs: &fs,
        failing: vec!["/home/me/agents/.cursor/hooks.json".into()],
    };
    let mut ctx = context(&fs, &[], not_managed());
    ctx.fs = &failing;
    assert_eq!(
        Cursor.inspect(&no_deny, &ctx).unwrap(),
        vec![error(
            "cursor/project-root",
            "can't check ~/agents/.cursor/hooks.json, and cursor may run its hooks for reviewer, since ~/agents/reviewer is inside the repository ~/agents",
            READABLE,
        )]
    );
    assert_eq!(fs.ops(), Vec::<String>::new());
}

#[test]
fn refuses_hooks_while_cli_json_holds_a_deny() {
    // How a hook's allow meets a cli.json deny isn't documented (DECISIONS 102).
    let fs = MemoryFs::new();
    fs.set("/home/me/.cursor/hooks.json", "{}\n");
    fs.set(&format!("{W}/.cursor/hooks.json"), "{}\n");
    let deny_form = |file: &str| {
        error(
            "cursor/hooks",
            &format!("{file} runs hooks that may approve what reviewer denies"),
            "remove it",
        )
    };
    assert_eq!(
        inspect(&denies_without_asking(), &fs),
        vec![
            deny_form("~/.cursor/hooks.json"),
            deny_form("~/agents/reviewer/.cursor/hooks.json"),
            editor_ignores_rights(),
        ]
    );
    // One row per file: the asking form wins for an agent that also relies on asking.
    fs.set(CLI_CONFIG, ALLOWLIST);
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            hooks("~/.cursor/hooks.json"),
            hooks("~/agents/reviewer/.cursor/hooks.json"),
            editor_ignores_rights(),
        ]
    );
    // A deny of a built-in cli.json doesn't write isn't one.
    let shell_denied = agent(
        vec![],
        &["files.write", "web.fetch", "web.search"],
        &[],
        &["shell"],
    );
    assert_eq!(inspect(&shell_denied, &fs), vec![]);
}
