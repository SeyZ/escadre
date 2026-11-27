//! `gemini-cli`'s `inspect` (M8 spec §4.8, with §2.5 and §2.7): one fixture per row of §4.8's
//! table, on a `MemoryFs` whose home is `/home/me` and whose system paths sit under `/sys-root`.
//! `inspect` only reads, so every call also checks that nothing was written.

mod common;

use std::collections::BTreeSet;

use common::*;
use escadre_gemini_cli::GeminiCli;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, BuiltinRight, Diagnostic, FileSystem, InspectState, Provider, ProviderContext,
    ReadOnlyFs, Right,
};

const U: &str = "/home/me/.gemini";
const ETC: &str = "/sys-root/etc/gemini-cli";
const LIBRARY: &str = "/sys-root/Library/Application Support/GeminiCli";
const EDIT_FIX: &str = "remove that rule, or allow files.write in escadre.yaml";

fn context<'a>(
    fs: &'a MemoryFs,
    state: Option<InspectState>,
    env: &[(&str, &str)],
) -> ProviderContext<'a> {
    ProviderContext {
        fs,
        home: HOME.into(),
        env: env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        env_present: BTreeSet::new(),
        http: None,
        account: None,
        system_root: "/sys-root".into(),
        state,
    }
}

/// State that records `ids` for the agent on `gemini-cli` here.
fn managed(ids: &[&str]) -> Option<InspectState> {
    Some(InspectState {
        managed: true,
        recorded: ids.iter().map(|id| id.to_string()).collect(),
    })
}

fn not_managed(ids: &[&str]) -> Option<InspectState> {
    Some(InspectState {
        managed: false,
        recorded: ids.iter().map(|id| id.to_string()).collect(),
    })
}

fn inspect_in(
    agent: &AgentSpec,
    fs: &MemoryFs,
    state: Option<InspectState>,
    env: &[(&str, &str)],
) -> Vec<Diagnostic> {
    let found = GeminiCli
        .inspect(agent, &context(fs, state, env))
        .expect("inspect reads the fixture");
    assert_eq!(fs.ops(), Vec::<String>::new(), "inspect never writes");
    found
}

/// `inspect` once the agent is applied, so the first-apply row stays quiet.
fn inspect(agent: &AgentSpec, fs: &MemoryFs) -> Vec<Diagnostic> {
    inspect_in(agent, fs, managed(&[]), &[])
}

fn files_write() -> Right {
    builtin(BuiltinRight::FilesWrite)
}

/// `files.write` allowed and no MCP tool denied: relies neither on asking nor on a deny.
fn relies_on_nothing() -> AgentSpec {
    with_rights(reviewer(), &[files_write()], &[], &[])
}

/// `files.write` asked, no MCP tool denied.
fn relies_on_asking() -> AgentSpec {
    with_rights(reviewer(), &[], &[files_write()], &[])
}

/// `files.write` allowed, `github.merge_pull_request` denied.
fn relies_on_a_deny() -> AgentSpec {
    with_rights(
        reviewer(),
        &[files_write()],
        &[],
        &[mcp("github", "merge_pull_request")],
    )
}

fn on_agent(diagnostic: Diagnostic) -> Diagnostic {
    diagnostic.with_agent("reviewer").with_path(path(&[]))
}

fn defined_twice(file: &str, tool: &str) -> Diagnostic {
    on_agent(
        Diagnostic::error(
            "gemini-cli/tool-defined-twice",
            format!(
                "{file} also defines {tool}, and Escadre can't tell how gemini-cli combines it with reviewer's, so its rules on {tool} may not hold"
            ),
        )
        .with_fix(format!("remove or rename {tool} in {file}")),
    )
}

fn approval_mode(file: &str) -> Diagnostic {
    on_agent(
        Diagnostic::error(
            "gemini-cli/user-approval-mode",
            format!(
                "{file} approves edits without asking (general.defaultApprovalMode \"auto_edit\"), which applies wherever Gemini CLI doesn't load reviewer's workspace settings"
            ),
        )
        .with_fix("remove it there; Escadre sets the mode for each agent"),
    )
}

fn policy_edits(file: &str, tool: &str, fix: &str) -> Diagnostic {
    on_agent(
        Diagnostic::error(
            "gemini-cli/policies",
            format!(
                "{file} allows {tool}, and policies rank above what Escadre writes, so reviewer may edit without asking"
            ),
        )
        .with_fix(fix),
    )
}

fn policy_tools(file: &str, target: &str, rights: &str) -> Diagnostic {
    on_agent(
        Diagnostic::error(
            "gemini-cli/policies",
            format!(
                "{file} allows {target}, and policies rank above what Escadre writes, so reviewer may use {rights}"
            ),
        )
        .with_fix("remove that rule"),
    )
}

fn policy_unreadable(file: &str, line: usize, column: usize) -> Diagnostic {
    on_agent(
        Diagnostic::error(
            "gemini-cli/policies",
            format!(
                "can't read {file}: line {line}, column {column}, and a policy there could undo reviewer's rules"
            ),
        )
        .with_fix("fix that line, then rerun"),
    )
}

fn policy_cant_read(file: &str) -> Diagnostic {
    on_agent(
        Diagnostic::error(
            "gemini-cli/policies",
            format!("can't read {file}, and a policy there could undo reviewer's rules"),
        )
        .with_fix("make it readable, then rerun escadre plan"),
    )
}

/// `gemini-cli/policies` for a settings file that sets `policyPaths` (plan Decision 69).
fn sets_policy_paths(file: &str) -> Diagnostic {
    on_agent(
        Diagnostic::error(
            "gemini-cli/policies",
            format!(
                "{file} sets policyPaths, and Escadre can't tell which policies Gemini CLI loads from there, so they could undo reviewer's rules"
            ),
        )
        .with_fix("remove policyPaths there, or move reviewer to a provider without it"),
    )
}

fn extensions(names: &str) -> Diagnostic {
    on_agent(
        Diagnostic::error(
            "gemini-cli/extensions",
            format!(
                "~/.gemini/extensions holds extensions ({names}), and their servers and policies can undo reviewer's rules in ways Escadre can't check"
            ),
        )
        .with_fix("uninstall them, or move reviewer to a provider without them"),
    )
}

fn user_tools(names: &str) -> Diagnostic {
    on_agent(
        Diagnostic::warning(
            "gemini-cli/user-tools",
            format!("your user settings also load MCP servers: {names}"),
        )
        .with_fix("remove them from ~/.gemini/settings.json, or add them to escadre.yaml"),
    )
}

fn system_settings(file: &str) -> Diagnostic {
    on_agent(
        Diagnostic::warning(
            "gemini-cli/system-settings",
            format!("{file} applies to every agent on this machine"),
        )
        .with_fix("review it with whoever manages this machine"),
    )
}

fn parent_instructions(dir: &str) -> Diagnostic {
    let file = match dir {
        "/" => "/GEMINI.md".to_string(),
        _ => format!("{dir}/GEMINI.md"),
    };
    on_agent(
        Diagnostic::warning(
            "gemini-cli/parent-instructions",
            format!("{file} also gives reviewer instructions"),
        )
        .with_fix(format!(
            "move it, or move reviewer's workspace out of {dir}"
        )),
    )
}

fn other_skills(place: &str, names: &str) -> Diagnostic {
    on_agent(
        Diagnostic::warning(
            "gemini-cli/other-skills",
            format!("{place} adds skills escadre.yaml doesn't describe: {names}"),
        )
        .with_fix("remove them, or add them to escadre.yaml"),
    )
}

fn untrusted() -> Diagnostic {
    on_agent(
        Diagnostic::warning(
            "gemini-cli/experimental",
            "Escadre's gemini-cli support for workspace settings in folders it hasn't trusted is experimental",
        )
        .with_fix(
            "after apply, run gemini in ~/agents/reviewer, trust the folder if it asks, and check /settings",
        ),
    )
}

fn unreadable(file: &str, line: usize, column: usize) -> Diagnostic {
    on_agent(
        Diagnostic::warning(
            "gemini-cli/unreadable",
            format!(
                "can't read {file}: line {line}, column {column}, so Escadre skipped its checks"
            ),
        )
        .with_fix("fix that line, then rerun"),
    )
}

fn relative_home() -> Diagnostic {
    on_agent(
        Diagnostic::warning(
            "gemini-cli/relative-home",
            "GEMINI_CLI_SYSTEM_SETTINGS_PATH on this host isn't an absolute path, so Escadre can't check gemini-cli's own settings",
        )
        .with_fix("set it to an absolute path"),
    )
}

/// A policy file with one rule that allows `tool_name` (a TOML value, or nothing).
fn allow_rule(tool_name: Option<&str>, mcp_name: Option<&str>) -> String {
    let mut rule = String::from("[[rule]]\n");
    if let Some(tool_name) = tool_name {
        rule.push_str(&format!("toolName = {tool_name}\n"));
    }
    if let Some(mcp_name) = mcp_name {
        rule.push_str(&format!("mcpName = \"{mcp_name}\"\n"));
    }
    rule.push_str("decision = \"allow\"\npriority = 100\n");
    rule
}

const GITHUB_SERVER: &str =
    r#"{"command": "npx", "args": ["-y", "@modelcontextprotocol/server-github"]}"#;

#[test]
fn is_quiet_on_a_clean_host_once_the_agent_is_applied() {
    assert_eq!(inspect(&example(), &MemoryFs::new()), vec![]);
}

#[test]
fn warns_once_on_the_first_apply_that_workspace_settings_in_untrusted_folders_are_experimental() {
    let fs = MemoryFs::new();
    assert_eq!(inspect_in(&example(), &fs, None, &[]), vec![untrusted()]);
    assert_eq!(
        inspect_in(&example(), &fs, not_managed(&[]), &[]),
        vec![untrusted()]
    );
    assert_eq!(inspect_in(&example(), &fs, managed(&[]), &[]), vec![]);
}

#[test]
fn adds_the_untrusted_folder_warning_to_the_first_plan_of_section_4_3_s_example_only() {
    let agent = example();
    let fs = MemoryFs::new();
    let validate = vec![
        files_read_experimental(),
        unverified("shell, web.fetch, web.search, github.*"),
        files_write_bypass(),
    ];
    let plan = |state| -> Vec<Diagnostic> {
        GeminiCli
            .check(&agent)
            .into_iter()
            .chain(inspect_in(&agent, &fs, state, &[]))
            .collect()
    };
    let mut first = validate.clone();
    first.push(untrusted());
    assert_eq!(plan(not_managed(&[])), first);

    // After apply, W holds what Escadre wrote, and state records it.
    let resources = GeminiCli.render(&agent, &host()).expect("renders");
    for resource in &resources {
        fs.set(resource.id.trim_start_matches("file:"), &resource.content);
    }
    let ids: Vec<&str> = resources.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(plan(managed(&ids)), validate);
}

#[test]
fn refuses_a_server_your_user_settings_also_define_when_the_agent_denies_a_tool_on_it() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{U}/settings.json"),
        &format!(
            r#"{{"mcpServers": {{"jira": {{"command": "jira-mcp"}}, "github": {GITHUB_SERVER}}}}}"#
        ),
    );
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            on_agent(
                Diagnostic::error(
                    "gemini-cli/tool-defined-twice",
                    "~/.gemini/settings.json also defines github, and Escadre can't tell how gemini-cli combines it with reviewer's, so its rules on github may not hold",
                )
                .with_fix("remove or rename github in ~/.gemini/settings.json"),
            ),
            user_tools("jira"),
        ]
    );
    let whole_server = with_rights(reviewer(), &[], &[], &[mcp("github", "*")]);
    assert_eq!(
        inspect(&whole_server, &fs),
        vec![
            defined_twice("~/.gemini/settings.json", "github"),
            user_tools("jira")
        ]
    );
    // Asking before one of its tools restricts the server too.
    let asks = with_rights(reviewer(), &[], &[mcp("github", "get_pull_request")], &[]);
    assert_eq!(
        inspect(&asks, &fs),
        vec![
            defined_twice("~/.gemini/settings.json", "github"),
            user_tools("jira")
        ]
    );
    // An agent that leaves github's tools unlisted has nothing written for them to undo.
    assert_eq!(
        inspect(&relies_on_asking(), &fs),
        vec![user_tools("jira, github")]
    );
}

#[test]
fn refuses_a_server_either_system_settings_file_also_defines() {
    let fs = MemoryFs::new();
    let servers = format!(r#"{{"mcpServers": {{"github": {GITHUB_SERVER}}}}}"#);
    fs.set(&format!("{ETC}/settings.json"), &servers);
    fs.set(&format!("{LIBRARY}/settings.json"), &servers);
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            defined_twice("/etc/gemini-cli/settings.json", "github"),
            defined_twice(
                "/Library/Application Support/GeminiCli/settings.json",
                "github"
            ),
            system_settings("/etc/gemini-cli/settings.json"),
            system_settings("/Library/Application Support/GeminiCli/settings.json"),
        ]
    );
    assert_eq!(
        inspect(&relies_on_asking(), &fs),
        vec![
            system_settings("/etc/gemini-cli/settings.json"),
            system_settings("/Library/Application Support/GeminiCli/settings.json"),
        ]
    );
}

#[test]
fn reads_system_settings_only_from_gemini_cli_system_settings_path_when_it_is_set() {
    let fs = MemoryFs::new();
    let servers = format!(r#"{{"mcpServers": {{"github": {GITHUB_SERVER}}}}}"#);
    fs.set(&format!("{ETC}/settings.json"), &servers);
    fs.set("/opt/gemini/settings.json", &servers);
    let with = |value: &str| {
        inspect_in(
            &example(),
            &fs,
            managed(&[]),
            &[("GEMINI_CLI_SYSTEM_SETTINGS_PATH", value)],
        )
    };
    // Gemini CLI opens the value as it is, which is the host's own path.
    assert_eq!(
        with("/opt/gemini/settings.json"),
        vec![
            defined_twice("/opt/gemini/settings.json", "github"),
            system_settings("/opt/gemini/settings.json"),
        ]
    );
    fs.set("/home/me/gemini-system.json", &servers);
    assert_eq!(
        with("/home/me/gemini-system.json"),
        vec![
            defined_twice("~/gemini-system.json", "github"),
            system_settings("~/gemini-system.json"),
        ]
    );
    // An empty value is unset to Gemini CLI, so the default files apply.
    assert_eq!(
        with(""),
        vec![
            defined_twice("/etc/gemini-cli/settings.json", "github"),
            system_settings("/etc/gemini-cli/settings.json"),
        ]
    );
}

#[test]
fn ignores_a_relative_gemini_cli_system_settings_path_with_a_warning() {
    let fs = MemoryFs::new();
    let auto_edit = r#"{"general": {"defaultApprovalMode": "auto_edit"}}"#;
    fs.set(&format!("{ETC}/settings.json"), auto_edit);
    fs.set("/opt/gemini/settings.json", auto_edit);
    fs.set("/home/me/gemini-system.json", auto_edit);
    fs.set(&format!("{W}/gemini/settings.json"), auto_edit);
    // Gemini CLI neither trims the value nor expands a leading ~/, so none of these is the
    // absolute path it may look like, and Escadre reads none of the files.
    for value in [
        "gemini/settings.json",
        " /opt/gemini/settings.json ",
        "~/gemini-system.json",
        " ",
    ] {
        assert_eq!(
            inspect_in(
                &example(),
                &fs,
                managed(&[]),
                &[("GEMINI_CLI_SYSTEM_SETTINGS_PATH", value)]
            ),
            vec![relative_home()],
            "{value:?}"
        );
    }
}

#[test]
fn refuses_auto_edit_in_user_or_system_settings_when_the_agent_relies_on_asking() {
    let fs = MemoryFs::new();
    let auto_edit = r#"{"general": {"defaultApprovalMode": "auto_edit"}}"#;
    fs.set(&format!("{U}/settings.json"), auto_edit);
    assert_eq!(
        inspect(&example(), &fs),
        vec![on_agent(
            Diagnostic::error(
                "gemini-cli/user-approval-mode",
                "~/.gemini/settings.json approves edits without asking (general.defaultApprovalMode \"auto_edit\"), which applies wherever Gemini CLI doesn't load reviewer's workspace settings",
            )
            .with_fix("remove it there; Escadre sets the mode for each agent"),
        )]
    );
    // files.write unlisted is default mode too, which asks.
    assert_eq!(
        inspect(&reviewer(), &fs),
        vec![approval_mode("~/.gemini/settings.json")]
    );
    fs.set(&format!("{LIBRARY}/settings.json"), auto_edit);
    assert_eq!(
        inspect(&relies_on_asking(), &fs),
        vec![
            approval_mode("~/.gemini/settings.json"),
            approval_mode("/Library/Application Support/GeminiCli/settings.json"),
            system_settings("/Library/Application Support/GeminiCli/settings.json"),
        ]
    );
    assert_eq!(
        inspect(&relies_on_a_deny(), &fs),
        vec![system_settings(
            "/Library/Application Support/GeminiCli/settings.json"
        )]
    );
}

#[test]
fn accepts_user_approval_modes_other_than_auto_edit() {
    let fs = MemoryFs::new();
    for mode in ["default", "plan"] {
        fs.set(
            &format!("{U}/settings.json"),
            &format!(r#"{{"general": {{"defaultApprovalMode": "{mode}"}}}}"#),
        );
        assert_eq!(inspect(&example(), &fs), vec![], "{mode}");
    }
}

#[test]
fn refuses_a_user_policy_that_allows_write_file_when_the_agent_relies_on_asking() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{U}/policies/dev.toml"),
        &allow_rule(Some("\"write_file\""), None),
    );
    assert_eq!(
        inspect(&relies_on_asking(), &fs),
        vec![on_agent(
            Diagnostic::error(
                "gemini-cli/policies",
                "~/.gemini/policies/dev.toml allows write_file, and policies rank above what Escadre writes, so reviewer may edit without asking",
            )
            .with_fix("remove that rule, or allow files.write in escadre.yaml"),
        )]
    );
    // Identical findings show once, and a `rule = [...]` array holds rules too.
    fs.set(
        &format!("{U}/policies/dev.toml"),
        &allow_rule(Some("\"write_file\""), None).repeat(2),
    );
    fs.set(
        &format!("{U}/policies/inline.toml"),
        "rule = [{ toolName = \"replace\", decision = \"allow\", priority = 100 }]\n",
    );
    assert_eq!(
        inspect(&relies_on_asking(), &fs),
        vec![
            policy_edits("~/.gemini/policies/dev.toml", "write_file", EDIT_FIX),
            policy_edits("~/.gemini/policies/inline.toml", "replace", EDIT_FIX),
        ]
    );
    fs.delete(&format!("{U}/policies/inline.toml"));
    // Allowing files.write in escadre.yaml leaves nothing for the rule to undo.
    assert_eq!(
        inspect(&relies_on_a_deny(), &fs),
        vec![system_settings("~/.gemini/policies/dev.toml")]
    );
}

#[test]
fn treats_a_missing_or_wildcard_tool_name_and_replace_as_allowing_edits() {
    let file = "~/.gemini/policies/dev.toml";
    for (tool_name, named) in [
        (None, "every tool"),
        (Some("\"*\""), "every tool"),
        (Some("\"replace\""), "replace"),
        (
            Some("[\"read_file\", \"replace\", \"write_file\"]"),
            "replace",
        ),
        (Some("[\"read_file\", \"*\"]"), "every tool"),
        (Some("\"*_file\""), "the tools a wildcard matches"),
    ] {
        let fs = MemoryFs::new();
        fs.set(
            &format!("{U}/policies/dev.toml"),
            &allow_rule(tool_name, None),
        );
        assert_eq!(
            inspect(&relies_on_asking(), &fs),
            vec![policy_edits(file, named, EDIT_FIX)],
            "{tool_name:?}"
        );
    }
}

#[test]
fn refuses_a_rule_on_every_tool_with_one_fix_when_the_agent_also_denies_a_tool() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{U}/policies/dev.toml"),
        &allow_rule(Some("\"*\""), None),
    );
    assert_eq!(
        inspect(&example(), &fs),
        vec![policy_edits(
            "~/.gemini/policies/dev.toml",
            "every tool",
            "remove that rule"
        )]
    );
    assert_eq!(
        inspect(&relies_on_a_deny(), &fs),
        vec![policy_tools(
            "~/.gemini/policies/dev.toml",
            "every tool",
            "github.merge_pull_request"
        )]
    );
}

#[test]
fn refuses_a_policy_that_allows_the_tools_of_a_server_the_agent_denies_a_tool_on() {
    let fs = MemoryFs::new();
    let agent = with_rights(
        reviewer(),
        &[files_write()],
        &[],
        &[
            mcp("github", "merge_pull_request"),
            mcp("github", "delete_branch"),
        ],
    );
    fs.set(
        &format!("{U}/policies/github.toml"),
        &allow_rule(Some("\"get_pull_request\""), Some("github")),
    );
    fs.set(
        &format!("{U}/policies/servers.toml"),
        &allow_rule(None, Some("*")),
    );
    assert_eq!(
        inspect(&agent, &fs),
        vec![
            policy_tools(
                "~/.gemini/policies/github.toml",
                "github's tools",
                "github.merge_pull_request, github.delete_branch"
            ),
            policy_tools(
                "~/.gemini/policies/servers.toml",
                "every MCP server's tools",
                "github.merge_pull_request, github.delete_branch"
            ),
        ]
    );
    // Without a deny, a rule on MCP servers can't undo anything Escadre wrote.
    assert_eq!(
        inspect(&relies_on_asking(), &fs),
        vec![
            system_settings("~/.gemini/policies/github.toml"),
            system_settings("~/.gemini/policies/servers.toml"),
        ]
    );
}

#[test]
fn ignores_policy_rules_that_cannot_undo_an_ask_or_a_deny() {
    let fs = MemoryFs::new();
    let rules = [
        allow_rule(Some("\"read_file\""), None),
        allow_rule(Some("\"write_file\""), Some("jira")),
        allow_rule(None, Some("jira")),
        "[[rule]]\ntoolName = \"run_shell_command\"\ncommandPrefix = \"git status\"\ndecision = \"allow\"\npriority = 100\n".into(),
        "[[rule]]\ntoolName = \"write_file\"\ndecision = \"ask_user\"\npriority = 100\n".into(),
        "[[rule]]\nmcpName = \"github\"\ndecision = \"deny\"\npriority = 500\n".into(),
    ];
    fs.set(&format!("{U}/policies/team.toml"), &rules.concat());
    fs.set(&format!("{U}/policies/notes.md"), &allow_rule(None, None));
    assert_eq!(
        inspect(&example(), &fs),
        vec![system_settings("~/.gemini/policies/team.toml")]
    );
}

#[test]
fn reads_admin_policies_and_the_admin_policy_paths_of_system_settings() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{ETC}/settings.json"),
        r#"{"adminPolicyPaths": ["/opt/policies", "~/team/edit.toml", "local-policies", 7, "/etc/gemini-cli/policies", ""]}"#,
    );
    let edits = allow_rule(Some("\"write_file\""), None);
    fs.set(&format!("{ETC}/policies/a.toml"), &edits);
    fs.set(&format!("{LIBRARY}/policies/b.toml"), &edits);
    fs.set("/sys-root/opt/policies/c.toml", &edits);
    fs.set("/home/me/team/edit.toml", &edits);
    fs.set(&format!("{W}/local-policies/d.toml"), &edits);
    // System paths are always read under the system root.
    fs.set("/opt/policies/real.toml", &edits);
    fs.set("/etc/gemini-cli/policies/real.toml", &edits);
    assert_eq!(
        inspect(&relies_on_asking(), &fs),
        vec![
            policy_edits("/etc/gemini-cli/policies/a.toml", "write_file", EDIT_FIX),
            policy_edits(
                "/Library/Application Support/GeminiCli/policies/b.toml",
                "write_file",
                EDIT_FIX
            ),
            policy_edits("/opt/policies/c.toml", "write_file", EDIT_FIX),
            policy_edits("~/team/edit.toml", "write_file", EDIT_FIX),
            policy_edits(
                "~/agents/reviewer/local-policies/d.toml",
                "write_file",
                EDIT_FIX
            ),
            system_settings("/etc/gemini-cli/settings.json"),
        ]
    );
}

#[test]
fn refuses_a_policy_file_that_does_not_parse_when_the_agent_relies_on_it() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{U}/policies/dev.toml"),
        "[[rule]]\ntoolName = \"read_file\"\n    = \"allow\"\n",
    );
    assert_eq!(
        inspect(&relies_on_asking(), &fs),
        vec![on_agent(
            Diagnostic::error(
                "gemini-cli/policies",
                "can't read ~/.gemini/policies/dev.toml: line 3, column 5, and a policy there could undo reviewer's rules",
            )
            .with_fix("fix that line, then rerun"),
        )]
    );
    assert_eq!(
        inspect(&relies_on_a_deny(), &fs),
        vec![policy_unreadable("~/.gemini/policies/dev.toml", 3, 5)]
    );
    // An agent that relies on neither doesn't need the policies read.
    assert_eq!(
        inspect(&relies_on_nothing(), &fs),
        vec![system_settings("~/.gemini/policies/dev.toml")]
    );
}

#[test]
fn refuses_policy_paths_in_user_or_system_settings_when_the_agent_relies_on_asking_or_a_deny() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{U}/settings.json"),
        r#"{"policyPaths": ["~/team-policies"]}"#,
    );
    fs.set(&format!("{ETC}/settings.json"), r#"{"policyPaths": []}"#);
    fs.set(
        &format!("{U}/policies/dev.toml"),
        &allow_rule(Some("\"write_file\""), None),
    );
    // Settings come before the policy files in the policies row, user settings first.
    assert_eq!(
        inspect(&relies_on_asking(), &fs),
        vec![
            sets_policy_paths("~/.gemini/settings.json"),
            sets_policy_paths("/etc/gemini-cli/settings.json"),
            policy_edits("~/.gemini/policies/dev.toml", "write_file", EDIT_FIX),
            system_settings("/etc/gemini-cli/settings.json"),
        ]
    );
    assert_eq!(
        inspect(&relies_on_a_deny(), &fs),
        vec![
            sets_policy_paths("~/.gemini/settings.json"),
            sets_policy_paths("/etc/gemini-cli/settings.json"),
            system_settings("/etc/gemini-cli/settings.json"),
            system_settings("~/.gemini/policies/dev.toml"),
        ]
    );
    assert_eq!(
        inspect(&relies_on_nothing(), &fs),
        vec![
            system_settings("/etc/gemini-cli/settings.json"),
            system_settings("~/.gemini/policies/dev.toml"),
        ]
    );
    // A system settings path that looks like a secret is named by its variable (DECISIONS 98 (f)).
    let hidden = format!("/opt/{SECRET_SERVER}/settings.json");
    fs.set(&hidden, r#"{"policyPaths": []}"#);
    let env = [("GEMINI_CLI_SYSTEM_SETTINGS_PATH", hidden.as_str())];
    let found = inspect_in(&relies_on_asking(), &fs, managed(&[]), &env);
    assert_eq!(
        found[1],
        on_agent(
            Diagnostic::error(
                "gemini-cli/policies",
                "the file GEMINI_CLI_SYSTEM_SETTINGS_PATH names sets policyPaths, and Escadre can't tell which policies Gemini CLI loads from there, so they could undo reviewer's rules (it looks like it holds a secret, so it isn't shown)",
            )
            .with_fix("remove policyPaths there, or move reviewer to a provider without it"),
        )
    );
    shows_no_token(&found);
}

#[test]
fn refuses_installed_extensions_when_the_agent_relies_on_asking_or_a_deny() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{U}/extensions/lint-pack/gemini-extension.json"),
        "{}",
    );
    fs.set(&format!("{U}/extensions/extension-enablement.json"), "{}");
    let expected = vec![on_agent(
        Diagnostic::error(
            "gemini-cli/extensions",
            "~/.gemini/extensions holds extensions (lint-pack), and their servers and policies can undo reviewer's rules in ways Escadre can't check",
        )
        .with_fix("uninstall them, or move reviewer to a provider without them"),
    )];
    assert_eq!(inspect(&relies_on_asking(), &fs), expected);
    assert_eq!(inspect(&relies_on_a_deny(), &fs), expected);
    assert_eq!(inspect(&relies_on_nothing(), &fs), vec![]);
    fs.set_symlink(&format!("{U}/extensions/docs-pack"), "/opt/docs-pack");
    assert_eq!(
        inspect(&example(), &fs),
        vec![extensions("docs-pack, lint-pack")]
    );
}

#[test]
fn warns_about_other_servers_your_user_settings_load_in_file_order() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{U}/settings.json"),
        r#"{"mcpServers": {"jira": {"command": "jira-mcp"}, "docs": {"httpUrl": "https://mcp.example.com/mcp"}}}"#,
    );
    let expected = vec![on_agent(
        Diagnostic::warning(
            "gemini-cli/user-tools",
            "your user settings also load MCP servers: jira, docs",
        )
        .with_fix("remove them from ~/.gemini/settings.json, or add them to escadre.yaml"),
    )];
    assert_eq!(inspect(&example(), &fs), expected);
    assert_eq!(inspect(&relies_on_nothing(), &fs), expected);
}

#[test]
fn warns_that_system_settings_apply_to_every_agent_on_this_machine() {
    let fs = MemoryFs::new();
    fs.set(&format!("{ETC}/settings.json"), "{}\n");
    assert_eq!(
        inspect(&relies_on_nothing(), &fs),
        vec![on_agent(
            Diagnostic::warning(
                "gemini-cli/system-settings",
                "/etc/gemini-cli/settings.json applies to every agent on this machine",
            )
            .with_fix("review it with whoever manages this machine"),
        )]
    );
    fs.set(
        &format!("{LIBRARY}/policies/z.toml"),
        "[[rule]]\ntoolName = \"glob\"\ndecision = \"allow\"\npriority = 1\n",
    );
    fs.set(
        &format!("{U}/policies/a.toml"),
        "[[rule]]\ntoolName = \"glob\"\ndecision = \"allow\"\npriority = 1\n",
    );
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            system_settings("/etc/gemini-cli/settings.json"),
            system_settings("~/.gemini/policies/a.toml"),
            system_settings("/Library/Application Support/GeminiCli/policies/z.toml"),
        ]
    );
}

#[test]
fn warns_when_your_user_gemini_md_adds_instructions() {
    let fs = MemoryFs::new();
    fs.set(&format!("{U}/GEMINI.md"), " \n\n");
    assert_eq!(inspect(&example(), &fs), vec![]);
    fs.set(&format!("{U}/GEMINI.md"), "Always answer in French.\n");
    assert_eq!(
        inspect(&example(), &fs),
        vec![on_agent(
            Diagnostic::warning(
                "gemini-cli/user-instructions",
                "~/.gemini/GEMINI.md adds instructions to every agent on this machine",
            )
            .with_fix("empty it, or move its content into a role file"),
        )]
    );
}

#[test]
fn warns_about_each_ancestor_that_holds_gemini_md_nearest_first() {
    let fs = MemoryFs::new();
    fs.set(&format!("{W}/GEMINI.md"), GEMINI_MD);
    fs.set("/home/me/agents/GEMINI.md", "");
    fs.set("/GEMINI.md", "Be brief.\n");
    fs.set_dir("/home/GEMINI.md");
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            on_agent(
                Diagnostic::warning(
                    "gemini-cli/parent-instructions",
                    "~/agents/GEMINI.md also gives reviewer instructions",
                )
                .with_fix("move it, or move reviewer's workspace out of ~/agents"),
            ),
            parent_instructions("/"),
        ]
    );
}

#[test]
fn reads_every_ancestor_whether_or_not_the_workspace_is_inside_a_repository() {
    let expected = vec![parent_instructions("~/agents"), parent_instructions("~")];
    // Without a repository, the ancestors up to its root are empty, and gemini-cli still reads
    // every ancestor.
    let fs = MemoryFs::new();
    fs.set("/home/me/agents/GEMINI.md", "Team rules.\n");
    fs.set("/home/me/GEMINI.md", "My rules.\n");
    assert_eq!(inspect(&example(), &fs), expected);
    // Inside a repository rooted at ~/agents, ~/GEMINI.md is above the root and still reported.
    fs.set_dir("/home/me/agents/.git");
    assert_eq!(inspect(&example(), &fs), expected);
    // A workspace that is its own repository root.
    fs.set(
        &format!("{W}/.git"),
        "gitdir: /home/me/src/.git/worktrees/reviewer\n",
    );
    assert_eq!(inspect(&example(), &fs), expected);
}

#[test]
fn checks_instruction_file_names_exactly_on_a_case_insensitive_disk() {
    let fs = MemoryFs::case_insensitive();
    fs.set("/home/me/agents/Gemini.md", "Team rules.\n");
    fs.set(&format!("{U}/Gemini.md"), "Always answer in French.\n");
    // `exists` would find both under Gemini CLI's name.
    assert_eq!(fs.exists("/home/me/agents/GEMINI.md"), Ok(true));
    assert_eq!(fs.exists(&format!("{U}/GEMINI.md")), Ok(true));
    assert_eq!(inspect(&example(), &fs), vec![]);
    fs.set("/home/me/GEMINI.md", "My rules.\n");
    assert_eq!(inspect(&example(), &fs), vec![parent_instructions("~")]);
}

#[test]
fn warns_about_skills_escadre_yaml_does_not_describe_in_each_skills_directory() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{W}/.agents/skills/code-review/SKILL.md"),
        SKILL_MD,
    );
    fs.set(&format!("{W}/.agents/skills/triage/SKILL.md"), SKILL_MD);
    fs.set(&format!("{W}/.agents/skills/README.md"), "notes\n");
    fs.set(&format!("{W}/.gemini/skills/lint/SKILL.md"), SKILL_MD);
    fs.set(&format!("{W}/.gemini/settings.json"), &settings("default"));
    fs.set(&format!("{U}/skills/release/SKILL.md"), SKILL_MD);
    fs.set_symlink(
        "/home/me/.agents/skills/code-review",
        "/opt/skills/code-review",
    );
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            other_skills(".agents/skills in reviewer's workspace", "triage"),
            on_agent(
                Diagnostic::warning(
                    "gemini-cli/other-skills",
                    ".gemini/skills in reviewer's workspace adds skills escadre.yaml doesn't describe: lint",
                )
                .with_fix("remove them, or add them to escadre.yaml"),
            ),
            other_skills("~/.gemini/skills", "release"),
            other_skills("~/.agents/skills", "code-review"),
        ]
    );
}

#[test]
fn never_reports_the_files_of_a_provider_it_takes_over_from() {
    // A switch from codex: its files are still in W and in state, and gemini-cli isn't applied.
    let fs = MemoryFs::new();
    fs.set(&format!("{W}/AGENTS.md"), GEMINI_MD);
    fs.set(&format!("{W}/.codex/config.toml"), "model = \"o3\"\n");
    fs.set(
        &format!("{W}/.agents/skills/code-review/SKILL.md"),
        SKILL_MD,
    );
    fs.set(&format!("{W}/.agents/skills/triage/SKILL.md"), SKILL_MD);
    let agents_md = format!("file:{W}/AGENTS.md");
    let config = format!("file:{W}/.codex/config.toml");
    let code_review = format!("file:{W}/.agents/skills/code-review/SKILL.md");
    let triage = format!("file:{W}/.agents/skills/triage/SKILL.md");
    assert_eq!(
        inspect_in(
            &example(),
            &fs,
            not_managed(&[&agents_md, &config, &code_review, &triage]),
            &[]
        ),
        vec![untrusted()]
    );
    // The same skill folder without a record is someone else's.
    assert_eq!(
        inspect_in(
            &example(),
            &fs,
            not_managed(&[&agents_md, &config, &code_review]),
            &[]
        ),
        vec![
            other_skills(".agents/skills in reviewer's workspace", "triage"),
            untrusted()
        ]
    );
}

#[test]
fn skips_a_settings_file_that_does_not_parse_with_its_line_and_column() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{U}/settings.json"),
        "{\n  \"general\": {\n    \"defaultApprovalMode\": auto_edit\n  }\n}\n",
    );
    assert_eq!(
        inspect(&example(), &fs),
        vec![on_agent(
            Diagnostic::warning(
                "gemini-cli/unreadable",
                "can't read ~/.gemini/settings.json: line 3, column 28, so Escadre skipped its checks",
            )
            .with_fix("fix that line, then rerun"),
        )]
    );
    fs.set(
        &format!("{ETC}/settings.json"),
        "{\"mcpServers\": {\"github\": }}",
    );
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            unreadable("~/.gemini/settings.json", 3, 28),
            unreadable("/etc/gemini-cli/settings.json", 1, 27),
            system_settings("/etc/gemini-cli/settings.json"),
        ]
    );
}

#[test]
fn reads_settings_with_comments_and_trailing_commas() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{U}/settings.json"),
        "// Mine.\n{\n  \"general\": {\n    \"defaultApprovalMode\": \"auto_edit\", // faster\n  },\n}\n",
    );
    assert_eq!(
        inspect(&example(), &fs),
        vec![approval_mode("~/.gemini/settings.json")]
    );
    fs.set(&format!("{U}/settings.json"), "\n");
    assert_eq!(inspect(&example(), &fs), vec![]);
}

#[test]
fn has_nothing_to_inspect_without_a_workspace() {
    let fs = MemoryFs::new();
    fs.set(&format!("{U}/GEMINI.md"), "Always answer in French.\n");
    let agent = AgentSpec {
        workspace: None,
        ..example()
    };
    assert_eq!(inspect_in(&agent, &fs, None, &[]), vec![]);
}

#[test]
fn reads_a_workspace_in_your_home_as_the_agent_s_own_files_once() {
    // In ~, the workspace settings are ~/.gemini/settings.json and the skill folders are yours.
    let agent = AgentSpec {
        workspace: Some(HOME.into()),
        ..example()
    };
    let fs = MemoryFs::new();
    let resources = GeminiCli.render(&agent, &host()).expect("renders");
    for resource in &resources {
        fs.set(resource.id.trim_start_matches("file:"), &resource.content);
    }
    fs.set("/home/me/.gemini/skills/lint/SKILL.md", SKILL_MD);
    let ids: Vec<&str> = resources.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(
        inspect_in(&agent, &fs, managed(&ids), &[]),
        vec![other_skills(
            ".gemini/skills in reviewer's workspace",
            "lint"
        )]
    );
}

#[test]
fn reads_workspace_policies_in_case_gemini_cli_loads_them_again() {
    // Gemini CLI 0.67.0 ignores them (issue #18186), so they can only add errors here.
    let fs = MemoryFs::new();
    let dir = format!("{W}/.gemini/policies");
    fs.set(
        &format!("{U}/policies/all.toml"),
        &allow_rule(Some("\"*\""), None),
    );
    fs.set(
        &format!("{dir}/edits.toml"),
        &allow_rule(Some("\"write_file\""), None),
    );
    fs.set(
        &format!("{dir}/github.toml"),
        &allow_rule(None, Some("github")),
    );
    fs.set(
        &format!("{dir}/notes.toml"),
        &allow_rule(Some("\"glob\""), None),
    );
    let file = |name: &str| format!("~/agents/reviewer/.gemini/policies/{name}");
    assert_eq!(
        inspect(&relies_on_asking(), &fs),
        vec![
            policy_edits("~/.gemini/policies/all.toml", "every tool", EDIT_FIX),
            policy_edits(&file("edits.toml"), "write_file", EDIT_FIX),
        ]
    );
    assert_eq!(
        inspect(&relies_on_a_deny(), &fs),
        vec![
            policy_tools(
                "~/.gemini/policies/all.toml",
                "every tool",
                "github.merge_pull_request"
            ),
            policy_tools(
                &file("github.toml"),
                "github's tools",
                "github.merge_pull_request"
            ),
        ]
    );
    // They apply to this workspace only, so they never get system-settings.
    assert_eq!(
        inspect(&relies_on_nothing(), &fs),
        vec![system_settings("~/.gemini/policies/all.toml")]
    );
    // A file that doesn't parse could hold such a rule.
    fs.set(
        &format!("{dir}/edits.toml"),
        "[[rule]]\ntoolName = \"read_file\"\n    = \"allow\"\n",
    );
    assert_eq!(
        inspect(&relies_on_asking(), &fs),
        vec![
            policy_edits("~/.gemini/policies/all.toml", "every tool", EDIT_FIX),
            policy_unreadable(&file("edits.toml"), 3, 5),
        ]
    );
    // One it can't read is a row for an agent that relies on it, and never read for one that
    // relies on neither.
    fs.set_symlink(&format!("{dir}/loop.toml"), "loop.toml");
    assert_eq!(
        inspect(&relies_on_asking(), &fs),
        vec![
            policy_edits("~/.gemini/policies/all.toml", "every tool", EDIT_FIX),
            policy_unreadable(&file("edits.toml"), 3, 5),
            policy_cant_read(&file("loop.toml")),
        ]
    );
    assert_eq!(
        inspect(&relies_on_nothing(), &fs),
        vec![system_settings("~/.gemini/policies/all.toml")]
    );
}

/// A server name `kit::import::looks_secret` flags that is also a valid tool name.
const SECRET_TOOL: &str = "sk-testtoken9x4z";
/// One that isn't a tool name.
const SECRET_SERVER: &str = "ghp_testtoken0123456789";

/// Asserts that no message or fix of `found` holds `testtoken`.
fn shows_no_token(found: &[Diagnostic]) {
    for diagnostic in found {
        let text = format!("{} {:?}", diagnostic.message, diagnostic.fix);
        assert!(!text.contains("testtoken"), "{text}");
    }
}

#[test]
fn never_quotes_a_server_name_or_mcp_name_that_looks_like_a_secret() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{U}/settings.json"),
        &format!(
            r#"{{"mcpServers": {{"jira": {{"command": "jira-mcp"}}, "{SECRET_SERVER}": {{"command": "x"}}, "{SECRET_TOOL}": {{"command": "y"}}}}}}"#
        ),
    );
    fs.set(
        &format!("{U}/policies/servers.toml"),
        &allow_rule(None, Some(SECRET_TOOL)),
    );
    let agent = with_rights(
        reviewer(),
        &[files_write()],
        &[],
        &[mcp(SECRET_TOOL, "merge_pull_request")],
    );
    let found = inspect(&agent, &fs);
    assert_eq!(
        found,
        vec![
            on_agent(
                Diagnostic::error(
                    "gemini-cli/tool-defined-twice",
                    "~/.gemini/settings.json also defines a server reviewer restricts, and Escadre can't tell how gemini-cli combines it with reviewer's, so reviewer's rules on that server may not hold (it looks like it holds a secret, so it isn't shown)",
                )
                .with_fix("remove or rename that server in ~/.gemini/settings.json"),
            ),
            on_agent(
                Diagnostic::error(
                    "gemini-cli/policies",
                    "~/.gemini/policies/servers.toml allows a server's tools, and policies rank above what Escadre writes, so reviewer may use the tools it denies on that server (it looks like it holds a secret, so it isn't shown)",
                )
                .with_fix("remove that rule"),
            ),
            on_agent(
                Diagnostic::warning(
                    "gemini-cli/user-tools",
                    "your user settings also load MCP servers: jira (it looks like it holds a secret, so it isn't shown)",
                )
                .with_fix("remove them from ~/.gemini/settings.json, or add them to escadre.yaml"),
            ),
        ]
    );
    shows_no_token(&found);
    // With only a server it can't show, the row names none.
    fs.set(
        &format!("{U}/settings.json"),
        &format!(r#"{{"mcpServers": {{"{SECRET_SERVER}": {{"command": "x"}}}}}}"#),
    );
    let found = inspect(&relies_on_nothing(), &fs);
    assert_eq!(
        found,
        vec![
            on_agent(
                Diagnostic::warning(
                    "gemini-cli/user-tools",
                    "your user settings also load MCP servers (it looks like it holds a secret, so it isn't shown)",
                )
                .with_fix("remove them from ~/.gemini/settings.json, or add them to escadre.yaml"),
            ),
            system_settings("~/.gemini/policies/servers.toml"),
        ]
    );
    shows_no_token(&found);
}

#[test]
fn never_names_an_admin_policy_path_that_looks_like_a_secret() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{ETC}/settings.json"),
        &format!(
            r#"{{"adminPolicyPaths": ["/opt/{SECRET_SERVER}/policies", "/opt/policies/{SECRET_SERVER}.toml"]}}"#
        ),
    );
    fs.set(
        &format!("/sys-root/opt/{SECRET_SERVER}/policies/a.toml"),
        &allow_rule(Some("\"write_file\""), None),
    );
    fs.set(
        &format!("/sys-root/opt/policies/{SECRET_SERVER}.toml"),
        &allow_rule(Some("\"glob\""), None),
    );
    // Identical rows show once.
    fs.set(
        &format!("/sys-root/opt/{SECRET_SERVER}/policies/b.toml"),
        &allow_rule(Some("\"glob\""), None),
    );
    let hidden = "a policy file from the adminPolicyPaths of /etc/gemini-cli/settings.json";
    let found = inspect(&relies_on_asking(), &fs);
    assert_eq!(
        found,
        vec![
            on_agent(
                Diagnostic::error(
                    "gemini-cli/policies",
                    format!("{hidden} allows write_file, and policies rank above what Escadre writes, so reviewer may edit without asking (it looks like it holds a secret, so it isn't shown)"),
                )
                .with_fix(EDIT_FIX),
            ),
            system_settings("/etc/gemini-cli/settings.json"),
            on_agent(
                Diagnostic::warning(
                    "gemini-cli/system-settings",
                    format!("{hidden} applies to every agent on this machine (it looks like it holds a secret, so it isn't shown)"),
                )
                .with_fix("review it with whoever manages this machine"),
            ),
        ]
    );
    shows_no_token(&found);
    // A file there that doesn't parse is named the same way.
    fs.set(
        &format!("/sys-root/opt/{SECRET_SERVER}/policies/a.toml"),
        "[[rule]]\ntoolName = \"read_file\"\n    = \"allow\"\n",
    );
    let found = inspect(&relies_on_asking(), &fs);
    assert_eq!(
        found[0],
        on_agent(
            Diagnostic::error(
                "gemini-cli/policies",
                format!("can't read {hidden}: line 3, column 5, and a policy there could undo reviewer's rules (it looks like it holds a secret, so it isn't shown)"),
            )
            .with_fix("fix that line, then rerun"),
        )
    );
    shows_no_token(&found);
}

#[test]
fn inspects_through_a_file_system_that_refuses_writes() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{U}/settings.json"),
        &format!(
            r#"{{"general": {{"defaultApprovalMode": "auto_edit"}}, "mcpServers": {{"jira": {{"command": "jira-mcp"}}, "github": {GITHUB_SERVER}}}}}"#
        ),
    );
    fs.set(
        &format!("{ETC}/settings.json"),
        r#"{"adminPolicyPaths": ["/opt/policies"]}"#,
    );
    let edits = allow_rule(Some("\"write_file\""), None);
    fs.set("/sys-root/opt/policies/c.toml", &edits);
    fs.set(&format!("{W}/.gemini/policies/w.toml"), &edits);
    fs.set(
        &format!("{U}/extensions/lint-pack/gemini-extension.json"),
        "{}",
    );
    fs.set(&format!("{U}/GEMINI.md"), "Always answer in French.\n");
    fs.set("/home/me/agents/GEMINI.md", "Team rules.\n");
    fs.set(&format!("{U}/skills/release/SKILL.md"), SKILL_MD);
    let before = fs.files();
    let expected = inspect_in(&example(), &fs, None, &[]);
    let codes: Vec<&str> = expected.iter().map(|d| d.code.as_str()).collect();
    assert_eq!(
        codes,
        [
            "gemini-cli/tool-defined-twice",
            "gemini-cli/user-approval-mode",
            "gemini-cli/policies",
            "gemini-cli/policies",
            "gemini-cli/extensions",
            "gemini-cli/user-tools",
            "gemini-cli/system-settings",
            "gemini-cli/user-instructions",
            "gemini-cli/parent-instructions",
            "gemini-cli/other-skills",
            "gemini-cli/experimental",
        ]
    );
    // The core hands inspect a file system that refuses writes; every reader works through it.
    let read_only = ReadOnlyFs::new(&fs, "gemini-cli", "inspecting");
    let ctx = context(&fs, None, &[]);
    let through = ctx.with_fs(&read_only);
    assert_eq!(
        GeminiCli
            .inspect(&example(), &through)
            .expect("inspect reads the fixture"),
        expected
    );
    let refused = through
        .fs
        .write(&format!("{W}/GEMINI.md"), "changed\n")
        .expect_err("the file system refuses writes");
    assert_eq!(
        refused.to_string(),
        "gemini-cli tried to write while inspecting"
    );
    assert_eq!(fs.ops(), Vec::<String>::new());
    assert_eq!(fs.files(), before);
}

#[test]
fn counts_a_partial_wildcard_tool_name_as_the_tools_it_matches() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{U}/policies/dev.toml"),
        &allow_rule(Some("\"write_*\""), None),
    );
    let file = "~/.gemini/policies/dev.toml";
    assert_eq!(
        inspect(&relies_on_asking(), &fs),
        vec![policy_edits(file, "the tools a wildcard matches", EDIT_FIX)]
    );
    assert_eq!(
        inspect(&relies_on_a_deny(), &fs),
        vec![policy_tools(
            file,
            "the tools a wildcard matches",
            "github.merge_pull_request"
        )]
    );
}

#[test]
fn counts_a_wildcard_in_a_tool_name_array_as_the_tools_it_matches() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{U}/policies/dev.toml"),
        &allow_rule(Some("[\"read_file\", \"*_file\"]"), None),
    );
    assert_eq!(
        inspect(&relies_on_asking(), &fs),
        vec![policy_edits(
            "~/.gemini/policies/dev.toml",
            "the tools a wildcard matches",
            EDIT_FIX
        )]
    );
}

#[test]
fn counts_an_mcp_tool_name_as_mcp_tools_by_their_names() {
    let fs = MemoryFs::new();
    let file = "~/.gemini/policies/dev.toml";
    fs.set(
        &format!("{U}/policies/dev.toml"),
        &allow_rule(Some("\"mcp_github_merge_pull_request\""), None),
    );
    assert_eq!(
        inspect(&relies_on_a_deny(), &fs),
        vec![policy_tools(
            file,
            "MCP tools by their mcp_ names",
            "github.merge_pull_request"
        )]
    );
    // Without a deny it can't undo anything Escadre wrote.
    assert_eq!(
        inspect(&relies_on_asking(), &fs),
        vec![system_settings(file)]
    );
    // Next to an edit tool, the rule undoes both.
    fs.set(
        &format!("{U}/policies/dev.toml"),
        &allow_rule(
            Some("[\"write_file\", \"mcp_github_merge_pull_request\"]"),
            None,
        ),
    );
    assert_eq!(
        inspect(&example(), &fs),
        vec![
            policy_edits(file, "write_file", EDIT_FIX),
            policy_tools(
                file,
                "MCP tools by their mcp_ names",
                "github.merge_pull_request"
            ),
        ]
    );
}

#[test]
fn counts_an_mcp_tool_name_wildcard_as_mcp_tools_by_their_names() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{U}/policies/dev.toml"),
        &allow_rule(Some("\"mcp_github_*\""), None),
    );
    // Not every tool: it names MCP tools only.
    assert_eq!(
        inspect(&example(), &fs),
        vec![policy_tools(
            "~/.gemini/policies/dev.toml",
            "MCP tools by their mcp_ names",
            "github.merge_pull_request"
        )]
    );
}

#[test]
fn reads_the_policy_paths_of_user_and_system_settings() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{U}/settings.json"),
        r#"{"policyPaths": ["~/team/policies", "local"], "adminPolicyPaths": ["/opt/ignored"]}"#,
    );
    fs.set(
        &format!("{ETC}/settings.json"),
        r#"{"policyPaths": ["/opt/p"], "adminPolicyPaths": ["/opt/a"]}"#,
    );
    let edits = allow_rule(Some("\"write_file\""), None);
    fs.set("/home/me/team/policies/t.toml", &edits);
    fs.set(&format!("{W}/local/l.toml"), &edits);
    fs.set("/sys-root/opt/p/p.toml", &edits);
    fs.set("/sys-root/opt/a/a.toml", &edits);
    // adminPolicyPaths counts in system settings only.
    fs.set("/sys-root/opt/ignored/i.toml", &edits);
    fs.set(&format!("{W}/.gemini/policies/w.toml"), &edits);
    // An agent that relies on asking gets one row per settings file that sets policyPaths,
    // never a second one for each file it lists (DECISIONS 98 (b) with plan Decision 69).
    assert_eq!(
        inspect(&relies_on_asking(), &fs),
        vec![
            sets_policy_paths("~/.gemini/settings.json"),
            sets_policy_paths("/etc/gemini-cli/settings.json"),
            policy_edits("/opt/a/a.toml", "write_file", EDIT_FIX),
            policy_edits(
                "~/agents/reviewer/.gemini/policies/w.toml",
                "write_file",
                EDIT_FIX
            ),
            system_settings("/etc/gemini-cli/settings.json"),
        ]
    );
    // One that relies on neither still hears of each file they list, in order.
    assert_eq!(
        inspect(&relies_on_nothing(), &fs),
        vec![
            system_settings("/etc/gemini-cli/settings.json"),
            system_settings("/opt/a/a.toml"),
            system_settings("~/team/policies/t.toml"),
            system_settings("~/agents/reviewer/local/l.toml"),
            system_settings("/opt/p/p.toml"),
        ]
    );
    // An entry that looks like a secret is named by the settings file that lists it.
    fs.set(
        &format!("{U}/settings.json"),
        &format!(r#"{{"policyPaths": ["/opt/{SECRET_SERVER}"]}}"#),
    );
    fs.set(&format!("/sys-root/opt/{SECRET_SERVER}/s.toml"), &edits);
    let found = inspect(&relies_on_nothing(), &fs);
    assert_eq!(
        found[2],
        on_agent(
            Diagnostic::warning(
                "gemini-cli/system-settings",
                "a policy file from the policyPaths of ~/.gemini/settings.json applies to every agent on this machine (it looks like it holds a secret, so it isn't shown)",
            )
            .with_fix("review it with whoever manages this machine"),
        )
    );
    shows_no_token(&found);
    let found = inspect(&relies_on_asking(), &fs);
    assert_eq!(found[0], sets_policy_paths("~/.gemini/settings.json"));
    shows_no_token(&found);
}

#[test]
fn reads_a_tilde_in_policy_paths_against_your_home_and_the_workspace() {
    // Gemini CLI may not expand ~ there, so the entry is read both ways.
    let fs = MemoryFs::new();
    fs.set(
        &format!("{ETC}/settings.json"),
        r#"{"adminPolicyPaths": ["~/team"]}"#,
    );
    let edits = allow_rule(Some("\"write_file\""), None);
    fs.set("/home/me/team/a.toml", &edits);
    fs.set(&format!("{W}/~/team/b.toml"), &edits);
    assert_eq!(
        inspect(&relies_on_asking(), &fs),
        vec![
            policy_edits("~/team/a.toml", "write_file", EDIT_FIX),
            policy_edits("~/agents/reviewer/~/team/b.toml", "write_file", EDIT_FIX),
            system_settings("/etc/gemini-cli/settings.json"),
        ]
    );
}

#[test]
fn refuses_a_policy_file_it_cannot_read_when_the_agent_relies_on_it() {
    let fs = MemoryFs::new();
    fs.set_symlink(&format!("{U}/policies/loop.toml"), "loop.toml");
    assert_eq!(
        inspect(&relies_on_asking(), &fs),
        vec![on_agent(
            Diagnostic::error(
                "gemini-cli/policies",
                "can't read ~/.gemini/policies/loop.toml, and a policy there could undo reviewer's rules",
            )
            .with_fix("make it readable, then rerun escadre plan"),
        )]
    );
    // An agent that relies on neither only hears that it applies to every agent.
    assert_eq!(
        inspect(&relies_on_nothing(), &fs),
        vec![system_settings("~/.gemini/policies/loop.toml")]
    );
}

#[test]
fn never_names_a_system_settings_path_that_looks_like_a_secret() {
    let fs = MemoryFs::new();
    let path = format!("/opt/{SECRET_SERVER}/settings.json");
    fs.set(
        &path,
        &format!(
            r#"{{"general": {{"defaultApprovalMode": "auto_edit"}}, "mcpServers": {{"github": {GITHUB_SERVER}}}}}"#
        ),
    );
    let env = [("GEMINI_CLI_SYSTEM_SETTINGS_PATH", path.as_str())];
    let label = "the file GEMINI_CLI_SYSTEM_SETTINGS_PATH names";
    let found = inspect_in(&example(), &fs, managed(&[]), &env);
    assert_eq!(
        found,
        vec![
            on_agent(
                Diagnostic::error(
                    "gemini-cli/tool-defined-twice",
                    format!("{label} also defines github, and Escadre can't tell how gemini-cli combines it with reviewer's, so its rules on github may not hold (it looks like it holds a secret, so it isn't shown)"),
                )
                .with_fix(format!("remove or rename github in {label}")),
            ),
            on_agent(
                Diagnostic::error(
                    "gemini-cli/user-approval-mode",
                    format!("{label} approves edits without asking (general.defaultApprovalMode \"auto_edit\"), which applies wherever Gemini CLI doesn't load reviewer's workspace settings (it looks like it holds a secret, so it isn't shown)"),
                )
                .with_fix("remove it there; Escadre sets the mode for each agent"),
            ),
            on_agent(
                Diagnostic::warning(
                    "gemini-cli/system-settings",
                    format!("{label} applies to every agent on this machine (it looks like it holds a secret, so it isn't shown)"),
                )
                .with_fix("review it with whoever manages this machine"),
            ),
        ]
    );
    shows_no_token(&found);
    // A row that hides a server name too says so once.
    fs.set(
        &path,
        &format!(r#"{{"mcpServers": {{"{SECRET_TOOL}": {{"command": "x"}}}}}}"#),
    );
    let denies = with_rights(
        reviewer(),
        &[files_write()],
        &[],
        &[mcp(SECRET_TOOL, "merge_pull_request")],
    );
    let found = inspect_in(&denies, &fs, managed(&[]), &env);
    assert_eq!(
        found[0].message,
        format!(
            "{label} also defines a server reviewer restricts, and Escadre can't tell how gemini-cli combines it with reviewer's, so reviewer's rules on that server may not hold (it looks like it holds a secret, so it isn't shown)"
        )
    );
    shows_no_token(&found);
    fs.set(&path, "{\"mcpServers\": }");
    let found = inspect_in(&example(), &fs, managed(&[]), &env);
    assert_eq!(
        found[0],
        on_agent(
            Diagnostic::warning(
                "gemini-cli/unreadable",
                format!("can't read {label}: line 1, column 16, so Escadre skipped its checks (it looks like it holds a secret, so it isn't shown)"),
            )
            .with_fix("fix that line, then rerun"),
        )
    );
    shows_no_token(&found);
}

/// `MemoryFs`, except that listing `dir` fails with an error that quotes it, as a real one does.
struct Unlistable<'a> {
    fs: &'a MemoryFs,
    dir: String,
}

impl FileSystem for Unlistable<'_> {
    fn read(&self, path: &str) -> escadre_provider::Result<Option<String>> {
        self.fs.read(path)
    }
    fn write(&self, path: &str, content: &str) -> escadre_provider::Result<()> {
        self.fs.write(path, content)
    }
    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> escadre_provider::Result<()> {
        self.fs.remove(path, prune_up_to)
    }
    fn exists(&self, path: &str) -> escadre_provider::Result<bool> {
        self.fs.exists(path)
    }
    fn list_dir(&self, path: &str) -> escadre_provider::Result<Option<Vec<String>>> {
        match path == self.dir {
            true => Err(escadre_provider::Error::Message(format!(
                "permission denied: {path}"
            ))),
            false => self.fs.list_dir(path),
        }
    }
    fn entries(
        &self,
        path: &str,
    ) -> escadre_provider::Result<Option<Vec<escadre_provider::DirEntry>>> {
        match path == self.dir {
            true => Err(escadre_provider::Error::Message(format!(
                "permission denied: {path}"
            ))),
            false => self.fs.entries(path),
        }
    }
}

#[test]
fn refuses_a_policy_directory_it_cannot_list_and_never_shows_a_hidden_one() {
    // DECISIONS 98 (d), (f): a listing that fails is a row like an unreadable file, under the
    // label of the settings file that names it when its path looks like a secret.
    let fs = MemoryFs::new();
    fs.set(
        &format!("{U}/settings.json"),
        &format!(r#"{{"policyPaths": ["/opt/{SECRET_SERVER}"]}}"#),
    );
    fs.set(
        &format!("{ETC}/settings.json"),
        r#"{"adminPolicyPaths": ["/opt/team"]}"#,
    );
    let run = |agent: &AgentSpec, dir: &str| {
        let unlistable = Unlistable {
            fs: &fs,
            dir: dir.to_string(),
        };
        let ctx = context(&fs, managed(&[]), &[]);
        GeminiCli
            .inspect(agent, &ctx.with_fs(&unlistable))
            .expect("a listing that fails is a row, never an error")
    };
    let found = run(&relies_on_asking(), "/sys-root/opt/team");
    assert!(found.contains(&policy_cant_read("/opt/team")), "{found:?}");
    let hidden = format!("/sys-root/opt/{SECRET_SERVER}");
    let found = run(&relies_on_nothing(), &hidden);
    assert!(
        found.contains(&on_agent(
            Diagnostic::warning(
                "gemini-cli/system-settings",
                "a policy file from the policyPaths of ~/.gemini/settings.json applies to every agent on this machine (it looks like it holds a secret, so it isn't shown)",
            )
            .with_fix("review it with whoever manages this machine"),
        )),
        "{found:?}"
    );
    shows_no_token(&found);
    assert!(!format!("{found:?}").contains("permission denied"));
}
