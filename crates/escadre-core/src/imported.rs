//! Agents imported with shared state (M9 spec §7.7): `State.imported` holds each until a commit
//! adds it to `escadre.yaml`. Once the config names it, its record is that agent's; until then it
//! is left alone, and nothing destroys it.

use escadre_provider::Diagnostic;

use crate::shown;
use crate::state::State;

/// `state` as `plan` and `apply` see it with `configured` agents: each `imported` record whose
/// agent is configured, and not also in `agents`, moved to the end of `agents`, in `imported`
/// order. Returns that view and the names it moved.
pub fn imported_view(state: &State, configured: &[&str]) -> (State, Vec<String>) {
    let mut view = state.clone();
    let mut moved = Vec::new();
    for name in state.imported.keys() {
        if !configured.contains(&name.as_str()) || state.agents.contains_key(name) {
            continue;
        }
        if let Some(record) = view.imported.shift_remove(name) {
            view.agents.insert(name.clone(), record);
            moved.push(name.clone());
        }
    }
    (view, moved)
}

/// What `state`'s `imported` map says with `configured` agents, each in `imported` order:
/// `state/imported-twice` errors for agents in both maps, then a `state/imported` warning for
/// each `imported` agent the config lacks. `location` names the state (§4.3); `located` puts the
/// diagnostics at the config's `state` key (the git backend); `config_file` is the file this run
/// read.
pub fn imported_diagnostics(
    state: &State,
    configured: &[&str],
    location: &str,
    located: bool,
    config_file: &str,
) -> Vec<Diagnostic> {
    let twice = state
        .imported
        .keys()
        .filter(|name| state.agents.contains_key(*name))
        .map(|name| {
            Diagnostic::error(
                "state/imported-twice",
                format!(
                    "{location} lists {} both as applied and as imported",
                    shown::agent(name)
                ),
            )
            .with_fix("remove one of the two with escadre state push")
        });
    let waiting = state
        .imported
        .keys()
        .filter(|name| !state.agents.contains_key(*name) && !configured.contains(&name.as_str()))
        .map(|name| {
            Diagnostic::warning(
                "state/imported",
                format!(
                    "{} was imported, and waits for a commit that adds it to {config_file}",
                    shown::agent(name)
                ),
            )
            .with_fix(
                "merge the change that adds it, or remove it from the state with escadre state push",
            )
        });
    twice
        .chain(waiting)
        .map(|d| match located {
            true => d.with_path(vec!["state".into()]),
            false => d,
        })
        .collect()
}
