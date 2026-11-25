//! What `import` lists for `cursor` (M8 spec §5.9, §3.5, M7 §7.2 to §7.4): only the `--path`
//! directories that hold `AGENTS.md` or `.cursor/cli.json`, each turned back into the agent
//! Escadre would have written it for, and a fixture per row of §5.9's table.

use std::collections::{BTreeMap, BTreeSet};

use escadre_cursor::Cursor;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    Diagnostic, DirEntry, Error, FileSystem, ImportedAgent, ImportedRights, ListContext, Provider,
    ProviderContext, ReadOnlyFs, Result, SkillFile, SkillSpec, ToolSpec, Unsupported,
};
use indexmap::IndexMap;

const HOME: &str = "/home/me";
const W: &str = "/home/me/agents/reviewer";
const HEADER: &str = "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\n";
const SKILL_MD: &str = "---\nname: code-review\ndescription: Review a pull request for bugs and missing tests.\n---\n\nRead the diff.\n";
const EMPTY_CLI: &str = "{\n  \"permissions\": {\n    \"allow\": [],\n    \"deny\": []\n  }\n}\n";
const LEAVE_OUT: &str = "leave this agent out of Escadre for now";
const RERUN: &str = "remove them, then rerun escadre import";

/// §5.3's `.cursor/cli.json`.
const CLI_JSON: &str = r#"{
  "permissions": {
    "allow": [
      "WebFetch(*)",
      "Mcp(github:get_pull_request)"
    ],
    "deny": [
      "Mcp(github:merge_pull_request)"
    ]
  }
}
"#;

/// §5.3's `.cursor/mcp.json`.
const MCP_JSON: &str = r#"{
  "mcpServers": {
    "github": {
      "type": "stdio",
      "command": "npx",
      "args": [
        "-y",
        "@modelcontextprotocol/server-github"
      ],
      "env": {
        "GITHUB_PERSONAL_ACCESS_TOKEN": "${env:GITHUB_TOKEN}"
      }
    },
    "docs": {
      "url": "https://mcp.example.com/mcp",
      "headers": {
        "Authorization": "Bearer ${env:DOCS_TOKEN}"
      }
    }
  }
}
"#;

fn list_paths(fs: &MemoryFs, paths: &[&str]) -> Vec<ImportedAgent> {
    list_through(fs, fs, paths)
}

/// `list` through `through`, a file system over `fs`.
fn list_through(fs: &MemoryFs, through: &dyn FileSystem, paths: &[&str]) -> Vec<ImportedAgent> {
    let read_only = ReadOnlyFs::new(through, "cursor", "listing");
    let agents = Cursor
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
        .unwrap();
    assert!(fs.ops().is_empty(), "list never writes");
    agents
}

/// The one agent `list` finds in `W`.
fn listed(fs: &MemoryFs) -> ImportedAgent {
    let mut agents = list_paths(fs, &[W]);
    assert_eq!(agents.len(), 1);
    agents.remove(0)
}

/// `W` with Escadre's `AGENTS.md`, `cli` as `.cursor/cli.json` and, if given, `mcp` as
/// `.cursor/mcp.json`.
fn workspace(cli: &str, mcp: Option<&str>) -> MemoryFs {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{W}/AGENTS.md"),
        &format!("{HEADER}You review pull requests.\n"),
    );
    fs.set(&format!("{W}/.cursor/cli.json"), cli);
    if let Some(mcp) = mcp {
        fs.set(&format!("{W}/.cursor/mcp.json"), mcp);
    }
    fs
}

/// What blocks the agent of `workspace(cli, mcp)`.
fn rows(cli: &str, mcp: Option<&str>) -> Vec<Unsupported> {
    listed(&workspace(cli, mcp)).unsupported
}

/// A `.cursor/cli.json` with these lists.
fn cli(allow: &[&str], deny: &[&str]) -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "permissions": { "allow": allow, "deny": deny }
    }))
    .unwrap()
}

/// A `.cursor/mcp.json` with these servers.
fn mcp(servers: serde_json::Value) -> String {
    serde_json::to_string_pretty(&serde_json::json!({ "mcpServers": servers })).unwrap()
}

fn cli_row(message: &str, fix: &str) -> Unsupported {
    Unsupported::new(".cursor/cli.json", message).with_fix(fix)
}

fn mcp_row(message: &str, fix: &str) -> Unsupported {
    Unsupported::new(".cursor/mcp.json", message).with_fix(fix)
}

fn map(pairs: &[(&str, &str)]) -> IndexMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn strings(texts: &[&str]) -> Vec<String> {
    texts.iter().map(|t| t.to_string()).collect()
}

/// `import/literal-value` for the args of `tool`, which the preview lists (DECISIONS 74).
fn args_stay_text(tool: &str) -> Diagnostic {
    Diagnostic::warning(
        "import/literal-value",
        format!("tools.{tool}.args stays as text in escadre.yaml"),
    )
    .with_fix("make it a variable if it's a secret")
}

#[test]
fn turns_the_workspace_escadre_wrote_back_into_its_agent() {
    let fs = workspace(CLI_JSON, Some(MCP_JSON));
    fs.set(
        &format!("{W}/.cursor/skills/code-review/SKILL.md"),
        SKILL_MD,
    );
    fs.set(
        &format!("{W}/.cursor/skills/code-review/scripts/run.sh"),
        "echo hi\n",
    );
    assert_eq!(
        listed(&fs),
        ImportedAgent {
            name: "reviewer".into(),
            identity: W.into(),
            native: "~/agents/reviewer".into(),
            name_is_native: false,
            workspace: Some(W.into()),
            model: None,
            role: "You review pull requests.\n".into(),
            skills: vec![SkillSpec {
                name: "code-review".into(),
                files: vec![
                    SkillFile {
                        path: "SKILL.md".into(),
                        content: SKILL_MD.into(),
                    },
                    SkillFile {
                        path: "scripts/run.sh".into(),
                        content: "echo hi\n".into(),
                    },
                ],
            }],
            tools: vec![
                ToolSpec::Stdio {
                    name: "github".into(),
                    command: "npx".into(),
                    args: strings(&["-y", "@modelcontextprotocol/server-github"]),
                    env: map(&[("GITHUB_PERSONAL_ACCESS_TOKEN", "${GITHUB_TOKEN}")]),
                },
                ToolSpec::Http {
                    name: "docs".into(),
                    url: "https://mcp.example.com/mcp".into(),
                    headers: map(&[("Authorization", "Bearer ${DOCS_TOKEN}")]),
                },
            ],
            rights: ImportedRights {
                allow: strings(&["web.fetch", "github.get_pull_request"]),
                ask: vec![],
                deny: strings(&["github.merge_pull_request"]),
            },
            files: vec![
                format!("file:{W}/AGENTS.md"),
                format!("file:{W}/.cursor/cli.json"),
                format!("file:{W}/.cursor/mcp.json"),
                format!("file:{W}/.cursor/skills/code-review/SKILL.md"),
                format!("file:{W}/.cursor/skills/code-review/scripts/run.sh"),
            ],
            warnings: vec![args_stay_text("github")],
            ..ImportedAgent::default()
        },
        "github.add_issue_comment was asked, which writes nothing, so it isn't listed; the secrets stay variables, with no value in vars"
    );
}

#[test]
fn maps_every_rule_escadre_writes_back_to_its_right() {
    let tools = mcp(serde_json::json!({
        "github": { "type": "stdio", "command": "npx" },
        "docs": { "url": "https://mcp.example.com/mcp" },
    }));
    let agent = listed(&workspace(
        &cli(
            &[
                "Shell(*)",
                "Read(**)",
                "Write(**)",
                "Mcp(github:get_pull_request)",
                "Mcp(docs:*)",
            ],
            &["WebFetch(*)", "Mcp(github:merge_pull_request)"],
        ),
        Some(&tools),
    ));
    assert_eq!(agent.unsupported, []);
    assert_eq!(
        agent.rights,
        ImportedRights {
            allow: strings(&[
                "shell",
                "files.read",
                "files.write",
                "github.get_pull_request",
                "docs.*"
            ]),
            ask: vec![],
            deny: strings(&["web.fetch", "github.merge_pull_request"]),
        }
    );
    let agent = listed(&workspace(
        &cli(
            &["WebFetch(*)", "Mcp(docs:search-docs_2)"],
            &["Mcp(github:*)"],
        ),
        Some(&tools),
    ));
    assert_eq!(agent.unsupported, []);
    assert_eq!(
        agent.rights,
        ImportedRights {
            allow: strings(&["web.fetch", "docs.search-docs_2"]),
            ask: vec![],
            deny: strings(&["github.*"]),
        }
    );
}

#[test]
fn refuses_an_mcp_rule_whose_server_mcp_json_doesn_t_define() {
    // Escadre writes `github.*` denied as a deny rule and leaves its server out of mcp.json, so
    // import can't give the tool back; ~/.cursor/mcp.json may define it, so the deny stays.
    let docs = mcp(serde_json::json!({
        "docs": { "url": "https://mcp.example.com/mcp" },
    }));
    let agent = listed(&workspace(&cli(&[], &["Mcp(github:*)"]), Some(&docs)));
    assert_eq!(
        agent.unsupported,
        [cli_row(
            "denies Mcp(github:*), but .cursor/mcp.json has no server github",
            LEAVE_OUT
        )]
    );
    assert_eq!(agent.rights, ImportedRights::default(), "never a right");
    assert_eq!(
        agent.tools.iter().map(ToolSpec::name).collect::<Vec<_>>(),
        ["docs"]
    );
    let agent = listed(&workspace(
        &cli(
            &[
                "Mcp(github:get_pull_request)",
                "Mcp(docs:*)",
                "Mcp(github:get_pull_request)",
            ],
            &["Mcp(jira:delete)"],
        ),
        None,
    ));
    assert_eq!(
        agent.unsupported,
        [
            cli_row(
                "allows Mcp(github:get_pull_request), but .cursor/mcp.json has no server github",
                "remove it, then rerun escadre import"
            ),
            cli_row(
                "allows Mcp(docs:*), but .cursor/mcp.json has no server docs",
                "remove it, then rerun escadre import"
            ),
            cli_row(
                "denies Mcp(jira:delete), but .cursor/mcp.json has no server jira",
                LEAVE_OUT
            ),
        ],
        "no mcp.json defines no server; each rule once"
    );
    assert_eq!(agent.rights, ImportedRights::default());
    // An mcp.json that can't be read already blocks the agent, with its own row only.
    let agent = listed(&workspace(
        &cli(&[], &["Mcp(github:*)"]),
        Some("{\"mcpServers\": }"),
    ));
    assert_eq!(
        agent.unsupported,
        [mcp_row(
            "isn't valid JSON (line 1, column 16)",
            "fix it, then rerun escadre import"
        )]
    );
}

#[test]
fn says_a_cli_json_without_both_lists_isn_t_written_the_way_escadre_writes_it() {
    let row = cli_row(
        "doesn't list allow and deny the way Escadre writes them",
        "rewrite it as {\"permissions\": {\"allow\": [...], \"deny\": [...]}}, then rerun escadre import",
    );
    for text in [
        "{}",
        "{\"permissions\": {}}",
        "{\"permissions\": {\"allow\": [\"Shell(*)\"]}}",
        "{\"permissions\": {\"deny\": [\"WebFetch(*)\"]}}",
    ] {
        assert_eq!(rows(text, None), std::slice::from_ref(&row), "{text}");
    }
    assert_eq!(
        rows("{\"permissions\": []}", None),
        [cli_row(
            "holds settings Escadre doesn't manage: permissions",
            RERUN
        )],
        "a permissions that isn't an object is a setting Escadre doesn't manage, once"
    );
}

#[test]
fn lists_each_right_once_in_any_order() {
    let agent = listed(&workspace(
        &cli(
            &["WebFetch(*)", "Shell(*)", "WebFetch(*)", "Read(**)"],
            &["WebFetch(*)", "WebFetch(*)"],
        ),
        None,
    ));
    assert_eq!(agent.unsupported, []);
    assert_eq!(
        agent.rights,
        ImportedRights {
            allow: strings(&["web.fetch", "shell", "files.read"]),
            ask: vec![],
            deny: strings(&["web.fetch"]),
        }
    );
}

#[test]
fn lists_only_the_path_directories_holding_agents_md_or_cli_json() {
    let fs = MemoryFs::new();
    fs.set("/home/me/agents/a/AGENTS.md", "A.\n");
    fs.set("/home/me/agents/b/.cursor/cli.json", EMPTY_CLI);
    fs.set("/home/me/agents/c/.cursor/mcp.json", "{}");
    fs.set("/home/me/agents/c/README.md", "C.\n");
    fs.set("/home/me/AGENTS.md", "Home.\n");
    fs.set("/home/me/.cursor/cli.json", EMPTY_CLI);
    // A relative path is skipped even where a file sits at it.
    fs.set("agents/a/AGENTS.md", "A.\n");
    assert_eq!(
        list_paths(&fs, &[]),
        [],
        "Cursor keeps no list of its workspaces"
    );
    let agents = list_paths(
        &fs,
        &[
            "/home/me/agents/a",
            "/home/me/agents/b/",
            "/home/me/agents/c",
            "/home/me/agents/none",
            "agents/a",
            "/home/me",
            "/home/me/agents/a/",
        ],
    );
    assert_eq!(
        agents
            .iter()
            .map(|a| a.workspace.as_deref().unwrap())
            .collect::<Vec<_>>(),
        ["/home/me/agents/a", "/home/me/agents/b"],
        "each directory once; not a relative path, not the home directory"
    );
}

#[test]
fn names_the_agent_after_its_workspace() {
    let fs = MemoryFs::new();
    fs.set("/home/me/agents/My Reviewer/AGENTS.md", "Review.\n");
    fs.set("/srv/2nd/AGENTS.md", "Second.\n");
    let agents = list_paths(&fs, &["/home/me/agents/My Reviewer", "/srv/2nd"]);
    let names: Vec<(&str, &str, &str, bool)> = agents
        .iter()
        .map(|a| {
            (
                a.name.as_str(),
                a.identity.as_str(),
                a.native.as_str(),
                a.name_is_native,
            )
        })
        .collect();
    assert_eq!(
        names,
        [
            (
                "my-reviewer",
                "/home/me/agents/My Reviewer",
                "~/agents/My Reviewer",
                false
            ),
            ("agent-2nd", "/srv/2nd", "/srv/2nd", false),
        ]
    );
    assert_eq!(
        agents[0].role, "Review.\n",
        "no header: the text is the role"
    );
}

#[test]
fn lists_the_files_escadre_writes_and_every_file_under_cursor_skills() {
    let fs = workspace(EMPTY_CLI, None);
    fs.set(&format!("{W}/.cursor/skills/lint/SKILL.md"), SKILL_MD);
    fs.set(&format!("{W}/.cursor/skills/notes.md"), "x\n");
    fs.set(&format!("{W}/.cursor/rules/style.mdc"), "x\n");
    fs.set(&format!("{W}/.cursor/hooks.json"), "{}");
    let agent = listed(&fs);
    assert_eq!(
        agent.files,
        [
            format!("file:{W}/AGENTS.md"),
            format!("file:{W}/.cursor/cli.json"),
            format!("file:{W}/.cursor/skills/lint/SKILL.md"),
            format!("file:{W}/.cursor/skills/notes.md"),
        ],
        "no .cursor/mcp.json when there's none; rules and hooks are inspect's"
    );
    assert_eq!(
        agent
            .skills
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        ["lint"]
    );
}

#[test]
fn says_agents_md_is_missing() {
    let fs = workspace(EMPTY_CLI, None);
    fs.delete(&format!("{W}/AGENTS.md"));
    assert_eq!(
        listed(&fs).unsupported,
        [
            Unsupported::new("AGENTS.md", "is missing, and Escadre writes the role there")
                .with_fix("create it with the agent's instructions")
        ]
    );
}

#[test]
fn says_cli_json_is_missing() {
    let fs = workspace(EMPTY_CLI, None);
    fs.delete(&format!("{W}/.cursor/cli.json"));
    let agent = listed(&fs);
    assert_eq!(
        agent.unsupported,
        [cli_row(
            "is missing, and Escadre writes permissions there",
            "create it with {\"permissions\": {\"allow\": [], \"deny\": []}}"
        )]
    );
    assert_eq!(agent.files, [format!("file:{W}/AGENTS.md")]);
}

#[test]
fn says_where_a_file_isn_t_valid_json() {
    assert_eq!(
        rows("{\n  \"permissions\": {\n    ]\n  }\n}\n", None),
        [cli_row(
            "isn't valid JSON (line 3, column 5)",
            "fix it, then rerun escadre import"
        )]
    );
    assert_eq!(
        rows(EMPTY_CLI, Some("{\"mcpServers\": {\"github\": }}")),
        [mcp_row(
            "isn't valid JSON (line 1, column 27)",
            "fix it, then rerun escadre import"
        )]
    );
}

#[test]
fn refuses_an_allow_rule_escadre_doesn_t_write() {
    let tools = mcp(serde_json::json!({ "github": { "command": "npx" } }));
    assert_eq!(
        rows(
            &cli(
                &[
                    "Shell(git)",
                    "Read(src/**)",
                    "Mcp(github)",
                    "Mcp(*:*)",
                    "Mcp(github:get.pull)",
                    "WebSearch(*)",
                    "Shell(*)"
                ],
                &[]
            ),
            Some(&tools)
        ),
        [
            "Shell(git)",
            "Read(src/**)",
            "Mcp(github)",
            "Mcp(*:*)",
            "Mcp(github:get.pull)",
            "WebSearch(*)"
        ]
        .map(|rule| cli_row(
            &format!("has a rule Escadre can't express: {rule}"),
            "remove it, then rerun escadre import"
        ))
    );
}

#[test]
fn leaves_an_agent_with_a_deny_rule_escadre_doesn_t_write_out() {
    let tools = mcp(serde_json::json!({ "github": { "command": "npx" } }));
    assert_eq!(
        rows(
            &cli(
                &[],
                &[
                    "Shell(rm)",
                    "Shell(*)",
                    "Read(**)",
                    "Write(**)",
                    "WebFetch(evil.example.com)",
                    "Mcp(*:delete_repo)",
                    "Mcp(github:*)"
                ]
            ),
            Some(&tools)
        ),
        [
            "Shell(rm)",
            "Shell(*)",
            "Read(**)",
            "Write(**)",
            "WebFetch(evil.example.com)",
            "Mcp(*:delete_repo)"
        ]
        .map(|rule| cli_row(
            &format!("denies {rule}, which Escadre can't write on cursor"),
            LEAVE_OUT
        )),
        "no fix widens: removing a deny would let the agent do more"
    );
}

#[test]
fn names_an_entry_that_isn_t_a_string_without_showing_it() {
    assert_eq!(
        rows(
            "{\"permissions\": {\"allow\": [42, \"Shell(*)\", {\"x\": \"ghp_testtoken0123456789\"}], \"deny\": \"Shell(rm)\"}}",
            None
        ),
        [
            cli_row(
                "has a rule Escadre can't express: an entry that isn't a string",
                "remove it, then rerun escadre import"
            ),
            cli_row("has a permissions.deny that isn't a list", LEAVE_OUT),
        ],
        "one row for both entries; a deny list Escadre can't read may deny anything"
    );
    assert_eq!(
        rows(
            "{\"permissions\": {\"allow\": \"Shell(*)\", \"deny\": [7]}}",
            None
        ),
        [
            cli_row(
                "has a permissions.allow that isn't a list",
                "make it a list of rules, then rerun escadre import"
            ),
            cli_row(
                "denies an entry that isn't a string, which Escadre can't write on cursor",
                LEAVE_OUT
            ),
        ]
    );
}

#[test]
fn refuses_settings_escadre_doesn_t_manage_in_either_file() {
    assert_eq!(
        rows(
            "{\"version\": 1, \"permissions\": {\"allow\": [], \"ask\": [\"Shell(*)\"], \"deny\": []}, \"editor\": {\"vimMode\": false}}",
            None
        ),
        [cli_row(
            "holds settings Escadre doesn't manage: version, permissions.ask, editor",
            RERUN
        )]
    );
    assert_eq!(
        rows("[]", None),
        [cli_row(
            "holds settings Escadre doesn't manage: the whole file",
            RERUN
        )]
    );
    let tools = mcp(serde_json::json!({
        "github": {
            "type": "stdio",
            "command": "npx",
            "envFile": "/home/me/.env",
            "cwd": "/tmp",
        },
        "docs": {
            "type": "http",
            "url": "https://mcp.example.com/mcp",
            "auth": { "CLIENT_ID": "x" },
            "envFile": "/home/me/.env",
        },
        "jira": {
            "type": "stdio",
            "args": "x",
        },
    }));
    let tools = tools.replacen('{', "{\n  \"inputs\": [],", 1);
    assert_eq!(
        rows(EMPTY_CLI, Some(&tools)),
        [mcp_row(
            "holds settings Escadre doesn't manage: inputs, envFile, cwd, type, auth, args, command",
            RERUN
        )],
        "file order, each key once"
    );
}

#[test]
fn refuses_a_variable_cursor_expands_but_escadre_can_t_express() {
    let tools = mcp(serde_json::json!({
        "github": {
            "type": "stdio",
            "command": "${userHome}/bin/npx",
            "args": ["--root=${workspaceFolder}", "${workspaceFolder}/x", "${env:lower}"],
            "env": { "GITHUB_TOKEN": "${GITHUB_TOKEN}" },
        },
        "docs": {
            "url": "https://${env:DOCS_HOST}/${workspaceFolderBasename}",
            "headers": { "Authorization": "Bearer ${env:DOCS_TOKEN}" },
        },
    }));
    let fix = "replace it with the path, then rerun escadre import";
    assert_eq!(
        rows(EMPTY_CLI, Some(&tools)),
        [
            mcp_row(
                "server github uses ${userHome}, which Escadre can't express",
                fix
            ),
            mcp_row(
                "server github uses ${workspaceFolder}, which Escadre can't express",
                fix
            ),
            mcp_row(
                "server github uses ${env:lower}, which Escadre can't express",
                "rename the variable with uppercase letters, digits and underscores, then rerun escadre import"
            ),
            mcp_row(
                "server github uses ${GITHUB_TOKEN}, which Escadre can't express",
                "write it as ${env:GITHUB_TOKEN}, then rerun escadre import"
            ),
            mcp_row(
                "server docs uses ${workspaceFolderBasename}, which Escadre can't express",
                fix
            ),
        ]
    );
}

#[test]
fn turns_every_cursor_env_reference_into_an_escadre_variable() {
    let tools = mcp(serde_json::json!({
        "github": {
            "command": "${env:NODE_BIN}/npx",
            "args": ["--token=${env:GITHUB_TOKEN}", "costs $5", "${unclosed"],
            "env": { "GITHUB_TOKEN": "${env:GITHUB_TOKEN}", "HOME_DIR": "$HOME" },
        },
        "docs": {
            "url": "https://${env:DOCS_HOST}/mcp",
            "headers": { "Authorization": "Bearer ${env:DOCS_TOKEN}", "X-Team": "${env:TEAM}" },
        },
    }));
    let agent = listed(&workspace(EMPTY_CLI, Some(&tools)));
    assert_eq!(agent.unsupported, []);
    assert_eq!(
        agent.tools,
        [
            ToolSpec::Stdio {
                name: "github".into(),
                command: "${NODE_BIN}/npx".into(),
                args: strings(&["--token=${GITHUB_TOKEN}", "costs $5", "${unclosed"]),
                env: map(&[("GITHUB_TOKEN", "${GITHUB_TOKEN}"), ("HOME_DIR", "$HOME")]),
            },
            ToolSpec::Http {
                name: "docs".into(),
                url: "https://${DOCS_HOST}/mcp".into(),
                headers: map(&[
                    ("Authorization", "Bearer ${DOCS_TOKEN}"),
                    ("X-Team", "${TEAM}")
                ]),
            },
        ]
    );
    assert_eq!(
        agent.warnings,
        [
            Diagnostic::warning(
                "import/literal-value",
                "tools.github.env.HOME_DIR stays as text in escadre.yaml"
            )
            .with_fix("make it a variable if it's a secret"),
            args_stay_text("github"),
        ]
    );
    assert!(agent.secrets.is_empty() && agent.vars.is_empty());
}

#[test]
fn refuses_a_secret_kept_in_the_file() {
    let tools = mcp(serde_json::json!({
        "github": {
            "command": "npx",
            "env": { "GITHUB_PERSONAL_ACCESS_TOKEN": "ghp_x", "LOG_LEVEL": "debug" },
        },
        "docs": {
            "url": "https://u:p@mcp.example.com/mcp?api_key=k",
            "headers": { "Authorization": "Bearer abc", "X-Api-Key": "k" },
        },
    }));
    let agent = listed(&workspace(EMPTY_CLI, Some(&tools)));
    assert_eq!(
        agent.unsupported,
        [
            mcp_row(
                "server github keeps a secret in the file: env GITHUB_PERSONAL_ACCESS_TOKEN",
                "replace it with ${env:GITHUB_PERSONAL_ACCESS_TOKEN}, then export that variable where you run agent"
            ),
            mcp_row(
                "server docs has a credential in its url",
                "move it to a header that reads ${env:DOCS_TOKEN}, then rerun escadre import"
            ),
            mcp_row(
                "server docs keeps a secret in the file: header Authorization",
                "replace it with Bearer ${env:DOCS_TOKEN}, then export that variable where you run agent"
            ),
            mcp_row(
                "server docs keeps a secret in the file: header X-Api-Key",
                "replace it with ${env:DOCS_X_API_KEY}, then export that variable where you run agent"
            ),
        ]
    );
    assert_eq!(
        agent.warnings,
        [Diagnostic::warning(
            "import/literal-value",
            "tools.github.env.LOG_LEVEL stays as text in escadre.yaml"
        )
        .with_fix("make it a variable if it's a secret")],
        "a value whose name isn't a secret's stays text, with M7's warning"
    );
}

#[test]
fn warns_about_an_absolute_command() {
    let tools = mcp(serde_json::json!({
        "github": { "command": "/opt/homebrew/bin/npx" },
    }));
    let agent = listed(&workspace(EMPTY_CLI, Some(&tools)));
    assert_eq!(agent.unsupported, []);
    assert_eq!(
        agent.warnings,
        [Diagnostic::warning(
            "import/absolute-command",
            "tools.github.command is an absolute path (/opt/homebrew/bin/npx), so it only works where that file exists"
        )
        .with_fix("use the command's name if it's on PATH")]
    );
}

#[test]
fn says_a_skill_folder_has_no_skill_md() {
    let fs = workspace(EMPTY_CLI, None);
    fs.set(&format!("{W}/.cursor/skills/x/notes.md"), "x\n");
    fs.set_symlink(&format!("{W}/.cursor/skills/y"), "/home/me/y");
    let agent = listed(&fs);
    assert_eq!(
        agent.unsupported,
        [
            Unsupported::new(".cursor/skills/x", "has no SKILL.md")
                .with_fix("add one, or remove the folder"),
            Unsupported::new(
                ".cursor/skills/y",
                "is a symbolic link, and Escadre copies files"
            )
            .with_fix("replace it with the file it points to, or remove it"),
        ]
    );
    assert_eq!(agent.skills, []);
}

const TOKEN: &str = "ghp_testtoken0123456789";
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
fn never_quotes_mcp_json_text_that_looks_like_a_secret() {
    let fix = "if it holds a secret, read it from ${env:NAME} instead; otherwise replace it with the text it stands for, then rerun escadre import";
    for (servers, message, fix) in [
        (
            serde_json::json!({ "github": { "command": "npx", TOKEN: 1 } }),
            format!("holds settings Escadre doesn't manage {NOT_SHOWN}"),
            RERUN,
        ),
        (
            serde_json::json!({ "github": { "command": "npx", "env": { TOKEN: "${env:GITHUB_TOKEN}" } } }),
            format!("server github keeps a secret in the file: env {NOT_SHOWN}"),
            "rename that env key, then rerun escadre import",
        ),
        (
            serde_json::json!({ "github": { "command": "npx", "env": { format!("X.{TOKEN}"): "debug" } } }),
            format!("server github keeps a secret in the file: env {NOT_SHOWN}"),
            "rename that env key, then rerun escadre import",
        ),
        (
            serde_json::json!({ "docs": { "url": "https://mcp.example.com/mcp", "headers": { format!("X.{TOKEN}"): "${env:TEAM}" } } }),
            format!("server docs keeps a secret in the file: header {NOT_SHOWN}"),
            "rename that header, then rerun escadre import",
        ),
    ] {
        let agent = listed(&workspace(EMPTY_CLI, Some(&mcp(servers.clone()))));
        assert_eq!(agent.unsupported, [mcp_row(&message, fix)], "{servers}");
        shows_no_token(&agent);
    }
    // A variable Escadre can't express is quoted only when it doesn't look like a secret, and a
    // token in an arg is a secret there too (DECISIONS 121).
    for arg in [format!("${{{TOKEN}}}"), format!("${{env:x.{TOKEN}}}")] {
        let servers = serde_json::json!({ "github": { "command": "npx", "args": [arg] } });
        let agent = listed(&workspace(EMPTY_CLI, Some(&mcp(servers))));
        assert_eq!(
            agent.unsupported,
            [
                mcp_row(
                    &format!("server github uses a variable Escadre can't express {NOT_SHOWN}"),
                    fix
                ),
                mcp_row(
                    "server github keeps a secret in its args: an argument",
                    "pass it through an environment variable, then rerun escadre import"
                ),
            ]
        );
        shows_no_token(&agent);
    }
    // A default never prints, since it's often a literal token; the env key that holds it names
    // the secret.
    let agent = listed(&workspace(
        EMPTY_CLI,
        Some(&mcp(
            serde_json::json!({ "github": { "command": "npx", "env": {
            "CACHE": format!("${{env:GITHUB_TOKEN:-{TOKEN}}}"),
            "MODE": format!("${{env:{TOKEN}:-fast}}"),
        } } }),
        )),
    ));
    assert_eq!(
        agent.unsupported,
        [
            mcp_row(
                "server github uses ${env:GITHUB_TOKEN:-…}, which Escadre can't express",
                "remove the :- default, then rerun escadre import"
            ),
            mcp_row(
                &format!("server github uses a variable Escadre can't express {NOT_SHOWN}"),
                fix
            ),
            mcp_row(
                "server github keeps a secret in the file: env CACHE",
                "replace it with ${env:CACHE}, then export that variable where you run agent"
            ),
            mcp_row(
                "server github keeps a secret in the file: env MODE",
                "replace it with ${env:MODE}, then export that variable where you run agent"
            ),
        ]
    );
    shows_no_token(&agent);
    // Dropping the default of a Cursor variable still leaves one Escadre can't express.
    assert_eq!(
        rows(
            EMPTY_CLI,
            Some(&mcp(serde_json::json!({
                "github": { "command": "npx", "args": ["${userHome:-/home/me}/x"] },
            })))
        ),
        [mcp_row(
            "server github uses ${userHome:-…}, which Escadre can't express",
            "replace it with ${env:NAME} or the text it stands for, then rerun escadre import"
        )]
    );
    // DECISIONS 121: a command that looks secret is a row, never a warning.
    let agent = listed(&workspace(
        EMPTY_CLI,
        Some(&mcp(serde_json::json!({
            "github": { "command": format!("/opt/{TOKEN}/github-mcp") },
        }))),
    ));
    assert_eq!(
        agent.unsupported,
        [mcp_row(
            "server github keeps a secret in its command",
            "pass it through an environment variable, then rerun escadre import"
        )]
    );
    assert_eq!(agent.warnings, []);
}

#[test]
fn never_quotes_or_imports_a_rule_that_looks_like_a_secret() {
    let tools = mcp(serde_json::json!({ "github": { "command": "npx" } }));
    let secret = cli_row(
        "has a rule that looks like it holds a secret, so it isn't shown",
        "if it holds a secret, remove it from the tool's settings and add it to escadre.yaml as a variable; otherwise leave this agent out of Escadre for now",
    );
    for (allow, deny) in [
        // Rules that map back to a right: never one in escadre.yaml (DECISIONS 82).
        (vec![format!("Mcp(github:{TOKEN})")], vec![]),
        (vec![], vec![format!("Mcp(github:x.ya29.{TOKEN})")]),
        (vec![], vec![format!("Mcp(x.{TOKEN}:*)")]),
        // Rules Escadre can't express: never quoted (DECISIONS 80).
        (
            vec![format!("Shell(curl -H 'Authorization: Bearer {TOKEN}')")],
            vec![],
        ),
        (vec![], vec![format!("WebFetch({TOKEN}.example.com)")]),
        (
            vec![format!("Shell({TOKEN})"), format!("Read({TOKEN})")],
            vec![format!("Write({TOKEN})")],
        ),
    ] {
        let allow: Vec<&str> = allow.iter().map(String::as_str).collect();
        let deny: Vec<&str> = deny.iter().map(String::as_str).collect();
        let agent = listed(&workspace(&cli(&allow, &deny), Some(&tools)));
        assert_eq!(
            agent.unsupported,
            std::slice::from_ref(&secret),
            "{allow:?} {deny:?}: one row, whichever list"
        );
        assert_eq!(
            agent.rights,
            ImportedRights::default(),
            "{allow:?} {deny:?}"
        );
        shows_no_token(&agent);
    }
}

#[test]
fn refuses_a_server_name_escadre_cant_use_and_leaves_its_server_out() {
    let rename = "rename it with lowercase letters, digits and dashes (not shell, files or web)";
    let tools = format!(
        r#"{{"mcpServers": {{"Git Hub": {{"command": "npx"}}, "shell": {{"command": "sh"}}, "{TOKEN}": {{"url": "https://mcp.example.com/mcp"}}, "x.{TOKEN}": {{"command": "npx", "env": {{"GITHUB_TOKEN": "ghp_x"}}}}, "github": {{"command": "npx"}}}}}}"#
    );
    let agent = listed(&workspace(EMPTY_CLI, Some(&tools)));
    assert_eq!(
        agent.unsupported,
        [
            mcp_row("has a server name Escadre can't use: \"Git Hub\"", rename),
            mcp_row("has a server name Escadre can't use: \"shell\"", rename),
            mcp_row(
                &format!("has a server name Escadre can't use {NOT_SHOWN}"),
                rename
            ),
            mcp_row(
                &format!("has a server name Escadre can't use {NOT_SHOWN}"),
                rename
            ),
        ],
        "a server whose name Escadre can't use gets no other row"
    );
    assert_eq!(
        agent.tools,
        [ToolSpec::Stdio {
            name: "github".into(),
            command: "npx".into(),
            args: vec![],
            env: IndexMap::new(),
        }]
    );
    shows_no_token(&agent);
}

#[test]
fn refuses_secrets_in_args_and_beside_references_and_warns_of_a_query_string() {
    for (servers, message, fix) in [
        (
            serde_json::json!({ "github": { "command": "npx", "args": ["--api-key", "abc123def456"] } }),
            "server github keeps a secret in its args: --api-key",
            "pass it through an environment variable, then rerun escadre import",
        ),
        (
            serde_json::json!({ "github": { "command": "npx", "args": [format!("--token={TOKEN}")] } }),
            "server github keeps a secret in its args: --token",
            "pass it through an environment variable, then rerun escadre import",
        ),
        // A literal beside a reference is text too (DECISIONS 85).
        (
            serde_json::json!({ "github": { "command": "npx", "env": { "GITHUB_API_URL": format!("${{env:GITHUB_HOST}}{TOKEN}") } } }),
            "server github keeps a secret in the file: env GITHUB_API_URL",
            "replace it with ${env:GITHUB_API_URL}, then export that variable where you run agent",
        ),
        (
            serde_json::json!({ "github": { "command": "npx", "env": { "DB_PASSWORD": "prefix-${env:DB_HOST}" } } }),
            "server github keeps a secret in the file: env DB_PASSWORD",
            "replace it with ${env:DB_PASSWORD}, then export that variable where you run agent",
        ),
        (
            serde_json::json!({ "github": { "command": "npx", "env": { "LOG_LEVEL": TOKEN } } }),
            "server github keeps a secret in the file: env LOG_LEVEL",
            "replace it with ${env:LOG_LEVEL}, then export that variable where you run agent",
        ),
        (
            serde_json::json!({ "docs": { "url": "https://mcp.example.com/mcp", "headers": { "X-Team": "${env:TEAM} reviewers" } } }),
            "server docs keeps a secret in the file: header X-Team",
            "replace it with ${env:DOCS_X_TEAM}, then export that variable where you run agent",
        ),
        // Only Authorization keeps its `Bearer ` in the fix.
        (
            serde_json::json!({ "docs": { "url": "https://mcp.example.com/mcp", "headers": { "X-Auth": "Bearer abc" } } }),
            "server docs keeps a secret in the file: header X-Auth",
            "replace it with ${env:DOCS_X_AUTH}, then export that variable where you run agent",
        ),
        (
            serde_json::json!({ "docs": { "url": format!("https://mcp.example.com/mcp?token={TOKEN}") } }),
            "server docs has a credential in its url",
            "move it to a header that reads ${env:DOCS_TOKEN}, then rerun escadre import",
        ),
    ] {
        let agent = listed(&workspace(EMPTY_CLI, Some(&mcp(servers.clone()))));
        assert_eq!(agent.unsupported, [mcp_row(message, fix)], "{servers}");
        shows_no_token(&agent);
    }
    // A secret is a row, never also text that stays in escadre.yaml.
    let agent = listed(&workspace(
        EMPTY_CLI,
        Some(&mcp(serde_json::json!({
            "github": { "command": "npx", "env": { "GITHUB_TOKEN": "correct-horse" } },
        }))),
    ));
    assert_eq!(agent.warnings, []);
    // References only, in the url's credentials and query: nothing literal. Text next to a
    // reference stays as text, and so does a query string.
    let agent = listed(&workspace(
        EMPTY_CLI,
        Some(&mcp(serde_json::json!({
            "github": { "command": "npx", "env": { "GITHUB_API_URL": "https://${env:GITHUB_HOST}/api/v3" } },
            "docs": { "url": "https://${env:DOCS_USER}:${env:DOCS_PASSWORD}@mcp.example.com/mcp?api_key=${env:DOCS_KEY}" },
            "search": { "url": "https://search.example.com/mcp?team=reviewers" },
        }))),
    ));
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
                "tools.search.url stays as text in escadre.yaml"
            )
            .with_fix("make it a variable if it's a secret"),
        ]
    );
}

#[test]
fn blocks_only_the_workspace_whose_files_it_cant_read() {
    let fs = MemoryFs::new();
    for file in ["AGENTS.md", ".cursor/cli.json", ".cursor/mcp.json"] {
        let name = file.rsplit('/').next().unwrap();
        fs.set_symlink(&format!("{W}/{file}"), name);
    }
    let other = "/home/me/agents/triage";
    fs.set(&format!("{other}/AGENTS.md"), "Triage.\n");
    fs.set(&format!("{other}/.cursor/cli.json"), EMPTY_CLI);
    let agents = list_paths(&fs, &[W, other]);
    assert_eq!(agents.len(), 2, "{agents:?}");
    assert_eq!(
        agents[0].unsupported,
        [
            Unsupported::new("AGENTS.md", "can't be read")
                .with_fix("make AGENTS.md a readable file, or remove it"),
            Unsupported::new(".cursor/cli.json", "can't be read")
                .with_fix("make .cursor/cli.json a readable file, or remove it"),
            Unsupported::new(".cursor/mcp.json", "can't be read")
                .with_fix("make .cursor/mcp.json a readable file, or remove it"),
        ]
    );
    assert_eq!(
        agents[0].files,
        [
            format!("file:{W}/AGENTS.md"),
            format!("file:{W}/.cursor/cli.json"),
            format!("file:{W}/.cursor/mcp.json"),
        ]
    );
    assert_eq!(agents[1].name, "triage");
    assert_eq!(agents[1].unsupported, []);
    // A workspace whose files can't be checked may hold them: its reads say what they found.
    let failing = Failing {
        fs: &fs,
        failing: vec![
            format!("{other}/AGENTS.md"),
            format!("{other}/.cursor/cli.json"),
        ],
    };
    let agents = list_through(&fs, &failing, &[other]);
    assert_eq!(agents.len(), 1, "{agents:?}");
    assert_eq!(agents[0].name, "triage");
}

/// `fs`, with `exists` failing for the paths in `failing`.
struct Failing<'a> {
    fs: &'a MemoryFs,
    failing: Vec<String>,
}

impl FileSystem for Failing<'_> {
    fn read(&self, path: &str) -> Result<Option<String>> {
        self.fs.read(path)
    }
    fn write(&self, path: &str, content: &str) -> Result<()> {
        self.fs.write(path, content)
    }
    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> Result<()> {
        self.fs.remove(path, prune_up_to)
    }
    fn exists(&self, path: &str) -> Result<bool> {
        match self.failing.iter().any(|p| p == path) {
            true => Err(Error::Message(format!(
                "can't check {path}: permission denied"
            ))),
            false => self.fs.exists(path),
        }
    }
    fn list_dir(&self, path: &str) -> Result<Option<Vec<String>>> {
        self.fs.list_dir(path)
    }
    fn entries(&self, path: &str) -> Result<Option<Vec<DirEntry>>> {
        self.fs.entries(path)
    }
}
