//! What M8 adds to the contract (M8 spec §3.1, §3.2): `list_paths`, what `inspect` knows from
//! state, the system root, where an agent's files come from, and `owns` (DECISIONS 31).

use std::collections::BTreeSet;

use escadre_provider::testing::{FakeProbe, MemoryFs};
use escadre_provider::{
    AgentSpec, Capabilities, DetectContext, Diagnostic, HostInfo, InspectState, ListPaths,
    Provider, ProviderContext, ReadOnlyFs, Resource, Result, Sources,
};
use serde_json::json;

struct Minimal;

impl Provider for Minimal {
    fn name(&self) -> &str {
        "minimal"
    }
    fn check(&self, _agent: &AgentSpec) -> Vec<Diagnostic> {
        Vec::new()
    }
    fn render(&self, _agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
        Ok(Vec::new())
    }
    fn read(&self, _id: &str, _ctx: &ProviderContext) -> Result<Option<String>> {
        Ok(None)
    }
    fn write(&self, _resource: &Resource, _ctx: &ProviderContext) -> Result<()> {
        Ok(())
    }
    fn remove(&self, _id: &str, _ctx: &ProviderContext) -> Result<()> {
        Ok(())
    }
}

#[test]
fn declares_whether_list_takes_paths() {
    assert_eq!(ListPaths::default(), ListPaths::No);
    assert!(ListPaths::No.is_no() && !ListPaths::Optional.is_no() && !ListPaths::Required.is_no());
    for (level, wire) in [
        (ListPaths::No, "no"),
        (ListPaths::Optional, "optional"),
        (ListPaths::Required, "required"),
    ] {
        assert_eq!(serde_json::to_value(level).unwrap(), json!(wire));
        assert_eq!(
            serde_json::from_value::<ListPaths>(json!(wire)).unwrap(),
            level
        );
    }
    // A provider that says `No` serializes its capabilities as M7 did.
    assert_eq!(
        serde_json::to_value(Capabilities::default()).unwrap(),
        json!({})
    );
    let optional = Capabilities {
        list_paths: ListPaths::Optional,
        ..Capabilities::default()
    };
    assert_eq!(
        serde_json::to_value(&optional).unwrap(),
        json!({ "listPaths": "optional" })
    );
    assert_eq!(
        serde_json::from_value::<Capabilities>(json!({ "listPaths": "required" }))
            .unwrap()
            .list_paths,
        ListPaths::Required
    );
    assert_eq!(
        serde_json::from_value::<Capabilities>(json!({})).unwrap(),
        Capabilities::default()
    );
    assert_eq!(Minimal.capabilities().list_paths, ListPaths::No);
}

#[test]
fn tells_inspect_what_state_knows_with_the_spec_field_names() {
    let state = InspectState {
        managed: true,
        recorded: BTreeSet::from(["file:/w/AGENTS.md".to_string(), "file:/w/.a".to_string()]),
    };
    let wire = json!({ "managed": true, "recorded": ["file:/w/.a", "file:/w/AGENTS.md"] });
    assert_eq!(serde_json::to_value(&state).unwrap(), wire);
    assert_eq!(serde_json::from_value::<InspectState>(wire).unwrap(), state);
    assert_eq!(
        serde_json::to_value(InspectState::default()).unwrap(),
        json!({ "managed": false, "recorded": [] })
    );
}

#[test]
fn keeps_the_system_root_and_state_when_the_file_system_changes() {
    let fs = MemoryFs::new();
    let state = InspectState {
        managed: true,
        recorded: BTreeSet::from(["file:/w/AGENTS.md".to_string()]),
    };
    let ctx = ProviderContext {
        fs: &fs,
        home: "/home/me".into(),
        env: Default::default(),
        env_present: Default::default(),
        http: None,
        account: None,
        system_root: "/sys-root/m8".into(),
        state: Some(state.clone()),
    };
    let read_only = ReadOnlyFs::new(&fs, "minimal", "detecting");
    let seen = ctx.with_fs(&read_only);
    assert_eq!(
        (seen.system_root.as_str(), seen.state),
        ("/sys-root/m8", Some(state))
    );
    assert_eq!(seen.home, "/home/me");
    // `detect` keeps the root, and never sees a state.
    let probe = FakeProbe::new();
    let detecting = DetectContext::new(ctx.with_fs(&read_only), &probe);
    assert_eq!(
        (detecting.host.system_root.as_str(), detecting.host.state),
        ("/sys-root/m8", None)
    );
}

#[test]
fn remembers_where_an_agent_s_files_come_from_without_changing_the_wire_of_agents_without() {
    let sources = Sources {
        workspace: Some("~/agents/reviewer".into()),
        role: "./roles/reviewer.md".into(),
        role_line: 4,
        skills: vec!["./skills/code-review".into()],
    };
    let wire = json!({
        "workspace": "~/agents/reviewer",
        "role": "./roles/reviewer.md",
        "roleLine": 4,
        "skills": ["./skills/code-review"]
    });
    assert_eq!(serde_json::to_value(&sources).unwrap(), wire);
    assert_eq!(serde_json::from_value::<Sources>(wire).unwrap(), sources);
    assert!(!sources.is_empty() && Sources::default().is_empty());
    assert_eq!(serde_json::to_value(Sources::default()).unwrap(), json!({}));

    let plain = AgentSpec {
        name: "reviewer".into(),
        provider: "minimal".into(),
        role: "Review.\n".into(),
        ..AgentSpec::default()
    };
    assert_eq!(serde_json::to_value(&plain).unwrap().get("sources"), None);
    let spec = AgentSpec {
        sources: sources.clone(),
        ..plain
    };
    let value = serde_json::to_value(&spec).unwrap();
    assert_eq!(value["sources"]["roleLine"], 4);
    assert_eq!(serde_json::from_value::<AgentSpec>(value).unwrap(), spec);
}

#[test]
fn providers_own_every_id_unless_they_say_otherwise() {
    let provider: Box<dyn Provider> = Box::new(Minimal);
    assert!(provider.owns("file:/home/me/agents/reviewer/AGENTS.md"));
    assert!(provider.owns("anything at all"));
}
