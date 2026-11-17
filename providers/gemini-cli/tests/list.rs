//! What `import` lists for `gemini-cli` (M8 spec §4.9, §3.5; M7 spec §7.2 to §7.4): only the
//! `--path` directories that hold `GEMINI.md` or `.gemini/settings.json`, each turned back into
//! its agent, and a fixture per row of §4.9's table.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::*;
use escadre_gemini_cli::GeminiCli;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, Diagnostic, ImportedAgent, ImportedRights, ListContext, Provider, ProviderContext,
    ReadOnlyFs, ToolSpec, Unsupported,
};

const SETTINGS: &str = "/home/me/agents/reviewer/.gemini/settings.json";
const LABEL: &str = ".gemini/settings.json";
const LEAVE_OUT: &str = "leave this agent out of Escadre for now";
const REMOVE: &str = "remove them, then rerun escadre import";

fn list_paths(fs: &MemoryFs, paths: &[&str]) -> Vec<ImportedAgent> {
    let read_only = ReadOnlyFs::new(fs, "gemini-cli", "listing");
    let agents = GeminiCli
        .list(&ListContext {
            host: ProviderContext {
                fs: &read_only,
                home: HOME.into(),
                env: BTreeMap::new(),
                env_present: BTreeSet::new(),
                http: None,
                account: None,
                system_root: "/".into(),
                state: None,
            },
            paths: paths.iter().map(|p| p.to_string()).collect(),
        })
        .expect("list reads the fixture");
    assert_eq!(fs.ops(), Vec::<String>::new(), "list never writes");
    agents
}

/// The one agent `list` finds with `--path W`.
fn listed(fs: &MemoryFs) -> ImportedAgent {
    let mut agents = list_paths(fs, &[W]);
    assert_eq!(agents.len(), 1, "{agents:?}");
    agents.remove(0)
}

/// `W` as Escadre wrote it for `agent`.
fn applied(agent: &AgentSpec) -> MemoryFs {
    let fs = MemoryFs::new();
    for resource in GeminiCli.render(agent, &host()).expect("renders") {
        fs.set(resource.id.trim_start_matches("file:"), &resource.content);
    }
    fs
}

/// `W` holding Escadre's `GEMINI.md`, and `settings` as `.gemini/settings.json`.
fn workspace(settings: &str) -> MemoryFs {
    let fs = MemoryFs::new();
    fs.set(&format!("{W}/GEMINI.md"), GEMINI_MD);
    fs.set(SETTINGS, settings);
    fs
}

fn rows(settings: &str) -> Vec<Unsupported> {
    listed(&workspace(settings)).unsupported
}

/// Settings in `default` mode with `servers` as `mcpServers`.
fn with_servers(servers: &str) -> String {
    format!(r#"{{"general": {{"defaultApprovalMode": "default"}}, "mcpServers": {servers}}}"#)
}

fn row(message: &str, fix: Option<&str>) -> Unsupported {
    let row = Unsupported::new(LABEL, message);
    match fix {
        Some(fix) => row.with_fix(fix),
        None => row,
    }
}

#[test]
fn turns_the_workspace_escadre_wrote_back_into_its_agent() {
    let agent = AgentSpec {
        model: Some("gemini-2.5-pro".into()),
        skills: vec![skill(
            "code-review",
            &[("SKILL.md", SKILL_MD), ("scripts/diff.sh", "git diff\n")],
        )],
        ..example()
    };
    assert_eq!(
        listed(&applied(&agent)),
        ImportedAgent {
            name: "reviewer".into(),
            identity: W.into(),
            native: "~/agents/reviewer".into(),
            name_is_native: false,
            workspace: Some(W.into()),
            model: Some("gemini-2.5-pro".into()),
            role: "You review pull requests.\n".into(),
            skills: agent.skills.clone(),
            tools: vec![github()],
            // files.read renders nothing, so it's never listed; default mode is ask, the
            // listed level that renders it.
            rights: ImportedRights {
                allow: vec![],
                ask: vec!["files.write".into()],
                deny: vec!["github.merge_pull_request".into()],
            },
            files: vec![
                format!("file:{W}/GEMINI.md"),
                format!("file:{SETTINGS}"),
                format!("file:{W}/.agents/skills/code-review/SKILL.md"),
                format!("file:{W}/.agents/skills/code-review/scripts/diff.sh"),
            ],
            // Import lists every literal value it keeps, so you can review it (DECISIONS 74).
            warnings: vec![
                Diagnostic::warning(
                    "import/literal-value",
                    "tools.github.args stays as text in escadre.yaml",
                )
                .with_fix("make it a variable if it's a secret"),
            ],
            ..ImportedAgent::default()
        }
    );
}

#[test]
fn lists_allowed_edits_http_servers_and_each_excluded_tool_in_server_order() {
    let agent = listed(&workspace(
        r#"{
  "general": {"defaultApprovalMode": "auto_edit"},
  "mcpServers": {
    "github": {
      "command": "/usr/local/bin/github-mcp",
      "env": {"LOG_LEVEL": "debug", "GITHUB_PERSONAL_ACCESS_TOKEN": "${GITHUB_TOKEN}"},
      "excludeTools": ["merge_pull_request", "delete_branch"]
    },
    "docs": {"httpUrl": "https://mcp.example.com/mcp", "excludeTools": ["delete_page"]}
  }
}"#,
    ));
    assert_eq!(agent.unsupported, []);
    assert_eq!(
        agent.rights,
        ImportedRights {
            allow: vec!["files.write".into()],
            ask: vec![],
            deny: vec![
                "github.merge_pull_request".into(),
                "github.delete_branch".into(),
                "docs.delete_page".into(),
            ],
        }
    );
    assert_eq!(
        agent.tools,
        [
            stdio(
                "github",
                "/usr/local/bin/github-mcp",
                &[],
                &[
                    ("LOG_LEVEL", "debug"),
                    ("GITHUB_PERSONAL_ACCESS_TOKEN", "${GITHUB_TOKEN}")
                ],
            ),
            http("docs", "https://mcp.example.com/mcp", &[]),
        ]
    );
    assert_eq!(
        agent.warnings,
        [
            Diagnostic::warning(
                "import/literal-value",
                "tools.github.env.LOG_LEVEL stays as text in escadre.yaml",
            )
            .with_fix("make it a variable if it's a secret"),
            Diagnostic::warning(
                "import/absolute-command",
                "tools.github.command is an absolute path (/usr/local/bin/github-mcp), so it only works where that file exists",
            )
            .with_fix("use the command's name if it's on PATH"),
        ]
    );
}

#[test]
fn finds_only_the_path_directories_that_hold_gemini_md_or_its_settings() {
    let fs = MemoryFs::new();
    fs.set(&format!("{W}/GEMINI.md"), GEMINI_MD);
    fs.set(
        "/home/me/agents/Triage Bot/.gemini/settings.json",
        &settings("default"),
    );
    fs.set("/home/me/agents/notes/README.md", "Notes.\n");
    fs.set("/home/me/.gemini/settings.json", &settings("default"));
    // A relative --path names nothing to read, even where such a path holds the files.
    fs.set("agents/reviewer/GEMINI.md", GEMINI_MD);
    assert_eq!(
        list_paths(&fs, &[]),
        vec![],
        "gemini-cli keeps no list of its workspaces"
    );
    let found = list_paths(
        &fs,
        &[
            W,
            "/home/me/agents/Triage Bot/",
            "/home/me/agents/notes",
            "agents/reviewer",
            &format!("{W}/"),
        ],
    );
    let names: Vec<_> = found
        .iter()
        .map(|a| {
            (
                a.name.as_str(),
                a.identity.as_str(),
                a.workspace.as_deref(),
                a.native.as_str(),
                a.name_is_native,
            )
        })
        .collect();
    assert_eq!(
        names,
        [
            ("reviewer", W, Some(W), "~/agents/reviewer", false),
            (
                "triage-bot",
                "/home/me/agents/Triage Bot",
                Some("/home/me/agents/Triage Bot"),
                "~/agents/Triage Bot",
                false
            ),
        ]
    );
}

#[test]
fn says_when_gemini_md_or_the_settings_file_is_missing() {
    let fs = MemoryFs::new();
    fs.set(SETTINGS, &settings("default"));
    let agent = listed(&fs);
    assert_eq!(
        agent.unsupported,
        [
            Unsupported::new("GEMINI.md", "is missing, and Escadre writes the role there")
                .with_fix("create it with the agent's instructions")
        ]
    );
    assert_eq!(agent.files, [format!("file:{SETTINGS}")]);

    let fs = MemoryFs::new();
    fs.set(&format!("{W}/GEMINI.md"), GEMINI_MD);
    assert_eq!(
        listed(&fs).unsupported,
        [row(
            "is missing, and Escadre writes general.defaultApprovalMode there",
            Some(r#"create it with {"general": {"defaultApprovalMode": "default"}}"#)
        )]
    );
}

#[test]
fn says_where_the_settings_file_is_not_valid_json() {
    let fix = Some("fix it, then rerun escadre import");
    for (text, line, column) in [
        (
            "{\n  \"general\": {\n    defaultApprovalMode: \"default\"\n  }\n}\n",
            3,
            5,
        ),
        // Comments and trailing commas aren't JSON.
        (
            "{\n  // mine\n  \"general\": {\"defaultApprovalMode\": \"default\"}\n}\n",
            2,
            3,
        ),
        (
            "{\"general\": {\"defaultApprovalMode\": \"default\"},\n}\n",
            2,
            1,
        ),
    ] {
        let agent = listed(&workspace(text));
        assert_eq!(
            agent.unsupported,
            [row(
                &format!("isn't valid JSON (line {line}, column {column})"),
                fix
            )],
            "{text}"
        );
        assert_eq!(
            agent.files,
            [format!("file:{W}/GEMINI.md"), format!("file:{SETTINGS}")]
        );
    }
}

#[test]
fn names_the_settings_escadre_does_not_manage_in_file_order() {
    for (text, message, fix) in [
        (
            r#"{"ui": {"theme": "GitHub"}, "general": {"defaultApprovalMode": "default"}, "telemetry": {"enabled": false}}"#,
            "holds settings Escadre doesn't manage: ui, telemetry",
            REMOVE,
        ),
        (
            r#"{"context": {"fileName": "AGENTS.md"}, "general": {"defaultApprovalMode": "default", "vimMode": true}, "tools": {"exclude": ["run_shell_command"]}}"#,
            "holds settings Escadre doesn't manage: context, general.vimMode, tools",
            LEAVE_OUT,
        ),
        (
            r#"{"general": {"defaultApprovalMode": "default"}, "model": {"name": "gemini-2.5-pro", "maxSessionTurns": 20}, "ide": {}}"#,
            "holds settings Escadre doesn't manage: model.maxSessionTurns, ide",
            LEAVE_OUT,
        ),
        (
            r#"{"general": {"defaultApprovalMode": "default"}, "mcpServers": ["github"]}"#,
            "holds settings Escadre doesn't manage: mcpServers",
            LEAVE_OUT,
        ),
    ] {
        assert_eq!(rows(text), [row(message, Some(fix))], "{text}");
    }
    assert_eq!(
        rows("[]"),
        [
            row(
                "holds settings Escadre doesn't manage: the whole file",
                Some(LEAVE_OUT)
            ),
            row(
                "has no general.defaultApprovalMode, and Escadre always writes it",
                Some(r#"set general.defaultApprovalMode to "default""#)
            ),
        ]
    );
}

#[test]
fn refuses_an_approval_mode_escadre_never_writes() {
    for (value, shown) in [
        (r#""plan""#, r#""plan""#),
        (r#""yolo""#, r#""yolo""#),
        ("true", "a value"),
    ] {
        let agent = listed(&workspace(&format!(
            r#"{{"general": {{"defaultApprovalMode": {value}}}}}"#
        )));
        assert_eq!(
            agent.unsupported,
            [row(
                &format!("sets general.defaultApprovalMode to {shown}, which Escadre can't write"),
                Some(LEAVE_OUT)
            )],
            "{value}"
        );
        assert_eq!(agent.rights, ImportedRights::default());
    }
    for text in [r#"{"general": {}}"#, "{}"] {
        assert_eq!(
            rows(text),
            [row(
                "has no general.defaultApprovalMode, and Escadre always writes it",
                Some(r#"set general.defaultApprovalMode to "default""#)
            )],
            "{text}"
        );
    }
}

#[test]
fn names_the_server_settings_escadre_does_not_manage() {
    for (servers, message, fix) in [
        (
            r#"{"github": {"command": "npx", "trust": true, "timeout": 30000}}"#,
            "server github uses settings Escadre doesn't manage: trust, timeout",
            REMOVE,
        ),
        (
            r#"{"github": {"command": "npx", "headers": {"X-Team": "reviewers"}}}"#,
            "server github uses settings Escadre doesn't manage: headers",
            REMOVE,
        ),
        (
            r#"{"github": {"args": "-y", "command": "npx"}}"#,
            "server github uses settings Escadre doesn't manage: args",
            REMOVE,
        ),
        (
            r#"{"github": {"command": "npx", "includeTools": ["get_pull_request"]}}"#,
            "server github uses settings Escadre doesn't manage: includeTools",
            LEAVE_OUT,
        ),
        (
            r#"{"github": {"command": "npx", "enabled": false}}"#,
            "server github uses settings Escadre doesn't manage: enabled",
            LEAVE_OUT,
        ),
        (
            r#"{"github": {"command": "npx", "excludeTools": "merge_pull_request"}}"#,
            "server github uses settings Escadre doesn't manage: excludeTools",
            LEAVE_OUT,
        ),
        (
            r#"{"docs": {"url": "https://mcp.example.com/sse", "type": "sse"}}"#,
            "server docs has no command or httpUrl",
            LEAVE_OUT,
        ),
        (
            r#"{"github": {}}"#,
            "server github has no command or httpUrl",
            LEAVE_OUT,
        ),
        (
            r#"{"github": "npx"}"#,
            "server github has no command or httpUrl",
            LEAVE_OUT,
        ),
    ] {
        assert_eq!(
            rows(&with_servers(servers)),
            [row(message, Some(fix))],
            "{servers}"
        );
    }
}

#[test]
fn says_how_to_write_a_variable_gemini_cli_expands() {
    for (servers, message, fix) in [
        (
            r#"{"github": {"command": "npx", "env": {"GITHUB_PERSONAL_ACCESS_TOKEN": "$GITHUB_TOKEN"}}}"#,
            "server github uses $GITHUB_TOKEN, which Escadre writes as ${GITHUB_TOKEN}",
            Some("write it as ${GITHUB_TOKEN}"),
        ),
        (
            r#"{"github": {"command": "npx", "env": {"GITHUB_API_URL": "https://${GITHUB_HOST}/$API_PATH"}}}"#,
            "server github uses $API_PATH, which Escadre writes as ${API_PATH}",
            Some("write it as ${API_PATH}"),
        ),
        (
            r#"{"docs": {"httpUrl": "https://mcp.example.com/mcp", "headers": {"Authorization": "Bearer ${DOCS_TOKEN}"}}}"#,
            "server docs reads a variable in headers, which gemini-cli doesn't expand",
            None,
        ),
        (
            r#"{"docs": {"httpUrl": "https://${DOCS_HOST}/mcp"}}"#,
            "server docs reads a variable in httpUrl, which gemini-cli doesn't expand",
            None,
        ),
        (
            r#"{"github": {"command": "${HOME}/bin/github-mcp"}}"#,
            "server github reads a variable in command, which gemini-cli doesn't expand",
            None,
        ),
        (
            r#"{"github": {"command": "npx", "args": ["-y", "--token=${GITHUB_TOKEN}"]}}"#,
            "server github reads a variable in args, which gemini-cli doesn't expand",
            None,
        ),
    ] {
        assert_eq!(
            rows(&with_servers(servers)),
            [row(message, fix)],
            "{servers}"
        );
    }
    // Gemini CLI passes a $ outside env as it is, and so does Escadre.
    let agent = listed(&workspace(&with_servers(
        r#"{"github": {"command": "npx", "args": ["--home", "$HOME"]}}"#,
    )));
    assert_eq!(agent.unsupported, []);
    assert_eq!(
        agent.tools,
        [stdio("github", "npx", &["--home", "$HOME"], &[])]
    );
}

#[test]
fn refuses_a_literal_secret_and_imports_it_once_it_is_moved_to_a_variable() {
    for (servers, message, fix) in [
        (
            r#"{"github": {"command": "npx", "env": {"GITHUB_PERSONAL_ACCESS_TOKEN": "ghp_1a2b3c4d5e6f"}}}"#,
            "server github keeps a secret in the file: env GITHUB_PERSONAL_ACCESS_TOKEN",
            Some(
                "replace it with ${GITHUB_PERSONAL_ACCESS_TOKEN}, then export that variable where you run gemini",
            ),
        ),
        (
            r#"{"docs": {"httpUrl": "https://mcp.example.com/mcp", "headers": {"Authorization": "Bearer docs-1a2b3c"}}}"#,
            "server docs keeps a secret in the file: header Authorization",
            None,
        ),
        // Every literal header value counts as a secret (M7 spec §7.4).
        (
            r#"{"docs": {"httpUrl": "https://mcp.example.com/mcp", "headers": {"X-Team": "reviewers"}}}"#,
            "server docs keeps a secret in the file: header X-Team",
            None,
        ),
        (
            r#"{"docs": {"httpUrl": "https://mcp.example.com/mcp?api_key=docs-1a2b3c"}}"#,
            "server docs has a credential in its url",
            None,
        ),
    ] {
        assert_eq!(
            rows(&with_servers(servers)),
            [row(message, fix)],
            "{servers}"
        );
    }
    let agent = listed(&workspace(&with_servers(
        r#"{"github": {"command": "npx", "env": {"GITHUB_PERSONAL_ACCESS_TOKEN": "${GITHUB_PERSONAL_ACCESS_TOKEN}"}}}"#,
    )));
    assert_eq!(agent.unsupported, []);
    assert_eq!(agent.warnings, []);
    assert_eq!(
        agent.tools,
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
}

#[test]
fn says_which_skill_folders_cant_be_imported() {
    let fs = workspace(&settings("default"));
    fs.set(&format!("{W}/.agents/skills/notes/README.md"), "Notes.\n");
    fs.set_symlink(&format!("{W}/.agents/skills/linked"), "/opt/skills/linked");
    let agent = listed(&fs);
    assert_eq!(
        agent.unsupported,
        [
            Unsupported::new(
                ".agents/skills/linked",
                "is a symbolic link, and Escadre copies files"
            )
            .with_fix("replace it with the file it points to, or remove it"),
            Unsupported::new(".agents/skills/notes", "has no SKILL.md")
                .with_fix("add one, or remove the folder"),
        ]
    );
    assert_eq!(agent.skills, []);
    assert_eq!(
        agent.files,
        [
            format!("file:{W}/GEMINI.md"),
            format!("file:{SETTINGS}"),
            format!("file:{W}/.agents/skills/linked"),
            format!("file:{W}/.agents/skills/notes/README.md"),
        ]
    );
}

/// Fake tokens of the shapes DECISIONS 74 knows.
const TOKEN: &str = "ghp_testtoken0123456789";
const TOOL_SHAPED: &str = "sk-testtoken9x4z";
const NOT_SHOWN: &str = "(it looks like it holds a secret, so it isn't shown)";

/// Nothing `list` says holds a fake token, nor any name it would write to `escadre.yaml`: a
/// right, a tool, an env key or a header. A blocked agent's values are never written.
fn shows_no_token(agent: &ImportedAgent) {
    let names: Vec<String> = agent
        .tools
        .iter()
        .flat_map(|tool| {
            let keys: Vec<String> = match tool {
                ToolSpec::Stdio { env, .. } => env.keys().cloned().collect(),
                ToolSpec::Http { headers, .. } => headers.keys().cloned().collect(),
            };
            std::iter::once(tool.name().to_string()).chain(keys)
        })
        .collect();
    let said = format!(
        "{:?} {:?} {names:?} {:?} {:?}",
        agent.unsupported, agent.warnings, agent.rights, agent.files
    );
    assert!(!said.contains("testtoken"), "{said}");
}

#[test]
fn never_quotes_settings_text_that_looks_like_a_secret() {
    for (text, message, fix) in [
        (
            format!(
                r#"{{"ui": {{}}, "{TOKEN}": 1, "general": {{"defaultApprovalMode": "default"}}}}"#
            ),
            format!("holds settings Escadre doesn't manage: ui {NOT_SHOWN}"),
            LEAVE_OUT,
        ),
        (
            format!(r#"{{"general": {{"defaultApprovalMode": "default", "{TOKEN}": 1}}}}"#),
            format!("holds settings Escadre doesn't manage {NOT_SHOWN}"),
            LEAVE_OUT,
        ),
        (
            format!(r#"{{"general": {{"defaultApprovalMode": "{TOKEN}"}}}}"#),
            format!("sets general.defaultApprovalMode {NOT_SHOWN}"),
            LEAVE_OUT,
        ),
        (
            format!(r#"{{"general": {{"defaultApprovalMode": "plan.{TOKEN}"}}}}"#),
            format!("sets general.defaultApprovalMode {NOT_SHOWN}"),
            LEAVE_OUT,
        ),
        (
            with_servers(&format!(
                r#"{{"github": {{"command": "npx", "{TOKEN}": 1}}}}"#
            )),
            format!("server github uses settings Escadre doesn't manage {NOT_SHOWN}"),
            REMOVE,
        ),
        (
            with_servers(&format!(
                r#"{{"github": {{"command": "npx", "env": {{"{TOKEN}": "${{GITHUB_TOKEN}}"}}}}}}"#
            )),
            format!("server github keeps a secret in the file: env {NOT_SHOWN}"),
            "rename that env key, then rerun escadre import",
        ),
        // A token after a dot counts too (DECISIONS 94).
        (
            with_servers(&format!(
                r#"{{"github": {{"command": "npx", "env": {{"X.{TOKEN}": "debug"}}}}}}"#
            )),
            format!("server github keeps a secret in the file: env {NOT_SHOWN}"),
            "rename that env key, then rerun escadre import",
        ),
        (
            with_servers(&format!(
                r#"{{"docs": {{"httpUrl": "https://mcp.example.com/mcp", "headers": {{"{TOKEN}": "reviewers"}}}}}}"#
            )),
            format!("server docs keeps a secret in the file: header {NOT_SHOWN}"),
            "rename that header, then rerun escadre import",
        ),
        (
            with_servers(&format!(
                r#"{{"docs": {{"httpUrl": "https://mcp.example.com/mcp", "headers": {{"X.{TOKEN}": "reviewers"}}}}}}"#
            )),
            format!("server docs keeps a secret in the file: header {NOT_SHOWN}"),
            "rename that header, then rerun escadre import",
        ),
    ] {
        let agent = listed(&workspace(&text));
        assert_eq!(agent.unsupported, [row(&message, Some(fix))], "{text}");
        shows_no_token(&agent);
    }
    // A `$` before a token: the secret first, then the `$` row, which hides the token too.
    let agent = listed(&workspace(&with_servers(&format!(
        r#"{{"github": {{"command": "npx", "env": {{"CACHE": "${TOKEN}"}}}}}}"#
    ))));
    assert_eq!(
        agent.unsupported,
        [
            row(
                "server github keeps a secret in the file: env CACHE",
                Some("replace it with ${CACHE}, then export that variable where you run gemini"),
            ),
            row(
                &format!("server github uses a $ that gemini-cli expands in env CACHE {NOT_SHOWN}"),
                Some("use ${NAME} here, then export that variable where you run gemini"),
            ),
        ]
    );
    shows_no_token(&agent);
    // A command by absolute path is quoted only when it doesn't look like a secret.
    let agent = listed(&workspace(&with_servers(&format!(
        r#"{{"github": {{"command": "/opt/{TOKEN}/github-mcp"}}}}"#
    ))));
    assert_eq!(agent.unsupported, []);
    assert_eq!(
        agent.warnings,
        [Diagnostic::warning(
            "import/absolute-command",
            format!("tools.github.command runs a command by absolute path {NOT_SHOWN}"),
        )
        .with_fix("use the command's name if it's on PATH")]
    );
    assert!(!format!("{:?}", agent.warnings).contains("testtoken"));
}

#[test]
fn says_how_to_write_a_dollar_that_isnt_a_variable_name() {
    // Lowercase, a password with a $ in it, or a ${ Escadre doesn't read as a whole ${NAME}.
    for env in [
        r#"{"CACHE": "$cache"}"#,
        r#"{"CACHE": "${CACHE:-/tmp}"}"#,
        r#"{"CACHE": "${CACHE"}"#,
    ] {
        let key = "CACHE";
        let agent = listed(&workspace(&with_servers(&format!(
            r#"{{"github": {{"command": "npx", "env": {env}}}}}"#
        ))));
        assert_eq!(
            agent.unsupported,
            [row(
                &format!("server github uses a $ that gemini-cli expands in env {key}"),
                Some(
                    "use ${NAME} with uppercase letters, digits and underscores if it's a variable, or remove the $"
                ),
            )],
            "{env}"
        );
        let said = format!("{:?}", agent.unsupported);
        for part in ["cache", "Wd9x", "/tmp"] {
            assert!(!said.contains(part), "{said}");
        }
    }
}

#[test]
fn refuses_a_server_name_escadre_cant_use_and_leaves_its_server_out() {
    let agent = listed(&workspace(&with_servers(&format!(
        r#"{{"Git Hub": {{"command": "npx", "excludeTools": ["merge_pull_request"]}}, "shell": {{"command": "sh"}}, "{TOOL_SHAPED}": {{"httpUrl": "https://mcp.example.com/mcp"}}, "x.{TOKEN}": {{"command": "npx"}}, "github": {{"command": "npx", "excludeTools": ["delete_branch"]}}}}"#
    ))));
    let rename = "rename it with lowercase letters, digits and dashes (not shell, files or web)";
    assert_eq!(
        agent.unsupported,
        [
            row(
                "has a server name Escadre can't use: \"Git Hub\"",
                Some(rename)
            ),
            row(
                "has a server name Escadre can't use: \"shell\"",
                Some(rename)
            ),
            row(
                &format!("has a server name Escadre can't use {NOT_SHOWN}"),
                Some(rename)
            ),
            // DECISIONS 100: a token after a dot too.
            row(
                &format!("has a server name Escadre can't use {NOT_SHOWN}"),
                Some(rename)
            ),
        ]
    );
    assert_eq!(agent.tools, [stdio("github", "npx", &[], &[])]);
    assert_eq!(agent.rights.deny, ["github.delete_branch"]);
    shows_no_token(&agent);
}

#[test]
fn refuses_excluded_tools_it_cant_turn_into_denies() {
    let agent = listed(&workspace(&with_servers(&format!(
        r#"{{"github": {{"command": "npx", "excludeTools": ["merge_pull_request", "delete branch", "*", "", "{TOKEN}", "{TOOL_SHAPED}", "x.{TOKEN}"]}}}}"#
    ))));
    let secret = row(
        "server github lists a tool that looks like it holds a secret, so it isn't shown",
        Some(
            "if it holds a secret, remove it from the tool's settings and add it to escadre.yaml as a variable; otherwise leave this agent out of Escadre for now",
        ),
    );
    assert_eq!(
        agent.unsupported,
        [
            row(
                "server github excludes a tool name Escadre can't deny: \"delete branch\"",
                Some(LEAVE_OUT)
            ),
            row(
                "server github excludes a tool name Escadre can't deny: \"*\"",
                Some(LEAVE_OUT)
            ),
            row(
                "server github excludes a tool name Escadre can't deny: \"\"",
                Some(LEAVE_OUT)
            ),
            secret,
        ]
    );
    // Only a name M1's right grammar accepts, and that doesn't look like a secret, is a deny.
    assert_eq!(agent.rights.deny, ["github.merge_pull_request"]);
    shows_no_token(&agent);
}

#[test]
fn refuses_secrets_in_args_and_next_to_references_and_warns_of_a_query_string() {
    for (servers, message, fix) in [
        (
            r#"{"github": {"command": "npx", "args": ["--api-key", "abc123def456"]}}"#,
            "server github keeps a secret in its args: --api-key",
            Some("pass it through an environment variable, then rerun escadre import"),
        ),
        (
            r#"{"github": {"command": "npx", "env": {"GITHUB_API_URL": "${GITHUB_HOST}ghp_testtoken0123456789"}}}"#,
            "server github keeps a secret in the file: env GITHUB_API_URL",
            Some(
                "replace it with ${GITHUB_API_URL}, then export that variable where you run gemini",
            ),
        ),
        // A secret's name makes any literal value a secret, token-shaped or not.
        (
            r#"{"github": {"command": "npx", "env": {"DB_PASSWORD": "correct-horse"}}}"#,
            "server github keeps a secret in the file: env DB_PASSWORD",
            Some("replace it with ${DB_PASSWORD}, then export that variable where you run gemini"),
        ),
        (
            r#"{"github": {"command": "npx", "env": {"LOG_LEVEL": "ghp_testtoken0123456789"}}}"#,
            "server github keeps a secret in the file: env LOG_LEVEL",
            Some("replace it with ${LOG_LEVEL}, then export that variable where you run gemini"),
        ),
        (
            r#"{"docs": {"httpUrl": "https://mcp.example.com/mcp", "headers": {"X-Team": "${TEAM} reviewers"}}}"#,
            "server docs reads a variable in headers, which gemini-cli doesn't expand",
            None,
        ),
    ] {
        let agent = listed(&workspace(&with_servers(servers)));
        assert_eq!(agent.unsupported[0], row(message, fix), "{servers}");
        shows_no_token(&agent);
    }
    // A secret is a row, never also text that stays in escadre.yaml.
    let agent = listed(&workspace(&with_servers(
        r#"{"github": {"command": "npx", "env": {"GITHUB_TOKEN": "correct-horse"}}}"#,
    )));
    assert_eq!(agent.warnings, []);
    // Text next to a reference stays as text, and so does a query string.
    let agent = listed(&workspace(&with_servers(
        r#"{"github": {"command": "npx", "env": {"GITHUB_API_URL": "https://${GITHUB_HOST}/api/v3"}}, "docs": {"httpUrl": "https://mcp.example.com/mcp?team=reviewers"}}"#,
    )));
    assert_eq!(agent.unsupported, []);
    assert_eq!(
        agent.warnings,
        [
            Diagnostic::warning(
                "import/literal-value",
                "tools.github.env.GITHUB_API_URL stays as text in escadre.yaml",
            )
            .with_fix("make it a variable if it's a secret"),
            Diagnostic::warning(
                "import/literal-value",
                "tools.docs.url stays as text in escadre.yaml"
            )
            .with_fix("make it a variable if it's a secret"),
        ]
    );
}

#[test]
fn blocks_only_the_workspace_whose_files_it_cant_read() {
    let fs = MemoryFs::new();
    fs.set_symlink(&format!("{W}/GEMINI.md"), "GEMINI.md");
    fs.set_symlink(SETTINGS, "settings.json");
    let other = "/home/me/agents/triage";
    fs.set(&format!("{other}/GEMINI.md"), GEMINI_MD);
    fs.set(
        &format!("{other}/.gemini/settings.json"),
        &settings("default"),
    );
    let agents = list_paths(&fs, &[W, other]);
    assert_eq!(agents.len(), 2, "{agents:?}");
    assert_eq!(
        agents[0].unsupported,
        [
            Unsupported::new("GEMINI.md", "can't be read")
                .with_fix("make GEMINI.md a readable file, or remove it"),
            Unsupported::new(LABEL, "can't be read")
                .with_fix("make .gemini/settings.json a readable file, or remove it"),
        ]
    );
    assert_eq!(
        agents[0].files,
        [format!("file:{W}/GEMINI.md"), format!("file:{SETTINGS}")]
    );
    assert_eq!(agents[1].name, "triage");
    assert_eq!(agents[1].unsupported, []);
}

#[test]
fn names_a_secret_that_holds_a_dollar_as_a_secret_first() {
    let grammar = "use ${NAME} with uppercase letters, digits and underscores if it's a variable, or remove the $";
    for (env, key, dollar, fix) in [
        // A secret's name: any literal value, a `$` in it or not.
        (
            r#"{"DB_PASSWORD": "p$Wd9xKq2LmZ7vB4"}"#,
            "DB_PASSWORD",
            "server github uses a $ that gemini-cli expands in env DB_PASSWORD".to_string(),
            grammar.to_string(),
        ),
        (
            r#"{"GITHUB_TOKEN": "abc123$HOME"}"#,
            "GITHUB_TOKEN",
            "server github uses $HOME, which Escadre writes as ${HOME}".to_string(),
            "write it as ${HOME}".to_string(),
        ),
        // A token beside a `$`, or inside a default.
        (
            r#"{"CACHE": "ghp_testtoken0123456789$HOME"}"#,
            "CACHE",
            "server github uses $HOME, which Escadre writes as ${HOME}".to_string(),
            "write it as ${HOME}".to_string(),
        ),
        (
            r#"{"CACHE": "${HOST:-ghp_testtoken0123456789}"}"#,
            "CACHE",
            "server github uses a $ that gemini-cli expands in env CACHE".to_string(),
            grammar.to_string(),
        ),
    ] {
        let agent = listed(&workspace(&with_servers(&format!(
            r#"{{"github": {{"command": "npx", "env": {env}}}}}"#
        ))));
        assert_eq!(
            agent.unsupported,
            [
                row(
                    &format!("server github keeps a secret in the file: env {key}"),
                    Some(&format!(
                        "replace it with ${{{key}}}, then export that variable where you run gemini"
                    )),
                ),
                row(&dollar, Some(&fix)),
            ],
            "{env}"
        );
        let said = format!("{:?}", agent.unsupported);
        for part in ["Wd9x", "abc123", "testtoken"] {
            assert!(!said.contains(part), "{said}");
        }
    }
    // A secret's name reading a variable Gemini CLI expands is a variable, not a secret.
    let agent = listed(&workspace(&with_servers(
        r#"{"github": {"command": "npx", "env": {"GITHUB_TOKEN": "$GITHUB_PAT"}}}"#,
    )));
    assert_eq!(
        agent.unsupported,
        [row(
            "server github uses $GITHUB_PAT, which Escadre writes as ${GITHUB_PAT}",
            Some("write it as ${GITHUB_PAT}"),
        )]
    );
}

#[test]
fn refuses_a_server_that_sets_two_transports() {
    for (server, both) in [
        (
            r#"{"command": "npx", "httpUrl": "https://mcp.example.com/mcp"}"#,
            "command and httpUrl",
        ),
        (
            r#"{"command": "npx", "url": "https://mcp.example.com/sse"}"#,
            "command and url",
        ),
        (
            r#"{"httpUrl": "https://mcp.example.com/mcp", "url": "https://mcp.example.com/sse"}"#,
            "httpUrl and url",
        ),
    ] {
        let agent = listed(&workspace(&with_servers(&format!(
            r#"{{"github": {server}}}"#
        ))));
        assert_eq!(
            agent.unsupported,
            [row(
                &format!("server github sets both {both}"),
                Some("keep the one the server uses, then rerun escadre import"),
            )],
            "{server}"
        );
        assert_eq!(agent.tools, [], "{server}");
    }
}

#[test]
fn reads_a_blank_settings_file_as_holding_nothing() {
    for text in ["", "  \n"] {
        assert_eq!(
            rows(text),
            [row(
                "has no general.defaultApprovalMode, and Escadre always writes it",
                Some(r#"set general.defaultApprovalMode to "default""#)
            )],
            "{text:?}"
        );
    }
}
