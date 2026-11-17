use std::collections::BTreeMap;

use serde_json::json;

use super::{check_all_workspace, conformance_workspace, inspect_fs};
use crate::FileSystem;
use crate::kit::inspect::{first_apply, non_empty, other_skills};
use crate::kit::paths::{self, HomeVar};
use crate::kit::skills::{self, NameRule};
use crate::kit::toml_write;
use crate::kit::workspace::{self, Layout, Shape};
use crate::testing::Case;
use crate::testing::MemoryFs;
use crate::{
    AgentSpec, Diagnostic, Error, HostInfo, Provider, ProviderContext, Resource, Result, SkillFile,
    SkillSpec,
};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Flaw {
    None,
    ForeignCode,
    OutsideId,
    OwnsEverything,
    OwnsBarePaths,
    WritesOutside,
    PrunesAbove,
    InspectFails,
    InspectWrites,
    InspectRemoves,
    ReadsSystemPath,
    BadJson,
    BadToml,
    NoHeader,
    FrontMatter,
}

const LAYOUT: Layout = Layout {
    provider: "sample",
    shapes: &[
        Shape::File("AGENTS.md"),
        Shape::File(".sample/settings.json"),
        Shape::File(".sample/config.toml"),
        Shape::Skills(".sample/skills"),
    ],
};

/// Renders `AGENTS.md`, `.sample/settings.json`, `.sample/config.toml` and the skills under
/// `.sample/skills/` in the agent's workspace (the home without one), and reads what an M8
/// `inspect` reads, with one flaw.
struct Sample(Flaw);

impl Provider for Sample {
    fn name(&self) -> &str {
        "sample"
    }
    fn env(&self) -> Vec<String> {
        vec!["SAMPLE_HOME".into()]
    }
    fn check(&self, agent: &AgentSpec) -> Vec<Diagnostic> {
        let mut found = skills::check("sample", agent, NameRule::Folder);
        if self.0 == Flaw::ForeignCode {
            found.push(Diagnostic::warning("other/careful", "careful"));
        }
        found
    }
    fn owns(&self, id: &str) -> bool {
        match self.0 {
            Flaw::OwnsEverything => true,
            Flaw::OwnsBarePaths => LAYOUT.owns(id) || !id.starts_with("file:"),
            _ => LAYOUT.owns(id),
        }
    }
    fn render(&self, agent: &AgentSpec, host: &HostInfo) -> Result<Vec<Resource>> {
        let w = agent.workspace.as_deref().unwrap_or(&host.home);
        let instructions = match self.0 {
            Flaw::NoHeader => agent.role.clone(),
            Flaw::FrontMatter => {
                workspace::instruction(&format!("---\ntitle: Reviewer\n---\n{}", agent.role))
            }
            _ => workspace::instruction(&agent.role),
        };
        let settings = match self.0 {
            Flaw::BadJson => "{\n".to_string(),
            _ => workspace::json(&json!({ "model": agent.model })),
        };
        let config = match self.0 {
            Flaw::BadToml => "model = \n".to_string(),
            _ => toml_write::document(
                "Managed by Escadre. Edit escadre.yaml instead.",
                &[("model".into(), toml_write::str("sonnet"))],
                &[],
            ),
        };
        let at = if self.0 == Flaw::OutsideId {
            &host.home
        } else {
            w
        };
        let mut resources = vec![
            workspace::file(at, "AGENTS.md", instructions),
            workspace::file(w, ".sample/settings.json", settings),
            workspace::file(w, ".sample/config.toml", config),
        ];
        resources.extend(workspace::skill_files(w, ".sample/skills", &agent.skills));
        Ok(resources)
    }
    fn inspect(&self, agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        if self.0 == Flaw::InspectFails {
            return Err(Error::Message("no settings".into()));
        }
        let w = agent.workspace.as_deref().unwrap_or(&ctx.home);
        let system = match self.0 {
            Flaw::ReadsSystemPath => "/etc/sample/settings.json".to_string(),
            _ => paths::system(ctx, "/etc/sample/settings.json"),
        };
        ctx.fs.read(&system)?;
        let user = match paths::home_var(ctx, "SAMPLE_HOME") {
            HomeVar::Path(dir) => dir,
            _ => format!("{}/.sample", ctx.home),
        };
        ctx.fs.read(&format!("{user}/settings.json"))?;
        non_empty(ctx.fs, &user, "AGENTS.md")?;
        let mut found = Vec::new();
        for dir in paths::ancestors(w) {
            ctx.fs.read(&paths::join(&dir, ".sample/config.toml"))?;
            if paths::has_exact_name(ctx.fs, &dir, "AGENTS.md")? {
                found.push(Diagnostic::warning("sample/parent-instructions", "parent"));
            }
        }
        let root = paths::repo_root(ctx.fs, w)?;
        let mut dirs: Vec<String> = paths::up_to(w, root.as_deref())
            .iter()
            .map(|dir| paths::join(dir, ".agents/skills"))
            .collect();
        dirs.push(format!("{}/.agents/skills", ctx.home));
        for dir in dirs {
            found.extend(other_skills("sample/other-skills", ctx, agent, &dir, &[])?);
        }
        let own = format!("{w}/.sample/skills");
        found.extend(other_skills(
            "sample/other-skills",
            ctx,
            agent,
            &own,
            &agent.skills,
        )?);
        if !first_apply(ctx) && self.0 == Flaw::InspectWrites {
            ctx.fs.write(&format!("{w}/.sample/seen"), "")?;
        }
        if self.0 == Flaw::InspectRemoves {
            ctx.fs.remove(&format!("{w}/.sample/seen"), None)?;
        }
        Ok(found)
    }
    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        LAYOUT.read(id, ctx)
    }
    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        if self.0 == Flaw::WritesOutside {
            ctx.fs
                .write(&format!("{}/.sample-backup", ctx.home), &resource.content)?;
        }
        LAYOUT.write(resource, ctx)
    }
    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        let target = LAYOUT.target(id)?;
        let prune = match self.0 {
            Flaw::PrunesAbove => target
                .prune_up_to
                .and_then(|w| w.rsplit_once('/'))
                .map(|(parent, _)| parent),
            _ => target.prune_up_to,
        };
        ctx.fs.remove(target.path, prune)
    }
}

fn agent() -> AgentSpec {
    AgentSpec {
        name: "reviewer".into(),
        provider: "sample".into(),
        model: Some("sonnet".into()),
        workspace: Some("/w/reviewer".into()),
        role: "You review pull requests.\n".into(),
        skills: vec![SkillSpec {
            name: "code-review".into(),
            files: vec![SkillFile {
                path: "SKILL.md".into(),
                content: "---\nname: code-review\ndescription: Review a pull request.\n---\n"
                    .into(),
            }],
        }],
        ..AgentSpec::default()
    }
}

#[test]
fn passes_a_workspace_provider_that_follows_every_rule() {
    let elsewhere = HostInfo {
        home: "/Users/me".into(),
        env: BTreeMap::from([("SAMPLE_HOME".to_string(), " /opt/sample/ ".to_string())]),
    };
    let cases = [
        Case::new("reviewer", agent()),
        Case::new("on another host", agent()).on(elsewhere),
        Case::new(
            "inside the home",
            AgentSpec {
                workspace: Some("/home/test/agents/reviewer".into()),
                ..agent()
            },
        ),
    ];
    assert_eq!(check_all_workspace(&Sample(Flaw::None), &cases), Ok(()));
    conformance_workspace(&Sample(Flaw::None), &cases);
}

#[test]
fn runs_every_rule_conformance_runs_first() {
    assert_eq!(
        check_all_workspace(&Sample(Flaw::ForeignCode), &[Case::new("reviewer", agent())]),
        Err(
            "sample conformance, reviewer: rule 6, check code other/careful doesn't start with sample/"
                .into()
        )
    );
}

#[test]
fn names_the_workspace_rule_a_provider_breaks() {
    let failures = [
        (
            Flaw::OutsideId,
            "rule 14, file:/home/test/AGENTS.md isn't a file under /w/reviewer",
        ),
        (
            Flaw::OwnsEverything,
            "rule 14, sample owns file:/w/reviewer/../AGENTS.md, outside /w/reviewer",
        ),
        (
            Flaw::OwnsBarePaths,
            "rule 14, sample owns /w/reviewer/AGENTS.md, which isn't a file: id",
        ),
        (
            Flaw::WritesOutside,
            "rule 14, writing file:/w/reviewer/AGENTS.md touched /home/test/.sample-backup",
        ),
        (
            Flaw::PrunesAbove,
            "rule 14, removing file:/w/reviewer/.sample/settings.json touched /w",
        ),
        (
            Flaw::InspectFails,
            "rule 14, inspect (no state) failed: no settings",
        ),
        (
            Flaw::InspectRemoves,
            "rule 14, inspect (no state) tried to remove /w/reviewer/.sample/seen",
        ),
        (
            Flaw::InspectWrites,
            "rule 14, inspect (managed) tried to write /w/reviewer/.sample/seen",
        ),
        (
            Flaw::ReadsSystemPath,
            "rule 14, inspect (no state) touched /etc/sample/settings.json",
        ),
        (
            Flaw::BadJson,
            "rule 15, file:/w/reviewer/.sample/settings.json isn't valid JSON",
        ),
        (
            Flaw::BadToml,
            "rule 15, file:/w/reviewer/.sample/config.toml isn't valid TOML",
        ),
        (
            Flaw::NoHeader,
            "rule 15, file:/w/reviewer/AGENTS.md doesn't start with Escadre's header",
        ),
        (
            Flaw::FrontMatter,
            "rule 15, file:/w/reviewer/AGENTS.md has front matter",
        ),
    ];
    for (flaw, what) in failures {
        assert_eq!(
            check_all_workspace(&Sample(flaw), &[Case::new("reviewer", agent())]),
            Err(format!("sample conformance, reviewer: {what}")),
            "{flaw:?}"
        );
    }
}

#[test]
fn needs_a_workspace_in_every_case() {
    let case = Case::new(
        "no workspace",
        AgentSpec {
            workspace: None,
            ..agent()
        },
    );
    assert_eq!(
        check_all_workspace(&Sample(Flaw::None), &[case]),
        Err("sample conformance, no workspace: rule 14, the case has no workspace".into())
    );
}

#[test]
#[should_panic(
    expected = "sample conformance, reviewer: rule 15, file:/w/reviewer/AGENTS.md doesn't start with Escadre's header"
)]
fn panics_so_the_calling_test_fails() {
    conformance_workspace(&Sample(Flaw::NoHeader), &[Case::new("reviewer", agent())]);
}

/// Rule 14's `inspect` runs as the core runs it: the file system refuses writes and removes, and
/// the recorder still notes them, so a provider can't depend on a write succeeding.
#[test]
fn inspects_on_a_file_system_that_refuses_writes_and_notes_them() {
    let fs = MemoryFs::new();
    let recording = inspect_fs(&fs, "sample");
    let refused = Err(Error::Message(
        "sample tried to write while inspecting".into(),
    ));
    assert_eq!(recording.write("/w/a", "x"), refused);
    assert_eq!(recording.remove("/w/a", Some("/w")), refused);
    assert!(fs.ops().is_empty() && fs.files().is_empty());
    assert_eq!(
        recording.take(),
        [
            ("write", "/w/a".to_string()),
            ("remove", "/w/a".to_string()),
            ("prune", "/w".to_string()),
        ]
    );
}
