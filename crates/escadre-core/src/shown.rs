//! How a value read from the state is shown (DECISIONS 153 (f), 154, 158). The state is
//! `.escadre/state.json` or the shared state on a remote, and either may come from a hand or a
//! foreign run, so no value Escadre reads back from it is printed as it is: in text, through
//! `name`, `grammar` or `provider`; in `--json`, through their `_json` forms, where a value that
//! isn't shown is `null`. A value the config gives is printed as it is: its grammar keeps it
//! plain, and none of these is called on it.

use escadre_provider::Diagnostic;
use escadre_provider::kit::import::{NOT_SHOWN, looks_secret};

use crate::git::{LINE_MAX, strip_unprintable};
use crate::grammar::is_name;

/// What a value is, as its hidden and unnamed forms name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Agent,
    Owner,
    Host,
    Account,
    Label,
    Channel,
    Right,
    Target,
    Bot,
    Command,
    File,
    Id,
    Variable,
}

impl Kind {
    /// The noun, with its article.
    fn noun(self) -> &'static str {
        match self {
            Kind::Agent => "an agent",
            Kind::Owner => "an owner",
            Kind::Host => "a host",
            Kind::Account => "an account",
            Kind::Label => "a label",
            Kind::Channel => "a channel",
            Kind::Right => "a right",
            Kind::Target => "a target",
            Kind::Bot => "a bot",
            Kind::Command => "a command",
            Kind::File => "a file",
            Kind::Id => "a resource id",
            Kind::Variable => "a variable",
        }
    }

    /// `an agent (it looks like it holds a secret, so it isn't shown)`.
    fn hidden(self) -> String {
        format!("{} {NOT_SHOWN}", self.noun())
    }

    /// `an unnamed agent`.
    fn unnamed(self) -> String {
        let (_, noun) = self.noun().split_once(' ').unwrap_or_default();
        format!("an unnamed {noun}")
    }
}

/// The text `raw` may be shown as: without the characters `sanitize_line` strips and cut like
/// it, or `Err(true)` when it then looks like a secret (judged whole, before the cut, DECISIONS
/// 140 (a), 145 (d)) and `Err(false)` when nothing but blanks is left.
fn judged(raw: &str) -> Result<String, bool> {
    let clean = strip_unprintable(raw);
    if clean.trim().is_empty() {
        return Err(false);
    }
    if looks_secret(&clean) {
        return Err(true);
    }
    Ok(clean.chars().take(LINE_MAX).collect())
}

/// Rule 1: a value of `kind` read from the state, cleaned, else its hidden or unnamed form.
pub fn name(kind: Kind, raw: &str) -> String {
    match judged(raw) {
        Ok(text) => text,
        Err(true) => kind.hidden(),
        Err(false) => kind.unnamed(),
    }
}

/// Rule 4: `name` in `--json`: the cleaned text, or `None` (`null`) for a hidden or unnamed one.
pub fn name_json(raw: &str) -> Option<String> {
    judged(raw).ok()
}

/// Rule 3: a value with a grammar (`ok`), shown only when it matches it and doesn't look like a
/// secret; else hidden when it looks like one once cleaned, and unnamed otherwise.
pub fn grammar(kind: Kind, raw: &str, ok: fn(&str) -> bool) -> String {
    match grammar_json(raw, ok) {
        Some(text) => text,
        None if judged(raw) == Err(true) => kind.hidden(),
        None => kind.unnamed(),
    }
}

/// `grammar` in `--json`: the value, or `None` (`null`).
pub fn grammar_json(raw: &str, ok: fn(&str) -> bool) -> Option<String> {
    (ok(raw) && !looks_secret(raw)).then(|| raw.to_string())
}

/// Rule 2: a provider read from the state, shown only when it's a provider name
/// (`@escadre/<name>` or a plugin's name) that doesn't look like a secret, else
/// `another provider` (DECISIONS 153 (e), 160 (d)).
pub fn provider(raw: &str) -> &str {
    match is_provider(raw) {
        true => raw,
        false => "another provider",
    }
}

/// `provider` in `--json`: the name, or `None` (`null`).
pub fn provider_json(raw: &str) -> Option<String> {
    is_provider(raw).then(|| raw.to_string())
}

/// Whether `raw` is a provider name, `<name>` or `@escadre/<name>`, that doesn't look like a
/// secret.
pub fn is_provider(raw: &str) -> bool {
    (is_name(raw) || raw.strip_prefix("@escadre/").is_some_and(is_name)) && !looks_secret(raw)
}

/// Whether `shown`, text `name` or `grammar` gave for a `kind`, names the value, rather than
/// being its hidden or unnamed form: what `--json` keeps of text already shown.
pub fn is_named(kind: Kind, shown: &str) -> bool {
    shown != kind.hidden() && shown != kind.unnamed()
}

/// `is_named`'s text, as `--json` writes it.
pub fn named_json(kind: Kind, shown: &str) -> Option<String> {
    is_named(kind, shown).then(|| shown.to_string())
}

/// A provider's error about reading `id`, a resource read from the state, which may repeat the
/// id or its path (DECISIONS 160 (a)): its message and fix without the characters
/// `sanitize_line` strips. When the id looks like a secret, or the message is left blank, the
/// message reads `can't read <id>` instead, `<id>` as `name` shows it, and the fix is dropped:
/// a provider may repeat the id in any form.
pub fn read_error(mut d: Diagnostic, id: &str) -> Diagnostic {
    let message = strip_unprintable(&d.message);
    if judged(id) == Err(true) || message.trim().is_empty() {
        d.message = format!("can't read {}", name(Kind::Id, id));
        d.fix = None;
        return d;
    }
    d.message = message;
    d.fix = d.fix.as_deref().map(strip_unprintable);
    d
}

/// `name` for an agent: the name messages give an agent read from the state.
pub fn agent(raw: &str) -> String {
    name(Kind::Agent, raw)
}

/// `d` about an agent read from the state, whose message names it already: its `agent` is set
/// only when the name is shown (cleaned), so `--json`'s `agent` never holds a hidden one.
pub fn about_agent(d: Diagnostic, raw: &str) -> Diagnostic {
    match name_json(raw) {
        Some(name) => d.with_agent(name),
        None => d,
    }
}

/// `about_agent` for a message that doesn't name the agent (a provider's error): when the name
/// isn't shown, the message starts with its hidden or unnamed form instead, as the text's
/// `<agent>: ` would.
pub fn for_agent(mut d: Diagnostic, raw: &str) -> Diagnostic {
    match name_json(raw) {
        Some(name) => d.with_agent(name),
        None => {
            d.message = format!("{}: {}", agent(raw), d.message);
            d
        }
    }
}
