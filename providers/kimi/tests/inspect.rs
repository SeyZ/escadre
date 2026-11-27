//! What `inspect` reports for `kimi` (M8 spec §8.8, §2.5): one fixture per row of §8.8's table,
//! the first apply, a switch, the repository around the workspace, exact names, files it can't
//! parse or read, and home variables that are relative or look like a secret. Every test runs on
//! `MemoryFs` with home `/home/me` and system root `/sys-root`, and `inspect` never writes.

mod common;

use std::collections::BTreeSet;

use common::*;
use escadre_kimi::Kimi;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, Diagnostic, DirEntry, Error, FileSystem, InspectState, Provider, ProviderContext,
    Result, Secret,
};

/// Kimi's home `K` by default.
const K: &str = "/home/me/.kimi-code";

/// An `mcp.json` defining `jira`.
const JIRA: &str = "{\n  \"mcpServers\": {\n    \"jira\": { \"command\": \"jira-mcp\" }\n  }\n}\n";

/// An agent file that replaces Kimi's built-in `coder`.
const CODER: &str =
    "---\nname: coder\ndescription: Writes code.\noverride: true\n---\n\nYou write code.\n";

/// An agent file that replaces nothing.
const HELPER: &str = "---\nname: helper\ndescription: Helps.\n---\n\nYou help.\n";

/// A fake token `kit::import::looks_secret` flags.
const TOKEN: &str = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";

/// The marker a row ends with when it leaves out something that looks like a secret.
const NOT_SHOWN: &str = "(it looks like it holds a secret, so it isn't shown)";

/// `SKILL.md` of a skill named `name`.
fn skill_md(name: &str) -> String {
    format!("---\nname: {name}\ndescription: A skill.\n---\n\nDo it.\n")
}

fn not_managed() -> Option<InspectState> {
    Some(InspectState::default())
}

fn managed() -> Option<InspectState> {
    Some(InspectState {
        managed: true,
        recorded: BTreeSet::new(),
    })
}

/// `inspect` on `reader` with `env` and `state`, asserting it wrote nothing to `fs`.
fn inspect_on(
    reader: &dyn FileSystem,
    fs: &MemoryFs,
    agent: &AgentSpec,
    env: &[(&str, &str)],
    state: Option<InspectState>,
) -> Vec<Diagnostic> {
    let ctx = ProviderContext {
        env: env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        system_root: "/sys-root".into(),
        state,
        ..ctx(reader)
    };
    let found = Kimi.inspect(agent, &ctx).unwrap();
    assert_eq!(fs.ops(), Vec::<String>::new(), "inspect wrote");
    found
}

/// `inspect` with `env` and `state`, asserting it wrote nothing.
fn inspect_with(
    fs: &MemoryFs,
    agent: &AgentSpec,
    env: &[(&str, &str)],
    state: Option<InspectState>,
) -> Vec<Diagnostic> {
    inspect_on(fs, fs, agent, env, state)
}

/// `inspect` once the agent is applied, so the first-apply row stays quiet.
fn look(fs: &MemoryFs, agent: &AgentSpec) -> Vec<Diagnostic> {
    inspect_with(fs, agent, &[], managed())
}

fn warning(code: &str, message: &str, fix: &str) -> Diagnostic {
    Diagnostic::warning(code, message)
        .with_fix(fix)
        .with_agent("reviewer")
        .with_path(vec!["agents".into(), "reviewer".into()])
}

fn other_tools(file: &str, servers: &str) -> Diagnostic {
    warning(
        "kimi/other-tools",
        &format!(
            "{file} also starts MCP servers for reviewer: {servers} (their tools stay off unless escadre.yaml allows them)"
        ),
        "remove them there, or add them to escadre.yaml",
    )
}

fn plaintext(variables: &str) -> Diagnostic {
    warning(
        "kimi/plaintext-secrets",
        &format!(
            ".kimi-code/mcp.json in reviewer's workspace stores secrets in plaintext: {variables}, and reviewer can read it with its own file tools"
        ),
        "keep the workspace private (Escadre writes the file with mode 600 and lists it in .kimi-code/.gitignore)",
    )
}

fn agent_override(message: &str) -> Diagnostic {
    warning(
        "kimi/agent-override",
        message,
        "review it, since Escadre doesn't manage agent files",
    )
}

fn other_agents(dir: &str, files: &str) -> Diagnostic {
    warning(
        "kimi/other-agents",
        &format!(
            "{dir} in reviewer's workspace holds agents escadre.yaml doesn't describe: {files}"
        ),
        "remove them, or start only reviewer's file with --agent-file",
    )
}

fn skills_root(root: &str) -> Diagnostic {
    warning(
        "kimi/skills-root",
        &format!(
            "~/agents/reviewer is inside the repository {root}, and kimi may look for skills there instead"
        ),
        "give reviewer a workspace that is its own repository root, or check its skills after apply",
    )
}

fn user_instructions(file: &str) -> Diagnostic {
    warning(
        "kimi/user-instructions",
        &format!("{file} adds instructions to every agent on this machine"),
        "empty it, or move its content into a role file",
    )
}

fn workspace_instructions(file: &str) -> Diagnostic {
    warning(
        "kimi/workspace-instructions",
        &format!("{file} in reviewer's workspace adds instructions that aren't in escadre.yaml"),
        "move its content into the role file, then delete it",
    )
}

fn ancestor_instructions(file: &str) -> Diagnostic {
    warning(
        "kimi/workspace-instructions",
        &format!("{file} also gives reviewer instructions"),
        "move its content into the role file, then delete it",
    )
}

fn other_skills(place: &str, skills: &str) -> Diagnostic {
    warning(
        "kimi/other-skills",
        &format!("{place} adds skills escadre.yaml doesn't describe: {skills}"),
        "remove them, or add them to escadre.yaml",
    )
}

fn trust() -> Diagnostic {
    warning(
        "kimi/experimental",
        "Escadre's kimi support for workspaces it hasn't been asked to trust is experimental",
        "after apply, start reviewer as kimi --agent-file shows, trust the folder if it asks, and check its tools",
    )
}

fn unreadable(file: &str, line: usize, column: usize) -> Diagnostic {
    warning(
        "kimi/unreadable",
        &format!("can't read {file}: line {line}, column {column}, so Escadre skipped its checks"),
        "fix that line, then rerun",
    )
}

/// `kimi/unreadable` for something `inspect` couldn't `verb` (read, list, check).
fn skipped(verb: &str, what: &str) -> Diagnostic {
    warning(
        "kimi/unreadable",
        &format!("can't {verb} {what}, so Escadre skipped its checks"),
        "make it readable, then rerun escadre plan",
    )
}

fn relative_home() -> Diagnostic {
    warning(
        "kimi/relative-home",
        "KIMI_CODE_HOME on this host isn't an absolute path, so Escadre reads it in reviewer's workspace, where kimi opens it",
        "set it to an absolute path",
    )
}

fn in_w(path: &str) -> String {
    format!("{W}/{path}")
}

/// Asserts that no message, fix or path of `found` holds `secret`.
fn shows_no(found: &[Diagnostic], secret: &str) {
    for d in found {
        let text = format!("{} {:?} {:?}", d.message, d.fix, d.path);
        assert!(!text.contains(secret), "{text}");
    }
}

#[test]
fn is_quiet_on_a_clean_host_once_applied() {
    let fs = MemoryFs::new();
    assert_eq!(look(&fs, &minimal()), []);
    assert_eq!(look(&fs, &reviewer()), []);
}

#[test]
fn says_nothing_for_an_agent_without_a_workspace() {
    let fs = MemoryFs::new();
    fs.set(&format!("{K}/mcp.json"), JIRA);
    let nowhere = AgentSpec {
        workspace: None,
        ..minimal()
    };
    assert_eq!(inspect_with(&fs, &nowhere, &[], not_managed()), []);
}

#[test]
fn warns_about_mcp_servers_kimi_also_starts_from_its_home_and_the_project_root() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{K}/mcp.json"),
        "{\n  \"mcpServers\": {\n    \"jira\": { \"command\": \"jira-mcp\" },\n    \"slack\": { \"url\": \"https://slack.example.com/mcp\" }\n  }\n}\n",
    );
    assert_eq!(
        look(&fs, &minimal()),
        [other_tools("~/.kimi-code/mcp.json", "jira, slack")]
    );
    fs.set(&in_w(".mcp.json"), JIRA);
    assert_eq!(
        look(&fs, &minimal()),
        [
            other_tools("~/.kimi-code/mcp.json", "jira, slack"),
            other_tools("~/agents/reviewer/.mcp.json", "jira")
        ]
    );
    for nothing in [
        "{}\n",
        "{\"mcpServers\": {}}\n",
        "\n",
        "[]\n",
        "{\"mcpServers\": []}",
    ] {
        fs.set(&format!("{K}/mcp.json"), nothing);
        fs.set(&in_w(".mcp.json"), nothing);
        assert_eq!(look(&fs, &minimal()), [], "{nothing:?}");
    }
}

#[test]
fn names_only_the_servers_escadre_doesn_t_start_itself() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{K}/mcp.json"),
        "{\"mcpServers\": {\"github\": {\"command\": \"gh-mcp\"}, \"jira\": {\"command\": \"jira-mcp\"}}}",
    );
    let started = with_tools(vec![stdio("github")], &["github.*"], &[], &[]);
    assert_eq!(
        look(&fs, &started),
        [other_tools("~/.kimi-code/mcp.json", "jira")]
    );
    let one_tool = with_tools(
        vec![stdio("github")],
        &["github.get_pull_request"],
        &[],
        &[],
    );
    assert_eq!(
        look(&fs, &one_tool),
        [other_tools("~/.kimi-code/mcp.json", "jira")]
    );
    let left_out = with_tools(vec![stdio("github")], &[], &[], &["github.*"]);
    assert_eq!(
        look(&fs, &left_out),
        [other_tools("~/.kimi-code/mcp.json", "github, jira")]
    );
}

#[test]
fn never_quotes_a_server_name_that_looks_like_a_secret() {
    let fs = MemoryFs::new();
    let hidden = format!("x-{TOKEN}");
    fs.set(
        &format!("{K}/mcp.json"),
        &format!("{{\"mcpServers\": {{\"jira\": {{}}, \"{hidden}\": {{}}}}}}"),
    );
    fs.set(
        &in_w(".mcp.json"),
        &format!("{{\"mcpServers\": {{\"{hidden}\": {{}}}}}}"),
    );
    let found = look(&fs, &minimal());
    assert_eq!(
        found,
        [
            warning(
                "kimi/other-tools",
                &format!(
                    "~/.kimi-code/mcp.json also starts MCP servers for reviewer: jira (their tools stay off unless escadre.yaml allows them) {NOT_SHOWN}"
                ),
                "remove them there, or add them to escadre.yaml",
            ),
            warning(
                "kimi/other-tools",
                &format!(
                    "~/agents/reviewer/.mcp.json also starts MCP servers for reviewer (their tools stay off unless escadre.yaml allows them) {NOT_SHOWN}"
                ),
                "remove them there, or add them to escadre.yaml",
            ),
        ]
    );
    shows_no(&found, TOKEN);
}

#[test]
fn follows_kimi_code_home() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{K}/mcp.json"),
        "{\"mcpServers\": {\"slack\": {}}}",
    );
    fs.set("/opt/kimi/mcp.json", JIRA);
    fs.set("/home/me/kimi/mcp.json", JIRA);
    let at = |value: &str| inspect_with(&fs, &minimal(), &[("KIMI_CODE_HOME", value)], managed());
    assert_eq!(at("/opt/kimi"), [other_tools("/opt/kimi/mcp.json", "jira")]);
    assert_eq!(
        at("  /opt/kimi/  "),
        [other_tools("/opt/kimi/mcp.json", "jira")]
    );
    assert_eq!(at("~/kimi"), [other_tools("~/kimi/mcp.json", "jira")]);
    // Kimi reads an empty value as the folder it runs in (`??` only skips an unset one).
    fs.set(&in_w("mcp.json"), JIRA);
    for blank in ["", "  "] {
        assert_eq!(
            at(blank),
            [
                relative_home(),
                other_tools("~/agents/reviewer/mcp.json", "jira")
            ],
            "{blank:?}"
        );
    }
    // Kimi doesn't expand `~` itself, so a `~` that reaches it is also a folder in `W`.
    fs.set(
        &in_w("~/kimi/mcp.json"),
        "{\"mcpServers\": {\"slack\": {}}}",
    );
    assert_eq!(
        at("~/kimi"),
        [
            other_tools("~/kimi/mcp.json", "jira"),
            other_tools("~/agents/reviewer/~/kimi/mcp.json", "slack")
        ]
    );
}

#[test]
fn warns_about_a_relative_kimi_code_home_and_reads_it_in_the_workspace() {
    let fs = MemoryFs::new();
    fs.set(&format!("{K}/mcp.json"), JIRA);
    fs.set(&format!("{K}/AGENTS.md"), "Be terse.\n");
    fs.set(&format!("{K}/agents/coder.md"), CODER);
    fs.set(&format!("{K}/skills/lint/SKILL.md"), &skill_md("lint"));
    fs.set("/home/me/.agents/AGENTS.md", "Be brief.\n");
    for value in ["kimi-home", "$HOME/.kimi-code", "~other/.kimi-code"] {
        assert_eq!(
            inspect_with(&fs, &minimal(), &[("KIMI_CODE_HOME", value)], managed()),
            [relative_home(), user_instructions("~/.agents/AGENTS.md")],
            "{value}"
        );
    }
    // Kimi opens a relative home from the folder it runs in, `W`, with `.` and `..` resolved.
    fs.set(&in_w("kimi-home/mcp.json"), JIRA);
    fs.set(&in_w("kimi-home/agents/coder.md"), CODER);
    fs.set(&in_w("kimi-home/AGENTS.md"), "Be kind.\n");
    fs.set(&in_w("kimi-home/skills/fmt/SKILL.md"), &skill_md("fmt"));
    for value in ["kimi-home", "./x/../kimi-home/"] {
        assert_eq!(
            inspect_with(&fs, &minimal(), &[("KIMI_CODE_HOME", value)], managed()),
            [
                relative_home(),
                other_tools("~/agents/reviewer/kimi-home/mcp.json", "jira"),
                agent_override(
                    "~/agents/reviewer/kimi-home/agents/coder.md replaces one of kimi's built-in agents for every project on this machine"
                ),
                user_instructions("~/agents/reviewer/kimi-home/AGENTS.md"),
                user_instructions("~/.agents/AGENTS.md"),
                other_skills("~/agents/reviewer/kimi-home/skills", "fmt"),
            ],
            "{value}"
        );
    }
}

#[test]
fn names_kimi_s_home_by_its_variable_when_its_path_looks_like_a_secret() {
    for (value, home, suffix, first) in [
        (format!("/opt/{TOKEN}"), format!("/opt/{TOKEN}"), "", None),
        (
            TOKEN.to_string(),
            in_w(TOKEN),
            ", read in reviewer's workspace",
            Some(relative_home()),
        ),
    ] {
        let fs = MemoryFs::new();
        fs.set(&format!("{home}/mcp.json"), JIRA);
        fs.set(&format!("{home}/agents/coder.md"), CODER);
        fs.set(
            &format!("{home}/agents/broken.md"),
            "---\nname: [x\n---\n\nX.\n",
        );
        fs.set(&format!("{home}/AGENTS.md"), "Be terse.\n");
        fs.set(&format!("{home}/skills/lint/SKILL.md"), &skill_md("lint"));
        let found = inspect_with(&fs, &minimal(), &[("KIMI_CODE_HOME", &value)], managed());
        let mut expected: Vec<Diagnostic> = first.into_iter().collect();
        expected.extend([
            warning(
                "kimi/other-tools",
                &format!(
                    "the mcp.json in KIMI_CODE_HOME{suffix} also starts MCP servers for reviewer: jira (their tools stay off unless escadre.yaml allows them) {NOT_SHOWN}"
                ),
                "remove them there, or add them to escadre.yaml",
            ),
            warning(
                "kimi/unreadable",
                &format!(
                    "can't read the agents/broken.md in KIMI_CODE_HOME{suffix}: line 3, column 1, so Escadre skipped its checks {NOT_SHOWN}"
                ),
                "fix that line, then rerun",
            ),
            agent_override(&format!(
                "the agents/coder.md in KIMI_CODE_HOME{suffix} replaces one of kimi's built-in agents for every project on this machine {NOT_SHOWN}"
            )),
            user_instructions(&format!(
                "the AGENTS.md in KIMI_CODE_HOME{suffix}"
            ))
            .with_message_suffix(NOT_SHOWN),
            other_skills(&format!("the skills folder in KIMI_CODE_HOME{suffix}"), "lint")
                .with_message_suffix(NOT_SHOWN),
        ]);
        assert_eq!(found, expected, "{value}");
        shows_no(&found, TOKEN);
    }
}

/// A diagnostic with ` <suffix>` after its message.
trait Suffix {
    fn with_message_suffix(self, suffix: &str) -> Self;
}

impl Suffix for Diagnostic {
    fn with_message_suffix(self, suffix: &str) -> Self {
        Diagnostic {
            message: format!("{} {suffix}", self.message),
            ..self
        }
    }
}

#[test]
fn warns_that_mcp_json_stores_the_secrets_it_materializes_in_plaintext() {
    let fs = MemoryFs::new();
    assert_eq!(
        look(&fs, &with_values(example())),
        [plaintext("GITHUB_TOKEN, DOCS_TOKEN")]
    );
    let docs_only = AgentSpec {
        rights: rights(&["docs.*"], &[], &["github.*"]),
        ..reviewer()
    };
    assert_eq!(look(&fs, &docs_only), [plaintext("DOCS_TOKEN")]);
    assert_eq!(look(&fs, &reviewer()), [], "no server is written");
    let no_values = with_tools(vec![stdio("github")], &["github.*"], &[], &[]);
    assert_eq!(look(&fs, &no_values), [], "no value is materialized");
    // DECISIONS 114 (a): a name that looks like a secret is left out.
    let some_hidden = on_env(&[("A", "${X_AKIAIOSFODNN7EXAMPLE}"), ("B", "${DOCS_TOKEN}")]);
    let found = look(&fs, &some_hidden);
    assert_eq!(
        found,
        [warning(
            "kimi/plaintext-secrets",
            &format!(
                ".kimi-code/mcp.json in reviewer's workspace stores secrets in plaintext: DOCS_TOKEN, and reviewer can read it with its own file tools {NOT_SHOWN}"
            ),
            "keep the workspace private (Escadre writes the file with mode 600 and lists it in .kimi-code/.gitignore)",
        )]
    );
    let all_hidden = on_env(&[
        ("A", "${X_AKIAIOSFODNN7EXAMPLE}"),
        ("B", &format!("${{X_{TOKEN}}}")),
    ]);
    let hidden_found = look(&fs, &all_hidden);
    assert_eq!(
        hidden_found,
        [warning(
            "kimi/plaintext-secrets",
            &format!(
                ".kimi-code/mcp.json in reviewer's workspace stores secrets in plaintext, and reviewer can read it with its own file tools {NOT_SHOWN}"
            ),
            "keep the workspace private (Escadre writes the file with mode 600 and lists it in .kimi-code/.gitignore)",
        )]
    );
    for found in [&found, &hidden_found] {
        shows_no(found, "AKIAIOSFODNN7EXAMPLE");
        shows_no(found, TOKEN);
    }
}

/// `minimal()` with one written stdio server `github` whose `env` is `env`.
fn on_env(env: &[(&str, &str)]) -> AgentSpec {
    let tool = escadre_provider::ToolSpec::Stdio {
        name: "github".into(),
        command: "npx".into(),
        args: vec![],
        env: map(env),
    };
    with_tools(vec![tool], &["github.*"], &[], &[])
}

/// `agent` with each of `names` set to `value`.
fn valued(agent: AgentSpec, names: &[&str], value: &str) -> AgentSpec {
    AgentSpec {
        vars: names
            .iter()
            .map(|name| (name.to_string(), Secret::new(value.into())))
            .collect(),
        ..agent
    }
}

#[test]
fn refuses_one_value_under_two_variables_it_writes_into_mcp_json() {
    let fs = MemoryFs::new();
    let same = |agent: AgentSpec| AgentSpec {
        vars: [
            ("GITHUB_TOKEN", "same-value-1"),
            ("DOCS_TOKEN", "same-value-1"),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), Secret::new(v.to_string())))
        .collect(),
        ..agent
    };
    let found = look(&fs, &same(example()));
    assert_eq!(
        found,
        [
            plaintext("GITHUB_TOKEN, DOCS_TOKEN"),
            Diagnostic::error(
                "kimi/shared-value",
                "reviewer's tools use one value twice (GITHUB_TOKEN and DOCS_TOKEN have the same value)",
            )
            .with_fix("give each variable its own value, or use one variable for both")
            .with_agent("reviewer")
            .with_path(vec!["agents".into(), "reviewer".into()]),
        ]
    );
    shows_no(&found, "same-value-1");
    assert_eq!(
        look(&fs, &with_placeholders(example())),
        [plaintext("GITHUB_TOKEN, DOCS_TOKEN")],
        "placeholders are never compared"
    );
    let docs_left_out = AgentSpec {
        rights: rights(&["github.*"], &[], &["docs.*"]),
        ..same(reviewer())
    };
    assert_eq!(
        look(&fs, &docs_left_out),
        [plaintext("GITHUB_TOKEN")],
        "DOCS_TOKEN isn't written"
    );
    // DECISIONS 114 (a): either name looking like a secret hides both.
    let embedded = format!("X_{TOKEN}");
    for hidden in ["X_AKIAIOSFODNN7EXAMPLE", embedded.as_str()] {
        for env in [
            [("A", format!("${{{hidden}}}")), ("B", "${B_TOKEN}".into())],
            [("A", "${B_TOKEN}".into()), ("B", format!("${{{hidden}}}"))],
        ] {
            let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (*k, v.as_str())).collect();
            let agent = valued(on_env(&env), &[hidden, "B_TOKEN"], "same-value-1");
            let found = look(&fs, &agent);
            assert_eq!(
                found[1..],
                [Diagnostic::error(
                    "kimi/shared-value",
                    format!(
                        "reviewer's tools use one value twice (two of their variables have the same value) {NOT_SHOWN}"
                    ),
                )
                .with_fix("give each variable its own value, or use one variable for both")
                .with_agent("reviewer")
                .with_path(vec!["agents".into(), "reviewer".into()])],
                "{env:?}"
            );
            shows_no(&found, "AKIAIOSFODNN7EXAMPLE");
            shows_no(&found, TOKEN);
            shows_no(&found, "same-value-1");
        }
    }
}

#[test]
fn warns_about_agent_files_that_replace_a_built_in_agent_for_every_project() {
    let fs = MemoryFs::new();
    fs.set(&format!("{K}/agents/coder.md"), CODER);
    fs.set(
        "/home/me/.agents/agents/planner.md",
        "---\nname: planner\ndescription: Plans.\noverride: True\n---\n\nYou plan.\n",
    );
    fs.set(
        &format!("{K}/agents/tester.md"),
        "---\nname: tester\ndescription: Tests.\noverride: false\n---\n\nYou test.\n",
    );
    fs.set(&format!("{K}/agents/notes.txt"), CODER);
    fs.set(&format!("{K}/agents/plain.md"), "You help.\n");
    fs.set(&format!("{K}/agents/.md"), CODER);
    fs.set(&format!("{K}/agents/nested/deep.md"), CODER);
    assert_eq!(
        look(&fs, &minimal()),
        [
            agent_override(
                "~/.kimi-code/agents/coder.md replaces one of kimi's built-in agents for every project on this machine"
            ),
            agent_override(
                "~/.kimi-code/agents/nested/deep.md replaces one of kimi's built-in agents for every project on this machine"
            ),
            agent_override(
                "~/.agents/agents/planner.md replaces one of kimi's built-in agents for every project on this machine"
            ),
        ]
    );
}

#[test]
fn finds_agent_files_in_folders_below_each_agent_folder_without_following_links() {
    let fs = MemoryFs::new();
    fs.set(&format!("{K}/agents/team/a/coder.md"), CODER);
    fs.set("/elsewhere/coder.md", CODER);
    fs.set_symlink(&format!("{K}/agents/linked"), "/elsewhere");
    fs.set_symlink(&format!("{K}/agents/shared.md"), "/elsewhere/coder.md");
    fs.set(&in_w(".kimi-code/agents/team/reviewer.md"), HELPER);
    fs.set(&in_w(".agents/agents/a/b/helper.md"), CODER);
    assert_eq!(
        look(&fs, &minimal()),
        [
            agent_override(
                "~/.kimi-code/agents/shared.md replaces one of kimi's built-in agents for every project on this machine"
            ),
            agent_override(
                "~/.kimi-code/agents/team/a/coder.md replaces one of kimi's built-in agents for every project on this machine"
            ),
            agent_override(
                ".agents/agents/a/b/helper.md replaces one of kimi's built-in agents in reviewer's workspace"
            ),
            other_agents(".kimi-code/agents", "team/reviewer.md"),
            other_agents(".agents/agents", "a/b/helper.md"),
        ]
    );
}

/// `fs`, but listing or reading through a folder link gives what its target holds, as `LocalFs`
/// does, and a walk that lists more than 64 folders panics.
struct Following<'a> {
    fs: &'a MemoryFs,
    links: Vec<(String, String)>,
    listed: std::sync::atomic::AtomicUsize,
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
    fn write(&self, path: &str, content: &str) -> Result<()> {
        self.fs.write(path, content)
    }
    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> Result<()> {
        self.fs.remove(path, prune_up_to)
    }
    fn exists(&self, path: &str) -> Result<bool> {
        self.fs.exists(&self.through(path))
    }
    fn list_dir(&self, path: &str) -> Result<Option<Vec<String>>> {
        self.fs.list_dir(&self.through(path))
    }
    fn entries(&self, path: &str) -> Result<Option<Vec<DirEntry>>> {
        let listed = self
            .listed
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        assert!(listed < 64, "inspect keeps listing through links");
        self.fs.entries(&self.through(path))
    }
}

#[test]
fn never_walks_through_a_folder_link_on_a_disk_that_follows_them() {
    let fs = MemoryFs::new();
    fs.set("/elsewhere/coder.md", CODER);
    fs.set(&format!("{K}/agents/own.md"), HELPER);
    fs.set_symlink(&format!("{K}/agents/linked"), "/elsewhere");
    fs.set_symlink(&format!("{K}/agents/loop"), K);
    let reader = Following {
        fs: &fs,
        links: vec![
            (format!("{K}/agents/linked"), "/elsewhere".into()),
            (format!("{K}/agents/loop"), K.into()),
        ],
        listed: Default::default(),
    };
    assert_eq!(inspect_on(&reader, &fs, &minimal(), &[], managed()), []);
}

#[test]
fn names_only_paths_inside_a_hidden_home_through_its_variable() {
    let fs = MemoryFs::new();
    let w = format!("/home/me/{TOKEN}x");
    fs.set(&format!("{w}/.mcp.json"), JIRA);
    let next_to_it = AgentSpec {
        workspace: Some(w.clone()),
        ..minimal()
    };
    let home = format!("/home/me/{TOKEN}");
    assert_eq!(
        inspect_with(&fs, &next_to_it, &[("KIMI_CODE_HOME", &home)], managed()),
        [other_tools(&format!("~/{TOKEN}x/.mcp.json"), "jira")]
    );
}

#[test]
fn warns_about_an_agent_file_in_the_workspace_that_replaces_a_built_in_agent() {
    let fs = MemoryFs::new();
    let own = in_w(".kimi-code/agents/reviewer.md");
    fs.set(&own, &CODER.replace("coder", "reviewer"));
    assert_eq!(look(&fs, &minimal()), [], "its own file isn't read");
    fs.set(&in_w(".kimi-code/agents/helper.md"), CODER);
    fs.set(&in_w(".agents/agents/coder.md"), CODER);
    assert_eq!(
        look(&fs, &minimal()),
        [
            agent_override(
                ".kimi-code/agents/helper.md replaces one of kimi's built-in agents in reviewer's workspace"
            ),
            agent_override(
                ".agents/agents/coder.md replaces one of kimi's built-in agents in reviewer's workspace"
            ),
            other_agents(".kimi-code/agents", "helper.md"),
            other_agents(".agents/agents", "coder.md"),
        ]
    );
}

#[test]
fn warns_about_agent_files_in_the_workspace_escadre_yaml_doesn_t_describe() {
    let fs = MemoryFs::new();
    let own = render(&minimal()).remove(0);
    fs.set(own.id.strip_prefix("file:").unwrap(), &own.content);
    assert_eq!(look(&fs, &minimal()), [], "only its own agent file");
    fs.set(&in_w(".kimi-code/agents/helper.md"), HELPER);
    fs.set(&in_w(".kimi-code/agents/README.txt"), "Agents.\n");
    fs.set(&in_w(".agents/agents/reviewer.md"), HELPER);
    fs.set(&in_w(".agents/agents/coder.md"), HELPER);
    assert_eq!(
        look(&fs, &minimal()),
        [
            other_agents(".kimi-code/agents", "helper.md"),
            other_agents(".agents/agents", "coder.md, reviewer.md"),
        ]
    );
    let critic = AgentSpec {
        name: "critic".into(),
        ..minimal()
    };
    let found = look(&fs, &critic);
    assert_eq!(
        found.iter().map(|d| d.message.as_str()).collect::<Vec<_>>(),
        [
            ".kimi-code/agents in critic's workspace holds agents escadre.yaml doesn't describe: helper.md, reviewer.md",
            ".agents/agents in critic's workspace holds agents escadre.yaml doesn't describe: coder.md, reviewer.md",
        ]
    );
    // A file state records (the old agent's, during a rename or a switch) isn't another agent.
    let recorded = [
        format!("file:{W}/.kimi-code/agents/helper.md"),
        format!("file:{W}/.agents/agents/coder.md"),
    ];
    let renamed = Some(InspectState {
        managed: true,
        recorded: recorded.into_iter().collect(),
    });
    assert_eq!(
        inspect_with(&fs, &minimal(), &[], renamed),
        [other_agents(".agents/agents", "reviewer.md")]
    );
}

#[test]
fn warns_when_kimi_may_look_for_skills_in_the_repository_instead() {
    let fs = MemoryFs::new();
    fs.set_dir("/home/me/agents/.git");
    assert_eq!(look(&fs, &reviewer()), [skills_root("~/agents")]);
    assert_eq!(look(&fs, &minimal()), [], "no skills");
    let own_repository = MemoryFs::new();
    own_repository.set_dir(&in_w(".git"));
    assert_eq!(look(&own_repository, &reviewer()), []);
    assert_eq!(look(&MemoryFs::new(), &reviewer()), [], "no repository");
    let worktree = MemoryFs::new();
    worktree.set("/home/me/.git", "gitdir: /src/dotfiles/.git/worktrees/me\n");
    assert_eq!(look(&worktree, &reviewer()), [skills_root("~")]);
}

#[test]
fn warns_about_instructions_for_every_agent_on_the_machine() {
    let fs = MemoryFs::new();
    fs.set(&format!("{K}/AGENTS.md"), "\n");
    fs.set("/home/me/.agents/AGENTS.md", "  \n");
    assert_eq!(look(&fs, &minimal()), []);
    fs.set("/home/me/.agents/agents.md", "Be brief.\n");
    assert_eq!(
        look(&fs, &minimal()),
        [user_instructions("~/.agents/agents.md")]
    );
    fs.set("/home/me/.agents/AGENTS.md", "Be terse.\n");
    assert_eq!(
        look(&fs, &minimal()),
        [user_instructions("~/.agents/AGENTS.md")],
        "kimi reads the first of them that isn't empty"
    );
    fs.set(&format!("{K}/AGENTS.md"), "Be kind.\n");
    assert_eq!(
        look(&fs, &minimal()),
        [
            user_instructions("~/.kimi-code/AGENTS.md"),
            user_instructions("~/.agents/AGENTS.md")
        ]
    );
}

#[test]
fn warns_about_instruction_files_in_the_workspace() {
    let fs = MemoryFs::new();
    fs.set(&in_w("AGENTS.md"), "\n");
    fs.set(&in_w(".kimi-code/AGENTS.md"), " \n");
    assert_eq!(look(&fs, &minimal()), []);
    fs.set(&in_w("AGENTS.md"), "Be terse.\n");
    fs.set(&in_w("agents.md"), "Be brief.\n");
    assert_eq!(
        look(&fs, &minimal()),
        [workspace_instructions("AGENTS.md")],
        "kimi reads the first of AGENTS.md and agents.md that isn't empty"
    );
    fs.set(&in_w(".kimi-code/AGENTS.md"), "Be kind.\n");
    assert_eq!(
        look(&fs, &minimal()),
        [
            workspace_instructions(".kimi-code/AGENTS.md"),
            workspace_instructions("AGENTS.md")
        ]
    );
    fs.delete(&in_w("AGENTS.md"));
    assert_eq!(
        look(&fs, &minimal()),
        [
            workspace_instructions(".kimi-code/AGENTS.md"),
            workspace_instructions("agents.md")
        ]
    );
}

#[test]
fn looks_up_to_the_repository_root_and_no_further() {
    let fs = MemoryFs::new();
    fs.set_dir("/home/me/agents/.git");
    fs.set("/home/me/agents/.mcp.json", JIRA);
    fs.set(&in_w(".mcp.json"), "{\"mcpServers\": {\"slack\": {}}}");
    fs.set("/home/me/agents/.kimi-code/AGENTS.md", "Be brief.\n");
    fs.set("/home/me/agents/AGENTS.md", "Be terse.\n");
    fs.set("/home/me/AGENTS.md", "Be kind.\n");
    fs.set(
        "/home/me/agents/.agents/skills/lint/SKILL.md",
        &skill_md("lint"),
    );
    assert_eq!(
        look(&fs, &minimal()),
        [
            other_tools("~/agents/.mcp.json", "jira"),
            ancestor_instructions("~/agents/.kimi-code/AGENTS.md"),
            ancestor_instructions("~/agents/AGENTS.md"),
            other_skills("~/agents/.agents/skills", "lint"),
        ]
    );
}

#[test]
fn looks_only_at_the_workspace_outside_a_repository() {
    let fs = MemoryFs::new();
    fs.set("/home/me/agents/.mcp.json", JIRA);
    fs.set("/home/me/agents/AGENTS.md", "Be terse.\n");
    fs.set("/home/me/agents/.kimi-code/AGENTS.md", "Be brief.\n");
    fs.set(
        "/home/me/agents/.agents/skills/lint/SKILL.md",
        &skill_md("lint"),
    );
    assert_eq!(look(&fs, &reviewer()), []);
    fs.set(&in_w(".mcp.json"), JIRA);
    assert_eq!(
        look(&fs, &reviewer()),
        [other_tools("~/agents/reviewer/.mcp.json", "jira")]
    );
}

#[test]
fn reports_what_two_rows_reach_once_when_the_home_is_the_repository() {
    let fs = MemoryFs::new();
    fs.set_dir("/home/me/.git");
    fs.set(&format!("{K}/AGENTS.md"), "Be kind.\n");
    fs.set("/home/me/AGENTS.md", "Be terse.\n");
    fs.set("/home/me/agents/agents.md", "Be brief.\n");
    fs.set("/home/me/.agents/skills/lint/SKILL.md", &skill_md("lint"));
    assert_eq!(
        look(&fs, &minimal()),
        [
            user_instructions("~/.kimi-code/AGENTS.md"),
            ancestor_instructions("~/agents/agents.md"),
            ancestor_instructions("~/AGENTS.md"),
            other_skills("~/.agents/skills", "lint"),
        ]
    );
}

#[test]
fn warns_about_skills_escadre_yaml_doesn_t_describe() {
    let fs = MemoryFs::new();
    fs.set(&in_w(".agents/skills/lint/SKILL.md"), &skill_md("lint"));
    fs.set(&in_w(".agents/skills/README.md"), "Skills.\n");
    fs.set(
        &in_w(".agents/skills/code-review/SKILL.md"),
        &skill_md("code-review"),
    );
    fs.set(&format!("{K}/skills/fmt/SKILL.md"), &skill_md("fmt"));
    fs.set("/home/me/.agents/skills/docs/SKILL.md", &skill_md("docs"));
    fs.set(
        &in_w(".kimi-code/skills/code-review/SKILL.md"),
        &skill_md("code-review"),
    );
    fs.set(
        &in_w(".kimi-code/skills/extra/SKILL.md"),
        &skill_md("extra"),
    );
    assert_eq!(
        look(&fs, &reviewer()),
        [
            other_skills(
                ".agents/skills in reviewer's workspace",
                "code-review, lint"
            ),
            other_skills("~/.kimi-code/skills", "fmt"),
            other_skills("~/.agents/skills", "docs"),
        ]
    );
}

#[test]
fn warns_about_trust_until_the_first_apply_only() {
    let fs = MemoryFs::new();
    assert_eq!(inspect_with(&fs, &minimal(), &[], None), [trust()]);
    assert_eq!(inspect_with(&fs, &minimal(), &[], not_managed()), [trust()]);
    assert_eq!(inspect_with(&fs, &minimal(), &[], managed()), []);
}

#[test]
fn skips_files_it_can_t_parse_with_their_line_and_column() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{K}/mcp.json"),
        "{\n  \"mcpServers\": {\n    \"jira\": ,\n  }\n}\n",
    );
    fs.set(&in_w(".mcp.json"), "{\"mcpServers\": ");
    fs.set(
        &format!("{K}/agents/coder.md"),
        "---\nname: coder\ndescription: [unclosed\n---\n\nYou write code.\n",
    );
    fs.set(
        &in_w(".agents/agents/helper.md"),
        "---\nname: helper\n  description: Helps.\n---\n\nYou help.\n",
    );
    assert_eq!(
        look(&fs, &minimal()),
        [
            unreadable("~/.kimi-code/mcp.json", 3, 13),
            unreadable("~/agents/reviewer/.mcp.json", 1, 15),
            unreadable("~/.kimi-code/agents/coder.md", 4, 1),
            unreadable("~/agents/reviewer/.agents/agents/helper.md", 3, 14),
            other_agents(".agents/agents", "helper.md"),
        ]
    );
}

#[test]
fn reports_nothing_for_the_old_provider_s_files_during_a_switch() {
    let from_codex = [
        (
            "AGENTS.md",
            "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nYou review pull requests.\n",
        ),
        (".codex/config.toml", "sandbox_mode = \"read-only\"\n"),
        (".agents/skills/code-review/SKILL.md", SKILL_MD),
    ];
    let from_claude_code = [
        ("CLAUDE.md", "You review pull requests.\n"),
        (
            ".mcp.json",
            "{\n  \"mcpServers\": {\n    \"github\": { \"command\": \"npx\" }\n  }\n}\n",
        ),
        (".claude/skills/code-review/SKILL.md", SKILL_MD),
    ];
    let foreign = [
        vec![
            workspace_instructions("AGENTS.md"),
            other_skills(".agents/skills in reviewer's workspace", "code-review"),
            trust(),
        ],
        vec![
            other_tools("~/agents/reviewer/.mcp.json", "github"),
            trust(),
        ],
    ];
    for (old, unrecorded) in [&from_codex[..], &from_claude_code[..]]
        .into_iter()
        .zip(foreign)
    {
        let fs = MemoryFs::new();
        for (path, content) in old {
            fs.set(&in_w(path), content);
        }
        let recorded = old
            .iter()
            .map(|(path, _)| format!("file:{W}/{path}"))
            .collect();
        let switch = Some(InspectState {
            managed: false,
            recorded,
        });
        assert_eq!(inspect_with(&fs, &reviewer(), &[], switch), [trust()]);
        assert_eq!(
            inspect_with(&fs, &reviewer(), &[], not_managed()),
            unrecorded,
            "the same files, not recorded"
        );
    }
}

#[test]
fn checks_instruction_file_names_exactly_on_a_case_insensitive_disk() {
    let fs = MemoryFs::case_insensitive();
    fs.set(&in_w("Agents.md"), "Be terse.\n");
    fs.set(&in_w(".kimi-code/Agents.md"), "Be terse.\n");
    fs.set("/home/me/.agents/Agents.md", "Be brief.\n");
    fs.set(&format!("{K}/Agents.md"), "Be kind.\n");
    assert_eq!(look(&fs, &minimal()), []);
    fs.delete(&in_w("Agents.md"));
    fs.set(&in_w("agents.md"), "Be terse.\n");
    assert_eq!(look(&fs, &minimal()), [workspace_instructions("agents.md")]);
}

#[test]
fn gives_the_plan_diagnostics_of_the_example_before_and_after_the_first_apply() {
    let agent = with_values(example());
    let fs = MemoryFs::new();
    let plan = |state: Option<InspectState>| -> Vec<Diagnostic> {
        let mut found = Kimi.check(&agent);
        found.extend(inspect_with(&fs, &agent, &[], state));
        found
    };
    assert_eq!(
        plan(not_managed()),
        [
            reviewer_started(),
            project_skills(),
            plaintext("GITHUB_TOKEN, DOCS_TOKEN"),
            trust()
        ]
    );
    let applied = render(&agent);
    for resource in &applied {
        fs.set(
            resource.id.strip_prefix("file:").unwrap(),
            &resource.content,
        );
    }
    let recorded = applied.iter().map(|r| r.id.clone()).collect();
    assert_eq!(
        plan(Some(InspectState {
            managed: true,
            recorded
        })),
        [
            reviewer_started(),
            project_skills(),
            plaintext("GITHUB_TOKEN, DOCS_TOKEN")
        ]
    );
}

#[test]
fn reports_every_row_in_the_order_of_section_8_8() {
    let fs = MemoryFs::new();
    fs.set_dir("/home/me/agents/.git");
    fs.set(&format!("{K}/mcp.json"), JIRA);
    fs.set("/home/me/agents/.mcp.json", JIRA);
    fs.set(&format!("{K}/agents/coder.md"), CODER);
    fs.set(&in_w(".kimi-code/agents/helper.md"), HELPER);
    fs.set(&format!("{K}/AGENTS.md"), "Be kind.\n");
    fs.set(&in_w("AGENTS.md"), "Be terse.\n");
    fs.set(&in_w(".agents/skills/lint/SKILL.md"), &skill_md("lint"));
    let found = inspect_with(&fs, &with_values(example()), &[], not_managed());
    assert_eq!(
        found.iter().map(|d| d.code.as_str()).collect::<Vec<_>>(),
        [
            "kimi/other-tools",
            "kimi/other-tools",
            "kimi/plaintext-secrets",
            "kimi/agent-override",
            "kimi/other-agents",
            "kimi/skills-root",
            "kimi/user-instructions",
            "kimi/workspace-instructions",
            "kimi/other-skills",
            "kimi/experimental",
        ]
    );
}

/// A file system that can list nothing and read nothing.
struct Unreadable;

impl FileSystem for Unreadable {
    fn read(&self, path: &str) -> Result<Option<String>> {
        Err(Error::Message(format!(
            "can't read {path}: permission denied"
        )))
    }
    fn write(&self, path: &str, _content: &str) -> Result<()> {
        panic!("inspect wrote {path}")
    }
    fn remove(&self, path: &str, _prune_up_to: Option<&str>) -> Result<()> {
        panic!("inspect removed {path}")
    }
    fn exists(&self, _path: &str) -> Result<bool> {
        Ok(false)
    }
    fn list_dir(&self, _path: &str) -> Result<Option<Vec<String>>> {
        Ok(None)
    }
    fn entries(&self, _path: &str) -> Result<Option<Vec<DirEntry>>> {
        Ok(None)
    }
}

/// `fs`, but every operation on a path of `failing` fails.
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
fn turns_what_it_can_t_read_into_rows() {
    assert_eq!(
        Kimi.inspect(&minimal(), &ctx(&Unreadable)),
        Ok(vec![
            skipped("read", "~/.kimi-code/mcp.json"),
            skipped("read", "~/agents/reviewer/.mcp.json"),
            trust(),
        ])
    );
    let fs = MemoryFs::new();
    fs.set(&format!("{K}/agents/coder.md"), CODER);
    fs.set(&in_w("AGENTS.md"), "Be terse.\n");
    fs.set("/home/me/.agents/skills/lint/SKILL.md", &skill_md("lint"));
    let failing = [
        "/home/me/agents/.git".to_string(),
        format!("{K}/agents/coder.md"),
        "/home/me/.agents/agents".into(),
        in_w(".kimi-code"),
        in_w("AGENTS.md"),
        "/home/me/.agents/skills".into(),
    ];
    let reader = Failing {
        fs: &fs,
        failing: failing.to_vec(),
    };
    let found = inspect_on(&reader, &fs, &minimal(), &[], managed());
    assert_eq!(
        found,
        [
            skipped("check", "~/agents/.git"),
            skipped("read", "~/.kimi-code/agents/coder.md"),
            skipped("list", "~/.agents/agents"),
            skipped("list", "~/agents/reviewer/.kimi-code"),
            skipped("read", "~/agents/reviewer/AGENTS.md"),
            skipped("list", "~/.agents/skills"),
        ]
    );
    for d in &found {
        assert!(!d.message.contains("permission denied"), "{}", d.message);
    }
    // `KIMI_CODE_HOME=.` makes `K` the workspace, which two rows list: one row for it.
    let reader = Failing {
        fs: &fs,
        failing: vec![W.to_string()],
    };
    assert_eq!(
        inspect_on(
            &reader,
            &fs,
            &minimal(),
            &[("KIMI_CODE_HOME", ".")],
            managed()
        ),
        [
            relative_home(),
            skipped("list", "~/agents/reviewer"),
            other_skills("~/.agents/skills", "lint"),
        ]
    );
}
