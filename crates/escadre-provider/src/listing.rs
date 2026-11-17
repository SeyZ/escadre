//! What a provider lists for `import` (M7 spec §3.3): the agents it finds on a placement, already
//! turned into what `escadre.yaml` would say, and everything it knows it can't reproduce.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{ChannelSpec, Diagnostic, ProviderContext, Secret, SkillSpec, ToolSpec};

/// What `list` gets: the placement, read-only (API placements: `http` and `account`), and the
/// absolute directories of `--path`.
pub struct ListContext<'a> {
    pub host: ProviderContext<'a>,
    pub paths: Vec<String>,
}

/// One agent a provider found.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportedAgent {
    /// Proposed agent name, M1 grammar.
    pub name: String,
    /// What makes it this agent natively (§7.5): workspace, entry id, profile, tag.
    pub identity: String,
    /// How the tool shows it: `~/agents/reviewer`, `agents.entries.support`, `profile support`.
    pub native: String,
    /// The name is the native identity, so `--as` can't change it.
    pub name_is_native: bool,
    /// Absolute, on the host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Role text, without Escadre's header.
    pub role: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<SkillSpec>,
    /// Secrets already `${VAR}` (§7.4).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ToolSpec>,
    pub rights: ImportedRights,
    /// Token fields are variable names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<ChannelSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<ImportedSecret>,
    /// Their current values, in memory only.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub vars: BTreeMap<String, Secret>,
    /// Provider ids of every native file, block or key that belongs to this agent.
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unsupported: Vec<Unsupported>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<Diagnostic>,
}

/// Right strings per level.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct ImportedRights {
    pub allow: Vec<String>,
    pub ask: Vec<String>,
    pub deny: Vec<String>,
}

/// A variable import proposes, and where its value is now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedSecret {
    /// `SUPPORT_SLACK_BOT_TOKEN`.
    pub name: String,
    /// `~/.openclaw/openclaw.json (channels.slack.accounts.support.botToken)`.
    pub from: String,
}

/// Something the provider knows it can't reproduce: prints as `<label> <message>` and its fix.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unsupported {
    /// `.claude/settings.json`, `bindings[2]`.
    pub label: String,
    /// A predicate: `holds settings Escadre doesn't manage: hooks`.
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

impl Unsupported {
    pub fn new(label: impl Into<String>, message: impl Into<String>) -> Unsupported {
        Unsupported {
            label: label.into(),
            message: message.into(),
            fix: None,
        }
    }

    pub fn with_fix(mut self, fix: impl Into<String>) -> Unsupported {
        self.fix = Some(fix.into());
        self
    }
}
