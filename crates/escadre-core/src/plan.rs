use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::path::Path;

use escadre_provider::{
    AgentSpec, ChangeAction, Diagnostic, Error, HostInfo, InspectState, PathSegment, Provider,
    ProviderContext, ReadOnlyFs, Resource, Rights, Secret, Upload, mask,
};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::api::{account_id, agent_account, id_in_account};
use crate::grammar::{is_name, is_variable_name};
use crate::handover::{
    Handover, Holder, Known, Wanted, file_of, gateway, handover_diagnostic, holders, known,
};
use crate::hosts::{
    Hosts, Place, dedupe_unreachable, display_label, key_machine, located_id, machine,
    provider_context, provider_id, reached_place,
};
use crate::load::LoadedConfig;
use crate::paths::{normalize, resolve_path};
use crate::resolve::{
    ProviderResolver, ResolvedAgent, by_location, channel_marks, escadre_ids, workspace_is_home,
};
use crate::rights::format_right;
use crate::secrets::value_char;
use crate::shown::{self, Kind};
use crate::state::{
    AgentState, Record, ResourceState, RightsState, State, hash_content, recorded_vars,
};
use crate::targets::Host;
use crate::team::{Audience, team_features};

// The plan types serialize to the `changes` of `--json` (M2 spec §6).

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentAction {
    #[default]
    Create,
    Update,
    Destroy,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ResourceAction {
    #[default]
    Create,
    Update,
    Delete,
}

/// What happened to a managed resource since the last apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Outside {
    Changed,
    Deleted,
    /// Only secret values differ: a rotated token, or one changed by hand.
    Secret,
    /// A value it holds isn't set, and its hash differs from state's.
    Unchecked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Sign {
    #[serde(rename = "+")]
    Plus,
    #[serde(rename = "-")]
    Minus,
    /// A handover of a channel the agent already listened to under that name.
    #[serde(rename = "~")]
    Tilde,
}

/// One `listens` line of a create or update (M4 spec §6.5). Names only. A dropped channel comes
/// from the state record, and is serialized as `shown::name_json` shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListensChange {
    pub sign: Sign,
    pub channel: String,
    /// Who held the bot, when the channel changes hands.
    pub handover: Option<Handover>,
}

impl ListensChange {
    /// The channel as its line shows it: a dropped one comes from the state record.
    pub fn shown(&self) -> Cow<'_, str> {
        match self.sign {
            Sign::Minus => Cow::Owned(shown::name(Kind::Channel, &self.channel)),
            _ => Cow::Borrowed(&self.channel),
        }
    }
}

impl Serialize for ListensChange {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct JsonListens<'a> {
            sign: Sign,
            channel: Option<Cow<'a, str>>,
            #[serde(skip_serializing_if = "Option::is_none")]
            handover: Option<&'a Handover>,
        }
        JsonListens {
            sign: self.sign,
            channel: json_name(self.sign == Sign::Minus, &self.channel),
            handover: self.handover.as_ref(),
        }
        .serialize(serializer)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Allow,
    Ask,
    Deny,
}

impl Level {
    pub const ALL: [Level; 3] = [Level::Allow, Level::Ask, Level::Deny];

    pub fn as_str(self) -> &'static str {
        match self {
            Level::Allow => "allow",
            Level::Ask => "ask",
            Level::Deny => "deny",
        }
    }
}

impl RightsState {
    pub fn level(&self, level: Level) -> &[String] {
        match level {
            Level::Allow => &self.allow,
            Level::Ask => &self.ask,
            Level::Deny => &self.deny,
        }
    }

    pub fn from_rights(rights: &Rights) -> RightsState {
        let strings = |list: &[escadre_provider::Right]| list.iter().map(format_right).collect();
        RightsState {
            allow: strings(&rights.allow),
            ask: strings(&rights.ask),
            deny: strings(&rights.deny),
        }
    }
}

/// `Debug` shows `values` by length only, since it holds secret values, and `uploads` by count.
/// Serialized as `JsonResource`.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ResourceChange {
    /// The located id, the resource's key in state.
    pub id: String,
    /// The host key of a remote resource; `None` on this machine.
    pub host: Option<String>,
    /// M6: the key variable of the account an API resource lives in.
    pub account: Option<String>,
    /// The provider's label; output shows `<host>:<label>` for a remote resource.
    pub label: String,
    pub action: ResourceAction,
    pub outside: Option<Outside>,
    /// For `Outside::Unchecked`: the variables it holds that aren't set, in `vars` order.
    pub unset: Vec<String>,
    /// The channel a channel resource binds its agent to.
    pub channel: Option<String>,
    /// For `Create` and `Update`: the placeholder render, what state hashes. Never serialized.
    pub content: Option<String>,
    /// The value render, what `apply` writes, when the resource holds variables and every one is
    /// resolved. Never serialized.
    pub values: Option<String>,
    /// That channel's bot (its token's variable name). Never serialized.
    pub bot: Option<String>,
    /// The materialized variables it holds. Never serialized.
    pub vars: Vec<String>,
    /// M6: the files the provider uploads when it writes the resource. Never serialized.
    pub uploads: Vec<Upload>,
}

impl ResourceChange {
    /// `<host>:<label>`, or the label alone on this machine, as a plan line shows it. A deleted
    /// resource's come from its state record, so they're shown as `shown::name` shows them.
    pub fn shown_label(&self) -> String {
        match self.action {
            ResourceAction::Delete => display_label(
                self.host
                    .as_deref()
                    .map(|h| shown::name(Kind::Host, h))
                    .as_deref(),
                &shown::name(Kind::Label, &self.label),
            ),
            _ => display_label(self.host.as_deref(), &self.label),
        }
    }
}

/// A `ResourceChange` in `--json` (M2 spec §6). A deleted resource's values come from its state
/// record: each is `null` when it isn't shown (DECISIONS 158).
#[derive(Serialize)]
struct JsonResource<'a> {
    id: Option<Cow<'a, str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    host: Option<Option<Cow<'a, str>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    account: Option<Option<Cow<'a, str>>>,
    label: Option<Cow<'a, str>>,
    action: ResourceAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    outside: Option<Outside>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unset: Vec<Option<Cow<'a, str>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    channel: Option<Option<Cow<'a, str>>>,
}

/// `raw` as `--json` shows it: through `shown::name_json` when it was read from the state
/// (`recorded`), else as it is.
fn json_name(recorded: bool, raw: &str) -> Option<Cow<'_, str>> {
    match recorded {
        true => shown::name_json(raw).map(Cow::Owned),
        false => Some(Cow::Borrowed(raw)),
    }
}

/// `json_name` for a value with a grammar, through `shown::grammar_json`.
fn json_grammar(recorded: bool, raw: &str, ok: fn(&str) -> bool) -> Option<Cow<'_, str>> {
    match recorded {
        true => shown::grammar_json(raw, ok).map(Cow::Owned),
        false => Some(Cow::Borrowed(raw)),
    }
}

impl Serialize for ResourceChange {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let recorded = self.action == ResourceAction::Delete;
        let named = |raw| json_name(recorded, raw);
        let grammar = |raw, ok| json_grammar(recorded, raw, ok);
        JsonResource {
            id: named(&self.id),
            host: self.host.as_deref().map(named),
            account: self.account.as_deref().map(named),
            label: named(&self.label),
            action: self.action,
            outside: self.outside,
            unset: self
                .unset
                .iter()
                .map(|v| grammar(v, is_variable_name))
                .collect(),
            channel: self.channel.as_deref().map(named),
        }
        .serialize(serializer)
    }
}

impl fmt::Debug for ResourceChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        struct Bytes(usize);
        impl fmt::Debug for Bytes {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "<{} bytes>", self.0)
            }
        }
        struct Uploads(usize);
        impl fmt::Debug for Uploads {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "<{} uploads>", self.0)
            }
        }
        f.debug_struct("ResourceChange")
            .field("id", &self.id)
            .field("host", &self.host)
            .field("account", &self.account)
            .field("label", &self.label)
            .field("action", &self.action)
            .field("outside", &self.outside)
            .field("unset", &self.unset)
            .field("channel", &self.channel)
            .field("content", &self.content)
            .field("values", &self.values.as_ref().map(|v| Bytes(v.len())))
            .field("bot", &self.bot)
            .field("vars", &self.vars)
            .field("uploads", &Uploads(self.uploads.len()))
            .finish()
    }
}

/// Serialized with a removed right, read from the state record, as `shown::name_json` shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RightsChange {
    pub sign: Sign,
    pub level: Level,
    pub right: String,
}

impl RightsChange {
    /// The right as its line shows it: a removed one comes from the state record.
    pub fn shown(&self) -> Cow<'_, str> {
        match self.sign {
            Sign::Minus => Cow::Owned(shown::name(Kind::Right, &self.right)),
            _ => Cow::Borrowed(&self.right),
        }
    }
}

impl Serialize for RightsChange {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct JsonRight<'a> {
            sign: Sign,
            level: Level,
            right: Option<Cow<'a, str>>,
        }
        JsonRight {
            sign: self.sign,
            level: self.level,
            right: json_name(self.sign == Sign::Minus, &self.right),
        }
        .serialize(serializer)
    }
}

/// What an ownership line is about (M9 spec §6.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OwnershipKey {
    Owner,
    Audience,
}

impl OwnershipKey {
    pub fn as_str(self) -> &'static str {
        match self {
            OwnershipKey::Owner => "owner",
            OwnershipKey::Audience => "audience",
        }
    }
}

/// One ownership line of an update or a provider switch's create (M9 spec §6.1). The record's
/// values (`-`'s value, `was`) come from the state, and are serialized as `shown::name_json`
/// shows them.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct OwnershipChange {
    /// `+`, `-` or `~`, serialized as a one-character string.
    pub sign: char,
    pub key: OwnershipKey,
    /// The new value; for `-`, the one the record had.
    pub value: String,
    /// The record's value, for `~`.
    #[serde(default)]
    pub was: Option<String>,
}

impl OwnershipChange {
    /// The value as its line shows it: for `-`, the record's.
    pub fn shown_value(&self) -> Cow<'_, str> {
        match self.sign {
            '-' => Cow::Owned(shown::name(Kind::Owner, &self.value)),
            _ => Cow::Borrowed(&self.value),
        }
    }

    /// The record's value, for `~`, as its line shows it.
    pub fn shown_was(&self) -> Option<String> {
        self.was.as_deref().map(|was| shown::name(Kind::Owner, was))
    }
}

impl Serialize for OwnershipChange {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct JsonOwnership<'a> {
            sign: char,
            key: OwnershipKey,
            value: Option<Cow<'a, str>>,
            #[serde(skip_serializing_if = "Option::is_none")]
            was: Option<Option<String>>,
        }
        JsonOwnership {
            sign: self.sign,
            key: self.key,
            value: json_name(self.sign == '-', &self.value),
            was: self.was.as_deref().map(shown::name_json),
        }
        .serialize(serializer)
    }
}

/// Serialized as `JsonChange` (M2 spec §6, M9 spec §6.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentChange {
    pub agent: String,
    pub provider: String,
    /// The target the agent is on after the change (before it, for a destroy); `None` on this machine.
    pub target: Option<String>,
    /// M9: from the config for a create or update, from the agent's state record for a destroy.
    pub owner: Option<String>,
    /// M9: from the same place as `owner`.
    pub audience: Audience,
    pub action: AgentAction,
    /// A destroy of the previous provider's resources, run after the new provider's create.
    pub after_create: bool,
    /// M9: owner and audience lines, against the agent's record, for an update or a switch's
    /// create.
    pub ownership: Vec<OwnershipChange>,
    /// M9, offline only: the keys of `INPUT_KEYS` whose digest differs from the record's, in that
    /// order (§6.2).
    pub inputs: Vec<String>,
    /// M9, offline only: `false` for an update whose record has no inputs to compare with.
    pub inputs_recorded: bool,
    pub rights: Vec<RightsChange>,
    pub listens: Vec<ListensChange>,
    pub resources: Vec<ResourceChange>,
    /// The line `apply` prints after this change, from the provider's `gateway_hint`, with
    /// `on <host>: ` in front for a remote placement. Never serialized.
    pub hint: Option<String>,
    /// The rights to record, for `Create` and `Update`. Never serialized.
    pub next_rights: Option<RightsState>,
    /// The channels to record as listened to, for `Create` and `Update`. Never serialized.
    pub next_listens: Vec<String>,
    /// State records of files this change writes under another key for the same machine (the
    /// host entry changed, `ci-1.internal` to `deploy@ci-1.internal`). Apply drops them in the
    /// same save that records the change, instead of removing the file. Never serialized.
    pub replaces: Vec<String>,
    /// The variables the agent materializes (for a destroy, those its record holds), which this
    /// machine's `env_present` leaves out. Never serialized.
    pub materialized: Vec<String>,
    /// M8: the resources a switch takes over from the record it leaves, changed or not, in
    /// render order, with their placeholder render: recorded under the new provider first, then
    /// dropped from that record once written. The changed ones are in `resources` too. Never
    /// serialized.
    pub taken_over: Vec<ResourceChange>,
    /// M9: the digests of the agent's config inputs to record (§7.8), for `Create` and `Update`
    /// when the file uses team features; empty otherwise. Never serialized.
    pub next_inputs: IndexMap<String, String>,
    /// The agent's workspace on this machine, for a create or update there: a link at a managed
    /// file inside it is replaced, not followed (DECISIONS 178 (b)). Never serialized.
    pub workspace: Option<String>,
}

/// Like a derived `Default`, except that the record's inputs count as recorded, so a change
/// built from it serializes as before M9.
impl Default for AgentChange {
    fn default() -> AgentChange {
        AgentChange {
            agent: String::new(),
            provider: String::new(),
            target: None,
            owner: None,
            audience: Audience::default(),
            action: AgentAction::default(),
            after_create: false,
            ownership: Vec::new(),
            inputs: Vec::new(),
            inputs_recorded: true,
            rights: Vec::new(),
            listens: Vec::new(),
            resources: Vec::new(),
            hint: None,
            next_rights: None,
            next_listens: Vec::new(),
            replaces: Vec::new(),
            materialized: Vec::new(),
            taken_over: Vec::new(),
            next_inputs: IndexMap::new(),
            workspace: None,
        }
    }
}

/// An `AgentChange` in `--json`: `owner` when the change has one, and `audience` exactly then,
/// so a change without an owner reads as before M9; offline, the differing `inputs`, and
/// `inputsRecorded` only when it's `false` (§6.3).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct JsonChange<'a> {
    agent: Option<Cow<'a, str>>,
    provider: Option<Cow<'a, str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<Option<Cow<'a, str>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    owner: Option<Option<Cow<'a, str>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    audience: Option<Audience>,
    action: AgentAction,
    after_create: bool,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    ownership: &'a [OwnershipChange],
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    inputs: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    inputs_recorded: Option<bool>,
    rights: &'a [RightsChange],
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    listens: &'a [ListensChange],
    resources: &'a [ResourceChange],
}

impl Serialize for AgentChange {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // A destroy's agent, provider, target and owner come from its state record.
        let recorded = self.action == AgentAction::Destroy;
        let provider = match recorded {
            true => shown::provider_json(&self.provider).map(Cow::Owned),
            false => Some(Cow::Borrowed(self.provider.as_str())),
        };
        JsonChange {
            agent: json_name(recorded, &self.agent),
            provider,
            target: self
                .target
                .as_deref()
                .map(|t| json_grammar(recorded, t, is_name)),
            owner: self.owner.as_deref().map(|o| json_name(recorded, o)),
            audience: self.owner.as_ref().map(|_| self.audience),
            action: self.action,
            after_create: self.after_create,
            ownership: &self.ownership,
            inputs: &self.inputs,
            inputs_recorded: (!self.inputs_recorded).then_some(false),
            rights: &self.rights,
            listens: &self.listens,
            resources: &self.resources,
        }
        .serialize(serializer)
    }
}

/// A resource that already holds the desired content but was recorded otherwise: with another
/// hash (edited by hand, then the same edit made in the config), or other variable names (a
/// variable renamed, its value kept). Apply refreshes the record silently.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StaleHash {
    pub agent: String,
    pub id: String,
    /// The hash of the content on disk (its values masked back to placeholders), which is also
    /// the desired content.
    pub hash: String,
    /// What the render says of it, names only: its channel, that channel's bot, the
    /// materialized variables it holds.
    pub channel: Option<String>,
    pub bot: Option<String>,
    pub vars: Vec<String>,
}

impl StaleHash {
    /// Whether `recorded` already says all of this.
    fn is_recorded(&self, recorded: &ResourceState) -> bool {
        self.hash == recorded.hash
            && self.channel == recorded.channel
            && self.bot == recorded.bot
            && self.vars == recorded.vars
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// Unchanged agents are left out.
    pub changes: Vec<AgentChange>,
    /// Hashes apply records without writing anything. They aren't changes, so the plan doesn't show them.
    pub stale_hashes: Vec<StaleHash>,
    /// M9: the agents left out whose record lacks the digests of their config inputs, or holds
    /// others, with the ones `apply` records in its bookkeeping save (§7.1 step 9), in config
    /// order. Empty when the file uses no team features. Never serialized.
    pub refresh: IndexMap<String, IndexMap<String, String>>,
    /// M11: the agents left out whose record lacks its workspace, with the one `apply` records
    /// (canonical), so even an apply without changes fills it in (DECISIONS 182 (c)). Never
    /// serialized.
    pub workspaces: IndexMap<String, String>,
    /// M11: for a configured agent on this machine, each local file its record keeps unchanged
    /// without a real folder (written before DECISIONS 184), as (agent, id, folder), so an apply
    /// fills it in and the file can be removed later. Never serialized.
    pub folders: Vec<(String, String, String)>,
    /// M9: the engine that made it. An offline plan is never applied.
    pub mode: PlanMode,
    /// M9: the agents whose record the plan took from `State.imported` (spec §7.7), which the
    /// caller sets from `imported_view`. `apply_through` keeps each there until it records it.
    pub imported: Vec<String>,
}

/// How a plan compares the config (M9 spec §6.2). `Online` reads each placement through its
/// provider. `Offline` compares the config with the recorded state only: it never calls a
/// provider's `inspect`, `render` or `read`, never reaches `Hosts`, reads no value, and needs
/// `PlanInputs::config`, without which no record's inputs can be compared.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlanMode {
    #[default]
    Online,
    Offline,
}

/// How many agent lines a plan has, by action.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub create: usize,
    pub update: usize,
    pub destroy: usize,
}

impl Plan {
    pub fn summary(&self) -> Summary {
        let count = |action| self.changes.iter().filter(|c| c.action == action).count();
        Summary {
            create: count(AgentAction::Create),
            update: count(AgentAction::Update),
            destroy: count(AgentAction::Destroy),
        }
    }
}

pub struct PlanOutput {
    pub plan: Plan,
    /// The core's channel diagnostics (`channel/handover`, `channel/restart`, `switch/model`,
    /// `state/channel-held-twice`), by location. An error means the plan must not be applied.
    pub channel_diagnostics: Vec<Diagnostic>,
    /// `inspect` warnings and any errors; an error means the plan must not be applied.
    pub diagnostics: Vec<Diagnostic>,
    /// Agents an error kept out of the plan, in name order: their own, or the other side of a
    /// handover. Failures are reported once per host and account, so some have no diagnostic
    /// naming them.
    pub blocked: Vec<String>,
}

/// What a plan knows beyond agents and state. `Debug` shows names only.
#[derive(Clone, Default)]
pub struct PlanInputs<'a> {
    /// Resolved secret values, by name. A materialized name missing here is unset.
    pub values: BTreeMap<String, String>,
    /// `apply` without `--handover`: every handover is an error.
    pub refuse_handovers: bool,
    /// The plan is for `apply`: render with the values too, for the resources to write. A plan
    /// only to show never does, so no value reaches a provider's `render` (M4 spec §2.3).
    pub for_apply: bool,
    /// Locates the core's diagnostics, and `inspect`'s for agents that listen to channels.
    pub config: Option<&'a LoadedConfig>,
    /// M9: the engine that runs. Left out of `Debug`, which shows what the plan knows.
    pub mode: PlanMode,
}

impl fmt::Debug for PlanInputs<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&String> = self.values.keys().collect();
        f.debug_struct("PlanInputs")
            .field("values", &names)
            .field("refuse_handovers", &self.refuse_handovers)
            .field("for_apply", &self.for_apply)
            .field("config", &self.config.map(|c| c.display_path.as_str()))
            .finish()
    }
}

/// `-` for strings that left a level (previous order), then `+` for strings that joined it (next order),
/// level by level: allow, ask, deny.
pub fn diff_rights(previous: &RightsState, next: &RightsState) -> Vec<RightsChange> {
    let mut changes = Vec::new();
    for level in Level::ALL {
        let (before, after) = (previous.level(level), next.level(level));
        for right in before.iter().filter(|r| !after.contains(r)) {
            changes.push(RightsChange {
                sign: Sign::Minus,
                level,
                right: right.clone(),
            });
        }
        for right in after.iter().filter(|r| !before.contains(r)) {
            changes.push(RightsChange {
                sign: Sign::Plus,
                level,
                right: right.clone(),
            });
        }
    }
    changes
}

/// The ownership lines of an agent configured with `owner` and `audience` against its record
/// (M9 spec §6.1): `+`, `-` or `~ owner` (owners compared as strings, so a change of case
/// counts), then `~ audience` when it changes.
pub(crate) fn diff_ownership(
    previous: &AgentState,
    owner: Option<&str>,
    audience: Audience,
) -> Vec<OwnershipChange> {
    let line = |sign, key, value: &str, was: Option<&str>| OwnershipChange {
        sign,
        key,
        value: value.to_string(),
        was: was.map(str::to_string),
    };
    let mut changes = Vec::new();
    match (previous.owner.as_deref(), owner) {
        (None, Some(new)) => changes.push(line('+', OwnershipKey::Owner, new, None)),
        (Some(old), None) => changes.push(line('-', OwnershipKey::Owner, old, None)),
        (Some(old), Some(new)) if old != new => {
            changes.push(line('~', OwnershipKey::Owner, new, Some(old)));
        }
        _ => {}
    }
    if previous.audience != audience {
        changes.push(line(
            '~',
            OwnershipKey::Audience,
            audience.as_str(),
            Some(previous.audience.as_str()),
        ));
    }
    changes
}

/// The resources an agent renders on one placement.
struct Rendered<'a> {
    host: Option<&'a Host>,
    /// The key variable of the account an API agent is placed in.
    account: Option<String>,
    /// The placeholder render.
    rendered: Vec<Resource>,
    /// The value render's contents, by provider id, when the agent materializes variables and
    /// every one is resolved: what `apply` writes.
    values: HashMap<String, String>,
}

/// The located id of `resource`, rendered on `host` or in the account whose key is in `account`,
/// and its place: its machine and provider id, or, in an account, no machine and that located id,
/// as `recorded_place` gives an account's record.
fn locate(host: Option<&Host>, account: Option<&str>, resource: &Resource) -> (String, Place) {
    if let Some(var) = account {
        let id = account_id(var, &resource.id);
        return (id.clone(), (None, id));
    }
    let id = located_id(host.map(|h| h.key.as_str()), &resource.id);
    (id, (host.map(machine), resource.id.clone()))
}

/// Where a recorded resource sits: its key's host, on the port it was reached on, else its
/// key's own, else 22. Never the current config's targets, which may have changed since.
fn recorded_place(located: &str, recorded: &ResourceState) -> Place {
    let key = recorded.host.as_deref();
    let on = key.map(|key| key_machine(key, recorded.port));
    (on, provider_id(key, located).to_string())
}

/// What the configured agents render, by located id and by `Place`, since two host keys can
/// reach one machine.
pub(crate) struct Desired<'h> {
    ids: HashSet<String>,
    places: HashSet<Place>,
    /// The agents rendering each place, with their provider.
    renderers: HashMap<Place, Vec<(String, String)>>,
    hosts: &'h dyn Hosts,
}

impl<'h> Desired<'h> {
    pub(crate) fn new(hosts: &'h dyn Hosts) -> Desired<'h> {
        Desired {
            ids: HashSet::new(),
            places: HashSet::new(),
            renderers: HashMap::new(),
            hosts,
        }
    }

    /// Records the resource at `id` and `place` (see `locate`), rendered for `agent` on `provider`.
    fn insert(&mut self, agent: &str, provider: &str, id: String, place: Place) {
        self.renderers
            .entry(place.clone())
            .or_default()
            .push((agent.to_string(), provider.to_string()));
        self.places.insert(place);
        self.ids.insert(id);
    }

    /// The rendered places a record's file may sit at: where it was recorded, and where its key
    /// is reached now (a port can change while the files stay).
    fn rendered_places_of(&self, located: &str, recorded: &ResourceState) -> Vec<Place> {
        let mut found = Vec::new();
        for place in [
            recorded_place(located, recorded),
            reached_place(self.hosts, recorded.host.as_deref(), located),
        ] {
            if self.places.contains(&place) && !found.contains(&place) {
                found.push(place);
            }
        }
        found
    }

    /// Whether a configured agent renders the file a record names, under its key or another one
    /// for the same machine. Such a file is never removed.
    fn keeps(&self, located: &str, recorded: &ResourceState) -> bool {
        self.ids.contains(located) || !self.rendered_places_of(located, recorded).is_empty()
    }

    /// Whether the record of `agent` on `provider` keeps what it recorded at `located`. A file
    /// is kept when any configured agent renders it (`keeps`), but a channel resource only when
    /// that agent still renders it on that provider: a bot changing hands is always released by
    /// its holder before anyone binds it (M4 spec §6.4), even into the same key.
    fn kept_by(
        &self,
        agent: &str,
        provider: &str,
        located: &str,
        recorded: &ResourceState,
    ) -> bool {
        if recorded.channel.is_none() {
            return self.keeps(located, recorded);
        }
        self.rendered_places_of(located, recorded)
            .iter()
            .filter_map(|place| self.renderers.get(place))
            .flatten()
            .any(|(a, p)| a == agent && p == provider)
    }
}

/// A recorded channel resource the host already holds as the config wants it. It is planned as a
/// create that stays only if its channel is rebound, since a bot change rebinds the whole channel
/// and no binding may outlive its account (DECISIONS 45); otherwise its record is refreshed.
struct Held<'a> {
    id: String,
    channel: String,
    /// Its record as the config describes it, when the record says something else.
    stale: Option<StaleHash>,
    /// The records its write replaces (another key for the same machine).
    replaced: Option<&'a Vec<&'a str>>,
}

/// Diffs the configured agents against state and what providers read back (M1 spec §8), on every
/// placement: one agent on one host (M2 spec §5). A switch that stopped halfway resumes: its
/// `retiring` record becomes the `destroy (after create)`. A switch takes over the files the
/// record it leaves holds at a rendered id, channel resources and accounts aside (M8 spec §3.4).
/// Destroying everything is `compute_plan(&[], ..)`. Without secret values: `compute_plan_with`
/// and default inputs.
pub fn compute_plan(
    agents: &[ResolvedAgent],
    state: &State,
    providers: &dyn ProviderResolver,
    hosts: &dyn Hosts,
) -> PlanOutput {
    compute_plan_with(agents, state, providers, hosts, &PlanInputs::default())
}

/// `compute_plan` with secret values (M4 spec §6.3): resources holding materialized variables are
/// compared through their placeholder render, and, for `apply` (`inputs.for_apply`), get their
/// value render to write when every value they need is resolved. Handovers, restarts and
/// `switch/model` go to `channel_diagnostics` (M4 spec §6.1, §6.5), located when `inputs.config`
/// is given. With `PlanMode::Offline`, the offline plan (M9 spec §6.2), which leaves `hosts` and
/// the values alone.
pub fn compute_plan_with(
    agents: &[ResolvedAgent],
    state: &State,
    providers: &dyn ProviderResolver,
    hosts: &dyn Hosts,
    inputs: &PlanInputs,
) -> PlanOutput {
    if inputs.mode == PlanMode::Offline {
        return crate::offline::offline_plan(agents, state, providers, inputs.config);
    }
    let mut changes = Vec::new();
    let mut after_create = Vec::new();
    let mut stale_hashes = Vec::new();
    // No delete or destroy removes a file a configured agent renders, so a file another agent takes
    // over (after a rename, a workspace handed on, or a new key for the same machine) is never
    // removed once it's written.
    let mut desired = Desired::new(hosts);
    // What each agent renders (located ids), keyed by (name, provider) so `released` knows what a
    // kept agent (same name and provider) still writes.
    let mut rendered_by: HashMap<(&str, &str), Vec<String>> = HashMap::new();
    // The first agent to render each remote id, in config order, and the ids a later agent also
    // renders. Ids depend on each host's home, so remote duplicates show up only here.
    let mut owners: HashMap<String, &str> = HashMap::new();
    let mut shared: HashSet<String> = HashSet::new();
    // Diagnostics buffered per agent, so M1 order is kept (agent A's inspect, then A's resources, then B's).
    let mut agent_diagnostics: HashMap<&str, Vec<Diagnostic>> = HashMap::new();
    // The rendered resources for each agent and placement, so the main loop doesn't render again.
    let mut placements_map: HashMap<&str, Vec<Rendered>> = HashMap::new();
    // Agents an error keeps out of the plan, in whole or in part.
    let mut blocked_agents: HashSet<String> = HashSet::new();
    // Account failures already reported, as (key variable, code, message): an account that fails
    // once fails the same way for every agent in it (M6 spec §5.1).
    let mut account_errors: HashSet<(String, String, String)> = HashSet::new();
    // M9: with team features, state records the digests of each agent's config inputs (§3.3).
    let recorded = inputs.config.filter(|config| team_features(config));
    let mut refresh = IndexMap::new();
    let mut workspaces = IndexMap::new();
    let mut folders = Vec::new();

    // One pass: inspect and render each placement, record what it renders, buffer diagnostics.
    for agent in agents {
        let name = agent.spec.name.as_str();
        let provider = agent.spec.provider.as_str();
        let mut agent_diags = Vec::new();
        let mut placements_list = Vec::new();
        let mut agent_renders = Vec::new();
        let mut blocked = false;
        // What inspect sees: the values that are resolved, placeholders elsewhere. The value
        // render, which `apply` writes, needs every one, and only `apply` makes it (M4 spec §2.3).
        let with_values = (!agent.materialized.is_empty()).then(|| agent.spec_with(&inputs.values));
        let resolved = inputs.for_apply
            && with_values.is_some()
            && agent
                .materialized
                .iter()
                .all(|n| inputs.values.contains_key(n));

        let spots = placements(agent, providers);
        // A move between accounts reads the old one first, so two variables reaching one
        // workspace stop the plan before anything reaches the new one (M6 spec §5.1).
        if let Some(new) = spots.first().and_then(Spot::account) {
            let record = state
                .agents
                .get(name)
                .and_then(|p| p.records().find(|r| r.provider == provider));
            for (id, recorded) in record.iter().flat_map(|r| r.resources) {
                let Some(old) = recorded.account.as_deref() else {
                    continue;
                };
                if old == new || !inputs.values.contains_key(old) {
                    continue;
                }
                let read = hosts.account(provider, old).and_then(|ctx| {
                    read_only(agent.provider.as_ref(), id_in_account(old, id), &ctx)
                });
                if let Err(error) = read {
                    let d = failed(error, name, None);
                    push_failure(&mut agent_diags, &mut account_errors, Some(old), d);
                    blocked = true;
                }
            }
        }
        // Nothing more is read for an agent whose old account can't be.
        let spots = if blocked { Vec::new() } else { spots };

        for spot in spots {
            let (host, account) = (spot.host(), spot.account());
            let key = host.map(|h| h.key.as_str());
            // Without its key, an account is compared with state only, and nothing is sent to it
            // (M6 spec §3.2).
            if let Some(var) = account
                && !inputs.values.contains_key(var)
            {
                for resource in &agent.resources {
                    let (id, place) = locate(None, account, resource);
                    desired.insert(name, provider, id.clone(), place);
                    agent_renders.push(id);
                }
                placements_list.push(Rendered {
                    host: None,
                    account: Some(var.to_string()),
                    rendered: agent.resources.clone(),
                    values: HashMap::new(),
                });
                continue;
            }
            let ctx = match context(hosts, agent, key, account) {
                Ok(ctx) => ctx,
                Err(error) => {
                    let d = failed(error, name, key);
                    push_failure(&mut agent_diags, &mut account_errors, account, d);
                    blocked = true;
                    continue;
                }
            };
            let spec = placed(&agent.spec, key, &ctx.home);
            // A host's home is known only now (DECISIONS 177 (c)).
            if key.is_some()
                && let Some(workspace) = &spec.workspace
                && normalize(Path::new(workspace)) == normalize(Path::new(&ctx.home))
            {
                let path: Vec<PathSegment> = vec!["agents".into(), name.into(), "workspace".into()];
                let mut d = workspace_is_home(name).with_agent(name);
                d.location = inputs.config.map(|c| c.locate(&path));
                d.path = path;
                d.host = key.map(str::to_string);
                agent_diags.push(d);
                blocked = true;
                continue;
            }
            let valued = match &with_values {
                Some(with) => placed(with, key, &ctx.home),
                None => Cow::Borrowed(spec.as_ref()),
            };
            // Only `inspect` sees what state knows (M8 spec §3.2).
            let known = inspect_state(state.agents.get(name), provider, key, account);
            let config = inputs.config;
            match inspect_placed(agent, &valued, &ctx, known, key, account.is_some(), config) {
                Ok(found) => agent_diags.extend(found),
                // An account that can't be listed isn't read either.
                Err(error) if account.is_some() => {
                    let d = failed(error, name, key);
                    push_failure(&mut agent_diags, &mut account_errors, account, d);
                    blocked = true;
                    continue;
                }
                Err(error) => agent_diags.push(failed(error, name, key)),
            }
            let rendered: Vec<Resource> = match key {
                None => agent.resources.clone(),
                Some(_) => match agent.provider.render(&spec, &ctx.host()) {
                    Ok(r) => match escadre_ids_on_host(agent, &spec, &r, config)
                        .or_else(|| channel_marks(agent.provider.name(), &spec, &r))
                    {
                        Some(d) => {
                            agent_diags.push(failed(Error::from(*d), name, key));
                            blocked = true;
                            continue;
                        }
                        None => r,
                    },
                    Err(error) => {
                        agent_diags.push(failed(error, name, key));
                        blocked = true;
                        continue;
                    }
                },
            };
            if key.is_none()
                && account.is_none()
                && let Some(d) = through_workspace_link(&spec, &rendered)
            {
                agent_diags.push(
                    d.with_agent(name)
                        .with_path(vec!["agents".into(), name.into()]),
                );
                blocked = true;
                continue;
            }
            let values = if resolved {
                match value_render(agent.provider.as_ref(), &valued, &ctx.host(), &rendered) {
                    Ok(values) => values,
                    Err(error) => {
                        agent_diags.push(failed(error, name, key));
                        blocked = true;
                        continue;
                    }
                }
            } else {
                HashMap::new()
            };
            for resource in &rendered {
                let (id, place) = locate(host, account, resource);
                desired.insert(name, provider, id.clone(), place);
                if key.is_some() {
                    let owner = owners.entry(id.clone()).or_insert(name);
                    if *owner != name {
                        shared.insert(id.clone());
                    }
                }
                agent_renders.push(id);
            }
            placements_list.push(Rendered {
                host,
                account: account.map(str::to_string),
                rendered,
                values,
            });
        }

        if blocked {
            // If any placement failed, skip the agent entirely; diagnostics were buffered.
            if !agent_diags.is_empty() {
                agent_diagnostics.insert(name, agent_diags);
            }
            blocked_agents.insert(name.to_string());
            continue;
        }
        if !placements_list.is_empty() {
            placements_map.insert(name, placements_list);
        }
        if !agent_renders.is_empty() {
            rendered_by.insert((name, provider), agent_renders);
        }
        if !agent_diags.is_empty() {
            agent_diagnostics.insert(name, agent_diags);
        }
    }

    let released = released(&rendered_by, state);
    let imported_bots = waiting_bots(state);
    // Records no configured agent renders under their own key, though one renders their file under
    // another key for the same machine: kept, and replaced by the change that writes that file.
    let mut superseded: HashMap<Place, Vec<&str>> = HashMap::new();
    for record in state.agents.values().flat_map(AgentState::records) {
        for (id, recorded) in record.resources {
            if desired.ids.contains(id) {
                continue;
            }
            for place in desired.rendered_places_of(id, recorded) {
                superseded.entry(place).or_default().push(id);
            }
        }
    }
    let mut diagnostics = Vec::new();
    // Who state says holds each bot; two records holding one is an error of its own.
    let (held, mut channel_diagnostics) = holders(state);
    // Who the config gives each bot to, one entry per listening agent's placement and channel.
    let mut wanted: Vec<Wanted> = Vec::new();

    for agent in agents {
        let name = &agent.spec.name;
        if let Some(diags) = agent_diagnostics.remove(name.as_str()) {
            diagnostics.extend(diags);
        }
        let provider = agent.spec.provider.as_str();
        let target = agent.target.as_ref().map(|t| t.name.clone());
        let previous = state.agents.get(name);
        if let Some(d) = previous.and_then(|p| switch_in_progress(name, p, provider)) {
            diagnostics.push(d);
            blocked_agents.insert(name.clone());
            continue;
        }
        if let Some(d) = previous.and_then(|p| switch_model(&agent.spec, &p.provider, providers)) {
            channel_diagnostics.push(d);
        }
        let records: Vec<Record> = previous.map(|p| p.records().collect()).unwrap_or_default();
        // The record of the configured provider: the agent's own, or the retiring one when you
        // switch back halfway through a switch.
        let same_provider = records.iter().find(|r| r.provider == provider).copied();
        // The record a switch leaves: the agent's own, or the one still retiring (M8 spec §3.4).
        let old = records.iter().find(|r| r.provider != provider).copied();
        let swapped = same_provider.is_some() && previous.is_some_and(|p| p.provider != provider);
        let next_rights = RightsState::from_rights(&agent.spec.rights);
        let mut resources = Vec::new();
        let mut taken_over = Vec::new();
        let mut replaces = Vec::new();
        // Channel resources whose channel has another bot now: released, then created again.
        let mut rebound: HashSet<String> = HashSet::new();
        let mut waiting: Vec<Held> = Vec::new();
        let mut blocked = false;

        let Some(placements_list) = placements_map.get(name.as_str()) else {
            continue;
        };

        for placement in placements_list {
            let key = placement.host.map(|h| h.key.as_str());
            let account = placement.account.as_deref();
            // Without its key, an account is compared with state only (M6 spec §3.2): what it
            // renders against the hash its record holds, as M4 compares a resource whose values
            // aren't set.
            if let Some(var) = account
                && !inputs.values.contains_key(var)
            {
                for resource in &placement.rendered {
                    let id = account_id(var, &resource.id);
                    let (action, outside, unset) =
                        match same_provider.and_then(|r| r.resources.get(&id)) {
                            Some(recorded) if hash_content(&resource.content) == recorded.hash => {
                                continue;
                            }
                            Some(_) => (
                                ResourceAction::Update,
                                Some(Outside::Unchecked),
                                vec![var.to_string()],
                            ),
                            None => (ResourceAction::Create, None, Vec::new()),
                        };
                    resources.push(ResourceChange {
                        id,
                        account: Some(var.to_string()),
                        label: resource.label.clone(),
                        action,
                        outside,
                        unset,
                        content: Some(resource.content.clone()),
                        uploads: resource.uploads.clone(),
                        ..ResourceChange::default()
                    });
                }
                continue;
            }
            let ctx = match context(hosts, agent, key, account) {
                Ok(ctx) => ctx,
                Err(error) => {
                    let d = failed(error, name, key);
                    push_failure(&mut diagnostics, &mut account_errors, account, d);
                    blocked = true;
                    continue;
                }
            };

            for resource in &placement.rendered {
                let (id, place) = locate(placement.host, account, resource);
                let label = display_label(key, &resource.label);
                // An earlier agent in the file renders this id on this host: a duplicate,
                // whether or not either side changed.
                if let Some(owner) = owners.get(&id).filter(|owner| **owner != name) {
                    diagnostics.push(
                        Diagnostic::error(
                            "resource/duplicate",
                            format!("{owner} and {name} both write {label}"),
                        )
                        .with_fix("give each agent its own workspace"),
                    );
                    blocked = true;
                    continue;
                }
                let actual = match read_only(agent.provider.as_ref(), &resource.id, &ctx) {
                    Ok(actual) => actual,
                    Err(error) => {
                        let d = failed(error, name, key);
                        push_failure(&mut diagnostics, &mut account_errors, account, d);
                        blocked = true;
                        continue;
                    }
                };
                let replaced = superseded.get(&place);
                let recorded = same_provider.and_then(|r| r.resources.get(&id));
                // A file the record a switch leaves holds at this id is taken over, so it
                // compares with that record's hash. A channel resource is released and bound
                // again instead (M4 spec §6.4), and an account holds no shared file, on either
                // side: the old entry must be a plain file too.
                let taken = old
                    .filter(|_| {
                        recorded.is_none() && resource.channel.is_none() && account.is_none()
                    })
                    .and_then(|r| r.resources.get(&id))
                    .filter(|e| e.channel.is_none() && e.account.is_none());
                // The materialized variables it holds, and those of them that aren't set.
                let vars: Vec<String> = agent
                    .materialized
                    .iter()
                    .filter(|n| resource.content.contains(Secret::placeholder(n).expose()))
                    .cloned()
                    .collect();
                let unset: Vec<String> = vars
                    .iter()
                    .filter(|n| !inputs.values.contains_key(*n))
                    .cloned()
                    .collect();
                let bot = resource.channel.as_ref().and_then(|c| {
                    agent
                        .spec
                        .channels
                        .iter()
                        .find(|spec| spec.name() == c)
                        .map(|spec| spec.bot().to_string())
                });
                // The record of a resource that holds `hash`, as this render describes it, when
                // `recorded` says something else. A file taken over unchanged has none: the
                // change records it (`taken_over`), and it's listed nowhere.
                let refreshed = |hash: String, recorded: &ResourceState| {
                    let stale = StaleHash {
                        agent: name.clone(),
                        id: id.clone(),
                        hash,
                        channel: resource.channel.clone(),
                        bot: bot.clone(),
                        vars: vars.clone(),
                    };
                    (taken.is_none() && !stale.is_recorded(recorded)).then_some(stale)
                };
                let mut not_checked = Vec::new();
                // Set for a channel resource the host already holds as the config wants it: the
                // refreshed record, if it differs. It waits on the rest of its channel (`Held`).
                let mut holds = None;
                if taken.is_some() {
                    taken_over.push(ResourceChange {
                        id: id.clone(),
                        host: key.map(str::to_string),
                        account: account.map(str::to_string),
                        label: resource.label.clone(),
                        content: Some(resource.content.clone()),
                        vars: vars.clone(),
                        ..ResourceChange::default()
                    });
                }
                let (action, outside) = match (recorded.or(taken), actual) {
                    // Without one of its values, only the placeholder render's hash is known.
                    (Some(recorded), Some(_)) if !unset.is_empty() => {
                        if hash_content(&resource.content) == recorded.hash {
                            let stale = refreshed(recorded.hash.clone(), recorded);
                            if resource.channel.is_none() {
                                stale_hashes.extend(stale);
                                continue;
                            }
                            holds = Some(stale);
                            (ResourceAction::Create, None)
                        } else {
                            not_checked = unset;
                            (ResourceAction::Update, Some(Outside::Unchecked))
                        }
                    }
                    (Some(recorded), Some(actual)) => {
                        let masked = seen(&actual, &vars, &inputs.values);
                        if masked == resource.content.as_str() {
                            let stale = refreshed(hash_content(&masked), recorded);
                            if resource.channel.is_none() {
                                stale_hashes.extend(stale);
                                continue;
                            }
                            holds = Some(stale);
                            (ResourceAction::Create, None)
                        } else {
                            // Against the record: masked with the variables it was written with.
                            let as_recorded = seen(&actual, &recorded.vars, &inputs.values);
                            let outside = if !vars.is_empty()
                                && matches_pattern(&actual, &resource.content, &vars)
                            {
                                Some(Outside::Secret)
                            } else if hash_content(&as_recorded) != recorded.hash {
                                Some(Outside::Changed)
                            } else {
                                None
                            };
                            (ResourceAction::Update, outside)
                        }
                    }
                    (Some(_), None) => (ResourceAction::Update, Some(Outside::Deleted)),
                    (None, None) => (ResourceAction::Create, None),
                    (None, Some(_)) if released.contains(id.as_str()) || replaced.is_some() => {
                        (ResourceAction::Create, None)
                    }
                    // A binding of the same bot an imported agent the config lacks holds: a
                    // handover, which `channel/handover` refuses (M9 spec §7.7).
                    (None, Some(_))
                        if bot.is_some()
                            && imported_bots.get(id.as_str()) == Some(&bot.as_deref()) =>
                    {
                        (ResourceAction::Create, None)
                    }
                    // A later agent renders this id too; its duplicate says why.
                    (None, Some(_)) if shared.contains(&id) => {
                        blocked = true;
                        continue;
                    }
                    (None, Some(_)) => {
                        // The provider's fix sees the placeholder render, never a value.
                        let spec = placed(&agent.spec, key, &ctx.home);
                        let fix = match agent.provider.unmanaged_fix(&spec, resource) {
                            Ok(fix) => fix.unwrap_or_else(|| {
                                format!("remove it, or point {name} at an empty workspace")
                            }),
                            Err(error) => {
                                diagnostics.push(failed(error, name, key));
                                blocked = true;
                                continue;
                            }
                        };
                        diagnostics.push(
                            Diagnostic::error(
                                "resource/unmanaged",
                                format!("{label} already exists and isn't managed by Escadre"),
                            )
                            .with_fix(fix)
                            .with_agent(name)
                            .with_path(vec!["agents".into(), name.as_str().into()]),
                        );
                        blocked = true;
                        continue;
                    }
                };
                // Its channel has another bot now, and the host doesn't hold it already (a
                // variable renamed, its value kept, is held above). Updating it in place would
                // leave the old bot bound here while another agent binds it, so the old bot is
                // released first, then the new one is bound.
                let (action, outside) = if recorded.is_some_and(|r| {
                    r.channel.is_some() && resource.channel.is_some() && r.bot != bot
                }) {
                    rebound.insert(id.clone());
                    not_checked.clear();
                    (ResourceAction::Create, None)
                } else {
                    (action, outside)
                };
                if let (Some(stale), Some(channel)) = (holds, &resource.channel) {
                    rebound.insert(id.clone());
                    waiting.push(Held {
                        id: id.clone(),
                        channel: channel.clone(),
                        stale,
                        replaced,
                    });
                } else if let Some(ids) = replaced {
                    add_new(&mut replaces, ids);
                }
                resources.push(ResourceChange {
                    id,
                    host: key.map(str::to_string),
                    account: account.map(str::to_string),
                    label: resource.label.clone(),
                    action,
                    outside,
                    unset: not_checked,
                    channel: resource.channel.clone(),
                    content: Some(resource.content.clone()),
                    values: placement
                        .values
                        .get(&resource.id)
                        .filter(|_| !vars.is_empty())
                        .cloned(),
                    bot,
                    vars,
                    uploads: resource.uploads.clone(),
                });
            }
        }
        // A held resource goes with the rest of its channel when that is rebound, and is only
        // refreshed otherwise.
        let rebinding: HashSet<String> = resources
            .iter()
            .filter(|r| rebound.contains(&r.id) && !waiting.iter().any(|h| h.id == r.id))
            .filter_map(|r| r.channel.clone())
            .collect();
        for resource in waiting {
            if rebinding.contains(&resource.channel) {
                add_new(&mut replaces, resource.replaced.into_iter().flatten());
            } else {
                rebound.remove(&resource.id);
                resources.retain(|r| r.id != resource.id);
                stale_hashes.extend(resource.stale);
            }
        }
        if let Some(record) = same_provider {
            for (id, recorded) in record.resources {
                if rebound.contains(id) || !desired.kept_by(name, provider, id, recorded) {
                    resources.push(deleted(id, recorded));
                }
            }
        }
        if blocked {
            blocked_agents.insert(name.clone());
            continue;
        }
        if let Err(d) = refuse_foreign(agent.provider.as_ref(), name, &resources) {
            diagnostics.push(*d);
            blocked_agents.insert(name.clone());
            continue;
        }
        // The real folder a record of a file kept as it is lacks (DECISIONS 184 (c)).
        if let (None, Some(record)) = (&target, same_provider) {
            let lacking = record.resources.iter().filter(|(id, r)| {
                r.folder.is_none()
                    && r.host.is_none()
                    && r.account.is_none()
                    && !resources.iter().any(|c| &c.id == *id)
            });
            folders.extend(lacking.filter_map(|(id, _)| {
                Some((name.clone(), id.clone(), crate::fs::written_folder(id)?))
            }));
        }

        // The other record (the one being switched from, or still retiring) goes once this
        // agent's files are written. What it takes over is rendered, so kept; an id the agent's
        // record holds too (an apply stopped in between) is that record's (M8 spec §3.4).
        if let (Some(old), Some(previous)) = (old, previous) {
            let outlives = same_provider.map(|r| r.resources);
            match destroy(name, previous, old, true, &desired, outlives, providers) {
                Ok(change) => after_create.push(change),
                Err(d) => {
                    diagnostics.push(*d);
                    blocked_agents.insert(name.clone());
                    continue;
                }
            }
        }
        for placement in placements_list {
            for channel in &agent.spec.channels {
                wanted.push(Wanted {
                    holder: Holder {
                        agent: name.clone(),
                        provider: provider.to_string(),
                        target: target.clone(),
                        host: placement.host.map(|h| h.key.clone()),
                        channel: channel.name().to_string(),
                        files: files_of(&placement.rendered, channel.name()),
                    },
                    bot: channel.bot().to_string(),
                });
            }
        }
        let action = match same_provider {
            Some(_) => AgentAction::Update,
            None => AgentAction::Create,
        };
        // A retiring record has no rights: they always diff against the agent's own.
        let no_rights = RightsState::default();
        let rights = diff_rights(previous.map_or(&no_rights, |p| &p.rights), &next_rights);
        // Targets naming one key variable are one account: changing `on` between them is no change,
        // and a move between two accounts shows in the resources it creates and deletes.
        let api = providers.api_service(provider).is_some();
        let moved = !api && previous.is_some_and(|p| p.target != target);
        let listens: Vec<String> = agent
            .spec
            .channels
            .iter()
            .map(|c| c.name().to_string())
            .collect();
        // Reordering `listens` alone is no change.
        let relistened = previous.is_some_and(|p| !same_members(&p.listens, &listens));
        // A switch's create is diffed against the record it leaves, like rights.
        let ownership = previous
            .map(|p| diff_ownership(p, agent.owner.as_deref(), agent.audience))
            .unwrap_or_default();
        let next_inputs = recorded
            .map(|config| crate::inputs::inputs(agent, config, providers))
            .unwrap_or_default();
        // Switching back always shows, so apply swaps the records, and so does taking a file
        // over, whose record would otherwise go with `retiring`.
        if action == AgentAction::Update
            && resources.is_empty()
            && rights.is_empty()
            && !moved
            && !swapped
            && !relistened
            && taken_over.is_empty()
            && ownership.is_empty()
        {
            // Unchanged: `apply` records the digests its record lacks or holds others of.
            if !next_inputs.is_empty() && previous.is_some_and(|p| p.inputs != next_inputs) {
                refresh.insert(name.clone(), next_inputs);
            }
            if let (None, Some(workspace), Some(_)) = (
                &agent.target,
                &agent.spec.workspace,
                previous.filter(|p| p.workspace.is_none()),
            ) {
                workspaces.insert(name.clone(), crate::paths::recorded_workspace(workspace));
            }
            continue;
        }
        changes.push(AgentChange {
            agent: name.clone(),
            provider: agent.spec.provider.clone(),
            target,
            owner: agent.owner.clone(),
            audience: agent.audience,
            action,
            after_create: false,
            ownership,
            inputs: Vec::new(),
            inputs_recorded: true,
            rights,
            listens: Vec::new(),
            resources,
            hint: None,
            next_rights: Some(next_rights),
            next_listens: listens,
            replaces,
            materialized: agent.materialized.clone(),
            taken_over,
            next_inputs,
            workspace: agent
                .target
                .is_none()
                .then(|| agent.spec.workspace.clone())
                .flatten(),
        });
    }

    changes.append(&mut after_create);
    for (name, previous) in &state.agents {
        if agents.iter().any(|a| &a.spec.name == name) {
            continue;
        }
        // A pending switch's old record goes first, so the agent's own record outlives it, and
        // removes what both hold (M8 spec §3.4).
        for record in previous.records().rev() {
            let outlives = record.retiring.then_some(&previous.resources);
            match destroy(name, previous, record, false, &desired, outlives, providers) {
                Ok(change) => changes.push(change),
                Err(d) => {
                    diagnostics.push(*d);
                    blocked_agents.insert(name.clone());
                }
            }
        }
    }

    // Every local removal, before anything is deleted, against the workspace the record holds
    // (DECISIONS 178 (a), 182 (a), (b)).
    for change in &changes {
        let recorded = state
            .agents
            .get(&change.agent)
            .and_then(|a| a.workspace.as_deref())
            .map(Path::new);
        let removed = || {
            change.resources.iter().filter(|r| {
                r.action == ResourceAction::Delete
                    && r.host.is_none()
                    && r.account.is_none()
                    && file_path(&r.id).is_some()
            })
        };
        let found = removed()
            .find_map(|r| refused_removal(recorded_folder(state, &change.agent, &r.id), r))
            .or_else(|| {
                let mut removed = removed();
                match recorded {
                    Some(workspace) => removed.find_map(|resource| {
                        refused_by_record(workspace, Path::new(file_path(&resource.id)?), resource)
                    }),
                    None => (removed.next().is_some()
                        && needs_workspace(&change.provider, providers))
                    .then(no_workspace),
                }
            });
        if let Some(d) = found {
            diagnostics.push(
                d.with_agent(&change.agent)
                    .with_path(vec!["agents".into(), change.agent.as_str().into()]),
            );
            blocked_agents.insert(change.agent.clone());
        }
    }
    changes.retain(|c| !blocked_agents.contains(&c.agent));

    // Handovers, `listens` lines, restart warnings and hints, now that every change is known. A
    // provider that fails to name its gateway or give its hint stops the plan for that agent.
    let mut stopped: HashSet<String> = HashSet::new();
    let mut handovers: Vec<(Wanted, Known)> = Vec::new();
    // Handover and restart warnings, each with the agent whose change it is about: it goes when
    // that agent's changes leave the plan.
    let mut warnings: Vec<(String, Diagnostic)> = Vec::new();
    for wanted in wanted {
        // The recorded holder when it differs (it may be bound on disk), else the tombstone.
        let Some(found) = known(&wanted.bot, &held, state)
            .into_iter()
            .find(|k| k.holder != wanted.holder)
        else {
            continue;
        };
        match handover_diagnostic(
            &wanted.holder.channel,
            &wanted.bot,
            &found,
            providers,
            inputs.refuse_handovers,
        ) {
            Ok(d) => warnings.push((wanted.holder.agent.clone(), d)),
            Err(error) => {
                diagnostics.push(failed(error, &found.holder.agent, None));
                stopped.insert(found.holder.agent.clone());
            }
        }
        handovers.push((wanted, found));
    }
    // Both sides of every handover: its warning already says which gateway to stop.
    let sides: Vec<&Holder> = handovers
        .iter()
        .flat_map(|(wanted, found)| [&wanted.holder, &found.holder])
        .collect();
    for change in &mut changes {
        if stopped.contains(&change.agent) {
            continue;
        }
        if change.next_rights.is_some() {
            change.listens = listens_lines(change, state, &handovers);
        }
        let restarted = restarts(change, state, providers, &sides, inputs.config);
        let hinted = restarted.and_then(|found| {
            let hint = hint(change, agents, state, providers)?;
            Ok((found, hint))
        });
        match hinted {
            Ok((found, hint)) => {
                warnings.extend(found.into_iter().map(|d| (change.agent.clone(), d)));
                change.hint = hint;
            }
            Err(error) => {
                diagnostics.push(failed(error, &change.agent, None));
                stopped.insert(change.agent.clone());
            }
        }
    }
    stop_both_sides(
        &handovers,
        agents,
        &blocked_agents,
        &held,
        state,
        &mut stopped,
    );
    changes.retain(|c| !stopped.contains(&c.agent));
    channel_diagnostics.extend(
        warnings
            .into_iter()
            .filter(|(agent, _)| !stopped.contains(agent))
            .map(|(_, d)| d),
    );
    locate_diagnostics(&mut channel_diagnostics, inputs.config);
    dedupe_unreachable(&mut diagnostics);
    let mut blocked: Vec<String> = blocked_agents.into_iter().chain(stopped).collect();
    blocked.sort();
    blocked.dedup();
    PlanOutput {
        plan: Plan {
            changes,
            stale_hashes,
            refresh,
            workspaces,
            folders,
            mode: PlanMode::Online,
            imported: Vec::new(),
        },
        channel_diagnostics: by_location(channel_diagnostics),
        diagnostics,
        blocked,
    }
}

/// A handover goes ahead on both sides or on neither, so no bot is left with two holders: when an
/// error stops (`stopped`) or blocks (`blocked`) either side, the other is stopped too. A blocked
/// agent's handovers were never planned, but its channels still tie it to whoever holds their
/// bots (`held`, and the tombstones in `state`).
pub(crate) fn stop_both_sides(
    handovers: &[(Wanted, Known)],
    agents: &[ResolvedAgent],
    blocked: &HashSet<String>,
    held: &HashMap<String, Holder>,
    state: &State,
    stopped: &mut HashSet<String>,
) {
    let mut pairs: Vec<[String; 2]> = handovers
        .iter()
        .map(|(wanted, found)| [wanted.holder.agent.clone(), found.holder.agent.clone()])
        .collect();
    for agent in agents.iter().filter(|a| blocked.contains(&a.spec.name)) {
        for channel in &agent.spec.channels {
            for found in known(channel.bot(), held, state) {
                pairs.push([agent.spec.name.clone(), found.holder.agent]);
            }
        }
    }
    loop {
        let before = stopped.len();
        for pair in &pairs {
            if pair
                .iter()
                .any(|agent| stopped.contains(agent) || blocked.contains(agent))
            {
                stopped.extend(pair.iter().cloned());
            }
        }
        if stopped.len() == before {
            break;
        }
    }
}

/// Appends each of `ids` that `into` doesn't hold yet.
fn add_new<'a>(into: &mut Vec<String>, ids: impl IntoIterator<Item = &'a &'a str>) {
    for id in ids {
        if !into.iter().any(|r| r == id) {
            into.push(id.to_string());
        }
    }
}

/// The files `rendered` puts `channel`'s resources in: their ids without the fragment, sorted.
fn files_of(rendered: &[Resource], channel: &str) -> Vec<String> {
    let mut files: Vec<String> = rendered
        .iter()
        .filter(|r| r.channel.as_deref() == Some(channel))
        .map(|r| file_of(&r.id).to_string())
        .collect();
    files.sort();
    files.dedup();
    files
}

/// Gives each of `diagnostics` that has a path but no location its place in `config`.
pub(crate) fn locate_diagnostics(diagnostics: &mut [Diagnostic], config: Option<&LoadedConfig>) {
    let Some(config) = config else {
        return;
    };
    for d in diagnostics {
        if d.location.is_none() && !d.path.is_empty() {
            d.location = Some(config.locate(&d.path));
        }
    }
}

/// Whether `a` and `b` hold the same channels, in any order.
pub(crate) fn same_members(a: &[String], b: &[String]) -> bool {
    let (mut a, mut b) = (a.to_vec(), b.to_vec());
    a.sort();
    b.sort();
    a == b
}

/// The `listens` lines of a create or update (M4 spec §6.5), against what the agent's record
/// listened to: `-` for each channel it stops listening to (state order), then, in config order,
/// `+` for each new one and `~` for one it keeps that changes hands. A switch's create diffs
/// against the old record, like rights. Both engines share this.
pub(crate) fn listens_lines(
    change: &AgentChange,
    state: &State,
    handovers: &[(Wanted, Known)],
) -> Vec<ListensChange> {
    let was = state
        .agents
        .get(&change.agent)
        .map_or(&[][..], |p| p.listens.as_slice());
    let mut lines: Vec<ListensChange> = was
        .iter()
        .filter(|c| !change.next_listens.contains(c))
        .map(|c| ListensChange {
            sign: Sign::Minus,
            channel: c.clone(),
            handover: None,
        })
        .collect();
    for channel in &change.next_listens {
        let handover = handovers
            .iter()
            .find(|(wanted, _)| {
                let holder = &wanted.holder;
                holder.agent == change.agent
                    && holder.provider == change.provider
                    && &holder.channel == channel
            })
            .map(|(_, found)| Handover::from(found));
        let sign = match (was.contains(channel), &handover) {
            (false, _) => Sign::Plus,
            (true, Some(_)) => Sign::Tilde,
            (true, None) => continue,
        };
        lines.push(ListensChange {
            sign,
            channel: channel.clone(),
            handover,
        });
    }
    lines
}

/// `switch/model` when `spec` moves from `old` to another provider with `model` set and either
/// provider declares channels: model ids differ between them. Switches between providers without
/// channels say nothing, as in M3.
pub(crate) fn switch_model(
    spec: &AgentSpec,
    old: &str,
    providers: &dyn ProviderResolver,
) -> Option<Diagnostic> {
    let model = spec.model.as_ref()?;
    if old == spec.provider {
        return None;
    }
    // A provider that can't be resolved is reported where its records are planned.
    let channels = |name: &str, recorded: bool| {
        providers
            .resolve_recorded(name, recorded)
            .ok()
            .flatten()
            .is_some_and(|p| p.capabilities().channels.is_some())
    };
    if !channels(old, true) && !channels(&spec.provider, false) {
        return None;
    }
    let name = spec.name.as_str();
    Some(
        Diagnostic::warning(
            "switch/model",
            format!(
                "check that {model} is a model {} knows: model ids differ between providers",
                spec.provider
            ),
        )
        .with_fix("change model if it isn't")
        .with_agent(name)
        .with_path(vec!["agents".into(), name.into(), "model".into()]),
    )
}

/// `["agents", <agent>]`, or `["agents"]` for an agent `recorded` in the state whose name isn't an
/// agent name, so a path never holds a value `shown` wouldn't show (DECISIONS 154).
pub(crate) fn agent_path(agent: &str, recorded: bool) -> Vec<PathSegment> {
    match !recorded || shown::grammar_json(agent, is_name).is_some() {
        true => vec!["agents".into(), agent.into()],
        false => vec!["agents".into()],
    }
}

/// `channel/restart` for each channel whose resources `change` updates, or removes without a
/// handover (`sides` holds both sides of every handover): a running gateway keeps what it loaded
/// (M4 spec §3). Once per channel; no agent, since the message names it.
fn restarts(
    change: &AgentChange,
    state: &State,
    providers: &dyn ProviderResolver,
    sides: &[&Holder],
    config: Option<&LoadedConfig>,
) -> escadre_provider::Result<Vec<Diagnostic>> {
    let record = state
        .agents
        .get(&change.agent)
        .and_then(|a| a.records().find(|r| r.provider == change.provider));
    let agent = &change.agent;
    let recorded = change.action == AgentAction::Destroy;
    let removed = |id: &String| {
        change
            .resources
            .iter()
            .any(|r| &r.id == id && r.action == ResourceAction::Delete)
    };
    let mut found = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for resource in &change.resources {
        let Some(channel) = resource.channel.as_deref() else {
            continue;
        };
        if resource.action == ResourceAction::Create || seen.contains(&channel) {
            continue;
        }
        seen.push(channel);
        let handed = sides
            .iter()
            .any(|h| &h.agent == agent && h.provider == change.provider && h.channel == channel);
        if handed {
            continue;
        }
        // Released: the change removes every resource of that channel its record holds, and
        // writes none (a channel bound to another bot keeps answering, on that bot).
        let rewritten = change
            .resources
            .iter()
            .any(|r| r.channel.as_deref() == Some(channel) && r.content.is_some());
        let released = !rewritten
            && record.is_none_or(|r| {
                r.resources
                    .iter()
                    .filter(|(_, recorded)| recorded.channel.as_deref() == Some(channel))
                    .all(|(id, _)| removed(id))
            });
        // A destroy's agent and provider, and a removed resource's channel and host, come from
        // the state.
        let (who, place) = if recorded || resource.action == ResourceAction::Delete {
            (
                shown::name(Kind::Channel, channel),
                resource.host.as_deref().map(|h| shown::name(Kind::Host, h)),
            )
        } else {
            (channel.to_string(), resource.host.clone())
        };
        let name = match recorded {
            true => shown::agent(agent),
            false => agent.clone(),
        };
        let message = if released {
            format!("{name}'s gateway keeps answering on {who} until it restarts")
        } else {
            format!("{name}'s gateway keeps the old settings of {who} until it restarts")
        };
        let restart = gateway(
            providers,
            &change.provider,
            agent,
            place.as_deref(),
            recorded,
        )?;
        let declared = config.is_some_and(|c| c.raw.channels.contains_key(channel));
        let path: Vec<PathSegment> = if declared {
            vec!["channels".into(), channel.into()]
        } else {
            agent_path(agent, recorded)
        };
        found.push(
            Diagnostic::warning("channel/restart", message)
                .with_fix(format!("restart {restart} right after apply"))
                .with_path(path),
        );
    }
    Ok(found)
}

/// The provider's `gateway_hint` for a change whose agent has channels before or after it (its
/// record, its retiring record, or its config), `on <host>: ` in front when remote (M4 spec §6.6).
fn hint(
    change: &AgentChange,
    agents: &[ResolvedAgent],
    state: &State,
    providers: &dyn ProviderResolver,
) -> escadre_provider::Result<Option<String>> {
    let configured = agents
        .iter()
        .any(|a| a.spec.name == change.agent && !a.spec.channels.is_empty());
    let recorded = state.agents.get(&change.agent).is_some_and(|a| {
        !a.listens.is_empty()
            || a.records()
                .any(|r| r.resources.values().any(|rs| rs.channel.is_some()))
    });
    if !configured && !recorded {
        return Ok(None);
    }
    // A destroy's agent, provider and hosts come from its state record: its agent reaches the
    // provider only when it's an agent name that doesn't look like a secret (DECISIONS 154 (b),
    // 160 (c)).
    let recorded = change.action == AgentAction::Destroy;
    if recorded && shown::grammar_json(&change.agent, is_name).is_none() {
        return Ok(None);
    }
    let Some(provider) = providers.resolve_recorded(&change.provider, recorded)? else {
        return Ok(None);
    };
    let Some(text) = provider.gateway_hint(&change.agent, change_action(change.action))? else {
        return Ok(None);
    };
    let host = change.resources.iter().find_map(|r| r.host.as_deref());
    Ok(Some(match host {
        Some(host) if recorded => format!("on {}: {text}", shown::name(Kind::Host, host)),
        Some(host) => format!("on {host}: {text}"),
        None => text,
    }))
}

/// What a change did, as a provider's `gateway_hint` and `apply_note` are told.
pub(crate) fn change_action(action: AgentAction) -> ChangeAction {
    match action {
        AgentAction::Create => ChangeAction::Create,
        AgentAction::Update => ChangeAction::Update,
        AgentAction::Destroy => ChangeAction::Destroy,
    }
}

/// `provider/failed` for `agent`, on `host` unless the error names its own.
/// `provider/bad-id` for a render on a host, at the agent's `provider`.
fn escadre_ids_on_host(
    agent: &ResolvedAgent,
    spec: &AgentSpec,
    rendered: &[Resource],
    config: Option<&LoadedConfig>,
) -> Option<Box<Diagnostic>> {
    let mut d = escadre_ids(agent.provider.name(), spec, rendered)?;
    let path: Vec<PathSegment> = vec![
        "agents".into(),
        spec.name.as_str().into(),
        "provider".into(),
    ];
    d.location = config.map(|c| c.locate(&path));
    d.path = path;
    Some(d)
}

/// The file a local `file:` id names, without its `#` part.
pub(crate) fn file_path(id: &str) -> Option<&str> {
    id.strip_prefix("file:")?.split('#').next()
}

/// `resource/through-link` for the first managed file under `spec`'s workspace whose path goes
/// through a link below the workspace folder, which may itself be a link (DECISIONS 177 (b)):
/// a write there would land wherever the link leads.
fn through_workspace_link(spec: &AgentSpec, rendered: &[Resource]) -> Option<Diagnostic> {
    let workspace = Path::new(spec.workspace.as_deref()?);
    rendered.iter().find_map(|resource| {
        let path = Path::new(file_path(&resource.id)?);
        path.starts_with(workspace)
            .then(|| refused_under(workspace, path, &resource.id))
            .flatten()
    })
}

/// [`link_on_the_way`] from `workspace` to `path`, the file of `id`; and for a managed block
/// (an id with `#`), a link at the file itself, since only part of it is Escadre's
/// (DECISIONS 180 (c)).
fn refused_under(workspace: &Path, path: &Path, id: &str) -> Option<Diagnostic> {
    link_on_the_way(workspace, path).or_else(|| {
        let keyed = id.contains('#');
        let linked = std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink());
        let relative = path.strip_prefix(workspace).ok()?;
        (keyed && linked).then(|| {
            Diagnostic::error(
                "resource/through-link",
                format!(
                    "{} is a link, so Escadre won't edit the block it manages there",
                    relative.display()
                ),
            )
            .with_fix("replace the link with a copy of the file it points to")
        })
    })
}

/// A removal checked against `recorded`, the workspace its record holds (canonical when it was
/// applied), DECISIONS 182 (a). The id names its file under the workspace as it was written: by
/// `recorded` itself, or by a folder whose parent still resolves to `recorded`'s. That folder
/// must still resolve to `recorded` (else the workspace, or a folder above it, now leads
/// elsewhere), and no folder from it to the file may be a link. A file elsewhere (your tool's
/// config in your home) isn't the workspace's: its link is followed (DECISIONS 178 (b)).
fn refused_by_record(
    recorded: &Path,
    path: &Path,
    resource: &ResourceChange,
) -> Option<Diagnostic> {
    use crate::paths::canonical;
    let written = match path.starts_with(recorded) {
        true => recorded,
        false => path.ancestors().skip(1).find(|folder| {
            matches!(
                (folder.parent(), folder.file_name()),
                (Some(parent), Some(name)) if canonical(parent).join(name) == recorded
            )
        })?,
    };
    match canonical(written) == recorded {
        true => refused_under(written, path, &resource.id),
        false => Some(moved(resource)),
    }
}

/// The real folder state records for the local file `id` of `agent` (DECISIONS 184 (a)).
fn recorded_folder<'s>(state: &'s State, agent: &str, id: &str) -> Option<&'s str> {
    let record = state
        .agents
        .get(agent)
        .or_else(|| state.imported.get(agent))?;
    record
        .records()
        .find_map(|r| r.resources.get(id))?
        .folder
        .as_deref()
}

/// A local removal (or the rewrite that removes a managed block) checked against `recorded`, the
/// real folder Escadre wrote the file to (DECISIONS 184 (b), (c)): the file's folder must still
/// resolve to it, else a link on the way changed since. Without a recorded folder, or once the
/// folder is gone, nothing can be checked, so nothing is removed.
fn refused_removal(recorded: Option<&str>, resource: &ResourceChange) -> Option<Diagnostic> {
    let label = resource.shown_label();
    let unchecked = |message: String| {
        Diagnostic::error("resource/no-folder", message)
            .with_fix("run escadre apply with it still in escadre.yaml first, or remove it by hand")
    };
    let Some(recorded) = recorded else {
        return Some(unchecked(format!(
            "{label} has no folder recorded in the state, so Escadre won't remove it"
        )));
    };
    match crate::fs::current_folder(&resource.id) {
        None => Some(unchecked(format!(
            "the folder of {label} is gone, so Escadre can't check it and won't remove it"
        ))),
        Some(now) if now != recorded => Some(
            Diagnostic::error(
                "resource/through-link",
                format!(
                    "{label} now resolves to another folder than the one Escadre wrote to, so Escadre won't remove it"
                ),
            )
            .with_fix(format!(
                "check the links on the way to {}, or remove it by hand",
                // A managed block's label names its file, then the block: `config.toml (trust)`.
                match resource.id.contains('#') {
                    true => label.rsplit_once(" (").map_or(label.as_str(), |(file, _)| file),
                    false => label.as_str(),
                }
            )),
        ),
        Some(_) => None,
    }
}

/// Whether `provider` needs a workspace: a record of its agents without one was written before
/// M11 or edited by hand, and gets no local removal (DECISIONS 182 (b)). An agent with no
/// workspace at all (Hermes) keeps its files outside one.
fn needs_workspace(provider: &str, providers: &dyn ProviderResolver) -> bool {
    let Ok(Some(provider)) = providers.resolve_recorded(provider, true) else {
        return true;
    };
    let spec = AgentSpec {
        name: "probe".into(),
        provider: provider.name().into(),
        ..AgentSpec::default()
    };
    provider
        .check(&spec)
        .iter()
        .any(|d| d.code.ends_with("/needs-workspace"))
}

/// `resource/no-workspace`: the record holds no workspace, so nothing local is removed.
fn no_workspace() -> Diagnostic {
    Diagnostic::error(
        "resource/no-workspace",
        "its record in the state has no workspace, so Escadre won't remove its files",
    )
    .with_fix(
        "put the agent back in escadre.yaml and run escadre apply, then destroy it, or remove its files by hand",
    )
}

/// `resource/through-link` for a removal whose file isn't where its record says any more.
fn moved(resource: &ResourceChange) -> Diagnostic {
    Diagnostic::error(
        "resource/through-link",
        format!(
            "{} isn't where its record says any more (its workspace leads somewhere else now), so Escadre won't remove it",
            resource.shown_label()
        ),
    )
    .with_fix("point the workspace back where it was, or remove its files by hand")
}

/// `resource/through-link` when a folder between `base` (itself allowed to be a link) and the
/// file `path` under it is a link; both paths are shown relative to `base`.
fn link_on_the_way(base: &Path, path: &Path) -> Option<Diagnostic> {
    let relative = path.strip_prefix(base).ok()?;
    let mut at = base.to_path_buf();
    for part in relative.parent()?.components() {
        at.push(part);
        if std::fs::symlink_metadata(&at).is_ok_and(|m| m.file_type().is_symlink()) {
            let link = at.strip_prefix(base).ok()?;
            return Some(
                Diagnostic::error(
                    "resource/through-link",
                    format!(
                        "{} goes through a link at {}, so Escadre won't write there",
                        relative.display(),
                        link.display()
                    ),
                )
                .with_fix("replace the link with a folder"),
            );
        }
    }
    None
}

pub(crate) fn failed(error: Error, agent: &str, host: Option<&str>) -> Diagnostic {
    let mut d = error.into_diagnostic("provider/failed").with_agent(agent);
    if d.host.is_none() {
        d.host = host.map(str::to_string);
    }
    d
}

/// Refuses, before anything is removed, a deleted id its provider doesn't manage (a hand-edited
/// state file). No I/O, so a file that can't be read, or a host that's gone, is still removable.
fn refuse_foreign(
    provider: &dyn Provider,
    agent: &str,
    resources: &[ResourceChange],
) -> Result<(), Box<Diagnostic>> {
    for resource in resources
        .iter()
        .filter(|r| r.action == ResourceAction::Delete)
    {
        let host = resource.host.as_deref();
        // In an account, the id within it (DECISIONS 58).
        let id = match resource.account.as_deref() {
            Some(var) => id_in_account(var, &resource.id),
            None => provider_id(host, &resource.id),
        };
        if let Some(d) = foreign(provider, agent, id, host) {
            return Err(Box::new(d));
        }
    }
    Ok(())
}

/// `provider/failed` for `id`, read from `agent`'s state record on `host`, when `provider`
/// doesn't manage it: the check `plan` and `drift` make before the provider is asked about it.
pub(crate) fn foreign(
    provider: &dyn Provider,
    agent: &str,
    id: &str,
    host: Option<&str>,
) -> Option<Diagnostic> {
    if provider.owns(id) {
        return None;
    }
    // The id, the agent and the host come from the state record.
    let message = format!(
        "{} doesn't manage {}",
        provider.name(),
        shown::name(Kind::Id, id)
    );
    let mut d = shown::for_agent(
        Error::Message(message).into_diagnostic("provider/failed"),
        agent,
    );
    d.host = host.map(|h| shown::name(Kind::Host, h));
    Some(d)
}

/// `read` of `id` in `ctx` through a file system that refuses writes and removes, a plugin's
/// `fs/*` calls included: reading never writes, whatever the command (DECISIONS 78, 91).
pub(crate) fn read_only(
    provider: &dyn Provider,
    id: &str,
    ctx: &ProviderContext,
) -> escadre_provider::Result<Option<String>> {
    let fs = ReadOnlyFs::new(ctx.fs, provider.name(), "reading");
    provider.read(id, &ctx.with_fs(&fs))
}

/// `inspect` of `agent` as `spec` (placed on `key`, values written in) in `ctx`, knowing `known`
/// from state, the way `plan` runs it: each diagnostic naming the agent and the host, and located
/// for agents that listen to channels or live in an account (`in_account`); M1 to M3's stay
/// unlocated.
fn inspect_placed(
    agent: &ResolvedAgent,
    spec: &AgentSpec,
    ctx: &ProviderContext,
    known: InspectState,
    key: Option<&str>,
    in_account: bool,
    config: Option<&LoadedConfig>,
) -> escadre_provider::Result<Vec<Diagnostic>> {
    let name = agent.spec.name.as_str();
    let located = !agent.spec.channels.is_empty() || in_account;
    // `inspect` never writes or removes, a plugin's `fs/*` calls included, whatever the command
    // (DECISIONS 78).
    let fs = ReadOnlyFs::new(ctx.fs, agent.provider.name(), "inspecting");
    let mut ctx = ctx.with_fs(&fs);
    ctx.state = Some(known);
    Ok(agent
        .provider
        .inspect(spec, &ctx)?
        .into_iter()
        .map(|mut d| {
            d.agent.get_or_insert_with(|| name.to_string());
            if let Some(key) = key {
                d.host.get_or_insert_with(|| key.to_string());
            }
            if let Some(config) = config
                && located
                && d.location.is_none()
                && !d.path.is_empty()
            {
                d.location = Some(config.locate(&d.path));
            }
            d
        })
        .collect())
}

/// What state knows about an agent on `provider` at one placement (`host`, `account` or this
/// machine), for `inspect` (M8 spec §3.2): whether the record of `provider`, the agent's own or
/// the one it's retiring, has a resource there, and the provider ids of every resource either
/// record has there.
fn inspect_state(
    previous: Option<&AgentState>,
    provider: &str,
    host: Option<&str>,
    account: Option<&str>,
) -> InspectState {
    let mut known = InspectState::default();
    for record in previous.into_iter().flat_map(AgentState::records) {
        for (id, resource) in record.resources {
            if resource.host.as_deref() != host || resource.account.as_deref() != account {
                continue;
            }
            known.managed |= record.provider == provider;
            let id = match account {
                Some(var) => id_in_account(var, id),
                None => provider_id(host, id),
            };
            known.recorded.insert(id.to_string());
        }
    }
    known
}

/// Where an agent runs (M7): this machine, one host of its target, or its account.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Placement {
    Local,
    /// A host key.
    Host(String),
    /// The variable holding the account's key.
    Account(String),
}

/// Every placement of `agent`, in the order `plan` reaches them.
pub fn agent_placements(agent: &ResolvedAgent, providers: &dyn ProviderResolver) -> Vec<Placement> {
    placements(agent, providers)
        .into_iter()
        .map(|spot| match spot {
            Spot::Local => Placement::Local,
            Spot::Host(host) => Placement::Host(host.key.clone()),
            Spot::Account(var) => Placement::Account(var),
        })
        .collect()
}

/// `inspect` of `agent` on `placement` exactly as `plan` runs it (M7 `doctor` check 6, `import`
/// step 4): the resolved ones of `values` written in, the workspace expanded against a host's
/// home, what `state` knows about the agent there (M8), each diagnostic naming the agent and the
/// host, and located like `plan` locates them, through a file system that refuses every write. A
/// failure to reach the placement or to inspect is one `provider/failed` error.
pub fn inspect_on(
    agent: &ResolvedAgent,
    placement: &Placement,
    values: &BTreeMap<String, String>,
    hosts: &dyn Hosts,
    state: &State,
    config: Option<&LoadedConfig>,
) -> Vec<Diagnostic> {
    let name = agent.spec.name.as_str();
    let (key, account) = match placement {
        Placement::Local => (None, None),
        Placement::Host(key) => (Some(key.as_str()), None),
        Placement::Account(var) => (None, Some(var.as_str())),
    };
    let ctx = match context(hosts, agent, key, account) {
        Ok(ctx) => ctx,
        Err(error) => return vec![failed(error, name, key)],
    };
    let with_values = (!agent.materialized.is_empty()).then(|| agent.spec_with(values));
    let spec = placed(with_values.as_ref().unwrap_or(&agent.spec), key, &ctx.home);
    let known = inspect_state(state.agents.get(name), &agent.spec.provider, key, account);
    inspect_placed(agent, &spec, &ctx, known, key, account.is_some(), config)
        .unwrap_or_else(|error| vec![failed(error, name, key)])
}

/// Where an agent's resources live.
enum Spot<'a> {
    Local,
    Host(&'a Host),
    /// The account whose key is in this variable.
    Account(String),
}

impl<'a> Spot<'a> {
    fn host(&self) -> Option<&'a Host> {
        match self {
            Spot::Host(host) => Some(*host),
            _ => None,
        }
    }

    /// The key variable of an account.
    fn account(&self) -> Option<&str> {
        match self {
            Spot::Account(var) => Some(var),
            _ => None,
        }
    }
}

/// Where an agent is placed: this machine, every host of its target in order, or, for an API
/// provider, its account: its target's `api_key` variable, else the service's default (M6 spec
/// §3.1).
fn placements<'a>(agent: &'a ResolvedAgent, providers: &dyn ProviderResolver) -> Vec<Spot<'a>> {
    if let Some(service) = providers.api_service(&agent.spec.provider) {
        let (var, _) = agent_account(&service, agent.target.as_ref());
        return vec![Spot::Account(var)];
    }
    match &agent.target {
        None => vec![Spot::Local],
        Some(target) => target.hosts.iter().map(Spot::Host).collect(),
    }
}

/// Pushes `d`, a failure to reach or read a placement, unless it's a failure of the account whose
/// key is in `account` that was already reported with this code and message: an account that
/// fails once fails the same way for everything in it.
pub(crate) fn push_failure(
    diagnostics: &mut Vec<Diagnostic>,
    seen: &mut HashSet<(String, String, String)>,
    account: Option<&str>,
    d: Diagnostic,
) {
    let first =
        account.is_none_or(|var| seen.insert((var.to_string(), d.code.clone(), d.message.clone())));
    if first {
        diagnostics.push(d);
    }
}

/// The context of `agent` on `key`, or in the account whose key is in `account`.
fn context<'h>(
    hosts: &'h dyn Hosts,
    agent: &ResolvedAgent,
    key: Option<&str>,
    account: Option<&str>,
) -> escadre_provider::Result<ProviderContext<'h>> {
    match account {
        Some(var) => hosts.account(&agent.spec.provider, var),
        None => provider_context(hosts, key, agent.provider.as_ref(), &agent.materialized),
    }
}

/// `spec` on `key`: as resolved on this machine, `on_host` on a remote host whose home is `home`.
pub(crate) fn placed<'s>(spec: &'s AgentSpec, key: Option<&str>, home: &str) -> Cow<'s, AgentSpec> {
    match key {
        None => Cow::Borrowed(spec),
        Some(_) => Cow::Owned(on_host(spec, home)),
    }
}

/// `spec` for one remote host: its workspace's `~/` expanded against that host's `home`.
fn on_host(spec: &AgentSpec, home: &str) -> AgentSpec {
    let mut spec = spec.clone();
    spec.workspace = spec.workspace.map(|w| {
        resolve_path(&w, Path::new("/"), home)
            .to_string_lossy()
            .into_owned()
    });
    spec
}

fn deleted(id: &str, recorded: &ResourceState) -> ResourceChange {
    ResourceChange {
        id: id.to_string(),
        host: recorded.host.clone(),
        account: recorded.account.clone(),
        label: recorded.label.clone(),
        action: ResourceAction::Delete,
        channel: recorded.channel.clone(),
        bot: recorded.bot.clone(),
        vars: recorded.vars.clone(),
        ..ResourceChange::default()
    }
}

/// What `apply` writes, by provider id: `spec` rendered with its values, which must give the
/// resources of the placeholder render `rendered`.
fn value_render(
    provider: &dyn Provider,
    spec: &AgentSpec,
    host: &HostInfo,
    rendered: &[Resource],
) -> escadre_provider::Result<HashMap<String, String>> {
    let with = provider.render(spec, host)?;
    let same_ids =
        with.len() == rendered.len() && with.iter().zip(rendered).all(|(a, b)| a.id == b.id);
    if !same_ids {
        return Err(Error::Message(format!(
            "{} renders different resources once secret values are set",
            provider.name()
        )));
    }
    Ok(with.into_iter().map(|r| (r.id, r.content)).collect())
}

/// What a host's copy of a resource is compared as (M4 spec §6.3, §6.7): itself, or, when it
/// holds the variables `vars`, itself with their values, and theirs only, masked back to their
/// placeholders. A value never holds `$`, so a placeholder of `vars` already in the copy was
/// written there by hand: escaped first, it never passes for a value Escadre wrote.
pub(crate) fn seen<'a>(
    actual: &'a str,
    vars: &[String],
    values: &BTreeMap<String, String>,
) -> Cow<'a, str> {
    if vars.is_empty() {
        return Cow::Borrowed(actual);
    }
    let mut escaped = actual.to_string();
    for name in vars {
        escaped = escaped.replace(&format!("${{{name}}}"), &format!("$\0{{{name}}}"));
    }
    let own: BTreeMap<String, String> = values
        .iter()
        .filter(|(name, _)| vars.contains(name))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    Cow::Owned(mask(&escaped, &own))
}

/// Whether `actual` is `desired` with its placeholders (for `vars`) replaced by values: the
/// literal pieces around them unchanged, each value a non-empty run of value characters
/// (M4 spec §6.3), as one anchored match.
fn matches_pattern(actual: &str, desired: &str, vars: &[String]) -> bool {
    let placeholders: Vec<Secret> = vars.iter().map(|n| Secret::placeholder(n)).collect();
    let mut pieces: Vec<&str> = Vec::new();
    let mut rest = desired;
    loop {
        let next = placeholders
            .iter()
            .filter_map(|p| rest.find(p.expose()).map(|at| (at, p.expose().len())))
            .min();
        let Some((at, len)) = next else {
            pieces.push(rest);
            break;
        };
        pieces.push(&rest[..at]);
        rest = &rest[at + len..];
    }
    matches_pieces(actual.as_bytes(), &pieces)
}

/// `pieces` with a value between each two, as one anchored match. Tracks every offset where the
/// next value may start instead of backtracking: a value never crosses a byte that isn't a value
/// character, so each offset is scanned once per piece, and comparing that piece there costs up
/// to the piece's length. The work is bounded by the text's length times the pieces' total length.
fn matches_pieces(actual: &[u8], pieces: &[&str]) -> bool {
    let Some((first, rest)) = pieces.split_first() else {
        return actual.is_empty();
    };
    if !actual.starts_with(first.as_bytes()) {
        return false;
    }
    // Ascending, without repeats.
    let mut starts = vec![first.len()];
    for piece in rest {
        let mut next = Vec::new();
        // Offsets below `tried` already ended a value that an earlier start began.
        let mut tried = 0;
        for &start in &starts {
            let mut end = start.max(tried);
            // Value characters are ASCII, so every `end` falls between two characters.
            while end < actual.len() && value_char(char::from(actual[end])) {
                end += 1;
                if actual[end..].starts_with(piece.as_bytes()) {
                    next.push(end + piece.len());
                }
            }
            tried = end;
        }
        if next.is_empty() {
            return false;
        }
        starts = next;
    }
    starts.last() == Some(&actual.len())
}

/// Deletes every resource `record` holds except the files `keep` still renders and the ids
/// `outlives` (the record that outlives it) holds, through its provider, which must still be
/// available. `record` is `agent`'s own or its retiring one; the change takes `agent`'s owner and
/// audience.
pub(crate) fn destroy(
    name: &str,
    agent: &AgentState,
    record: Record,
    after_create: bool,
    keep: &Desired<'_>,
    outlives: Option<&IndexMap<String, ResourceState>>,
    providers: &dyn ProviderResolver,
) -> Result<AgentChange, Box<Diagnostic>> {
    let provider = match providers.resolve_recorded(record.provider, true) {
        Ok(Some(p)) => p,
        Ok(None) if record.retiring => {
            return Err(Box::new(retiring_unavailable(name, record.provider)));
        }
        Ok(None) => return Err(Box::new(unavailable(name, record.provider))),
        Err(error) => {
            return Err(Box::new(shown::for_agent(
                error.into_diagnostic("provider/failed"),
                name,
            )));
        }
    };
    let resources: Vec<ResourceChange> = record
        .resources
        .iter()
        .filter(|(id, r)| !keep.kept_by(name, record.provider, id, r))
        .filter(|(id, _)| !outlives.is_some_and(|o| o.contains_key(*id)))
        .map(|(id, r)| deleted(id, r))
        .collect();
    refuse_foreign(provider.as_ref(), name, &resources)?;
    Ok(AgentChange {
        agent: name.to_string(),
        provider: record.provider.to_string(),
        target: record.target.map(str::to_string),
        owner: agent.owner.clone(),
        audience: agent.audience,
        action: AgentAction::Destroy,
        after_create,
        ownership: Vec::new(),
        inputs: Vec::new(),
        inputs_recorded: true,
        rights: Vec::new(),
        listens: Vec::new(),
        resources,
        hint: None,
        next_rights: None,
        next_listens: Vec::new(),
        replaces: Vec::new(),
        materialized: recorded_vars(record.resources),
        taken_over: Vec::new(),
        next_inputs: IndexMap::new(),
        workspace: None,
    })
}

/// `state/switch-in-progress` when `provider` is neither side of a switch `previous` hasn't finished.
pub(crate) fn switch_in_progress(
    name: &str,
    previous: &AgentState,
    provider: &str,
) -> Option<Diagnostic> {
    let retiring = previous.retiring.as_ref()?;
    if provider == previous.provider || provider == retiring.provider {
        return None;
    }
    let d = Diagnostic::error(
        "state/switch-in-progress",
        format!(
            "{name} is still switching from {} to {}",
            shown::provider(&retiring.provider),
            shown::provider(&previous.provider)
        ),
    )
    .with_fix(format!(
        "set provider: {} (or {}) and apply to finish that switch first",
        shown::provider(&previous.provider),
        shown::provider(&retiring.provider)
    ))
    .with_agent(name)
    .with_path(vec!["agents".into(), name.into(), "provider".into()]);
    Some(d)
}

/// Ids the plan takes from the state record that holds them: every id of a record it destroys (an
/// agent no longer configured, the previous provider of a switch, or a switch's retiring record),
/// and the ids a kept record's agent no longer renders. An agent that renders one of them creates
/// it, rather than finding it unmanaged.
fn released<'a>(
    rendered_by: &HashMap<(&str, &str), Vec<String>>,
    state: &'a State,
) -> HashSet<&'a str> {
    let mut ids = HashSet::new();
    for (name, previous) in &state.agents {
        for record in previous.records() {
            let still_renders = rendered_by.get(&(name.as_str(), record.provider));
            let renders =
                |id: &str| still_renders.is_some_and(|located| located.iter().any(|loc| loc == id));
            ids.extend(
                record
                    .resources
                    .keys()
                    .map(String::as_str)
                    .filter(|id| !renders(id)),
            );
        }
    }
    ids
}

/// The channel resources of the `imported` records whose agent isn't in `agents` (M9 spec §7.7),
/// by located id, with the bot each holds.
fn waiting_bots(state: &State) -> HashMap<&str, Option<&str>> {
    state
        .imported
        .iter()
        .filter(|(name, _)| !state.agents.contains_key(*name))
        .flat_map(|(_, agent)| agent.records())
        .flat_map(|record| record.resources)
        .filter(|(_, r)| r.bot.is_some())
        .map(|(id, r)| (id.as_str(), r.bot.as_deref()))
        .collect()
}

/// `provider/unavailable` for a managed agent whose provider can't be found. Both come from its
/// state record: the provider is named only when it's a provider name (DECISIONS 154).
pub(crate) fn unavailable(agent: &str, provider: &str) -> Diagnostic {
    unavailable_with(agent, provider, "")
}

/// `unavailable`, its fix naming `entry` (`the retiring entry of `) before the agent.
fn unavailable_with(agent: &str, provider: &str, entry: &str) -> Diagnostic {
    let name = shown::agent(agent);
    let (which, install) = match shown::is_provider(provider) {
        true => (
            format!("provider \"{provider}\""),
            format!("install escadre-provider-{provider}"),
        ),
        false => (
            "another provider".to_string(),
            "install its provider".to_string(),
        ),
    };
    let d = Diagnostic::error(
        "provider/unavailable",
        format!("{which} isn't available for {name}"),
    )
    .with_fix(format!(
        "{install}, or remove {entry}{name} from .escadre/state.json"
    ));
    shown::about_agent(d, agent)
}

/// `provider/unavailable` for the provider a pending switch is retiring. Dropping that record
/// alone lets the switch finish; dropping the whole agent would leave its new files unmanaged.
fn retiring_unavailable(agent: &str, provider: &str) -> Diagnostic {
    unavailable_with(agent, provider, "the retiring entry of ")
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::matches_pattern;

    #[test]
    fn matches_adjacent_placeholders_in_time_linear_in_the_text() {
        let vars: Vec<String> = ["A", "B", "C"].map(String::from).to_vec();
        let run = "x".repeat(4096);
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let found = [
                matches_pattern(&run, "${A}${B}${C}", &vars),
                matches_pattern(&format!("{run} "), "${A}${B}${C}", &vars),
                matches_pattern(&format!("{run}:{run}"), "${A}:${B}${C}", &vars),
                matches_pattern(&format!("{run}:{run}"), "${A}${B}:${C}${A}", &vars),
                matches_pattern("xxx", "${A}${B}${C}", &vars),
                matches_pattern("xx", "${A}${B}${C}", &vars),
                matches_pattern("x=y", "${A}=${B}", &vars),
                matches_pattern("x==", "${A}=${B}", &vars),
                matches_pattern("x=", "${A}=${B}", &vars),
            ];
            sender.send(found).unwrap();
        });
        // A generous bound: backtracking takes minutes on this text.
        let found = receiver
            .recv_timeout(Duration::from_secs(30))
            .expect("matched within 30 seconds");
        assert_eq!(
            found,
            [true, false, true, true, true, false, true, true, false]
        );
    }
}
