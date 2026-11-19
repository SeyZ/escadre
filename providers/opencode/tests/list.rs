//! What `import` lists for `opencode` (M8 spec §6.9, §3.5; M7 spec §7.2, §7.4): only the `--path`
//! directories that hold `opencode.json` or `AGENTS.md`, each turned back into its agent, and a
//! fixture per row of §6.9's table. Every run lists through a read-only file system.

mod common;

use std::collections::BTreeMap;

use common::*;
use escadre_opencode::Opencode;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, Diagnostic, FileSystem, ImportedAgent, ImportedRights, ListContext, Provider,
    ProviderContext, ReadOnlyFs, ToolSpec, Unsupported,
};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};

const LEAVE_OUT: &str = "leave this agent out of Escadre for now";
const REMOVE: &str = "remove them, then rerun escadre import";
const STRICTER: &str = "give them the stricter level, then rerun escadre import";

fn list_at(fs: &MemoryFs, paths: &[&str]) -> Vec<ImportedAgent> {
    let read_only = ReadOnlyFs::new(fs, "opencode", "listing");
    let agents = Opencode
        .list(&ListContext {
            host: ProviderContext {
                fs: &read_only,
                home: "/home/me".into(),
                env: BTreeMap::new(),
                env_present: Default::default(),
                http: None,
                account: None,
                system_root: "/".into(),
                state: None,
            },
            paths: paths.iter().map(|p| p.to_string()).collect(),
        })
        .unwrap();
    assert!(fs.ops().is_empty(), "list wrote or removed something");
    agents
}

/// The one agent `--path W` lists.
fn listed(fs: &MemoryFs) -> ImportedAgent {
    let mut agents = list_at(fs, &[W]);
    assert_eq!(agents.len(), 1);
    agents.remove(0)
}

/// A file system holding what `apply` writes for `agent`.
fn applied(agent: &AgentSpec) -> MemoryFs {
    let fs = MemoryFs::new();
    for resource in render(agent) {
        fs.set(
            resource.id.strip_prefix("file:").unwrap(),
            &resource.content,
        );
    }
    fs
}

/// `import/literal-value` for a value at `path` that stays as text.
fn stays_text(path: &str) -> Diagnostic {
    Diagnostic::warning(
        "import/literal-value",
        format!("{path} stays as text in escadre.yaml"),
    )
    .with_fix("make it a variable if it's a secret")
}

fn strings(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| n.to_string()).collect()
}

fn in_w(label: &str) -> String {
    format!("{W}/{label}")
}

#[test]
fn turns_the_workspace_escadre_wrote_back_into_its_agent() {
    let fs = applied(&example());
    assert_eq!(
        listed(&fs),
        ImportedAgent {
            name: "reviewer".into(),
            identity: W.into(),
            native: "~/agents/reviewer".into(),
            name_is_native: true,
            workspace: Some(W.into()),
            model: Some("anthropic/claude-sonnet-4-20250514".into()),
            role: "You review pull requests.\n".into(),
            skills: vec![code_review()],
            tools: vec![github(), docs()],
            rights: ImportedRights {
                allow: strings(&["github.get_pull_request"]),
                ask: strings(&["files.write", "github.add_issue_comment"]),
                deny: strings(&["shell", "web.fetch", "web.search"]),
            },
            files: vec![
                id("AGENTS.md"),
                id("opencode.json"),
                id(".opencode/skills/code-review/SKILL.md"),
            ],
            warnings: vec![stays_text("tools.github.args")],
            ..ImportedAgent::default()
        }
    );
}

#[test]
fn lists_only_the_path_directories_that_hold_opencode_json_or_agents_md() {
    let fs = MemoryFs::new();
    fs.set("/home/me/agents/a/AGENTS.md", "A.\n");
    fs.set("/home/me/agents/b/opencode.json", "{}\n");
    fs.set("/home/me/agents/c/README.md", "C.\n");
    fs.set("/home/me/agents/c/.opencode/opencode.json", "{}\n");
    fs.set("/home/me/.config/opencode/opencode.json", "{}\n");
    fs.set("agents/r/AGENTS.md", "R.\n");
    assert_eq!(list_at(&fs, &[]), vec![], "nothing without --path");
    let names: Vec<String> = list_at(
        &fs,
        &[
            "/home/me/agents/a",
            "/home/me/agents/c",
            "agents/b",
            "agents/r",
            "/home/me/agents/b/",
            "/home/me/agents/a/",
            "/home/me/agents/missing",
        ],
    )
    .into_iter()
    .map(|a| a.name)
    .collect();
    assert_eq!(
        names,
        ["a", "b"],
        "each directory once, relative paths and directories without either file skipped"
    );
}

#[test]
fn names_the_agent_after_default_agent_when_it_names_an_entry() {
    let fs = applied(&AgentSpec {
        name: "helper".into(),
        ..example()
    });
    let agent = listed(&fs);
    assert_eq!(
        (agent.name.as_str(), agent.name_is_native),
        ("helper", true)
    );
    assert_eq!(agent.unsupported, vec![]);

    let no_default = Unsupported::new(
        "opencode.json",
        "has no default_agent, and Escadre writes one named after the agent",
    )
    .with_fix("add an agent entry with \"mode\": \"primary\" and set default_agent to its name");
    let odd = "/home/me/agents/Code Reviewer";
    for (case, text) in [
        (
            "no default_agent",
            edited(|c| drop(c.shift_remove("default_agent"))),
        ),
        (
            "default_agent naming no entry",
            edited(|c| drop(c.insert("default_agent".into(), json!("helper")))),
        ),
        (
            "default_agent outside M1's grammar",
            edited(|c| {
                c.insert("default_agent".into(), json!("Reviewer"));
                let entry = c["agent"]["reviewer"].clone();
                c.insert("agent".into(), json!({ "Reviewer": entry }));
            }),
        ),
        (
            "default_agent that isn't a string",
            edited(|c| drop(c.insert("default_agent".into(), json!(["reviewer"])))),
        ),
    ] {
        let fs = MemoryFs::new();
        fs.set(&format!("{odd}/AGENTS.md"), AGENTS_MD);
        fs.set(&format!("{odd}/opencode.json"), &text);
        let agent = list_at(&fs, &[odd]).remove(0);
        assert_eq!(
            (
                agent.name.as_str(),
                agent.name_is_native,
                agent.native.as_str()
            ),
            ("code-reviewer", false, "~/agents/Code Reviewer"),
            "{case}"
        );
        assert_eq!(agent.unsupported, vec![no_default.clone()], "{case}");
    }
    let fs = MemoryFs::new();
    fs.set(&format!("{odd}/AGENTS.md"), AGENTS_MD);
    let agent = list_at(&fs, &[odd]).remove(0);
    assert_eq!(agent.name, "code-reviewer");
    assert_eq!(agent.files, vec![format!("file:{odd}/AGENTS.md")]);
    assert_eq!(
        agent.unsupported,
        vec![no_default],
        "a workspace without opencode.json has no default agent"
    );
}

/// The §6.3 example's `opencode.json`, changed by `edit`.
fn edited(edit: impl FnOnce(&mut Map<String, Value>)) -> String {
    let Value::Object(mut config) = serde_json::from_str(&config(&example())).unwrap() else {
        panic!("opencode.json isn't an object");
    };
    edit(&mut config);
    serde_json::to_string_pretty(&config).unwrap() + "\n"
}

/// The example's files in `W`, with `opencode.json` holding `text`.
fn with_config(text: &str) -> MemoryFs {
    let fs = applied(&example());
    fs.set(&in_w("opencode.json"), text);
    fs
}

fn rows(text: &str) -> Vec<Unsupported> {
    listed(&with_config(text)).unsupported
}

fn row(message: &str, fix: &str) -> Unsupported {
    Unsupported::new("opencode.json", message).with_fix(fix)
}

/// `permission` of the example's `opencode.json`, changed by `edit`.
fn permission_edited(edit: impl FnOnce(&mut Map<String, Value>)) -> String {
    edited(|c| edit(c["permission"].as_object_mut().unwrap()))
}

/// The `opencode.json` of an agent with every built-in allowed and `github` kept, its
/// `permission` set to `permission`.
fn open_with(permission: Value) -> String {
    let agent = AgentSpec {
        tools: vec![github()],
        rights: at_levels(&allowing_all_but(&[]), &[("github.*", "allow")]),
        ..reviewer()
    };
    let Value::Object(mut config) = serde_json::from_str(&config(&agent)).unwrap() else {
        panic!("opencode.json isn't an object");
    };
    assert!(!config.contains_key("permission"));
    let mcp = config.shift_remove("mcp").unwrap();
    config.insert("permission".into(), permission);
    config.insert("mcp".into(), mcp);
    serde_json::to_string_pretty(&config).unwrap() + "\n"
}

#[test]
fn says_when_agents_md_is_missing() {
    let fs = applied(&example());
    fs.delete(&in_w("AGENTS.md"));
    let agent = listed(&fs);
    assert_eq!(agent.role, "");
    assert_eq!(
        agent.unsupported,
        vec![
            Unsupported::new("AGENTS.md", "is missing, and Escadre writes the role there")
                .with_fix("create it with the agent's instructions")
        ]
    );
}

#[test]
fn gives_only_line_and_column_for_opencode_json_that_doesn_t_parse() {
    for (text, line, column) in [
        (
            "{\n  \"default_agent\": \"reviewer\",\n  \"agent\": ,\n}\n",
            3,
            12,
        ),
        ("{\n  \"default_agent\": reviewer\n}\n", 2, 20),
        ("[\"reviewer\"]\n", 1, 1),
    ] {
        let fs = with_config(text);
        let agent = listed(&fs);
        assert_eq!(
            (agent.name.as_str(), agent.name_is_native),
            ("reviewer", false),
            "{text}"
        );
        assert_eq!(
            agent.unsupported,
            vec![row(
                &format!("isn't valid JSON (line {line}, column {column})"),
                "fix it, then rerun escadre import"
            )],
            "{text}"
        );
        assert!(agent.files.contains(&id("opencode.json")));
    }
}

#[test]
fn reads_opencode_json_with_comments_and_trailing_commas() {
    let text = edited(|_| {})
        .replacen("{\n", "{\n  // mine\n", 1)
        .replacen(
            "\"mode\": \"primary\",",
            "\"mode\": \"primary\", /* the agent */",
            1,
        );
    let text = text.replacen("\"docs_*\": \"ask\"", "\"docs_*\": \"ask\",", 1);
    let agent = listed(&with_config(&text));
    assert_eq!(agent.unsupported, vec![]);
    assert_eq!(agent.name, "reviewer");
}

#[test]
fn names_the_settings_escadre_doesn_t_manage_in_file_order() {
    let cases = [
        (
            edited(|c| {
                c.insert("theme".into(), json!("dark"));
                c.insert("instructions".into(), json!(["CONTRIBUTING.md"]));
            }),
            row(
                "holds settings Escadre doesn't manage: theme, instructions",
                REMOVE,
            ),
        ),
        (
            edited(|c| {
                c["agent"]["reviewer"]["temperature"] = json!(0.2);
                c["agent"]["build"] = json!({ "permission": { "bash": "deny" } });
            }),
            row(
                "holds settings Escadre doesn't manage: agent.reviewer.temperature, agent.build",
                LEAVE_OUT,
            ),
        ),
        (
            edited(|c| drop(c.insert("tools".into(), json!({ "bash": false })))),
            row("holds settings Escadre doesn't manage: tools", LEAVE_OUT),
        ),
        (
            edited(|c| c["agent"]["reviewer"]["permission"] = json!({ "edit": "deny" })),
            row(
                "holds settings Escadre doesn't manage: agent.reviewer.permission",
                LEAVE_OUT,
            ),
        ),
    ];
    for (text, expected) in cases {
        assert_eq!(rows(&text), vec![expected], "{text}");
    }
}

#[test]
fn says_when_the_agent_s_description_or_mode_isn_t_escadre_s() {
    let differs = row(
        "describes agent reviewer differently from what Escadre writes",
        "set its description and mode to what escadre plan shows",
    );
    for text in [
        edited(|c| c["agent"]["reviewer"]["mode"] = json!("all")),
        edited(|c| {
            drop(
                c["agent"]["reviewer"]
                    .as_object_mut()
                    .unwrap()
                    .shift_remove("mode"),
            )
        }),
        edited(|c| c["agent"]["reviewer"]["description"] = json!("Reviews pull requests.")),
        edited(|c| {
            c["agent"]["reviewer"]["description"] =
                json!("Managed by Escadre. Edit escadre.yaml instead.")
        }),
        edited(|c| c["agent"]["reviewer"]["model"] = json!({ "id": "sonnet" })),
        edited(|c| c["agent"]["reviewer"] = json!("primary")),
    ] {
        assert_eq!(rows(&text), vec![differs.clone()], "{text}");
    }
}

#[test]
fn says_which_rules_escadre_can_t_express() {
    let cases = [
        (
            permission_edited(|p| drop(p.insert("bash".into(), json!({ "git *": "allow" })))),
            row(
                "has a rule Escadre can't express: bash {\"git *\": \"allow\"}",
                "remove it, then rerun escadre import",
            ),
        ),
        (
            permission_edited(|p| {
                p.insert("edit".into(), json!({ "*.env": "deny", "*": "ask" }));
            }),
            row(
                "has a rule Escadre can't express: edit {\"*.env\": \"deny\", \"*\": \"ask\"}",
                LEAVE_OUT,
            ),
        ),
        (
            permission_edited(|p| drop(p.insert("external_directory".into(), json!("deny")))),
            row(
                "has a rule Escadre can't express: external_directory \"deny\"",
                LEAVE_OUT,
            ),
        ),
        (
            permission_edited(|p| drop(p.insert("question".into(), json!("allow")))),
            row(
                "has a rule Escadre can't express: question \"allow\"",
                "remove it, then rerun escadre import",
            ),
        ),
        (
            permission_edited(|p| drop(p.insert("github_get_*".into(), json!("ask")))),
            row(
                "has a rule Escadre can't express: github_get_* \"ask\"",
                LEAVE_OUT,
            ),
        ),
        (
            permission_edited(|p| drop(p.insert("webfetch".into(), json!("never")))),
            row(
                "has a rule Escadre can't express: webfetch \"never\"",
                "remove it, then rerun escadre import",
            ),
        ),
    ];
    for (text, expected) in cases {
        assert_eq!(rows(&text), vec![expected], "{text}");
    }
}

#[test]
fn says_which_keys_escadre_writes_differently() {
    let cases = [
        (
            permission_edited(|p| drop(p.insert("read".into(), json!("deny")))),
            vec![row(
                "sets read, glob, grep, list and lsp to different levels, and Escadre writes one level for files.read",
                STRICTER,
            )],
        ),
        (
            permission_edited(|p| drop(p.shift_remove("task"))),
            vec![row(
                "has no task deny, and Escadre writes one for an agent with rules",
                STRICTER,
            )],
        ),
        (
            permission_edited(|p| drop(p.insert("bash".into(), json!("allow")))),
            vec![row(
                "allows bash explicitly, and Escadre writes nothing for an allowed shell",
                STRICTER,
            )],
        ),
        (
            permission_edited(|p| drop(p.insert("codesearch".into(), json!("ask")))),
            vec![row(
                "has no codesearch deny, and Escadre writes the stricter of files.read's and web.search's levels there",
                STRICTER,
            )],
        ),
        (
            permission_edited(|p| drop(p.shift_remove("github_*"))),
            vec![row(
                "allows github_get_pull_request explicitly, and Escadre writes nothing for an allowed github.get_pull_request",
                STRICTER,
            )],
        ),
        (
            permission_edited(|p| drop(p.insert("docs_*".into(), json!("allow")))),
            vec![row(
                "allows docs_* explicitly, and Escadre writes nothing for an allowed docs.*",
                STRICTER,
            )],
        ),
        (
            open_with(json!({ "task": "deny" })),
            vec![row(
                "sets task to deny, and Escadre writes it only for an agent with rules",
                STRICTER,
            )],
        ),
        (
            open_with(json!({ "read": "allow", "lsp": "allow" })),
            vec![row(
                "allows read and lsp explicitly, and Escadre writes nothing for an allowed files.read",
                STRICTER,
            )],
        ),
        (
            open_with(json!({ "codesearch": "deny", "task": "deny" })),
            vec![
                row(
                    "describes agent reviewer differently from what Escadre writes",
                    "set its description and mode to what escadre plan shows",
                ),
                row(
                    "sets codesearch to deny, and Escadre writes nothing there while files.read and web.search are allowed",
                    STRICTER,
                ),
            ],
        ),
    ];
    for (text, expected) in cases {
        assert_eq!(rows(&text), expected, "{text}");
    }
}

#[test]
fn says_which_server_settings_escadre_doesn_t_manage() {
    let server = |name: &str, edit: fn(&mut Map<String, Value>)| {
        let name = name.to_string();
        edited(move |c| edit(c["mcp"][&name].as_object_mut().unwrap()))
    };
    let cases = [
        (
            server("github", |s| {
                s.insert("enabled".into(), json!(true));
                s.insert("timeout".into(), json!(5000));
            }),
            row(
                "server github uses settings Escadre doesn't manage: enabled, timeout",
                REMOVE,
            ),
        ),
        (
            server("github", |s| drop(s.insert("enabled".into(), json!(false)))),
            row(
                "server github uses settings Escadre doesn't manage: enabled",
                LEAVE_OUT,
            ),
        ),
        (
            server("docs", |s| drop(s.insert("type".into(), json!("sse")))),
            row(
                "server docs uses settings Escadre doesn't manage: type \"sse\"",
                REMOVE,
            ),
        ),
        (
            server("github", |s| drop(s.insert("command".into(), json!("npx")))),
            row(
                "server github uses settings Escadre doesn't manage: command",
                REMOVE,
            ),
        ),
        (
            edited(|c| c["mcp"]["jira"] = json!("npx jira")),
            row(
                "server jira isn't an object, so Escadre can't read it",
                "remove it, then rerun escadre import",
            ),
        ),
        (
            edited(|c| c["mcp"]["jira"] = json!({ "enabled": false })),
            row(
                "server jira uses settings Escadre doesn't manage: enabled",
                LEAVE_OUT,
            ),
        ),
    ];
    for (text, expected) in cases {
        assert_eq!(rows(&text), vec![expected], "{text}");
    }
}

#[test]
fn says_which_file_a_server_reads() {
    let text = edited(|c| {
        c["mcp"]["github"]["environment"]["GITHUB_PERSONAL_ACCESS_TOKEN"] = json!("{file:./token}")
    });
    assert_eq!(
        rows(&text),
        vec![row(
            "server github reads {file:./token}, which Escadre can't express",
            "use {env:NAME} instead"
        )]
    );
}

#[test]
fn asks_you_to_move_each_literal_secret_to_a_variable() {
    let cases = [
        (
            edited(|c| {
                c["mcp"]["github"]["environment"]["GITHUB_PERSONAL_ACCESS_TOKEN"] =
                    json!("ghp_example")
            }),
            vec![row(
                "server github keeps a secret in the file: environment GITHUB_PERSONAL_ACCESS_TOKEN",
                "replace it with {env:GITHUB_PERSONAL_ACCESS_TOKEN}, then export that variable where you run opencode",
            )],
        ),
        (
            edited(|c| {
                c["mcp"]["docs"]["headers"] =
                    json!({ "Authorization": "Bearer abc123", "X-Api-Key": "k-1" })
            }),
            vec![
                row(
                    "server docs keeps a secret in the file: header Authorization",
                    "replace it with Bearer {env:DOCS_TOKEN}, then export that variable where you run opencode",
                ),
                row(
                    "server docs keeps a secret in the file: header X-Api-Key",
                    "replace it with {env:DOCS_X_API_KEY}, then export that variable where you run opencode",
                ),
            ],
        ),
        (
            edited(|c| c["mcp"]["docs"]["headers"] = json!({ "X-Auth": "Bearer abc123" })),
            vec![row(
                "server docs keeps a secret in the file: header X-Auth",
                "replace it with {env:DOCS_X_AUTH}, then export that variable where you run opencode",
            )],
        ),
        (
            edited(|c| c["mcp"]["docs"]["url"] = json!("https://me:pw@mcp.example.com/mcp")),
            vec![row(
                "server docs has a credential in its url",
                "move it to a header that reads {env:DOCS_TOKEN}, then rerun escadre import",
            )],
        ),
    ];
    for (text, expected) in cases {
        assert_eq!(rows(&text), expected, "{text}");
    }
}

#[test]
fn says_which_skill_folders_escadre_can_t_copy() {
    let fs = applied(&example());
    fs.set(&in_w(".opencode/skills/x/notes.md"), "x");
    fs.set_symlink(&in_w(".opencode/skills/linked"), "/home/me/skills/linked");
    let agent = listed(&fs);
    assert_eq!(
        agent.unsupported,
        vec![
            Unsupported::new(
                ".opencode/skills/linked",
                "is a symbolic link, and Escadre copies files"
            )
            .with_fix("replace it with the file it points to, or remove it"),
            Unsupported::new(".opencode/skills/x", "has no SKILL.md")
                .with_fix("add one, or remove the folder"),
        ]
    );
    assert_eq!(agent.skills, vec![code_review()]);
    assert!(agent.files.contains(&id(".opencode/skills/x/notes.md")));
}

#[test]
fn reads_env_references_back_as_variables_in_every_field() {
    let tools = vec![
        ToolSpec::Stdio {
            name: "runner".into(),
            command: "${TOOLS}/bin/server".into(),
            args: vec!["--token".into(), "${API_TOKEN}".into()],
            env: IndexMap::from([
                ("URL".to_string(), "https://${HOST}/v1".to_string()),
                ("API_KEY".to_string(), "${RUNNER_KEY}".to_string()),
            ]),
        },
        ToolSpec::Http {
            name: "search".into(),
            url: "https://${SEARCH_HOST}/mcp?key=${SEARCH_KEY}".into(),
            headers: IndexMap::from([
                (
                    "Authorization".to_string(),
                    "Bearer ${SEARCH_TOKEN}".to_string(),
                ),
                ("X-Org".to_string(), "${ORG}".to_string()),
            ]),
        },
    ];
    let fs = applied(&AgentSpec {
        tools: tools.clone(),
        ..reviewer()
    });
    let text = fs.read(&in_w("opencode.json")).unwrap().unwrap();
    assert!(text.contains("\"{env:TOOLS}/bin/server\""));
    let agent = listed(&fs);
    assert_eq!(agent.tools, tools);
    assert_eq!(agent.unsupported, vec![]);
    assert_eq!(
        agent.warnings,
        vec![
            stays_text("tools.runner.env.URL"),
            stays_text("tools.runner.args")
        ],
        "only literal text warns, never a value that is only variables"
    );
}

#[test]
fn warns_about_literal_values_and_absolute_commands() {
    let text = edited(|c| {
        c["mcp"]["github"]["command"] = json!(["/usr/local/bin/github-mcp", "--stdio"]);
        c["mcp"]["github"]["environment"]["LOG_LEVEL"] = json!("debug");
    });
    let agent = listed(&with_config(&text));
    assert_eq!(agent.unsupported, vec![]);
    assert_eq!(
        agent.tools[0],
        ToolSpec::Stdio {
            name: "github".into(),
            command: "/usr/local/bin/github-mcp".into(),
            args: vec!["--stdio".into()],
            env: IndexMap::from([
                (
                    "GITHUB_PERSONAL_ACCESS_TOKEN".to_string(),
                    "${GITHUB_TOKEN}".to_string()
                ),
                ("LOG_LEVEL".to_string(), "debug".to_string()),
            ]),
        }
    );
    assert_eq!(
        agent.warnings,
        vec![
            stays_text("tools.github.env.LOG_LEVEL"),
            stays_text("tools.github.args"),
            Diagnostic::warning(
                "import/absolute-command",
                "tools.github.command is an absolute path (/usr/local/bin/github-mcp), so it only works where that file exists"
            )
            .with_fix("use the command's name if it's on PATH"),
        ]
    );
}

/// The rights `list` gives for the workspace `agent` renders.
fn rights_of(agent: AgentSpec) -> ImportedRights {
    let listed = listed(&applied(&agent));
    assert_eq!(listed.unsupported, vec![], "{:?}", agent.rights);
    listed.rights
}

fn imported(allow: &[&str], ask: &[&str], deny: &[&str]) -> ImportedRights {
    ImportedRights {
        allow: strings(allow),
        ask: strings(ask),
        deny: strings(deny),
    }
}

#[test]
fn maps_each_permission_key_back_to_its_right() {
    let all = allowing_all_but(&[]);
    let on = |tools: Vec<ToolSpec>, rights| AgentSpec {
        tools,
        rights,
        ..reviewer()
    };
    let cases = [
        (
            "everything allowed: nothing written, files.read never listed",
            on(vec![github()], at_levels(&all, &[("github.*", "allow")])),
            imported(
                &[
                    "shell",
                    "files.write",
                    "web.fetch",
                    "web.search",
                    "github.*",
                ],
                &[],
                &[],
            ),
        ),
        (
            "no rights: the unlisted settings come back asked, web.search denied",
            on(vec![], rights(&[], &[], &[])),
            imported(&[], &["shell", "files.write", "web.fetch"], &["web.search"]),
        ),
        (
            "websearch deny without webfetch is web.search not listed",
            on(vec![], at_levels(&allowing_all_but(&["web.search"]), &[])),
            imported(&["shell", "files.write", "web.fetch"], &[], &[]),
        ),
        (
            "the five read keys at one level",
            on(
                vec![],
                at_levels(&allowing_all_but(&["files.read"]), &[("files.read", "ask")]),
            ),
            imported(
                &["shell", "files.write", "web.fetch", "web.search"],
                &["files.read"],
                &[],
            ),
        ),
        (
            "files.read denied, web.search asked",
            on(
                vec![],
                at_levels(
                    &allowing_all_but(&["files.read", "web.search"]),
                    &[("files.read", "deny"), ("web.search", "ask")],
                ),
            ),
            imported(
                &["shell", "files.write", "web.fetch"],
                &["web.search"],
                &["files.read"],
            ),
        ),
        (
            "a per-tool allow after a stricter github_*",
            on(
                vec![github()],
                at_levels(
                    &all,
                    &[("github.*", "deny"), ("github.get_pull_request", "allow")],
                ),
            ),
            imported(
                &[
                    "shell",
                    "files.write",
                    "web.fetch",
                    "web.search",
                    "github.get_pull_request",
                ],
                &[],
                &["github.*"],
            ),
        ),
        (
            "github_* ask is github.* not listed",
            on(
                vec![github()],
                at_levels(&all, &[("github.add_issue_comment", "deny")]),
            ),
            imported(
                &["shell", "files.write", "web.fetch", "web.search"],
                &[],
                &["github.add_issue_comment"],
            ),
        ),
        (
            "an allowed server and an asked tool",
            on(
                vec![github()],
                at_levels(
                    &all,
                    &[("github.*", "allow"), ("github.add_issue_comment", "ask")],
                ),
            ),
            imported(
                &[
                    "shell",
                    "files.write",
                    "web.fetch",
                    "web.search",
                    "github.*",
                ],
                &["github.add_issue_comment"],
                &[],
            ),
        ),
    ];
    for (case, agent, expected) in cases {
        assert_eq!(rights_of(agent), expected, "{case}");
    }
}

#[test]
fn refuses_rules_for_a_server_mcp_doesn_t_define() {
    // §6.4 leaves a denied server out of `mcp`, so its rules can't come back as rights: the core
    // would need the tool `opencode.json` no longer defines (DECISIONS 103).
    let fs = applied(&AgentSpec {
        tools: vec![github()],
        rights: at_levels(
            &allowing_all_but(&[]),
            &[("github.*", "deny"), ("github.delete_repo", "deny")],
        ),
        ..reviewer()
    });
    let agent = listed(&fs);
    assert_eq!(agent.tools, vec![], "opencode.json doesn't define github");
    assert_eq!(
        agent.rights,
        imported(
            &["shell", "files.write", "web.fetch", "web.search"],
            &[],
            &[]
        ),
        "no right for a server it doesn't define"
    );
    assert_eq!(
        agent.unsupported,
        vec![
            row(
                "denies github_*, but mcp defines no server github",
                LEAVE_OUT
            ),
            row(
                "denies github_delete_repo, but mcp defines no server github",
                LEAVE_OUT
            ),
        ],
        "dropping a deny would widen, since another layer may define github"
    );
    let text = edited(|c| {
        let permission = c["permission"].as_object_mut().unwrap();
        permission.insert("jira_*".into(), json!("ask"));
        permission.insert("jira_search".into(), json!("allow"));
    });
    assert_eq!(
        rows(&text),
        vec![
            row(
                "asks before jira_*, but mcp defines no server jira",
                LEAVE_OUT
            ),
            row(
                "allows jira_search, but mcp defines no server jira",
                "remove it, then rerun escadre import"
            ),
        ]
    );
}

/// A token-shaped fake that the kit's secret check flags.
const TOKEN: &str = "ghp_canary0123456789abcdef";

/// Asserts no row, warning, right, tool or file id of `agent` holds the canary.
fn shows_no_token(agent: &ImportedAgent) {
    let text = format!(
        "{:?} {:?} {:?} {:?} {:?}",
        agent.unsupported, agent.warnings, agent.rights, agent.tools, agent.files
    );
    assert!(!text.to_lowercase().contains("canary"), "{text}");
}

#[test]
fn never_quotes_or_maps_a_rule_that_looks_like_a_secret() {
    let secret = row(
        "has a rule that looks like it holds a secret, so it isn't shown",
        "if it holds a secret, remove it from the tool's settings and add it to escadre.yaml as a variable; otherwise leave this agent out of Escadre for now",
    );
    for (case, permission) in [
        (
            "a pattern that holds a token",
            json!({ "bash": { format!("curl -H 'Authorization: Bearer {TOKEN}' *"): "allow" } }),
        ),
        ("a key that is a token", json!({ TOKEN: "allow" })),
        (
            "a server key after a dot",
            json!({ format!("github_x.{TOKEN}"): "deny" }),
        ),
        ("a level that is a token", json!({ "webfetch": TOKEN })),
        (
            "a token after a newline inside a pattern's level",
            json!({ "bash": { "git *": format!("allow\n{TOKEN}") } }),
        ),
        (
            "a token after a server's _, allowed",
            json!({ format!("github_{TOKEN}"): "allow" }),
        ),
        (
            "a token after a server's _, denied",
            json!({ format!("github_{TOKEN}"): "deny" }),
        ),
        (
            "a token after a dash in a server's tool, allowed",
            json!({ format!("github_x-{TOKEN}"): "allow" }),
        ),
        (
            "a token after a wildcard",
            json!({ format!("github_*{TOKEN}"): "ask" }),
        ),
        (
            "a dotted token after a server's _",
            json!({ "github_ya29.canary0123456789abcdef": "allow" }),
        ),
        (
            "a default that holds a token, as a key",
            json!({ format!("${{X:-{TOKEN}}}"): "deny" }),
        ),
        (
            "a default that holds a token, in a pattern",
            json!({ "bash": { format!("${{X:-{TOKEN}}}"): "allow" } }),
        ),
        (
            "two of them, one row",
            json!({ TOKEN: "deny", "bash": { TOKEN: "deny" } }),
        ),
    ] {
        let text = edited(|c| {
            let rules = c["permission"].as_object_mut().unwrap();
            for (key, value) in permission.as_object().unwrap() {
                rules.insert(key.clone(), value.clone());
            }
        });
        let agent = listed(&with_config(&text));
        assert_eq!(agent.unsupported, vec![secret.clone()], "{case}");
        shows_no_token(&agent);
    }
}

const HIDDEN_ENV_FIX: &str = "if it holds a secret, read it from {env:NAME} instead; otherwise replace it with the text it stands for, then rerun escadre import";

#[test]
fn never_quotes_server_text_that_looks_like_a_secret() {
    let cases = [
        (
            "a type",
            edited(|c| {
                drop(
                    c["mcp"]["docs"]
                        .as_object_mut()
                        .unwrap()
                        .insert("type".into(), json!(TOKEN)),
                )
            }),
            vec![row(
                "server docs uses settings Escadre doesn't manage (it looks like it holds a secret, so it isn't shown)",
                "remove them, then rerun escadre import",
            )],
        ),
        (
            "a key beside a shown one",
            edited(|c| {
                let docs = c["mcp"]["docs"].as_object_mut().unwrap();
                docs.insert("oauth".into(), json!(false));
                docs.insert(TOKEN.into(), json!(1));
            }),
            vec![row(
                "server docs uses settings Escadre doesn't manage: oauth (it looks like it holds a secret, so it isn't shown)",
                "remove them, then rerun escadre import",
            )],
        ),
        (
            "an env key",
            edited(|c| {
                drop(
                    c["mcp"]["github"]["environment"]
                        .as_object_mut()
                        .unwrap()
                        .insert(TOKEN.into(), json!("{env:A}")),
                )
            }),
            vec![row(
                "server github keeps a secret in the file: environment (it looks like it holds a secret, so it isn't shown)",
                "rename that env key, then rerun escadre import",
            )],
        ),
        (
            "a header name",
            edited(|c| {
                drop(
                    c["mcp"]["docs"]["headers"]
                        .as_object_mut()
                        .unwrap()
                        .insert(TOKEN.into(), json!("{env:A}")),
                )
            }),
            vec![row(
                "server docs keeps a secret in the file: header (it looks like it holds a secret, so it isn't shown)",
                "rename that header, then rerun escadre import",
            )],
        ),
        (
            "a {file:} path",
            edited(|c| {
                c["mcp"]["github"]["environment"]["GITHUB_PERSONAL_ACCESS_TOKEN"] =
                    json!(format!("{{file:./{TOKEN}}}"))
            }),
            vec![row(
                "server github reads {file:…}, which Escadre can't express (it looks like it holds a secret, so it isn't shown)",
                "use {env:NAME} instead",
            )],
        ),
        (
            "an {env:} that isn't a variable name",
            edited(|c| {
                c["mcp"]["github"]["command"] = json!(["npx", format!("--key={{env:{TOKEN}}}")])
            }),
            vec![row(
                "server github uses {env:…}, which Escadre can't express (it looks like it holds a secret, so it isn't shown)",
                HIDDEN_ENV_FIX,
            )],
        ),
        (
            "a variable name that looks like a secret",
            edited(|c| {
                c["mcp"]["docs"]["headers"]["Authorization"] =
                    json!("Bearer {env:AKIACANARY0123456789}")
            }),
            vec![row(
                "server docs uses {env:…}, which Escadre can't express (it looks like it holds a secret, so it isn't shown)",
                HIDDEN_ENV_FIX,
            )],
        ),
    ];
    for (case, text, expected) in cases {
        let agent = listed(&with_config(&text));
        assert_eq!(agent.unsupported, expected, "{case}");
        shows_no_token(&agent);
    }
    let agent = listed(&with_config(&edited(|c| {
        c["mcp"]["github"]["command"] = json!([format!("/opt/{TOKEN}/server")])
    })));
    assert_eq!(agent.unsupported, vec![]);
    assert_eq!(
        agent.warnings,
        vec![
            Diagnostic::warning(
                "import/absolute-command",
                "tools.github.command runs a command by absolute path (it looks like it holds a secret, so it isn't shown)"
            )
            .with_fix("use the command's name if it's on PATH")
        ]
    );
}

#[test]
fn says_which_file_paths_and_variables_a_server_uses_that_escadre_can_t_express() {
    let on_github = |value: &str| {
        let value = value.to_string();
        edited(move |c| {
            c["mcp"]["github"]["environment"]["GITHUB_PERSONAL_ACCESS_TOKEN"] = json!(value)
        })
    };
    let file = |shown: &str| {
        row(
            &format!("server github reads {shown}, which Escadre can't express"),
            "use {env:NAME} instead",
        )
    };
    let env = row(
        "server github uses {env:…}, which Escadre can't express",
        "use {env:NAME} with uppercase letters, digits and underscores, then rerun escadre import",
    );
    let dollar = row(
        "server github reads ${…} as text, since opencode doesn't expand it",
        "use {env:NAME} instead, then rerun escadre import",
    );
    for (value, expected) in [
        ("{file:../token}", file("{file:../token}")),
        ("{file:~/.github-token}", file("{file:~/.github-token}")),
        ("{file:/run/token}", file("{file:/run/token}")),
        ("{file:token}", file("{file:…}")),
        ("{file:./token", file("{file:…}")),
        ("{file:./${X}/token}", file("{file:…}")),
        ("{file:./{a}", file("{file:…}")),
        ("{file:./$HOME/t}", file("{file:…}")),
        ("{env:github_token}", env.clone()),
        ("{env:GITHUB_TOKEN", env),
        ("${GITHUB_TOKEN}", dollar.clone()),
        ("x${", dollar),
    ] {
        assert_eq!(rows(&on_github(value)), vec![expected], "{value}");
    }
}

#[test]
fn refuses_a_server_name_escadre_can_t_use_and_leaves_its_server_out() {
    for (name, expected) in [
        ("GitHub", "has a server name Escadre can't use: \"GitHub\""),
        ("shell", "has a server name Escadre can't use: \"shell\""),
        (
            "sk-canary0123456789abcdef",
            "has a server name Escadre can't use (it looks like it holds a secret, so it isn't shown)",
        ),
    ] {
        let text = edited(|c| {
            let github = c["mcp"]["github"].clone();
            c["mcp"]
                .as_object_mut()
                .unwrap()
                .insert(name.into(), github);
        });
        let agent = listed(&with_config(&text));
        assert_eq!(
            agent.unsupported,
            vec![row(
                expected,
                "rename it with lowercase letters, digits and dashes (not shell, files or web)"
            )],
            "{name}"
        );
        assert_eq!(agent.tools, vec![github(), docs()], "{name}");
        shows_no_token(&agent);
    }
}

#[test]
fn never_takes_a_name_that_looks_like_a_secret_from_default_agent() {
    let name = "sk-canary0123456789abcdef";
    let text = edited(|c| {
        let entry = c["agent"]["reviewer"].clone();
        c.insert("default_agent".into(), json!(name));
        c.insert("agent".into(), json!({ name: entry }));
    });
    let agent = listed(&with_config(&text));
    assert_eq!(
        (agent.name.as_str(), agent.name_is_native),
        ("reviewer", false)
    );
    assert_eq!(
        agent.unsupported,
        vec![row(
            "has a default_agent Escadre can't use as an agent name (it looks like it holds a secret, so it isn't shown)",
            "rename it and its agent entry with lowercase letters, digits and dashes, then rerun escadre import",
        )]
    );
    assert_eq!(
        agent.model, None,
        "nothing is read from an entry it can't name"
    );
    shows_no_token(&agent);
}

#[test]
fn refuses_secrets_in_args_and_beside_references_and_warns_of_a_query_string() {
    let text = edited(|c| {
        c["mcp"]["github"]["command"] = json!(["npx", "server", "--token", TOKEN]);
        c["mcp"]["github"]["environment"]["LOG_LEVEL"] = json!(format!("{{env:LEVEL}}{TOKEN}"));
        c["mcp"]["docs"]["url"] = json!("https://mcp.example.com/mcp?org=acme");
    });
    let agent = listed(&with_config(&text));
    assert_eq!(
        agent.unsupported,
        vec![
            row(
                "server github keeps a secret in its args: --token",
                "pass it through an environment variable, then rerun escadre import"
            ),
            row(
                "server github keeps a secret in the file: environment LOG_LEVEL",
                "replace it with {env:LOG_LEVEL}, then export that variable where you run opencode"
            ),
        ]
    );
    assert_eq!(
        agent.warnings,
        vec![
            stays_text("tools.github.args"),
            stays_text("tools.docs.url")
        ]
    );
    shows_no_token(&agent);
}

#[test]
fn blocks_only_the_workspace_whose_files_it_cant_read() {
    let fs = MemoryFs::new();
    for file in ["AGENTS.md", "opencode.json"] {
        fs.set_symlink(&in_w(file), file);
    }
    let other = "/home/me/agents/triage";
    fs.set(&format!("{other}/AGENTS.md"), "Triage.\n");
    let agents = list_at(&fs, &[W, other]);
    assert_eq!(agents.len(), 2, "{agents:?}");
    assert_eq!(
        agents[0].unsupported,
        vec![
            Unsupported::new("AGENTS.md", "can't be read")
                .with_fix("make AGENTS.md a readable file, or remove it"),
            Unsupported::new("opencode.json", "can't be read")
                .with_fix("make opencode.json a readable file, or remove it"),
        ]
    );
    assert_eq!(agents[0].files, vec![id("AGENTS.md"), id("opencode.json")]);
    assert_eq!(agents[1].name, "triage");
    // A workspace whose files can't be checked may hold them: its reads say what they found.
    let failing = Failing {
        fs: &fs,
        failing: vec![
            format!("{other}/AGENTS.md"),
            format!("{other}/opencode.json"),
        ],
    };
    let read_only = ReadOnlyFs::new(&failing, "opencode", "listing");
    let agents = Opencode
        .list(&ListContext {
            host: ProviderContext {
                fs: &read_only,
                home: "/home/me".into(),
                env: BTreeMap::new(),
                env_present: Default::default(),
                http: None,
                account: None,
                system_root: "/".into(),
                state: None,
            },
            paths: vec![other.to_string()],
        })
        .unwrap();
    assert_eq!(agents.len(), 1, "{agents:?}");
    assert_eq!(agents[0].name, "triage");
}

/// `fs`, with `exists` failing for the paths in `failing`.
struct Failing<'a> {
    fs: &'a MemoryFs,
    failing: Vec<String>,
}

impl FileSystem for Failing<'_> {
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
        match self.failing.iter().any(|p| p == path) {
            true => Err(escadre_provider::Error::Message(format!(
                "can't check {path}: permission denied"
            ))),
            false => self.fs.exists(path),
        }
    }
    fn list_dir(&self, path: &str) -> escadre_provider::Result<Option<Vec<String>>> {
        self.fs.list_dir(path)
    }
    fn entries(
        &self,
        path: &str,
    ) -> escadre_provider::Result<Option<Vec<escadre_provider::DirEntry>>> {
        self.fs.entries(path)
    }
}

#[test]
fn lists_no_server_right_for_a_server_it_can_t_give_back() {
    // `mcp` defines github, but with a setting Escadre doesn't manage, so no tool comes back and
    // neither does an allowed `github.*` (its rules still map).
    let text = edited(|c| {
        c["mcp"]["github"]["timeout"] = json!(5000);
        let permission = c["permission"].as_object_mut().unwrap();
        permission.shift_remove("github_*");
        permission.shift_remove("github_get_pull_request");
    });
    let agent = listed(&with_config(&text));
    assert_eq!(agent.tools, vec![docs()]);
    assert_eq!(
        agent.rights,
        imported(
            &[],
            &["files.write", "github.add_issue_comment"],
            &["shell", "web.fetch", "web.search"]
        )
    );
}

/// `${X:-<token>}`, the shape DECISIONS 106 makes the kit judge part by part.
fn defaulted() -> String {
    format!("${{X:-{TOKEN}}}")
}

#[test]
fn never_quotes_a_default_or_a_braced_token_in_any_row() {
    let unmanaged_hidden = row(
        "holds settings Escadre doesn't manage (it looks like it holds a secret, so it isn't shown)",
        "remove them, then rerun escadre import",
    );
    let server_hidden = |server: &str| {
        row(
            &format!(
                "server {server} uses settings Escadre doesn't manage (it looks like it holds a secret, so it isn't shown)"
            ),
            "remove them, then rerun escadre import",
        )
    };
    let cases: Vec<(&str, String, Vec<Unsupported>)> = vec![
        (
            "a top-level key",
            edited(|c| drop(c.insert(defaulted(), json!(1)))),
            vec![unmanaged_hidden.clone()],
        ),
        (
            "a key of the agent's entry",
            edited(|c| {
                drop(
                    c["agent"]["reviewer"]
                        .as_object_mut()
                        .unwrap()
                        .insert(defaulted(), json!(1)),
                )
            }),
            vec![unmanaged_hidden.clone()],
        ),
        (
            "another agent's name",
            edited(|c| {
                drop(
                    c["agent"]
                        .as_object_mut()
                        .unwrap()
                        .insert(defaulted(), json!({})),
                )
            }),
            vec![unmanaged_hidden],
        ),
        (
            "a server name",
            edited(|c| {
                let github = c["mcp"]["github"].clone();
                c["mcp"]
                    .as_object_mut()
                    .unwrap()
                    .insert(defaulted(), github);
            }),
            vec![row(
                "has a server name Escadre can't use (it looks like it holds a secret, so it isn't shown)",
                "rename it with lowercase letters, digits and dashes (not shell, files or web)",
            )],
        ),
        (
            "a server key",
            edited(|c| {
                drop(
                    c["mcp"]["docs"]
                        .as_object_mut()
                        .unwrap()
                        .insert(defaulted(), json!(1)),
                )
            }),
            vec![server_hidden("docs")],
        ),
        (
            "a type",
            edited(|c| c["mcp"]["docs"]["type"] = json!(defaulted())),
            vec![server_hidden("docs")],
        ),
        (
            "a {file:} path",
            edited(|c| {
                c["mcp"]["github"]["environment"]["GITHUB_PERSONAL_ACCESS_TOKEN"] =
                    json!(format!("{{file:./{}}}", defaulted()))
            }),
            vec![row(
                "server github reads {file:…}, which Escadre can't express (it looks like it holds a secret, so it isn't shown)",
                "use {env:NAME} instead",
            )],
        ),
        (
            "a braced env key",
            edited(|c| {
                drop(
                    c["mcp"]["github"]["environment"]
                        .as_object_mut()
                        .unwrap()
                        .insert(format!("{{{TOKEN}}}"), json!("{env:A}")),
                )
            }),
            vec![row(
                "server github keeps a secret in the file: environment (it looks like it holds a secret, so it isn't shown)",
                "rename that env key, then rerun escadre import",
            )],
        ),
        (
            "a braced header name",
            edited(|c| {
                drop(
                    c["mcp"]["docs"]["headers"]
                        .as_object_mut()
                        .unwrap()
                        .insert(format!("{{{TOKEN}}}"), json!("{env:A}")),
                )
            }),
            vec![row(
                "server docs keeps a secret in the file: header (it looks like it holds a secret, so it isn't shown)",
                "rename that header, then rerun escadre import",
            )],
        ),
        (
            "a bracketed env value",
            edited(|c| {
                drop(
                    c["mcp"]["github"]["environment"]
                        .as_object_mut()
                        .unwrap()
                        .insert("LOG_LEVEL".into(), json!(format!("[{TOKEN}]"))),
                )
            }),
            vec![row(
                "server github keeps a secret in the file: environment LOG_LEVEL",
                "replace it with {env:LOG_LEVEL}, then export that variable where you run opencode",
            )],
        ),
    ];
    for (case, text, expected) in cases {
        let agent = listed(&with_config(&text));
        assert_eq!(agent.unsupported, expected, "{case}");
        shows_no_token(&agent);
        assert!(
            !agent
                .tools
                .iter()
                .any(|t| format!("{t:?}").to_lowercase().contains("canary")),
            "{case}: nothing for escadre.yaml holds it"
        );
    }
    let agent = listed(&with_config(&edited(|c| {
        c["mcp"]["github"]["command"] = json!([format!("/opt/{{{TOKEN}}}/s")])
    })));
    assert_eq!(
        agent.warnings,
        vec![
            Diagnostic::warning(
                "import/absolute-command",
                "tools.github.command runs a command by absolute path (it looks like it holds a secret, so it isn't shown)"
            )
            .with_fix("use the command's name if it's on PATH")
        ]
    );
}
