//! What `import` lists for `kimi` (M8 spec §8.9, §3.5, M7 §7.2 to §7.4): the agent files of each
//! `--path` directory, turned back into their agents with their values moved to variables, and a
//! fixture per row of §8.9's table and of the rows the M7 and M8 reviews added. `list` only ever
//! reads.

mod common;

use std::collections::BTreeMap;

use common::*;
use escadre_kimi::Kimi;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, Diagnostic, DirEntry, Error, FileSystem, ImportedAgent, ImportedRights,
    ImportedSecret, ListContext, Provider, ReadOnlyFs, Result, Rights, Secret, ToolSpec,
    Unsupported,
};

const LABEL: &str = ".kimi-code/agents/reviewer.md";
const MCP: &str = ".kimi-code/mcp.json";
const LEAVE_OUT: &str = "leave this agent out of Escadre for now";
const REMOVE: &str = "remove them, then rerun escadre import";
const NOT_SHOWN: &str = "(it looks like it holds a secret, so it isn't shown)";
/// Obviously fake tokens with a known prefix, which no row may show.
const CANARY: &str = "ghp_canaryAAAAAAAAAAAAAAAAAAAAAAAA";

fn list_on(fs: &dyn FileSystem, paths: &[&str]) -> Vec<ImportedAgent> {
    let read_only = ReadOnlyFs::new(fs, "kimi", "listing");
    Kimi.list(&ListContext {
        host: ctx(&read_only),
        paths: paths.iter().map(|p| p.to_string()).collect(),
    })
    .unwrap()
}

fn list(fs: &MemoryFs, paths: &[&str]) -> Vec<ImportedAgent> {
    let agents = list_on(fs, paths);
    assert!(fs.ops().is_empty(), "list never writes");
    agents
}

/// A workspace holding exactly what `apply` writes for `agent`, values included.
fn applied(agent: &AgentSpec) -> MemoryFs {
    let fs = MemoryFs::new();
    for resource in render(agent) {
        fs.set(&resource.id["file:".len()..], &resource.content);
    }
    fs
}

/// The agent `escadre.yaml` would hold for `found`, with the values it found.
fn spec_of(found: &ImportedAgent) -> AgentSpec {
    let parse = |list: &[String]| list.iter().map(|r| right(r)).collect();
    AgentSpec {
        name: found.name.clone(),
        provider: "kimi".into(),
        workspace: found.workspace.clone(),
        model: found.model.clone(),
        role: found.role.clone(),
        skills: found.skills.clone(),
        tools: found.tools.clone(),
        rights: Rights {
            allow: parse(&found.rights.allow),
            ask: parse(&found.rights.ask),
            deny: parse(&found.rights.deny),
        },
        vars: found.vars.clone(),
        ..AgentSpec::default()
    }
}

fn secret(value: &str) -> Secret {
    Secret::new(value.into())
}

fn literal(path: &str) -> Diagnostic {
    Diagnostic::warning(
        "import/literal-value",
        format!("{path} stays as text in escadre.yaml"),
    )
    .with_fix("make it a variable if it's a secret")
}

#[test]
fn turns_the_workspace_escadre_wrote_back_into_its_agent() {
    let fs = applied(&with_values(example()));
    let found = list(&fs, &[W]);
    let from = |what: &str| format!("~/agents/reviewer/.kimi-code/mcp.json ({what})");
    assert_eq!(
        found,
        [ImportedAgent {
            name: "reviewer".into(),
            identity: W.into(),
            native: "~/agents/reviewer".into(),
            name_is_native: true,
            workspace: Some(W.into()),
            model: None,
            role: "You review pull requests.\n".into(),
            skills: vec![skill()],
            tools: vec![
                ToolSpec::Stdio {
                    name: "github".into(),
                    command: "npx".into(),
                    args: vec!["-y".into(), "@modelcontextprotocol/server-github".into()],
                    env: map(&[(
                        "GITHUB_PERSONAL_ACCESS_TOKEN",
                        "${GITHUB_PERSONAL_ACCESS_TOKEN}"
                    )]),
                },
                ToolSpec::Http {
                    name: "docs".into(),
                    url: "https://mcp.example.com/mcp".into(),
                    headers: map(&[("Authorization", "Bearer ${DOCS_TOKEN}")]),
                },
            ],
            rights: ImportedRights {
                allow: strings(&["files.read", "files.write", "github.*", "docs.*"]),
                ask: vec![],
                deny: strings(&[
                    "shell",
                    "web.fetch",
                    "web.search",
                    "github.merge_pull_request"
                ]),
            },
            channels: vec![],
            secrets: vec![
                ImportedSecret {
                    name: "GITHUB_PERSONAL_ACCESS_TOKEN".into(),
                    from: from("mcpServers.github.env.GITHUB_PERSONAL_ACCESS_TOKEN"),
                },
                ImportedSecret {
                    name: "DOCS_TOKEN".into(),
                    from: from("mcpServers.docs.headers.Authorization"),
                },
            ],
            vars: BTreeMap::from([
                (
                    "GITHUB_PERSONAL_ACCESS_TOKEN".to_string(),
                    secret("ghp_example123")
                ),
                ("DOCS_TOKEN".to_string(), secret("docs-example-456")),
            ]),
            files: vec![
                id(LABEL),
                id(MCP),
                id(".kimi-code/.gitignore"),
                id(".kimi-code/skills/code-review/SKILL.md"),
            ],
            unsupported: vec![],
            // M7 §7.4: args stay as text, as for every provider.
            warnings: vec![literal("tools.github.args")],
        }]
    );
    assert_eq!(
        render(&spec_of(&found[0])),
        render(&with_values(example())),
        "the listed agent renders the same files, values included"
    );
}

/// DECISIONS 103, as for cursor: Escadre leaves an unlisted or denied server out of `mcp.json`
/// and removes it by pattern, so another `mcp.json` may still define it. Dropping the deny would
/// widen the agent, and escadre.yaml can't deny a tool it doesn't define.
#[test]
fn refuses_a_deny_for_a_server_mcp_json_doesn_t_define() {
    let undefined = |item: &str| {
        Unsupported::new(
            LABEL,
            format!("removes {item}, but .kimi-code/mcp.json has no server it matches"),
        )
        .with_fix(LEAVE_OUT)
    };
    // §2.8's agent with no rights: both servers are left out of mcp.json and removed by name.
    let found = list(&applied(&with_values(reviewer())), &[W]).remove(0);
    assert_eq!(
        found.unsupported,
        [undefined("mcp__github__*"), undefined("mcp__docs__*")]
    );
    assert_eq!(
        found.rights,
        ImportedRights {
            allow: strings(&["files.read"]),
            ask: vec![],
            deny: strings(&["shell", "files.write", "web.fetch", "web.search"]),
        },
        "a deny that names no server never becomes a right"
    );
    assert_eq!(found.tools, []);
    assert_eq!(found.vars, BTreeMap::new());
    assert_eq!(
        found.files,
        [id(LABEL), id(".kimi-code/skills/code-review/SKILL.md")]
    );
    // A per-tool deny and a server with characters Escadre writes as `*`, both left out.
    let agent = with_tools(
        vec![stdio("issue-tracker"), docs()],
        &[],
        &[],
        &["docs.delete-page"],
    );
    let found = list(&applied(&agent), &[W]).remove(0);
    assert_eq!(
        found.unsupported,
        [
            undefined("mcp__docs__delete*page"),
            undefined("mcp__issue*tracker__*"),
            undefined("mcp__docs__*"),
        ]
    );
}

#[test]
fn maps_each_pattern_back_to_a_right_that_writes_it() {
    let agent = with_values(with_tools(
        vec![stdio("my-server"), stdio("issue-tracker"), github()],
        &["my-server.get_pull-request", "issue-tracker.*", "github.*"],
        &[],
        &["my-server.merge__pull_request", "github.delete-repo"],
    ));
    let found = list(&applied(&agent), &[W]).remove(0);
    assert_eq!(found.unsupported, []);
    assert_eq!(
        found.rights,
        ImportedRights {
            allow: strings(&[
                "files.read",
                "my-server.get_pull-request",
                "issue-tracker.*",
                "github.*",
            ]),
            ask: vec![],
            deny: strings(&[
                "shell",
                "files.write",
                "web.fetch",
                "web.search",
                "my-server.merge_pull_request",
                "github.delete_repo",
            ]),
        },
        "an allow pattern reads back as written (DECISIONS 113), a deny pattern's * as _"
    );
    let names: Vec<&str> = found.tools.iter().map(ToolSpec::name).collect();
    assert_eq!(names, ["my-server", "issue-tracker", "github"]);
    assert_eq!(render(&spec_of(&found)), render(&agent));
}

#[test]
fn lists_each_agent_file_directly_in_kimi_code_agents_of_each_path() {
    let fs = MemoryFs::new();
    let file = |name: &str| format!("---\n{name}description: x\ntools: []\n---\n\nHelp.\n");
    fs.set(&format!("{W}/{LABEL}"), AGENT_FILE);
    fs.set(&format!("{W}/.kimi-code/agents/Triage_Bot.md"), &file(""));
    fs.set(
        "/srv/support/.kimi-code/agents/x.md",
        &file("name: support\n"),
    );
    // Not agent files: another extension, a bare `.md`, a subdirectory, a symlink.
    fs.set("/srv/other/.kimi-code/agents/README.txt", "x");
    fs.set("/srv/other/.kimi-code/agents/.md", "x");
    fs.set("/srv/other/.kimi-code/agents/old/helper.md", &file(""));
    fs.set_symlink(
        "/srv/other/.kimi-code/agents/linked.md",
        "/srv/shared/linked.md",
    );
    // A workspace `--path` doesn't name.
    fs.set(
        "/home/me/agents/unnamed/.kimi-code/agents/unnamed.md",
        &file(""),
    );
    let found = list(
        &fs,
        &[
            W,
            "/srv/support/",
            "agents/reviewer",
            W,
            "/srv/other",
            "/srv/none",
        ],
    );
    let summary: Vec<(&str, &str, &str, bool, &str)> = found
        .iter()
        .map(|a| {
            (
                a.name.as_str(),
                a.identity.as_str(),
                a.native.as_str(),
                a.name_is_native,
                a.files[0].as_str(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            (
                "triage-bot",
                W,
                "~/agents/reviewer",
                true,
                id(".kimi-code/agents/Triage_Bot.md").as_str()
            ),
            ("reviewer", W, "~/agents/reviewer", true, id(LABEL).as_str()),
            (
                "support",
                "/srv/support",
                "/srv/support",
                true,
                "file:/srv/support/.kimi-code/agents/x.md"
            ),
        ],
        "the front matter's name, else the file's, by the name rule"
    );
    assert_eq!(found[2].workspace.as_deref(), Some("/srv/support"));
}

/// The rows for `example()`'s workspace with the file `label` replaced by `text`.
fn rows_with(label: &str, text: &str) -> Vec<Unsupported> {
    listed_with(label, text).unsupported
}

/// The agent `example()`'s workspace lists with the file `label` replaced by `text`.
fn listed_with(label: &str, text: &str) -> ImportedAgent {
    let fs = applied(&with_values(example()));
    fs.set(&format!("{W}/{label}"), text);
    list(&fs, &[W]).remove(0)
}

/// `AGENT_FILE` with `from` replaced by `to`.
fn agent_file(from: &str, to: &str) -> String {
    assert!(AGENT_FILE.contains(from), "{from}");
    AGENT_FILE.replace(from, to)
}

/// `example()`'s `mcp.json`, values included, with `from` replaced by `to`.
fn mcp_json(from: &str, to: &str) -> String {
    let written = content(&with_values(example()), MCP).unwrap();
    assert!(written.contains(from), "{from}");
    written.replace(from, to)
}

fn row(label: &str, message: &str, fix: Option<&str>) -> Unsupported {
    let row = Unsupported::new(label, message);
    match fix {
        Some(fix) => row.with_fix(fix),
        None => row,
    }
}

const TOOLS: &str = "tools: [\"Read\", \"Grep\", \"Glob\", \"ReadMediaFile\", \"Write\", \"Edit\", \"mcp__github__*\", \"mcp__docs__*\"]\n";

#[test]
fn says_why_an_agent_file_can_t_be_imported_as_it_is() {
    let no_tools = row(
        LABEL,
        "has no tools list, so kimi gives it its default tools, and Escadre always writes one",
        Some(LEAVE_OUT),
    );
    let cases = [
        (agent_file(TOOLS, ""), vec![no_tools.clone()]),
        (agent_file(TOOLS, "tools: ~\n"), vec![no_tools]),
        (
            agent_file(
                "\"mcp__docs__*\"]",
                "\"mcp__docs__*\", \"TaskList\", \"mcp__jira__*\"]",
            ),
            vec![
                row(
                    LABEL,
                    "lists TaskList in tools, which no right covers",
                    Some("remove it from tools, then rerun escadre import"),
                ),
                row(
                    LABEL,
                    "lists mcp__jira__* in tools, but .kimi-code/mcp.json has no server it matches",
                    Some("remove it from tools, then rerun escadre import"),
                ),
            ],
        ),
        (
            agent_file(
                "\"mcp__github__merge*pull*request\"]",
                "\"mcp__github__merge*pull*request\", \"mcp__github__*admin*\", \"TaskList\", \"mcp__github__merge_pull_request\"]",
            ),
            vec![
                row(
                    LABEL,
                    "removes mcp__github__*admin*, which Escadre can't express",
                    Some(LEAVE_OUT),
                ),
                row(
                    LABEL,
                    "removes TaskList, which Escadre can't express",
                    Some(LEAVE_OUT),
                ),
                row(
                    LABEL,
                    "removes mcp__github__merge_pull_request, which Escadre can't express",
                    Some(LEAVE_OUT),
                ),
            ],
        ),
        (
            agent_file(
                "subagents: []\n",
                "subagents: []\nwhenToUse: When a pull request needs a review.\noverride: true\n",
            ),
            vec![row(
                LABEL,
                "holds settings Escadre doesn't manage: whenToUse, override",
                Some(REMOVE),
            )],
        ),
        (
            agent_file("subagents: []", "subagents: [helper, triage]"),
            vec![row(
                LABEL,
                "lets the agent spawn subagents (helper, triage), and Escadre writes none",
                Some("set subagents: [], then rerun escadre import"),
            )],
        ),
        (
            agent_file("name: reviewer\n", "name: reviewer\na: b: c\n"),
            vec![row(
                LABEL,
                "has front matter that isn't valid YAML (line 3, column 5)",
                Some("fix it, then rerun escadre import"),
            )],
        ),
    ];
    for (text, expected) in cases {
        assert_eq!(rows_with(LABEL, &text), expected, "{text}");
    }
}

/// DECISIONS 88, 111: what the agent file holds that Escadre would write otherwise gets a row
/// saying so, never only the core's `differs from what Escadre would write`.
#[test]
fn says_what_in_an_agent_file_escadre_would_write_otherwise() {
    let rename =
        "rename it with lowercase letters, digits and single dashes, then rerun escadre import";
    let cases = [
        (
            agent_file(
                "description: \"Managed by Escadre. Edit escadre.yaml instead.\"\n",
                "description: Reviews pull requests.\n",
            ),
            vec![row(
                LABEL,
                "has a description Escadre doesn't write",
                Some(
                    "set description: \"Managed by Escadre. Edit escadre.yaml instead.\", then rerun escadre import",
                ),
            )],
        ),
        (
            agent_file(
                "description: \"Managed by Escadre. Edit escadre.yaml instead.\"\n",
                "",
            ),
            vec![row(
                LABEL,
                "has a description Escadre doesn't write",
                Some(
                    "set description: \"Managed by Escadre. Edit escadre.yaml instead.\", then rerun escadre import",
                ),
            )],
        ),
        (
            agent_file("name: reviewer", "name: Reviewer Bot"),
            vec![row(
                LABEL,
                "has a name Escadre can't use as an agent name: \"Reviewer Bot\"",
                Some(rename),
            )],
        ),
        (
            agent_file("subagents: []\n", ""),
            vec![row(
                LABEL,
                "has no subagents list, and Escadre always writes subagents: []",
                Some("set subagents: [], then rerun escadre import"),
            )],
        ),
        (
            agent_file(
                "disallowedTools: [\"Bash\", \"FetchURL\", \"WebSearch\", \"mcp__github__merge*pull*request\"]\n",
                "",
            ),
            vec![
                row(
                    LABEL,
                    "leaves Bash, FetchURL, WebSearch out of both tools and disallowedTools, and Escadre writes every built-in tool in one of them",
                    Some("add them to disallowedTools, then rerun escadre import"),
                ),
                row(
                    LABEL,
                    "has no disallowedTools list, and Escadre always writes one",
                    Some("add disallowedTools: [], then rerun escadre import"),
                ),
            ],
        ),
        (
            agent_file("[\"Read\", ", "[\"Bash\", \"Read\", "),
            vec![row(
                LABEL,
                "lists Bash in both tools and disallowedTools, so kimi turns it off",
                Some("remove it from tools, then rerun escadre import"),
            )],
        ),
        (
            agent_file("name: reviewer\n", ""),
            vec![row(
                LABEL,
                "has no name, and Escadre always writes one",
                Some("set name: reviewer, then rerun escadre import"),
            )],
        ),
        (
            agent_file("name: reviewer", "name: [reviewer]"),
            vec![row(
                LABEL,
                "has a name Escadre can't use as an agent name",
                Some(rename),
            )],
        ),
        // YAML reads these as a boolean and a number, not as a name (m5).
        (
            agent_file("name: reviewer", "name: true"),
            vec![row(
                LABEL,
                "has a name Escadre can't use as an agent name",
                Some(rename),
            )],
        ),
        (
            agent_file("name: reviewer", "name: 12"),
            vec![row(
                LABEL,
                "has a name Escadre can't use as an agent name",
                Some(rename),
            )],
        ),
        (
            agent_file("subagents: []\n", &format!("subagents: []\n{TOOLS}")),
            vec![row(LABEL, "has tools twice", Some(LEAVE_OUT))],
        ),
        (
            agent_file("[\"Bash\", ", "["),
            vec![row(
                LABEL,
                "leaves Bash out of both tools and disallowedTools, and Escadre writes every built-in tool in one of them",
                Some("add it to disallowedTools, then rerun escadre import"),
            )],
        ),
        (
            agent_file("[\"Read\", ", "[\"Bash\", \"FetchURL\", \"Read\", "),
            vec![row(
                LABEL,
                "lists Bash, FetchURL in both tools and disallowedTools, so kimi turns them off",
                Some("remove them from tools, then rerun escadre import"),
            )],
        ),
        (
            "You review pull requests.\n".to_string(),
            vec![row(
                LABEL,
                "has no front matter Escadre can read as settings",
                Some(LEAVE_OUT),
            )],
        ),
        (
            "---\n- name\n---\n\nYou review pull requests.\n".to_string(),
            vec![row(
                LABEL,
                "has no front matter Escadre can read as settings",
                Some(LEAVE_OUT),
            )],
        ),
    ];
    for (text, expected) in cases {
        assert_eq!(rows_with(LABEL, &text), expected, "{text}");
    }
}

#[test]
fn says_an_agent_file_escadre_would_write_under_another_name() {
    let fs = applied(&with_values(example()));
    fs.delete(&format!("{W}/{LABEL}"));
    fs.set(&format!("{W}/.kimi-code/agents/x.md"), AGENT_FILE);
    let found = list(&fs, &[W]).remove(0);
    assert_eq!(found.name, "reviewer");
    assert_eq!(
        found.unsupported,
        [row(
            ".kimi-code/agents/x.md",
            "holds the agent reviewer, and Escadre writes it to .kimi-code/agents/reviewer.md",
            Some("rename it to reviewer.md, then rerun escadre import"),
        )]
    );
}

#[test]
fn leaves_a_built_in_in_neither_list_unlisted_and_says_why() {
    // Escadre writes every built-in in one of the lists, and all of a right's tools or none, so
    // the round trip would block the agent anyway (M7 §7.6 step 5); the rows say why.
    let text = agent_file("[\"Bash\", ", "[").replace(
        "\"Read\", \"Grep\", \"Glob\", \"ReadMediaFile\", ",
        "\"Read\", \"Grep\", ",
    );
    let found = listed_with(LABEL, &text);
    assert_eq!(
        found.unsupported,
        [
            row(
                LABEL,
                "turns on only some of the tools of files.read (Read, Grep), and Escadre turns on all of them or none",
                Some(LEAVE_OUT),
            ),
            row(
                LABEL,
                "leaves Bash, Glob, ReadMediaFile out of both tools and disallowedTools, and Escadre writes every built-in tool in one of them",
                Some("add them to disallowedTools, then rerun escadre import"),
            ),
        ]
    );
    assert_eq!(
        found.rights,
        ImportedRights {
            allow: strings(&["files.write", "github.*", "docs.*"]),
            ask: vec![],
            deny: strings(&["web.fetch", "web.search", "github.merge_pull_request"]),
        },
        "shell in neither list, files.read in tools only in part: both stay unlisted"
    );
}

#[test]
fn never_allows_a_built_in_disallowed_tools_also_removes() {
    let text = agent_file("[\"Read\", ", "[\"Bash\", \"Read\", ");
    let found = listed_with(LABEL, &text);
    assert!(
        !found.rights.allow.contains(&"shell".to_string()),
        "kimi removes Bash, so the right isn't allowed: {:?}",
        found.rights
    );
}

#[test]
fn never_quotes_or_imports_a_name_list_item_or_subagent_that_looks_like_a_secret() {
    let secret_rule = row(
        LABEL,
        "has a rule that looks like it holds a secret, so it isn't shown",
        Some(
            "if it holds a secret, remove it from the tool's settings and add it to escadre.yaml as a variable; otherwise leave this agent out of Escadre for now",
        ),
    );
    let in_tools = format!("\"mcp__github__*\", \"mcp__github__{CANARY}\", \"{CANARY}\"");
    let in_disallowed = format!("\"mcp__github__merge*pull*request\", \"mcp__github__{CANARY}\"");
    let cases = [
        (
            agent_file("\"mcp__github__*\"", &in_tools),
            vec![secret_rule.clone()],
        ),
        (
            agent_file("\"mcp__github__merge*pull*request\"", &in_disallowed),
            vec![secret_rule],
        ),
        (
            agent_file("subagents: []", &format!("subagents: [helper, {CANARY}]")),
            vec![row(
                LABEL,
                &format!(
                    "lets the agent spawn subagents (helper), and Escadre writes none {NOT_SHOWN}"
                ),
                Some("set subagents: [], then rerun escadre import"),
            )],
        ),
        (
            agent_file("subagents: []\n", &format!("subagents: []\n{CANARY}: x\n")),
            vec![row(
                LABEL,
                &format!("holds settings Escadre doesn't manage {NOT_SHOWN}"),
                Some(REMOVE),
            )],
        ),
        (
            agent_file("subagents: []", &format!("subagents: [{CANARY}]")),
            vec![row(
                LABEL,
                &format!("lets the agent spawn subagents, and Escadre writes none {NOT_SHOWN}"),
                Some("set subagents: [], then rerun escadre import"),
            )],
        ),
        (
            agent_file(
                "subagents: []\n",
                &format!("subagents: []\n{CANARY}: a\n{CANARY}: b\n"),
            ),
            vec![
                row(
                    LABEL,
                    &format!("holds settings Escadre doesn't manage {NOT_SHOWN}"),
                    Some(REMOVE),
                ),
                row(
                    LABEL,
                    &format!("has a key twice {NOT_SHOWN}"),
                    Some(LEAVE_OUT),
                ),
            ],
        ),
        (
            agent_file("name: reviewer", &format!("name: {CANARY}")),
            vec![row(
                LABEL,
                "has a name that looks like it holds a secret, so it isn't shown",
                Some(
                    "rename it with lowercase letters, digits and single dashes, then rerun escadre import",
                ),
            )],
        ),
    ];
    for (text, expected) in cases {
        let found = listed_with(LABEL, &text);
        assert_eq!(found.unsupported, expected, "{text}");
        let all = format!("{found:?}");
        assert!(!all.contains(CANARY), "{all}");
    }
    let found = listed_with(
        LABEL,
        &agent_file("name: reviewer", &format!("name: {CANARY}")),
    );
    assert_eq!(found.name, "agent-1", "a hidden name never names the agent");
    // N1 with a file name that looks like a secret: the fix names no name.
    let fs = applied(&with_values(example()));
    fs.delete(&format!("{W}/{LABEL}"));
    fs.set(
        &format!("{W}/.kimi-code/agents/{CANARY}.md"),
        &agent_file("name: reviewer\n", ""),
    );
    let found = list(&fs, &[W]).remove(0);
    assert_eq!(found.name, "agent-1");
    assert_eq!(
        found.unsupported,
        [row(
            &format!(".kimi-code/agents/{CANARY}.md"),
            "has no name, and Escadre always writes one",
            Some("set name to the agent's name, then rerun escadre import"),
        )]
    );
}

#[test]
fn says_why_mcp_json_can_t_be_imported_as_it_is() {
    let cases = [
        (
            "{\n  \"mcpServers\": {\n    ]\n".to_string(),
            vec![row(
                MCP,
                "isn't valid JSON (line 3, column 5)",
                Some("fix it, then rerun escadre import"),
            )],
        ),
        (
            mcp_json(
                "\"command\": \"npx\",",
                "\"command\": \"npx\",\n      \"enabledTools\": [\"get_pull_request\"],\n      \"disabledTools\": [\"merge_pull_request\"],",
            ),
            vec![
                row(
                    MCP,
                    "server github sets enabledTools, which Escadre can't write",
                    Some(LEAVE_OUT),
                ),
                row(
                    MCP,
                    "server github sets disabledTools, which Escadre can't write",
                    Some(LEAVE_OUT),
                ),
            ],
        ),
        (
            mcp_json(
                "\"command\": \"npx\",",
                "\"command\": \"npx\",\n      \"cwd\": \"/tmp\",\n      \"bearerTokenEnvVar\": \"GITHUB_TOKEN\",",
            ),
            vec![row(
                MCP,
                "server github uses settings Escadre doesn't manage: cwd, bearerTokenEnvVar",
                Some(REMOVE),
            )],
        ),
        (
            // Removing `enabled: false` would start the server: no fix widens (§3.5).
            mcp_json(
                "\"command\": \"npx\",",
                "\"command\": \"npx\",\n      \"enabled\": false,",
            ),
            vec![row(
                MCP,
                "server github uses settings Escadre doesn't manage: enabled",
                Some(LEAVE_OUT),
            )],
        ),
        (
            mcp_json(
                "\"url\": \"https://mcp.example.com/mcp\",",
                "\"transport\": \"sse\",\n      \"url\": \"https://mcp.example.com/mcp\",",
            ),
            vec![row(
                MCP,
                "server docs uses transport \"sse\", which Escadre doesn't write",
                None,
            )],
        ),
        (
            mcp_json("https://mcp.example.com", "https://me:pw@mcp.example.com"),
            vec![row(
                MCP,
                "server docs has a credential in its url",
                Some("move it to a header, then rerun escadre import"),
            )],
        ),
    ];
    for (text, expected) in cases {
        assert_eq!(rows_with(MCP, &text), expected, "{text}");
    }
}

/// `example()`'s `mcp.json` with `server` added after `docs`.
fn with_server(server: &str) -> String {
    let written = content(&with_values(example()), MCP).unwrap();
    let end = written.rfind("\n  }\n}").unwrap();
    format!("{},\n    {server}\n  }}\n}}\n", &written[..end])
}

/// DECISIONS 85, 87, 88, 99, 111: the servers Escadre can't read or write as they are.
#[test]
fn says_why_a_server_can_t_be_imported_as_it_is() {
    let cases = [
        (
            with_server("\"My_Server\": {\"command\": \"x\"}"),
            vec![row(
                MCP,
                "has a server name Escadre can't use: \"My_Server\"",
                Some(
                    "rename it with lowercase letters, digits and dashes (not shell, files or web)",
                ),
            )],
        ),
        (
            with_server("\"jira\": 1"),
            vec![row(
                MCP,
                "server jira isn't an object, so Escadre can't read it",
                Some("remove it, then rerun escadre import"),
            )],
        ),
        (
            with_server("\"jira\": {\"args\": [\"x\"]}"),
            vec![row(
                MCP,
                "server jira sets neither command nor url, so Escadre can't read it",
                Some(LEAVE_OUT),
            )],
        ),
        (
            with_server("\"jira\": {\"command\": \"x\", \"url\": \"https://jira.example\"}"),
            vec![row(
                MCP,
                "server jira sets both command and url",
                Some("keep the one the server uses, then rerun escadre import"),
            )],
        ),
        (
            with_server("\"jira\": {\"command\": \"x\"}"),
            vec![row(
                MCP,
                "server jira has no tool the agent file allows, so Escadre wouldn't write it",
                Some("remove it, then rerun escadre import"),
            )],
        ),
        (
            mcp_json(
                "{\n  \"mcpServers\"",
                "{\n  \"servers\": {},\n  \"mcpServers\"",
            ),
            vec![row(
                MCP,
                "holds settings Escadre doesn't manage: servers",
                Some(REMOVE),
            )],
        ),
        (
            "[]".to_string(),
            vec![row(
                MCP,
                "isn't a JSON object, so Escadre can't read its servers",
                Some(LEAVE_OUT),
            )],
        ),
        (
            "{\"mcpServers\": []}".to_string(),
            vec![row(
                MCP,
                "has an mcpServers that isn't an object, so Escadre can't read its servers",
                Some(LEAVE_OUT),
            )],
        ),
    ];
    for (text, expected) in cases {
        assert_eq!(rows_with(MCP, &text), expected, "{text}");
    }
}

/// Kimi expands no `${VAR}` (kimi-verified §7), so one in a value is text Escadre would replace
/// with a value: hermes's row, quoting the reference only when it's one plain name.
#[test]
fn says_kimi_reads_a_variable_as_text() {
    let fix =
        "write the value itself there, then rerun escadre import, which moves it to a variable";
    let text =
        mcp_json("ghp_example123", "${GITHUB_TOKEN}").replace("docs-example-456", "${DOCS_TOKEN}");
    assert_eq!(
        rows_with(MCP, &text),
        [
            row(
                MCP,
                "server github reads ${GITHUB_TOKEN} as text, since kimi doesn't expand it",
                Some(fix),
            ),
            row(
                MCP,
                "server docs reads a variable as text, since kimi doesn't expand it",
                Some(fix),
            ),
        ]
    );
    let hidden = mcp_json("ghp_example123", &format!("${{X_{CANARY}}}"));
    let found = listed_with(MCP, &hidden);
    assert_eq!(
        found.unsupported,
        [row(
            MCP,
            "server github reads a variable as text, since kimi doesn't expand it",
            Some(fix),
        )]
    );
    assert!(!format!("{found:?}").contains(CANARY));
    // In args, command and url too (m2), quoted only when the field is one plain reference; a
    // server with a row keeps no value (m9).
    let text = mcp_json("\"-y\"", "\"${GITHUB_TOKEN}\"")
        .replace("\"npx\"", "\"${NPX}\"")
        .replace("mcp.example.com/mcp", "mcp.example.com/${DOCS_PATH}");
    let found = listed_with(MCP, &text);
    assert_eq!(
        found.unsupported,
        [
            row(
                MCP,
                "server github reads ${NPX} as text, since kimi doesn't expand it",
                Some(fix),
            ),
            row(
                MCP,
                "server github reads ${GITHUB_TOKEN} as text, since kimi doesn't expand it",
                Some(fix),
            ),
            row(
                MCP,
                "server docs reads a variable as text, since kimi doesn't expand it",
                Some(fix),
            ),
        ]
    );
    assert_eq!(
        found.vars,
        BTreeMap::new(),
        "no value of a server it doesn't add"
    );
    assert_eq!(found.secrets, []);
}

/// DECISIONS 115: text that looks like a secret but fails M4's value rules can't become a
/// variable, so it gets a row and never stays as text in escadre.yaml.
#[test]
fn refuses_text_that_looks_like_a_secret_and_can_t_be_a_variable() {
    let in_env = row(
        MCP,
        "server github keeps text in env MODE that looks like a secret, and Escadre can't make it a variable (it isn't shown)",
        Some(LEAVE_OUT),
    );
    let in_header = row(
        MCP,
        "server docs keeps text in header X-Note that looks like a secret, and Escadre can't make it a variable (it isn't shown)",
        Some(LEAVE_OUT),
    );
    let env = |value: &str| {
        mcp_json(
            "\"GITHUB_PERSONAL_ACCESS_TOKEN\"",
            &format!("\"MODE\": \"{value}\",\n        \"GITHUB_PERSONAL_ACCESS_TOKEN\""),
        )
    };
    for (text, expected) in [
        (env(&format!("{CANARY}!")), in_env.clone()),
        (env(&format!("x {CANARY}")), in_env),
        (
            mcp_json(
                "\"Authorization\"",
                &format!("\"X-Note\": \"a {CANARY}\",\n        \"Authorization\""),
            ),
            in_header,
        ),
    ] {
        let found = listed_with(MCP, &text);
        assert_eq!(found.unsupported, [expected], "{text}");
        let all = format!("{found:?}");
        assert!(!all.contains(CANARY), "{all}");
    }
    // A bearer token is judged without its `Bearer `, so a real one still becomes a variable.
    let token = "ghp_example123";
    let found = listed_with(MCP, &mcp_json("docs-example-456", token));
    assert_eq!(found.unsupported, []);
    assert_eq!(found.vars["DOCS_TOKEN"], secret(token));
}

/// R24, DECISIONS 74, 80, 94: a key or header name that looks like a secret, a secret in the
/// args, and a transport or key that looks like one are never shown, nor written to escadre.yaml.
#[test]
fn never_quotes_or_imports_server_text_that_looks_like_a_secret() {
    let cases = [
        (
            mcp_json(
                "\"GITHUB_PERSONAL_ACCESS_TOKEN\"",
                &format!("\"X_{CANARY}\": \"v\",\n        \"GITHUB_PERSONAL_ACCESS_TOKEN\""),
            ),
            vec![row(
                MCP,
                "server github has an env key that looks like it holds a secret, so it isn't shown",
                Some("rename it, then rerun escadre import"),
            )],
        ),
        (
            mcp_json("\"Authorization\"", &format!("\"X-{CANARY}\"")),
            vec![row(
                MCP,
                "server docs has a header name that looks like it holds a secret, so it isn't shown",
                Some("rename it, then rerun escadre import"),
            )],
        ),
        (
            mcp_json("\"-y\",", &format!("\"--token\",\n        \"{CANARY}\",")),
            vec![row(
                MCP,
                "server github keeps a secret in its args: --token",
                Some("pass it through an environment variable, then rerun escadre import"),
            )],
        ),
        (
            mcp_json(
                "\"url\": \"https://mcp.example.com/mcp\",",
                &format!(
                    "\"transport\": \"{CANARY}\",\n      \"url\": \"https://mcp.example.com/mcp\","
                ),
            ),
            vec![row(
                MCP,
                &format!("server docs uses a transport Escadre doesn't write {NOT_SHOWN}"),
                None,
            )],
        ),
        (
            mcp_json(
                "\"command\": \"npx\",",
                &format!("\"command\": \"npx\",\n      \"{CANARY}\": 1,"),
            ),
            vec![row(
                MCP,
                &format!("server github uses settings Escadre doesn't manage {NOT_SHOWN}"),
                Some(REMOVE),
            )],
        ),
        (
            with_server(&format!("\"x-{CANARY}\": {{\"command\": \"x\"}}")),
            vec![row(
                MCP,
                &format!("has a server name Escadre can't use {NOT_SHOWN}"),
                Some(
                    "rename it with lowercase letters, digits and dashes (not shell, files or web)",
                ),
            )],
        ),
    ];
    for (text, expected) in cases {
        let found = listed_with(MCP, &text);
        assert_eq!(found.unsupported, expected, "{text}");
        let all = format!("{found:?}");
        assert!(!all.contains(CANARY), "{all}");
    }
    let path = format!("/opt/{CANARY}/npx");
    let found = listed_with(
        MCP,
        &mcp_json("\"command\": \"npx\"", &format!("\"command\": \"{path}\"")),
    );
    assert_eq!(
        found.warnings,
        [
            literal("tools.github.args"),
            Diagnostic::warning(
                "import/absolute-command",
                format!("tools.github.command runs a command by absolute path {NOT_SHOWN}"),
            )
            .with_fix("use the command's name if it's on PATH"),
        ]
    );
    assert!(!format!("{found:?}").replace(&path, "").contains(CANARY));
}

#[test]
fn says_a_skill_folder_needs_its_skill_md() {
    let fs = applied(&with_values(example()));
    fs.set(&format!("{W}/.kimi-code/skills/x/notes.md"), "x");
    let found = list(&fs, &[W]).remove(0);
    assert_eq!(
        found.unsupported,
        [row(
            ".kimi-code/skills/x",
            "has no SKILL.md",
            Some("add one, or remove the folder")
        )]
    );
    assert!(found.files.contains(&id(".kimi-code/skills/x/notes.md")));
}

#[test]
fn moves_each_secret_value_to_a_variable_and_keeps_other_text() {
    // kimi writes the values itself (§3.5, M7 §7.4); a value becomes a variable when its key is
    // a secret's or it passes M4's value rules, else it stays text (DECISIONS 87 (b), R23).
    let fs = applied(&with_values(example()));
    fs.set(
        &format!("{W}/{MCP}"),
        r#"{"mcpServers": {
            "github": {"command": "/opt/homebrew/bin/npx", "env": {"GITHUB_PERSONAL_ACCESS_TOKEN": "ghp_example123", "LOG_LEVEL": "debug", "EMPTY": ""}},
            "docs": {"url": "https://mcp.example.com/mcp", "headers": {"Authorization": "Bearer docs-example-456", "X-Api-Key": "docs-key-789"}}
        }}"#,
    );
    let found = list(&fs, &[W]).remove(0);
    assert_eq!(found.unsupported, []);
    assert_eq!(
        found.tools,
        [
            ToolSpec::Stdio {
                name: "github".into(),
                command: "/opt/homebrew/bin/npx".into(),
                args: vec![],
                env: map(&[
                    (
                        "GITHUB_PERSONAL_ACCESS_TOKEN",
                        "${GITHUB_PERSONAL_ACCESS_TOKEN}"
                    ),
                    ("LOG_LEVEL", "debug"),
                    ("EMPTY", ""),
                ]),
            },
            ToolSpec::Http {
                name: "docs".into(),
                url: "https://mcp.example.com/mcp".into(),
                headers: map(&[
                    ("Authorization", "Bearer ${DOCS_TOKEN}"),
                    ("X-Api-Key", "${DOCS_X_API_KEY}"),
                ]),
            },
        ]
    );
    assert_eq!(
        found.vars,
        BTreeMap::from([
            (
                "GITHUB_PERSONAL_ACCESS_TOKEN".to_string(),
                secret("ghp_example123")
            ),
            ("DOCS_TOKEN".to_string(), secret("docs-example-456")),
            ("DOCS_X_API_KEY".to_string(), secret("docs-key-789")),
        ])
    );
    let names: Vec<(&str, &str)> = found
        .secrets
        .iter()
        .map(|s| (s.name.as_str(), s.from.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            (
                "GITHUB_PERSONAL_ACCESS_TOKEN",
                "~/agents/reviewer/.kimi-code/mcp.json (mcpServers.github.env.GITHUB_PERSONAL_ACCESS_TOKEN)"
            ),
            (
                "DOCS_TOKEN",
                "~/agents/reviewer/.kimi-code/mcp.json (mcpServers.docs.headers.Authorization)"
            ),
            (
                "DOCS_X_API_KEY",
                "~/agents/reviewer/.kimi-code/mcp.json (mcpServers.docs.headers.X-Api-Key)"
            ),
        ]
    );
    assert_eq!(
        found.warnings,
        [
            literal("tools.github.env.LOG_LEVEL"),
            Diagnostic::warning(
                "import/absolute-command",
                "tools.github.command is an absolute path (/opt/homebrew/bin/npx), so it only works where that file exists"
            )
            .with_fix("use the command's name if it's on PATH"),
        ]
    );
}

/// R24: two values under one key take two names, never one name with the second value; one value
/// under two keys of the same name shares its variable (hermes's `take`).
#[test]
fn gives_two_values_under_one_key_two_variables() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{W}/{LABEL}"),
        &agent_file(
            "\"mcp__github__*\", \"mcp__docs__*\"",
            "\"mcp__a__*\", \"mcp__b__*\", \"mcp__c__*\"",
        )
        .replace(", \"mcp__github__merge*pull*request\"", ""),
    );
    fs.set(
        &format!("{W}/{MCP}"),
        r#"{"mcpServers": {
            "a": {"command": "x", "env": {"API_TOKEN": "test-value-first-0001"}},
            "b": {"command": "x", "env": {"API_TOKEN": "test-value-other-0002"}},
            "c": {"command": "x", "env": {"API_TOKEN": "test-value-first-0001"}}
        }}"#,
    );
    let found = list(&fs, &[W]).remove(0);
    assert_eq!(found.unsupported, []);
    let env: Vec<String> = found
        .tools
        .iter()
        .map(|tool| match tool {
            ToolSpec::Stdio { env, .. } => env["API_TOKEN"].clone(),
            ToolSpec::Http { .. } => unreachable!(),
        })
        .collect();
    assert_eq!(env, ["${API_TOKEN}", "${API_TOKEN_2}", "${API_TOKEN}"]);
    assert_eq!(
        found.vars,
        BTreeMap::from([
            ("API_TOKEN".to_string(), secret("test-value-first-0001")),
            ("API_TOKEN_2".to_string(), secret("test-value-other-0002")),
        ])
    );
    let names: Vec<&str> = found.secrets.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["API_TOKEN", "API_TOKEN_2"]);
}

/// A file system that fails to read, list or check the paths in `failing`.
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

/// R14 (DECISIONS 73 R17): what can't be read blocks its own candidate, never the listing.
#[test]
fn blocks_only_the_candidate_whose_files_it_can_t_read() {
    let fs = applied(&with_values(example()));
    let other = "/home/me/agents/triage";
    fs.set(&format!("{other}/.kimi-code/agents/triage.md"), "x");
    let failing = Failing {
        fs: &fs,
        failing: vec![
            format!("{W}/{LABEL}"),
            format!("{W}/{MCP}"),
            format!("{W}/.kimi-code/.gitignore"),
            format!("{other}/.kimi-code/agents"),
        ],
    };
    let agents = list_on(&failing, &[W, other]);
    assert!(fs.ops().is_empty(), "list never writes");
    let unreadable = |label: &str, what: &str| {
        row(
            label,
            "can't be read",
            Some(&format!("make {label} a readable {what}, or remove it")),
        )
    };
    assert_eq!(agents.len(), 2, "{agents:?}");
    assert_eq!(
        agents[0].unsupported,
        [
            unreadable(LABEL, "file"),
            unreadable(MCP, "file"),
            unreadable(".kimi-code/.gitignore", "file"),
        ]
    );
    assert_eq!(
        agents[0].files,
        [
            id(LABEL),
            id(MCP),
            id(".kimi-code/.gitignore"),
            id(".kimi-code/skills/code-review/SKILL.md"),
        ]
    );
    assert_eq!(agents[0].rights, ImportedRights::default());
    assert_eq!(agents[0].tools, []);
    assert_eq!(
        (
            agents[1].name.as_str(),
            agents[1].identity.as_str(),
            &agents[1].unsupported
        ),
        (
            "triage",
            other,
            &vec![unreadable(".kimi-code/agents", "folder")]
        ),
        "a folder it can't list is one blocked candidate, named after the workspace"
    );
}
