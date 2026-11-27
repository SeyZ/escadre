//! `check` (M6 spec §5.9): every row, its message, fix and path, in table order.

mod common;

use common::{SKILL_MD, mcp, path, researcher, skill, url_tool};
use escadre_claude_managed_agents::ClaudeManagedAgents;
use escadre_provider::{
    AgentSpec, Budget, BuiltinRight, Diagnostic, Error, HostInfo, Provider, Right, Rights,
    SkillFile, ToolSpec,
};
use indexmap::IndexMap;

fn check(agent: &AgentSpec) -> Vec<Diagnostic> {
    ClaudeManagedAgents::default().check(agent)
}

fn error(code: &str, message: &str, fix: Option<&str>, at: &[&str]) -> Diagnostic {
    let d = Diagnostic::error(format!("claude-managed-agents/{code}"), message);
    let d = match fix {
        Some(fix) => d.with_fix(fix),
        None => d,
    };
    d.with_agent("researcher").with_path(path(at))
}

fn warning(code: &str, message: &str, fix: &str, at: &[&str]) -> Diagnostic {
    Diagnostic::warning(format!("claude-managed-agents/{code}"), message)
        .with_fix(fix)
        .with_agent("researcher")
        .with_path(path(at))
}

#[test]
fn warns_about_the_spec_example_in_check_order() {
    assert_eq!(
        check(&researcher()),
        [
            warning(
                "vault-credential",
                "claude-managed-agents takes tool credentials from a vault when a session starts, so Escadre doesn't send the Authorization header of tools.docs",
                "add a static_bearer credential for https://mcp.example.com/mcp to the vault your sessions use",
                &["tools", "docs", "headers", "Authorization"],
            ),
            warning(
                "experimental",
                "Escadre's claude-managed-agents support for rights, which a session can override, is experimental",
                "start sessions with the agent's id and no agent_with_overrides, so they use its latest version",
                &["agents", "researcher", "rights"],
            ),
            warning(
                "experimental",
                "Escadre's claude-managed-agents support for custom skills is experimental",
                "after apply, check that researcher lists cite-sources in the account",
                &["agents", "researcher", "skills"],
            ),
        ]
    );
}

/// `researcher` without rights, skills and tools: nothing to report.
fn bare() -> AgentSpec {
    AgentSpec {
        rights: Rights::default(),
        skills: vec![],
        tools: vec![],
        ..researcher()
    }
}

#[test]
fn accepts_a_bare_agent() {
    assert_eq!(check(&bare()), vec![]);
}

#[test]
fn needs_a_full_model_id_and_no_budget() {
    let model = |m: Option<&str>| {
        check(&AgentSpec {
            model: m.map(str::to_string),
            ..bare()
        })
    };
    assert_eq!(
        model(None),
        [error(
            "needs-model",
            "claude-managed-agents needs a model",
            Some("add model, for example model: claude-opus-5-5"),
            &["agents", "researcher"]
        )]
    );
    for bad in [
        "opus",
        "claude",
        "claude-",
        "Claude-opus-5",
        "claude-Opus",
        "claude-opus 5",
        "claude-_x",
        "anthropic/claude-opus-5",
    ] {
        assert_eq!(
            model(Some(bad)),
            [error(
                "model-format",
                &format!(
                    "claude-managed-agents needs a model id like claude-opus-5-5, not \"{bad}\""
                ),
                Some("use a full model id"),
                &["agents", "researcher", "model"]
            )],
            "{bad}"
        );
    }
    for good in [
        "claude-opus-5-5",
        "claude-sonnet-4.5",
        "claude-3-haiku-20240307",
        "claude-x",
    ] {
        assert_eq!(model(Some(good)), vec![], "{good}");
    }
    let budget = AgentSpec {
        budget: Some(Budget {
            amount: 50.0,
            currency: "usd".into(),
            period: "month".into(),
        }),
        workspace: Some("/w".into()),
        ..bare()
    };
    assert_eq!(
        check(&budget),
        [
            error(
                "no-budget",
                "claude-managed-agents has no spend limits Escadre can set, but budget is set",
                Some("remove budget, or move researcher to a provider that supports it"),
                &["agents", "researcher", "budget"]
            ),
            warning(
                "no-workspace",
                "claude-managed-agents runs agents in a cloud sandbox, so workspace isn't used",
                "remove workspace from researcher",
                &["agents", "researcher", "workspace"]
            ),
        ]
    );
}

#[test]
fn counts_the_role_in_characters_after_its_trailing_newlines() {
    let role = |text: String| {
        check(&AgentSpec {
            role: text,
            ..bare()
        })
    };
    assert_eq!(role(format!("{}\n\n", "é".repeat(100_000))), vec![]);
    assert_eq!(
        role("é".repeat(123_456)),
        [error(
            "role-too-long",
            "the role of researcher has 123456 characters, claude-managed-agents accepts 100000",
            Some("shorten the role file of researcher"),
            &["agents", "researcher", "role"]
        )]
    );
}

#[test]
fn takes_url_tools_without_variables_or_headers() {
    // `stdio-tool` points at the tool itself: the core drops a tool an agent lists twice, so an
    // index into the agent's list could name another line.
    let stdio = ToolSpec::Stdio {
        name: "github".into(),
        command: "npx".into(),
        args: vec![],
        env: IndexMap::new(),
    };
    let long = format!("https://mcp.example.com/{}", "a".repeat(2077));
    let agent = AgentSpec {
        tools: vec![
            stdio,
            url_tool(
                "docs",
                "https://mcp.example.com/${TENANT}",
                &[
                    ("X-Team", "core"),
                    ("authorization", "Bearer ${DOCS_TOKEN}"),
                ],
            ),
            url_tool("long", &long, &[("Authorization", "Token ${X}")]),
            url_tool(
                "ok",
                "https://ok.example/mcp",
                &[("AUTHORIZATION", "Bearer ${OK_TOKEN}")],
            ),
        ],
        ..bare()
    };
    assert_eq!(
        check(&agent),
        [
            error(
                "stdio-tool",
                "claude-managed-agents connects to MCP servers by url, but tool github runs a command",
                Some(
                    "use a remote MCP server url, or move researcher to a provider that runs local servers"
                ),
                &["tools", "github"]
            ),
            error(
                "variable",
                "claude-managed-agents doesn't expand variables in tools.docs.url",
                Some("write the url without variables"),
                &["tools", "docs", "url"]
            ),
            error(
                "url-too-long",
                "tools.long.url has 2101 characters, claude-managed-agents accepts 2048",
                None,
                &["tools", "long", "url"]
            ),
            error(
                "tool-headers",
                "claude-managed-agents can't send the X-Team header of tools.docs",
                Some("remove it from tools.docs, or give researcher a tool without it"),
                &["tools", "docs", "headers", "X-Team"]
            ),
            error(
                "tool-headers",
                "claude-managed-agents can't send the Authorization header of tools.long",
                Some("remove it from tools.long, or give researcher a tool without it"),
                &["tools", "long", "headers", "Authorization"]
            ),
            warning(
                "vault-credential",
                "claude-managed-agents takes tool credentials from a vault when a session starts, so Escadre doesn't send the authorization header of tools.docs",
                "add a static_bearer credential for https://mcp.example.com/${TENANT} to the vault your sessions use",
                &["tools", "docs", "headers", "authorization"]
            ),
            warning(
                "vault-credential",
                "claude-managed-agents takes tool credentials from a vault when a session starts, so Escadre doesn't send the AUTHORIZATION header of tools.ok",
                "add a static_bearer credential for https://ok.example/mcp to the vault your sessions use",
                &["tools", "ok", "headers", "AUTHORIZATION"]
            ),
        ]
    );
}

#[test]
fn ignores_tools_a_wildcard_deny_leaves_out() {
    let mut rights = Rights::default();
    rights.deny.push(mcp("github", "*"));
    let agent = AgentSpec {
        tools: vec![ToolSpec::Stdio {
            name: "github".into(),
            command: "npx".into(),
            args: vec![],
            env: IndexMap::new(),
        }],
        rights,
        ..bare()
    };
    let codes: Vec<String> = check(&agent).into_iter().map(|d| d.code).collect();
    assert_eq!(codes, ["claude-managed-agents/experimental"]);
}

#[test]
fn connects_to_twenty_servers_at_most() {
    let tools = |n: usize| -> Vec<ToolSpec> {
        (0..n)
            .map(|i| url_tool(&format!("t{i}"), &format!("https://t{i}.example/mcp"), &[]))
            .collect()
    };
    assert_eq!(
        check(&AgentSpec {
            tools: tools(20),
            ..bare()
        }),
        vec![]
    );
    assert_eq!(
        check(&AgentSpec {
            tools: tools(23),
            ..bare()
        }),
        [error(
            "too-many-tools",
            "claude-managed-agents agents can connect to 20 MCP servers, researcher has 23",
            Some("remove some tools from researcher"),
            &["agents", "researcher", "tools"]
        )]
    );
}

#[test]
fn refuses_a_tool_of_a_denied_server() {
    let agent = AgentSpec {
        tools: vec![url_tool("github", "https://gh.example/mcp", &[])],
        rights: Rights {
            allow: vec![mcp("github", "get_issue")],
            ask: vec![mcp("github", "create_issue")],
            deny: vec![mcp("github", "*")],
        },
        ..bare()
    };
    let found = check(&agent);
    assert_eq!(
        found[..2],
        [
            error(
                "denied-server-tool",
                "github.* is denied, so claude-managed-agents can't also allow github.get_issue",
                Some("remove github.get_issue, or move github.* out of deny"),
                &["agents", "researcher", "rights", "allow"]
            ),
            error(
                "denied-server-tool",
                "github.* is denied, so claude-managed-agents can't also ask before github.create_issue",
                Some("remove github.create_issue, or move github.* out of deny"),
                &["agents", "researcher", "rights", "ask"]
            ),
        ]
    );
    assert_eq!(found.len(), 3, "and the experimental warning");
}

#[test]
fn checks_skills_as_the_skills_api_does() {
    let front = |body: &str| skill("x", body);
    let mut big = skill("big", SKILL_MD);
    big.files.push(SkillFile {
        path: "data.bin".into(),
        content: "a".repeat(31_200_000),
    });
    let mut quoted = skill("odd", SKILL_MD);
    quoted.files.push(SkillFile {
        path: "a\"b.md".into(),
        content: String::new(),
    });
    let long = skill(&"l".repeat(227), SKILL_MD);
    let agent = AgentSpec {
        skills: vec![
            front("# no front matter\n"),
            front("---\nname: Code Review\ndescription: \"<b>bold</b>\"\n---\n"),
            front("---\nname: claude-helper\ndescription: ''\n---\n"),
            big,
            long,
            quoted,
            skill("fine", SKILL_MD),
        ],
        rights: Rights {
            deny: vec![Right::Builtin(BuiltinRight::FilesRead)],
            ..Rights::default()
        },
        ..bare()
    };
    let skill_error = |code: &str, message: &str, fix: Option<&str>, i: &str| {
        error(code, message, fix, &["agents", "researcher", "skills", i])
    };
    let rename = "skill name \"{}\" in x/SKILL.md should use lowercase letters, digits and hyphens, at most 64, without \"anthropic\" or \"claude\"";
    assert_eq!(
        check(&agent)[1..],
        [
            skill_error(
                "skill-front-matter",
                "x/SKILL.md needs front matter with a name and a description",
                Some("start it with ---, then name: and description: lines, then ---"),
                "0"
            ),
            skill_error(
                "skill-name",
                &rename.replace("{}", "Code Review"),
                Some("rename it in the front matter"),
                "1"
            ),
            skill_error(
                "skill-name",
                &rename.replace("{}", "claude-helper"),
                Some("rename it in the front matter"),
                "2"
            ),
            skill_error(
                "skill-description",
                "the description in x/SKILL.md should have 1 to 1024 characters and no XML tags",
                None,
                "1"
            ),
            skill_error(
                "skill-description",
                "the description in x/SKILL.md should have 1 to 1024 characters and no XML tags",
                None,
                "2"
            ),
            skill_error(
                "skill-size",
                "big holds 31.2 MB, claude-managed-agents accepts skills under 30 MB",
                None,
                "3"
            ),
            skill_error(
                "skill-label",
                "the skill folder name of lllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllll is too long for claude-managed-agents (its label would have 270 characters, 255 at most)",
                Some("shorten the folder name"),
                "4"
            ),
            skill_error(
                "skill-path",
                "odd has a file name claude-managed-agents can't upload: a\"b.md",
                Some("rename that file"),
                "5"
            ),
            error(
                "skills-need-read",
                "claude-managed-agents loads skills with the read tool, so researcher can't have skills while files.read is denied",
                Some("allow or ask before files.read, or remove skills from researcher"),
                &["agents", "researcher", "rights", "deny"]
            ),
            warning(
                "experimental",
                "Escadre's claude-managed-agents support for custom skills is experimental",
                "after apply, check that researcher lists x in the account",
                &["agents", "researcher", "skills"]
            ),
        ]
    );
}

#[test]
fn refuses_a_skill_folder_name_it_cant_upload() {
    // The uploaded file name is `<skill>/<path>`, so the folder name counts, and a folder and a
    // file both at fault are both reported.
    let mut both = skill("x\"y", SKILL_MD);
    both.files.push(SkillFile {
        path: "0\".md".into(),
        content: String::new(),
    });
    let agent = AgentSpec {
        skills: vec![
            skill("a\"b", SKILL_MD),
            skill("lone\rcr", SKILL_MD),
            skill("back\\slash", SKILL_MD),
            both,
        ],
        ..bare()
    };
    let folder = |name: &str, i: &str| {
        error(
            "skill-path",
            &format!("{name} has a folder name claude-managed-agents can't upload"),
            Some("rename that skill's folder"),
            &["agents", "researcher", "skills", i],
        )
    };
    assert_eq!(
        check(&agent),
        [
            folder("a\"b", "0"),
            folder("lone\rcr", "1"),
            folder("back\\slash", "2"),
            folder("x\"y", "3"),
            error(
                "skill-path",
                "x\"y has a file name claude-managed-agents can't upload: 0\".md",
                Some("rename that file"),
                &["agents", "researcher", "skills", "3"]
            ),
            warning(
                "experimental",
                "Escadre's claude-managed-agents support for custom skills is experimental",
                "after apply, check that researcher lists a\"b in the account",
                &["agents", "researcher", "skills"]
            ),
        ]
    );
}

#[test]
fn refuses_empty_and_dot_skill_paths() {
    // `skills: ["/"]` names a folder without a name; a file path with an empty, `.` or `..`
    // segment would go up as something other than `<skill>/<path>`.
    let with = |folder: &str, file: &str| {
        let mut s = skill(folder, SKILL_MD);
        s.files.push(SkillFile {
            path: file.into(),
            content: String::new(),
        });
        s
    };
    let folders = ["", ".", "..", "a/b"];
    let files = ["../up.md", "./here.md", "a//b.md", "/abs.md", "", "dir/"];
    let mut skills: Vec<_> = folders.iter().map(|f| skill(f, SKILL_MD)).collect();
    skills.extend(
        files
            .iter()
            .enumerate()
            .map(|(i, f)| with(&format!("f{i}"), f)),
    );
    let mut fine = with(".dotted", "..md");
    fine.files.push(SkillFile {
        path: ".hidden/a..b.md".into(),
        content: String::new(),
    });
    skills.push(fine);
    let agent = AgentSpec { skills, ..bare() };
    let skill_path = |message: String, fix: &str, i: usize| {
        error(
            "skill-path",
            &message,
            Some(fix),
            &["agents", "researcher", "skills", &i.to_string()],
        )
    };
    let mut expected: Vec<Diagnostic> = folders
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let message = match *f {
                "" => "a skill has an empty folder name".to_string(),
                f => format!("{f} has a folder name claude-managed-agents can't upload"),
            };
            skill_path(message, "rename that skill's folder", i)
        })
        .collect();
    expected.extend(files.iter().enumerate().map(|(i, f)| {
        skill_path(
            format!("f{i} has a file name claude-managed-agents can't upload: {f}"),
            "rename that file",
            folders.len() + i,
        )
    }));
    expected.push(warning(
        "experimental",
        "Escadre's claude-managed-agents support for custom skills is experimental",
        "after apply, check that researcher lists  in the account",
        &["agents", "researcher", "skills"],
    ));
    assert_eq!(check(&agent), expected);
    // `render` refuses them too, so no upload names one.
    let render = |s: &escadre_provider::SkillSpec| {
        ClaudeManagedAgents::default().render(
            &AgentSpec {
                skills: vec![s.clone()],
                ..bare()
            },
            &HostInfo::default(),
        )
    };
    let (refused, fine) = agent.skills.split_at(folders.len() + files.len());
    for s in refused {
        match render(s) {
            Err(Error::Diagnostic(d)) => assert_eq!(d.code, "claude-managed-agents/skill-path"),
            other => panic!("{:?} rendered: {}", s.name, other.is_ok()),
        }
    }
    assert!(render(&fine[0]).is_ok());
}

#[test]
fn refuses_control_characters_and_line_separators_in_skill_names() {
    let refused: Vec<char> = (0..0x20)
        .chain([0x7f])
        .chain(0x80..0xa0)
        .chain([0x2028, 0x2029, u32::from('"'), u32::from('\\')])
        .filter_map(char::from_u32)
        .collect();
    let codes = |folder: &str, file: &str| -> Vec<String> {
        let mut s = skill(folder, SKILL_MD);
        s.files.push(SkillFile {
            path: file.into(),
            content: String::new(),
        });
        check(&AgentSpec {
            skills: vec![s],
            ..bare()
        })
        .into_iter()
        .filter(|d| d.code == "claude-managed-agents/skill-path")
        .map(|d| d.fix.unwrap_or_default())
        .collect()
    };
    for c in &refused {
        let shown = c.escape_unicode();
        assert_eq!(
            codes(&format!("a{c}b"), "notes.md"),
            ["rename that skill's folder"],
            "{shown} in a folder"
        );
        assert_eq!(
            codes("ok", &format!("a{c}b.md")),
            ["rename that file"],
            "{shown} in a file"
        );
    }
    for c in [' ', '\'', ';', '=', '%', ':', 'é', '\u{a0}', '\u{200b}'] {
        let name = format!("a{c}b");
        assert_eq!(
            codes(&name, &format!("{name}.md")),
            Vec::<String>::new(),
            "{name}"
        );
    }
}

#[test]
fn refuses_front_matter_a_parser_could_read_two_ways() {
    let fronts = [
        "---\nname: good\nname: Bad Name\ndescription: Cite.\n---\n",
        "---\nname: good\ndescription: Cite.\ndescription: <b>Cite.</b>\n---\n",
        "---\nname: good\nname : Bad Name\ndescription: Cite.\n---\n",
        "---\nname: good\n\"name\": Bad Name\ndescription: Cite.\n---\n",
        "---\nname: good\ndescription: Cite.\n'description': <b>Cite.</b>\n---\n",
        "---\nname: good\ndescription: Cite.\n----\n",
        "---\nname: good\ndescription: Cite.\n--- \n",
        "---\nname: good\ndescription: Cite.\n",
    ];
    let agent = AgentSpec {
        skills: fronts.iter().map(|f| skill("x", f)).collect(),
        ..bare()
    };
    let refused: Vec<Diagnostic> = (0..fronts.len())
        .map(|i| {
            error(
                "skill-front-matter",
                "x/SKILL.md needs front matter with a name and a description",
                Some("start it with ---, then name: and description: lines, then ---"),
                &["agents", "researcher", "skills", &i.to_string()],
            )
        })
        .collect();
    assert_eq!(check(&agent)[..fronts.len()], refused[..]);
    assert_eq!(
        check(&agent).len(),
        fronts.len() + 1,
        "and the experimental warning"
    );
    // Read the YAML way: a key may be quoted or spaced before its colon, and an indented one
    // belongs to a nested mapping.
    for front in [
        "---\r\nname: good\r\ndescription: Cite.\r\n---\r\n",
        "---\n\"name\": good\n'description' : Cite.\n---\n",
        "---\nname : good\ndescription: Cite.\nmetadata:\n  name: other\n---\n",
    ] {
        let taken = AgentSpec {
            skills: vec![skill("x", front)],
            ..bare()
        };
        let codes: Vec<String> = check(&taken).into_iter().map(|d| d.code).collect();
        assert_eq!(codes, ["claude-managed-agents/experimental"], "{front}");
    }
    let quoted = AgentSpec {
        skills: vec![skill(
            "x",
            "---\n\"name\": Bad Name\ndescription: Cite.\n---\n",
        )],
        ..bare()
    };
    assert_eq!(check(&quoted)[0].code, "claude-managed-agents/skill-name");
}
