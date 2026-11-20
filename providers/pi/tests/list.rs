//! What `import` lists for `pi` (M8 spec §7.9, M7 spec §7.2 to §7.4): only the `--path`
//! directories that hold `AGENTS.md` or `.pi/`, the workspace Escadre wrote for §7.3 turned back
//! into its agent, and a fixture per row of §7.9's table.

mod common;

use common::*;
use escadre_pi::Pi;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, Diagnostic, DirEntry, Error, FileSystem, ImportedAgent, ImportedRights, ListContext,
    Provider, ReadOnlyFs, Result, Unsupported,
};

const LEAVE_OUT: &str = "leave this agent out of Escadre for now";
const REMOVE: &str = "remove them, then rerun escadre import";
const RUNS: &str = r#"{"defaultTools": ["+bash", "+edit", "+write"]}"#;

fn list(fs: &MemoryFs, paths: &[&str]) -> Vec<ImportedAgent> {
    let read_only = ReadOnlyFs::new(fs, "pi", "listing");
    let before = fs.ops();
    let agents = Pi
        .list(&ListContext {
            host: ctx(&read_only),
            paths: paths.iter().map(|p| p.to_string()).collect(),
        })
        .unwrap();
    assert_eq!(fs.ops(), before, "list never writes");
    agents
}

fn id(label: &str) -> String {
    format!("file:{W}/{label}")
}

fn strings(texts: &[&str]) -> Vec<String> {
    texts.iter().map(|t| t.to_string()).collect()
}

/// The files Escadre writes for `agent`, on a fresh file system.
fn applied(agent: &AgentSpec) -> MemoryFs {
    let fs = MemoryFs::new();
    for resource in Pi.render(agent, &host()).unwrap() {
        Pi.write(&resource, &ctx(&fs)).unwrap();
    }
    fs
}

/// The one agent listed at `W`, which holds `AGENTS.md` and `files` (label, content).
fn listed(files: &[(&str, &str)]) -> ImportedAgent {
    let fs = MemoryFs::new();
    fs.set(&format!("{W}/AGENTS.md"), AGENTS_MD);
    for (label, content) in files {
        fs.set(&format!("{W}/{label}"), content);
    }
    let mut agents = list(&fs, &[W]);
    assert_eq!(agents.len(), 1);
    agents.remove(0)
}

fn rows(files: &[(&str, &str)]) -> Vec<Unsupported> {
    listed(files).unsupported
}

/// `import/literal-value` for a value at `path` that stays as text.
fn stays_text(path: &str) -> Diagnostic {
    Diagnostic::warning(
        "import/literal-value",
        format!("{path} stays as text in escadre.yaml"),
    )
    .with_fix("make it a variable if it's a secret")
}

fn row(label: &str, message: &str, fix: &str) -> Unsupported {
    Unsupported::new(label, message).with_fix(fix)
}

/// `.pi/mcp.json` holding `servers`, the members of `mcpServers`.
fn servers(servers: &str) -> String {
    format!(r#"{{"mcpServers": {{{servers}}}}}"#)
}

#[test]
fn turns_the_workspace_escadre_wrote_for_section_7_3_back_into_its_agent() {
    let fs = applied(&example());
    assert_eq!(
        list(&fs, &[W]),
        [ImportedAgent {
            name: "reviewer".into(),
            identity: W.into(),
            native: "~/agents/reviewer".into(),
            name_is_native: false,
            workspace: Some(W.into()),
            model: Some("anthropic/claude-opus-4-6".into()),
            role: "You review pull requests.\n".into(),
            skills: vec![code_review()],
            tools: vec![github(), docs()],
            rights: ImportedRights {
                allow: strings(&["shell", "files.read", "files.write", "github.*", "docs.*"]),
                ask: vec![],
                deny: strings(&["github.merge_pull_request"]),
            },
            files: vec![
                id("AGENTS.md"),
                id(".pi/settings.json"),
                id(".pi/mcp.json"),
                id(".pi/skills/code-review/SKILL.md"),
                id(".pi/skills/code-review/scripts/diff.sh"),
            ],
            warnings: vec![stays_text("tools.github.args")],
            ..ImportedAgent::default()
        }]
    );
}

#[test]
fn maps_each_server_setting_escadre_writes_back_to_the_rights_that_wrote_it() {
    let agent = AgentSpec {
        tools: vec![
            github(),
            docs(),
            stdio("jira", "jira-mcp", &[], &[("JIRA_TOKEN", "${JIRA_TOKEN}")]),
        ],
        ..bare(runs(
            &["github.get_pull_request", "github.list_issues", "docs.*"],
            &[],
            &[
                "github.*",
                "github.merge_pull_request",
                "docs.delete_page",
                "jira.create_issue",
            ],
        ))
    };
    let found = list(&applied(&agent), &[W]).remove(0);
    assert_eq!(found.unsupported, []);
    assert_eq!(
        found.rights,
        ImportedRights {
            allow: strings(&[
                "shell",
                "files.write",
                "github.get_pull_request",
                "github.list_issues",
                "docs.*",
            ]),
            ask: vec![],
            deny: strings(&[
                "github.*",
                "github.merge_pull_request",
                "docs.delete_page",
                "jira.*",
                "jira.create_issue",
            ]),
        },
        "exposure hidden with codemode tools, toolExposure hidden, enabled false"
    );
    assert_eq!(
        found.tools,
        [github(), docs(), stdio("jira", "jira-mcp", &[], &[])],
        "a server Escadre turned off was written without its env"
    );
}

#[test]
fn allows_a_built_in_only_when_all_its_entries_are_there() {
    for (settings, allow) in [
        (None, vec![]),
        (Some(r#"{"defaultTools": ["+bash"]}"#), vec!["shell"]),
        (
            Some(r#"{"defaultTools": ["+read", "+edit"]}"#),
            vec!["files.read"],
        ),
        (
            Some(r#"{"defaultTools": ["+write", "+edit", "+read", "+bash"]}"#),
            vec!["shell", "files.read", "files.write"],
        ),
    ] {
        let files: Vec<(&str, &str)> = settings
            .iter()
            .map(|text| (".pi/settings.json", *text))
            .collect();
        let found = listed(&files);
        assert_eq!(found.unsupported, [], "{settings:?}");
        assert_eq!(
            found.rights,
            ImportedRights {
                allow: strings(&allow),
                ..ImportedRights::default()
            },
            "no entry leaves the right unlisted: {settings:?}"
        );
    }
}

#[test]
fn finds_only_the_path_directories_that_hold_agents_md_or_a_pi_folder() {
    let fs = MemoryFs::new();
    fs.set("/home/me/agents/a/AGENTS.md", AGENTS_MD);
    fs.set_dir("/home/me/agents/b/.pi");
    fs.set_dir("/home/me/agents/c");
    fs.set("/home/me/agents/d/CLAUDE.md", "You review.\n");
    fs.set_dir("/home/me/.pi/agent");
    assert_eq!(list(&fs, &[]), [], "pi keeps no list of its workspaces");
    let found = list(
        &fs,
        &[
            "/home/me/agents/a",
            "/home/me/agents/b/",
            "/home/me/agents/c",
            "/home/me/agents/d",
            "agents/a",
            "/home/me/agents/a/",
        ],
    );
    let shown: Vec<(&str, &str, &str)> = found
        .iter()
        .map(|a| (a.name.as_str(), a.identity.as_str(), a.native.as_str()))
        .collect();
    assert_eq!(
        shown,
        [
            ("a", "/home/me/agents/a", "~/agents/a"),
            ("b", "/home/me/agents/b", "~/agents/b"),
        ]
    );
    assert_eq!(found[1].workspace.as_deref(), Some("/home/me/agents/b"));
    assert_eq!(found[1].files, Vec::<String>::new());
}

#[test]
fn names_an_agent_after_its_folder_with_the_name_rule() {
    let fs = MemoryFs::new();
    fs.set("/home/me/Agents/My Reviewer!/AGENTS.md", AGENTS_MD);
    fs.set("/srv/2fa/AGENTS.md", AGENTS_MD);
    let found = list(&fs, &["/home/me/Agents/My Reviewer!", "/srv/2fa"]);
    let names: Vec<(&str, &str, bool)> = found
        .iter()
        .map(|a| (a.name.as_str(), a.native.as_str(), a.name_is_native))
        .collect();
    assert_eq!(
        names,
        [
            ("my-reviewer", "~/Agents/My Reviewer!", false),
            ("agent-2fa", "/srv/2fa", false),
        ]
    );
}

#[test]
fn needs_agents_md_for_the_role() {
    let fs = MemoryFs::new();
    fs.set(&format!("{W}/.pi/settings.json"), RUNS);
    let found = list(&fs, &[W]).remove(0);
    assert_eq!(
        found.unsupported,
        [row(
            "AGENTS.md",
            "is missing, and Escadre writes the role there",
            "create it with the agent's instructions"
        )]
    );
    assert_eq!(found.files, [id(".pi/settings.json")]);
}

#[test]
fn refuses_a_file_that_isnt_valid_json_at_its_line_and_column() {
    let broken = "{\n  \"defaultTools\": [\"+bash\"],\n    oops\n}\n";
    assert_eq!(
        rows(&[(".pi/settings.json", broken), (".pi/mcp.json", broken)]),
        [
            row(
                ".pi/settings.json",
                "isn't valid JSON (line 3, column 5)",
                "fix it, then rerun escadre import"
            ),
            row(
                ".pi/mcp.json",
                "isn't valid JSON (line 3, column 5)",
                "fix it, then rerun escadre import"
            ),
        ]
    );
}

#[test]
fn refuses_other_keys_and_leaves_out_an_agent_they_may_restrict() {
    let settings = |text: &str| rows(&[(".pi/settings.json", text)]);
    let mcp = |text: &str| rows(&[(".pi/mcp.json", text)]);
    let holds = |label: &str, keys: &str, fix: &str| {
        vec![row(
            label,
            &format!("holds settings Escadre doesn't manage: {keys}"),
            fix,
        )]
    };
    assert_eq!(
        settings(
            r#"{"compaction": {"enabled": true}, "defaultTools": ["+bash", "+edit", "+write"], "skills": ["../shared"]}"#
        ),
        holds(".pi/settings.json", "compaction, skills", REMOVE)
    );
    assert_eq!(
        mcp(r#"{"$schema": "https://pi.dev/schemas/mcp.json", "mcpServers": {}}"#),
        holds(".pi/mcp.json", "$schema", REMOVE)
    );
    assert_eq!(
        settings(r#"{"theme": "dark", "extensions": ["./guard.ts"]}"#),
        holds(".pi/settings.json", "theme, extensions", LEAVE_OUT),
        "an extension can gate tools"
    );
    assert_eq!(
        settings(r#"{"packages": ["npm:pi-mcp-adapter"]}"#),
        holds(".pi/settings.json", "packages", LEAVE_OUT)
    );
    assert_eq!(
        mcp(r#"{"autoEnableCodemode": false, "mcpServers": {}}"#),
        holds(".pi/mcp.json", "autoEnableCodemode", LEAVE_OUT),
        "without codemode, the servers' tools aren't reachable"
    );
    assert_eq!(
        mcp(r#"{"mcpServers": ["github"]}"#),
        holds(".pi/mcp.json", "mcpServers", LEAVE_OUT)
    );
    assert_eq!(
        settings(r#"{"defaultTools": []}"#),
        holds(".pi/settings.json", "defaultTools", LEAVE_OUT),
        "an empty list may turn every tool off"
    );
    assert_eq!(
        settings(r#"{"defaultTools": "read"}"#),
        holds(".pi/settings.json", "defaultTools", LEAVE_OUT)
    );
    assert_eq!(
        settings(r#"["+bash"]"#),
        holds(".pi/settings.json", "the whole file", LEAVE_OUT)
    );
    assert_eq!(
        mcp(r#"["github"]"#),
        holds(".pi/mcp.json", "the whole file", LEAVE_OUT)
    );
}

#[test]
fn leaves_out_an_agent_whose_tool_list_turns_tools_off_or_replaces_pi_s() {
    let settings = |tools: &str| {
        rows(&[(
            ".pi/settings.json",
            &format!(r#"{{"defaultTools": [{tools}]}}"#),
        )])
    };
    let off = |name: &str| {
        row(
            ".pi/settings.json",
            &format!("turns off {name} (-{name}), and Escadre can't deny tools on pi"),
            LEAVE_OUT,
        )
    };
    let replaces = |names: &str| {
        row(
            ".pi/settings.json",
            &format!("replaces pi's tool list ({names})"),
            LEAVE_OUT,
        )
    };
    assert_eq!(
        settings(r#""+bash", "-bash", "+edit", "+write""#),
        [off("bash")]
    );
    assert_eq!(settings(r#""read""#), [replaces("read")]);
    assert_eq!(
        settings(r#""-ls", "read", "+bash", "grep", "-find""#),
        [replaces("read, grep"), off("ls"), off("find")]
    );
}

#[test]
fn needs_both_model_keys() {
    let found = listed(&[(
        ".pi/settings.json",
        r#"{"defaultModel": "claude-opus-4-6", "defaultTools": ["+bash", "+edit", "+write"]}"#,
    )]);
    assert_eq!(
        found.unsupported,
        [row(
            ".pi/settings.json",
            "sets defaultModel without defaultProvider, and Escadre writes both",
            "add defaultProvider"
        )]
    );
    assert_eq!(found.model, None);
    assert_eq!(
        rows(&[(".pi/settings.json", r#"{"defaultProvider": "anthropic"}"#)]),
        [row(
            ".pi/settings.json",
            "sets defaultProvider without defaultModel, and Escadre writes both",
            "add defaultModel"
        )]
    );
}

#[test]
fn refuses_server_settings_escadre_doesn_t_manage_and_leaves_out_ones_that_restrict() {
    let server = |text: &str| {
        let found = listed(&[(".pi/mcp.json", &servers(text))]);
        assert_eq!(found.tools, [], "{text}");
        assert_eq!(found.rights, ImportedRights::default(), "{text}");
        found.unsupported
    };
    let uses = |name: &str, keys: &str, fix: &str| {
        vec![row(
            ".pi/mcp.json",
            &format!("server {name} uses settings Escadre doesn't manage: {keys}"),
            fix,
        )]
    };
    assert_eq!(
        server(r#""github": {"command": "npx", "cwd": "~/src", "timeout": 30}"#),
        uses("github", "cwd, timeout", REMOVE)
    );
    assert_eq!(
        server(
            r#""docs": {"type": "http", "url": "https://mcp.example.com/mcp", "enabled": true, "exposure": "direct"}"#
        ),
        uses("docs", "type, enabled, exposure", REMOVE)
    );
    assert_eq!(
        server(r#""github": {"command": "npx", "exposure": "hidden"}"#),
        uses("github", "exposure", LEAVE_OUT),
        "hidden with no tool brought back is a restriction Escadre doesn't write"
    );
    assert_eq!(
        server(
            r#""github": {"command": "npx", "toolExposure": {"merge_*": "hidden", "get_pull_request": "direct"}}"#
        ),
        uses(
            "github",
            "toolExposure.merge_*, toolExposure.get_pull_request",
            LEAVE_OUT
        ),
        "a pattern can't be a right"
    );
    assert_eq!(
        server(r#""github": {"command": "npx", "toolExposure": {"get_pull_request": "codemode"}}"#),
        uses("github", "toolExposure.get_pull_request", REMOVE),
        "codemode on a server that isn't hidden changes nothing"
    );
    assert_eq!(
        server(r#""github": {"command": "npx", "enabled": "no"}"#),
        uses("github", "enabled", LEAVE_OUT)
    );
    assert_eq!(
        server(r#""github": {"command": "npx", "args": "-y", "headers": {}}"#),
        uses("github", "args, headers", REMOVE)
    );
    assert_eq!(
        server(r#""github": {"enabled": false}"#),
        [row(
            ".pi/mcp.json",
            "server github sets neither command nor url, so it only changes a server of that name from your pi settings",
            LEAVE_OUT
        )],
        "an entry that only overrides a user server's settings"
    );
    assert_eq!(
        server(r#""github": {"command": "npx", "url": "https://mcp.example.com/mcp"}"#),
        [row(
            ".pi/mcp.json",
            "server github sets both command and url",
            "keep the one the server uses, then rerun escadre import"
        )]
    );
    assert_eq!(
        server(r#""github": "npx""#),
        [row(
            ".pi/mcp.json",
            "server github isn't an object, so Escadre can't read it",
            "remove it, then rerun escadre import"
        )]
    );
}

#[test]
fn refuses_a_value_pi_runs_as_a_command() {
    assert_eq!(
        rows(&[(
            ".pi/mcp.json",
            &servers(
                r#""github": {"command": "npx", "env": {"GITHUB_PERSONAL_ACCESS_TOKEN": "!gh auth token"}}, "docs": {"url": "https://mcp.example.com/mcp", "headers": {"Authorization": "!echo Bearer $(gh auth token)"}}"#
            ),
        )]),
        [
            row(
                ".pi/mcp.json",
                "server github runs a command for env GITHUB_PERSONAL_ACCESS_TOKEN, which Escadre can't express",
                "use ${NAME} instead"
            ),
            row(
                ".pi/mcp.json",
                "server docs runs a command for header Authorization, which Escadre can't express",
                "use ${NAME} instead"
            ),
        ]
    );
    assert_eq!(
        rows(&[(
            ".pi/mcp.json",
            &servers(r#""github": {"command": "npx", "env": {"LOG_LEVEL": " \t!cat level"}}"#),
        )]),
        [row(
            ".pi/mcp.json",
            "server github runs a command for env LOG_LEVEL, which Escadre can't express",
            "use ${NAME} instead"
        )],
        "pi runs a value whose text after blanks starts with !"
    );
}

#[test]
fn refuses_a_secret_kept_in_the_file_and_imports_it_once_it_is_a_variable() {
    let github = |token: &str| {
        servers(&format!(
            r#""github": {{"command": "npx", "env": {{"GITHUB_PERSONAL_ACCESS_TOKEN": "{token}"}}}}"#
        ))
    };
    assert_eq!(
        rows(&[(".pi/mcp.json", &github("ghp-literal-0a1b2c"))]),
        [row(
            ".pi/mcp.json",
            "server github keeps a secret in the file: env GITHUB_PERSONAL_ACCESS_TOKEN",
            "replace it with ${GITHUB_PERSONAL_ACCESS_TOKEN}, then export that variable where you run pi"
        )]
    );
    let moved = listed(&[
        (".pi/settings.json", RUNS),
        (".pi/mcp.json", &github("${GITHUB_PERSONAL_ACCESS_TOKEN}")),
    ]);
    assert_eq!((moved.unsupported, moved.warnings), (vec![], vec![]));
    assert_eq!(
        moved.tools,
        [stdio(
            "github",
            "npx",
            &[],
            &[(
                "GITHUB_PERSONAL_ACCESS_TOKEN",
                "${GITHUB_PERSONAL_ACCESS_TOKEN}"
            )]
        )]
    );
    assert_eq!(
        rows(&[(
            ".pi/mcp.json",
            &servers(
                r#""docs": {"url": "https://mcp.example.com/mcp", "headers": {"Authorization": "Bearer docs-literal-9f8e", "X-Team": "core"}}"#
            ),
        )]),
        [
            row(
                ".pi/mcp.json",
                "server docs keeps a secret in the file: header Authorization",
                "replace it with ${DOCS_AUTHORIZATION}, then export that variable where you run pi"
            ),
            row(
                ".pi/mcp.json",
                "server docs keeps a secret in the file: header X-Team",
                "replace it with ${DOCS_X_TEAM}, then export that variable where you run pi"
            ),
        ],
        "every literal header is a secret, and pi reads a variable only as the whole value"
    );
    assert_eq!(
        rows(&[(
            ".pi/mcp.json",
            &servers(r#""docs": {"url": "https://reviewer:pw-77@mcp.example.com/mcp"}"#),
        )]),
        [row(
            ".pi/mcp.json",
            "server docs has a credential in its url",
            "move it to a header that reads ${DOCS_TOKEN}, then rerun escadre import"
        )]
    );
}

#[test]
fn refuses_a_server_name_escadre_can_t_use() {
    let found = listed(&[(
        ".pi/mcp.json",
        &servers(r#""My_Server": {"command": "x"}, "shell": {"command": "y"}"#),
    )]);
    let fix = "rename it with lowercase letters, digits and dashes (not shell, files or web)";
    assert_eq!(
        found.unsupported,
        [
            row(
                ".pi/mcp.json",
                "has a server name Escadre can't use: \"My_Server\"",
                fix
            ),
            row(
                ".pi/mcp.json",
                "has a server name Escadre can't use: \"shell\"",
                fix
            ),
        ]
    );
    assert_eq!(found.tools, []);
}

#[test]
fn needs_skill_md_in_every_skill_folder() {
    let found = listed(&[(".pi/skills/lint/notes.md", "Run the linter.\n")]);
    assert_eq!(
        found.unsupported,
        [row(
            ".pi/skills/lint",
            "has no SKILL.md",
            "add one, or remove the folder"
        )]
    );
    assert_eq!(
        found.files,
        [id("AGENTS.md"), id(".pi/skills/lint/notes.md")]
    );
    assert_eq!(found.skills, []);
}

#[test]
fn warns_about_literal_values_and_absolute_commands() {
    let found = listed(&[
        (".pi/settings.json", RUNS),
        (
            ".pi/mcp.json",
            &servers(
                r#""github": {"command": "/opt/homebrew/bin/npx", "env": {"LOG_LEVEL": "debug"}}"#,
            ),
        ),
    ]);
    assert_eq!(found.unsupported, []);
    assert_eq!(
        found.warnings,
        [
            Diagnostic::warning(
                "import/literal-value",
                "tools.github.env.LOG_LEVEL stays as text in escadre.yaml"
            )
            .with_fix("make it a variable if it's a secret"),
            Diagnostic::warning(
                "import/absolute-command",
                "tools.github.command is an absolute path (/opt/homebrew/bin/npx), so it only works where that file exists"
            )
            .with_fix("use the command's name if it's on PATH"),
        ]
    );
}

/// A token-shaped fake that the kit's secret check flags.
const TOKEN: &str = "ghp_canary0123456789abcdef";

/// The end of every row that leaves out text that looks like a secret.
const NOT_SHOWN: &str = "(it looks like it holds a secret, so it isn't shown)";

/// Asserts no row, warning, right, tool, model or file id of `agent` holds the canary.
fn shows_no_token(agent: &ImportedAgent) {
    let text = format!(
        "{:?} {:?} {:?} {:?} {:?} {:?}",
        agent.unsupported, agent.warnings, agent.rights, agent.tools, agent.model, agent.files
    );
    assert!(!text.to_lowercase().contains("canary"), "{text}");
}

#[test]
fn never_quotes_a_tool_list_entry_or_a_key_that_looks_like_a_secret() {
    let settings = |text: String| {
        let found = listed(&[(".pi/settings.json", &text)]);
        shows_no_token(&found);
        found.unsupported
    };
    let tools = |entries: &str| settings(format!(r#"{{"defaultTools": [{entries}]}}"#));
    assert_eq!(
        tools(&format!(r#""read", "{TOKEN}""#)),
        [row(
            ".pi/settings.json",
            &format!("replaces pi's tool list (read) {NOT_SHOWN}"),
            LEAVE_OUT
        )]
    );
    assert_eq!(
        tools(&format!(r#""+bash", "{TOKEN}""#)),
        [row(
            ".pi/settings.json",
            &format!("replaces pi's tool list {NOT_SHOWN}"),
            LEAVE_OUT
        )]
    );
    let off = row(
        ".pi/settings.json",
        &format!("turns off a tool, and Escadre can't deny tools on pi {NOT_SHOWN}"),
        LEAVE_OUT,
    );
    assert_eq!(
        tools(&format!(r#""+bash", "-{TOKEN}", "-x-{TOKEN}""#)),
        [off],
        "one row for every hidden entry"
    );
    assert_eq!(
        settings(format!(
            r#"{{"compaction": {{}}, "{TOKEN}": 1, "defaultTools": ["+bash"]}}"#
        )),
        [row(
            ".pi/settings.json",
            &format!("holds settings Escadre doesn't manage: compaction {NOT_SHOWN}"),
            REMOVE
        )]
    );
}

#[test]
fn never_quotes_or_imports_server_text_that_looks_like_a_secret() {
    let hidden_keys = |server: &str, fix: &str| {
        vec![row(
            ".pi/mcp.json",
            &format!("server {server} uses settings Escadre doesn't manage {NOT_SHOWN}"),
            fix,
        )]
    };
    let cases: Vec<(&str, String, Vec<Unsupported>)> = vec![
        (
            "a server name",
            r#""xoxb-canary-0123456789": {"command": "npx"}"#.to_string(),
            vec![row(
                ".pi/mcp.json",
                &format!("has a server name Escadre can't use {NOT_SHOWN}"),
                "rename it with lowercase letters, digits and dashes (not shell, files or web)",
            )],
        ),
        (
            "a server key",
            format!(r#""github": {{"command": "npx", "{TOKEN}": 1}}"#),
            hidden_keys("github", REMOVE),
        ),
        (
            "a tool brought back that isn't hidden",
            format!(r#""github": {{"command": "npx", "toolExposure": {{"{TOKEN}": "direct"}}}}"#),
            hidden_keys("github", REMOVE),
        ),
        (
            "a hidden tool",
            format!(r#""github": {{"command": "npx", "toolExposure": {{"{TOKEN}": "hidden"}}}}"#),
            vec![row(
                ".pi/mcp.json",
                "has a rule that looks like it holds a secret, so it isn't shown",
                "if it holds a secret, remove it from the tool's settings and add it to escadre.yaml as a variable; otherwise leave this agent out of Escadre for now",
            )],
        ),
        (
            "a tool brought back to codemode on a hidden server",
            format!(
                r#""github": {{"command": "npx", "exposure": "hidden", "toolExposure": {{"get_pull_request": "codemode", "x_{TOKEN}": "codemode"}}}}"#
            ),
            vec![row(
                ".pi/mcp.json",
                "has a rule that looks like it holds a secret, so it isn't shown",
                "if it holds a secret, remove it from the tool's settings and add it to escadre.yaml as a variable; otherwise leave this agent out of Escadre for now",
            )],
        ),
        (
            "an env key",
            format!(r#""github": {{"command": "npx", "env": {{"{TOKEN}": "${{A}}"}}}}"#),
            vec![row(
                ".pi/mcp.json",
                &format!("server github keeps a secret in the file: env {NOT_SHOWN}"),
                "rename that env key, then rerun escadre import",
            )],
        ),
        (
            "a header name",
            format!(
                r#""docs": {{"url": "https://mcp.example.com/mcp", "headers": {{"X-{TOKEN}": "${{A}}"}}}}"#
            ),
            vec![row(
                ".pi/mcp.json",
                &format!("server docs keeps a secret in the file: header {NOT_SHOWN}"),
                "rename that header, then rerun escadre import",
            )],
        ),
    ];
    for (case, text, expected) in cases {
        let found = listed(&[
            (".pi/settings.json", RUNS),
            (".pi/mcp.json", &servers(&text)),
        ]);
        assert_eq!(found.unsupported, expected, "{case}");
        assert_eq!(found.tools, [], "{case}");
        assert_eq!(found.rights.deny, Vec::<String>::new(), "{case}");
        shows_no_token(&found);
    }
    let found = listed(&[
        (".pi/settings.json", RUNS),
        (
            ".pi/mcp.json",
            &servers(&format!(r#""github": {{"command": "/opt/{TOKEN}/npx"}}"#)),
        ),
    ]);
    // DECISIONS 99's final-review item blocks a command the warning judged secret: this
    // candidate must then get a row instead of `[]`.
    assert_eq!(found.unsupported, []);
    assert_eq!(
        found.warnings,
        [Diagnostic::warning(
            "import/absolute-command",
            format!("tools.github.command runs a command by absolute path {NOT_SHOWN}")
        )
        .with_fix("use the command's name if it's on PATH")]
    );
}

#[test]
fn refuses_a_secret_in_args_or_beside_a_variable() {
    let found = listed(&[
        (".pi/settings.json", RUNS),
        (
            ".pi/mcp.json",
            &servers(&format!(
                r#""github": {{"command": "npx", "args": ["server", "--token", "{TOKEN}"]}}, "jira": {{"command": "jira-mcp", "env": {{"LOG_LEVEL": "${{LEVEL}}{TOKEN}"}}}}, "docs": {{"url": "https://mcp.example.com/mcp", "headers": {{"X-Team": "${{TEAM}} {TOKEN}"}}}}"#
            )),
        ),
    ]);
    assert_eq!(
        found.unsupported,
        [
            row(
                ".pi/mcp.json",
                "server github keeps a secret in its args: --token",
                "pass it through an environment variable, then rerun escadre import"
            ),
            row(
                ".pi/mcp.json",
                "server jira keeps a secret in the file: env LOG_LEVEL",
                "replace it with ${LOG_LEVEL}, then export that variable where you run pi"
            ),
            row(
                ".pi/mcp.json",
                "server docs keeps a secret in the file: header X-Team",
                "replace it with ${DOCS_X_TEAM}, then export that variable where you run pi"
            ),
        ]
    );
    assert_eq!(found.tools, []);
    shows_no_token(&found);
}

#[test]
fn warns_that_literal_args_and_a_url_query_stay_as_text() {
    let found = listed(&[
        (".pi/settings.json", RUNS),
        (
            ".pi/mcp.json",
            &servers(
                r#""github": {"command": "npx", "args": ["-y", "${PKG}"]}, "docs": {"url": "https://mcp.example.com/mcp?org=acme"}, "wiki": {"url": "https://wiki.example.com/mcp?key=${WIKI_KEY}"}"#,
            ),
        ),
    ]);
    assert_eq!(found.unsupported, []);
    assert_eq!(
        found.warnings,
        [
            stays_text("tools.github.args"),
            stays_text("tools.docs.url")
        ],
        "a ${{NAME}} alone is no literal"
    );
}

/// `fs`, with every call on the paths in `failing` failing.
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

#[test]
fn blocks_only_the_workspace_whose_files_it_can_t_read() {
    let fs = MemoryFs::new();
    let other = "/home/me/agents/triage";
    fs.set(&format!("{W}/AGENTS.md"), AGENTS_MD);
    fs.set(&format!("{W}/.pi/settings.json"), RUNS);
    fs.set(&format!("{W}/.pi/mcp.json"), &servers(""));
    fs.set(&format!("{other}/AGENTS.md"), "Triage.\n");
    let failing = Failing {
        fs: &fs,
        failing: ["AGENTS.md", ".pi/settings.json", ".pi/mcp.json", ".pi"]
            .iter()
            .map(|label| format!("{W}/{label}"))
            .chain([format!("{other}/.pi")])
            .collect(),
    };
    let read_only = ReadOnlyFs::new(&failing, "pi", "listing");
    let agents = Pi
        .list(&ListContext {
            host: ctx(&read_only),
            paths: vec![W.into(), other.into()],
        })
        .unwrap();
    assert!(fs.ops().is_empty(), "list never writes");
    assert_eq!(agents.len(), 2, "{agents:?}");
    let unreadable = |label: &str| {
        row(
            label,
            "can't be read",
            &format!("make {label} a readable file, or remove it"),
        )
    };
    assert_eq!(
        agents[0].unsupported,
        [
            unreadable("AGENTS.md"),
            unreadable(".pi/settings.json"),
            unreadable(".pi/mcp.json"),
            row(
                ".pi/skills",
                "can't be read",
                "make .pi/skills a readable folder, or remove it"
            ),
        ]
    );
    assert_eq!(
        agents[0].files,
        [id("AGENTS.md"), id(".pi/settings.json"), id(".pi/mcp.json")]
    );
    assert_eq!(agents[0].rights, ImportedRights::default());
    assert_eq!(
        (agents[1].name.as_str(), &agents[1].unsupported),
        (
            "triage",
            &vec![row(
                ".pi/skills",
                "can't be read",
                "make .pi/skills a readable folder, or remove it"
            )]
        ),
        "a workspace whose .pi can't be checked is still listed, and blocked"
    );
}

#[test]
fn refuses_tools_turned_on_that_escadre_doesn_t_write() {
    let tools = |entries: &str| {
        let found = listed(&[(
            ".pi/settings.json",
            &format!(r#"{{"defaultTools": [{entries}]}}"#),
        )]);
        shows_no_token(&found);
        found.unsupported
    };
    let on = |shown: &str| {
        vec![row(
            ".pi/settings.json",
            &format!("turns on tools Escadre doesn't write{shown}"),
            REMOVE,
        )]
    };
    assert_eq!(
        tools(r#""+bash", "+read", "+edit", "+write", "+grep""#),
        on(" (+grep)")
    );
    assert_eq!(tools(r#""+grep", "+bash", "+find""#), on(" (+grep, +find)"));
    assert_eq!(
        tools(&format!(r#""+bash", "+grep", "+{TOKEN}""#)),
        on(&format!(" (+grep) {NOT_SHOWN}"))
    );
    assert_eq!(
        tools(&format!(r#""+bash", "+{TOKEN}""#)),
        on(&format!(" {NOT_SHOWN}"))
    );
    assert_eq!(
        tools(r#""+read", "+edit""#),
        [],
        "some of a right's entries only: check's pi/unlisted says it"
    );
}

#[test]
fn refuses_a_provider_with_a_slash_escadre_would_split_elsewhere() {
    let found = listed(&[(
        ".pi/settings.json",
        r#"{"defaultProvider": "openrouter/anthropic", "defaultModel": "claude", "defaultTools": ["+bash", "+edit", "+write"]}"#,
    )]);
    assert_eq!(
        found.unsupported,
        [row(
            ".pi/settings.json",
            "has a defaultProvider with a / in it, and Escadre splits a model at its first /",
            LEAVE_OUT
        )]
    );
}
