//! Owners, audiences, people and the state backend (M9 spec §2, §3.1): their grammars, and the
//! checks `resolve_config` reports for them (§4.1), private agents' among them (§3.2).

use escadre_provider::kit::grammar::{is_slack_user, is_telegram_user};
use escadre_provider::kit::import::{NOT_SHOWN, looks_secret};
use escadre_provider::{
    ChannelKind, ChannelSpec, ChannelSupport, ChannelTypeSupport, Diagnostic, PathSegment, Support,
};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::load::{LoadedConfig, RawAgent, RawConfig, RawId, RawState};

/// Who an agent answers (§3.2): its owner alone, in direct messages, or a team.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Audience {
    Private,
    #[default]
    Shared,
}

impl Audience {
    /// `true` for the default, which state and `--json` leave out.
    pub fn is_shared(&self) -> bool {
        *self == Audience::Shared
    }

    /// `private` or `shared`, as `escadre.yaml` writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Audience::Private => "private",
            Audience::Shared => "shared",
        }
    }
}

/// What an owner names (§3.1). An email is a person; a handle with a `/` is a team.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnerKind {
    Person,
    Team,
}

/// `Person` for `@alice` or `alice@acme.com`, `Team` for `@acme/support`, `None` for anything else,
/// including owners longer than 254 characters (§3.1).
pub fn owner_kind(owner: &str) -> Option<OwnerKind> {
    if owner.len() > 254 {
        return None;
    }
    let Some(handle) = owner.strip_prefix('@') else {
        return is_email(owner).then_some(OwnerKind::Person);
    };
    if !handle.split('/').all(is_handle_name) {
        return None;
    }
    Some(if handle.contains('/') {
        OwnerKind::Team
    } else {
        OwnerKind::Person
    })
}

/// `[A-Za-z0-9][A-Za-z0-9._-]*`: a handle, or one part of a team handle.
fn is_handle_name(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(b))
}

/// `^[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+$`.
fn is_email(s: &str) -> bool {
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    let label =
        |l: &str| !l.is_empty() && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    !local.is_empty()
        && local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._%+-".contains(&b))
        && domain.contains('.')
        && domain.split('.').all(label)
}

/// Owners match ASCII case-insensitively (§3.1): `@Alice` is `@alice`.
pub fn same_owner(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// `owner/format` when `owner` isn't an email, a `@handle` or a `@org/team`. `flag` names the
/// option the value came from (`--add`, `--owner`); `None` for `escadre.yaml`. The caller sets
/// the path. A value that [`looks_secret`] is refused and never quoted (DECISIONS 129 R7, 130 (b)).
pub fn check_owner(owner: &str, flag: Option<&str>) -> Option<Diagnostic> {
    if owner_kind(owner).is_some() && !looks_secret(owner) {
        return None;
    }
    const WHAT: &str = "isn't an email, a @handle or a @org/team";
    const GENERAL: &str = "use an email, or a quoted \"@handle\" or \"@org/team\"";
    let (message, fix) = match quoted(owner) {
        None => {
            let subject = flag
                .map(|flag| format!("the {flag} value "))
                .unwrap_or_default();
            (format!("{subject}{WHAT} {NOT_SHOWN}"), GENERAL.to_string())
        }
        Some(quoted) => {
            let from = flag
                .map(|flag| format!(" (from {flag})"))
                .unwrap_or_default();
            // A flag's value is fixed on the command line, where the shell takes the quotes.
            let fix = match (owner_kind(&format!("@{owner}")), flag) {
                (Some(_), Some(flag)) => format!("pass it quoted, for example {flag} '@{owner}'"),
                (Some(_), None) => format!("write owner: \"@{owner}\", with the quotes"),
                (None, _) => GENERAL.to_string(),
            };
            (format!("{quoted}{from} {WHAT}"), fix)
        }
    };
    Some(Diagnostic::error("owner/format", message).with_fix(fix))
}

/// A person's IDs under `people` (§2), as text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Person {
    pub slack: Option<String>,
    pub telegram: Option<String>,
}

impl Person {
    /// The person's ID on channels of `kind`.
    pub fn id(&self, kind: ChannelKind) -> Option<&str> {
        match kind {
            ChannelKind::Slack => self.slack.as_deref(),
            ChannelKind::Telegram => self.telegram.as_deref(),
        }
    }
}

/// Where state lives (§2): M1's `.escadre/state.json`, or refs in a git repository.
#[derive(Clone, Debug, PartialEq)]
pub enum StateConfig {
    Local,
    /// Defaults filled in: `remote` is `origin`, `prefix` is `refs/escadre`.
    Git {
        remote: String,
        prefix: String,
    },
}

impl LoadedConfig {
    /// The `state` section with its defaults; `Local` without one.
    pub fn state_config(&self) -> StateConfig {
        match &self.raw.state {
            Some(state) if state.backend == "git" => StateConfig::Git {
                remote: state.remote.clone().unwrap_or_else(|| "origin".into()),
                prefix: state
                    .prefix
                    .clone()
                    .unwrap_or_else(|| "refs/escadre".into()),
            },
            _ => StateConfig::Local,
        }
    }

    /// `people`, keys as written and in order, IDs as text (a Telegram integer in decimal).
    pub fn people(&self) -> IndexMap<String, Person> {
        self.raw
            .people
            .iter()
            .map(|(key, person)| {
                let person = Person {
                    slack: person.slack.clone(),
                    telegram: person.telegram.as_ref().map(RawId::text),
                };
                (key.clone(), person)
            })
            .collect()
    }
}

/// Team features (§3.3): some agent sets `owner`, `people` is present, or the state is kept in
/// git. A file with none of them prints what it did before M9.
pub fn team_features(config: &LoadedConfig) -> bool {
    config
        .raw
        .agents
        .values()
        .any(|agent| agent.owner.is_some())
        || config.has_root_key("people")
        || matches!(config.state_config(), StateConfig::Git { .. })
}

/// `owner/missing` (§3.3): one diagnostic naming every agent without an owner, in config order,
/// at the first one. A warning when the file uses team features, an error with `strict` whether
/// or not it does; `None` when every agent has an owner, or without either.
pub fn owner_missing(config: &LoadedConfig, strict: bool) -> Option<Diagnostic> {
    if !strict && !team_features(config) {
        return None;
    }
    let names: Vec<&str> = config
        .raw
        .agents
        .iter()
        .filter(|(_, agent)| agent.owner.is_none())
        .map(|(name, _)| name.as_str())
        .collect();
    let message = match names.as_slice() {
        [] => return None,
        [one] => format!("{one} has no owner"),
        [first @ .., last] if names.len() <= 5 => {
            format!("{} and {last} have no owner", first.join(", "))
        }
        _ => format!(
            "{} and {} more have no owner",
            names[..5].join(", "),
            names.len() - 5
        ),
    };
    let diagnostic = if strict {
        Diagnostic::error("owner/missing", message)
    } else {
        Diagnostic::warning("owner/missing", message)
    };
    let path = at(&["agents", names[0]]);
    Some(
        diagnostic
            .with_fix("add owner: \"@you\" or owner: you@example.com to each agent")
            .with_location(config.locate(&path))
            .with_path(path),
    )
}

fn at(segments: &[&str]) -> Vec<PathSegment> {
    segments.iter().map(|s| PathSegment::from(*s)).collect()
}

/// `state/remote-credentials`, `state/bad-remote` and `state/bad-prefix` for a git backend (§2.1).
/// The shape check reports `state/unknown-backend`.
pub(crate) fn state_diagnostics(state: Option<&RawState>) -> Vec<Diagnostic> {
    let Some(state) = state.filter(|state| state.backend == "git") else {
        return Vec::new();
    };
    let mut found = Vec::new();
    if let Some(d) = state.remote.as_deref().and_then(remote_problem) {
        found.push(d.with_path(at(&["state", "remote"])));
    }
    if let Some(prefix) = state.prefix.as_deref().filter(|p| !is_state_prefix(p)) {
        let message = match quoted(prefix) {
            Some(prefix) => format!("{prefix} isn't a valid state prefix"),
            None => format!("state.prefix isn't a valid state prefix {NOT_SHOWN}"),
        };
        found.push(
            Diagnostic::error("state/bad-prefix", message)
                .with_fix(
                    "use refs/ and lowercase names other than state and lock, for example refs/escadre/eu",
                )
                .with_path(at(&["state", "prefix"])),
        );
    }
    found
}

/// What's wrong with `remote`. Credentials come first, so a URL holding them is never quoted.
fn remote_problem(remote: &str) -> Option<Diagnostic> {
    if has_credentials(remote) {
        return Some(
            Diagnostic::error(
                "state/remote-credentials",
                "state.remote has credentials in it",
            )
            .with_fix("remove them from the URL, git reads them from its credential helper"),
        );
    }
    let bad = remote.is_empty()
        || remote.chars().count() > 1000
        || remote.starts_with('-')
        || remote.chars().any(|c| c.is_whitespace() || c.is_control());
    bad.then(|| {
        let message = match quoted(remote) {
            Some(remote) => format!("{remote} isn't a git remote"),
            None => format!("state.remote isn't a git remote {NOT_SHOWN}"),
        };
        Diagnostic::error("state/bad-remote", message)
            .with_fix("use a remote name like origin, or a URL")
    })
}

/// A `scheme://` URL with a userinfo part over HTTP(S), or one holding a `:` over any scheme.
/// `ssh://git@host/x` and `git@host:x` hold no credentials.
fn has_credentials(remote: &str) -> bool {
    let Some((before, rest)) = remote.split_once("://") else {
        return false;
    };
    // The scheme right before `://`, whatever is written in front of it.
    let scheme = before
        .rsplit(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')))
        .next()
        .unwrap_or_default()
        .trim_start_matches(|c: char| !c.is_ascii_alphabetic());
    let authority = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let Some((userinfo, _)) = authority.rsplit_once('@') else {
        return false;
    };
    scheme.eq_ignore_ascii_case("http")
        || scheme.eq_ignore_ascii_case("https")
        || userinfo.contains(':')
}

/// `^refs(/[a-z0-9][a-z0-9-]{0,62})+$`, at most 200 characters, outside `refs/tags/` and
/// `refs/remotes/`, with no name `state` or `lock` after `refs/` (§2.1).
fn is_state_prefix(prefix: &str) -> bool {
    let Some(names) = prefix.strip_prefix("refs/") else {
        return false;
    };
    let name = |s: &str| {
        let bytes = s.as_bytes();
        (1..=63).contains(&bytes.len())
            && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
            && bytes
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
            && s != "state"
            && s != "lock"
    };
    prefix.len() <= 200
        && !matches!(names.split('/').next(), Some("tags" | "remotes"))
        && names.split('/').all(name)
}

/// `people/*` (§4.1) in `people` order: each key, then its IDs, each with the path its row shows
/// and, after it, the path it is located at. A key with an error takes no part in
/// `people/duplicate-id`. A key that [`looks_secret`] is shown in neither the message nor the
/// path, which stops at `people` (DECISIONS 130 (a)).
pub(crate) fn people_diagnostics(config: &RawConfig) -> Vec<(Diagnostic, Vec<PathSegment>)> {
    let mut found = Vec::new();
    // The IDs seen so far, each with its kind and the person it belongs to.
    let mut ids: Vec<(ChannelKind, String, &str)> = Vec::new();
    for (i, (key, person)) in config.people.iter().enumerate() {
        let mut found_here = |d: Diagnostic, kind: Option<ChannelKind>, hide: bool| {
            let mut path = at(&["people", key]);
            path.extend(kind.map(|k| PathSegment::from(k.as_str())));
            let shown = if hide { at(&["people"]) } else { path.clone() };
            found.push((d.with_path(shown), path));
        };
        let hidden = looks_secret(key);
        let key_error = person_key_problem(key, config.people.keys().take(i));
        let valid_key = key_error.is_none();
        if let Some((d, hide)) = key_error {
            found_here(d, None, hidden || hide);
        }
        let written = [
            (ChannelKind::Slack, person.slack.clone()),
            (
                ChannelKind::Telegram,
                person.telegram.as_ref().map(RawId::text),
            ),
        ];
        for (kind, id) in written {
            let Some(id) = id else { continue };
            if let Some(d) = bad_id(kind, &id) {
                found_here(d, Some(kind), hidden);
            } else if valid_key {
                match ids.iter().find(|(k, known, _)| *k == kind && *known == id) {
                    // A valid key never looks like a secret (DECISIONS 132).
                    Some((_, _, first)) => found_here(
                        Diagnostic::error(
                            "people/duplicate-id",
                            format!("{id} belongs to both {first} and {key}"),
                        ),
                        Some(kind),
                        false,
                    ),
                    None => ids.push((kind, id, key)),
                }
            }
        }
    }
    found
}

/// `people/duplicate` when either spelling looks like a secret (DECISIONS 130 (a)).
const DUPLICATE_NOT_SHOWN: &str =
    "two people keys are the same person (they look like they hold a secret, so they aren't shown)";

/// What `people/format` says a key isn't.
const WHAT_PERSON: &str = "isn't an email or a @handle";

/// `people/format`'s fix unless the key only lacks its quotes and `@`.
const PERSON_FORMAT: &str = "use an email, or a quoted \"@handle\"";

/// `text` in double quotes, `\\` and `"` escaped (DECISIONS 130 (e)), or `None` when it
/// [`looks_secret`] and mustn't be shown (DECISIONS 129 R7).
pub(crate) fn quoted(text: &str) -> Option<String> {
    (!looks_secret(text)).then(|| escaped(text))
}

/// `text` in double quotes, `\\` and `"` escaped, whatever it holds.
fn escaped(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// `people/format`, `people/team` or `people/duplicate` for `key`, given the keys before it, and
/// whether its path must hide the key too: a duplicate's first spelling may be the one that looks
/// like a secret.
fn person_key_problem<'a>(
    key: &str,
    mut earlier: impl Iterator<Item = &'a String>,
) -> Option<(Diagnostic, bool)> {
    let problem = match owner_kind(key) {
        Some(OwnerKind::Team) => {
            let message = match quoted(key) {
                Some(key) => format!("{key} is a team, and people lists persons"),
                None => format!("a people key is a team, and people lists persons {NOT_SHOWN}"),
            };
            Diagnostic::error("people/team", message).with_fix("remove it from people")
        }
        // Even a handle or an email (DECISIONS 132).
        _ if looks_secret(key) => Diagnostic::error(
            "people/format",
            format!("people key {WHAT_PERSON} {NOT_SHOWN}"),
        )
        .with_fix(PERSON_FORMAT),
        None => {
            let fix = match owner_kind(&format!("@{key}")) {
                Some(OwnerKind::Person) => format!("write \"@{key}\", with the quotes"),
                _ => PERSON_FORMAT.to_string(),
            };
            Diagnostic::error(
                "people/format",
                format!("people key {} {WHAT_PERSON}", escaped(key)),
            )
            .with_fix(fix)
        }
        Some(OwnerKind::Person) => {
            let first = earlier.find(|k| same_owner(k, key))?;
            let (message, hide) = match (quoted(first), quoted(key)) {
                (Some(first), Some(key)) => {
                    (format!("{first} and {key} are the same person"), false)
                }
                _ => (DUPLICATE_NOT_SHOWN.to_string(), true),
            };
            return Some((
                Diagnostic::error("people/duplicate", message).with_fix("keep one"),
                hide,
            ));
        }
    };
    Some((problem, false))
}

/// `people/bad-id` when `id` isn't a Slack member ID or a Telegram user ID, as `kind` says.
fn bad_id(kind: ChannelKind, id: &str) -> Option<Diagnostic> {
    let (what, fix) = match kind {
        ChannelKind::Slack if !is_slack_user(id) => (
            "a Slack member ID",
            "copy the member ID from the person's Slack profile, for example U024BE7LH",
        ),
        ChannelKind::Telegram if !is_telegram_user(id) => (
            "a Telegram user ID",
            "use the numeric ID, for example 123456789",
        ),
        _ => return None,
    };
    let message = match quoted(id) {
        Some(id) => format!("{id} isn't {what}"),
        None => format!("the {} value isn't {what} {NOT_SHOWN}", kind.as_str()),
    };
    Some(Diagnostic::error("people/bad-id", message).with_fix(fix))
}

/// The agent's `owner` as written and its `audience`, or the `owner/format` and
/// `audience/unknown` errors that keep it from resolving, each at its key.
pub(crate) fn ownership(
    name: &str,
    raw: &RawAgent,
) -> Result<(Option<String>, Audience), Vec<Diagnostic>> {
    let here = |key: &str| at(&["agents", name, key]);
    let mut found = Vec::new();
    if let Some(d) = raw
        .owner
        .as_deref()
        .and_then(|owner| check_owner(owner, None))
    {
        found.push(d.with_path(here("owner")));
    }
    let audience = match raw.audience.as_deref() {
        None | Some("shared") => Audience::Shared,
        Some("private") => Audience::Private,
        Some(other) => {
            let message = match quoted(other) {
                Some(other) => format!("unknown audience {other}"),
                None => format!("unknown audience {NOT_SHOWN}"),
            };
            found.push(
                Diagnostic::error("audience/unknown", message)
                    .with_fix("use private or shared")
                    .with_path(here("audience")),
            );
            Audience::Shared
        }
    };
    if found.is_empty() {
        Ok((raw.owner.clone(), audience))
    } else {
        Err(found)
    }
}

/// M9 spec §3.2: what keeps the private agent `agent` from answering its owner alone, in direct
/// messages. First `audience/needs-owner` or `audience/team-owner`, then for each channel in
/// `listens` order `audience/unsupported`, which skips that channel's other checks, or
/// `audience/no-person`, `audience/not-dm-only` and `audience/users`. The two that need the
/// owner's ID wait for a personal owner. A channel M4 refuses (`no-channels`, `channel-type`)
/// gets none of them. `builtins` are the built-in providers with channels, in built-in order.
/// An owner `check_owner` refuses is left to `owner/format`, so a secret-looking one is never
/// quoted (DECISIONS 130 (b)).
pub(crate) fn private_diagnostics(
    config: &LoadedConfig,
    agent: &str,
    owner: Option<&str>,
    provider: &str,
    support: Option<&ChannelSupport>,
    listens: &[(usize, &ChannelSpec)],
    builtins: &[(String, ChannelSupport)],
) -> Vec<Diagnostic> {
    let mut found = Vec::new();
    let person = match owner {
        None => {
            found.push(
                Diagnostic::error(
                    "audience/needs-owner",
                    format!("{agent} is private, so it needs an owner"),
                )
                .with_fix("add owner: \"@you\"")
                .with_path(at(&["agents", agent, "audience"])),
            );
            None
        }
        // `owner/format` reports it.
        Some(owner) if check_owner(owner, None).is_some() => None,
        Some(owner) => match owner_kind(owner) {
            Some(OwnerKind::Team) => {
                found.push(
                    Diagnostic::error(
                        "audience/team-owner",
                        format!("\"{owner}\" is a team, and a private agent belongs to one person"),
                    )
                    .with_fix(format!("make {agent} shared, or give it a personal owner"))
                    .with_path(at(&["agents", agent, "owner"])),
                );
                None
            }
            _ => Some(owner),
        },
    };
    let people = config.people();
    // The owner's entry in `people`, with its key as written there.
    let entry = person.and_then(|owner| people.iter().find(|(key, _)| same_owner(key, owner)));
    // A key `people/format` refuses for looking like a secret is reported there only
    // (DECISIONS 132).
    let person = person.filter(|_| !entry.is_some_and(|(key, _)| looks_secret(key)));
    for (i, channel) in listens {
        let kind = channel.kind();
        // M4's `channel-type` reports a type the provider can't listen to.
        let Some(types) = listening(support, kind) else {
            continue;
        };
        if let Some(d) = unsupported(agent, provider, kind, types, *i, builtins) {
            found.push(d);
            continue;
        }
        let c = channel.name();
        let raw = config.raw.channels.get(c);
        let in_channel = |key: Option<&str>| {
            let mut path = at(&["channels", c]);
            path.extend(key.map(PathSegment::from));
            path
        };
        // The ID `users` must hold. An ID `people/bad-id` refuses is reported there only.
        let mut id = None;
        if let Some(owner) = person {
            match entry.and_then(|(_, p)| p.id(kind)) {
                Some(written) => id = bad_id(kind, written).is_none().then_some(written),
                None => found.push(no_person(
                    agent,
                    owner,
                    kind,
                    entry.map(|(key, _)| key.as_str()),
                )),
            }
        }
        if !channel.dm_only() {
            let place = match kind {
                ChannelKind::Slack => "channel",
                ChannelKind::Telegram => "chats",
            };
            let fix = if channel.places().is_empty() {
                format!("add dm_only: true to channels.{c}")
            } else {
                format!("replace {place} with dm_only: true in channels.{c}")
            };
            let written = raw.is_some_and(|raw| raw.dm_only.is_some());
            found.push(
                Diagnostic::error(
                    "audience/not-dm-only",
                    format!("{agent} is private, so channels.{c} must be dm_only"),
                )
                .with_fix(fix)
                .with_path(in_channel(written.then_some("dm_only"))),
            );
        }
        if let (Some(owner), Some(id)) = (person, id)
            && !matches!(channel.users(), [only] if only == id)
        {
            let written = raw.is_some_and(|raw| raw.users.is_some());
            found.push(
                Diagnostic::error(
                    "audience/users",
                    format!("{agent} is private, so channels.{c} must answer {owner} only"),
                )
                .with_fix(format!("set users: [{id}] in channels.{c}"))
                .with_path(in_channel(written.then_some("users"))),
            );
        }
    }
    found.into_iter().map(|d| d.with_agent(agent)).collect()
}

/// The keys a provider's support for one channel type doesn't enforce, in the order `dm_only`,
/// `users`: those it can't, then those it only supports experimentally. A private channel needs
/// `dm_only` `Yes` and `users` `Yes` or `Required`.
fn lacks(types: &ChannelTypeSupport) -> (Vec<&'static str>, Vec<&'static str>) {
    let (mut cant, mut experimental) = (Vec::new(), Vec::new());
    for (key, level) in [("dm_only", &types.dm_only), ("users", &types.users)] {
        match level {
            Support::Yes => {}
            Support::Required if key == "users" => {}
            Support::Experimental { .. } => experimental.push(key),
            _ => cant.push(key),
        }
    }
    (cant, experimental)
}

/// What `support` declares for `kind` channels, if it can listen to them, even experimentally.
fn listening(support: Option<&ChannelSupport>, kind: ChannelKind) -> Option<&ChannelTypeSupport> {
    support
        .and_then(|support| support.get(kind))
        .filter(|t| matches!(t.listen, Support::Yes | Support::Experimental { .. }))
}

/// `dm_only` `Yes`, and `users` `Yes` or `Required`.
fn enforces_privacy(types: &ChannelTypeSupport) -> bool {
    let (cant, experimental) = lacks(types);
    cant.is_empty() && experimental.is_empty()
}

/// `audience/unsupported` at `listens[i]` when `provider` doesn't enforce both keys on `kind`
/// channels. The fix lists the built-ins that do and can listen to them.
fn unsupported(
    agent: &str,
    provider: &str,
    kind: ChannelKind,
    types: &ChannelTypeSupport,
    i: usize,
    builtins: &[(String, ChannelSupport)],
) -> Option<Diagnostic> {
    let (cant, experimental) = lacks(types);
    let lacking = match (cant.is_empty(), experimental.is_empty()) {
        (true, true) => return None,
        (false, true) => format!("can't enforce {}", cant.join(" or ")),
        (true, false) => format!(
            "only has experimental support for {}",
            experimental.join(" and ")
        ),
        (false, false) => format!(
            "can't enforce {} and only has experimental support for {}",
            cant.join(" or "),
            experimental.join(" and ")
        ),
    };
    let enforcing: Vec<&str> = builtins
        .iter()
        .filter(|(_, support)| listening(Some(support), kind).is_some_and(enforces_privacy))
        .map(|(name, _)| name.as_str())
        .collect();
    let list = match enforcing.as_slice() {
        [] => "no built-in provider does yet".to_string(),
        names => names.join(", "),
    };
    let k = kind.as_str();
    let mut path = at(&["agents", agent, "listens"]);
    path.push(i.into());
    Some(
        Diagnostic::error(
            "audience/unsupported",
            format!("{agent} is private, but {provider} {lacking} on {k} channels"),
        )
        .with_fix(format!(
            "make {agent} shared, or move it to a provider that enforces dm_only and users on {k} channels ({list})"
        ))
        .with_path(path),
    )
}

/// `audience/no-person`: `owner` has no ID for `kind` channels. At their `people` entry when
/// they have one (`key`), else at the agent's owner.
fn no_person(agent: &str, owner: &str, kind: ChannelKind, key: Option<&str>) -> Diagnostic {
    let k = kind.as_str();
    let what = match kind {
        ChannelKind::Slack => "Slack member ID",
        ChannelKind::Telegram => "Telegram user ID",
    };
    let d = Diagnostic::error(
        "audience/no-person",
        format!("{agent} is private and listens on {k}, but people has no {k} ID for {owner}"),
    );
    match key {
        Some(key) => d
            .with_fix(format!("add the owner's {what} as people.\"{key}\".{k}"))
            .with_path(at(&["people", key])),
        None => d
            .with_fix(format!("add the owner's {what} as people.\"{owner}\".{k}"))
            .with_path(at(&["agents", agent, "owner"])),
    }
}
