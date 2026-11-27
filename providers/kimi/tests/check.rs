//! `check` (M8 spec §8.6, §8.7, §2.7): every row on its own, with its exact message, fix and
//! path. The rights rows are in `rights.rs`, the `kimi/variable` rows in `tools.rs`.

mod common;

use common::*;
use escadre_kimi::Kimi;
use escadre_provider::{AgentSpec, Budget, Diagnostic, PathSegment, Provider, Sources};

fn at(rest: &[&str]) -> Vec<PathSegment> {
    ["agents", "reviewer"]
        .iter()
        .chain(rest)
        .map(|key| PathSegment::from(*key))
        .collect()
}

fn skill_at(i: usize) -> Vec<PathSegment> {
    let mut path = at(&["skills"]);
    path.push(PathSegment::Index(i));
    path
}

fn error(code: &str, message: &str, fix: &str, path: Vec<PathSegment>) -> Diagnostic {
    Diagnostic::error(code, message)
        .with_fix(fix)
        .with_agent("reviewer")
        .with_path(path)
}

/// `minimal()` with one skill whose `SKILL.md` is `skill_md`.
fn with_skill(skill_md: &str) -> AgentSpec {
    AgentSpec {
        skills: vec![skill_with(skill_md)],
        sources: Sources {
            skills: vec!["./skills/code-review".into()],
            ..minimal().sources
        },
        ..minimal()
    }
}

fn front_matter(code_review: Diagnostic) -> Vec<Diagnostic> {
    vec![code_review, reviewer_started(), project_skills()]
}

#[test]
fn warns_every_agent_that_it_starts_through_its_agent_file() {
    assert_eq!(Kimi.check(&minimal()), vec![reviewer_started()]);
}

#[test]
fn names_the_workspace_as_escadre_yaml_writes_it_in_the_start_command() {
    let agent = AgentSpec {
        sources: Sources::default(),
        ..minimal()
    };
    assert_eq!(Kimi.check(&agent), vec![started("reviewer", W)]);
}

#[test]
fn needs_a_workspace() {
    let agent = AgentSpec {
        workspace: None,
        sources: Sources {
            workspace: None,
            ..minimal().sources
        },
        ..minimal()
    };
    assert_eq!(
        Kimi.check(&agent),
        vec![
            error(
                "kimi/needs-workspace",
                "kimi needs a workspace",
                "add workspace: ./agents/reviewer",
                at(&[]),
            ),
            started("reviewer", "./agents/reviewer"),
        ]
    );
}

#[test]
fn has_no_spend_limits() {
    let agent = AgentSpec {
        budget: Some(Budget {
            amount: 50.0,
            currency: "usd".into(),
            period: "month".into(),
        }),
        ..minimal()
    };
    assert_eq!(
        Kimi.check(&agent),
        vec![
            error(
                "kimi/no-budget",
                "kimi has no spend limits Escadre can set, but budget is set",
                "remove budget, or move reviewer to a provider that supports it",
                at(&["budget"]),
            ),
            reviewer_started(),
        ]
    );
}

#[test]
fn reads_its_model_from_your_own_settings() {
    let agent = AgentSpec {
        model: Some("kimi-k2".into()),
        ..minimal()
    };
    assert_eq!(
        Kimi.check(&agent),
        vec![
            error(
                "kimi/no-model",
                "kimi reads its model from your own settings, so Escadre can't set one for reviewer",
                "remove model, and pick it when you start kimi, for example kimi --model <alias>",
                at(&["model"]),
            ),
            reviewer_started(),
        ]
    );
}

#[test]
fn needs_front_matter_in_skill_md() {
    assert_eq!(
        Kimi.check(&with_skill("# Code review\n")),
        front_matter(error(
            "kimi/skill-front-matter",
            "./skills/code-review/SKILL.md has no front matter, and kimi needs its name and description",
            "start it with front matter holding name: code-review and a description",
            skill_at(0),
        ))
    );
}

#[test]
fn needs_a_name_in_the_front_matter() {
    assert_eq!(
        Kimi.check(&with_skill("---\ndescription: Review.\n---\n")),
        front_matter(error(
            "kimi/skill-front-matter",
            "./skills/code-review/SKILL.md has no name in its front matter, and kimi needs one",
            "add name: code-review to its front matter",
            skill_at(0),
        ))
    );
}

#[test]
fn needs_a_description_in_the_front_matter() {
    assert_eq!(
        Kimi.check(&with_skill("---\nname: code-review\n---\n")),
        front_matter(error(
            "kimi/skill-front-matter",
            "./skills/code-review/SKILL.md has no description in its front matter, and kimi needs one",
            "add description: <one line> to its front matter",
            skill_at(0),
        ))
    );
}

#[test]
fn says_where_the_front_matter_does_not_parse() {
    assert_eq!(
        Kimi.check(&with_skill(
            "---\nname: \"code-review\ndescription: x\n---\n"
        )),
        front_matter(error(
            "kimi/skill-front-matter",
            "can't read the front matter of ./skills/code-review/SKILL.md: line 2, column 7",
            "fix that line",
            skill_at(0),
        ))
    );
}

#[test]
fn accepts_a_skill_named_otherwise_than_its_folder() {
    assert_eq!(
        Kimi.check(&with_skill(
            "---\nname: review\ndescription: Review.\n---\n"
        )),
        vec![reviewer_started(), project_skills()]
    );
}

#[test]
fn accepts_only_the_skill_types_kimi_knows() {
    for kind in ["prompt", "inline", "flow"] {
        let skill_md = format!("---\nname: code-review\ndescription: Review.\ntype: {kind}\n---\n");
        assert_eq!(
            Kimi.check(&with_skill(&skill_md)),
            vec![reviewer_started(), project_skills()],
            "{kind}"
        );
    }
    assert_eq!(
        Kimi.check(&with_skill(
            "---\nname: code-review\ndescription: Review.\ntype: script\n---\n"
        )),
        front_matter(error(
            "kimi/skill-front-matter",
            "./skills/code-review/SKILL.md has type \"script\", and kimi accepts prompt, inline or flow",
            "use one of those, or remove type",
            skill_at(0),
        ))
    );
    // A `type` that isn't a string is set too, and reads as empty.
    for value in ["", "[prompt]", "~"] {
        let skill_md =
            format!("---\nname: code-review\ndescription: Review.\ntype: {value}\n---\n");
        assert_eq!(
            Kimi.check(&with_skill(&skill_md))[0].message,
            "./skills/code-review/SKILL.md has type \"\", and kimi accepts prompt, inline or flow",
            "{value}"
        );
    }
}

#[test]
fn checks_no_type_when_the_front_matter_is_missing_or_unreadable() {
    for skill_md in ["type: script\n", "---\ntype: \"script\n---\n"] {
        let codes: Vec<String> = Kimi
            .check(&with_skill(skill_md))
            .into_iter()
            .filter(|d| d.message.contains("has type"))
            .map(|d| d.code)
            .collect();
        assert!(codes.is_empty(), "{skill_md}");
    }
}

#[test]
fn names_the_skill_md_of_a_skill_as_escadre_yaml_writes_its_path() {
    let mut agent = with_skill("---\nname: x\ndescription: X.\ntype: script\n---\n");
    agent.skills[0].name = "x".into();
    agent.sources.skills = vec!["./skills/x/".into()];
    assert_eq!(
        Kimi.check(&agent)[0].message,
        "./skills/x/SKILL.md has type \"script\", and kimi accepts prompt, inline or flow"
    );
}

#[test]
fn gives_each_skill_s_rows_together_in_skills_order() {
    let mut agent = with_skill("---\ntype: script\n---\n");
    let mut lint = skill_with("---\nname: lint\ntype: flows\n---\n");
    lint.name = "lint".into();
    agent.skills.push(lint);
    agent.sources.skills.push("./skills/lint".into());
    let codes: Vec<(String, Vec<PathSegment>)> = Kimi
        .check(&agent)
        .into_iter()
        .map(|d| (d.message, d.path))
        .collect();
    let mut lint_at = at(&["skills"]);
    lint_at.push(PathSegment::Index(1));
    assert_eq!(
        codes,
        [
            (
                "./skills/code-review/SKILL.md has no name in its front matter, and kimi needs one"
                    .to_string(),
                skill_at(0)
            ),
            (
                "./skills/code-review/SKILL.md has no description in its front matter, and kimi needs one"
                    .to_string(),
                skill_at(0)
            ),
            (
                "./skills/code-review/SKILL.md has type \"script\", and kimi accepts prompt, inline or flow"
                    .to_string(),
                skill_at(0)
            ),
            (
                "./skills/lint/SKILL.md has no description in its front matter, and kimi needs one"
                    .to_string(),
                lint_at.clone()
            ),
            (
                "./skills/lint/SKILL.md has type \"flows\", and kimi accepts prompt, inline or flow"
                    .to_string(),
                lint_at
            ),
            (reviewer_started().message, at(&[])),
            (project_skills().message, at(&["skills"])),
        ]
    );
}

#[test]
fn warns_that_project_skills_are_experimental() {
    assert_eq!(
        Kimi.check(&with_skill(SKILL_MD)),
        vec![reviewer_started(), project_skills()]
    );
}

#[test]
fn refuses_agent_names_kimi_refuses() {
    for name in ["review--bot", "reviewer-", "a--b-", "x---y"] {
        let agent = AgentSpec {
            name: name.into(),
            ..minimal()
        };
        assert_eq!(
            Kimi.check(&agent),
            vec![
                Diagnostic::error(
                    "kimi/agent-name",
                    format!(
                        "kimi needs agent names without consecutive or trailing dashes, so it can't use \"{name}\""
                    ),
                )
                .with_fix("rename this agent")
                .with_agent(name)
                .with_path(vec!["agents".into(), name.into()]),
                started(name, "~/agents/reviewer"),
            ],
            "{name}"
        );
    }
    for name in ["reviewer", "code-reviewer-2", "a1-b2-c3", "x"] {
        let agent = AgentSpec {
            name: name.into(),
            ..minimal()
        };
        assert_eq!(
            Kimi.check(&agent),
            vec![started(name, "~/agents/reviewer")],
            "{name}"
        );
    }
}

#[test]
fn needs_a_non_empty_role() {
    for role in ["", "\n", "  \n\t\n"] {
        let agent = AgentSpec {
            role: role.into(),
            ..minimal()
        };
        assert_eq!(
            Kimi.check(&agent),
            vec![
                error(
                    "kimi/empty-role",
                    "kimi needs a non-empty system prompt, and ./roles/reviewer.md is empty",
                    "write the agent's instructions in it",
                    at(&["role"]),
                ),
                reviewer_started(),
            ],
            "{role:?}"
        );
    }
}

#[test]
fn gives_its_rows_in_the_order_of_section_8_7() {
    let agent = AgentSpec {
        name: "review--bot".into(),
        workspace: None,
        model: Some("kimi-k2".into()),
        budget: Some(Budget {
            amount: 5.0,
            currency: "usd".into(),
            period: "month".into(),
        }),
        role: String::new(),
        skills: vec![skill_with(
            "---\nname: code-review\ndescription: R.\ntype: x\n---\n",
        )],
        tools: vec![escadre_provider::ToolSpec::Stdio {
            name: "github".into(),
            command: "npx".into(),
            args: vec!["${GITHUB_TOKEN}".into()],
            env: Default::default(),
        }],
        rights: rights(
            &["shell", "github.get_pull_request"],
            &["web.fetch"],
            &["files.write"],
        ),
        sources: Sources {
            skills: vec!["./skills/code-review".into()],
            ..minimal().sources
        },
        ..minimal()
    };
    let codes: Vec<String> = Kimi.check(&agent).into_iter().map(|d| d.code).collect();
    assert_eq!(
        codes,
        [
            "kimi/needs-workspace",
            "kimi/no-budget",
            "kimi/no-model",
            "kimi/skill-front-matter",
            "kimi/shell-bypass",
            "kimi/cant-ask",
            "kimi/agent-name",
            "kimi/empty-role",
            "kimi/experimental",
            "kimi/experimental",
            "kimi/variable",
            "kimi/experimental",
        ]
    );
}

#[test]
fn never_quotes_a_skill_type_that_looks_like_a_secret() {
    // A leading token, and one after a separator (DECISIONS 107).
    for kind in [
        "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
        "x-ghp_abcdefghijklmnopqrstuvwxyz0123456789",
    ] {
        let found = Kimi.check(&with_skill(&format!(
            "---\nname: code-review\ndescription: Review.\ntype: {kind}\n---\n"
        )));
        assert_eq!(
            found,
            front_matter(error(
                "kimi/skill-front-matter",
                "./skills/code-review/SKILL.md has a type kimi doesn't accept (it looks like it holds a secret, so it isn't shown)",
                "use prompt, inline or flow, or remove type",
                skill_at(0),
            )),
            "{kind}"
        );
        assert!(!format!("{found:?}").contains("ghp_"));
    }
}

#[test]
fn quotes_a_skill_type_as_a_json_string() {
    assert_eq!(
        Kimi.check(&with_skill(
            "---\nname: code-review\ndescription: Review.\ntype: 'a \"b\"'\n---\n"
        ))[0]
            .message,
        "./skills/code-review/SKILL.md has type \"a \\\"b\\\"\", and kimi accepts prompt, inline or flow"
    );
}
