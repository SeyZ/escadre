//! What `pi` reads besides the agent's own files (M8 spec §7.8, §2.5, §2.7): one fixture per row,
//! the first apply against a managed agent, a provider switch, a workspace inside a repository,
//! exact file names, files that don't parse or can't be read, home variables, and text from your
//! files that looks like a secret. Every fixture runs on `MemoryFs` with home `/home/me` and
//! system root `/sys-root`, and `inspect` never writes.

mod common;

use std::collections::BTreeSet;

use common::*;
use escadre_pi::Pi;
use escadre_provider::kit::import::NOT_SHOWN;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, Diagnostic, DirEntry, Error, FileSystem, InspectState, Provider, ProviderContext,
    ReadOnlyFs, Result, Rights,
};

/// Pi's agent directory `A` when `PI_CODING_AGENT_DIR` isn't set.
const A: &str = "/home/me/.pi/agent";

/// A fake token: it must never reach a message or a fix.
const TOKEN: &str = "ghp_testtoken0123456789";

/// The fix of every row for something `inspect` couldn't open.
const READABLE: &str = "make it readable, then rerun escadre plan";

fn context<'a>(
    fs: &'a dyn FileSystem,
    env: &[(&str, &str)],
    state: Option<InspectState>,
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

/// `inspect` through `reader` (which reads `fs`) with the host's `env`, asserting that it wrote
/// nothing.
fn inspect_on(
    reader: &dyn FileSystem,
    fs: &MemoryFs,
    agent: &AgentSpec,
    env: &[(&str, &str)],
    state: Option<InspectState>,
) -> Vec<Diagnostic> {
    let found = Pi.inspect(agent, &context(reader, env, state)).unwrap();
    assert_eq!(fs.ops(), Vec::<String>::new(), "inspect wrote");
    found
}

/// `inspect` with the host's `env`, asserting that it wrote nothing.
fn inspect_with(
    fs: &MemoryFs,
    agent: &AgentSpec,
    env: &[(&str, &str)],
    state: Option<InspectState>,
) -> Vec<Diagnostic> {
    inspect_on(fs, fs, agent, env, state)
}

fn inspect(fs: &MemoryFs, agent: &AgentSpec, state: Option<InspectState>) -> Vec<Diagnostic> {
    inspect_with(fs, agent, &[], state)
}

/// What state knows once `agent` is applied: managed, its files recorded.
fn applied(agent: &AgentSpec) -> Option<InspectState> {
    Some(InspectState {
        managed: true,
        recorded: Pi
            .render(agent, &host())
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect(),
    })
}

/// Not applied yet: state has no record of the agent on `pi` here.
fn first() -> Option<InspectState> {
    Some(InspectState::default())
}

/// Puts `agent`'s files in `W` as `apply` writes them, without recording an operation.
fn put(fs: &MemoryFs, agent: &AgentSpec) {
    for resource in Pi.render(agent, &host()).unwrap() {
        fs.set(
            resource.id.strip_prefix("file:").unwrap(),
            &resource.content,
        );
    }
}

/// A host where `agent` is applied, holding nothing but its files.
fn applied_host(agent: &AgentSpec) -> MemoryFs {
    let fs = MemoryFs::new();
    put(&fs, agent);
    fs
}

fn at(dir: &str, file: &str) -> String {
    format!("{dir}/{file}")
}

fn on_agent(d: Diagnostic) -> Diagnostic {
    d.with_agent("reviewer")
        .with_path(path(&["agents", "reviewer"]))
}

fn error(code: &str, message: &str, fix: &str) -> Diagnostic {
    on_agent(Diagnostic::error(code, message).with_fix(fix))
}

fn warning(code: &str, message: &str, fix: &str) -> Diagnostic {
    on_agent(Diagnostic::warning(code, message).with_fix(fix))
}

/// §7.3's example with no tool restricted: `github.merge_pull_request` isn't denied.
fn unrestricted() -> AgentSpec {
    AgentSpec {
        rights: rights(
            &["files.read", "files.write", "shell", "github.*", "docs.*"],
            &[],
            &[],
        ),
        ..example()
    }
}

/// `reviewer` with its tools and skill, shell and edits allowed, both servers unlisted, so
/// both are turned off.
fn unlisted_servers() -> AgentSpec {
    AgentSpec {
        rights: runs(&[], &[], &[]),
        ..reviewer()
    }
}

/// No tools and no skill, but shell and edits allowed: Escadre writes `.pi/settings.json`.
fn no_tools() -> AgentSpec {
    bare(runs(&[], &[], &[]))
}

/// A skill and the starter's rights, no tools.
fn skill_only() -> AgentSpec {
    AgentSpec {
        skills: vec![code_review()],
        ..no_tools()
    }
}

/// Nothing Escadre writes under `.pi`: no model, no allowed built-in, no tool, no skill.
fn nothing_under_pi() -> AgentSpec {
    bare(Rights::default())
}

fn needs_trust() -> Diagnostic {
    warning(
        "pi/needs-trust",
        "pi loads reviewer's .pi settings, tools and skills only after you trust ~/agents/reviewer, and pi -p skips them until then",
        "after apply, run pi in ~/agents/reviewer once and trust the project",
    )
}

fn defined_twice(tool: &str) -> Diagnostic {
    error(
        "pi/tool-defined-twice",
        &format!(
            "~/.pi/agent/mcp.json also defines {tool}, and Escadre can't tell how pi combines it with reviewer's, so its rules on {tool} may not hold"
        ),
        &format!("remove or rename {tool} in ~/.pi/agent/mcp.json"),
    )
}

fn mcp_off() -> Diagnostic {
    error(
        "pi/mcp-off",
        "~/.pi/agent/settings.json turns off pi's MCP support (-builtin:mcp), so reviewer's tools won't load",
        "remove -builtin:mcp there, or remove tools from reviewer",
    )
}

fn never_trusts() -> Diagnostic {
    error(
        "pi/never-trusts",
        "~/.pi/agent/settings.json never trusts projects (defaultProjectTrust \"never\"), so pi never loads reviewer's .pi settings, tools and skills",
        "set defaultProjectTrust to \"ask\" and trust ~/agents/reviewer when pi asks",
    )
}

fn user_tools(servers: &str) -> Diagnostic {
    warning(
        "pi/user-tools",
        &format!("your pi settings also load MCP servers: {servers}"),
        "remove them from ~/.pi/agent/mcp.json, or add them to escadre.yaml",
    )
}

fn extensions(names: &str) -> Diagnostic {
    warning(
        "pi/extensions",
        &format!("pi loads extensions that can add tools and replace its MCP support: {names}"),
        "review them, since Escadre's rights don't cover tools they add",
    )
}

fn user_instructions(message: &str) -> Diagnostic {
    warning(
        "pi/user-instructions",
        message,
        "empty it, or move its content into a role file",
    )
}

fn workspace_adds(label: &str) -> Diagnostic {
    warning(
        "pi/workspace-instructions",
        &format!("{label} in reviewer's workspace adds instructions that aren't in escadre.yaml"),
        "empty it, or move its content into the role file",
    )
}

fn workspace_override() -> Diagnostic {
    warning(
        "pi/workspace-instructions",
        "AGENTS.override.md replaces what Escadre writes in reviewer's workspace",
        "delete it",
    )
}

fn parent_instructions(file: &str, dir: &str) -> Diagnostic {
    warning(
        "pi/parent-instructions",
        &format!("{file} also gives reviewer instructions"),
        &format!("move it, or move reviewer's workspace out of {dir}"),
    )
}

fn other_skills(message: &str) -> Diagnostic {
    warning(
        "pi/other-skills",
        message,
        "remove them, or add them to escadre.yaml",
    )
}

fn unreadable(file: &str, line: usize, column: usize) -> Diagnostic {
    warning(
        "pi/unreadable",
        &format!("can't read {file}: line {line}, column {column}, so Escadre skipped its checks"),
        "fix that line, then rerun",
    )
}

/// `pi/unreadable` for a file or folder `inspect` couldn't open: `can't <verb> <label>, so
/// Escadre skipped its checks`.
fn skipped(verb: &str, label: &str) -> Diagnostic {
    warning(
        "pi/unreadable",
        &format!("can't {verb} {label}, so Escadre skipped its checks"),
        READABLE,
    )
}

fn relative_home() -> Diagnostic {
    warning(
        "pi/relative-home",
        "PI_CODING_AGENT_DIR on this host isn't an absolute path, so Escadre reads it in reviewer's workspace, where pi opens it",
        "set it to an absolute path",
    )
}

/// `row` with [`NOT_SHOWN`] at the end of its message.
fn not_shown(row: Diagnostic) -> Diagnostic {
    Diagnostic {
        message: format!("{} {NOT_SHOWN}", row.message),
        ..row
    }
}

/// Asserts that no message or fix of `found` holds `testtoken`.
fn shows_no_token(found: &[Diagnostic]) {
    for diagnostic in found {
        let text = format!("{} {:?}", diagnostic.message, diagnostic.fix);
        assert!(!text.contains("testtoken"), "{text}");
    }
}

/// A `MemoryFs` whose `read`, `exists`, `list_dir` and `entries` fail on `failing`, as a file or
/// folder you can't read does.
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

/// `inspect` of the applied `agent` on `fs`, through a file system that fails on `failing`.
fn inspect_failing(fs: &MemoryFs, agent: &AgentSpec, failing: &[String]) -> Vec<Diagnostic> {
    let reader = Failing {
        fs,
        failing: failing.to_vec(),
    };
    inspect_on(&reader, fs, agent, &[], applied(agent))
}

const SERVERS: &str = r#"{
  "mcpServers": {
    "github": { "command": "gh-mcp" },
    "docs": { "url": "https://docs.internal/mcp" }
  }
}
"#;

#[test]
fn says_nothing_once_applied_on_a_host_that_holds_only_the_agent_s_files() {
    for agent in [example(), reviewer(), unlisted_servers(), no_tools()] {
        let fs = applied_host(&agent);
        assert_eq!(inspect(&fs, &agent, applied(&agent)), vec![]);
    }
}

#[test]
fn warns_once_before_the_first_apply_that_pi_loads_the_pi_files_only_once_you_trust_the_workspace()
{
    for agent in [example(), no_tools(), skill_only()] {
        assert_eq!(inspect(&MemoryFs::new(), &agent, None), vec![needs_trust()]);
        assert_eq!(
            inspect(&MemoryFs::new(), &agent, first()),
            vec![needs_trust()]
        );
        let fs = applied_host(&agent);
        assert_eq!(inspect(&fs, &agent, applied(&agent)), vec![]);
    }
    assert_eq!(
        inspect(&MemoryFs::new(), &nothing_under_pi(), first()),
        vec![]
    );
}

#[test]
fn refuses_a_user_server_named_like_a_tool_the_agent_restricts() {
    let fs = applied_host(&example());
    fs.set(&at(A, "mcp.json"), SERVERS);
    assert_eq!(
        inspect(&fs, &example(), applied(&example())),
        vec![defined_twice("github")]
    );
    assert_eq!(
        inspect(&fs, &unlisted_servers(), applied(&unlisted_servers())),
        vec![defined_twice("github"), defined_twice("docs")]
    );
    assert_eq!(
        inspect(&fs, &unrestricted(), applied(&unrestricted())),
        vec![]
    );
}

#[test]
fn refuses_tools_while_pi_s_own_settings_turn_off_its_mcp_support() {
    let fs = applied_host(&example());
    fs.set(
        &at(A, "settings.json"),
        "{\n  \"extensions\": [\"-builtin:mcp\"]\n}\n",
    );
    assert_eq!(
        inspect(&fs, &example(), applied(&example())),
        vec![mcp_off()]
    );
    assert_eq!(inspect(&fs, &no_tools(), applied(&no_tools())), vec![]);
}

#[test]
fn refuses_pi_files_while_pi_s_own_settings_never_trust_projects() {
    let fs = applied_host(&example());
    fs.set(
        &at(A, "settings.json"),
        "{ \"defaultProjectTrust\": \"never\" }\n",
    );
    for agent in [example(), no_tools(), skill_only()] {
        assert_eq!(inspect(&fs, &agent, applied(&agent)), vec![never_trusts()]);
    }
    assert_eq!(
        inspect(&fs, &nothing_under_pi(), applied(&nothing_under_pi())),
        vec![]
    );
    for trust in ["ask", "always"] {
        fs.set(
            &at(A, "settings.json"),
            &format!("{{ \"defaultProjectTrust\": \"{trust}\" }}\n"),
        );
        assert_eq!(inspect(&fs, &example(), applied(&example())), vec![]);
    }
}

#[test]
fn warns_about_the_other_servers_pi_s_own_settings_load_in_file_order() {
    let fs = applied_host(&unrestricted());
    fs.set(
        &at(A, "mcp.json"),
        r#"{ "mcpServers": { "jira": {}, "github": {}, "linear": {} } }"#,
    );
    assert_eq!(
        inspect(&fs, &unrestricted(), applied(&unrestricted())),
        vec![user_tools("jira, linear")]
    );
    assert_eq!(
        inspect(&fs, &no_tools(), applied(&no_tools())),
        vec![user_tools("jira, github, linear")]
    );
}

#[test]
fn warns_about_the_extensions_pi_loads_as_section_7_8_shows() {
    let fs = applied_host(&example());
    fs.set(
        &at(A, "settings.json"),
        r#"{
  "extensions": ["+builtin:codemode", "-builtin:tool-search"],
  "packages": ["pi-mcp-adapter"]
}
"#,
    );
    fs.set(&at(A, "extensions/guard.ts"), "export default {};\n");
    assert_eq!(
        inspect(&fs, &example(), applied(&example())),
        vec![extensions(
            "pi-mcp-adapter, ~/.pi/agent/extensions/guard.ts"
        )]
    );
}

#[test]
fn names_every_extension_entry_and_file_but_pi_s_built_in_ones() {
    let fs = applied_host(&no_tools());
    fs.set(
        &at(A, "settings.json"),
        r#"{
  "packages": [{ "source": "npm:pi-audit" }, "git:github.com/me/pi-tools"],
  "extensions": ["./extensions/lint.ts", "-builtin:mcp", "+builtin:llama.cpp"]
}
"#,
    );
    fs.set(&at(A, "extensions/guard.ts"), "export default {};\n");
    fs.set(&at(A, "extensions/policy/index.ts"), "export default {};\n");
    fs.set(&at(W, ".pi/extensions/audit.ts"), "export default {};\n");
    assert_eq!(
        inspect(&fs, &no_tools(), applied(&no_tools())),
        vec![extensions(
            "./extensions/lint.ts, packages[0], git:github.com/me/pi-tools, ~/.pi/agent/extensions/guard.ts, ~/.pi/agent/extensions/policy, ~/agents/reviewer/.pi/extensions/audit.ts"
        )]
    );

    // Files state records in `W/.pi/extensions`, or under a folder there, aren't yours.
    let recorded = |paths: &[&str]| {
        let mut state = applied(&no_tools()).unwrap();
        state
            .recorded
            .extend(paths.iter().map(|p| format!("file:{}", at(W, p))));
        Some(state)
    };
    fs.set(
        &at(W, ".pi/extensions/policy/index.ts"),
        "export default {};\n",
    );
    assert_eq!(
        inspect(
            &fs,
            &no_tools(),
            recorded(&[".pi/extensions/audit.ts", ".pi/extensions/policy/index.ts"])
        ),
        vec![extensions(
            "./extensions/lint.ts, packages[0], git:github.com/me/pi-tools, ~/.pi/agent/extensions/guard.ts, ~/.pi/agent/extensions/policy"
        )]
    );

    let fs = applied_host(&no_tools());
    fs.set(
        &at(A, "settings.json"),
        r#"{ "extensions": ["+builtin:codemode"], "packages": [] }"#,
    );
    fs.set_dir(&at(A, "extensions"));
    fs.set_dir(&at(W, ".pi/extensions"));
    assert_eq!(inspect(&fs, &no_tools(), applied(&no_tools())), vec![]);
}

#[test]
fn names_an_extension_source_that_holds_a_credential_by_its_place_in_the_settings() {
    let fs = applied_host(&no_tools());
    fs.set(
        &at(A, "settings.json"),
        &format!(
            r#"{{
  "extensions": ["https://me:hunter2@git.example.com/me/tools.git", "./extensions/lint.ts"],
  "packages": ["npm:@me/tools?token=s3cr3tvalue", "git:github.com/me/{TOKEN}", "npm:@scope/pi-tools", "git:me:hunter3@git.example.com/me/tools", "git:hunter9@git.example.com/me/tools", "git:git@github.com:me/tools"]
}}
"#
        ),
    );
    let found = inspect(&fs, &no_tools(), applied(&no_tools()));
    assert_eq!(
        found,
        vec![not_shown(extensions(
            "extensions[0], ./extensions/lint.ts, packages[0], packages[1], npm:@scope/pi-tools, packages[3], packages[4], git:git@github.com:me/tools"
        ))]
    );
    shows_no_token(&found);
    let text = format!("{found:?}");
    assert!(
        !["hunter2", "hunter3", "hunter9", "s3cr3tvalue"]
            .iter()
            .any(|secret| text.contains(secret)),
        "{text}"
    );
}

#[test]
fn never_quotes_a_user_server_name_that_looks_like_a_secret() {
    let fs = applied_host(&no_tools());
    fs.set(
        &at(A, "mcp.json"),
        &format!(r#"{{ "mcpServers": {{ "jira": {{}}, "{TOKEN}": {{}} }} }}"#),
    );
    let found = inspect(&fs, &no_tools(), applied(&no_tools()));
    assert_eq!(found, vec![not_shown(user_tools("jira"))]);
    shows_no_token(&found);

    fs.set(
        &at(A, "mcp.json"),
        &format!(r#"{{ "mcpServers": {{ "{TOKEN}": {{}} }} }}"#),
    );
    let found = inspect(&fs, &no_tools(), applied(&no_tools()));
    assert_eq!(
        found,
        vec![warning(
            "pi/user-tools",
            &format!("your pi settings also load MCP servers {NOT_SHOWN}"),
            "remove them from ~/.pi/agent/mcp.json, or add them to escadre.yaml",
        )]
    );
}

#[test]
fn warns_about_each_instruction_or_system_prompt_file_of_pi_s_directory_that_holds_text() {
    let fs = applied_host(&example());
    fs.set(&at(A, "AGENTS.md"), "Answer in French.\n");
    fs.set(&at(A, "CLAUDE.md"), " \n\n");
    fs.set(&at(A, "SYSTEM.md"), "You are a pirate.\n");
    fs.set(&at(A, "APPEND_SYSTEM.md"), "Sign every answer.\n");
    fs.set_dir(&at(A, "CLAUDE.MD"));
    assert_eq!(
        inspect(&fs, &example(), applied(&example())),
        vec![
            user_instructions(
                "~/.pi/agent/AGENTS.md adds instructions to every agent on this machine"
            ),
            user_instructions(
                "~/.pi/agent/SYSTEM.md replaces pi's system prompt for every agent on this machine"
            ),
            user_instructions(
                "~/.pi/agent/APPEND_SYSTEM.md adds instructions to every agent on this machine"
            ),
        ]
    );
}

#[test]
fn warns_about_the_other_instruction_files_of_the_workspace() {
    let fs = applied_host(&example());
    fs.set(&at(W, "AGENTS.override.md"), "");
    fs.set(&at(W, "AGENTS.MD"), "\n");
    fs.set(&at(W, "CLAUDE.md"), "Use tabs.\n");
    fs.set(&at(W, ".pi/SYSTEM.md"), "You are a linter.\n");
    fs.set(&at(W, ".pi/APPEND_SYSTEM.md"), "Be brief.\n");
    fs.set(&at(W, ".pi/AGENTS.md"), "Not a context file here.\n");
    assert_eq!(
        inspect(&fs, &example(), applied(&example())),
        vec![
            workspace_override(),
            workspace_adds("CLAUDE.md"),
            workspace_adds(".pi/SYSTEM.md"),
            workspace_adds(".pi/APPEND_SYSTEM.md"),
        ]
    );
}

#[test]
fn warns_about_the_instruction_files_of_every_ancestor_of_the_workspace() {
    let fs = applied_host(&example());
    fs.set("/home/me/agents/AGENTS.md", "Agents here review code.\n");
    fs.set("/home/me/agents/CLAUDE.MD", "");
    fs.set("/home/me/CLAUDE.md", "Prefer short answers.\n");
    fs.set("/home/AGENTS.override.md", "Shared.\n");
    fs.set("/AGENTS.md", "Root.\n");
    fs.set(
        "/home/me/agents/SYSTEM.md",
        "Only Pi's directory has one.\n",
    );
    assert_eq!(
        inspect(&fs, &example(), applied(&example())),
        vec![
            parent_instructions("~/agents/AGENTS.md", "~/agents"),
            parent_instructions("~/CLAUDE.md", "~"),
            parent_instructions("/home/AGENTS.override.md", "/home"),
            parent_instructions("/AGENTS.md", "/"),
        ]
    );
}

#[test]
fn warns_about_skills_in_each_other_skill_source() {
    let fs = applied_host(&example());
    fs.set(&at(W, ".agents/skills/lint/SKILL.md"), SKILL_MD);
    fs.set(&at(W, ".agents/skills/notes.md"), "Not a skill.\n");
    fs.set("/home/me/.agents/skills/fmt/SKILL.md", SKILL_MD);
    fs.set("/home/me/.agents/skills/triage/SKILL.md", SKILL_MD);
    fs.set(&at(A, "skills/deploy/SKILL.md"), SKILL_MD);
    fs.set(&at(W, ".pi/skills/extra/SKILL.md"), SKILL_MD);
    assert_eq!(
        inspect(&fs, &example(), applied(&example())),
        vec![
            other_skills(
                ".agents/skills in reviewer's workspace adds skills escadre.yaml doesn't describe: lint"
            ),
            other_skills("~/.agents/skills adds skills escadre.yaml doesn't describe: fmt, triage"),
            other_skills("~/.pi/agent/skills adds skills escadre.yaml doesn't describe: deploy"),
        ]
    );
}

#[test]
fn reads_the_skills_of_ancestors_only_up_to_the_repository_root() {
    let agent = example();
    let fs = applied_host(&agent);
    fs.set("/home/me/agents/.agents/skills/triage/SKILL.md", SKILL_MD);
    fs.set("/home/.agents/skills/shared/SKILL.md", SKILL_MD);
    // No repository: the ancestors up to `R` are none.
    assert_eq!(inspect(&fs, &agent, applied(&agent)), vec![]);

    // `W` is the repository root: still none.
    fs.set(&at(W, ".git"), "gitdir: /home/me/src/reviewer.git\n");
    assert_eq!(inspect(&fs, &agent, applied(&agent)), vec![]);
    fs.delete(&at(W, ".git"));

    // `R` is `~/agents`.
    fs.set_dir("/home/me/agents/.git");
    assert_eq!(
        inspect(&fs, &agent, applied(&agent)),
        vec![other_skills(
            "~/agents/.agents/skills adds skills escadre.yaml doesn't describe: triage"
        )]
    );

    // `R` is the home, whose skills are a source of their own: listed once.
    let fs = applied_host(&agent);
    fs.set_dir("/home/me/.git");
    fs.set("/home/me/.agents/skills/fmt/SKILL.md", SKILL_MD);
    fs.set("/home/.agents/skills/shared/SKILL.md", SKILL_MD);
    assert_eq!(
        inspect(&fs, &agent, applied(&agent)),
        vec![other_skills(
            "~/.agents/skills adds skills escadre.yaml doesn't describe: fmt"
        )]
    );
}

#[test]
fn never_reports_the_files_of_the_provider_it_switches_from_while_state_records_them() {
    let agent = example();
    let codex = [
        ("AGENTS.md", AGENTS_MD),
        (".codex/config.toml", "approval_policy = \"never\"\n"),
        (".agents/skills/code-review/SKILL.md", SKILL_MD),
        (
            ".agents/skills/code-review/scripts/diff.sh",
            "git diff main\n",
        ),
    ];
    let claude_code = [
        ("CLAUDE.md", AGENTS_MD),
        (".mcp.json", "{}\n"),
        (".claude/settings.json", "{}\n"),
        (".claude/skills/code-review/SKILL.md", SKILL_MD),
    ];
    for old in [&codex[..], &claude_code[..]] {
        let fs = MemoryFs::new();
        let mut recorded = BTreeSet::new();
        for (label, content) in old {
            fs.set(&at(W, label), content);
            recorded.insert(format!("file:{}", at(W, label)));
        }
        let switching = Some(InspectState {
            managed: false,
            recorded,
        });
        assert_eq!(inspect(&fs, &agent, switching), vec![needs_trust()]);
    }

    // The same files with no record of them are someone else's.
    let fs = MemoryFs::new();
    for (label, content) in codex.iter().chain(&claude_code) {
        fs.set(&at(W, label), content);
    }
    assert_eq!(
        inspect(&fs, &agent, first()),
        vec![
            needs_trust(),
            workspace_adds("CLAUDE.md"),
            other_skills(
                ".agents/skills in reviewer's workspace adds skills escadre.yaml doesn't describe: code-review"
            ),
        ]
    );
}

#[test]
fn compares_instruction_file_names_exactly_where_the_file_system_ignores_case() {
    let agent = example();
    let fs = MemoryFs::case_insensitive();
    fs.set(&at(W, "Agents.md"), "Old notes.\n");
    put(&fs, &agent);
    assert_eq!(
        fs.files().get(&at(W, "Agents.md")).map(String::as_str),
        Some(AGENTS_MD)
    );
    assert!(fs.exists(&at(W, "AGENTS.MD")).unwrap());
    assert!(fs.exists(&at(W, "agents.md")).unwrap());
    let unrecorded = Some(InspectState {
        managed: true,
        recorded: BTreeSet::new(),
    });
    assert_eq!(inspect(&fs, &agent, unrecorded), vec![]);
}

#[test]
fn turns_an_unparsable_mcp_file_into_tool_defined_twice_for_each_restricted_tool() {
    let fs = applied_host(&example());
    fs.set(
        &at(A, "mcp.json"),
        "{\n  \"mcpServers\": {\n    \"github\" {}\n  }\n}\n",
    );
    let could = |tool: &str| {
        error(
            "pi/tool-defined-twice",
            &format!(
                "can't read ~/.pi/agent/mcp.json: line 3, column 14, and it could also define {tool}, so reviewer's rules on {tool} may not hold"
            ),
            "fix that line, then rerun",
        )
    };
    assert_eq!(
        inspect(&fs, &example(), applied(&example())),
        vec![could("github")]
    );
    assert_eq!(
        inspect(&fs, &unlisted_servers(), applied(&unlisted_servers())),
        vec![could("github"), could("docs")]
    );
    assert_eq!(
        inspect(&fs, &unrestricted(), applied(&unrestricted())),
        vec![unreadable("~/.pi/agent/mcp.json", 3, 14)]
    );
    // A tool whose name looks like a secret isn't named.
    let hidden = AgentSpec {
        tools: vec![stdio("sk-testtoken0123456789", "npx", &[], &[])],
        ..unlisted_servers()
    };
    let found = inspect(&fs, &hidden, applied(&hidden));
    shows_no_token(&found);
    assert_eq!(
        found,
        vec![error(
            "pi/tool-defined-twice",
            &format!(
                "can't read ~/.pi/agent/mcp.json: line 3, column 14, and it could also define a server reviewer restricts, so reviewer's rules on that server may not hold {NOT_SHOWN}"
            ),
            "fix that line, then rerun",
        )]
    );
}

#[test]
fn turns_an_unparsable_settings_file_into_the_errors_of_the_rows_that_read_it() {
    let fs = applied_host(&example());
    fs.set(
        &at(A, "settings.json"),
        "{\n  \"extensions\": [\n    \"-builtin:mcp\",\n  ]\n}\n",
    );
    let mcp_off = error(
        "pi/mcp-off",
        "can't read ~/.pi/agent/settings.json: line 4, column 3, and it could turn off pi's MCP support (-builtin:mcp), so reviewer's tools may not load",
        "fix that line, then rerun",
    );
    let never_trusts = error(
        "pi/never-trusts",
        "can't read ~/.pi/agent/settings.json: line 4, column 3, and it could set defaultProjectTrust to \"never\", so pi may never load reviewer's .pi settings, tools and skills",
        "fix that line, then rerun",
    );
    assert_eq!(
        inspect(&fs, &example(), applied(&example())),
        vec![mcp_off, never_trusts.clone()]
    );
    assert_eq!(
        inspect(&fs, &skill_only(), applied(&skill_only())),
        vec![never_trusts]
    );
    assert_eq!(
        inspect(&fs, &nothing_under_pi(), applied(&nothing_under_pi())),
        vec![unreadable("~/.pi/agent/settings.json", 4, 3)]
    );
}

#[test]
fn counts_the_column_of_a_parse_error_in_characters() {
    let fs = applied_host(&nothing_under_pi());
    // serde_json counts bytes, and `è` and `é` are two each: it would say columns 16 and 27.
    fs.set(&at(A, "settings.json"), "{ \"thème\": tru }\n");
    fs.set(&at(A, "mcp.json"), "{ \"mcpServers\": { \"été\" {} } }\n");
    assert_eq!(
        inspect(&fs, &nothing_under_pi(), applied(&nothing_under_pi())),
        vec![
            unreadable("~/.pi/agent/mcp.json", 1, 25),
            unreadable("~/.pi/agent/settings.json", 1, 15),
        ]
    );
}

#[test]
fn turns_a_file_or_folder_it_can_t_read_into_a_row() {
    let agent = example();
    let fs = applied_host(&agent);
    fs.set(&at(A, "mcp.json"), SERVERS);
    fs.set(&at(A, "settings.json"), "{}\n");
    fs.set(&at(A, "AGENTS.md"), "Answer in French.\n");
    fs.set(&at(A, "extensions/guard.ts"), "export default {};\n");
    fs.set(&at(A, "skills/deploy/SKILL.md"), SKILL_MD);
    fs.set(&at(W, "CLAUDE.md"), "Use tabs.\n");
    fs.set(&at(W, ".pi/extensions/audit.ts"), "export default {};\n");
    fs.set("/home/me/agents/AGENTS.md", "Agents here review code.\n");
    fs.set("/home/me/.agents/skills/fmt/SKILL.md", SKILL_MD);
    // A folder named like a context file isn't read: reading it would fail.
    fs.set_dir(&at(A, "CLAUDE.MD"));
    let failing = [
        at(A, "CLAUDE.MD"),
        at(A, "mcp.json"),
        at(A, "settings.json"),
        at(A, "AGENTS.md"),
        at(A, "extensions"),
        at(A, "skills"),
        at(W, "CLAUDE.md"),
        at(W, ".pi/extensions"),
        at(W, ".pi"),
        "/home/me/agents".to_string(),
        "/home/me/agents/.git".to_string(),
        "/home/me/.agents/skills".to_string(),
    ];
    let mcp = |tool: &str| {
        error(
            "pi/tool-defined-twice",
            &format!(
                "can't read ~/.pi/agent/mcp.json, and it could also define {tool}, so reviewer's rules on {tool} may not hold"
            ),
            READABLE,
        )
    };
    assert_eq!(
        inspect_failing(&fs, &agent, &failing),
        vec![
            mcp("github"),
            error(
                "pi/mcp-off",
                "can't read ~/.pi/agent/settings.json, and it could turn off pi's MCP support (-builtin:mcp), so reviewer's tools may not load",
                READABLE,
            ),
            error(
                "pi/never-trusts",
                "can't read ~/.pi/agent/settings.json, and it could set defaultProjectTrust to \"never\", so pi may never load reviewer's .pi settings, tools and skills",
                READABLE,
            ),
            skipped("list", "~/.pi/agent/extensions"),
            skipped("list", "~/agents/reviewer/.pi/extensions"),
            skipped("read", "~/.pi/agent/AGENTS.md"),
            skipped("read", "~/agents/reviewer/CLAUDE.md"),
            skipped("list", "~/agents/reviewer/.pi"),
            skipped("list", "~/agents"),
            skipped("check", "~/agents/.git"),
            skipped("list", "~/.agents/skills"),
            skipped("list", "~/.pi/agent/skills"),
        ]
    );

    // Nothing the agent restricts or writes under `.pi` reads them: warnings only.
    let agent = nothing_under_pi();
    let fs = applied_host(&agent);
    fs.set(&at(A, "mcp.json"), SERVERS);
    fs.set(&at(A, "settings.json"), "{}\n");
    assert_eq!(
        inspect_failing(
            &fs,
            &agent,
            &[at(A, "mcp.json"), at(A, "settings.json"), A.to_string()]
        ),
        vec![
            skipped("read", "~/.pi/agent/mcp.json"),
            skipped("read", "~/.pi/agent/settings.json"),
            skipped("list", "~/.pi/agent"),
        ]
    );
}

#[test]
fn finds_nothing_to_check_in_settings_and_servers_of_another_shape() {
    let fs = applied_host(&example());
    fs.set(
        &at(A, "mcp.json"),
        r#"{ "mcpServers": ["github", "jira"] }"#,
    );
    fs.set(
        &at(A, "settings.json"),
        r#"{ "extensions": "-builtin:mcp", "packages": { "pi-mcp-adapter": true }, "defaultProjectTrust": ["never"] }"#,
    );
    assert_eq!(inspect(&fs, &example(), applied(&example())), vec![]);
    fs.set(&at(A, "mcp.json"), "[\"github\"]\n");
    fs.set(&at(A, "settings.json"), "\"never\"\n");
    assert_eq!(inspect(&fs, &example(), applied(&example())), vec![]);
    // A blank file holds no setting.
    fs.set(&at(A, "mcp.json"), " \n");
    fs.set(&at(A, "settings.json"), "");
    assert_eq!(inspect(&fs, &example(), applied(&example())), vec![]);
}

#[test]
fn reads_pi_s_directory_in_the_workspace_with_a_warning_when_its_variable_is_relative() {
    let agent = example();
    let fs = applied_host(&agent);
    fs.set(&at(A, "AGENTS.md"), "Answer in French.\n");
    fs.set(&at(A, "mcp.json"), SERVERS);
    fs.set(
        &at(A, "settings.json"),
        "{ \"defaultProjectTrust\": \"never\" }\n",
    );
    fs.set(&at(W, "CLAUDE.md"), "Use tabs.\n");
    // Nothing where the other values lead.
    for relative in ["~other/pi", "$HOME/.pi/agent"] {
        assert_eq!(
            inspect_with(
                &fs,
                &agent,
                &[("PI_CODING_AGENT_DIR", relative)],
                applied(&agent)
            ),
            vec![relative_home(), workspace_adds("CLAUDE.md")],
            "{relative}"
        );
    }
    // `.pi` is `W/.pi`: the files Escadre writes there aren't yours.
    assert_eq!(
        inspect_with(
            &fs,
            &agent,
            &[("PI_CODING_AGENT_DIR", ".pi")],
            applied(&agent)
        ),
        vec![relative_home(), workspace_adds("CLAUDE.md")]
    );
    // pi opens a relative directory from where it runs, `W`.
    fs.set(&at(W, "pi/AGENTS.md"), "Relative.\n");
    fs.set(
        &at(W, "pi/settings.json"),
        "{ \"defaultProjectTrust\": \"never\" }\n",
    );
    for relative in ["pi", " pi ", "./pi/", "x/../pi"] {
        assert_eq!(
            inspect_with(
                &fs,
                &agent,
                &[("PI_CODING_AGENT_DIR", relative)],
                applied(&agent)
            ),
            vec![
                relative_home(),
                error(
                    "pi/never-trusts",
                    "~/agents/reviewer/pi/settings.json never trusts projects (defaultProjectTrust \"never\"), so pi never loads reviewer's .pi settings, tools and skills",
                    "set defaultProjectTrust to \"ask\" and trust ~/agents/reviewer when pi asks",
                ),
                user_instructions(
                    "~/agents/reviewer/pi/AGENTS.md adds instructions to every agent on this machine"
                ),
                workspace_adds("CLAUDE.md"),
            ],
            "{relative}"
        );
    }
}

#[test]
fn reads_pi_s_directory_where_its_variable_points_with_a_leading_tilde_expanded() {
    let agent = example();
    let fs = applied_host(&agent);
    fs.set(
        &at(A, "AGENTS.md"),
        "Not read once the variable moves it.\n",
    );
    fs.set("/home/me/pi/AGENTS.md", "Answer in French.\n");
    fs.set("/opt/pi/SYSTEM.md", "You are a pirate.\n");
    assert_eq!(
        inspect_with(
            &fs,
            &agent,
            &[("PI_CODING_AGENT_DIR", " ~/pi/ ")],
            applied(&agent)
        ),
        vec![user_instructions(
            "~/pi/AGENTS.md adds instructions to every agent on this machine"
        )]
    );
    assert_eq!(
        inspect_with(
            &fs,
            &agent,
            &[("PI_CODING_AGENT_DIR", "/opt/pi/")],
            applied(&agent)
        ),
        vec![user_instructions(
            "/opt/pi/SYSTEM.md replaces pi's system prompt for every agent on this machine"
        )]
    );
    assert_eq!(
        inspect_with(&fs, &agent, &[("PI_CODING_AGENT_DIR", "")], applied(&agent)),
        vec![user_instructions(
            "~/.pi/agent/AGENTS.md adds instructions to every agent on this machine"
        )]
    );
}

#[test]
fn names_pi_s_directory_by_its_variable_when_its_path_looks_like_a_secret() {
    let agent = example();
    let dir = format!("/home/me/{TOKEN}");
    let fs = applied_host(&agent);
    fs.set(
        &at(&dir, "mcp.json"),
        r#"{ "mcpServers": { "github": {}, "jira": {} } }"#,
    );
    fs.set(
        &at(&dir, "settings.json"),
        "{ \"extensions\": [\"-builtin:mcp\"], \"defaultProjectTrust\": \"never\" }\n",
    );
    fs.set(&at(&dir, "SYSTEM.md"), "You are a pirate.\n");
    fs.set(&at(&dir, "extensions/guard.ts"), "export default {};\n");
    fs.set(&at(&dir, "skills/deploy/SKILL.md"), SKILL_MD);
    let found = inspect_with(
        &fs,
        &agent,
        &[("PI_CODING_AGENT_DIR", &dir)],
        applied(&agent),
    );
    shows_no_token(&found);
    let var = "PI_CODING_AGENT_DIR";
    assert_eq!(
        found,
        vec![
            error(
                "pi/tool-defined-twice",
                &format!(
                    "the mcp.json in {var} also defines github, and Escadre can't tell how pi combines it with reviewer's, so its rules on github may not hold {NOT_SHOWN}"
                ),
                &format!("remove or rename github in the mcp.json in {var}"),
            ),
            error(
                "pi/mcp-off",
                &format!(
                    "the settings.json in {var} turns off pi's MCP support (-builtin:mcp), so reviewer's tools won't load {NOT_SHOWN}"
                ),
                "remove -builtin:mcp there, or remove tools from reviewer",
            ),
            error(
                "pi/never-trusts",
                &format!(
                    "the settings.json in {var} never trusts projects (defaultProjectTrust \"never\"), so pi never loads reviewer's .pi settings, tools and skills {NOT_SHOWN}"
                ),
                "set defaultProjectTrust to \"ask\" and trust ~/agents/reviewer when pi asks",
            ),
            warning(
                "pi/user-tools",
                &format!("your pi settings also load MCP servers: jira {NOT_SHOWN}"),
                &format!("remove them from the mcp.json in {var}, or add them to escadre.yaml"),
            ),
            not_shown(extensions(&format!("the extensions/guard.ts in {var}"))),
            not_shown(user_instructions(&format!(
                "the SYSTEM.md in {var} replaces pi's system prompt for every agent on this machine"
            ))),
            not_shown(other_skills(&format!(
                "the skills folder in {var} adds skills escadre.yaml doesn't describe: deploy"
            ))),
        ]
    );

    // A server name and the folder both hidden: the marker shows once.
    fs.set(
        &at(&dir, "mcp.json"),
        &format!(r#"{{ "mcpServers": {{ "{TOKEN}": {{}} }} }}"#),
    );
    fs.delete(&at(&dir, "settings.json"));
    let found = inspect_with(&fs, &agent, &[(var, &dir)], applied(&agent));
    shows_no_token(&found);
    assert_eq!(
        found[0],
        warning(
            "pi/user-tools",
            &format!("your pi settings also load MCP servers {NOT_SHOWN}"),
            &format!("remove them from the mcp.json in {var}, or add them to escadre.yaml"),
        )
    );

    // A relative value is read in the workspace, and its rows say so.
    let fs = applied_host(&agent);
    fs.set(&at(W, &format!("{TOKEN}/AGENTS.md")), "Answer in French.\n");
    let found = inspect_with(&fs, &agent, &[(var, TOKEN)], applied(&agent));
    shows_no_token(&found);
    assert_eq!(
        found,
        vec![
            relative_home(),
            not_shown(user_instructions(&format!(
                "the AGENTS.md in {var}, read in reviewer's workspace adds instructions to every agent on this machine"
            ))),
        ]
    );
    // A folder it can't list is named the same way.
    let reader = Failing {
        fs: &fs,
        failing: vec![at(W, TOKEN)],
    };
    assert_eq!(
        inspect_on(&reader, &fs, &agent, &[(var, TOKEN)], applied(&agent)),
        vec![
            relative_home(),
            not_shown(skipped(
                "list",
                &format!("the folder {var} names, read in reviewer's workspace")
            )),
        ]
    );
}

#[test]
fn inspects_through_a_file_system_that_refuses_writes() {
    let agent = example();
    let fs = applied_host(&agent);
    fs.set(&at(A, "mcp.json"), SERVERS);
    fs.set(&at(A, "AGENTS.md"), "Answer in French.\n");
    fs.set(&at(W, ".agents/skills/lint/SKILL.md"), SKILL_MD);
    let before = fs.files();
    let expected = inspect(&fs, &agent, applied(&agent));
    assert_eq!(
        expected,
        vec![
            defined_twice("github"),
            user_instructions(
                "~/.pi/agent/AGENTS.md adds instructions to every agent on this machine"
            ),
            other_skills(
                ".agents/skills in reviewer's workspace adds skills escadre.yaml doesn't describe: lint"
            ),
        ]
    );
    // The core hands inspect a file system that refuses writes; every reader works through it.
    let read_only = ReadOnlyFs::new(&fs, "pi", "inspecting");
    assert_eq!(
        inspect_on(&read_only, &fs, &agent, &[], applied(&agent)),
        expected
    );
    assert_eq!(fs.files(), before);
}

#[test]
fn adds_needs_trust_to_section_7_3_s_two_warnings_on_the_first_plan_only() {
    let agent = example();
    let plan = |fs: &MemoryFs, state| {
        let mut found = Pi.check(&agent);
        found.extend(inspect(fs, &agent, state));
        found
    };
    let model = Diagnostic::warning(
        "pi/experimental",
        "Escadre's pi support for model selection through defaultProvider and defaultModel is experimental",
    )
    .with_fix("check the model pi shows after apply")
    .with_agent("reviewer")
    .with_path(path(&["agents", "reviewer", "model"]));
    let bearer = Diagnostic::warning(
        "pi/experimental",
        "Escadre's pi support for a variable after Bearer in a header (tools.docs.headers.Authorization) is experimental",
    )
    .with_fix("check that the server accepts reviewer's calls after apply")
    .with_agent("reviewer")
    .with_path(path(&["tools", "docs", "headers", "Authorization"]));
    assert_eq!(
        plan(&MemoryFs::new(), first()),
        vec![model.clone(), bearer.clone(), needs_trust()]
    );
    assert_eq!(
        plan(&applied_host(&agent), applied(&agent)),
        vec![model, bearer]
    );
}

#[test]
fn reports_in_the_order_of_section_7_8_s_rows() {
    let agent = example();
    let fs = MemoryFs::new();
    fs.set(
        &at(A, "mcp.json"),
        r#"{ "mcpServers": { "github": {}, "jira": {} } }"#,
    );
    fs.set(
        &at(A, "settings.json"),
        r#"{ "extensions": ["-builtin:mcp"], "packages": ["pi-mcp-adapter"], "defaultProjectTrust": "never" }"#,
    );
    fs.set(&at(A, "AGENTS.md"), "Answer in French.\n");
    fs.set(&at(W, "CLAUDE.md"), "Use tabs.\n");
    fs.set("/home/me/agents/AGENTS.md", "Agents here review code.\n");
    fs.set(&at(W, ".agents/skills/lint/SKILL.md"), SKILL_MD);
    assert_eq!(
        inspect(&fs, &agent, first()),
        vec![
            defined_twice("github"),
            mcp_off(),
            never_trusts(),
            needs_trust(),
            user_tools("jira"),
            extensions("pi-mcp-adapter"),
            user_instructions(
                "~/.pi/agent/AGENTS.md adds instructions to every agent on this machine"
            ),
            workspace_adds("CLAUDE.md"),
            parent_instructions("~/agents/AGENTS.md", "~/agents"),
            other_skills(
                ".agents/skills in reviewer's workspace adds skills escadre.yaml doesn't describe: lint"
            ),
        ]
    );
}

#[test]
fn leaves_an_agent_without_a_workspace_to_check() {
    let fs = MemoryFs::new();
    fs.set(&at(A, "AGENTS.md"), "Answer in French.\n");
    let agent = AgentSpec {
        workspace: None,
        ..example()
    };
    assert_eq!(inspect(&fs, &agent, first()), vec![]);
}
