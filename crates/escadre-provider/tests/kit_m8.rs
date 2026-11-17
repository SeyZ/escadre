//! The kit the M8 workspace providers share (M8 spec §2.2, §2.3, §2.5, §2.7, §3.3): front
//! matter, paths, rights, workspace files and ids, the `inspect` helpers, and a case-insensitive
//! `MemoryFs`.

use std::collections::{BTreeMap, BTreeSet};

use escadre_provider::kit::import::read_or_row;
use escadre_provider::kit::inspect::{
    first_apply, is_recorded, non_empty, other_skills, recorded_under,
};
use escadre_provider::kit::paths::{self, HomeVar};
use escadre_provider::kit::rights::{self, Level};
use escadre_provider::kit::skills::{
    self, FrontMatterProblem, NameRule, SkillFrontMatter, split_front_matter,
};
use escadre_provider::kit::walk;
use escadre_provider::kit::workspace::{self, Layout, Shape, Target};
use escadre_provider::testing::{MemoryFs, NoFiles};
use escadre_provider::{
    AgentSpec, BuiltinRight, Diagnostic, EntryKind, Error, FileSystem, InspectState, PathSegment,
    ProviderContext, Resource, Right, Rights, SkillFile, SkillSpec, Sources, ToolSpec,
};
use indexmap::IndexMap;
use serde_json::json;

const HOME: &str = "/home/me";
const W: &str = "/home/me/agents/reviewer";
const SKILL_MD: &str = "---\nname: code-review\ndescription: Review a pull request for bugs and missing tests.\n---\n# Code review\n";

fn ctx(fs: &MemoryFs) -> ProviderContext<'_> {
    ProviderContext {
        fs,
        home: HOME.into(),
        env: BTreeMap::new(),
        env_present: BTreeSet::new(),
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
    }
}

fn skill(name: &str, skill_md: Option<&str>) -> SkillSpec {
    let mut files = Vec::new();
    if let Some(content) = skill_md {
        files.push(SkillFile {
            path: "SKILL.md".into(),
            content: content.into(),
        });
    }
    files.push(SkillFile {
        path: "examples/one.md".into(),
        content: "Look for tests.\n".into(),
    });
    files.sort_by(|a, b| a.path.cmp(&b.path));
    SkillSpec {
        name: name.into(),
        files,
    }
}

fn mcp(tool: &str, name: &str) -> Right {
    Right::Mcp {
        tool: tool.into(),
        name: name.into(),
    }
}

fn builtin(right: BuiltinRight) -> Right {
    Right::Builtin(right)
}

fn tool(name: &str) -> ToolSpec {
    ToolSpec::Stdio {
        name: name.into(),
        command: "npx".into(),
        args: vec![],
        env: IndexMap::new(),
    }
}

fn reviewer() -> AgentSpec {
    AgentSpec {
        name: "reviewer".into(),
        provider: "cursor".into(),
        workspace: Some(W.into()),
        role: "You review pull requests.\n".into(),
        ..AgentSpec::default()
    }
}

fn on_skill(i: usize) -> Vec<PathSegment> {
    vec![
        "agents".into(),
        "reviewer".into(),
        "skills".into(),
        i.into(),
    ]
}

fn row(message: &str, fix: &str, i: usize) -> Diagnostic {
    Diagnostic::error("cursor/skill-front-matter", message)
        .with_fix(fix)
        .with_agent("reviewer")
        .with_path(on_skill(i))
}

#[test]
fn reads_name_description_and_the_other_top_level_keys_as_strings() {
    let text = "---\nname: code-review\ndescription: >\n  Review a pull request\n  for bugs.\ntype: \"prompt\"\ntags: [review, tests]\nversion: 2\n---\n# Code review\n";
    assert_eq!(
        skills::front_matter(&skill("code-review", Some(text))),
        Ok(SkillFrontMatter {
            name: Some("code-review".into()),
            description: Some("Review a pull request for bugs.\n".into()),
            other: vec![
                ("type".into(), "prompt".into()),
                ("tags".into(), String::new()),
                ("version".into(), "2".into()),
            ],
        })
    );
    // Windows line ends, and a value that isn't a string.
    let text = "---\r\nname: lint\r\ndescription: [a]\r\n---\r\n";
    assert_eq!(
        skills::front_matter(&skill("lint", Some(text))),
        Ok(SkillFrontMatter {
            name: Some("lint".into()),
            description: None,
            other: vec![],
        })
    );
}

#[test]
fn treats_empty_and_null_values_as_missing() {
    for text in [
        "---\n---\n",
        "---\nname: \"\"\ndescription:\n---\n",
        "---\nname: ~\ndescription: null\n---\n",
        "---\nname: '  '\ndescription: NULL\n---\n",
        "---\n- name: code-review\n---\n",
    ] {
        assert_eq!(
            skills::front_matter(&skill("code-review", Some(text))),
            Ok(SkillFrontMatter::default()),
            "{text:?}"
        );
    }
}

#[test]
fn knows_a_skill_without_front_matter() {
    for skill_md in [
        None,
        Some("# Code review\n"),
        Some("\n---\nname: code-review\n---\n"),
        Some("---\nname: code-review\n"),
        Some("--- \nname: code-review\n---\n"),
    ] {
        assert_eq!(
            skills::front_matter(&skill("code-review", skill_md)),
            Err(FrontMatterProblem::Missing),
            "{skill_md:?}"
        );
    }
}

#[test]
fn gives_the_line_and_column_of_front_matter_that_doesn_t_parse_in_lines_of_skill_md() {
    // §2.7's example: a quote that never closes, where it opens.
    let text = "---\nname: \"code-review\ndescription: x\n---\n";
    assert_eq!(
        skills::front_matter(&skill("code-review", Some(text))),
        Err(FrontMatterProblem::Invalid { line: 2, column: 7 })
    );
    let text = "---\nname: code-review\ndescription: [Review\n---\n";
    assert_eq!(
        skills::front_matter(&skill("code-review", Some(text))),
        Err(FrontMatterProblem::Invalid { line: 4, column: 1 })
    );
    let text = "---\nname: code: review\n---\n";
    assert_eq!(
        skills::front_matter(&skill("code-review", Some(text))),
        Err(FrontMatterProblem::Invalid {
            line: 2,
            column: 11
        })
    );
}

#[test]
fn splits_front_matter_from_the_rest_of_a_file() {
    assert_eq!(
        split_front_matter("---\ntitle: x\n---\nBody.\n"),
        Some(("title: x\n", "Body.\n"))
    );
    assert_eq!(
        split_front_matter("---\r\na: 1\r\n---\r\n"),
        Some(("a: 1\r\n", ""))
    );
    assert_eq!(split_front_matter("---\n---"), Some(("", "")));
    assert_eq!(split_front_matter("Body.\n---\n"), None);
    assert_eq!(split_front_matter("---\nunclosed\n"), None);
}

#[test]
fn gives_the_front_matter_rows_of_every_skill_in_skills_order() {
    let agent = AgentSpec {
        skills: vec![
            skill("code-review", Some("# Code review\n")),
            skill("lint", Some("---\nname: review\n---\n")),
            skill(
                "notes",
                Some("---\nname: notes\ndescription: Notes.\n---\n"),
            ),
            skill("broken", Some("---\nname: code: review\n---\n")),
            skill("empty", Some("---\n---\n")),
        ],
        sources: Sources {
            skills: vec![
                "./skills/code-review".into(),
                "skills/lint/".into(),
                "./skills/notes".into(),
                "./skills/broken".into(),
                "../shared/empty".into(),
            ],
            ..Sources::default()
        },
        ..reviewer()
    };
    let no_name = |md: &str, folder: &str, i| {
        row(
            &format!("{md} has no name in its front matter, and cursor needs one"),
            &format!("add name: {folder} to its front matter"),
            i,
        )
    };
    let no_description = |md: &str, i| {
        row(
            &format!("{md} has no description in its front matter, and cursor needs one"),
            "add description: <one line> to its front matter",
            i,
        )
    };
    assert_eq!(
        skills::check("cursor", &agent, NameRule::Folder),
        vec![
            row(
                "./skills/code-review/SKILL.md has no front matter, and cursor needs its name and description",
                "start it with front matter holding name: code-review and a description",
                0
            ),
            no_description("skills/lint/SKILL.md", 1),
            row(
                "skills/lint/SKILL.md is named \"review\", but cursor needs the folder's name, \"lint\"",
                "set name: lint",
                1
            ),
            row(
                "can't read the front matter of ./skills/broken/SKILL.md: line 2, column 11",
                "fix that line",
                3
            ),
            no_name("../shared/empty/SKILL.md", "empty", 4),
            no_description("../shared/empty/SKILL.md", 4),
        ]
    );
    // Without the folder-name rule, a name that isn't the folder's is fine.
    let pi: Vec<String> = skills::check("pi", &agent, NameRule::Any)
        .into_iter()
        .map(|d| d.message)
        .collect();
    assert_eq!(
        pi,
        [
            "./skills/code-review/SKILL.md has no front matter, and pi needs its name and description",
            "skills/lint/SKILL.md has no description in its front matter, and pi needs one",
            "can't read the front matter of ./skills/broken/SKILL.md: line 2, column 11",
            "../shared/empty/SKILL.md has no name in its front matter, and pi needs one",
            "../shared/empty/SKILL.md has no description in its front matter, and pi needs one",
        ]
    );
}

#[test]
fn gives_section_2_7_s_four_front_matter_rows_verbatim() {
    let rows = |skill_md: &str| {
        let agent = AgentSpec {
            skills: vec![skill("code-review", Some(skill_md))],
            sources: Sources {
                skills: vec!["./skills/code-review".into()],
                ..Sources::default()
            },
            ..reviewer()
        };
        skills::check("opencode", &agent, NameRule::Folder)
            .into_iter()
            .map(|d| (d.message, d.fix.unwrap_or_default()))
            .collect::<Vec<_>>()
    };
    let row = |message: &str, fix: &str| vec![(message.to_string(), fix.to_string())];
    assert_eq!(
        rows("# Code review\n"),
        row(
            "./skills/code-review/SKILL.md has no front matter, and opencode needs its name and description",
            "start it with front matter holding name: code-review and a description"
        )
    );
    assert_eq!(
        rows("---\nname: code-review\n---\n"),
        row(
            "./skills/code-review/SKILL.md has no description in its front matter, and opencode needs one",
            "add description: <one line> to its front matter"
        )
    );
    assert_eq!(
        rows("---\ndescription: Review a pull request for bugs and missing tests.\n---\n"),
        row(
            "./skills/code-review/SKILL.md has no name in its front matter, and opencode needs one",
            "add name: code-review to its front matter"
        )
    );
    assert_eq!(
        rows(
            "---\nname: review\ndescription: Review a pull request for bugs and missing tests.\n---\n"
        ),
        row(
            "./skills/code-review/SKILL.md is named \"review\", but opencode needs the folder's name, \"code-review\"",
            "set name: code-review"
        )
    );
    assert_eq!(
        rows("---\nname: \"code-review\ndescription: x\n---\n"),
        row(
            "can't read the front matter of ./skills/code-review/SKILL.md: line 2, column 7",
            "fix that line"
        )
    );
    assert!(rows(SKILL_MD).is_empty());
    // The name is written as a JSON string, so a quote in it stays balanced.
    assert_eq!(
        rows("---\nname: re\"view\ndescription: x\n---\n")[0].0,
        "./skills/code-review/SKILL.md is named \"re\\\"view\", but opencode needs the folder's name, \"code-review\""
    );
}

#[test]
fn names_skills_by_their_folder_under_skills_when_escadre_yaml_s_paths_aren_t_known() {
    let agent = AgentSpec {
        skills: vec![skill("code-review", None)],
        ..reviewer()
    };
    assert_eq!(skills::skill_md(&agent, 0), "./skills/code-review/SKILL.md");
    assert_eq!(
        skills::check("opencode", &agent, NameRule::Folder)[0].message,
        "./skills/code-review/SKILL.md has no front matter, and opencode needs its name and description"
    );
}

#[test]
fn abbreviates_the_home_in_paths() {
    // One `tilde`, path first (R2): a swapped call gives the home back unchanged.
    assert_eq!(
        paths::tilde("/home/me/.gemini/GEMINI.md", HOME),
        "~/.gemini/GEMINI.md"
    );
    assert_eq!(paths::tilde("/home/me", "/home/me/"), "~");
    assert_eq!(paths::tilde("/home/meow/x", HOME), "/home/meow/x");
    assert_eq!(paths::tilde("/etc/x", HOME), "/etc/x");
    assert_eq!(paths::tilde("/etc/x", ""), "/etc/x");
    assert_eq!(
        escadre_provider::kit::detect::tilde("/home/me/.codex", HOME),
        "~/.codex"
    );
}

#[test]
fn shows_system_paths_without_the_system_root() {
    let fs = MemoryFs::new();
    let rooted = ProviderContext {
        system_root: "/sys-root/m8".into(),
        ..ctx(&fs)
    };
    assert_eq!(
        paths::shown(&rooted, "/sys-root/m8/etc/gemini-cli/settings.json"),
        "/etc/gemini-cli/settings.json"
    );
    assert_eq!(paths::shown(&rooted, "/sys-root/m8"), "/");
    assert_eq!(
        paths::shown(&rooted, "/sys-root/m8x/etc"),
        "/sys-root/m8x/etc"
    );
    assert_eq!(
        paths::shown(&rooted, "/home/me/.gemini/settings.json"),
        "~/.gemini/settings.json"
    );
    assert_eq!(paths::shown(&ctx(&fs), "/etc/opencode"), "/etc/opencode");
}

#[test]
fn joins_system_paths_to_the_system_root() {
    let fs = MemoryFs::new();
    assert_eq!(paths::system(&ctx(&fs), "/etc/opencode"), "/etc/opencode");
    let rooted = ProviderContext {
        system_root: "/sys-root".into(),
        ..ctx(&fs)
    };
    assert_eq!(
        paths::system(&rooted, "/etc/opencode"),
        "/sys-root/etc/opencode"
    );
    assert_eq!(
        paths::system(
            &rooted,
            "/Library/Application Support/GeminiCli/settings.json"
        ),
        "/sys-root/Library/Application Support/GeminiCli/settings.json"
    );
    assert_eq!(paths::join("/", ".git"), "/.git");
    assert_eq!(paths::join(W, "AGENTS.md"), format!("{W}/AGENTS.md"));
}

#[test]
fn lists_a_workspace_s_ancestors_nearest_first_ending_at_the_root() {
    let up = ["/home/me/agents", "/home/me", "/home", "/"];
    assert_eq!(paths::ancestors(W), up);
    assert_eq!(paths::ancestors(&format!("{W}/")), up);
    assert_eq!(paths::ancestors("/w"), ["/"]);
    assert!(paths::ancestors("/").is_empty());
}

#[test]
fn finds_the_repository_root_through_exists() {
    let fs = MemoryFs::new();
    assert_eq!(paths::repo_root(&fs, W), Ok(None));
    fs.set_dir("/home/.git");
    assert_eq!(paths::repo_root(&fs, W), Ok(Some("/home".into())));
    // A worktree's `.git` is a file.
    fs.set(
        "/home/me/agents/.git",
        "gitdir: /src/.git/worktrees/agents\n",
    );
    assert_eq!(paths::repo_root(&fs, W), Ok(Some("/home/me/agents".into())));
    fs.set_dir(&format!("{W}/.git"));
    assert_eq!(paths::repo_root(&fs, W), Ok(Some(W.into())));
    assert_eq!(
        paths::repo_root(&MemoryFs::case_insensitive(), "/"),
        Ok(None)
    );
}

#[test]
fn lists_the_ancestors_up_to_the_repository_root() {
    assert_eq!(
        paths::up_to(W, Some("/home/me/agents")),
        ["/home/me/agents"]
    );
    assert_eq!(
        paths::up_to(W, Some("/home")),
        ["/home/me/agents", "/home/me", "/home"]
    );
    assert_eq!(paths::up_to(W, Some("/")).len(), 4);
    assert!(paths::up_to(W, None).is_empty());
    assert!(paths::up_to(W, Some(W)).is_empty());
    assert!(paths::up_to(W, Some("/srv")).is_empty());
}

#[test]
fn reads_home_variables_trimmed_with_tilde_expanded() {
    let fs = MemoryFs::new();
    let with = |value: &str| {
        let ctx = ProviderContext {
            env: BTreeMap::from([("PI_CODING_AGENT_DIR".to_string(), value.to_string())]),
            ..ctx(&fs)
        };
        paths::home_var(&ctx, "PI_CODING_AGENT_DIR")
    };
    assert_eq!(
        with("  /opt/pi/agent/ \n"),
        HomeVar::Path("/opt/pi/agent".into())
    );
    assert_eq!(with("~/pi"), HomeVar::Path("/home/me/pi".into()));
    assert_eq!(with("~"), HomeVar::Path("/home/me".into()));
    assert_eq!(with("/"), HomeVar::Path("/".into()));
    assert_eq!(with("pi/agent"), HomeVar::Relative);
    assert_eq!(with("~other/pi"), HomeVar::Relative);
    assert_eq!(with("$HOME/pi"), HomeVar::Relative);
    assert_eq!(with(""), HomeVar::Unset);
    assert_eq!(with("  "), HomeVar::Unset);
    assert_eq!(
        paths::home_var(&ctx(&fs), "PI_CODING_AGENT_DIR"),
        HomeVar::Unset
    );
    // Without a home, `~` can't be expanded: it fails closed.
    for value in ["~/pi", "~"] {
        let homeless = ProviderContext {
            home: String::new(),
            env: BTreeMap::from([("PI_CODING_AGENT_DIR".to_string(), value.to_string())]),
            ..ctx(&fs)
        };
        assert_eq!(
            paths::home_var(&homeless, "PI_CODING_AGENT_DIR"),
            HomeVar::Relative,
            "{value}"
        );
    }
}

#[test]
fn exists_finds_agents_md_as_agents_md_on_a_case_insensitive_fs_but_the_exact_name_check_doesn_t() {
    let fs = MemoryFs::case_insensitive();
    fs.set(&format!("{W}/AGENTS.md"), "x");
    assert!(fs.exists(&format!("{W}/Agents.md")).unwrap());
    assert!(!paths::has_exact_name(&fs, W, "Agents.md").unwrap());
    assert!(paths::has_exact_name(&fs, W, "AGENTS.md").unwrap());
    assert_eq!(
        paths::exact_names(
            &fs,
            W,
            &["AGENTS.override.md", "AGENTS.md", "AGENTS.MD", "agents.md"]
        )
        .unwrap(),
        ["AGENTS.md"]
    );
    assert!(!paths::has_exact_name(&fs, "/nowhere", "AGENTS.md").unwrap());
    // A case-sensitive one doesn't find it at all.
    let exact = MemoryFs::new();
    exact.set(&format!("{W}/AGENTS.md"), "x");
    assert!(!exact.exists(&format!("{W}/Agents.md")).unwrap());
}

#[test]
fn ignores_ascii_case_in_lookups_and_keeps_names_as_stored() {
    let fs = MemoryFs::case_insensitive();
    fs.set("/w/.Agents/skills/lint/SKILL.md", "old");
    fs.set_dir("/w/Empty");
    assert_eq!(
        fs.read("/W/.agents/SKILLS/lint/skill.md").unwrap(),
        Some("old".into())
    );
    fs.write("/w/.agents/skills/LINT/skill.md", "new").unwrap();
    fs.write("/w/.agents/skills/lint/notes.md", "n").unwrap();
    assert_eq!(
        fs.files(),
        BTreeMap::from([
            (
                "/w/.Agents/skills/lint/SKILL.md".to_string(),
                "new".to_string()
            ),
            (
                "/w/.Agents/skills/lint/notes.md".to_string(),
                "n".to_string()
            ),
        ])
    );
    assert_eq!(
        fs.list_dir("/W").unwrap(),
        Some(vec![".Agents".to_string(), "Empty".to_string()])
    );
    assert_eq!(
        fs.entries("/w/.agents/skills/Lint")
            .unwrap()
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect::<Vec<_>>(),
        ["SKILL.md", "notes.md"]
    );
    assert!(fs.exists("/w/empty").unwrap());
    fs.remove("/W/.AGENTS/skills/lint/NOTES.md", None).unwrap();
    assert_eq!(fs.read("/w/.Agents/skills/lint/notes.md").unwrap(), None);
    // Operations keep the path they were given.
    assert_eq!(
        fs.ops(),
        [
            "write /w/.agents/skills/LINT/skill.md",
            "write /w/.agents/skills/lint/notes.md",
            "remove /W/.AGENTS/skills/lint/NOTES.md"
        ]
    );
}

#[test]
fn finds_the_list_each_right_is_in_and_what_an_unlisted_per_tool_right_follows() {
    let rights = Rights {
        allow: vec![builtin(BuiltinRight::FilesRead), mcp("github", "*")],
        ask: vec![mcp("github", "add_issue_comment")],
        deny: vec![builtin(BuiltinRight::Shell), mcp("docs", "*")],
    };
    let shell = builtin(BuiltinRight::Shell);
    assert_eq!(rights::level(&rights, &shell), Level::Deny);
    assert_eq!(
        rights::level(&rights, &builtin(BuiltinRight::FilesRead)),
        Level::Allow
    );
    assert_eq!(
        rights::level(&rights, &mcp("github", "add_issue_comment")),
        Level::Ask
    );
    let merge = mcp("github", "merge_pull_request");
    assert_eq!(rights::level(&rights, &merge), Level::Unlisted);
    assert_eq!(rights::effective(&rights, &merge), Level::Allow);
    assert_eq!(
        rights::effective(&rights, &mcp("docs", "search")),
        Level::Deny
    );
    assert_eq!(
        rights::effective(&rights, &mcp("jira", "*")),
        Level::Unlisted
    );
    assert_eq!(
        rights::effective(&rights, &builtin(BuiltinRight::WebFetch)),
        Level::Unlisted
    );
    assert_eq!(
        [Level::Allow, Level::Ask, Level::Deny, Level::Unlisted].map(Level::list),
        [Some("allow"), Some("ask"), Some("deny"), None]
    );
    assert_eq!(rights::text(&shell), "shell");
    assert_eq!(rights::text(&mcp("github", "*")), "github.*");
    assert_eq!(
        rights::text(&mcp("github", "get_pull_request")),
        "github.get_pull_request"
    );
}

#[test]
fn orders_levels_allow_ask_deny_and_never_compares_unlisted() {
    assert!(Level::Allow < Level::Ask && Level::Ask < Level::Deny && Level::Allow < Level::Deny);
    assert!(Level::Deny > Level::Ask && Level::Deny >= Level::Deny);
    for listed in [Level::Allow, Level::Ask, Level::Deny] {
        assert_eq!(Level::Unlisted.partial_cmp(&listed), None);
        assert_eq!(listed.partial_cmp(&Level::Unlisted), None);
    }
    assert!(Level::Unlisted <= Level::Unlisted);
}

#[test]
fn lists_unlisted_rights_built_ins_first_then_each_tool_s_wildcard() {
    let agent = AgentSpec {
        tools: vec![tool("github"), tool("docs"), tool("jira")],
        rights: Rights {
            allow: vec![
                builtin(BuiltinRight::FilesRead),
                builtin(BuiltinRight::WebSearch),
                mcp("github", "get_pull_request"),
            ],
            ask: vec![builtin(BuiltinRight::FilesWrite)],
            deny: vec![mcp("docs", "*")],
        },
        ..reviewer()
    };
    assert_eq!(
        rights::unlisted(&agent),
        [
            builtin(BuiltinRight::Shell),
            builtin(BuiltinRight::WebFetch),
            mcp("github", "*"),
            mcp("jira", "*"),
        ]
    );
    let none = AgentSpec {
        tools: vec![tool("github")],
        ..reviewer()
    };
    assert_eq!(
        rights::unlisted(&none),
        [
            builtin(BuiltinRight::Shell),
            builtin(BuiltinRight::FilesRead),
            builtin(BuiltinRight::FilesWrite),
            builtin(BuiltinRight::WebFetch),
            builtin(BuiltinRight::WebSearch),
            mcp("github", "*"),
        ]
    );
}

#[test]
fn lists_the_asked_and_denied_rights_shell_commands_can_get_around() {
    let rights = Rights {
        allow: vec![
            builtin(BuiltinRight::Shell),
            builtin(BuiltinRight::FilesRead),
        ],
        ask: vec![builtin(BuiltinRight::WebFetch), mcp("github", "*")],
        deny: vec![
            builtin(BuiltinRight::WebSearch),
            builtin(BuiltinRight::FilesWrite),
        ],
    };
    assert_eq!(
        rights::bypassed(&rights),
        [
            builtin(BuiltinRight::FilesWrite),
            builtin(BuiltinRight::WebFetch),
            builtin(BuiltinRight::WebSearch),
        ]
    );
    assert!(rights::bypassed(&Rights::default()).is_empty());
}

#[test]
fn writes_the_instruction_file_with_escadre_s_header_and_one_trailing_newline() {
    let expected =
        "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nYou review pull requests.\n";
    assert_eq!(
        workspace::instruction("You review pull requests.\n"),
        expected
    );
    assert_eq!(
        workspace::instruction("You review pull requests.\n\n\n"),
        expected
    );
    assert_eq!(
        workspace::instruction("You review pull requests."),
        expected
    );
}

#[test]
fn writes_json_files_as_serde_json_pretty_prints_them_with_a_newline() {
    let value = json!({ "general": { "defaultApprovalMode": "default" }, "mcpServers": { "github": { "args": ["-y"] } } });
    let text = workspace::json(&value);
    assert_eq!(
        text,
        "{\n  \"general\": {\n    \"defaultApprovalMode\": \"default\"\n  },\n  \"mcpServers\": {\n    \"github\": {\n      \"args\": [\n        \"-y\"\n      ]\n    }\n  }\n}\n"
    );
    assert_eq!(text, serde_json::to_string_pretty(&value).unwrap() + "\n");
}

#[test]
fn renders_files_and_skill_trees_as_file_ids_under_the_workspace() {
    assert_eq!(
        workspace::file(W, ".cursor/cli.json", "{}\n".into()),
        Resource {
            id: format!("file:{W}/.cursor/cli.json"),
            label: ".cursor/cli.json".into(),
            content: "{}\n".into(),
            channel: None,
            uploads: Vec::new(),
        }
    );
    let skills = [
        skill("code-review", Some(SKILL_MD)),
        skill("lint", Some("---\n---\n")),
    ];
    let rendered: Vec<(String, String)> = workspace::skill_files(W, ".cursor/skills", &skills)
        .into_iter()
        .map(|r| (r.id, r.label))
        .collect();
    let at = |label: &str| (format!("file:{W}/{label}"), label.to_string());
    assert_eq!(
        rendered,
        [
            at(".cursor/skills/code-review/SKILL.md"),
            at(".cursor/skills/code-review/examples/one.md"),
            at(".cursor/skills/lint/SKILL.md"),
            at(".cursor/skills/lint/examples/one.md"),
        ]
    );
}

const CURSOR: Layout = Layout {
    provider: "cursor",
    shapes: &[
        Shape::File("AGENTS.md"),
        Shape::File(".cursor/cli.json"),
        Shape::File(".cursor/mcp.json"),
        Shape::Skills(".cursor/skills"),
    ],
};

/// Kimi's agent file is a one-component `.md` file under a dot directory.
const KIMI: Layout = Layout {
    provider: "kimi",
    shapes: &[
        Shape::Named {
            dir: ".kimi-code/agents",
            extension: ".md",
        },
        Shape::File(".kimi-code/mcp.json"),
        Shape::File(".kimi-code/.gitignore"),
        Shape::Skills(".kimi-code/skills"),
    ],
};

#[test]
fn owns_file_ids_of_the_shapes_a_provider_declares_and_nothing_else() {
    for id in [
        "file:/home/me/agents/reviewer/AGENTS.md",
        "file:/w/.cursor/cli.json",
        "file:/w/.cursor/mcp.json",
        "file:/w/.cursor/skills/code-review/SKILL.md",
        "file:/w/.cursor/skills/code-review/examples/one.md",
    ] {
        assert!(CURSOR.owns(id), "{id}");
    }
    for id in [
        "/w/AGENTS.md",
        "mem:/w/AGENTS.md",
        "file:w/AGENTS.md",
        "file:/AGENTS.md",
        "file:/w/agents.md",
        "file:/w/CLAUDE.md",
        "file:/w/AGENTS.md/",
        "file:/w//AGENTS.md",
        "file:/w/./AGENTS.md",
        "file:/w/../AGENTS.md",
        "file:/w/.cursor/skills/code-review",
        "file:/w/.cursor/skills/SKILL.md",
        "file:/w/.cursor/skills/../../../.bashrc",
        "file:/w/.cursor/skills/x/../../cli.json",
        "file:/w/.cursor/rules/style.mdc",
        "file:/home/me/.bashrc",
        "file:/home/me/.codex/config.toml#escadre:reviewer",
    ] {
        assert!(!CURSOR.owns(id), "{id}");
    }
    assert!(KIMI.owns("file:/w/.kimi-code/agents/reviewer.md"));
    assert!(KIMI.owns("file:/w/.kimi-code/.gitignore"));
    for id in [
        "file:/w/.kimi-code/agents/.md",
        "file:/w/.kimi-code/agents/reviewer.txt",
        "file:/w/.kimi-code/agents/x/reviewer.md",
        "file:/w/.kimi-code/reviewer.md",
        "file:/w/AGENTS.md",
    ] {
        assert!(!KIMI.owns(id), "{id}");
    }
}

#[test]
fn prunes_up_to_the_workspace_below_a_dot_directory_and_not_at_its_root() {
    let target = |layout: &Layout, id: &'static str| layout.target(id).unwrap();
    assert_eq!(
        target(&CURSOR, "file:/home/me/agents/reviewer/AGENTS.md"),
        Target {
            path: "/home/me/agents/reviewer/AGENTS.md",
            prune_up_to: None
        }
    );
    assert_eq!(
        target(&CURSOR, "file:/w/.cursor/cli.json"),
        Target {
            path: "/w/.cursor/cli.json",
            prune_up_to: Some("/w")
        }
    );
    assert_eq!(
        target(
            &CURSOR,
            "file:/w/.cursor/skills/code-review/examples/one.md"
        )
        .prune_up_to,
        Some("/w")
    );
    assert_eq!(
        target(&KIMI, "file:/w/.kimi-code/agents/reviewer.md"),
        Target {
            path: "/w/.kimi-code/agents/reviewer.md",
            prune_up_to: Some("/w")
        }
    );
}

#[test]
fn recovers_the_deepest_workspace_a_path_allows_when_it_holds_the_skills_directory_s_name() {
    let prune = |id: &str| CURSOR.target(id).unwrap().prune_up_to.map(str::to_string);
    // `W` itself is under a `.cursor/skills` directory.
    assert_eq!(
        prune("file:/home/me/.cursor/skills/x/.cursor/skills/review/SKILL.md"),
        Some("/home/me/.cursor/skills/x".into())
    );
    // A skill's own files hold the name, with a file right under it: only one reading fits.
    assert_eq!(
        prune("file:/home/me/agents/r/.cursor/skills/review/examples/.cursor/skills/a.md"),
        Some("/home/me/agents/r".into())
    );
    // Both readings fit: the deeper workspace, so pruning never goes above the real one.
    assert_eq!(
        prune("file:/a/.cursor/skills/b/.cursor/skills/c/d.md"),
        Some("/a/.cursor/skills/b".into())
    );
    // An `AGENTS.md` in a skill, or at the root of a workspace inside a skills directory.
    assert_eq!(prune("file:/a/.cursor/skills/b/AGENTS.md"), None);
}

#[test]
fn reads_writes_and_removes_only_the_ids_it_owns() {
    let fs = MemoryFs::new();
    let ctx = ctx(&fs);
    let resource = workspace::file(W, ".cursor/cli.json", "{}\n".into());
    CURSOR.write(&resource, &ctx).unwrap();
    assert_eq!(CURSOR.read(&resource.id, &ctx), Ok(Some("{}\n".into())));
    CURSOR.remove(&resource.id, &ctx).unwrap();
    assert_eq!(CURSOR.read(&resource.id, &ctx), Ok(None));
    assert_eq!(
        fs.ops(),
        [
            format!("write {W}/.cursor/cli.json"),
            format!("remove {W}/.cursor/cli.json")
        ]
    );
    let foreign = "file:/home/me/.bashrc";
    let refused = Err(Error::Message(format!("cursor doesn't manage {foreign}")));
    assert_eq!(CURSOR.read(foreign, &ctx), refused);
    let resource = Resource {
        id: foreign.into(),
        ..resource
    };
    assert_eq!(CURSOR.write(&resource, &ctx).map(|_| None), refused);
    assert_eq!(CURSOR.remove(foreign, &ctx).map(|_| None), refused);
    assert_eq!(fs.ops().len(), 2);
    // A listing reads a workspace file the same way: a read that fails is a row on that
    // candidate, and its id stays in `files` so the adoption check still sees it (R14).
    let (mut files, mut rows) = (Vec::new(), Vec::new());
    assert_eq!(
        read_or_row(&NoFiles, "/w", "AGENTS.md", &mut files, &mut rows),
        None
    );
    assert_eq!(files, ["file:/w/AGENTS.md"]);
    assert_eq!(rows, [walk::unreadable("AGENTS.md", EntryKind::File)]);
    fs.set("/w/AGENTS.md", "x");
    let mut files = Vec::new();
    assert_eq!(
        read_or_row(&fs, "/w", "AGENTS.md", &mut files, &mut rows),
        Some(Some("x".into()))
    );
    assert_eq!(
        read_or_row(&fs, "/w", "CLAUDE.md", &mut files, &mut rows),
        Some(None)
    );
    assert_eq!(files, ["file:/w/AGENTS.md"]);
    assert_eq!(rows.len(), 1);
}

fn with_state(fs: &MemoryFs, state: Option<InspectState>) -> ProviderContext<'_> {
    ProviderContext { state, ..ctx(fs) }
}

#[test]
fn knows_the_first_apply_from_state() {
    let fs = MemoryFs::new();
    assert!(first_apply(&with_state(&fs, None)));
    assert!(first_apply(&with_state(&fs, Some(InspectState::default()))));
    let managed = InspectState {
        managed: true,
        recorded: BTreeSet::new(),
    };
    assert!(!first_apply(&with_state(&fs, Some(managed))));
}

#[test]
fn knows_the_files_state_records_as_provider_ids() {
    let fs = MemoryFs::new();
    let ctx = with_state(
        &fs,
        Some(InspectState {
            managed: false,
            recorded: BTreeSet::from([
                format!("file:{W}/AGENTS.md"),
                format!("file:{W}/.agents/skills/lint/SKILL.md"),
                format!("ssh://ci/file:{W}/CLAUDE.md"),
            ]),
        }),
    );
    assert!(is_recorded(&ctx, &format!("{W}/AGENTS.md")));
    assert!(!is_recorded(&ctx, &format!("{W}/CLAUDE.md")));
    assert!(recorded_under(&ctx, &format!("{W}/.agents/skills/lint")));
    assert!(recorded_under(&ctx, &format!("{W}/.agents/skills/")));
    assert!(!recorded_under(&ctx, &format!("{W}/.agents/skills/li")));
    assert!(!recorded_under(&ctx, &format!("{W}/AGENTS.md")));
    let none = with_state(&fs, None);
    assert!(!is_recorded(&none, &format!("{W}/AGENTS.md")));
    assert!(!recorded_under(&none, W));
}

#[test]
fn finds_non_empty_files_by_their_exact_name() {
    let fs = MemoryFs::case_insensitive();
    fs.set("/home/me/.gemini/GEMINI.md", " \n\t\n");
    fs.set("/home/me/.kimi-code/AGENTS.md", "Be terse.\n");
    fs.set("/home/me/.agents/AGENTS.md/notes.txt", "a directory");
    assert!(!non_empty(&fs, "/home/me/.gemini", "GEMINI.md").unwrap());
    assert!(non_empty(&fs, "/home/me/.kimi-code", "AGENTS.md").unwrap());
    assert!(!non_empty(&fs, "/home/me/.kimi-code", "agents.md").unwrap());
    assert!(!non_empty(&fs, "/home/me/.agents", "AGENTS.md").unwrap());
    assert!(!non_empty(&fs, "/nowhere", "AGENTS.md").unwrap());
}

#[test]
fn reports_the_skills_escadre_yaml_doesn_t_describe_except_its_own_and_recorded_ones() {
    let fs = MemoryFs::new();
    let skills = format!("{W}/.agents/skills");
    for folder in ["code-review", "lint", "old", "zeta"] {
        fs.set(&format!("{skills}/{folder}/SKILL.md"), SKILL_MD);
    }
    fs.set(&format!("{skills}/README.md"), "Notes.\n");
    fs.set_symlink(&format!("{skills}/linked"), "/srv/skills/linked");
    fs.set("/home/me/.agents/skills/deploy/SKILL.md", SKILL_MD);
    fs.set_dir("/home/me/agents/.claude/skills/empty");
    fs.set_dir("/home/me/.gemini/skills");
    let ctx = with_state(
        &fs,
        Some(InspectState {
            managed: true,
            recorded: BTreeSet::from([format!("file:{skills}/old/SKILL.md")]),
        }),
    );
    let agent = AgentSpec {
        skills: vec![skill("code-review", Some(SKILL_MD))],
        ..reviewer()
    };
    let code = "gemini-cli/other-skills";
    let warning = |message: &str| {
        Some(
            Diagnostic::warning(code, message)
                .with_fix("remove them, or add them to escadre.yaml")
                .with_agent("reviewer")
                .with_path(vec!["agents".into(), "reviewer".into()]),
        )
    };
    assert_eq!(
        other_skills(code, &ctx, &agent, &skills, &agent.skills),
        Ok(warning(
            ".agents/skills in reviewer's workspace adds skills escadre.yaml doesn't describe: linked, lint, zeta"
        ))
    );
    assert_eq!(
        other_skills(code, &ctx, &agent, &skills, &[]),
        Ok(warning(
            ".agents/skills in reviewer's workspace adds skills escadre.yaml doesn't describe: code-review, linked, lint, zeta"
        ))
    );
    assert_eq!(
        other_skills(code, &ctx, &agent, "/home/me/.agents/skills", &agent.skills),
        Ok(warning(
            "~/.agents/skills adds skills escadre.yaml doesn't describe: deploy"
        ))
    );
    assert_eq!(
        other_skills(code, &ctx, &agent, "/home/me/agents/.claude/skills", &[]),
        Ok(warning(
            "~/agents/.claude/skills adds skills escadre.yaml doesn't describe: empty"
        ))
    );
    assert_eq!(
        other_skills(code, &ctx, &agent, "/home/me/.gemini/skills", &[]),
        Ok(None)
    );
    assert_eq!(
        other_skills(code, &ctx, &agent, "/home/me/.nowhere/skills", &[]),
        Ok(None)
    );
}
