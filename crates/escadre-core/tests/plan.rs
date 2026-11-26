mod common;

use common::{
    MemoryFs, by_workspace, ctx_for, fake, fakes, resolved, resolver, spec, spec_in, state_for,
};
use escadre_core::{
    AgentAction, AgentChange, Level, Outside, Plan, ResolvedAgent, ResourceAction, ResourceChange,
    RightsChange, RightsState, Sign, StaleHash, State, compute_plan, has_errors, hash_content,
};
use std::sync::Arc;

use escadre_provider::{
    AgentSpec, BuiltinRight, Diagnostic, Provider, ProviderContext, Resource, Right, SkillFile,
    SkillSpec,
};

const SHELL: Right = Right::Builtin(BuiltinRight::Shell);

fn setup(applied: &[escadre_core::ResolvedAgent]) -> (MemoryFs, State) {
    let fs = MemoryFs::new();
    let state = state_for(applied, &fs);
    (fs, state)
}

#[test]
fn creates_a_new_agent_with_its_rights() {
    let (fake, fake2) = fakes();
    let fs = MemoryFs::new();
    let mut reviewer = spec("reviewer");
    reviewer.rights.allow = vec![Right::Builtin(BuiltinRight::FilesRead)];
    let out = compute_plan(
        &[resolved(reviewer, &fake)],
        &State::empty(),
        &resolver([fake, fake2]),
        &ctx_for(&fs),
    );
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(
        out.plan.changes,
        vec![AgentChange {
            agent: "reviewer".into(),
            provider: "fake".into(),
            target: None,
            action: AgentAction::Create,
            after_create: false,
            rights: vec![RightsChange {
                sign: Sign::Plus,
                level: Level::Allow,
                right: "files.read".into()
            }],
            resources: vec![ResourceChange {
                id: "mem:/reviewer/role".into(),
                host: None,
                label: "role".into(),
                action: ResourceAction::Create,
                outside: None,
                content: Some("Review.\n".into()),
                ..Default::default()
            }],
            next_rights: Some(RightsState {
                allow: vec!["files.read".into()],
                ask: vec![],
                deny: vec![]
            }),
            replaces: vec![],
            ..Default::default()
        }]
    );
}

#[test]
fn plans_nothing_when_everything_matches() {
    let (fake, fake2) = fakes();
    let (fs, state) = setup(&[resolved(spec("reviewer"), &fake)]);
    let out = compute_plan(
        &[resolved(spec("reviewer"), &fake)],
        &state,
        &resolver([fake, fake2]),
        &ctx_for(&fs),
    );
    assert_eq!((out.plan.changes, out.diagnostics), (vec![], vec![]));
}

#[test]
fn updates_a_resource_whose_config_changed() {
    let (fake, fake2) = fakes();
    let (fs, state) = setup(&[resolved(spec("reviewer"), &fake)]);
    let mut changed = spec("reviewer");
    changed.role = "New.\n".into();
    let out = compute_plan(
        &[resolved(changed, &fake)],
        &state,
        &resolver([fake, fake2]),
        &ctx_for(&fs),
    );
    let change = &out.plan.changes[0];
    assert_eq!(change.action, AgentAction::Update);
    assert_eq!(
        change.resources,
        vec![ResourceChange {
            id: "mem:/reviewer/role".into(),
            host: None,
            label: "role".into(),
            action: ResourceAction::Update,
            outside: None,
            content: Some("New.\n".into()),
            ..Default::default()
        }]
    );
}

#[test]
fn marks_a_resource_edited_outside_escadre() {
    let (fake, fake2) = fakes();
    let (fs, state) = setup(&[resolved(spec("reviewer"), &fake)]);
    fs.set("mem:/reviewer/role", "Hacked.\n");
    let out = compute_plan(
        &[resolved(spec("reviewer"), &fake)],
        &state,
        &resolver([fake, fake2]),
        &ctx_for(&fs),
    );
    assert_eq!(
        out.plan.changes[0].resources,
        vec![ResourceChange {
            id: "mem:/reviewer/role".into(),
            host: None,
            label: "role".into(),
            action: ResourceAction::Update,
            outside: Some(Outside::Changed),
            content: Some("Review.\n".into()),
            ..Default::default()
        }]
    );
}

#[test]
fn marks_a_resource_deleted_outside_escadre() {
    let (fake, fake2) = fakes();
    let (fs, state) = setup(&[resolved(spec("reviewer"), &fake)]);
    fs.delete("mem:/reviewer/role");
    let out = compute_plan(
        &[resolved(spec("reviewer"), &fake)],
        &state,
        &resolver([fake, fake2]),
        &ctx_for(&fs),
    );
    let resource = &out.plan.changes[0].resources[0];
    assert_eq!(
        (resource.action, resource.outside),
        (ResourceAction::Update, Some(Outside::Deleted))
    );
}

#[test]
fn deletes_resources_that_are_no_longer_rendered() {
    let (fake, fake2) = fakes();
    let mut with_skill = spec("reviewer");
    with_skill.skills = vec![SkillSpec {
        name: "x".into(),
        files: vec![SkillFile {
            path: "SKILL.md".into(),
            content: "x".into(),
        }],
    }];
    let (fs, state) = setup(&[resolved(with_skill, &fake)]);
    let out = compute_plan(
        &[resolved(spec("reviewer"), &fake)],
        &state,
        &resolver([fake, fake2]),
        &ctx_for(&fs),
    );
    assert_eq!(
        out.plan.changes[0].resources,
        vec![ResourceChange {
            id: "mem:/reviewer/skills/x".into(),
            host: None,
            label: "skills/x".into(),
            action: ResourceAction::Delete,
            outside: None,
            content: None,
            ..Default::default()
        }]
    );
}

#[test]
fn shows_only_rights_that_changed() {
    let (fake, fake2) = fakes();
    let mut before = spec("reviewer");
    before.rights.allow = vec![SHELL];
    before.rights.deny = vec![Right::Builtin(BuiltinRight::WebFetch)];
    let (fs, state) = setup(&[resolved(before, &fake)]);
    let mut after = spec("reviewer");
    after.rights.ask = vec![SHELL];
    after.rights.deny = vec![Right::Builtin(BuiltinRight::WebFetch)];
    let out = compute_plan(
        &[resolved(after, &fake)],
        &state,
        &resolver([fake, fake2]),
        &ctx_for(&fs),
    );
    let change = &out.plan.changes[0];
    assert_eq!(change.action, AgentAction::Update);
    assert_eq!(
        change.rights,
        vec![
            RightsChange {
                sign: Sign::Minus,
                level: Level::Allow,
                right: "shell".into()
            },
            RightsChange {
                sign: Sign::Plus,
                level: Level::Ask,
                right: "shell".into()
            },
        ]
    );
    assert_eq!(change.resources, vec![]);
}

#[test]
fn orders_rights_removals_before_additions_within_a_level() {
    let (fake, fake2) = fakes();
    let mut before = spec("reviewer");
    before.rights.allow = vec![SHELL, Right::Builtin(BuiltinRight::WebFetch)];
    let (fs, state) = setup(&[resolved(before, &fake)]);
    let mut after = spec("reviewer");
    after.rights.allow = vec![
        Right::Builtin(BuiltinRight::WebSearch),
        Right::Builtin(BuiltinRight::FilesRead),
    ];
    let out = compute_plan(
        &[resolved(after, &fake)],
        &state,
        &resolver([fake, fake2]),
        &ctx_for(&fs),
    );
    let rights: Vec<String> = out.plan.changes[0]
        .rights
        .iter()
        .map(|r| {
            format!(
                "{} {}",
                if r.sign == Sign::Plus { "+" } else { "-" },
                r.right
            )
        })
        .collect();
    assert_eq!(
        rights,
        ["- shell", "- web.fetch", "+ web.search", "+ files.read"]
    );
}

#[test]
fn orders_creates_switches_then_destroys() {
    let (fake, fake2) = fakes();
    let (fs, state) = setup(&[
        resolved(spec("b"), &fake),
        resolved(spec("c"), &fake),
        resolved(spec("d"), &fake),
    ]);
    let mut b = spec("b");
    b.provider = "fake2".into();
    let agents = [
        resolved(spec("a"), &fake),
        resolved(b, &fake2),
        resolved(spec("d"), &fake),
    ];
    let out = compute_plan(&agents, &state, &resolver([fake, fake2]), &ctx_for(&fs));
    let summary: Vec<(&str, &str, AgentAction, bool)> = out
        .plan
        .changes
        .iter()
        .map(|c| {
            (
                c.agent.as_str(),
                c.provider.as_str(),
                c.action,
                c.after_create,
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            ("a", "fake", AgentAction::Create, false),
            ("b", "fake2", AgentAction::Create, false),
            ("b", "fake", AgentAction::Destroy, true),
            ("c", "fake", AgentAction::Destroy, false),
        ]
    );
    assert_eq!(
        out.plan.changes[3].resources,
        vec![ResourceChange {
            id: "mem:/c/role".into(),
            host: None,
            label: "role".into(),
            action: ResourceAction::Delete,
            outside: None,
            content: None,
            ..Default::default()
        }]
    );
}

#[test]
fn keeps_resources_both_providers_write_when_switching() {
    let (fake, _) = fakes();
    let same_ids = common::fake().named("fake3").arc();
    let (fs, state) = setup(&[resolved(spec("reviewer"), &fake)]);
    let mut switched = spec("reviewer");
    switched.provider = "fake3".into();
    let out = compute_plan(
        &[resolved(switched, &same_ids)],
        &state,
        &resolver([fake, same_ids.clone()]),
        &ctx_for(&fs),
    );
    assert_eq!(out.diagnostics, vec![]);
    // Unchanged, the file both write is taken over and listed nowhere (M8 spec §3.4).
    assert_eq!(out.plan.changes[0].resources, vec![]);
    assert_eq!(out.plan.changes[1].resources, vec![]);
}

#[test]
fn refuses_to_take_over_a_resource_it_doesnt_manage() {
    let (fake, fake2) = fakes();
    let fs = MemoryFs::new();
    fs.set("mem:/reviewer/role", "Mine.\n");
    let out = compute_plan(
        &[resolved(spec("reviewer"), &fake)],
        &State::empty(),
        &resolver([fake, fake2]),
        &ctx_for(&fs),
    );
    assert_eq!(out.plan.changes, vec![]);
    assert_eq!(
        out.diagnostics,
        vec![
            Diagnostic::error(
                "resource/unmanaged",
                "role already exists and isn't managed by Escadre"
            )
            .with_fix("remove it, or point reviewer at an empty workspace")
            .with_agent("reviewer")
            .with_path(vec!["agents".into(), "reviewer".into()])
        ]
    );
}

#[test]
fn returns_inspect_warnings_with_the_plan() {
    let warn = fake()
        .with_inspect(|_| vec![Diagnostic::warning("fake/careful", "careful")])
        .arc();
    let fs = MemoryFs::new();
    let out = compute_plan(
        &[resolved(spec("reviewer"), &warn)],
        &State::empty(),
        &resolver([warn.clone()]),
        &ctx_for(&fs),
    );
    assert_eq!(
        out.diagnostics,
        vec![Diagnostic::warning("fake/careful", "careful").with_agent("reviewer")]
    );
    assert_eq!(out.plan.changes.len(), 1);
}

#[test]
fn returns_inspect_errors_with_the_plan() {
    let conflict = fake()
        .with_inspect(|_| {
            vec![Diagnostic::error(
                "fake/conflict",
                "your settings already set this",
            )]
        })
        .arc();
    let fs = MemoryFs::new();
    let out = compute_plan(
        &[resolved(spec("reviewer"), &conflict)],
        &State::empty(),
        &resolver([conflict.clone()]),
        &ctx_for(&fs),
    );
    assert_eq!(
        out.diagnostics,
        vec![
            Diagnostic::error("fake/conflict", "your settings already set this")
                .with_agent("reviewer")
        ]
    );
    assert!(has_errors(&out.diagnostics));
    assert_eq!(fs.ops(), Vec::<String>::new());
}

#[test]
fn reports_a_managed_agent_whose_provider_is_gone() {
    let (fake, fake2) = fakes();
    let (fs, mut state) = setup(&[resolved(spec("reviewer"), &fake)]);
    state.agents["reviewer"].provider = "gone".into();
    let out = compute_plan(&[], &state, &resolver([fake, fake2]), &ctx_for(&fs));
    assert_eq!(out.plan.changes, vec![]);
    assert_eq!(
        out.diagnostics,
        vec![
            Diagnostic::error(
                "provider/unavailable",
                "provider \"gone\" isn't available for reviewer"
            )
            .with_fix("install escadre-provider-gone, or remove reviewer from .escadre/state.json")
            .with_agent("reviewer")
        ]
    );
}

#[test]
fn destroys_everything_with_no_agents() {
    let (fake, fake2) = fakes();
    let (fs, state) = setup(&[resolved(spec("a"), &fake), resolved(spec("b"), &fake)]);
    let out = compute_plan(&[], &state, &resolver([fake, fake2]), &ctx_for(&fs));
    let destroyed: Vec<(&str, AgentAction)> = out
        .plan
        .changes
        .iter()
        .map(|c| (c.agent.as_str(), c.action))
        .collect();
    assert_eq!(
        destroyed,
        [("a", AgentAction::Destroy), ("b", AgentAction::Destroy)]
    );
}

/// Each change as `agent action`, followed by its resources as `id action`.
fn outline(plan: &Plan) -> Vec<String> {
    plan.changes
        .iter()
        .map(|c| {
            let resources = c
                .resources
                .iter()
                .map(|r| format!(", {} {:?}", r.id, r.action));
            format!(
                "{} {:?}{}",
                c.agent,
                c.action,
                resources.collect::<String>()
            )
        })
        .collect()
}

#[test]
fn renames_an_agent_in_place() {
    let provider = by_workspace();
    let (fs, state) = setup(&[resolved(spec_in("reviewer", "/ws", "Review.\n"), &provider)]);
    let out = compute_plan(
        &[resolved(
            spec_in("code-reviewer", "/ws", "Review.\n"),
            &provider,
        )],
        &state,
        &resolver([provider.clone()]),
        &ctx_for(&fs),
    );
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(
        outline(&out.plan),
        [
            "code-reviewer Create, mem:/ws/role Create",
            "reviewer Destroy"
        ]
    );
}

#[test]
fn never_deletes_what_another_agent_takes_over() {
    let provider = by_workspace();
    let (fs, state) = setup(&[resolved(spec_in("a", "/one", "A.\n"), &provider)]);
    let out = compute_plan(
        &[
            resolved(spec_in("b", "/one", "B.\n"), &provider),
            resolved(spec_in("a", "/two", "A.\n"), &provider),
        ],
        &state,
        &resolver([provider.clone()]),
        &ctx_for(&fs),
    );
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(
        outline(&out.plan),
        [
            "b Create, mem:/one/role Create",
            "a Update, mem:/two/role Create"
        ]
    );
}

#[test]
fn plans_no_change_for_a_stale_hash_but_records_it() {
    let (fake, fake2) = fakes();
    let (fs, state) = setup(&[resolved(spec("reviewer"), &fake)]);
    fs.set("mem:/reviewer/role", "Edited.\n");
    let mut edited = spec("reviewer");
    edited.role = "Edited.\n".into();
    let out = compute_plan(
        &[resolved(edited, &fake)],
        &state,
        &resolver([fake, fake2]),
        &ctx_for(&fs),
    );
    assert_eq!((out.plan.changes, out.diagnostics), (vec![], vec![]));
    assert_eq!(
        out.plan.stale_hashes,
        vec![StaleHash {
            agent: "reviewer".into(),
            id: "mem:/reviewer/role".into(),
            hash: hash_content("Edited.\n"),
            ..Default::default()
        }]
    );
}

#[test]
fn refuses_to_delete_ids_the_provider_doesnt_manage() {
    use std::sync::Arc;
    let fs = MemoryFs::new();
    let tmp = TempDir::new().unwrap();
    let tmp_path = tmp.path().to_string_lossy().to_string();
    let workspace = tmp.path().join("ws").to_string_lossy().to_string();
    let claude_md = format!("file:{workspace}/CLAUDE.md");
    let foreign = format!("file:{tmp_path}/unrelated.txt");

    // Set up state with one valid and one foreign id
    let mut state = State::empty();
    state.agents.insert(
        "old".into(),
        escadre_core::AgentState {
            provider: "claude-code".into(),
            target: None,
            rights: RightsState::default(),
            resources: indexmap::indexmap! {
                claude_md.clone() => escadre_core::ResourceState {
                    label: "CLAUDE.md".into(),
                    host: None,
                    user: None,
                    port: None,
                    hash: hash_content("role\n"),
                    ..Default::default()
                },
                foreign.clone() => escadre_core::ResourceState {
                    label: "unrelated.txt".into(),
                    host: None,
                    user: None,
                    port: None,
                    hash: hash_content("content\n"),
                    ..Default::default()
                },
            },
            retiring: None,
            ..Default::default()
        },
    );

    // Write the managed file
    fs.set(&claude_md, "role\n");
    fs.set(&foreign, "content\n");

    // Config has no agents (destroy)
    let claude_code: Arc<dyn escadre_provider::Provider> =
        Arc::new(escadre_claude_code::ClaudeCode);
    let out = compute_plan(&[], &state, &resolver([claude_code]), &ctx_for(&fs));

    // Should report error with agent name
    assert_eq!(out.plan.changes, vec![]);
    assert_eq!(out.diagnostics.len(), 1);
    assert_eq!(out.diagnostics[0].code, "provider/failed");
    assert_eq!(out.diagnostics[0].agent, Some("old".into()));
    assert!(out.diagnostics[0].message.contains(&foreign));
    assert!(
        out.diagnostics[0]
            .message
            .contains("claude-code doesn't manage")
    );

    // No fs operations
    assert_eq!(fs.ops(), Vec::<String>::new());
}

#[test]
fn refuses_to_delete_foreign_ids_during_update() {
    use std::sync::Arc;
    let fs = MemoryFs::new();
    let tmp = TempDir::new().unwrap();
    let tmp_path = tmp.path().to_string_lossy().to_string();
    let workspace = tmp.path().join("ws").to_string_lossy().to_string();
    let claude_md = format!("file:{workspace}/CLAUDE.md");
    let mcp = format!("file:{workspace}/.mcp.json");
    let foreign = format!("file:{tmp_path}/unrelated.txt");

    // Set up state with managed files + foreign id
    let mut state = State::empty();
    state.agents.insert(
        "reviewer".into(),
        escadre_core::AgentState {
            provider: "claude-code".into(),
            target: None,
            rights: RightsState::default(),
            resources: indexmap::indexmap! {
                claude_md.clone() => escadre_core::ResourceState {
                    label: "CLAUDE.md".into(),
                    host: None,
                    user: None,
                    port: None,
                    hash: hash_content("Review.\n"),
                    ..Default::default()
                },
                mcp.clone() => escadre_core::ResourceState {
                    label: ".mcp.json".into(),
                    host: None,
                    user: None,
                    port: None,
                    hash: hash_content("{}"),
                    ..Default::default()
                },
                foreign.clone() => escadre_core::ResourceState {
                    label: "unrelated.txt".into(),
                    host: None,
                    user: None,
                    port: None,
                    hash: hash_content("content\n"),
                    ..Default::default()
                },
            },
            retiring: None,
            ..Default::default()
        },
    );

    // Write existing files
    fs.set(&claude_md, "Review.\n");
    fs.set(&mcp, "{}");
    fs.set(&foreign, "content\n");

    // Config still has the agent but foreign id no longer desired
    let claude_code: Arc<dyn escadre_provider::Provider> =
        Arc::new(escadre_claude_code::ClaudeCode);
    let mut reviewer = spec("reviewer");
    reviewer.provider = "claude-code".into();
    reviewer.workspace = Some(workspace.clone());
    let out = compute_plan(
        &[ResolvedAgent {
            materialized: Vec::new(),
            spec: reviewer.clone(),
            provider: claude_code.clone(),
            resources: claude_code.render(&reviewer, &common::test_host()).unwrap(),
            target: None,
            owner: None,
            audience: Default::default(),
        }],
        &state,
        &resolver([claude_code]),
        &ctx_for(&fs),
    );

    // Should report error with agent name
    assert_eq!(out.plan.changes, vec![]);
    assert_eq!(out.diagnostics.len(), 1);
    assert_eq!(out.diagnostics[0].code, "provider/failed");
    assert_eq!(out.diagnostics[0].agent, Some("reviewer".into()));
    assert!(out.diagnostics[0].message.contains(&foreign));
    assert!(
        out.diagnostics[0]
            .message
            .contains("claude-code doesn't manage")
    );

    // No fs operations
    assert_eq!(fs.ops(), Vec::<String>::new());
}

use tempfile::TempDir;

/// A provider whose `inspect` tries to write and remove a file, reporting what that gave.
struct Scribbler;

impl Provider for Scribbler {
    fn name(&self) -> &str {
        "scribbler"
    }
    fn check(&self, _agent: &AgentSpec) -> Vec<Diagnostic> {
        Vec::new()
    }
    fn render(
        &self,
        _agent: &AgentSpec,
        _host: &escadre_provider::HostInfo,
    ) -> escadre_provider::Result<Vec<Resource>> {
        Ok(Vec::new())
    }
    fn inspect(
        &self,
        _agent: &AgentSpec,
        ctx: &ProviderContext,
    ) -> escadre_provider::Result<Vec<Diagnostic>> {
        let refusals = [
            ctx.fs.write("/home/test/scribbled", "x"),
            ctx.fs.remove("/home/test/kept", None),
            ctx.fs.write_private("/home/test/private", "x"),
        ];
        Ok(refusals
            .into_iter()
            .filter_map(|r| r.err())
            .map(|e| Diagnostic::warning("scribbler/refused", e.to_string()))
            .collect())
    }
    fn read(&self, _id: &str, _ctx: &ProviderContext) -> escadre_provider::Result<Option<String>> {
        Ok(None)
    }
    fn write(&self, _resource: &Resource, _ctx: &ProviderContext) -> escadre_provider::Result<()> {
        Ok(())
    }
    fn remove(&self, _id: &str, _ctx: &ProviderContext) -> escadre_provider::Result<()> {
        Ok(())
    }
}

/// M7 `doctor` check 6 and `import` step 4 never write: `inspect_on` hands `inspect` a file system
/// that refuses every write, whatever the provider (a plugin's included) asks.
#[test]
fn inspects_one_placement_read_only() {
    let provider: Arc<dyn Provider> = Arc::new(Scribbler);
    let agent = resolved(spec("reviewer"), &provider);
    let fs = MemoryFs::new();
    fs.set("/home/test/kept", "mine\n");
    let found = escadre_core::inspect_on(
        &agent,
        &escadre_core::Placement::Local,
        &std::collections::BTreeMap::new(),
        &ctx_for(&fs),
        &escadre_core::State::empty(),
        None,
    );
    let refused = Diagnostic::warning(
        "scribbler/refused",
        "scribbler tried to write while inspecting",
    )
    .with_agent("reviewer");
    assert_eq!(found, vec![refused.clone(), refused.clone(), refused]);
    assert_eq!(
        fs.files(),
        [("/home/test/kept".to_string(), "mine\n".to_string())].into()
    );
}
