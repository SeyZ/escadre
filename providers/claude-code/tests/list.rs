//! What `import` lists for `claude-code` (M7 spec §7.3): one fixture per row, each reason and fix
//! exact, and the candidate a byte-identical workspace turns into.

use std::collections::{BTreeMap, BTreeSet};

use escadre_claude_code::ClaudeCode;
use escadre_provider::testing::{Case, MemoryFs, conformance};
use escadre_provider::{
    AgentSpec, BuiltinRight, Diagnostic, DirEntry, Error, FileSystem, HostInfo, ImportedAgent,
    ImportedRights, ListContext, Provider, ProviderContext, ReadOnlyFs, Result, Right, Rights,
    ToolSpec, Unsupported,
};
use indexmap::IndexMap;

const HOME: &str = "/home/me";
const W: &str = "/home/me/agents/reviewer";
const HEADER: &str = "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\n";

fn list_on(fs: &dyn FileSystem, env: &[(&str, &str)], paths: &[&str]) -> Vec<ImportedAgent> {
    let read_only = ReadOnlyFs::new(fs, "claude-code", "listing");
    ClaudeCode
        .list(&ListContext {
            host: ProviderContext {
                fs: &read_only,
                home: HOME.into(),
                env: env
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect::<BTreeMap<_, _>>(),
                env_present: BTreeSet::new(),
                http: None,
                account: None,
                system_root: "/".into(),
                state: None,
            },
            paths: paths.iter().map(|p| p.to_string()).collect(),
        })
        .unwrap()
}

fn list(fs: &MemoryFs, env: &[(&str, &str)], paths: &[&str]) -> Vec<ImportedAgent> {
    let agents = list_on(fs, env, paths);
    assert!(fs.ops().is_empty(), "list never writes");
    agents
}

/// `~/.claude.json` trusting `W`, with `files` in `W`.
fn workspace(files: &[(&str, &str)]) -> MemoryFs {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{HOME}/.claude.json"),
        &format!("{{\"projects\": {{\"{W}\": {{}}, \"{HOME}\": {{}}, \"relative/dir\": {{}}}}}}"),
    );
    for (path, content) in files {
        fs.set(&format!("{W}/{path}"), content);
    }
    fs
}

const SETTINGS: &str = "{\n  \"model\": \"claude-opus-5-5\",\n  \"permissions\": {\n    \"defaultMode\": \"default\",\n    \"allow\": [\n      \"Read\",\n      \"mcp__github__get_pull_request\"\n    ],\n    \"ask\": [\n      \"mcp__github__add_issue_comment\"\n    ],\n    \"deny\": [\n      \"Bash\"\n    ]\n  },\n  \"enabledMcpjsonServers\": [\n    \"github\"\n  ]\n}\n";
const MCP: &str = "{\n  \"mcpServers\": {\n    \"github\": {\n      \"command\": \"npx\",\n      \"args\": [\n        \"-y\",\n        \"@modelcontextprotocol/server-github\"\n      ],\n      \"env\": {\n        \"GITHUB_PERSONAL_ACCESS_TOKEN\": \"${GITHUB_TOKEN}\"\n      }\n    }\n  }\n}\n";

fn reviewer() -> AgentSpec {
    let mcp = |name: &str| Right::Mcp {
        tool: "github".into(),
        name: name.into(),
    };
    AgentSpec {
        name: "reviewer".into(),
        provider: "claude-code".into(),
        model: Some("claude-opus-5-5".into()),
        workspace: Some(W.into()),
        role: "Review pull requests.\n".into(),
        tools: vec![ToolSpec::Stdio {
            name: "github".into(),
            command: "npx".into(),
            args: vec!["-y".into(), "@modelcontextprotocol/server-github".into()],
            env: IndexMap::from([(
                "GITHUB_PERSONAL_ACCESS_TOKEN".to_string(),
                "${GITHUB_TOKEN}".to_string(),
            )]),
        }],
        rights: Rights {
            allow: vec![
                Right::Builtin(BuiltinRight::FilesRead),
                mcp("get_pull_request"),
            ],
            ask: vec![mcp("add_issue_comment")],
            deny: vec![Right::Builtin(BuiltinRight::Shell)],
        },
        skills: vec![escadre_provider::SkillSpec {
            name: "code-review".into(),
            files: vec![escadre_provider::SkillFile {
                path: "SKILL.md".into(),
                content: "---\nname: code-review\n---\n".into(),
            }],
        }],
        ..AgentSpec::default()
    }
}

#[test]
fn turns_a_workspace_escadre_wrote_back_into_its_agent() {
    let fs = workspace(&[
        ("CLAUDE.md", &format!("{HEADER}Review pull requests.\n")),
        (".claude/settings.json", SETTINGS),
        (".mcp.json", MCP),
        (
            ".claude/skills/code-review/SKILL.md",
            "---\nname: code-review\n---\n",
        ),
    ]);
    let rendered = ClaudeCode
        .render(&reviewer(), &HostInfo::default())
        .unwrap();
    for r in &rendered {
        assert_eq!(
            fs.read_file(&r.id),
            r.content,
            "{} is byte for byte the render",
            r.label
        );
    }
    let agents = list(&fs, &[], &[]);
    assert_eq!(
        agents,
        [ImportedAgent {
            name: "reviewer".into(),
            identity: W.into(),
            native: "~/agents/reviewer".into(),
            name_is_native: false,
            workspace: Some(W.into()),
            model: Some("claude-opus-5-5".into()),
            role: "Review pull requests.\n".into(),
            skills: reviewer().skills,
            tools: reviewer().tools,
            rights: ImportedRights {
                allow: vec!["files.read".into(), "github.get_pull_request".into()],
                ask: vec!["github.add_issue_comment".into()],
                deny: vec!["shell".into()],
            },
            files: vec![
                format!("file:{W}/CLAUDE.md"),
                format!("file:{W}/.mcp.json"),
                format!("file:{W}/.claude/settings.json"),
                format!("file:{W}/.claude/skills/code-review/SKILL.md"),
            ],
            warnings: vec![
                Diagnostic::warning(
                    "import/literal-value",
                    "tools.github.args stays as text in escadre.yaml"
                )
                .with_fix("make it a variable if it's a secret")
            ],
            ..ImportedAgent::default()
        }]
    );
}

trait ReadFile {
    fn read_file(&self, id: &str) -> String;
}

impl ReadFile for MemoryFs {
    fn read_file(&self, id: &str) -> String {
        self.read(id.strip_prefix("file:").unwrap())
            .unwrap()
            .unwrap_or_default()
    }
}

/// The rows a workspace with `files` gets.
fn rows(files: &[(&str, &str)]) -> Vec<Unsupported> {
    let mut agents = list(&workspace(files), &[], &[]);
    assert_eq!(agents.len(), 1);
    agents.remove(0).unsupported
}

fn row(label: &str, message: &str, fix: &str) -> Unsupported {
    Unsupported::new(label, message).with_fix(fix)
}

const S: &str = ".claude/settings.json";

/// A workspace's files: path and content.
type Files<'a> = Vec<(&'a str, &'a str)>;
const ROLE: (&str, &str) = ("CLAUDE.md", "Review.\n");
const OK: &str = "{\"permissions\": {\"defaultMode\": \"default\"}}";

#[test]
fn says_why_each_workspace_cant_be_imported_as_it_is() {
    let keep_out = "leave this agent out of Escadre for now if they restrict it; otherwise remove them, then rerun escadre import";
    let cases: Vec<(Files, Vec<Unsupported>)> = vec![
        (
            vec![(S, OK)],
            vec![row(
                "CLAUDE.md",
                "is missing, and Escadre writes the role there",
                "create it with the agent's instructions",
            )],
        ),
        (
            vec![ROLE, (".claude/skills/x/notes.md", "")],
            vec![
                row(
                    S,
                    "is missing, and Escadre writes permissions.defaultMode there",
                    "create it with {\"permissions\": {\"defaultMode\": \"default\"}}",
                ),
                row(
                    ".claude/skills/x",
                    "has no SKILL.md",
                    "add one, or remove the folder",
                ),
            ],
        ),
        (
            vec![
                ROLE,
                (S, "{\n  \"permissions\": {\n    \"defaultMode\": }\n}"),
            ],
            vec![row(
                S,
                "isn't valid JSON (line 3, column 20)",
                "fix it, then rerun escadre import",
            )],
        ),
        (
            vec![
                ROLE,
                (
                    S,
                    "{\"hooks\": {}, \"permissions\": {\"defaultMode\": \"default\"}, \"env\": {}}",
                ),
            ],
            vec![row(
                S,
                "holds settings Escadre doesn't manage: hooks, env",
                keep_out,
            )],
        ),
        (
            vec![
                ROLE,
                (S, OK),
                (".mcp.json", "{\"mcpServers\": {}, \"x\": 1}"),
            ],
            vec![row(
                ".mcp.json",
                "holds settings Escadre doesn't manage: x",
                keep_out,
            )],
        ),
        (
            vec![ROLE, (S, "{\"permissions\": {}}")],
            vec![row(
                S,
                "has no permissions.defaultMode, and Escadre always writes \"default\"",
                "set permissions.defaultMode to \"default\"",
            )],
        ),
        (
            vec![
                ROLE,
                (S, "{\"permissions\": {\"defaultMode\": \"acceptEdits\"}}"),
            ],
            vec![row(
                S,
                "sets permissions.defaultMode to \"acceptEdits\", and Escadre always writes \"default\"",
                "set permissions.defaultMode to \"default\"",
            )],
        ),
        (
            vec![
                ROLE,
                (
                    S,
                    "{\"permissions\": {\"defaultMode\": \"default\", \"allow\": [\"Bash(npm run test *)\"], \"deny\": [\"Read(./.env)\"]}}",
                ),
            ],
            vec![
                row(
                    S,
                    "has a rule Escadre can't express: Bash(npm run test *)",
                    "remove it (Claude Code then asks before those calls), then rerun escadre import",
                ),
                row(
                    S,
                    "has a deny rule Escadre can't express: Read(./.env)",
                    "leave this agent out of Escadre for now: removing the rule would let it do more",
                ),
            ],
        ),
        (
            vec![
                ROLE,
                (
                    S,
                    "{\"permissions\": {\"defaultMode\": \"default\", \"allow\": [\"mcp__jira__search\"]}}",
                ),
            ],
            vec![row(
                S,
                "has a rule for a server .mcp.json doesn't define: mcp__jira__search",
                "remove it, or add jira to .mcp.json",
            )],
        ),
        (
            vec![
                ROLE,
                (
                    S,
                    "{\"permissions\": {\"defaultMode\": \"default\", \"allow\": [\"Bash\"], \"deny\": [\"Bash\"]}}",
                ),
            ],
            vec![row(
                S,
                "lists Bash in both allow and deny",
                "keep it in deny only, then rerun escadre import",
            )],
        ),
        (
            vec![
                ROLE,
                (S, OK),
                (
                    ".mcp.json",
                    "{\"mcpServers\": {\"github\": {\"command\": \"npx\"}, \"docs\": {\"type\": \"http\", \"url\": \"https://x\"}}}",
                ),
            ],
            vec![row(
                S,
                "should set enabledMcpjsonServers to [\"github\", \"docs\"], the servers of .mcp.json in order",
                "set it to that list",
            )],
        ),
        (
            vec![
                ROLE,
                (
                    S,
                    "{\"permissions\": {\"defaultMode\": \"default\"}, \"enabledMcpjsonServers\": [\"My Server\"]}",
                ),
                (
                    ".mcp.json",
                    "{\"mcpServers\": {\"My Server\": {\"command\": \"x\"}}}",
                ),
            ],
            vec![row(
                ".mcp.json",
                "has a server name Escadre can't use: \"My Server\"",
                "rename it with lowercase letters, digits and dashes (not shell, files or web)",
            )],
        ),
        // A valid tool name that looks like a secret goes through the same gate (DECISIONS 94).
        (
            vec![
                ROLE,
                (
                    S,
                    "{\"permissions\": {\"defaultMode\": \"default\"}, \"enabledMcpjsonServers\": [\"sk-testtoken1234567890\"]}",
                ),
                (
                    ".mcp.json",
                    "{\"mcpServers\": {\"sk-testtoken1234567890\": {\"command\": \"x\"}}}",
                ),
            ],
            vec![row(
                ".mcp.json",
                "has a server name Escadre can't use (it looks like it holds a secret, so it isn't shown)",
                "rename it with lowercase letters, digits and dashes (not shell, files or web)",
            )],
        ),
        (
            vec![
                ROLE,
                (
                    S,
                    "{\"permissions\": {\"defaultMode\": \"default\"}, \"enabledMcpjsonServers\": [\"github\", \"s\"]}",
                ),
                (
                    ".mcp.json",
                    "{\"mcpServers\": {\"github\": {\"command\": \"npx\", \"timeout\": 5}, \"s\": {\"type\": \"sse\", \"url\": \"https://x\"}}}",
                ),
            ],
            vec![
                row(
                    ".mcp.json",
                    "server github uses settings Escadre doesn't manage: timeout",
                    "remove them, then rerun escadre import",
                ),
                row(
                    ".mcp.json",
                    "server s uses settings Escadre doesn't manage: type \"sse\"",
                    "remove them, then rerun escadre import",
                ),
            ],
        ),
        (
            vec![
                ROLE,
                (
                    S,
                    "{\"permissions\": {\"defaultMode\": \"default\"}, \"enabledMcpjsonServers\": [\"github\", \"docs\"]}",
                ),
                (
                    ".mcp.json",
                    "{\"mcpServers\": {\"github\": {\"command\": \"npx\", \"env\": {\"GITHUB_PERSONAL_ACCESS_TOKEN\": \"ghp_x\"}}, \"docs\": {\"type\": \"http\", \"url\": \"https://u:p@mcp.example.com\", \"headers\": {\"Authorization\": \"Bearer abc\", \"X-Api-Key\": \"k\"}}}}",
                ),
            ],
            vec![
                row(
                    ".mcp.json",
                    "server github keeps a secret in the file: env GITHUB_PERSONAL_ACCESS_TOKEN",
                    "replace it with ${GITHUB_PERSONAL_ACCESS_TOKEN}, then export that variable where you run claude",
                ),
                row(
                    ".mcp.json",
                    "server docs has a credential in its url",
                    "move it to a header that reads ${DOCS_TOKEN}, then rerun escadre import",
                ),
                row(
                    ".mcp.json",
                    "server docs keeps a secret in the file: header Authorization",
                    "replace it with Bearer ${DOCS_TOKEN}, then export that variable where you run claude",
                ),
                row(
                    ".mcp.json",
                    "server docs keeps a secret in the file: header X-Api-Key",
                    "replace it with ${DOCS_X_API_KEY}, then export that variable where you run claude",
                ),
            ],
        ),
        (
            vec![
                ROLE,
                (
                    S,
                    "{\"permissions\": {\"defaultMode\": \"default\"}, \"enabledMcpjsonServers\": [\"api\"]}",
                ),
                (
                    ".mcp.json",
                    "{\"mcpServers\": {\"api\": {\"type\": \"http\", \"url\": \"${API_URL:-https://api.example.com}\"}}}",
                ),
            ],
            vec![row(
                ".mcp.json",
                "server api uses a default Escadre can't express: ${API_URL:-…}",
                "drop the :- part",
            )],
        ),
        (
            vec![
                ROLE,
                (
                    S,
                    "{\"permissions\": {\"defaultMode\": \"default\"}, \"enabledMcpjsonServers\": [\"github\"]}",
                ),
                (
                    ".mcp.json",
                    "{\"mcpServers\": {\"github\": {\"command\": \"npx\", \"args\": [\"server\", \"--api-key\", \"sk-test-1\"]}}}",
                ),
            ],
            vec![row(
                ".mcp.json",
                "server github keeps a secret in its args: --api-key",
                "pass it through an environment variable, then rerun escadre import",
            )],
        ),
        // `.mcp.json` couldn't be modeled: no row guesses what servers it defines.
        (
            vec![
                ROLE,
                (
                    S,
                    "{\"permissions\": {\"defaultMode\": \"default\", \"allow\": [\"mcp__github__x\"]}, \"enabledMcpjsonServers\": [\"github\"]}",
                ),
                (
                    ".mcp.json",
                    "{\"mcpServers\": {\"github\": {\"command\": \"npx\"},}}",
                ),
            ],
            vec![row(
                ".mcp.json",
                "isn't valid JSON (line 1, column 46)",
                "fix it, then rerun escadre import",
            )],
        ),
        (
            vec![
                ROLE,
                (
                    S,
                    "{\"permissions\": {\"defaultMode\": \"default\", \"allow\": [\"mcp__github__x\"]}, \"enabledMcpjsonServers\": [\"github\"]}",
                ),
                (
                    ".mcp.json",
                    "{\"mcpServers\": {\"github\": {\"command\": \"npx\"}}, \"x\": 1}",
                ),
            ],
            vec![row(
                ".mcp.json",
                "holds settings Escadre doesn't manage: x",
                keep_out,
            )],
        ),
    ];
    for (files, expected) in cases {
        assert_eq!(rows(&files), expected, "{files:?}");
    }
}

/// DECISIONS 80: a row quotes tool file text only when DECISIONS 74's check finds no secret in it.
#[test]
fn never_quotes_tool_text_that_looks_like_a_secret() {
    let hidden = "(it looks like it holds a secret, so it isn't shown)";
    let settings = |permissions: &str| {
        format!("{{\"permissions\": {{{permissions}}}, \"enabledMcpjsonServers\": [\"github\"]}}")
    };
    let mcp = |server: &str| format!("{{\"mcpServers\": {{\"github\": {server}}}}}");
    // DECISIONS 82: a rule that looks like it holds a secret blocks, whatever list it's in.
    let secret_rule = || {
        row(
            S,
            "has a rule that looks like it holds a secret, so it isn't shown",
            "if it holds a secret, remove it from the tool's settings and add it to escadre.yaml as a variable; otherwise leave this agent out of Escadre for now",
        )
    };
    let cases: Vec<(String, String, Vec<Unsupported>)> = vec![
        (
            settings(
                "\"defaultMode\": \"default\", \"allow\": [\"Bash(curl -H \\\"Authorization: Bearer ghp_testtoken1\\\" https://api.github.com)\"]",
            ),
            mcp("{\"command\": \"npx\"}"),
            vec![secret_rule()],
        ),
        (
            settings(
                "\"defaultMode\": \"default\", \"deny\": [\"Bash(export TOKEN=test-abc123)\"]",
            ),
            mcp("{\"command\": \"npx\"}"),
            vec![secret_rule()],
        ),
        (
            settings("\"defaultMode\": \"default\", \"ask\": [\"mcp__ghp_testtoken1\"]"),
            mcp("{\"command\": \"npx\"}"),
            vec![secret_rule()],
        ),
        (
            settings("\"defaultMode\": \"sk-test-abc123\""),
            mcp("{\"command\": \"npx\"}"),
            vec![row(
                S,
                &format!("sets permissions.defaultMode {hidden}"),
                "set permissions.defaultMode to \"default\"",
            )],
        ),
        (
            settings("\"defaultMode\": \"default\""),
            mcp("{\"type\": \"xoxb-test-abc123\", \"url\": \"https://x\"}"),
            vec![row(
                ".mcp.json",
                &format!("server github uses settings Escadre doesn't manage: type {hidden}"),
                "remove them, then rerun escadre import",
            )],
        ),
        (
            settings(
                "\"defaultMode\": \"default\", \"allow\": [\"Bash(API_KEY=test-abcd1234 npm start)\"]",
            ),
            mcp("{\"command\": \"npx\"}"),
            vec![secret_rule()],
        ),
        (
            settings("\"defaultMode\": \"default\", \"deny\": [\"Bash(TOKEN=test-abc123 make)\"]"),
            mcp("{\"command\": \"npx\"}"),
            vec![secret_rule()],
        ),
        // The server is plain, the rest of the rule isn't.
        (
            settings(
                "\"defaultMode\": \"default\", \"ask\": [\"mcp__nope__x(Bearer ghp_testtoken1)\"]",
            ),
            mcp("{\"command\": \"npx\"}"),
            vec![secret_rule()],
        ),
        (
            settings(
                "\"defaultMode\": \"default\", \"allow\": [\"mcp__github__ghp_testtoken1\"], \"deny\": [\"mcp__github__ghp_testtoken1\"]",
            ),
            mcp("{\"command\": \"npx\"}"),
            vec![secret_rule()],
        ),
        // A clean pattern is still quoted.
        (
            settings(
                "\"defaultMode\": \"default\", \"allow\": [\"Bash(curl https://api.github.com)\"]",
            ),
            mcp("{\"command\": \"npx\"}"),
            vec![row(
                S,
                "has a rule Escadre can't express: Bash(curl https://api.github.com)",
                "remove it (Claude Code then asks before those calls), then rerun escadre import",
            )],
        ),
    ];
    for (settings, mcp, expected) in cases {
        let files = [ROLE, (S, settings.as_str()), (".mcp.json", mcp.as_str())];
        let found = rows(&files);
        assert_eq!(found, expected, "{settings} {mcp}");
        let text = format!("{found:?}");
        for secret in ["ghp_testtoken1", "test-abc123", "sk-test", "xoxb-test"] {
            assert!(!text.contains(secret), "{secret} is never shown");
        }
    }

    // Nothing of a secret rule is written: no right, in any list; a clean rule still is one.
    let fs = workspace(&[
        ROLE,
        (
            S,
            &settings(
                "\"defaultMode\": \"default\", \"allow\": [\"Read\", \"mcp__github__ghp_testtoken1\"]",
            ),
        ),
        (".mcp.json", &mcp("{\"command\": \"npx\"}")),
    ]);
    let agent = list(&fs, &[], &[]).remove(0);
    assert_eq!(agent.unsupported, [secret_rule()]);
    assert_eq!(
        agent.rights,
        ImportedRights {
            allow: vec!["files.read".into()],
            ..ImportedRights::default()
        }
    );
    assert!(!format!("{agent:?}").contains("ghp_testtoken1"));

    let fs = workspace(&[
        ROLE,
        (S, &settings("\"defaultMode\": \"default\"")),
        (
            ".mcp.json",
            &mcp("{\"command\": \"/home/me/.local/sk-proj-test123/bin/server\"}"),
        ),
    ]);
    let agent = list(&fs, &[], &[]).remove(0);
    // DECISIONS 121: a command that looks secret is a row, never a warning or text.
    assert_eq!(
        agent.unsupported,
        [
            Unsupported::new(".mcp.json", "server github keeps a secret in its command")
                .with_fix("pass it through an environment variable, then rerun escadre import")
        ]
    );
    assert_eq!(agent.warnings, []);
}

#[test]
fn blocks_symlinks_in_skills_and_never_follows_them() {
    let fs = workspace(&[ROLE, (S, OK), (".claude/skills/ok/SKILL.md", "x")]);
    fs.set_symlink(&format!("{W}/.claude/skills/linked"), "/elsewhere/skill");
    fs.set_symlink(
        &format!("{W}/.claude/skills/ok/loop"),
        &format!("{W}/.claude/skills/ok"),
    );
    let agents = list(&fs, &[], &[]);
    let fix = "replace it with the file it points to, or remove it";
    assert_eq!(
        agents[0].unsupported,
        [
            row(
                ".claude/skills/linked",
                "is a symbolic link, and Escadre copies files",
                fix
            ),
            row(
                ".claude/skills/ok/loop",
                "is a symbolic link, and Escadre copies files",
                fix
            ),
        ]
    );

    let fs = workspace(&[ROLE, (S, OK)]);
    fs.set_symlink(&format!("{W}/.claude/skills"), "/elsewhere/skills");
    fs.set("/elsewhere/skills/x/SKILL.md", "x");
    let agent = list(&fs, &[], &[]).remove(0);
    assert_eq!(
        agent.unsupported,
        [row(
            ".claude/skills",
            "is a symbolic link, and Escadre copies files",
            fix
        )]
    );
    assert_eq!(agent.skills, []);
}

#[test]
fn ignores_hidden_files_inside_skill_folders_and_never_copies_them() {
    let fs = workspace(&[
        ROLE,
        (S, OK),
        (".claude/skills/a/SKILL.md", "a"),
        (".claude/skills/a/.DS_Store", "junk"),
        (".claude/skills/a/.git/config", "junk"),
        (".claude/skills/a-b/SKILL.md", "ab"),
        (".claude/skills/a/b/c.md", "c"),
        (".claude/skills/.DS_Store", "junk"),
        (".claude/skills/.cache/SKILL.md", "junk"),
    ]);
    fs.set(&format!("{W}/.claude/skills/sorted/SKILL.md"), "s");
    fs.set(&format!("{W}/.claude/skills/sorted/a/x.md"), "x");
    fs.set(&format!("{W}/.claude/skills/sorted/b.md"), "b");
    fs.set_symlink(&format!("{W}/.claude/skills/a/.link"), "/elsewhere");
    fs.set_symlink(&format!("{W}/.claude/skills/.linked"), "/elsewhere");
    // Files and links of a hidden folder, merged in path order.
    fs.set(&format!("{W}/.claude/skills/.cache/z.md"), "z");
    fs.set_symlink(&format!("{W}/.claude/skills/.cache/b-link"), "/elsewhere");
    let agent = list(&fs, &[], &[]).remove(0);
    assert_eq!(agent.unsupported, []);
    let skills: Vec<(&str, Vec<&str>)> = agent
        .skills
        .iter()
        .map(|s| {
            let paths = s.files.iter().map(|f| f.path.as_str()).collect();
            (s.name.as_str(), paths)
        })
        .collect();
    assert_eq!(
        skills,
        [
            ("a", vec!["SKILL.md", "b/c.md"]),
            ("a-b", vec!["SKILL.md"]),
            ("sorted", vec!["SKILL.md", "a/x.md", "b.md"]),
        ],
        "sorted by path as strings"
    );
    assert_eq!(
        agent.files,
        [
            format!("file:{W}/CLAUDE.md"),
            format!("file:{W}/.claude/settings.json"),
            // A hidden folder at the root of the skills folder isn't a skill, but its files are
            // ones the adoption check names; a hidden file there is ignored (DECISIONS 81).
            format!("file:{W}/.claude/skills/.cache/SKILL.md"),
            format!("file:{W}/.claude/skills/.cache/b-link"),
            format!("file:{W}/.claude/skills/.cache/z.md"),
            // A hidden symlink may lead to a folder, so it's named too.
            format!("file:{W}/.claude/skills/.linked"),
            format!("file:{W}/.claude/skills/a/SKILL.md"),
            format!("file:{W}/.claude/skills/a/b/c.md"),
            format!("file:{W}/.claude/skills/a-b/SKILL.md"),
            format!("file:{W}/.claude/skills/sorted/SKILL.md"),
            format!("file:{W}/.claude/skills/sorted/a/x.md"),
            format!("file:{W}/.claude/skills/sorted/b.md"),
        ]
    );
}

/// A file system whose reads and listings of the paths under `broken` fail.
struct Unreadable<'a> {
    inner: &'a MemoryFs,
    broken: Vec<String>,
}

impl Unreadable<'_> {
    fn check(&self, path: &str) -> Result<()> {
        match self.broken.iter().any(|b| path.starts_with(b.as_str())) {
            true => Err(Error::Message(format!("can't read {path}: denied"))),
            false => Ok(()),
        }
    }
}

impl FileSystem for Unreadable<'_> {
    fn read(&self, path: &str) -> Result<Option<String>> {
        self.check(path)?;
        self.inner.read(path)
    }
    fn write(&self, path: &str, content: &str) -> Result<()> {
        self.inner.write(path, content)
    }
    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> Result<()> {
        self.inner.remove(path, prune_up_to)
    }
    fn exists(&self, path: &str) -> Result<bool> {
        self.check(path)?;
        self.inner.exists(path)
    }
    fn entries(&self, path: &str) -> Result<Option<Vec<DirEntry>>> {
        self.check(path)?;
        self.inner.entries(path)
    }
}

#[test]
fn blocks_only_the_workspace_it_cant_read_and_keeps_listing() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{HOME}/.claude.json"),
        "{\"projects\": {\"/srv/locked\": {}, \"/srv/half\": {}, \"/srv/ok\": {}}}",
    );
    fs.set("/srv/locked/CLAUDE.md", "Locked.\n");
    fs.set("/srv/half/CLAUDE.md", "Half.\n");
    fs.set("/srv/half/.claude/settings.json", OK);
    fs.set("/srv/half/.claude/skills/x/SKILL.md", "x");
    fs.set("/srv/half/.claude/skills/x/notes.md", "n");
    fs.set("/srv/half/.claude/skills/y/SKILL.md", "y");
    fs.set("/srv/ok/CLAUDE.md", "Ok.\n");
    fs.set("/srv/ok/.claude/settings.json", OK);
    // An unreadable `.mcp.json` gives its own row only, never a guess about its servers.
    fs.set("/srv/mcp/CLAUDE.md", "Mcp.\n");
    fs.set(
        "/srv/mcp/.claude/settings.json",
        "{\"permissions\": {\"defaultMode\": \"default\", \"allow\": [\"mcp__github__x\"]}, \"enabledMcpjsonServers\": [\"github\"]}",
    );
    fs.set("/srv/mcp/.mcp.json", "{}");
    let broken = Unreadable {
        inner: &fs,
        broken: vec![
            "/srv/locked".into(),
            "/srv/half/.claude/settings.json".into(),
            "/srv/half/.claude/skills/x/notes.md".into(),
            "/srv/half/.claude/skills/y".into(),
            "/srv/mcp/.mcp.json".into(),
        ],
    };
    let agents = list_on(&broken, &[], &["/srv/mcp"]);
    assert!(fs.ops().is_empty(), "list never writes");
    let names: Vec<&str> = agents.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(
        names,
        ["locked", "half", "ok", "mcp"],
        "no candidate is dropped"
    );
    let file = |label: &str| {
        row(
            label,
            "can't be read",
            &format!("make {label} a readable file, or remove it"),
        )
    };
    let folder = |label: &str| {
        row(
            label,
            "can't be read",
            &format!("make {label} a readable folder, or remove it"),
        )
    };
    assert_eq!(
        agents[0].unsupported,
        [
            file("CLAUDE.md"),
            file(".mcp.json"),
            file(S),
            folder(".claude/skills")
        ]
    );
    assert_eq!(
        agents[1].unsupported,
        [
            file(S),
            file(".claude/skills/x/notes.md"),
            folder(".claude/skills/y"),
        ]
    );
    assert_eq!(agents[2].unsupported, []);
    assert_eq!(agents[3].unsupported, [file(".mcp.json")]);
    for agent in &agents {
        let text = format!("{agent:?}");
        assert!(!text.contains("denied"), "no error text: {text}");
    }

    let cfg = Unreadable {
        inner: &fs,
        broken: vec![format!("{HOME}/.claude.json")],
    };
    let agents = list_on(&cfg, &[], &["/srv/ok"]);
    assert_eq!(
        agents[0].warnings,
        [Diagnostic::warning(
            "claude-code/projects-unreadable",
            "can't read ~/.claude.json"
        )]
    );
    assert_eq!(agents[1].name, "ok");
}

#[test]
fn finds_candidates_where_claude_code_records_them_and_warns_about_the_rest() {
    let fs = MemoryFs::new();
    fs.set(&format!("{HOME}/.claude.json"), "{\"projects\": nope}");
    fs.set(
        "/srv/cfg/.claude.json",
        "{\"projects\": {\"/srv/docs\": {}, \"/srv/empty\": {}}}",
    );
    fs.set("/srv/docs/CLAUDE.md", "Docs.\n");
    fs.set_dir("/srv/empty");
    fs.set("/srv/extra/.claude/settings.json", OK);
    fs.set(&format!("{W}/CLAUDE.md"), "Review.\n");
    fs.set(&format!("{W}/.claude/agents/triage.md"), "x");
    fs.set(&format!("{W}/.claude/agents/docs.md"), "x");
    let agents = list(
        &fs,
        &[("CLAUDE_CONFIG_DIR", "/srv/cfg")],
        &["/srv/extra", "/srv/docs/", W],
    );
    let names: Vec<&str> = agents.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(
        names,
        ["", "docs", "extra", "reviewer"],
        "each directory once, in order"
    );
    assert_eq!(
        agents[0].warnings,
        [Diagnostic::warning(
            "claude-code/projects-unreadable",
            "can't read ~/.claude.json: line 1, column 15"
        )]
    );
    assert_eq!(
        agents[3].warnings,
        [Diagnostic::warning("claude-code/subagents", "~/agents/reviewer/.claude/agents has subagents escadre.yaml doesn't describe: docs, triage")
            .with_fix("they keep working as they are")]
    );
}

#[test]
fn reads_each_file_once_and_warns_about_projects_it_cant_read() {
    for (text, warning) in [
        ("{\"projects\": [\"/srv/ok\"]}", "can't read ~/.claude.json"),
        ("[]", "can't read ~/.claude.json"),
        (
            "{\"projects\": nope}",
            "can't read ~/.claude.json: line 1, column 15",
        ),
    ] {
        let fs = MemoryFs::new();
        fs.set(&format!("{HOME}/.claude.json"), text);
        fs.set("/srv/ok/CLAUDE.md", "Ok.\n");
        // `CLAUDE_CONFIG_DIR` naming the home reads `~/.claude.json` once.
        let agents = list(&fs, &[("CLAUDE_CONFIG_DIR", HOME)], &["/srv/ok"]);
        assert_eq!(
            agents[0].warnings,
            [Diagnostic::warning(
                "claude-code/projects-unreadable",
                warning
            )],
            "{text}"
        );
        assert_eq!(agents.len(), 2, "{text}");
    }
    let fs = MemoryFs::new();
    fs.set(&format!("{HOME}/.claude.json"), "{\"numStartups\": 3}");
    assert_eq!(list(&fs, &[], &[]), [], "no projects yet is no warning");
}

#[test]
fn keeps_role_text_after_front_matter_and_warns_about_literal_values() {
    let fs = workspace(&[
        ("CLAUDE.md", "---\ntitle: notes\n---\nReview.\n"),
        (
            S,
            "{\"permissions\": {\"defaultMode\": \"default\"}, \"enabledMcpjsonServers\": [\"github\", \"docs\"]}",
        ),
        (
            ".mcp.json",
            "{\"mcpServers\": {\"github\": {\"command\": \"/opt/homebrew/bin/npx\", \"args\": [\"${GITHUB_ARG}\"], \"env\": {\"LOG_LEVEL\": \"debug\", \"GITHUB_TOKEN\": \"${GITHUB_TOKEN}\"}}, \"docs\": {\"type\": \"http\", \"url\": \"https://docs.example.com/mcp?team=core\", \"headers\": {\"Authorization\": \"Bearer ${DOCS_TOKEN}\"}}}}",
        ),
    ]);
    let agent = list(&fs, &[], &[]).remove(0);
    assert_eq!(agent.role, "---\ntitle: notes\n---\nReview.\n");
    assert_eq!(agent.unsupported, []);
    assert_eq!(
        agent.warnings,
        [
            Diagnostic::warning("import/literal-value", "tools.github.env.LOG_LEVEL stays as text in escadre.yaml")
                .with_fix("make it a variable if it's a secret"),
            Diagnostic::warning("import/absolute-command", "tools.github.command is an absolute path (/opt/homebrew/bin/npx), so it only works where that file exists")
                .with_fix("use the command's name if it's on PATH"),
            Diagnostic::warning("import/literal-value", "tools.docs.url stays as text in escadre.yaml")
                .with_fix("make it a variable if it's a secret"),
        ]
    );
}

#[test]
fn passes_rule_13_listing_its_own_render() {
    conformance(&ClaudeCode, &[Case::new("reviewer", reviewer())]);
}

/// DECISIONS 94: an env key or header name that looks like a secret blocks the workspace and
/// never reaches the tool import would write, whatever its value.
#[test]
fn keeps_a_secret_looking_env_key_or_header_out_of_the_tool() {
    // A token after a dot counts too (DECISIONS 99).
    let token = "ghp_testtoken0123456789abcdef";
    let mcp = format!(
        "{{\"mcpServers\": {{\"github\": {{\"command\": \"npx\", \"env\": {{\"{token}\": \"${{GITHUB_TOKEN}}\", \"X.{token}\": \"v\", \"LOG_LEVEL\": \"info\"}}}}, \"docs\": {{\"type\": \"http\", \"url\": \"https://mcp.example.com/mcp\", \"headers\": {{\"{token}\": \"${{DOCS_TOKEN}}\", \"X.{token}\": \"v\"}}}}}}}}"
    );
    let settings = "{\"permissions\": {\"defaultMode\": \"default\"}, \"enabledMcpjsonServers\": [\"github\", \"docs\"]}";
    let agents = list(
        &workspace(&[
            ("CLAUDE.md", "Review.\n"),
            (".claude/settings.json", settings),
            (".mcp.json", &mcp),
        ]),
        &[],
        &[],
    );
    let agent = &agents[0];
    assert_eq!(agent.unsupported.len(), 2, "{:?}", agent.unsupported);
    assert_eq!(agent.tools.len(), 2);
    assert!(
        !format!("{:?}", agent.tools).contains(token),
        "{:?}",
        agent.tools
    );
    assert!(format!("{:?}", agent.tools).contains("LOG_LEVEL"));
}
