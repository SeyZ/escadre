use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use escadre_provider::{Diagnostic, Error, Provider, ProviderContext, Resource, Result, Severity};
use indexmap::IndexMap;

use crate::api::id_in_account;
use crate::handover::file_of;
use crate::hosts::{Hosts, Place, display_label, provider_context, provider_id, reached_place};
use crate::plan::{
    AgentAction, AgentChange, Plan, ResourceAction, ResourceChange, change_action, unavailable,
};
use crate::resolve::ProviderResolver;
use crate::shown;
use crate::state::{
    AgentState, Released, ResourceState, RetiringState, State, hash_content, write_state,
};
use crate::store::StateStore;

/// What `apply` prints after a change's `✓` line (M6 spec §3.7): the provider's note, then the
/// warnings the change left, each naming its agent unless it names one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangeReport {
    pub note: Option<String>,
    pub warnings: Vec<Diagnostic>,
}

/// `apply_plan_with` for callers that show no notes or warnings.
pub fn apply_plan(
    plan: &Plan,
    state: &State,
    state_dir: &Path,
    providers: &dyn ProviderResolver,
    hosts: &dyn Hosts,
    on_change: &mut dyn FnMut(&AgentChange),
) -> Result<State> {
    apply_plan_with(
        plan,
        state,
        state_dir,
        providers,
        hosts,
        &mut |change, _| on_change(change),
    )
}

/// `apply_through` for M1 to M8's callers: each save is written straight to
/// `<state_dir>/.escadre/state.json`, without a lock.
pub fn apply_plan_with(
    plan: &Plan,
    state: &State,
    state_dir: &Path,
    providers: &dyn ProviderResolver,
    hosts: &dyn Hosts,
    on_change: &mut dyn FnMut(&AgentChange, &ChangeReport),
) -> Result<State> {
    let mut save = |state: &State| write_state(state_dir, state);
    run_phases(plan, state, &mut save, providers, hosts, on_change)
}

/// Runs `plan` in four phases (M4 spec §6.4), so a bot is never bound to two holders on disk:
///
/// 1. each create and update, in plan order: record the agent (a switch moves the old record
///    under `retiring`) with its owner and audience (M9) and its non-channel hashes, what it
///    takes over first, and save, write its non-channel resources, drop what it took over from
///    `retiring` and save (M8 spec §3.4), then remove its deleted non-channel ones, dropping each
///    and saving, unless it also releases channel resources;
/// 2. every channel resource the plan drops, in plan order, each record's in reverse state order
///    (a binding before its account), dropping each and saving, with a `released` tombstone for
///    each bot its record no longer holds; then the deleted non-channel resources phase 1 left,
///    so an agent's entry outlives its bindings (DECISIONS 53);
/// 3. each create and update's channel resources: record, save, write, then drop the tombstones
///    of the bots its record holds;
/// 4. destroys, as M1: remove what's left, drop the record (the agent, or its `retiring` one);
///
/// then, when `plan.refresh` names agents it left unchanged, or `plan.imported` agents no phase
/// recorded, one bookkeeping save recording the digests of their config inputs and moving those
/// records from `imported` into `agents` (M9 spec §7.1 step 9, §7.7); until then every save keeps
/// them in `imported`. A failed phase returns before it. A plan
/// without changes saves its refreshed records there too, so that save is its only write, and a
/// plan with nothing to refresh saves nothing more.
///
/// Without channel resources, phases 2 and 3 are empty and the run is M1's. `on_change` runs
/// after each completed change: in phase 1 for changes without channel work, after phase 3 for
/// the others, in phase 4 for destroys. Each resource is reached on its own host, and state is
/// saved through `store` after each step, so on failure the stored state reflects every
/// completed one. `store` must hold the lock (M9 spec §7.1): this never locks. A failure on a
/// host keeps its diagnostic (`ssh/...`, with the host); any other is
/// `apply/failed`. Both carry the agent. No remove ever undoes a write of the same apply,
/// whatever the records say. A plan that would write a resource without the values it holds is
/// refused before anything is saved or written; stale records are refreshed before phase 1, so
/// phase 2 knows which bot each one holds. With each completed change, `on_change` gets its
/// `ChangeReport`: the provider's `apply_note`, asked in the context of the change's first
/// resource (this machine's for a change without one), and the warnings its steps left.
pub fn apply_through(
    plan: &Plan,
    state: &State,
    store: &mut dyn StateStore,
    providers: &dyn ProviderResolver,
    hosts: &dyn Hosts,
    on_change: &mut dyn FnMut(&AgentChange, &ChangeReport),
) -> Result<State> {
    let mut save = |state: &State| store.save(state);
    run_phases(plan, state, &mut save, providers, hosts, on_change)
}

/// The four phases, calling `save` wherever they save.
fn run_phases(
    plan: &Plan,
    state: &State,
    save: &mut dyn FnMut(&State) -> Result<()>,
    providers: &dyn ProviderResolver,
    hosts: &dyn Hosts,
    on_change: &mut dyn FnMut(&AgentChange, &ChangeReport),
) -> Result<State> {
    refuse_missing_values(plan)?;
    let mut state = state.clone();
    for stale in &plan.stale_hashes {
        let Some(agent) = state.agents.get_mut(&stale.agent) else {
            continue;
        };
        // In the retiring record when you switch back halfway; the swap then keeps the new hash.
        for recorded in agent
            .all_resources_mut()
            .filter_map(|r| r.get_mut(&stale.id))
        {
            recorded.hash = stale.hash.clone();
            recorded.channel = stale.channel.clone();
            recorded.bot = stale.bot.clone();
            recorded.vars = stale.vars.clone();
        }
    }
    // The workspace a record lacks, for an agent the plan left unchanged (DECISIONS 182 (c)).
    for (name, workspace) in &plan.workspaces {
        if let Some(agent) = state.agents.get_mut(name) {
            agent.workspace = Some(workspace.clone());
        }
    }
    // The real folder a record of an unchanged file lacks (DECISIONS 184 (c)).
    for (name, id, folder) in &plan.folders {
        if let Some(recorded) = state
            .agents
            .get_mut(name)
            .and_then(|a| a.resources.get_mut(id))
        {
            recorded.folder = Some(folder.clone());
        }
    }
    let refreshed = refresh_connections(&mut state, hosts)
        || !plan.stale_hashes.is_empty()
        || !plan.workspaces.is_empty()
        || !plan.folders.is_empty();
    // A plan without changes saves these with its inputs, after the last phase (M9 spec §7.1).
    let unsaved = refreshed && plan.changes.is_empty();
    if refreshed && !unsaved {
        save(&stored(&state, &plan.imported))?;
    }
    let mut run = Run {
        started: state.clone(),
        state,
        pending: plan.imported.clone(),
        save,
        providers,
        hosts,
        wrote: HashSet::new(),
        warnings: HashMap::new(),
    };
    let setups = || {
        plan.changes
            .iter()
            .filter(|c| c.action != AgentAction::Destroy)
    };
    for change in setups() {
        run.step(change, Run::setup)?;
        if !has_channel_work(change) {
            on_change(change, &run.report(change));
        }
    }
    for change in &plan.changes {
        if removed(change, true).next().is_some() {
            run.step(change, Run::release)?;
        }
    }
    for change in setups() {
        if written(change, true).next().is_some() {
            run.step(change, Run::bind)?;
        }
    }
    for change in setups().filter(|c| has_channel_work(c)) {
        on_change(change, &run.report(change));
    }
    for change in plan
        .changes
        .iter()
        .filter(|c| c.action == AgentAction::Destroy)
    {
        run.step(change, Run::destroy)?;
        on_change(change, &run.report(change));
    }
    run.refresh(plan, unsaved)?;
    Ok(run.state)
}

/// What a save writes while the `pending` agents' records wait in `State.imported`, where the
/// state read had them (M9 spec §7.7): `state` with each moved back from `agents`.
fn stored(state: &State, pending: &[String]) -> State {
    let mut stored = state.clone();
    for name in pending {
        if let Some(record) = stored.agents.shift_remove(name) {
            stored.imported.insert(name.clone(), record);
        }
    }
    stored
}

/// Refuses a plan that would write a resource holding variables without their values (a plan
/// made without them), before anything is saved or written (M4 spec §2.1).
fn refuse_missing_values(plan: &Plan) -> Result<()> {
    for change in &plan.changes {
        let missing = change
            .resources
            .iter()
            .find(|r| r.content.is_some() && !r.vars.is_empty() && r.values.is_none());
        if let Some(resource) = missing {
            let message = format!(
                "can't write {} without the values of {}",
                display_label(resource.host.as_deref(), &resource.label),
                resource.vars.join(", ")
            );
            return Err(Diagnostic::error("apply/failed", message)
                .with_agent(&change.agent)
                .into());
        }
    }
    Ok(())
}

/// Makes each remote record (a pending switch's included) remember how its host is reached now,
/// so a later plan places it on the right machine after a port change its file survived. Returns
/// whether anything changed.
fn refresh_connections(state: &mut State, hosts: &dyn Hosts) -> bool {
    let mut changed = false;
    for record in state
        .agents
        .values_mut()
        .flat_map(AgentState::all_resources_mut)
        .flat_map(|r| r.values_mut())
    {
        let Some(host) = record.host.as_deref().and_then(|key| hosts.host(key)) else {
            continue;
        };
        if record.user != host.user || record.port != host.port {
            record.user = host.user.clone();
            record.port = host.port;
            changed = true;
        }
    }
    changed
}

/// What state records for a written resource: the hash of its placeholder render, names only,
/// and for a file on this machine its real folder (DECISIONS 184 (a)).
fn recorded(resource: &ResourceChange, hosts: &dyn Hosts) -> ResourceState {
    let reached = resource.host.as_deref().and_then(|key| hosts.host(key));
    let local = resource.host.is_none() && resource.account.is_none();
    ResourceState {
        label: resource.label.clone(),
        folder: local
            .then(|| crate::fs::real_folder(&resource.id))
            .flatten(),
        host: resource.host.clone(),
        user: reached.and_then(|h| h.user.clone()),
        port: reached.and_then(|h| h.port),
        account: resource.account.clone(),
        channel: resource.channel.clone(),
        bot: resource.bot.clone(),
        vars: resource.vars.clone(),
        hash: hash_content(resource.content.as_deref().unwrap_or_default()),
    }
}

/// Writes `resource`, of `change`, on its host: its value render when it holds values
/// (`apply_plan` refused a plan without them), else its content.
fn write(
    change: &AgentChange,
    resource: &ResourceChange,
    provider: &dyn Provider,
    hosts: &dyn Hosts,
) -> Result<()> {
    let content = resource
        .values
        .as_ref()
        .or(resource.content.as_ref())
        .cloned()
        .unwrap_or_default();
    let (ctx, id) = reach(change, resource, provider, hosts)?;
    unlink_in_workspace(change, resource, id)?;
    let to_write = Resource {
        id: id.to_string(),
        label: resource.label.clone(),
        content,
        channel: resource.channel.clone(),
        uploads: resource.uploads.clone(),
    };
    provider.write(&to_write, &ctx)
}

/// Removes a link at the local file `id` names when it sits in `change`'s workspace, so the
/// write replaces it with a regular file instead of following it (DECISIONS 178 (b)). Outside
/// the workspace (the tool's own config in your home) the link is left for the write to follow.
fn unlink_in_workspace(change: &AgentChange, resource: &ResourceChange, id: &str) -> Result<()> {
    // A managed block's file is refused at plan time when it's a link (DECISIONS 180 (c)).
    if resource.host.is_some() || resource.account.is_some() || id.contains('#') {
        return Ok(());
    }
    let (Some(workspace), Some(path)) = (change.workspace.as_deref(), crate::plan::file_path(id))
    else {
        return Ok(());
    };
    let path = std::path::Path::new(path);
    if !path.starts_with(workspace)
        || !std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
    {
        return Ok(());
    }
    std::fs::remove_file(path).map_err(|e| {
        escadre_provider::Error::Message(format!(
            "can't replace the link at {}: {e}",
            path.display()
        ))
    })
}

/// The context of the host or account `resource`, of `change`, lives on, and its id as the
/// provider knows it.
fn reach<'h, 'r>(
    change: &AgentChange,
    resource: &'r ResourceChange,
    provider: &dyn Provider,
    hosts: &'h dyn Hosts,
) -> Result<(ProviderContext<'h>, &'r str)> {
    if let Some(var) = resource.account.as_deref() {
        let ctx = hosts.account(provider.name(), var)?;
        return Ok((ctx, id_in_account(var, &resource.id)));
    }
    let host = resource.host.as_deref();
    let ctx = provider_context(hosts, host, provider, &change.materialized)?;
    Ok((ctx, provider_id(host, &resource.id)))
}

fn has_channel_work(change: &AgentChange) -> bool {
    change.resources.iter().any(|r| r.channel.is_some())
}

/// The resources `change` removes that are (`true`) or aren't (`false`) channel resources.
fn removed(
    change: &AgentChange,
    channel: bool,
) -> impl DoubleEndedIterator<Item = &ResourceChange> {
    change
        .resources
        .iter()
        .filter(move |r| r.action == ResourceAction::Delete && r.channel.is_some() == channel)
}

/// The resources `change` writes that are (`true`) or aren't (`false`) channel resources.
fn written(change: &AgentChange, channel: bool) -> impl Iterator<Item = &ResourceChange> {
    change
        .resources
        .iter()
        .filter(move |r| r.content.is_some() && r.channel.is_some() == channel)
}

/// One apply in progress.
struct Run<'a> {
    state: State,
    /// The agents whose record `state` took from `State.imported` (`Plan::imported`) and phase 1
    /// hasn't recorded yet: each save keeps them there (M9 spec §7.7).
    pending: Vec<String>,
    /// State as the apply found it: where each record's bots were held, before phase 1 records
    /// a move.
    started: State,
    /// Where each save goes: the store, or `state.json` straight.
    save: &'a mut dyn FnMut(&State) -> Result<()>,
    providers: &'a dyn ProviderResolver,
    hosts: &'a dyn Hosts,
    /// The places of every write so far.
    wrote: HashSet<Place>,
    /// The warnings each change's steps left so far, until its report takes them: a change with
    /// channel work reports only after phase 3, so a provider's warnings are taken after each
    /// step.
    warnings: HashMap<ChangeKey, Vec<Diagnostic>>,
}

/// A change within its plan: an agent has at most one change per provider and kind (a create or
/// update, or a destroy).
type ChangeKey = (String, String, bool);

fn change_key(change: &AgentChange) -> ChangeKey {
    (
        change.agent.clone(),
        change.provider.clone(),
        change.action == AgentAction::Destroy,
    )
}

impl Run<'_> {
    /// Runs one phase of `change` with its provider, naming the agent on failure.
    fn step(
        &mut self,
        change: &AgentChange,
        phase: fn(&mut Self, &AgentChange, &dyn Provider) -> Result<()>,
    ) -> Result<()> {
        let outcome = self.provider(change).and_then(|provider| {
            let done = phase(self, change, provider.as_ref());
            self.warnings
                .entry(change_key(change))
                .or_default()
                .extend(provider.take_warnings());
            done
        });
        outcome.map_err(|error| {
            let d = match error {
                // A host's failure, or the store's (a save refused or moved, M9 spec §4.2): its
                // code and fix stand.
                Error::Diagnostic(d) if d.host.is_some() || d.code.starts_with("state/") => *d,
                error => Diagnostic::error("apply/failed", error.to_string()),
            };
            // A destroy's agent comes from its state record.
            Error::from(match change.action {
                AgentAction::Destroy => shown::for_agent(d, &change.agent),
                _ => d.with_agent(&change.agent),
            })
        })
    }

    /// The provider of `change`, which must be available.
    fn provider(&self, change: &AgentChange) -> Result<Arc<dyn Provider>> {
        self.providers
            .resolve_recorded(&change.provider, change.action == AgentAction::Destroy)?
            .ok_or_else(|| Error::from(unavailable(&change.agent, &change.provider)))
    }

    fn save(&mut self) -> Result<()> {
        (self.save)(&stored(&self.state, &self.pending))
    }

    /// The report of `change`, now complete: its provider's note, then every warning its steps
    /// left. Both come after the change is done, so neither can stop it: a provider that can't be
    /// found again, or fails to give its note, gives a `provider/failed` warning instead, and
    /// every warning is a warning.
    fn report(&mut self, change: &AgentChange) -> ChangeReport {
        let mut warnings = self
            .warnings
            .remove(&change_key(change))
            .unwrap_or_default();
        let note = self.note(change).unwrap_or_else(|error| {
            warnings.push(error.into_diagnostic("provider/failed"));
            None
        });
        for warning in &mut warnings {
            warning.severity = Severity::Warning;
            warning.agent.get_or_insert_with(|| change.agent.clone());
        }
        ChangeReport { note, warnings }
    }

    /// The note of `change`: its provider's `apply_note`, asked in the context of the change's
    /// first resource, or this machine's for a change without one.
    fn note(&self, change: &AgentChange) -> Result<Option<String>> {
        let provider = self.provider(change)?;
        let ctx = match change.resources.first() {
            Some(resource) => reach(change, resource, provider.as_ref(), self.hosts)?.0,
            None => provider_context(self.hosts, None, provider.as_ref(), &change.materialized)?,
        };
        provider.apply_note(&change.agent, change_action(change.action), &ctx)
    }

    /// The resources of the record `change` works on: its agent's own, or the `retiring` one of
    /// that provider (a switch's destroy).
    fn record(&mut self, change: &AgentChange) -> Option<&mut IndexMap<String, ResourceState>> {
        let agent = self.state.agents.get_mut(&change.agent)?;
        match &mut agent.retiring {
            Some(retiring) if retiring.provider == change.provider => Some(&mut retiring.resources),
            _ => (agent.provider == change.provider).then_some(&mut agent.resources),
        }
    }

    /// Records what `change` writes in this phase (its channel resources, or the others) in its
    /// agent's record, dropping the records those writes replace (another key for the same
    /// machine), and takes those ids from every other agent, so no two agents record one file.
    /// The caller saves it all at once.
    fn record_writes(&mut self, change: &AgentChange, channel: bool) {
        let writes: Vec<&ResourceChange> = written(change, channel).collect();
        let replaced = |id: &String, recorded: &ResourceState| {
            recorded.channel.is_some() == channel && change.replaces.contains(id)
        };
        let hosts = self.hosts;
        for (agent, entry) in self.state.agents.iter_mut() {
            if agent == &change.agent {
                entry.resources.retain(|id, r| !replaced(id, r));
                for resource in &writes {
                    entry
                        .resources
                        .insert(resource.id.clone(), recorded(resource, hosts));
                }
            } else {
                for records in entry.all_resources_mut() {
                    records.retain(|id, r| !replaced(id, r) && !writes.iter().any(|w| &w.id == id));
                }
            }
        }
    }

    /// Writes what `change` writes in this phase, in render order. A local file whose real
    /// folder the write changed (a link at it replaced, not followed) records the new one, and
    /// that is saved (DECISIONS 184 (a)).
    fn write_all(
        &mut self,
        change: &AgentChange,
        channel: bool,
        provider: &dyn Provider,
    ) -> Result<()> {
        let mut moved = false;
        for resource in written(change, channel) {
            write(change, resource, provider, self.hosts)?;
            self.wrote.insert(reached_place(
                self.hosts,
                resource.host.as_deref(),
                &resource.id,
            ));
            let Some(record) = self
                .state
                .agents
                .get_mut(&change.agent)
                .and_then(|a| a.resources.get_mut(&resource.id))
                .filter(|r| r.folder.is_some())
            else {
                continue;
            };
            let folder = crate::fs::real_folder(&resource.id);
            if record.folder != folder {
                record.folder = folder;
                moved = true;
            }
        }
        if moved {
            self.save()?;
        }
        Ok(())
    }

    /// Removes `resource`, of `change`, unless this apply wrote its file: that remove would undo
    /// the write. A local file that isn't there any more leaves a warning: the run never reports
    /// a removal it couldn't do as a silent success (DECISIONS 185 (a), 186 (b)).
    fn remove(
        &mut self,
        change: &AgentChange,
        resource: &ResourceChange,
        provider: &dyn Provider,
    ) -> Result<()> {
        let place = reached_place(self.hosts, resource.host.as_deref(), &resource.id);
        if self.wrote.contains(&place) {
            return Ok(());
        }
        let (ctx, id) = reach(change, resource, provider, self.hosts)?;
        let local = resource.host.is_none() && resource.account.is_none();
        if let Some(path) = crate::plan::file_path(id).filter(|_| local)
            && !ctx.fs.exists(path)?
        {
            let gone = Diagnostic::warning(
                "resource/gone",
                format!(
                    "{} isn't there anymore, so Escadre had nothing to remove",
                    resource.shown_label()
                ),
            );
            self.warnings
                .entry(change_key(change))
                .or_default()
                .push(gone);
        }
        provider.remove(id, &ctx)
    }

    /// Phase 1. Record first, so an interrupted write shows up as a change, never as an
    /// unmanaged file. A switch keeps the old record under `retiring` until its destroy has
    /// run; switching back to the retiring provider swaps the two.
    fn setup(&mut self, change: &AgentChange, provider: &dyn Provider) -> Result<()> {
        let (mut resources, retiring) = match self.state.agents.get(&change.agent) {
            None => (IndexMap::new(), None),
            Some(previous) if previous.provider == change.provider => {
                (previous.resources.clone(), previous.retiring.clone())
            }
            Some(previous) => {
                let back = previous
                    .retiring
                    .as_ref()
                    .filter(|r| r.provider == change.provider);
                let old = RetiringState {
                    provider: previous.provider.clone(),
                    target: previous.target.clone(),
                    resources: previous.resources.clone(),
                };
                (
                    back.map(|r| r.resources.clone()).unwrap_or_default(),
                    Some(old),
                )
            }
        };
        // What a switch takes over, ahead of what it writes (M8 spec §3.4).
        for resource in &change.taken_over {
            resources.insert(resource.id.clone(), recorded(resource, self.hosts));
        }
        self.state.agents.insert(
            change.agent.clone(),
            AgentState {
                provider: change.provider.clone(),
                target: change.target.clone(),
                workspace: change
                    .workspace
                    .as_deref()
                    .map(crate::paths::recorded_workspace),
                owner: change.owner.clone(),
                audience: change.audience,
                rights: change.next_rights.clone().unwrap_or_default(),
                listens: change.next_listens.clone(),
                inputs: change.next_inputs.clone(),
                resources,
                retiring,
            },
        );
        // Recorded under `agents` from this save on.
        self.pending.retain(|name| name != &change.agent);
        self.record_writes(change, false);
        self.save()?;
        self.write_all(change, false, provider)?;
        self.drop_taken_over(change)?;
        if removed(change, true).next().is_none() {
            self.remove_rest(change, provider)?;
        }
        Ok(())
    }

    /// Once written, what `change` took over is no longer its `retiring` record's: dropped from
    /// it, its file kept, and saved.
    fn drop_taken_over(&mut self, change: &AgentChange) -> Result<()> {
        if change.taken_over.is_empty() {
            return Ok(());
        }
        let agent = self.state.agents.get_mut(&change.agent);
        if let Some(retiring) = agent.and_then(|a| a.retiring.as_mut()) {
            for resource in &change.taken_over {
                retiring.resources.shift_remove(&resource.id);
            }
        }
        self.save()
    }

    /// The non-channel resources a create or update removes, in state order, dropping each and
    /// saving. A remove `wrote` skips is forgotten too.
    fn remove_rest(&mut self, change: &AgentChange, provider: &dyn Provider) -> Result<()> {
        for resource in removed(change, false) {
            self.remove(change, resource, provider)?;
            if let Some(record) = self.record(change) {
                record.shift_remove(&resource.id);
            }
            self.save()?;
        }
        Ok(())
    }

    /// Phase 2: the channel resources `change` drops, last recorded first. Once its record holds
    /// none of a bot's resources, the bot gets a tombstone, saved with that removal, so a failure
    /// later never forgets who held it. Then a create or update removes the rest of what it drops
    /// (an agent's entry, its files), which phase 1 kept for after its bindings.
    fn release(&mut self, change: &AgentChange, provider: &dyn Provider) -> Result<()> {
        for resource in removed(change, true).rev() {
            self.remove(change, resource, provider)?;
            let mut still_held = false;
            if let Some(record) = self.record(change) {
                record.shift_remove(&resource.id);
                still_held = record
                    .values()
                    .any(|r| r.bot.is_some() && r.bot == resource.bot);
            }
            if !still_held && let Some(tombstone) = self.tombstone(change, resource) {
                self.state.released.retain(|r| r.bot != tombstone.bot);
                self.state.released.push(tombstone);
            }
            self.save()?;
        }
        if change.action != AgentAction::Destroy {
            self.remove_rest(change, provider)?;
        }
        Ok(())
    }

    /// Who held the bot of `resource` until `change` released it: the record as the apply found
    /// it, and every file `change` takes the bot out of. `None` for a resource without a bot.
    fn tombstone(&self, change: &AgentChange, resource: &ResourceChange) -> Option<Released> {
        let (bot, channel) = (resource.bot.as_ref()?, resource.channel.as_ref()?);
        let mut files: Vec<String> = removed(change, true)
            .filter(|r| r.bot.as_ref() == Some(bot))
            .map(|r| file_of(provider_id(r.host.as_deref(), &r.id)).to_string())
            .collect();
        files.sort();
        files.dedup();
        let target = self
            .started
            .agents
            .get(&change.agent)
            .and_then(|a| a.records().find(|r| r.provider == change.provider))
            .map_or_else(|| change.target.clone(), |r| r.target.map(str::to_string));
        Some(Released {
            bot: bot.clone(),
            channel: channel.clone(),
            agent: change.agent.clone(),
            provider: change.provider.clone(),
            target,
            host: resource.host.clone(),
            files,
        })
    }

    /// Phase 3: record, then write, the channel resources of a create or update. Every bot its
    /// record holds is then bound, including one an earlier run wrote before it failed, so none
    /// keeps a tombstone.
    fn bind(&mut self, change: &AgentChange, provider: &dyn Provider) -> Result<()> {
        self.record_writes(change, true);
        self.save()?;
        self.write_all(change, true, provider)?;
        let held: Vec<String> = self
            .record(change)
            .map(|record| record.values().filter_map(|r| r.bot.clone()).collect())
            .unwrap_or_default();
        self.state.released.retain(|r| !held.contains(&r.bot));
        self.save()
    }

    /// After phase 4: record the inputs of the agents `plan` left unchanged, and move into
    /// `agents` the imported records no phase recorded (M9 spec §7.1 step 9), in one save, also
    /// when `unsaved` refreshed records wait for it.
    fn refresh(&mut self, plan: &Plan, unsaved: bool) -> Result<()> {
        if plan.refresh.is_empty() && !unsaved && self.pending.is_empty() {
            return Ok(());
        }
        self.pending.clear();
        for (name, inputs) in &plan.refresh {
            if let Some(record) = self.state.agents.get_mut(name) {
                record.inputs = inputs.clone();
            }
        }
        self.save()
    }

    /// Phase 4: remove what's left of the record, then drop it: a pending switch's old record,
    /// or the agent's own.
    fn destroy(&mut self, change: &AgentChange, provider: &dyn Provider) -> Result<()> {
        for resource in removed(change, false) {
            self.remove(change, resource, provider)?;
        }
        if let Some(agent) = self.state.agents.get_mut(&change.agent) {
            if agent
                .retiring
                .as_ref()
                .is_some_and(|r| r.provider == change.provider)
            {
                agent.retiring = None;
            } else if agent.provider == change.provider {
                self.state.agents.shift_remove(&change.agent);
            }
        }
        self.save()
    }
}
