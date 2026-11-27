//! The diagnostics every M8 provider shares (M8 spec §2.7) and the import rows every §x.9 table
//! repeats, each with the spec's example verbatim.

use escadre_provider::kit::diagnostics::{
    self, LEAVE_OUT, ToolDefault, agent_path, dotted, export_fix, invalid_json, invalid_toml,
    literal_secret, missing, missing_role, no_skill_md, unmanaged,
};
use escadre_provider::kit::rights::Level;
use escadre_provider::{BuiltinRight, Diagnostic, PathSegment, Right, Unsupported};

fn mcp(tool: &str, name: &str) -> Right {
    Right::Mcp {
        tool: tool.into(),
        name: name.into(),
    }
}

fn on(rest: &[&str]) -> Vec<PathSegment> {
    let mut path: Vec<PathSegment> = vec!["agents".into(), "reviewer".into()];
    path.extend(rest.iter().map(|s| PathSegment::from(*s)));
    path
}

fn error(code: &str, message: &str, fix: &str, rest: &[&str]) -> Diagnostic {
    Diagnostic::error(code, message)
        .with_fix(fix)
        .with_agent("reviewer")
        .with_path(on(rest))
}

fn warning(code: &str, message: &str, fix: &str, rest: &[&str]) -> Diagnostic {
    Diagnostic::warning(code, message)
        .with_fix(fix)
        .with_agent("reviewer")
        .with_path(on(rest))
}

#[test]
fn builds_paths_into_an_agent() {
    assert_eq!(
        agent_path("reviewer", &["rights", "allow"]),
        on(&["rights", "allow"])
    );
    assert_eq!(agent_path("reviewer", &[]), on(&[]));
}

#[test]
fn says_the_provider_needs_a_workspace() {
    assert_eq!(
        diagnostics::needs_workspace("cursor", "reviewer"),
        error(
            "cursor/needs-workspace",
            "cursor needs a workspace",
            "add workspace: ./agents/reviewer",
            &[]
        )
    );
}

#[test]
fn says_the_provider_has_no_spend_limits() {
    assert_eq!(
        diagnostics::no_budget("opencode", "reviewer"),
        error(
            "opencode/no-budget",
            "opencode has no spend limits Escadre can set, but budget is set",
            "remove budget, or move reviewer to a provider that supports it",
            &["budget"]
        )
    );
}

#[test]
fn says_the_model_comes_from_your_own_settings_with_each_provider_s_example() {
    let message = |p: &str| {
        format!("{p} reads its model from your own settings, so Escadre can't set one for reviewer")
    };
    for (provider, binary, example, fix) in [
        (
            "grok-build",
            "grok",
            Some("grok -m <model>"),
            "remove model, and pick it when you start grok, for example grok -m <model>",
        ),
        (
            "kimi",
            "kimi",
            Some("kimi --model <alias>"),
            "remove model, and pick it when you start kimi, for example kimi --model <alias>",
        ),
        (
            "cursor",
            "agent",
            None,
            "remove model, and pick it when you start agent",
        ),
    ] {
        assert_eq!(
            diagnostics::no_model(provider, "reviewer", binary, example),
            error(
                &format!("{provider}/no-model"),
                &message(provider),
                fix,
                &["model"]
            )
        );
    }
}

#[test]
fn says_an_unlisted_right_would_run_without_asking_or_isn_t_known() {
    assert_eq!(
        diagnostics::unlisted(
            "pi",
            "reviewer",
            &Right::Builtin(BuiltinRight::Shell),
            ToolDefault::RunsWithoutAsking,
            "add shell to allow, or move reviewer to a provider that can ask before it",
        ),
        error(
            "pi/unlisted",
            "escadre.yaml doesn't list shell for reviewer, and pi would run it without asking",
            "add shell to allow, or move reviewer to a provider that can ask before it",
            &["rights"]
        )
    );
    assert_eq!(
        diagnostics::unlisted(
            "grok-build",
            "reviewer",
            &Right::Builtin(BuiltinRight::WebSearch),
            ToolDefault::RunsWithoutAsking,
            "add web.search to allow, or move reviewer to a provider that can turn it off",
        )
        .message,
        "escadre.yaml doesn't list web.search for reviewer, and grok-build would run it without asking"
    );
    assert_eq!(
        diagnostics::unlisted(
            "gemini-cli",
            "reviewer",
            &mcp("github", "*"),
            ToolDefault::Unknown,
            "add github.* to allow",
        ),
        error(
            "gemini-cli/unlisted",
            "escadre.yaml doesn't list github.* for reviewer, and Escadre can't confirm what gemini-cli does with it",
            "add github.* to allow",
            &["rights"]
        )
    );
}

#[test]
fn says_which_unlisted_rights_may_not_ask() {
    assert_eq!(
        diagnostics::unlisted_unverified(
            "gemini-cli",
            "reviewer",
            &[
                Right::Builtin(BuiltinRight::Shell),
                Right::Builtin(BuiltinRight::WebFetch),
                mcp("github", "*"),
            ]
        ),
        warning(
            "gemini-cli/unlisted-unverified",
            "gemini-cli may not ask before shell, web.fetch, github.* when escadre.yaml doesn't list them",
            "list them where gemini-cli can enforce them, or check its behavior after apply",
            &["rights"]
        )
    );
}

#[test]
fn says_which_unlisted_rights_are_turned_off() {
    assert_eq!(
        diagnostics::unlisted_off("pi", "reviewer", &[mcp("github", "*")]),
        warning(
            "pi/unlisted-off",
            "pi can't ask, so Escadre turns off what escadre.yaml doesn't allow: github.*",
            "allow the tools reviewer needs",
            &["rights"]
        )
    );
}

#[test]
fn says_a_per_tool_right_can_t_be_less_strict_than_its_server_s_at_its_own_level() {
    let fix = "list github's tools one by one instead of github.*";
    assert_eq!(
        diagnostics::tool_override(
            "grok-build",
            "reviewer",
            &mcp("github", "get_pull_request"),
            Level::Allow,
            Level::Deny
        ),
        error(
            "grok-build/tool-override",
            "grok-build applies the strictest rule, so github.get_pull_request can't be allowed while github.* is denied",
            fix,
            &["rights", "allow"]
        )
    );
    assert_eq!(
        diagnostics::tool_override(
            "cursor",
            "reviewer",
            &mcp("github", "add_issue_comment"),
            Level::Ask,
            Level::Deny
        ),
        error(
            "cursor/tool-override",
            "cursor applies the strictest rule, so github.add_issue_comment can't be asked while github.* is denied",
            fix,
            &["rights", "ask"]
        )
    );
    assert_eq!(
        diagnostics::tool_override(
            "grok-build",
            "reviewer",
            &mcp("github", "get_pull_request"),
            Level::Allow,
            Level::Ask
        )
        .message,
        "grok-build applies the strictest rule, so github.get_pull_request can't be allowed while github.* is asked"
    );
}

#[test]
fn says_shell_commands_can_get_around_the_asked_and_denied_rights() {
    assert_eq!(
        diagnostics::shell_bypass(
            "gemini-cli",
            "reviewer",
            &[
                Right::Builtin(BuiltinRight::FilesWrite),
                Right::Builtin(BuiltinRight::WebFetch)
            ],
            "deny shell, or ask before it"
        ),
        warning(
            "gemini-cli/shell-bypass",
            "reviewer can get around its files.write, web.fetch rules through shell commands, which run without asking",
            "deny shell, or ask before it",
            &["rights"]
        )
    );
    assert_eq!(
        diagnostics::shell_bypass(
            "kimi",
            "reviewer",
            &[Right::Builtin(BuiltinRight::WebSearch)],
            "deny shell"
        )
        .fix
        .as_deref(),
        Some("deny shell")
    );
}

#[test]
fn says_another_file_defines_a_server_the_agent_restricts() {
    assert_eq!(
        diagnostics::tool_defined_twice("pi", "reviewer", "~/.pi/agent/mcp.json", "github"),
        error(
            "pi/tool-defined-twice",
            "~/.pi/agent/mcp.json also defines github, and Escadre can't tell how pi combines it with reviewer's, so its rules on github may not hold",
            "remove or rename github in ~/.pi/agent/mcp.json",
            &[]
        )
    );
    // DECISIONS 80: a server name that looks like a secret isn't quoted.
    assert_eq!(
        diagnostics::tool_defined_twice(
            "pi",
            "reviewer",
            "~/.pi/agent/mcp.json",
            "sk-abcdefghijklmnop"
        ),
        error(
            "pi/tool-defined-twice",
            "~/.pi/agent/mcp.json also defines a server reviewer restricts, and Escadre can't tell how pi combines it with reviewer's, so reviewer's rules on that server may not hold (it looks like it holds a secret, so it isn't shown)",
            "remove or rename that server in ~/.pi/agent/mcp.json",
            &[]
        )
    );
}

#[test]
fn says_a_feature_is_experimental_with_the_row_s_fix_and_path() {
    assert_eq!(
        diagnostics::experimental(
            "gemini-cli",
            "reviewer",
            "allowing files.read, which relies on Gemini CLI's built-in policy,",
            "check that reviewer reads files without asking after apply, or remove files.read from allow",
            agent_path("reviewer", &["rights", "allow"]),
        ),
        warning(
            "gemini-cli/experimental",
            "Escadre's gemini-cli support for allowing files.read, which relies on Gemini CLI's built-in policy, is experimental",
            "check that reviewer reads files without asking after apply, or remove files.read from allow",
            &["rights", "allow"]
        )
    );
    assert_eq!(
        diagnostics::experimental(
            "kimi",
            "reviewer",
            "agents started with kimi --agent-file",
            "start reviewer in ~/agents/reviewer with kimi --agent-file .kimi-code/agents/reviewer.md; plain kimi doesn't load its rights",
            agent_path("reviewer", &[]),
        ),
        warning(
            "kimi/experimental",
            "Escadre's kimi support for agents started with kimi --agent-file is experimental",
            "start reviewer in ~/agents/reviewer with kimi --agent-file .kimi-code/agents/reviewer.md; plain kimi doesn't load its rights",
            &[]
        )
    );
}

#[test]
fn says_which_file_inspect_skipped_with_its_line_and_column() {
    assert_eq!(
        diagnostics::unreadable("gemini-cli", "reviewer", "~/.gemini/GEMINI.md", 3, 5),
        warning(
            "gemini-cli/unreadable",
            "can't read ~/.gemini/GEMINI.md: line 3, column 5, so Escadre skipped its checks",
            "fix that line, then rerun",
            &[]
        )
    );
}

#[test]
fn says_a_home_variable_isn_t_absolute() {
    assert_eq!(
        diagnostics::relative_home("pi", "reviewer", "PI_CODING_AGENT_DIR"),
        warning(
            "pi/relative-home",
            "PI_CODING_AGENT_DIR on this host isn't an absolute path, so Escadre can't check pi's own settings",
            "set it to an absolute path",
            &[]
        )
    );
}

#[test]
fn says_a_home_variable_isn_t_absolute_and_where_it_reads_it_instead() {
    // DECISIONS 122: pi, opencode, kimi and grok-build open a relative home in the workspace,
    // and so does Escadre.
    assert_eq!(
        diagnostics::relative_home_read("pi", "reviewer", "PI_CODING_AGENT_DIR"),
        warning(
            "pi/relative-home",
            "PI_CODING_AGENT_DIR on this host isn't an absolute path, so Escadre reads it in reviewer's workspace, where pi opens it",
            "set it to an absolute path",
            &[]
        )
    );
}

#[test]
fn blocks_import_of_a_workspace_without_the_file_escadre_writes_the_role_or_settings_to() {
    assert_eq!(
        missing_role("AGENTS.md"),
        Unsupported::new("AGENTS.md", "is missing, and Escadre writes the role there")
            .with_fix("create it with the agent's instructions")
    );
    assert_eq!(
        missing(
            ".cursor/cli.json",
            "permissions",
            r#"create it with {"permissions": {"allow": [], "deny": []}}"#
        ),
        Unsupported::new(
            ".cursor/cli.json",
            "is missing, and Escadre writes permissions there"
        )
        .with_fix(r#"create it with {"permissions": {"allow": [], "deny": []}}"#)
    );
}

#[test]
fn blocks_import_of_files_that_don_t_parse() {
    assert_eq!(
        invalid_json("opencode.json", 3, 5),
        Unsupported::new("opencode.json", "isn't valid JSON (line 3, column 5)")
            .with_fix("fix it, then rerun escadre import")
    );
    assert_eq!(
        invalid_toml(".grok/config.toml", 3, 5),
        Unsupported::new(".grok/config.toml", "isn't valid TOML (line 3, column 5)")
            .with_fix("fix it, then rerun escadre import")
    );
}

#[test]
fn blocks_import_of_settings_escadre_doesn_t_manage() {
    assert_eq!(
        unmanaged("opencode.json", &["theme", "instructions"]),
        Unsupported::new(
            "opencode.json",
            "holds settings Escadre doesn't manage: theme, instructions"
        )
        .with_fix("remove them, then rerun escadre import")
    );
    let keys = vec!["context".to_string(), "tools".to_string()];
    assert_eq!(
        unmanaged(".gemini/settings.json", &keys).with_fix(LEAVE_OUT),
        Unsupported::new(
            ".gemini/settings.json",
            "holds settings Escadre doesn't manage: context, tools"
        )
        .with_fix("leave this agent out of Escadre for now")
    );
    // DECISIONS 80: a key that looks like a secret is left out, and the row says so at its end.
    assert_eq!(
        unmanaged("opencode.json", &["theme", "ghp_abcdefghijklmnop"]).message,
        "holds settings Escadre doesn't manage: theme (it looks like it holds a secret, so it isn't shown)"
    );
    assert_eq!(
        unmanaged("opencode.json", &["ghp_abcdefghijklmnop"]).message,
        "holds settings Escadre doesn't manage (it looks like it holds a secret, so it isn't shown)"
    );
    // A nested key counts as hidden when any of its parts looks like a secret (DECISIONS 94).
    assert_eq!(
        unmanaged("opencode.json", &["mcp.ghp_abcdefghijklmnop"]).message,
        "holds settings Escadre doesn't manage (it looks like it holds a secret, so it isn't shown)"
    );
}

#[test]
fn blocks_import_of_a_skill_folder_without_skill_md() {
    assert_eq!(
        no_skill_md(".cursor/skills/x"),
        Unsupported::new(".cursor/skills/x", "has no SKILL.md")
            .with_fix("add one, or remove the folder")
    );
}

#[test]
fn blocks_import_of_a_secret_kept_in_the_file_and_says_where_to_export_it() {
    assert_eq!(
        literal_secret(
            ".gemini/settings.json",
            "server github",
            "env GITHUB_PERSONAL_ACCESS_TOKEN"
        )
        .with_fix(export_fix("${GITHUB_PERSONAL_ACCESS_TOKEN}", "gemini")),
        Unsupported::new(
            ".gemini/settings.json",
            "server github keeps a secret in the file: env GITHUB_PERSONAL_ACCESS_TOKEN"
        )
        .with_fix(
            "replace it with ${GITHUB_PERSONAL_ACCESS_TOKEN}, then export that variable where you run gemini"
        )
    );
    assert_eq!(
        literal_secret(
            ".gemini/settings.json",
            "server docs",
            "header Authorization"
        ),
        Unsupported::new(
            ".gemini/settings.json",
            "server docs keeps a secret in the file: header Authorization"
        )
    );
    assert_eq!(
        literal_secret(
            ".grok/config.toml",
            "mcp_servers.github",
            "env GITHUB_PERSONAL_ACCESS_TOKEN"
        )
        .with_fix(export_fix("\"${GITHUB_PERSONAL_ACCESS_TOKEN}\"", "grok"))
        .fix
        .as_deref(),
        Some(
            "replace it with \"${GITHUB_PERSONAL_ACCESS_TOKEN}\", then export that variable where you run grok"
        )
    );
    // DECISIONS 80: a field or holder that looks like a secret is named by its kind only, a
    // token after a dot included (DECISIONS 94).
    assert_eq!(
        literal_secret(
            ".gemini/settings.json",
            "server github",
            "env X.ghp_abcdefghijklmnop"
        )
        .message,
        "server github keeps a secret in the file: env (it looks like it holds a secret, so it isn't shown)"
    );
    assert_eq!(
        literal_secret(
            ".gemini/settings.json",
            "server github",
            "env ghp_abcdefghijklmnop"
        ),
        Unsupported::new(
            ".gemini/settings.json",
            "server github keeps a secret in the file: env (it looks like it holds a secret, so it isn't shown)"
        )
    );
    assert_eq!(
        literal_secret(
            ".gemini/settings.json",
            "server sk-abcdefghijklmnop",
            "env TOKEN"
        )
        .message,
        "has a server that keeps a secret in the file: env (it looks like it holds a secret, so it isn't shown)"
    );
    // A kind that looks like a secret isn't printed either, and with no kind there's no colon.
    for field in ["ghp_abcdefghijklmnop K", "ghp_abcdefghijklmnop"] {
        assert_eq!(
            literal_secret(".gemini/settings.json", "server github", field).message,
            "server github keeps a secret in the file (it looks like it holds a secret, so it isn't shown)"
        );
    }
}

#[test]
fn writes_a_value_path_dotted_with_brackets_for_list_items() {
    let path: Vec<PathSegment> = vec![
        "tools".into(),
        "github".into(),
        "args".into(),
        PathSegment::Index(1),
        PathSegment::Index(0),
        "env".into(),
    ];
    assert_eq!(dotted(&path), "tools.github.args[1][0].env");
    assert_eq!(dotted(&[PathSegment::Index(2), "a".into()]), "[2].a");
    assert_eq!(dotted(&[]), "");
}
