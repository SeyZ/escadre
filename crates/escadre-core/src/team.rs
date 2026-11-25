//! Owners, audiences, people and the state backend (M9 spec §2, §3.1): their grammars, and the
//! checks `resolve_config` reports for them (§4.1).

use escadre_provider::kit::grammar::{is_slack_user, is_telegram_user};
use escadre_provider::kit::import::{NOT_SHOWN, looks_secret};
use escadre_provider::{ChannelKind, Diagnostic, PathSegment};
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
/// the path. A value that [`looks_secret`] is never quoted (DECISIONS 129 R7).
pub fn check_owner(owner: &str, flag: Option<&str>) -> Option<Diagnostic> {
    if owner_kind(owner).is_some() {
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
            let fix = match owner_kind(&format!("@{owner}")) {
                Some(_) => format!("write owner: \"@{owner}\", with the quotes"),
                None => GENERAL.to_string(),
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
                    "use refs/ and lowercase names other than state and lock, e.g. refs/escadre/eu",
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

/// `people/*` (§4.1) in `people` order: each key, then its IDs. A key with an error takes no part
/// in `people/duplicate-id`.
pub(crate) fn people_diagnostics(config: &RawConfig) -> Vec<Diagnostic> {
    let mut found = Vec::new();
    // The IDs seen so far, each with its kind and the person it belongs to.
    let mut ids: Vec<(ChannelKind, String, &str)> = Vec::new();
    for (i, (key, person)) in config.people.iter().enumerate() {
        let here = |kind: Option<ChannelKind>| {
            let mut path = at(&["people", key]);
            path.extend(kind.map(|k| PathSegment::from(k.as_str())));
            path
        };
        let key_error = person_key_problem(key, config.people.keys().take(i));
        let valid_key = key_error.is_none();
        found.extend(key_error.map(|d| d.with_path(here(None))));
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
                found.push(d.with_path(here(Some(kind))));
            } else if valid_key {
                match ids.iter().find(|(k, known, _)| *k == kind && *known == id) {
                    Some((_, _, first)) => found.push(
                        Diagnostic::error(
                            "people/duplicate-id",
                            format!("{id} belongs to both {first} and {key}"),
                        )
                        .with_path(here(Some(kind))),
                    ),
                    None => ids.push((kind, id, key)),
                }
            }
        }
    }
    found
}

/// What `people/format` says a key isn't.
const WHAT_PERSON: &str = "isn't an email or a @handle";

/// `text` in double quotes, or `None` when it [`looks_secret`] and mustn't be shown (DECISIONS
/// 129 R7).
fn quoted(text: &str) -> Option<String> {
    (!looks_secret(text)).then(|| format!("\"{text}\""))
}

/// `people/format`, `people/team` or `people/duplicate` for `key`, given the keys before it.
fn person_key_problem<'a>(
    key: &str,
    mut earlier: impl Iterator<Item = &'a String>,
) -> Option<Diagnostic> {
    match owner_kind(key) {
        None => {
            let general = "use an email, or a quoted \"@handle\"".to_string();
            let (message, fix) = match quoted(key) {
                None => (format!("people key {WHAT_PERSON} {NOT_SHOWN}"), general),
                Some(quoted) => (
                    format!("people key {quoted} {WHAT_PERSON}"),
                    match owner_kind(&format!("@{key}")) {
                        Some(OwnerKind::Person) => format!("write \"@{key}\", with the quotes"),
                        _ => general,
                    },
                ),
            };
            Some(Diagnostic::error("people/format", message).with_fix(fix))
        }
        Some(OwnerKind::Team) => Some(
            Diagnostic::error(
                "people/team",
                format!("\"{key}\" is a team, and people lists persons"),
            )
            .with_fix("remove it from people"),
        ),
        Some(OwnerKind::Person) => earlier.find(|k| same_owner(k, key)).map(|first| {
            Diagnostic::error(
                "people/duplicate",
                format!("\"{first}\" and \"{key}\" are the same person"),
            )
            .with_fix("keep one")
        }),
    }
}

/// `people/bad-id` when `id` isn't a Slack member ID or a Telegram user ID, as `kind` says.
fn bad_id(kind: ChannelKind, id: &str) -> Option<Diagnostic> {
    let (what, fix) = match kind {
        ChannelKind::Slack if !is_slack_user(id) => (
            "a Slack member ID",
            "copy the member ID from the person's Slack profile, e.g. U024BE7LH",
        ),
        ChannelKind::Telegram if !is_telegram_user(id) => {
            ("a Telegram user ID", "use the numeric ID, e.g. 123456789")
        }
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
