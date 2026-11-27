mod common;

use std::collections::BTreeMap;

use common::{FakeProvider, config_path, fake, resolver, test_host, write_config, write_fixture};
use escadre_core::{Resolution, load_config, resolve_config};
use escadre_provider::{
    AgentSpec, Budget, BuiltinRight, Diagnostic, HostInfo, Location, Resource, Right, Rights,
    SkillFile, SkillSpec, Sources, ToolSpec,
};
use indexmap::IndexMap;

const FILES: &[(&str, &str)] = &[
    ("roles/reviewer.md", "Review pull requests.\n"),
    ("skills/code-review/SKILL.md", "# Code review\n"),
    ("skills/code-review/scripts/run.sh", "echo hi\n"),
];
/// The body of a valid `reviewer` agent using the `fake` provider.
const REVIEWER: &str = "    provider: fake\n    role: ./roles/reviewer.md\n";

fn agents(body: &str) -> String {
    format!("agents:\n  reviewer:\n{body}")
}

fn resolve_with(
    yaml: &str,
    extra: &[(&str, &str)],
    provider: FakeProvider,
) -> (tempfile::TempDir, Resolution) {
    let files: Vec<(&str, &str)> = FILES.iter().chain(extra).copied().collect();
    let dir = write_config(yaml, &files);
    let loaded = load_config(&config_path(&dir), "escadre.yaml");
    assert_eq!(loaded.diagnostics, vec![]);
    let resolution = resolve_config(
        &loaded.config.unwrap(),
        &resolver([provider.arc()]),
        &test_host(),
    );
    (dir, resolution)
}

fn resolve(yaml: &str, extra: &[(&str, &str)]) -> (tempfile::TempDir, Resolution) {
    resolve_with(yaml, extra, fake())
}

#[test]
fn builds_agent_specs() {
    let yaml = "tools:
  github:
    command: npx
    env:
      GITHUB_PERSONAL_ACCESS_TOKEN: ${GITHUB_TOKEN}
  docs:
    url: https://mcp.example.com/mcp
agents:
  reviewer:
    provider: fake
    role: ./roles/reviewer.md
    model: opus
    workspace: ./agents/reviewer
    skills: [./skills/code-review]
    tools: [github, docs]
    rights:
      allow: [files.read, github.get_pull_request]
      ask: [github.add_issue_comment]
      deny: [shell]
    budget: 50usd/month
";
    let (dir, out) = resolve(yaml, &[]);
    assert_eq!(out.diagnostics, vec![]);
    let mut env = IndexMap::new();
    env.insert(
        "GITHUB_PERSONAL_ACCESS_TOKEN".to_string(),
        "${GITHUB_TOKEN}".to_string(),
    );
    let mcp = |tool: &str, name: &str| Right::Mcp {
        tool: tool.into(),
        name: name.into(),
    };
    assert_eq!(
        out.agents[0].spec,
        AgentSpec {
            name: "reviewer".into(),
            provider: "fake".into(),
            model: Some("opus".into()),
            workspace: Some(
                dir.path()
                    .join("agents/reviewer")
                    .to_string_lossy()
                    .into_owned()
            ),
            role: "Review pull requests.\n".into(),
            skills: vec![SkillSpec {
                name: "code-review".into(),
                files: vec![
                    SkillFile {
                        path: "SKILL.md".into(),
                        content: "# Code review\n".into()
                    },
                    SkillFile {
                        path: "scripts/run.sh".into(),
                        content: "echo hi\n".into()
                    },
                ],
            }],
            tools: vec![
                ToolSpec::Stdio {
                    name: "github".into(),
                    command: "npx".into(),
                    args: vec![],
                    env
                },
                ToolSpec::Http {
                    name: "docs".into(),
                    url: "https://mcp.example.com/mcp".into(),
                    headers: IndexMap::new()
                },
            ],
            rights: Rights {
                allow: vec![
                    Right::Builtin(BuiltinRight::FilesRead),
                    mcp("github", "get_pull_request")
                ],
                ask: vec![mcp("github", "add_issue_comment")],
                deny: vec![Right::Builtin(BuiltinRight::Shell)],
            },
            budget: Some(Budget {
                amount: 50.0,
                currency: "usd".into(),
                period: "month".into()
            }),
            sources: Sources {
                workspace: Some("./agents/reviewer".into()),
                role: "./roles/reviewer.md".into(),
                role_line: 1,
                skills: vec!["./skills/code-review".into()],
            },
            ..Default::default()
        }
    );
    let labels: Vec<&str> = out.agents[0]
        .resources
        .iter()
        .map(|r| r.label.as_str())
        .collect();
    assert_eq!(labels, ["role", "skills/code-review"]);
}

#[test]
fn strips_front_matter_from_role_files() {
    let (_dir, out) = resolve(
        &agents(REVIEWER),
        &[(
            "roles/reviewer.md",
            "---\ntitle: Reviewer\n---\nReview pull requests.\n",
        )],
    );
    assert_eq!(out.agents[0].spec.role, "Review pull requests.\n");
}

#[test]
fn remembers_the_paths_as_written_and_the_line_the_role_starts_at() {
    let (_dir, out) = resolve(
        &agents(&format!(
            "{REVIEWER}    workspace: ~/agents/x\n    skills: [skills/code-review]\n"
        )),
        &[(
            "roles/reviewer.md",
            "---\ntitle: Reviewer\n---\nReview pull requests.\n",
        )],
    );
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(
        out.agents[0].spec.sources,
        Sources {
            workspace: Some("~/agents/x".into()),
            role: "./roles/reviewer.md".into(),
            role_line: 4,
            skills: vec!["skills/code-review".into()],
        }
    );
    let (_dir, out) = resolve(&agents(REVIEWER), &[]);
    assert_eq!(
        out.agents[0].spec.sources,
        Sources {
            workspace: None,
            role: "./roles/reviewer.md".into(),
            role_line: 1,
            skills: vec![],
        }
    );
}

#[test]
fn expands_tilde_in_workspace() {
    let (_dir, out) = resolve(
        &agents(&format!("{REVIEWER}    workspace: ~/agents/x\n")),
        &[],
    );
    assert_eq!(
        out.agents[0].spec.workspace.as_deref(),
        Some("/home/test/agents/x")
    );
}

#[test]
fn resolves_paths_against_the_config_file_not_the_cwd() {
    let dir = write_fixture(&[
        ("team/roles/reviewer.md", "Review.\n"),
        (
            "team/escadre.yaml",
            "agents:\n  reviewer:\n    provider: fake\n    role: ./roles/reviewer.md\n    workspace: ../ws\n",
        ),
    ]);
    let loaded = load_config(&dir.path().join("team/escadre.yaml"), "team/escadre.yaml");
    let out = resolve_config(
        &loaded.config.unwrap(),
        &resolver([fake().arc()]),
        &test_host(),
    );
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(out.agents[0].spec.role, "Review.\n");
    assert_eq!(
        out.agents[0].spec.workspace,
        Some(dir.path().join("ws").to_string_lossy().into_owned())
    );
}

fn assert_rejected(
    yaml: &str,
    extra: &[(&str, &str)],
    code: &str,
    message: &str,
    fix: Option<&str>,
) {
    let (_dir, out) = resolve(yaml, extra);
    assert_eq!(out.diagnostics.len(), 1, "{:?}", out.diagnostics);
    let d = &out.diagnostics[0];
    assert!(d.is_error());
    assert_eq!(
        (d.code.as_str(), d.message.as_str(), d.fix.as_deref()),
        (code, message, fix)
    );
    assert!(out.agents.is_empty() || !d.path.is_empty());
}

fn tool(body: &str) -> String {
    format!("tools:\n  github: {body}\n{}", agents(REVIEWER))
}

macro_rules! rejects {
    ($($name:ident: $yaml:expr, $extra:expr => $code:literal, $message:literal, $fix:expr;)*) => {
        $(#[test] fn $name() { assert_rejected(&$yaml, $extra, $code, $message, $fix); })*
    };
}

rejects! {
    rejects_a_bad_agent_name: format!("agents:\n  My Agent:\n{REVIEWER}"), &[]
        => "name/agent", "agent name \"My Agent\" should use lowercase letters, digits and dashes", None;
    rejects_a_bad_tool_name: format!("tools:\n  My Tool: {{command: x}}\n{}", agents(REVIEWER)), &[]
        => "name/tool", "tool name \"My Tool\" should use lowercase letters, digits and dashes", None;
    rejects_a_reserved_tool_name: format!("tools:\n  shell: {{command: x}}\n{}", agents(REVIEWER)), &[]
        => "name/reserved", "\"shell\" is a reserved name", Some("rename this tool");
    rejects_a_tool_with_neither: tool("{}"), &[]
        => "tool/no-transport", "tool \"github\" needs a command or a url", None;
    rejects_a_tool_with_both: tool("{command: x, url: \"https://x\"}"), &[]
        => "tool/two-transports", "tool \"github\" can't have both a command and a url", None;
    rejects_args_on_a_url_tool: tool("{url: \"https://x\", args: [a]}"), &[]
        => "tool/url-options", "tool \"github\" uses a url, so it can't have args or env", None;
    rejects_headers_on_a_command_tool: tool("{command: x, headers: {A: b}}"), &[]
        => "tool/command-headers", "tool \"github\" uses a command, so it can't have headers", None;
    rejects_a_malformed_variable: tool("{command: x, env: {TOKEN: \"${github token}\"}}"), &[]
        => "tool/bad-variable", "malformed variable \"${github token}\" in tools.github.env.TOKEN",
        Some("use ${NAME} with uppercase letters, digits and underscores");
    // DECISIONS 104 (e): one error per tool and field, however many keys hold a variable.
    rejects_a_variable_in_an_env_key: tool("{command: x, env: {\"${PREFIX}_TOKEN\": \"${T}\", \"A_${B}\": c, LOG: d}}"), &[]
        => "tool/variable-in-name", "tools.github.env has a variable in a key, and Escadre expands variables only in values",
        Some("write that key out");
    rejects_a_variable_in_a_header_name: tool("{url: \"https://x\", headers: {\"X-${TEAM}\": v, Accept: \"${T}\"}}"), &[]
        => "tool/variable-in-name", "tools.github.headers has a variable in a header name, and Escadre expands variables only in values",
        Some("write that key out");
    rejects_an_unknown_provider: agents("    provider: nope\n    role: ./roles/reviewer.md\n"), &[]
        => "provider/unknown", "unknown provider \"nope\"", Some("available providers: fake");
    rejects_another_official_name: agents("    provider: \"@escadre/nope\"\n    role: ./roles/reviewer.md\n"), &[]
        => "provider/unknown", "unknown provider \"@escadre/nope\"", Some("available providers: fake");
    rejects_a_scoped_name_that_isnt_official: agents("    provider: \"@acme/fake\"\n    role: ./roles/reviewer.md\n"), &[]
        => "provider/unknown", "unknown provider \"@acme/fake\"", Some("available providers: fake");
    rejects_a_missing_role: agents("    provider: fake\n    role: ./roles/missing.md\n"), &[]
        => "role/not-found", "can't find the role file ./roles/missing.md", None;
    rejects_a_skill_without_skill_md: agents(&format!("{REVIEWER}    skills: [./skills/empty]\n")), &[("skills/empty/notes.md", "x")]
        => "skill/no-skill-md", "./skills/empty has no SKILL.md", None;
    rejects_duplicate_skill_names: agents(&format!("{REVIEWER}    skills: [./skills/code-review, ./other/code-review]\n")),
        &[("other/code-review/SKILL.md", "x")]
        => "skill/duplicate", "two skills are named \"code-review\"", None;
    rejects_an_undefined_tool: agents(&format!("{REVIEWER}    tools: [github]\n")), &[]
        => "tool/undefined", "tool \"github\" isn't defined", Some("add it under tools:");
    rejects_an_invalid_right: agents(&format!("{REVIEWER}    rights:\n      allow: [github get]\n")), &[]
        => "right/invalid", "\"github get\" isn't a valid right",
        Some("use shell, files.read, files.write, web.fetch, web.search, or tool.name");
    rejects_a_right_on_a_missing_tool: agents(&format!("{REVIEWER}    rights:\n      allow: [github.get_pull_request]\n")), &[]
        => "right/missing-tool", "right \"github.get_pull_request\" needs tool \"github\"",
        Some("add github to agents.reviewer.tools");
    rejects_a_right_in_two_lists: agents(&format!("{REVIEWER}    rights:\n      allow: [shell]\n      deny: [shell]\n")), &[]
        => "right/conflict", "\"shell\" is in both allow and deny", Some("keep it in one list");
    rejects_a_bad_budget: agents(&format!("{REVIEWER}    budget: lots\n")), &[]
        => "budget/format", "budget should look like 50usd/month", None;
}

#[test]
fn locates_resolve_errors_and_names_the_agent() {
    let (_dir, out) = resolve(
        &agents(&format!(
            "{REVIEWER}    rights:\n      allow: [shell]\n      deny: [shell]\n"
        )),
        &[],
    );
    let d = &out.diagnostics[0];
    assert_eq!(d.agent.as_deref(), Some("reviewer"));
    assert_eq!(
        d.path,
        vec![
            "agents".into(),
            "reviewer".into(),
            "rights".into(),
            "deny".into(),
            0.into()
        ]
    );
    assert_eq!(
        d.location,
        Some(Location {
            file: "escadre.yaml".into(),
            line: 7,
            col: 14
        })
    );
}

#[test]
fn passes_provider_diagnostics_through() {
    let provider = fake().with_check(|_| {
        vec![Diagnostic::error("fake/nope", "nope").with_path(vec![
            "agents".into(),
            "reviewer".into(),
            "role".into(),
        ])]
    });
    let (_dir, out) = resolve_with(&agents(REVIEWER), &[], provider);
    assert_eq!(
        out.diagnostics,
        vec![
            Diagnostic::error("fake/nope", "nope")
                .with_agent("reviewer")
                .with_path(vec!["agents".into(), "reviewer".into(), "role".into()])
                .with_location(Location {
                    file: "escadre.yaml".into(),
                    line: 4,
                    col: 5
                })
        ]
    );
    assert!(out.agents.is_empty());
}

#[test]
fn rejects_two_agents_writing_the_same_resource() {
    let provider = fake().with_render(|a| {
        vec![Resource {
            channel: None,
            id: "mem:/shared".into(),
            label: "shared".into(),
            content: a.name.clone(),
            uploads: Vec::new(),
        }]
    });
    let yaml = format!("agents:\n  reviewer:\n{REVIEWER}  triager:\n{REVIEWER}");
    let (_dir, out) = resolve_with(&yaml, &[], provider);
    assert_eq!(
        out.diagnostics,
        vec![
            Diagnostic::error(
                "resource/duplicate",
                "reviewer and triager both write shared"
            )
            .with_fix("give each agent its own workspace")
        ]
    );
}

#[test]
fn rejects_a_skill_file_that_isnt_text() {
    let dir = write_config(
        &agents(&format!("{REVIEWER}    skills: [./skills/code-review]\n")),
        FILES,
    );
    std::fs::write(
        dir.path().join("skills/code-review/logo.png"),
        [0x89, 0x50, 0xff, 0xfe],
    )
    .unwrap();
    let loaded = load_config(&config_path(&dir), "escadre.yaml");
    let out = resolve_config(
        &loaded.config.unwrap(),
        &resolver([fake().arc()]),
        &test_host(),
    );
    let found: Vec<(&str, &str)> = out
        .diagnostics
        .iter()
        .map(|d| (d.code.as_str(), d.message.as_str()))
        .collect();
    assert_eq!(
        found,
        [(
            "skill/not-text",
            "./skills/code-review/logo.png isn't a text file"
        )]
    );
}

#[test]
fn ignores_a_right_repeated_in_the_same_list() {
    let (_dir, out) = resolve(
        &agents(&format!(
            "{REVIEWER}    rights:\n      allow: [shell, shell]\n"
        )),
        &[],
    );
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(
        out.agents[0].spec.rights.allow,
        vec![Right::Builtin(BuiltinRight::Shell)]
    );
}

#[test]
fn ignores_a_tool_repeated_in_the_same_agent() {
    let yaml = "tools:
  github:
    command: npx
  docs:
    url: https://mcp.example.com/mcp
agents:
  reviewer:
    provider: fake
    role: ./roles/reviewer.md
    tools: [github, docs, github]
";
    let (_dir, out) = resolve(yaml, &[]);
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(out.agents[0].spec.tools.len(), 2);
    assert_eq!(out.agents[0].spec.tools[0].name(), "github");
    assert_eq!(out.agents[0].spec.tools[1].name(), "docs");
}

/// Resolves a `reviewer` using `./skills/code-review` after `prepare` adds to the project dir.
fn resolve_code_review(prepare: impl FnOnce(&std::path::Path)) -> (tempfile::TempDir, Resolution) {
    let dir = write_config(
        &agents(&format!("{REVIEWER}    skills: [./skills/code-review]\n")),
        FILES,
    );
    prepare(dir.path());
    let loaded = load_config(&config_path(&dir), "escadre.yaml");
    let out = resolve_config(
        &loaded.config.unwrap(),
        &resolver([fake().arc()]),
        &test_host(),
    );
    (dir, out)
}

fn codes_and_messages(out: &Resolution) -> Vec<(String, String)> {
    out.diagnostics
        .iter()
        .map(|d| (d.code.clone(), d.message.clone()))
        .collect()
}

#[test]
fn skips_hidden_entries_in_a_skill() {
    let (_dir, out) = resolve_code_review(|root| {
        let skill = root.join("skills/code-review");
        for (path, bytes) in [
            (".DS_Store", &b"\0\0\0\x01Bud1\xff"[..]),
            (".git/HEAD", b"ref: refs/heads/main\n"),
            (".git/objects/4e/16aa", b"x\x01\xff"),
            ("scripts/.env", b"TOKEN=x\n"),
            ("scripts/.cache/run", b"cached\n"),
        ] {
            let full = skill.join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, bytes).unwrap();
        }
    });
    assert_eq!(out.diagnostics, vec![]);
    let paths: Vec<&str> = out.agents[0].spec.skills[0]
        .files
        .iter()
        .map(|f| f.path.as_str())
        .collect();
    assert_eq!(paths, ["SKILL.md", "scripts/run.sh"]);
}

/// Sets the mode of `path` and returns whether reading it now fails (it never does as root).
fn chmod(path: &std::path::Path, mode: u32) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    std::fs::read_dir(path).is_err() && std::fs::read(path).is_err()
}

#[test]
fn reports_an_unreadable_skill_directory() {
    let mut reason = None;
    let (dir, out) = resolve_code_review(|root| {
        let private = root.join("skills/code-review/private");
        std::fs::create_dir_all(&private).unwrap();
        std::fs::write(private.join("notes.md"), "notes\n").unwrap();
        if chmod(&private, 0o000) {
            reason = Some(std::fs::read_dir(&private).unwrap_err().to_string());
        }
    });
    chmod(&dir.path().join("skills/code-review/private"), 0o755);
    let Some(reason) = reason else { return };
    assert_eq!(
        codes_and_messages(&out),
        [(
            "skill/unreadable".to_string(),
            format!("can't read ./skills/code-review/private: {reason}")
        )]
    );
    assert!(out.agents.is_empty());
}

#[test]
fn reports_an_unreadable_skill_file() {
    let mut reason = None;
    let (dir, out) = resolve_code_review(|root| {
        let secret = root.join("skills/code-review/secret.md");
        std::fs::write(&secret, "secret\n").unwrap();
        if chmod(&secret, 0o000) {
            reason = Some(std::fs::read(&secret).unwrap_err().to_string());
        }
    });
    chmod(&dir.path().join("skills/code-review/secret.md"), 0o644);
    let Some(reason) = reason else { return };
    assert_eq!(
        codes_and_messages(&out),
        [(
            "skill/unreadable".to_string(),
            format!("can't read ./skills/code-review/secret.md: {reason}")
        )]
    );
    assert!(out.agents.is_empty());
}

#[test]
fn renders_local_agents_for_this_machine() {
    let provider = fake().reading(&["FAKE_DIR"]).with_host_render(|a, host| {
        assert!(!host.env.contains_key("SLACK_BOT_TOKEN"), "undeclared");
        vec![Resource {
            channel: None,
            id: format!("mem:{}/{}", host.home, a.name),
            label: host.env.get("FAKE_DIR").cloned().unwrap_or_default(),
            content: a.role.clone(),
            uploads: Vec::new(),
        }]
    });
    let dir = write_config(&agents(REVIEWER), FILES);
    let loaded = load_config(&config_path(&dir), "escadre.yaml");
    let host = HostInfo {
        home: "/home/me".into(),
        env: BTreeMap::from([
            ("FAKE_DIR".to_string(), "/opt/fake".to_string()),
            (
                "SLACK_BOT_TOKEN".to_string(),
                "xoxb-canary-4f1d9c".to_string(),
            ),
        ]),
    };
    let out = resolve_config(&loaded.config.unwrap(), &resolver([provider.arc()]), &host);
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(
        out.agents[0].resources,
        vec![Resource {
            channel: None,
            id: "mem:/home/me/reviewer".into(),
            label: "/opt/fake".into(),
            content: "Review pull requests.\n".into(),
            uploads: Vec::new(),
        }]
    );
}

#[test]
fn accepts_the_long_name_of_a_built_in_provider() {
    let (_dir, out) = resolve(
        &agents("    provider: \"@escadre/fake\"\n    role: ./roles/reviewer.md\n"),
        &[],
    );
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(out.agents[0].spec.provider, "fake");
}

/// `reviewer`'s diagnostics when its workspace is `workspace`, resolved with `home` as the home
/// (`HOME` written in `workspace` is replaced by it), `on_ci` putting it on a target.
fn workspace_diagnostics(workspace: &str, home: &std::path::Path, on_ci: bool) -> Vec<Diagnostic> {
    let workspace = workspace.replace("HOME", &home.to_string_lossy());
    let yaml = match on_ci {
        true => format!(
            "targets:\n  ci:\n    hosts: [x]\nagents:\n  reviewer:\n{REVIEWER}    on: ci\n    workspace: \"{workspace}\"\n"
        ),
        false => agents(&format!("{REVIEWER}    workspace: \"{workspace}\"\n")),
    };
    let dir = write_config(&yaml, FILES);
    let loaded = load_config(&config_path(&dir), "escadre.yaml");
    assert_eq!(loaded.diagnostics, vec![]);
    let host = HostInfo {
        home: home.to_string_lossy().into_owned(),
        env: BTreeMap::new(),
    };
    resolve_config(&loaded.config.unwrap(), &resolver([fake().arc()]), &host).diagnostics
}

#[test]
fn refuses_a_workspace_that_is_the_home() {
    let t = |key: &str| escadre_provider::PathSegment::Key(key.into());
    let base = write_fixture(&[("home/agents/reviewer/keep", "")]);
    let home = base.path().join("home");
    std::os::unix::fs::symlink(&home, base.path().join("link")).unwrap();
    let link = base.path().join("link").to_string_lossy().into_owned();
    let home_error = Diagnostic::error(
        "workspace/home",
        "its workspace is your home folder, so Escadre would write your own settings as the agent's",
    )
    .with_fix("use a folder under your home, such as ~/agents/reviewer")
    .with_agent("reviewer");
    for (workspace, on_ci) in [
        ("~", false),
        ("~/", false),
        ("~/.", false),
        ("~/agents/..", false),
        ("HOME", false),
        ("HOME/", false),
        (link.as_str(), false),
        ("~/", true),
        ("~/agents/../", true),
    ] {
        let found = workspace_diagnostics(workspace, &home, on_ci);
        let codes: Vec<(&str, Option<&str>, &str)> = found
            .iter()
            .map(|d| (d.code.as_str(), d.fix.as_deref(), d.message.as_str()))
            .collect();
        assert_eq!(
            codes,
            [(
                home_error.code.as_str(),
                home_error.fix.as_deref(),
                home_error.message.as_str()
            )],
            "{workspace} on_ci={on_ci}"
        );
        assert_eq!(found[0].agent.as_deref(), Some("reviewer"));
        assert_eq!(
            found[0].path,
            [t("agents"), t("reviewer"), t("workspace")],
            "{workspace}"
        );
    }
    for (workspace, on_ci) in [
        ("~/agents/reviewer", false),
        ("HOME/agents/reviewer", false),
        ("./ws", false),
        ("~/agents/reviewer", true),
        ("/srv/agents/reviewer", true),
    ] {
        assert_eq!(
            workspace_diagnostics(workspace, &home, on_ci),
            vec![],
            "{workspace}"
        );
    }
}
