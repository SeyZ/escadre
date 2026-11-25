//! What `import` lists for `grok-build` (M8 spec §9.9, §3.5; M7 spec §7.2 to §7.4): only the
//! `--path` directories, the workspace Escadre wrote turned back into its agent, and a fixture
//! per unsupported row with its exact label, message and fix.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use escadre_grok_build::GrokBuild;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, Diagnostic, DirEntry, Error, FileSystem, ImportedAgent, ImportedRights, ListContext,
    Provider, ProviderContext, ReadOnlyFs, Result, SkillFile, SkillSpec, Unsupported,
};

use common::*;

const ROLE: &str =
    "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nYou review pull requests.\n";
const LABEL: &str = ".grok/config.toml";
const LEAVE_OUT: &str = "leave this agent out of Escadre for now";
const CANARY: &str = "ghp_canaryAAAAAAAAAAAAAAAAAAAAAAAA";
const NOT_SHOWN: &str = "(it looks like it holds a secret, so it isn't shown)";

fn list(fs: &MemoryFs, paths: &[&str]) -> Vec<ImportedAgent> {
    list_through(fs, fs, paths)
}

fn list_through(fs: &MemoryFs, through: &dyn FileSystem, paths: &[&str]) -> Vec<ImportedAgent> {
    let read_only = ReadOnlyFs::new(through, "grok-build", "listing");
    let agents = GrokBuild
        .list(&ListContext {
            host: ProviderContext {
                fs: &read_only,
                home: "/home/me".into(),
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
    assert_eq!(fs.ops(), Vec::<String>::new(), "list never writes");
    agents
}

/// A file system holding what `render` writes for `agent`.
fn applied(agent: &AgentSpec) -> MemoryFs {
    let fs = MemoryFs::new();
    for resource in GrokBuild.render(agent, &host()).unwrap() {
        fs.set(
            resource.id.strip_prefix("file:").unwrap(),
            &resource.content,
        );
    }
    fs
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

fn imported(allow: &[&str], ask: &[&str], deny: &[&str]) -> ImportedRights {
    ImportedRights {
        allow: strings(allow),
        ask: strings(ask),
        deny: strings(deny),
    }
}

fn id(label: &str) -> String {
    format!("file:{W}/{label}")
}

#[test]
fn turns_the_workspace_escadre_wrote_back_into_its_agent() {
    let found = list(&applied(&example()), &[W]);
    assert_eq!(
        found,
        [ImportedAgent {
            name: "reviewer".into(),
            identity: W.into(),
            native: "~/agents/reviewer".into(),
            name_is_native: false,
            workspace: Some(W.into()),
            model: None,
            role: "You review pull requests.\n".into(),
            skills: vec![code_review()],
            tools: vec![github(), docs()],
            rights: imported(
                &["files.read", "web.search", "github.get_pull_request"],
                &["github.add_issue_comment"],
                &["github.merge_pull_request"],
            ),
            files: vec![
                id("AGENTS.md"),
                id(".grok/config.toml"),
                id(".grok/skills/code-review/SKILL.md"),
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

#[test]
fn maps_bare_rules_and_a_server_turned_off_back_to_rights() {
    let agent = with_tools(
        agent(
            &["shell", "files.write", "web.search", "docs.*"],
            &[],
            &["github.*"],
        ),
        vec![github(), docs()],
    );
    let found = list(&applied(&agent), &[W]).remove(0);
    assert_eq!(
        found.rights,
        imported(
            &["shell", "files.read", "files.write", "web.search", "docs.*"],
            &[],
            &["github.*"],
        ),
        "files.read and web.search are always allowed, built-ins come first"
    );
    assert_eq!(
        found.tools,
        [
            stdio(
                "github",
                "npx",
                &["-y", "@modelcontextprotocol/server-github"],
                &[]
            ),
            docs(),
        ],
        "a server turned off is written without its env"
    );
    assert_eq!(found.unsupported, []);
}

#[test]
fn asks_for_the_deny_rule_and_no_env_of_a_server_turned_off() {
    let found = listed("[mcp_servers.github]\ncommand = \"npx\"\nenabled = false\n");
    assert_eq!(
        found.rights,
        imported(&["files.read", "web.search"], &[], &["github.*"]),
        "a server turned off is a denied tool"
    );
    assert_eq!(
        found.unsupported,
        [row(
            "turns server github off without denying MCPTool(github__*), and Escadre writes both",
            "add \"MCPTool(github__*)\" to deny, then rerun escadre import"
        )]
    );
    let off = |values: &str| {
        format!(
            "[permission]\ndeny = [\"MCPTool(github__*)\", \"MCPTool(docs__*)\"]\n\n[mcp_servers.github]\ncommand = \"npx\"\n{values}enabled = false\n\n[mcp_servers.docs]\nurl = \"https://mcp.example.com/mcp\"\nheaders = {{ X-Trace = \"${{TRACE_ID}}\" }}\nenabled = false\n"
        )
    };
    assert_eq!(
        rows(&off("env = { LOG_LEVEL = \"debug\" }\n")),
        [
            row(
                "turns server github off but still sets its env, which Escadre leaves out",
                "remove its env, then rerun escadre import"
            ),
            row(
                "turns server docs off but still sets its headers, which Escadre leaves out",
                "remove its headers, then rerun escadre import"
            ),
        ]
    );
}

#[test]
fn asks_to_turn_off_a_server_denied_whole() {
    let found = listed(
        "[permission]\ndeny = [\"MCPTool(github__*)\"]\n\n[mcp_servers.github]\ncommand = \"npx\"\n",
    );
    assert_eq!(
        found.unsupported,
        [row(
            "denies MCPTool(github__*) but leaves server github on, and Escadre turns it off",
            "add enabled = false to [mcp_servers.github], then rerun escadre import"
        )],
        "never a bare differs (DECISIONS 120 b)"
    );
    assert_eq!(
        found.rights,
        imported(&["files.read", "web.search"], &[], &["github.*"])
    );
}

#[test]
fn lists_only_the_directories_it_is_given() {
    let fs = applied(&agent(&["files.read", "web.search"], &[], &[]));
    fs.set("/home/me/agents/other/README.md", "Notes.\n");
    fs.set(
        "/home/me/agents/My Helper/.grok/config.toml",
        "[permission]\nallow = [\"Bash\"]\n",
    );
    fs.set("/srv/2nd/AGENTS.md", ROLE);
    fs.set("/home/me/AGENTS.md", ROLE);
    fs.set(
        "/home/me/.grok/config.toml",
        "[permission]\nallow = [\"Bash\"]\n",
    );
    assert_eq!(list(&fs, &[]), [], "grok-build keeps no list of workspaces");
    let found = list(
        &fs,
        &[
            W,
            "/home/me/agents/reviewer/",
            "/home/me/agents/other",
            "agents/reviewer",
            "/home/me",
            "/home/me/",
            "/home/me/agents/My Helper",
            "/srv/2nd",
        ],
    );
    let names: Vec<(&str, &str, &str)> = found
        .iter()
        .map(|a| (a.name.as_str(), a.identity.as_str(), a.native.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ("reviewer", W, "~/agents/reviewer"),
            (
                "my-helper",
                "/home/me/agents/My Helper",
                "~/agents/My Helper"
            ),
            ("agent-2nd", "/srv/2nd", "/srv/2nd"),
        ],
        "each directory once, in --path order; relative ones, the home (whose .grok is Grok Build's own) and directories without AGENTS.md or .grok/config.toml skipped"
    );
    assert_eq!(
        found[0].rights,
        imported(&["files.read", "web.search"], &[], &[])
    );
    assert_eq!(found[0].files, [id("AGENTS.md")]);
    assert_eq!(
        found[1].files,
        ["file:/home/me/agents/My Helper/.grok/config.toml"]
    );
    assert_eq!(
        found[1].rights,
        imported(&["shell", "files.read", "web.search"], &[], &[])
    );
}

#[test]
fn blocks_a_workspace_without_agents_md() {
    let fs = applied(&example());
    fs.delete(&format!("{W}/AGENTS.md"));
    let found = list(&fs, &[W]).remove(0);
    assert_eq!(
        found.unsupported,
        [
            Unsupported::new("AGENTS.md", "is missing, and Escadre writes the role there")
                .with_fix("create it with the agent's instructions")
        ]
    );
    assert_eq!(found.role, "");
    assert!(!found.files.contains(&id("AGENTS.md")));
}

#[test]
fn checks_agents_md_by_its_exact_name() {
    let fs = MemoryFs::case_insensitive();
    fs.set(&format!("{W}/Agents.md"), ROLE);
    fs.set(
        &format!("{W}/.grok/config.toml"),
        &config(&example()).unwrap(),
    );
    fs.set("/home/me/agents/helper/Agents.md", ROLE);
    let found = list(&fs, &[W, "/home/me/agents/helper"]);
    assert_eq!(found.len(), 1, "Agents.md alone doesn't make a candidate");
    assert_eq!(
        found[0].unsupported,
        [
            Unsupported::new("AGENTS.md", "is missing, and Escadre writes the role there")
                .with_fix("create it with the agent's instructions")
        ]
    );
}

/// Reads fail for `failing`: `list_dir` on a directory, `read` and `exists` on a file.
struct Failing<'a> {
    fs: &'a MemoryFs,
    failing: Vec<String>,
}

impl Failing<'_> {
    fn fails(&self, path: &str) -> Result<()> {
        match self.failing.iter().any(|p| p == path) {
            true => Err(Error::Message(format!(
                "can't read {path}: permission denied"
            ))),
            false => Ok(()),
        }
    }
}

impl FileSystem for Failing<'_> {
    fn read(&self, path: &str) -> Result<Option<String>> {
        self.fails(path)?;
        self.fs.read(path)
    }
    fn write(&self, path: &str, content: &str) -> Result<()> {
        self.fs.write(path, content)
    }
    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> Result<()> {
        self.fs.remove(path, prune_up_to)
    }
    fn exists(&self, path: &str) -> Result<bool> {
        self.fails(path)?;
        self.fs.exists(path)
    }
    fn list_dir(&self, path: &str) -> Result<Option<Vec<String>>> {
        self.fails(path)?;
        self.fs.list_dir(path)
    }
    fn entries(&self, path: &str) -> Result<Option<Vec<DirEntry>>> {
        self.fails(path)?;
        self.fs.entries(path)
    }
}

#[test]
fn blocks_only_the_workspace_whose_files_it_cant_read() {
    let fs = MemoryFs::new();
    fs.set(&format!("{W}/AGENTS.md"), ROLE);
    fs.set(&format!("{W}/.grok/config.toml"), "");
    let other = "/home/me/agents/triage";
    fs.set(&format!("{other}/AGENTS.md"), "Triage.\n");
    let unreadable = |label: &str| {
        Unsupported::new(label, "can't be read")
            .with_fix(format!("make {label} a readable file, or remove it"))
    };
    let failing = Failing {
        fs: &fs,
        failing: vec![format!("{W}/AGENTS.md"), format!("{W}/.grok/config.toml")],
    };
    let agents = list_through(&fs, &failing, &[W, other]);
    assert_eq!(agents.len(), 2, "{agents:?}");
    assert_eq!(
        agents[0].unsupported,
        [unreadable("AGENTS.md"), unreadable(".grok/config.toml")]
    );
    assert_eq!(agents[0].files, [id("AGENTS.md"), id(".grok/config.toml")]);
    assert_eq!(agents[1].name, "triage");
    assert_eq!(agents[1].unsupported, []);

    // A workspace whose files can't be checked may hold them: its reads say what they found.
    let fs = MemoryFs::new();
    fs.set(&format!("{W}/AGENTS.md"), ROLE);
    let failing = Failing {
        fs: &fs,
        failing: vec![W.to_string(), format!("{W}/.grok/config.toml")],
    };
    let agents = list_through(&fs, &failing, &[W]);
    assert_eq!(agents.len(), 1, "{agents:?}");
    assert_eq!(
        agents[0].unsupported,
        [unreadable("AGENTS.md"), unreadable(".grok/config.toml")]
    );
    assert_eq!(agents[0].files, [id("AGENTS.md"), id(".grok/config.toml")]);
}

/// The unsupported rows for `W` holding `AGENTS.md` and `config` as `.grok/config.toml`.
fn rows(config: &str) -> Vec<Unsupported> {
    listed(config).unsupported
}

fn listed(config: &str) -> ImportedAgent {
    let fs = MemoryFs::new();
    fs.set(&format!("{W}/AGENTS.md"), ROLE);
    fs.set(&format!("{W}/.grok/config.toml"), config);
    list(&fs, &[W]).remove(0)
}

fn row(message: &str, fix: &str) -> Unsupported {
    Unsupported::new(LABEL, message).with_fix(fix)
}

#[test]
fn blocks_a_config_that_is_not_valid_toml() {
    assert_eq!(
        rows("[permission]\nallow = []\nask = = []\n"),
        [row(
            "isn't valid TOML (line 3, column 7)",
            "fix it, then rerun escadre import"
        )]
    );
    assert_eq!(
        rows(&format!("[permission]\nallow = [\"{CANARY}\"\n")),
        [row(
            "isn't valid TOML (line 2, column 46)",
            "fix it, then rerun escadre import"
        )],
        "never the parser's message, which quotes the text"
    );
}

#[test]
fn blocks_structured_permission_rules() {
    let structured = || {
        row(
            "uses permission.rules, and Escadre writes allow, ask and deny lists",
            "rewrite them as allow, ask and deny, then rerun escadre import",
        )
    };
    assert_eq!(
        rows(
            "[permission]\nallow = [\"Bash\"]\nrules = [{ action = \"allow\", tool = \"bash\", pattern = \"git *\" }]\n"
        ),
        [structured()]
    );
    assert_eq!(
        rows("[[permission.rules]]\naction = \"deny\"\ntool = \"read\"\n"),
        [structured()]
    );
}

#[test]
fn leaves_out_an_agent_whose_ask_or_deny_rules_escadre_cant_write() {
    let config = "[permission]\nask = [\"Bash\", \"MCPTool(github__add_issue_comment)\", \"Edit(src/**)\"]\ndeny = [\"Bash(rm -rf *)\", \"Read\", \"MCPTool(github__get_*)\", \"MCPTool\", \"MCPTool(github__merge_pull_request)\"]\n\n[mcp_servers.github]\ncommand = \"npx\"\n";
    assert_eq!(
        rows(config),
        [
            row(
                "asks before Bash, which Escadre can't write on grok-build",
                LEAVE_OUT
            ),
            row(
                "asks before Edit(src/**), which Escadre can't write on grok-build",
                LEAVE_OUT
            ),
            row(
                "denies Bash(rm -rf *), which Escadre can't write on grok-build",
                LEAVE_OUT
            ),
            row(
                "denies Read, which Escadre can't write on grok-build",
                LEAVE_OUT
            ),
            row(
                "denies MCPTool(github__get_*), which Escadre can't write on grok-build",
                LEAVE_OUT
            ),
            row(
                "denies MCPTool, which Escadre can't write on grok-build",
                LEAVE_OUT
            ),
        ],
        "removing them would let the agent do more"
    );
    assert_eq!(
        listed(config).rights,
        imported(
            &["files.read", "web.search"],
            &["github.add_issue_comment"],
            &["github.merge_pull_request"],
        )
    );
}

#[test]
fn asks_to_remove_allow_rules_escadre_cant_express() {
    let config = "[permission]\nallow = [\"Bash(git *)\", \"Bash\", \"Read(src/**)\", \"WebSearch\", \"MCPTool(*)\", \"MCPTool\", \"MCPTool(github__*)\"]\n\n[mcp_servers.github]\ncommand = \"npx\"\n";
    let fix = "remove it, then rerun escadre import";
    assert_eq!(
        rows(config),
        [
            row("has a rule Escadre can't express: Bash(git *)", fix),
            row("has a rule Escadre can't express: Read(src/**)", fix),
            row("has a rule Escadre can't express: WebSearch", fix),
            row("has a rule Escadre can't express: MCPTool(*)", fix),
            row("has a rule Escadre can't express: MCPTool", fix),
        ]
    );
    assert_eq!(
        listed(config).rights,
        imported(&["shell", "files.read", "web.search", "github.*"], &[], &[])
    );
}

#[test]
fn never_quotes_or_imports_a_rule_that_looks_like_a_secret() {
    let config = format!(
        "[permission]\nallow = [\"MCPTool(github__{CANARY})\", \"Bash(x-{CANARY})\", \"MCPTool(github__get_pull_request)\"]\nask = [\"Edit({CANARY})\"]\ndeny = [\"MCPTool(github__{CANARY})\"]\n{CANARY} = 1\n\n[mcp_servers.github]\ncommand = \"npx\"\n"
    );
    let found = listed(&config);
    assert_eq!(
        found.unsupported,
        [
            row(
                "has a rule that looks like it holds a secret, so it isn't shown",
                "if it holds a secret, remove it from the tool's settings and add it to escadre.yaml as a variable; otherwise leave this agent out of Escadre for now"
            ),
            row(
                &format!("holds settings Escadre doesn't manage {NOT_SHOWN}"),
                LEAVE_OUT
            ),
        ],
        "one row for every such rule, and the key's name left out"
    );
    assert_eq!(
        found.rights,
        imported(
            &["files.read", "web.search", "github.get_pull_request"],
            &[],
            &[]
        ),
        "never a right"
    );
    let all = format!("{found:?}");
    assert!(!all.contains("canary"), "{all}");
}

#[test]
fn refuses_rules_for_a_server_the_file_doesnt_define() {
    let found = listed(
        "[permission]\nallow = [\"MCPTool(jira__get_issue)\", \"MCPTool(github__*)\"]\nask = [\"MCPTool(jira__add_comment)\"]\ndeny = [\"MCPTool(jira__*)\"]\n\n[mcp_servers.github]\ncommand = \"npx\"\n",
    );
    assert_eq!(
        found.unsupported,
        [
            row(
                "allows MCPTool(jira__get_issue), but has no server jira",
                "remove it, then rerun escadre import"
            ),
            row(
                "asks before MCPTool(jira__add_comment), but has no server jira",
                LEAVE_OUT
            ),
            row("denies MCPTool(jira__*), but has no server jira", LEAVE_OUT),
        ],
        "another config may define jira, so dropping an ask or a deny would let the agent do more"
    );
    assert_eq!(
        found.rights,
        imported(&["files.read", "web.search", "github.*"], &[], &[])
    );
}

#[test]
fn asks_to_remove_settings_escadre_does_not_manage() {
    let remove = "remove them, then rerun escadre import";
    assert_eq!(
        rows("[mcp]\nmax_output_bytes = 1000\n"),
        [row("holds settings Escadre doesn't manage: mcp", remove)]
    );
    assert_eq!(
        rows(
            "[mcp_servers.github]\ncommand = \"npx\"\ncwd = \"/tmp\"\nenabled = true\nstartup_timeout_sec = 30\n"
        ),
        [row(
            "holds settings Escadre doesn't manage: mcp_servers.github.cwd, mcp_servers.github.enabled, mcp_servers.github.startup_timeout_sec",
            remove
        )]
    );
}

#[test]
fn leaves_out_an_agent_whose_other_settings_can_restrict_it() {
    for (config, keys) in [
        (
            "[mcp_servers.github]\ncommand = \"npx\"\ndisabled_tools = [\"merge_pull_request\"]\n",
            "mcp_servers.github.disabled_tools",
        ),
        (
            "[permission]\npermission_mode = \"plan\"\n",
            "permission.permission_mode",
        ),
        (
            "[permission]\ndeny = \"MCPTool(github__*)\"\n",
            "permission.deny",
        ),
        (
            "[plugins]\nlint = true\n\n[mcp_servers.jira]\nenabled = false\n",
            "plugins, mcp_servers.jira",
        ),
        // DECISIONS 123: a project plugin switch that turns something off may override your
        // user config, so removing it could let the agent do more.
        ("[plugins]\nlint = false\n", "plugins"),
        ("[plugins.lint]\nenabled = false\n", "plugins"),
        ("plugins = { lint = true, audit = false }\n", "plugins"),
        ("[plugins]\ndisabled = [\"lint\"]\n", "plugins"),
        ("[plugins.lint]\ndisabled = true\n", "plugins"),
        ("[plugins.lint]\nenabled = \"false\"\n", "plugins"),
        ("plugins = [\"lint\"]\n", "plugins"),
        // DECISIONS 128: Grok's `plugins` schema isn't verified, so any project `plugins`
        // table restricts, even one that only reads as enables.
        ("[plugins]\ndisabled = true\n", "plugins"),
        ("[plugins]\nlint = true\n", "plugins"),
        (
            "[plugins.lint]\nenabled = true\n\n[plugins.audit]\nenabled = true\n",
            "plugins",
        ),
        (
            "[plugins]\nlint = true\n\n[mcp]\nmax_output_bytes = 1000\n",
            "plugins, mcp",
        ),
        ("[plugins]\n", "plugins"),
    ] {
        assert_eq!(
            rows(config),
            [row(
                &format!("holds settings Escadre doesn't manage: {keys}"),
                LEAVE_OUT
            )],
            "{config}"
        );
    }
}

#[test]
fn never_imports_a_server_whose_name_escadre_cant_use() {
    let found = listed(
        "[mcp_servers.My_Server]\ncommand = \"x\"\n\n[mcp_servers.My_Off]\nenabled = false\n\n[mcp_servers.shell]\ncommand = \"x\"\n\n[mcp_servers.sk-canaryaaaaaaaaaaaaaaaaaaaaaaaa]\ncommand = \"x\"\n\n[mcp_servers.github]\ncommand = \"npx\"\n",
    );
    let fix = "rename it with lowercase letters, digits and dashes (not shell, files or web)";
    assert_eq!(
        found.unsupported,
        [
            row("has a server name Escadre can't use: \"My_Server\"", fix),
            row("has a server name Escadre can't use: \"My_Off\"", LEAVE_OUT),
            row("has a server name Escadre can't use: \"shell\"", fix),
            row(
                &format!("has a server name Escadre can't use {NOT_SHOWN}"),
                fix
            ),
        ]
    );
    assert_eq!(found.tools, [stdio("github", "npx", &[], &[])]);
    let all = format!("{found:?}");
    assert!(!all.contains("canary"), "{all}");
}

#[test]
fn blocks_a_variable_default() {
    assert_eq!(
        rows(
            "[mcp_servers.api]\nurl = \"${API_URL:-https://api.example.com}\"\nheaders = { X-Key = \"${API_KEY:-none}\" }\n"
        ),
        [row(
            "server api uses a default Escadre can't express: ${API_URL:-…}",
            "drop the :- part"
        )],
        "a default is often a literal token, so it never prints (R27)"
    );
    let found = listed(&format!(
        "[mcp_servers.api]\ncommand = \"npx\"\nenv = {{ A = \"${{{CANARY}:-x}}\", API_KEY = \"${{API_KEY:-none}}\" }}\n"
    ));
    assert_eq!(
        found.unsupported,
        [row(
            "server api uses a default Escadre can't express: ${…:-…}",
            "drop the :- part"
        )]
    );
    assert_eq!(found.tools, [], "a server with a row is never a tool");
}

#[test]
fn blocks_a_literal_secret_until_it_reads_a_variable() {
    let found = listed(
        "[mcp_servers.github]\ncommand = \"/opt/homebrew/bin/npx\"\nenv = { GITHUB_PERSONAL_ACCESS_TOKEN = \"ghp-literal\", LOG_LEVEL = \"debug\" }\n",
    );
    assert_eq!(
        found.unsupported,
        [row(
            "mcp_servers.github keeps a secret in the file: env GITHUB_PERSONAL_ACCESS_TOKEN",
            "replace it with \"${GITHUB_PERSONAL_ACCESS_TOKEN}\", then export that variable where you run grok"
        )]
    );
    assert_eq!(
        (found.tools, found.warnings),
        (vec![], vec![]),
        "a server with a row is never a tool, so nothing warns about its values (DECISIONS 120 c)"
    );

    let found = listed(
        "[mcp_servers.github]\ncommand = \"/opt/homebrew/bin/npx\"\nenv = { LOG_LEVEL = \"debug\" }\n",
    );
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

    let found = listed(
        "[mcp_servers.github]\ncommand = \"npx\"\nenv = { GITHUB_PERSONAL_ACCESS_TOKEN = \"${GITHUB_PERSONAL_ACCESS_TOKEN}\" }\n",
    );
    assert_eq!(found.unsupported, []);
    assert_eq!(
        found.tools,
        [stdio(
            "github",
            "npx",
            &[],
            &[(
                "GITHUB_PERSONAL_ACCESS_TOKEN",
                "${GITHUB_PERSONAL_ACCESS_TOKEN}"
            )]
        )],
        "Grok Build expands the variable, so the tool keeps it"
    );
    assert_eq!(
        (found.secrets, found.vars, found.warnings),
        (vec![], BTreeMap::new(), vec![]),
        "grok-build never writes values, so nothing moves to vars"
    );
}

#[test]
fn blocks_literal_headers_and_url_credentials() {
    assert_eq!(
        rows(
            "[mcp_servers.docs]\nurl = \"https://user:pw@mcp.example.com/mcp\"\nheaders = { Authorization = \"Bearer abc123\", X-Team = \"core\", X-Trace = \"${TRACE_ID}\" }\n"
        ),
        [
            row(
                "mcp_servers.docs has a credential in its url",
                "replace it with ${DOCS_TOKEN}, then export that variable where you run grok"
            ),
            row(
                "mcp_servers.docs keeps a secret in the file: headers Authorization",
                "replace it with \"Bearer ${DOCS_TOKEN}\", then export that variable where you run grok"
            ),
            row(
                "mcp_servers.docs keeps a secret in the file: headers X-Team",
                "replace it with \"${DOCS_X_TEAM}\", then export that variable where you run grok"
            ),
        ]
    );
    let found = listed("[mcp_servers.docs]\nurl = \"https://mcp.example.com/mcp?team=core\"\n");
    assert_eq!(found.unsupported, []);
    assert_eq!(
        found.warnings,
        [Diagnostic::warning(
            "import/literal-value",
            "tools.docs.url stays as text in escadre.yaml"
        )
        .with_fix("make it a variable if it's a secret")]
    );
}

#[test]
fn judges_a_command_and_args_percent_decoded() {
    // DECISIONS 127 (b): `%2F` is a `/`, so the token after it starts a word.
    let found = listed(&format!(
        "[mcp_servers.api]\ncommand = \"/opt/x%2F{CANARY}\"\nargs = [\"x%3A{CANARY}\"]\n"
    ));
    let pass = "pass it through an environment variable, then rerun escadre import";
    assert_eq!(
        found.unsupported,
        [
            row(
                "mcp_servers.api has a command that looks like it holds a secret, so it isn't shown",
                pass
            ),
            row(
                "mcp_servers.api keeps a secret in its args: an argument",
                pass
            ),
        ]
    );
    let all = format!("{found:?}");
    assert!(!all.contains("canary"), "{all}");
}

#[test]
fn never_quotes_or_imports_a_value_that_looks_like_a_secret() {
    let found = listed(&format!(
        "[mcp_servers.github]\ncommand = \"npx\"\nargs = [\"--token\", \"{CANARY}\"]\n\n[mcp_servers.api]\ncommand = \"run-{CANARY}\"\nargs = [\"x-{CANARY}\"]\nenv = {{ MODE = \"{CANARY}\", {CANARY} = \"x\", NOTE = \"${{A}}{CANARY}\", REF = \"${{AKIAIOSFODNN7EXAMPLE}}\" }}\n\n[mcp_servers.docs]\nurl = \"https://mcp.example.com/{CANARY}/mcp\"\nheaders = {{ X-{CANARY} = \"a\", X-Note = \"${{NOTE}}\", X-Ref = \"${{AKIAIOSFODNN7EXAMPLE}}\" }}\n"
    ));
    let pass = "pass it through an environment variable, then rerun escadre import";
    let export = |reference: &str| {
        format!("replace it with {reference}, then export that variable where you run grok")
    };
    assert_eq!(
        found.unsupported,
        [
            row(
                "mcp_servers.github keeps a secret in its args: --token",
                pass
            ),
            row(
                "mcp_servers.api has a command that looks like it holds a secret, so it isn't shown",
                pass
            ),
            row(
                "mcp_servers.api keeps a secret in its args: an argument",
                pass
            ),
            row(
                "mcp_servers.api keeps a secret in the file: env MODE",
                &export("\"${MODE}\"")
            ),
            row(
                "mcp_servers.api has an env key that looks like it holds a secret, so it isn't shown",
                "rename it, then rerun escadre import"
            ),
            row(
                "mcp_servers.api keeps a secret in the file: env NOTE",
                &export("\"${NOTE}\"")
            ),
            row(
                "mcp_servers.api keeps a secret in the file: env REF",
                &export("\"${REF}\"")
            ),
            row(
                "mcp_servers.docs has a credential in its url",
                &export("${DOCS_TOKEN}")
            ),
            row(
                "mcp_servers.docs has a header name that looks like it holds a secret, so it isn't shown",
                "rename it, then rerun escadre import"
            ),
            row(
                "mcp_servers.docs keeps a secret in the file: headers X-Ref",
                &export("\"${DOCS_X_REF}\"")
            ),
        ]
    );
    assert_eq!(found.tools, [], "a server with a row is never a tool");
    let all = format!("{found:?}");
    assert!(!all.contains("canary") && !all.contains("AKIA"), "{all}");
}

#[test]
fn blocks_a_skill_folder_without_skill_md() {
    let fs = applied(&agent(&["files.read", "web.search"], &[], &[]));
    fs.set(&format!("{W}/.grok/skills/notes/README.md"), "Notes.\n");
    let found = list(&fs, &[W]).remove(0);
    assert_eq!(
        found.unsupported,
        [Unsupported::new(".grok/skills/notes", "has no SKILL.md")
            .with_fix("add one, or remove the folder")]
    );
    assert_eq!(
        found.files,
        [id("AGENTS.md"), id(".grok/skills/notes/README.md")],
        "its files still belong to the agent"
    );
}

#[test]
fn reads_every_file_of_a_skill() {
    let skill = SkillSpec {
        name: "code-review".into(),
        files: vec![
            SkillFile {
                path: "SKILL.md".into(),
                content: SKILL_MD.into(),
            },
            SkillFile {
                path: "scripts/check.sh".into(),
                content: "#!/bin/sh\n".into(),
            },
        ],
    };
    let mut agent = agent(&["files.read", "web.search"], &[], &[]);
    agent.skills = vec![skill.clone()];
    let found = list(&applied(&agent), &[W]).remove(0);
    assert_eq!(found.skills, [skill]);
    assert_eq!(
        found.files,
        [
            id("AGENTS.md"),
            id(".grok/skills/code-review/SKILL.md"),
            id(".grok/skills/code-review/scripts/check.sh"),
        ]
    );
}

#[test]
fn reports_rows_in_the_order_of_the_table() {
    let fs = MemoryFs::new();
    fs.set(
        &format!("{W}/.grok/config.toml"),
        "[mcp]\nmax_output_bytes = 1\n\n[permission]\nallow = [\"Read(src/**)\"]\ndeny = [\"Bash(rm -rf *)\"]\nrules = []\n\n[mcp_servers.github]\ncommand = \"npx\"\nenv = { GITHUB_TOKEN = \"ghp-literal\", URL = \"${GITHUB_URL:-https://github.com}\" }\n",
    );
    fs.set(&format!("{W}/.grok/skills/notes/README.md"), "Notes.\n");
    let labels: Vec<String> = list(&fs, &[W])
        .remove(0)
        .unsupported
        .into_iter()
        .map(|row| format!("{} {}", row.label, row.message))
        .collect();
    assert_eq!(
        labels,
        [
            "AGENTS.md is missing, and Escadre writes the role there",
            ".grok/config.toml uses permission.rules, and Escadre writes allow, ask and deny lists",
            ".grok/config.toml denies Bash(rm -rf *), which Escadre can't write on grok-build",
            ".grok/config.toml has a rule Escadre can't express: Read(src/**)",
            ".grok/config.toml holds settings Escadre doesn't manage: mcp",
            ".grok/config.toml server github uses a default Escadre can't express: ${GITHUB_URL:-…}",
            ".grok/config.toml mcp_servers.github keeps a secret in the file: env GITHUB_TOKEN",
            ".grok/skills/notes has no SKILL.md",
        ]
    );
}
