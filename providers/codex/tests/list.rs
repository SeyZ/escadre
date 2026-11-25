//! What `import` lists for `codex` (M7 spec §7.3, DECISIONS 73 R2): candidates from the trust
//! tables of `~/.codex/config.toml` and `--path`, names from the folder, and a fixture per row.

use std::collections::{BTreeMap, BTreeSet};

use escadre_codex::Codex;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, BuiltinRight, Diagnostic, DirEntry, Error, FileSystem, ImportedAgent,
    ImportedRights, ListContext, Provider, ProviderContext, ReadOnlyFs, Result, Right, Rights,
    ToolSpec, Unsupported,
};
use indexmap::IndexMap;

const HOME: &str = "/home/me";
const W: &str = "/home/me/agents/helper";
const C: &str = "/home/me/.codex/config.toml";
const HEADER: &str = "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\n";
const BASE: &str = "approval_policy = \"on-request\"\napprovals_reviewer = \"user\"\nsandbox_mode = \"read-only\"\nweb_search = \"disabled\"\n";
const TRUST: &str = "[projects.\"/home/me/agents/helper\"]\ntrust_level = \"trusted\"\n";

fn context<'a>(fs: &'a dyn FileSystem, paths: &[&str]) -> ListContext<'a> {
    ListContext {
        host: ProviderContext {
            fs,
            home: HOME.into(),
            env: BTreeMap::new(),
            env_present: BTreeSet::new(),
            http: None,
            account: None,
            system_root: "/".into(),
            state: None,
        },
        paths: paths.iter().map(|p| p.to_string()).collect(),
    }
}

fn list_on(fs: &dyn FileSystem, paths: &[&str]) -> Vec<ImportedAgent> {
    let read_only = ReadOnlyFs::new(fs, "codex", "listing");
    Codex.list(&context(&read_only, paths)).unwrap()
}

fn list(fs: &MemoryFs) -> Vec<ImportedAgent> {
    let agents = list_on(fs, &[]);
    assert!(fs.ops().is_empty(), "list never writes");
    agents
}

/// `C` trusting `W` with the table Codex itself writes, and `W` holding `config` and a role.
fn trusted(config: &str) -> MemoryFs {
    let fs = MemoryFs::new();
    fs.set(C, &format!("model = \"o3\"\n\n{TRUST}"));
    fs.set(&format!("{W}/AGENTS.md"), &format!("{HEADER}Help.\n"));
    fs.set(&format!("{W}/.codex/config.toml"), config);
    fs
}

fn trust_id() -> String {
    format!("file:{C}#projects:{W}")
}

#[test]
fn turns_a_trusted_workspace_into_its_agent() {
    let fs = trusted(&format!(
        "# Managed by Escadre. Edit escadre.yaml instead.\n\nmodel = \"gpt-5.5\"\n{BASE}\n[mcp_servers.github]\ncommand = \"npx\"\nenv = {{ LOG_LEVEL = \"debug\" }}\nenv_vars = [\"GITHUB_TOKEN\"]\ndefault_tools_approval_mode = \"prompt\"\n\n[mcp_servers.github.tools.get_pull_request]\napproval_mode = \"approve\"\n\n[mcp_servers.docs]\nurl = \"https://mcp.example.com/mcp\"\nbearer_token_env_var = \"DOCS_TOKEN\"\nenabled = false\n"
    ));
    let agent = list(&fs).remove(0);
    assert_eq!(
        (
            agent.name.as_str(),
            agent.name_is_native,
            agent.native.as_str(),
            agent.identity.as_str(),
            agent.workspace.as_deref(),
        ),
        ("helper", false, "~/agents/helper", W, Some(W))
    );
    assert_eq!(agent.unsupported, []);
    assert_eq!(agent.role, "Help.\n");
    assert_eq!(agent.model.as_deref(), Some("gpt-5.5"));
    assert_eq!(
        agent.rights,
        ImportedRights {
            allow: vec!["shell".into(), "github.get_pull_request".into()],
            ask: vec!["files.write".into(), "web.fetch".into(), "github.*".into()],
            deny: vec!["web.search".into(), "docs.*".into()],
        }
    );
    assert_eq!(
        agent.tools,
        [
            ToolSpec::Stdio {
                name: "github".into(),
                command: "npx".into(),
                args: vec![],
                env: IndexMap::from([
                    ("LOG_LEVEL".to_string(), "debug".to_string()),
                    ("GITHUB_TOKEN".to_string(), "${GITHUB_TOKEN}".to_string()),
                ]),
            },
            ToolSpec::Http {
                name: "docs".into(),
                url: "https://mcp.example.com/mcp".into(),
                headers: IndexMap::from([(
                    "Authorization".to_string(),
                    "Bearer ${DOCS_TOKEN}".to_string()
                )]),
            },
        ]
    );
    assert_eq!(
        agent.files,
        [
            format!("file:{W}/AGENTS.md"),
            format!("file:{W}/.codex/config.toml"),
            trust_id(),
        ]
    );
    assert_eq!(
        agent.warnings,
        [Diagnostic::warning(
            "import/literal-value",
            "tools.github.env.LOG_LEVEL stays as text in escadre.yaml"
        )
        .with_fix("make it a variable if it's a secret")]
    );
}

/// `"never"` denies what it can't ask about (M3 §3), and needs no `approvals_reviewer`.
#[test]
fn denies_what_never_cant_ask_about() {
    let agent = list(&trusted(
        "approval_policy = \"never\"\nsandbox_mode = \"read-only\"\nweb_search = \"disabled\"\n",
    ))
    .remove(0);
    assert_eq!(agent.unsupported, []);
    assert_eq!(
        agent.rights,
        ImportedRights {
            allow: vec!["shell".into()],
            ask: vec![],
            deny: vec![
                "files.write".into(),
                "web.fetch".into(),
                "web.search".into()
            ],
        }
    );
}

fn rows(config: &str) -> Vec<Unsupported> {
    list(&trusted(config)).remove(0).unsupported
}

fn row(message: &str, fix: &str) -> Unsupported {
    Unsupported::new(".codex/config.toml", message).with_fix(fix)
}

#[test]
fn says_why_each_workspace_cant_be_imported_as_it_is() {
    let keep_out = "leave this agent out of Escadre for now if they restrict it; otherwise remove them, then rerun escadre import";
    let server_out = "leave this agent out of Escadre for now if they restrict the server (enabled_tools does); otherwise remove them, then rerun escadre import";
    let prompt = "default_tools_approval_mode = \"prompt\"\n";
    let cases: Vec<(String, Vec<Unsupported>)> = vec![
        (
            "model = [1,".into(),
            vec![row(
                "isn't valid TOML (line 1, column 12)",
                "fix it, then rerun escadre import",
            )],
        ),
        (
            format!("{BASE}model_reasoning_effort = \"high\"\n[profiles.fast]\nmodel = \"o3\"\n"),
            vec![row(
                "holds settings Escadre doesn't manage: model_reasoning_effort, profiles",
                keep_out,
            )],
        ),
        (
            BASE.replace("\"on-request\"", "\"untrusted\""),
            vec![row(
                "sets approval_policy to \"untrusted\", which Escadre can't write",
                "leave this agent out of Escadre for now",
            )],
        ),
        (
            BASE.replace("\"read-only\"", "\"danger-full-access\""),
            vec![row(
                "sets sandbox_mode to \"danger-full-access\", which Escadre can't write",
                "leave this agent out of Escadre for now",
            )],
        ),
        (
            BASE.replace("\"disabled\"", "\"cached\""),
            vec![row(
                "sets web_search to \"cached\", which Escadre can't write",
                "use \"live\" or \"disabled\"",
            )],
        ),
        (
            BASE.replace("web_search = \"disabled\"\n", ""),
            vec![row(
                "has no web_search, and Escadre always writes it",
                "add web_search = \"disabled\"",
            )],
        ),
        (
            BASE.replace("approvals_reviewer = \"user\"\n", ""),
            vec![row(
                "has no approvals_reviewer, and Escadre always writes it",
                "add approvals_reviewer = \"user\"",
            )],
        ),
        (
            // R19: never `true`, which would let the agent reach the network.
            BASE.replace("\"read-only\"", "\"workspace-write\""),
            vec![row(
                "has no sandbox_workspace_write.network_access, and Escadre always writes it under workspace-write",
                "add network_access = false under [sandbox_workspace_write]",
            )],
        ),
        (
            format!("{BASE}[features]\nshell_tool = true\n"),
            vec![row(
                "sets features.shell_tool to true, which Escadre can't write",
                "remove it, then rerun escadre import",
            )],
        ),
        (
            format!("{BASE}[mcp_servers.github]\ncommand = \"npx\"\nstartup_timeout_sec = 10\n"),
            vec![row(
                "mcp_servers.github uses settings Escadre doesn't manage: startup_timeout_sec",
                server_out,
            )],
        ),
        (
            format!("{BASE}[mcp_servers.github]\ncommand = \"npx\"\nenabled = true\n{prompt}"),
            vec![row(
                "mcp_servers.github uses settings Escadre doesn't manage: enabled",
                server_out,
            )],
        ),
        (
            format!(
                "{BASE}[mcp_servers.github]\ncommand = \"npx\"\nurl = \"https://x.example.com\"\n"
            ),
            vec![row(
                "mcp_servers.github sets both command and url",
                "keep the one the server uses, then rerun escadre import",
            )],
        ),
        (
            format!("{BASE}[mcp_servers.github]\ncommand = \"npx\"\n"),
            vec![row(
                "mcp_servers.github has no default_tools_approval_mode, and Escadre always writes it",
                "add default_tools_approval_mode = \"prompt\"",
            )],
        ),
        (
            format!("{BASE}[mcp_servers.\"My Server\"]\ncommand = \"npx\"\n{prompt}"),
            vec![row(
                "has a server name Escadre can't use: \"My Server\"",
                "rename it with lowercase letters, digits and dashes (not shell, files or web)",
            )],
        ),
        (
            format!(
                "{BASE}[mcp_servers.github]\ncommand = \"npx\"\n{prompt}\n[mcp_servers.github.tools.x]\napproval_mode = \"auto\"\n"
            ),
            vec![row(
                "mcp_servers.github.tools.x uses settings Escadre doesn't manage",
                keep_out,
            )],
        ),
        (
            format!(
                "{BASE}[mcp_servers.github]\ncommand = \"npx\"\nenv = {{ GITHUB_PERSONAL_ACCESS_TOKEN = \"ghp_x\" }}\n{prompt}"
            ),
            vec![row(
                "mcp_servers.github keeps a secret in the file: env GITHUB_PERSONAL_ACCESS_TOKEN",
                "replace it with env_vars = [\"GITHUB_PERSONAL_ACCESS_TOKEN\"], then export that variable where you run codex",
            )],
        ),
        (
            // R9: a secret in the args is refused, naming the flag only.
            format!(
                "{BASE}[mcp_servers.github]\ncommand = \"npx\"\nargs = [\"server\", \"--api-key\", \"test-abcd1234\"]\n{prompt}"
            ),
            vec![row(
                "mcp_servers.github keeps a secret in its args: --api-key",
                "pass it through an environment variable, then rerun escadre import",
            )],
        ),
        (
            format!(
                "{BASE}[mcp_servers.docs]\nurl = \"https://u:p@mcp.example.com\"\nhttp_headers = {{ Authorization = \"Bearer x\", X-Api-Key = \"y\" }}\n{prompt}"
            ),
            vec![
                row(
                    "mcp_servers.docs has a credential in its url",
                    "move it to a header read from a variable, then rerun escadre import",
                ),
                row(
                    "mcp_servers.docs keeps a secret in the file: http_headers Authorization",
                    "replace it with bearer_token_env_var = \"DOCS_TOKEN\" (env_http_headers for other headers), then export DOCS_TOKEN where you run codex",
                ),
                row(
                    "mcp_servers.docs keeps a secret in the file: http_headers X-Api-Key",
                    "replace it with env_http_headers = { X-Api-Key = \"DOCS_X_API_KEY\" }, then export DOCS_X_API_KEY where you run codex",
                ),
            ],
        ),
        (
            format!("{BASE}model = 5\n"),
            vec![row(
                "sets model to a value, which Escadre can't write",
                "write it as a string, then rerun escadre import",
            )],
        ),
        (
            format!("{BASE}[mcp_servers.x]\n{prompt}"),
            vec![row(
                "mcp_servers.x uses settings Escadre doesn't manage: the whole entry",
                server_out,
            )],
        ),
        (
            format!("{BASE}[features]\nshell_tool = \"yes\"\n"),
            vec![row(
                "sets features.shell_tool to \"yes\", which Escadre can't write",
                "leave this agent out of Escadre for now",
            )],
        ),
        (
            format!(
                "{}[sandbox_workspace_write]\nnetwork_access = 1\n",
                BASE.replace("\"read-only\"", "\"workspace-write\"")
            ),
            vec![row(
                "sets sandbox_workspace_write.network_access to a value, which Escadre can't write",
                "leave this agent out of Escadre for now",
            )],
        ),
        (
            format!("{BASE}[features]\nunified_exec = true\n"),
            vec![row(
                "holds settings Escadre doesn't manage: features",
                keep_out,
            )],
        ),
        (
            format!("{BASE}[sandbox_workspace_write]\nwritable_roots = []\n"),
            vec![row(
                "holds settings Escadre doesn't manage: sandbox_workspace_write",
                keep_out,
            )],
        ),
        (
            // DECISIONS 85: codex passes `${VAR}` on as text.
            format!(
                "{BASE}[mcp_servers.github]\ncommand = \"npx\"\nenv = {{ API_KEY = \"${{API_KEY}}\" }}\n{prompt}"
            ),
            vec![row(
                "mcp_servers.github reads ${API_KEY} as text, since codex doesn't expand it",
                "use env_vars = [\"API_KEY\"]",
            )],
        ),
        (
            format!(
                "{BASE}[mcp_servers.docs]\nurl = \"https://mcp.example.com\"\nhttp_headers = {{ Authorization = \"Bearer ${{DOCS_TOKEN}}\" }}\n{prompt}"
            ),
            vec![row(
                "mcp_servers.docs reads ${DOCS_TOKEN} as text, since codex doesn't expand it",
                "use env_http_headers or bearer_token_env_var",
            )],
        ),
        (
            // DECISIONS 85 amendment: only a plain `${NAME}` is quoted; a default or a literal
            // secret around a reference gives the `keeps a secret` row, and the scan goes on past
            // a reference that isn't plain.
            format!(
                "{BASE}[mcp_servers.github]\ncommand = \"npx\"\nenv = {{ TOKEN = \"${{TOKEN:-ghp_testtoken0123456789abcdefghijklmn}}\", LOG = \"${{1}}${{API_KEY}}\", URL = \"${{URL:-https://example.com}}\", AUTH_TOKEN = \"${{ghp_testtoken0123456789abcdefghijklmn}}\", GITHUB_TOKEN = \"ghp_testtoken0123456789abcdefghijklmn${{X}}\", DEBUG = \"sk-testtoken0123456789${{Y}}\" }}\n{prompt}"
            ),
            vec![
                row(
                    "mcp_servers.github keeps a secret in the file: env TOKEN",
                    "replace it with env_vars = [\"TOKEN\"], then export that variable where you run codex",
                ),
                row(
                    "mcp_servers.github reads ${API_KEY} as text, since codex doesn't expand it",
                    "use env_vars = [\"LOG\"] and set LOG where codex runs",
                ),
                row(
                    "mcp_servers.github keeps a secret in the file: env AUTH_TOKEN",
                    "replace it with env_vars = [\"AUTH_TOKEN\"], then export that variable where you run codex",
                ),
                row(
                    "mcp_servers.github keeps a secret in the file: env GITHUB_TOKEN",
                    "replace it with env_vars = [\"GITHUB_TOKEN\"], then export that variable where you run codex",
                ),
                row(
                    "mcp_servers.github keeps a secret in the file: env DEBUG",
                    "replace it with env_vars = [\"DEBUG\"], then export that variable where you run codex",
                ),
            ],
        ),
        (
            format!(
                "{BASE}[mcp_servers.docs]\nurl = \"https://mcp.example.com\"\nhttp_headers = {{ Authorization = \"Bearer ${{T:-sk-testtoken0123456789}}\", X-Key = \"Token ${{K}}\", X-Id = \"${{ID}}\", X-Auth = \"sk-testtoken0123456789 ${{K}}\" }}\n{prompt}"
            ),
            vec![
                row(
                    "mcp_servers.docs keeps a secret in the file: http_headers Authorization",
                    "replace it with bearer_token_env_var = \"DOCS_TOKEN\" (env_http_headers for other headers), then export DOCS_TOKEN where you run codex",
                ),
                row(
                    "mcp_servers.docs reads ${K} as text, since codex doesn't expand it",
                    "put the whole header value in a variable, then use env_http_headers",
                ),
                row(
                    "mcp_servers.docs reads ${ID} as text, since codex doesn't expand it",
                    "use env_http_headers or bearer_token_env_var",
                ),
                row(
                    "mcp_servers.docs keeps a secret in the file: http_headers X-Auth",
                    "replace it with env_http_headers = { X-Auth = \"DOCS_X_AUTH\" }, then export DOCS_X_AUTH where you run codex",
                ),
            ],
        ),
        (
            format!("{BASE}[mcp_servers.github]\ncommand = \"npx\"\n\"\" = 1\n{prompt}"),
            vec![row(
                "mcp_servers.github uses settings Escadre doesn't manage: the whole entry",
                server_out,
            )],
        ),
        (
            // A secret-shaped name is never a reference (DECISIONS 80): the value stays literal.
            format!(
                "{BASE}[mcp_servers.github]\ncommand = \"npx\"\nenv = {{ LOG = \"${{ghp_testtoken0123456789abcdefghijklmn}}\" }}\n{prompt}"
            ),
            vec![],
        ),
        (
            format!(
                "{BASE}[mcp_servers.docs]\nurl = \"https://mcp.example.com\"\nhttp_headers = {{ X-Id = \"${{ghp_testtoken0123456789abcdefghijklmn}}\" }}\n{prompt}"
            ),
            vec![row(
                "mcp_servers.docs keeps a secret in the file: http_headers X-Id",
                "replace it with env_http_headers = { X-Id = \"DOCS_X_ID\" }, then export DOCS_X_ID where you run codex",
            )],
        ),
        (
            // A secret next to an accepted reference, as a secret-shaped name or a default, wins.
            format!(
                "{BASE}[mcp_servers.github]\ncommand = \"npx\"\nenv = {{ LOG = \"${{ghp_testtoken0123456789abcdefghijklmn}}${{API_KEY}}\", LOG2 = \"${{X:-ghp_testtoken0123456789abcdefghijklmn}}${{API_KEY}}\" }}\n{prompt}"
            ),
            vec![
                row(
                    "mcp_servers.github keeps a secret in the file: env LOG",
                    "replace it with env_vars = [\"LOG\"], then export that variable where you run codex",
                ),
                row(
                    "mcp_servers.github keeps a secret in the file: env LOG2",
                    "replace it with env_vars = [\"LOG2\"], then export that variable where you run codex",
                ),
            ],
        ),
        (
            // A default holding a reference, a reference left open, text glued to a reference.
            format!(
                "{BASE}[mcp_servers.github]\ncommand = \"npx\"\nenv = {{ LOG = \"${{X:-${{ghp_testtoken0123456789abcdefghijklmn}}}}${{API_KEY}}\", LOG2 = \"${{API_KEY}} ${{ghp_testtoken0123456789abcdefghijklmn\", LOG3 = \"a${{API_KEY}}ghp_testtoken0123456789abcdefghijklmn\" }}\n{prompt}"
            ),
            ["LOG", "LOG2", "LOG3"]
                .map(|key| {
                    row(
                        &format!("mcp_servers.github keeps a secret in the file: env {key}"),
                        &format!("replace it with env_vars = [\"{key}\"], then export that variable where you run codex"),
                    )
                })
                .to_vec(),
        ),
        (
            format!(
                "{BASE}[mcp_servers.docs]\nurl = \"https://mcp.example.com\"\nhttp_headers = {{ X-Key = \"${{K}}${{ghp_testtoken0123456789abcdefghijklmn}}\", X-Def = \"${{X:-sk-testtoken0123456789}} ${{K}}\" }}\n{prompt}"
            ),
            vec![
                row(
                    "mcp_servers.docs keeps a secret in the file: http_headers X-Key",
                    "replace it with env_http_headers = { X-Key = \"DOCS_X_KEY\" }, then export DOCS_X_KEY where you run codex",
                ),
                row(
                    "mcp_servers.docs keeps a secret in the file: http_headers X-Def",
                    "replace it with env_http_headers = { X-Def = \"DOCS_X_DEF\" }, then export DOCS_X_DEF where you run codex",
                ),
            ],
        ),
        (
            // DECISIONS 80 for names: an env key or header name that looks like a secret is never
            // quoted, and never written to escadre.yaml.
            format!(
                "{BASE}[mcp_servers.github]\ncommand = \"npx\"\nenv = {{ \"ghp_testtoken0123456789abcdefghijklmn\" = \"debug\", \"GITHUB_TOKEN=ghp_testtoken0123456789abcdefghijklmn\" = \"${{X}}\" }}\nenv_vars = [\"sk-testtoken0123456789\"]\n{prompt}"
            ),
            vec![
                row(
                    "mcp_servers.github keeps a secret in the file: env (it looks like it holds a secret, so it isn't shown)",
                    "replace it with env_vars, then export that variable where you run codex",
                ),
                row(
                    "mcp_servers.github keeps a secret in the file: env_vars (it looks like it holds a secret, so it isn't shown)",
                    "put the variable's name in env_vars, not its value, then rerun escadre import",
                ),
            ],
        ),
        (
            format!(
                "{BASE}[mcp_servers.docs]\nurl = \"https://mcp.example.com\"\nbearer_token_env_var = \"ghp_testtoken0123456789abcdefghijklmn\"\nenv_http_headers = {{ X-Var = \"sk-testtoken0123456789\" }}\nhttp_headers = {{ \"sk-testtoken0123456789\" = \"lit\" }}\n{prompt}"
            ),
            vec![
                row(
                    "mcp_servers.docs keeps a secret in the file: bearer_token_env_var (it looks like it holds a secret, so it isn't shown)",
                    "set bearer_token_env_var to the variable's name, not its value, then rerun escadre import",
                ),
                row(
                    "mcp_servers.docs keeps a secret in the file: env_http_headers (it looks like it holds a secret, so it isn't shown)",
                    "map each header to the name of a variable in env_http_headers, not its value, then rerun escadre import",
                ),
                row(
                    "mcp_servers.docs keeps a secret in the file: http_headers (it looks like it holds a secret, so it isn't shown)",
                    "replace it with env_http_headers, then export that variable where you run codex",
                ),
            ],
        ),
        (
            // DECISIONS 80 for keys the rows list: one that looks like a secret isn't shown.
            format!(
                "{BASE}\"ghp_testtoken0123456789abcdefghijklmn\" = 1\n[mcp_servers.github]\ncommand = \"npx\"\nstartup_timeout_sec = 10\n\"sk-testtoken0123456789\" = 1\n"
            ),
            vec![
                row(
                    "holds settings Escadre doesn't manage (it looks like it holds a secret, so it isn't shown)",
                    keep_out,
                ),
                row(
                    "mcp_servers.github uses settings Escadre doesn't manage: startup_timeout_sec (it looks like it holds a secret, so it isn't shown)",
                    server_out,
                ),
            ],
        ),
    ];
    for (config, expected) in cases {
        let found = rows(&config);
        assert!(
            !format!("{found:?}").contains("testtoken"),
            "{config}: {}",
            format!("{found:?}").replace("testtoken", "<here>")
        );
        assert_eq!(found, expected, "{config}");
    }
    // A name that looks like a secret never reaches the listed agent, so never `escadre.yaml`.
    for config in [
        format!(
            "{BASE}[mcp_servers.github]\ncommand = \"npx\"\nenv = {{ \"ghp_testtoken0123456789abcdefghijklmn\" = \"debug\" }}\n{prompt}"
        ),
        format!(
            "{BASE}[mcp_servers.github]\ncommand = \"npx\"\nenv_vars = [\"sk-testtoken0123456789\"]\n{prompt}"
        ),
        format!(
            "{BASE}[mcp_servers.docs]\nurl = \"https://mcp.example.com\"\nbearer_token_env_var = \"ghp_testtoken0123456789abcdefghijklmn\"\n{prompt}"
        ),
        format!(
            "{BASE}[mcp_servers.docs]\nurl = \"https://mcp.example.com\"\nenv_http_headers = {{ X-Var = \"sk-testtoken0123456789\" }}\n{prompt}"
        ),
        format!(
            "{BASE}[mcp_servers.docs]\nurl = \"https://mcp.example.com\"\nenv_http_headers = {{ \"sk-testtoken0123456789\" = \"V\" }}\n{prompt}"
        ),
        format!(
            "{BASE}[mcp_servers.docs]\nurl = \"https://mcp.example.com\"\nhttp_headers = {{ \"sk-testtoken0123456789\" = \"${{V}}\" }}\n{prompt}"
        ),
    ] {
        let agent = list(&trusted(&config)).remove(0);
        assert_eq!(agent.unsupported.len(), 1, "{config}");
        let shown = format!("{agent:?}");
        assert!(
            !shown.contains("testtoken"),
            "{config}: {}",
            shown.replace("testtoken", "<here>")
        );
    }
    let fs = trusted(BASE);
    fs.delete(&format!("{W}/AGENTS.md"));
    fs.set(&format!("{W}/.agents/skills/x/notes.md"), "x");
    let agent = list(&fs).remove(0);
    assert_eq!(
        agent.unsupported,
        [
            Unsupported::new("AGENTS.md", "is missing, and Escadre writes the role there")
                .with_fix("create it with the agent's instructions"),
            Unsupported::new(".agents/skills/x", "has no SKILL.md")
                .with_fix("add one, or remove the folder"),
        ]
    );
    assert!(
        agent
            .files
            .contains(&format!("file:{W}/.agents/skills/x/notes.md")),
        "{:?}",
        agent.files
    );
    let fs = trusted(BASE);
    fs.delete(&format!("{W}/.codex/config.toml"));
    assert_eq!(
        list(&fs).remove(0).unsupported,
        [row(
            "is missing, and Escadre writes approval_policy, sandbox_mode and web_search there",
            "create it with approval_policy = \"on-request\", approvals_reviewer = \"user\", sandbox_mode = \"read-only\" and web_search = \"disabled\", one per line"
        )]
    );
    // Rules, hooks and links under `.codex/` are named, so the adoption check blocks them; hidden
    // files there are ignored, as everywhere import walks (R16).
    let fs = trusted(BASE);
    fs.set(
        &format!("{W}/.codex/rules/default.rules"),
        "prefix_rule()\n",
    );
    fs.set(&format!("{W}/.codex/.DS_Store"), "x");
    fs.set_symlink(&format!("{W}/.codex/hooks.json"), "/etc/hooks.json");
    assert_eq!(
        list(&fs).remove(0).files,
        [
            format!("file:{W}/AGENTS.md"),
            format!("file:{W}/.codex/config.toml"),
            format!("file:{W}/.codex/rules/default.rules"),
            format!("file:{W}/.codex/hooks.json"),
            trust_id(),
        ]
    );
}

/// DECISIONS 73 R2: the trust table is Escadre's `[projects."<W>"]` table, and one Codex wrote
/// reads as identical; inline, dotted and extra-key forms are left to `inspect`, which blocks
/// them in the adoption check's step 4.
#[test]
fn adopts_the_trust_table_codex_wrote_and_leaves_other_forms_to_inspect() {
    let fs = MemoryFs::new();
    fs.set(
        C,
        &format!(
            "{TRUST}\n[projects.\"/srv/other\"]\ntrust_level = \"untrusted\"\n\n[projects.\"relative/dir\"]\ntrust_level = \"trusted\"\n\n[projects.\"/srv/empty\"]\ntrust_level = \"trusted\"\n\n[projects.\"{HOME}\"]\ntrust_level = \"trusted\"\n"
        ),
    );
    fs.set(&format!("{W}/AGENTS.md"), "Help.\n");
    fs.set(&format!("{W}/.codex/config.toml"), BASE);
    fs.set("/srv/other/AGENTS.md", "x");
    fs.set(&format!("{HOME}/AGENTS.md"), "x");
    let agents = list_on(&fs, &[&format!("{W}/"), "/srv/other"]);
    let names: Vec<(&str, bool)> = agents
        .iter()
        .map(|a| (a.name.as_str(), a.name_is_native))
        .collect();
    assert_eq!(
        names,
        [("helper", false), ("other", false)],
        "each folder once; relative, empty and home folders skipped; an untrusted one only from --path"
    );
    assert_eq!(agents[0].unsupported, []);
    assert_eq!(agents[0].files.last(), Some(&trust_id()));
    assert!(
        !agents[1].files.iter().any(|id| id.contains('#')),
        "{:?}",
        agents[1].files
    );
    let host = ProviderContext {
        fs: &fs,
        home: HOME.into(),
        env: BTreeMap::new(),
        env_present: BTreeSet::new(),
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
    };
    assert_eq!(
        Codex.read(&trust_id(), &host).unwrap().as_deref(),
        Some(TRUST)
    );

    let spec = AgentSpec {
        name: "helper".into(),
        provider: "codex".into(),
        workspace: Some(W.into()),
        role: "Help.".into(),
        rights: Rights {
            allow: vec![Right::Builtin(BuiltinRight::Shell)],
            ..Rights::default()
        },
        ..AgentSpec::default()
    };
    for (config, code) in [
        (
            format!("projects = {{ \"{W}\" = {{ trust_level = \"trusted\" }} }}\n"),
            "codex/trust-inline",
        ),
        (
            format!("{}sandbox_mode = \"danger-full-access\"\n", TRUST),
            "codex/trust-conflict",
        ),
    ] {
        let fs = MemoryFs::new();
        fs.set(C, &config);
        fs.set(&format!("{W}/AGENTS.md"), "Help.\n");
        fs.set(&format!("{W}/.codex/config.toml"), BASE);
        let agents = list(&fs);
        assert_eq!(agents.len(), 1, "{config}");
        assert_eq!(agents[0].unsupported, [], "{config}");
        let found = Codex.inspect(&spec, &host.with_fs(&fs)).unwrap();
        assert!(
            found.iter().any(|d| d.code == code && d.is_error()),
            "{config}: {found:?}"
        );
    }
}

/// DECISIONS 80, 82: text from the file that looks like it holds a secret is never quoted, and a
/// tool name that does is never turned into a right.
#[test]
fn never_quotes_tool_text_that_looks_like_a_secret() {
    let secret_rule = row(
        "mcp_servers.github lists a tool that looks like it holds a secret, so it isn't shown",
        "if it holds a secret, remove it from the tool's settings and add it to escadre.yaml as a variable; otherwise leave this agent out of Escadre for now",
    );
    let cases: Vec<(String, Vec<Unsupported>)> = vec![
        (
            BASE.replace("\"on-request\"", "\"ghp_testtoken1234\""),
            vec![row(
                "sets approval_policy (it looks like it holds a secret, so it isn't shown)",
                "leave this agent out of Escadre for now",
            )],
        ),
        (
            format!(
                "{BASE}[mcp_servers.github]\ncommand = \"npx\"\ndefault_tools_approval_mode = \"prompt\"\ndisabled_tools = [\"ok\", \"ghp_testtoken1234\"]\n\n[mcp_servers.github.tools.sk-testtoken1234]\napproval_mode = \"approve\"\n"
            ),
            vec![secret_rule.clone()],
        ),
        (
            format!("{BASE}[mcp_servers.ghp_testtoken1234]\ncommand = \"npx\"\n"),
            vec![row(
                "has a server name Escadre can't use (it looks like it holds a secret, so it isn't shown)",
                "rename it with lowercase letters, digits and dashes (not shell, files or web)",
            )],
        ),
        // A valid tool name that looks like a secret goes through the same gate (DECISIONS 94).
        (
            format!("{BASE}[mcp_servers.sk-testtoken1234567890]\ncommand = \"npx\"\n"),
            vec![row(
                "has a server name Escadre can't use (it looks like it holds a secret, so it isn't shown)",
                "rename it with lowercase letters, digits and dashes (not shell, files or web)",
            )],
        ),
    ];
    for (config, expected) in cases {
        let agent = list(&trusted(&config)).remove(0);
        assert_eq!(agent.unsupported, expected, "{config}");
        let shown = format!("{agent:?}");
        assert!(
            !shown.contains("testtoken1234"),
            "{config}: {}",
            shown.replace("testtoken1234", "<here>")
        );
    }
    let agent = list(&trusted(&format!(
        "{BASE}[mcp_servers.github]\ncommand = \"npx\"\ndefault_tools_approval_mode = \"prompt\"\ndisabled_tools = [\"ok\", \"ghp_testtoken1234\"]\n"
    )))
    .remove(0);
    assert_eq!(agent.rights.deny, ["web.search", "github.ok"]);

    let agent = list(&trusted(&format!(
        "{BASE}[mcp_servers.github]\ncommand = \"/opt/sk-testtoken1234/bin/server\"\nargs = [\"--verbose\"]\ndefault_tools_approval_mode = \"prompt\"\n\n[mcp_servers.docs]\ncommand = \"/opt/homebrew/bin/npx\"\ndefault_tools_approval_mode = \"prompt\"\n\n[mcp_servers.api]\nurl = \"https://api.example.com/mcp?region=eu\"\ndefault_tools_approval_mode = \"prompt\"\n"
    )))
    .remove(0);
    // DECISIONS 121: a command that looks secret is a row, never a warning.
    assert_eq!(
        agent.unsupported,
        [Unsupported::new(
            ".codex/config.toml",
            "mcp_servers.github keeps a secret in its command"
        )
        .with_fix("pass it through an environment variable, then rerun escadre import")]
    );
    let warning =
        |code: &str, message: &str, fix: &str| Diagnostic::warning(code, message).with_fix(fix);
    let literal = "make it a variable if it's a secret";
    let named = "use the command's name if it's on PATH";
    assert_eq!(
        agent.warnings,
        [
            warning(
                "import/literal-value",
                "tools.github.args stays as text in escadre.yaml",
                literal
            ),
            warning(
                "import/absolute-command",
                "tools.docs.command is an absolute path (/opt/homebrew/bin/npx), so it only works where that file exists",
                named
            ),
            warning(
                "import/literal-value",
                "tools.api.url stays as text in escadre.yaml",
                literal
            ),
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

/// R17, DECISIONS 43: what can't be read blocks only its candidate, and the listing goes on; an
/// unreadable or invalid `~/.codex/config.toml` warns and leaves `--path` working.
#[test]
fn blocks_only_the_workspace_it_cant_read_and_keeps_listing() {
    let fs = MemoryFs::new();
    fs.set(
        C,
        "[projects.\"/srv/locked\"]\ntrust_level = \"trusted\"\n\n[projects.\"/srv/half\"]\ntrust_level = \"trusted\"\n\n[projects.\"/srv/ok\"]\ntrust_level = \"trusted\"\n",
    );
    for dir in ["/srv/locked", "/srv/half", "/srv/ok"] {
        fs.set(&format!("{dir}/AGENTS.md"), "Help.\n");
        fs.set(&format!("{dir}/.codex/config.toml"), BASE);
    }
    fs.set("/srv/half/.codex/rules/default.rules", "x");
    fs.set("/srv/half/.agents/skills/x/SKILL.md", "x");
    let broken = Unreadable {
        inner: &fs,
        broken: vec![
            "/srv/locked".into(),
            "/srv/half/.codex/rules".into(),
            "/srv/half/.agents/skills/x/SKILL.md".into(),
        ],
    };
    let agents = list_on(&broken, &[]);
    assert!(fs.ops().is_empty(), "list never writes");
    let names: Vec<&str> = agents.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["locked", "half", "ok"], "no candidate is dropped");
    let unreadable = |label: &str, what: &str| {
        Unsupported::new(label, "can't be read")
            .with_fix(format!("make {label} a readable {what}, or remove it"))
    };
    assert_eq!(
        agents[0].unsupported,
        [
            unreadable("AGENTS.md", "file"),
            unreadable(".codex/config.toml", "file"),
            unreadable(".codex", "folder"),
            unreadable(".agents/skills", "folder"),
        ]
    );
    assert_eq!(
        agents[1].unsupported,
        [
            unreadable(".codex/rules", "folder"),
            unreadable(".agents/skills/x/SKILL.md", "file"),
        ]
    );
    assert_eq!(agents[2].unsupported, []);
    assert!(
        !format!("{agents:?}").contains("denied"),
        "no error text reaches the agents"
    );

    for (text, message) in [
        (
            "[projects\n",
            "can't read ~/.codex/config.toml: line 1, column 10",
        ),
        ("", "can't read ~/.codex/config.toml"),
        ("projects = \"x\"\n", "can't read ~/.codex/config.toml"),
    ] {
        let fs = MemoryFs::new();
        fs.set(C, text);
        fs.set("/srv/ok/AGENTS.md", "Help.\n");
        let broken = Unreadable {
            inner: &fs,
            broken: if text.is_empty() {
                vec![C.into()]
            } else {
                vec![]
            },
        };
        let agents = list_on(&broken, &["/srv/ok"]);
        assert_eq!(agents[0].name, "", "{message}");
        assert_eq!(
            agents[0].warnings,
            [Diagnostic::warning("codex/projects-unreadable", message)]
        );
        assert_eq!(agents[1].name, "ok");
    }
}
