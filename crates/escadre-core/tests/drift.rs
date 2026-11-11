mod common;

use common::{MemoryFs, ctx_for, fake, fakes, resolved, resolver, spec, state_for};
use escadre_core::{DriftItem, DriftKind, RetiringState, detect_drift};
use escadre_provider::Diagnostic;

#[test]
fn finds_changed_and_deleted_resources() {
    let fake = fake().arc();
    let fs = MemoryFs::new();
    let state = state_for(
        &[
            resolved(spec("a"), &fake),
            resolved(spec("b"), &fake),
            resolved(spec("c"), &fake),
        ],
        &fs,
    );
    fs.set("mem:/a/role", "edited");
    fs.delete("mem:/b/role");
    let out = detect_drift(&state, &resolver([fake]), &ctx_for(&fs));
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(
        out.items,
        vec![
            DriftItem {
                agent: "a".into(),
                host: None,
                label: "role".into(),
                kind: DriftKind::Changed
            },
            DriftItem {
                agent: "b".into(),
                host: None,
                label: "role".into(),
                kind: DriftKind::Deleted
            },
        ]
    );
}

#[test]
fn reports_agents_whose_provider_is_gone() {
    let fake = fake().arc();
    let fs = MemoryFs::new();
    let mut state = state_for(&[resolved(spec("a"), &fake)], &fs);
    state.agents["a"].provider = "gone".into();
    let out = detect_drift(&state, &resolver([fake]), &ctx_for(&fs));
    assert_eq!(out.items, vec![]);
    assert_eq!(
        out.diagnostics,
        vec![
            Diagnostic::error(
                "provider/unavailable",
                "provider \"gone\" isn't available for a"
            )
            .with_fix("install escadre-provider-gone, or remove a from .escadre/state.json")
            .with_agent("a")
        ]
    );
}

#[test]
fn ignores_files_a_pending_switch_is_about_to_remove() {
    let (fake, fake2) = fakes();
    let fs = MemoryFs::new();
    let mut next = spec("reviewer");
    next.provider = "fake2".into();
    let mut state = state_for(&[resolved(next, &fake2)], &fs);
    let old = state_for(&[resolved(spec("reviewer"), &fake)], &fs).agents["reviewer"].clone();
    state.agents["reviewer"].retiring = Some(RetiringState {
        provider: old.provider,
        target: None,
        resources: old.resources,
    });
    fs.delete("mem:/reviewer/role");
    let out = detect_drift(&state, &resolver([fake, fake2]), &ctx_for(&fs));
    assert_eq!((out.diagnostics, out.items), (vec![], vec![]));
}
