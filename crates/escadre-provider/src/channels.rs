//! Channels (M4 spec §4.1, §4.2): one bot an agent listens to, and what a provider can enforce.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChannelKind {
    Slack,
    Telegram,
}

impl ChannelKind {
    /// `slack` or `telegram`, as `escadre.yaml` writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            ChannelKind::Slack => "slack",
            ChannelKind::Telegram => "telegram",
        }
    }

    /// `Slack` or `Telegram`, for messages.
    pub fn title(self) -> &'static str {
        match self {
            ChannelKind::Slack => "Slack",
            ChannelKind::Telegram => "Telegram",
        }
    }
}

/// A channel an agent listens to. Secrets are variable names, never values.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "lowercase",
    rename_all_fields = "camelCase"
)]
pub enum ChannelSpec {
    Slack {
        name: String,
        /// The bot token's variable name, e.g. `SLACK_BOT_TOKEN`. It names the bot.
        token: String,
        /// The app-level token's variable name.
        app_token: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        users: Vec<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        dm_only: bool,
    },
    Telegram {
        name: String,
        /// The bot token's variable name. It names the bot.
        token: String,
        /// Group chat IDs, decimal strings.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        chats: Vec<String>,
        /// User IDs, decimal strings.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        users: Vec<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        dm_only: bool,
    },
}

impl ChannelSpec {
    pub fn name(&self) -> &str {
        match self {
            ChannelSpec::Slack { name, .. } | ChannelSpec::Telegram { name, .. } => name,
        }
    }

    pub fn kind(&self) -> ChannelKind {
        match self {
            ChannelSpec::Slack { .. } => ChannelKind::Slack,
            ChannelSpec::Telegram { .. } => ChannelKind::Telegram,
        }
    }

    /// The token's variable name, which identifies the bot.
    pub fn bot(&self) -> &str {
        match self {
            ChannelSpec::Slack { token, .. } | ChannelSpec::Telegram { token, .. } => token,
        }
    }

    /// The variable names of the channel's secrets: the token, then the app-level token.
    pub fn secret_vars(&self) -> Vec<&str> {
        match self {
            ChannelSpec::Slack {
                token, app_token, ..
            } => vec![token, app_token],
            ChannelSpec::Telegram { token, .. } => vec![token],
        }
    }

    /// Where the agent may answer: Slack's channel, if any, or Telegram's chats.
    pub fn places(&self) -> Vec<&str> {
        match self {
            ChannelSpec::Slack { channel, .. } => channel.iter().map(String::as_str).collect(),
            ChannelSpec::Telegram { chats, .. } => chats.iter().map(String::as_str).collect(),
        }
    }

    pub fn users(&self) -> &[String] {
        match self {
            ChannelSpec::Slack { users, .. } | ChannelSpec::Telegram { users, .. } => users,
        }
    }

    pub fn dm_only(&self) -> bool {
        match self {
            ChannelSpec::Slack { dm_only, .. } | ChannelSpec::Telegram { dm_only, .. } => *dm_only,
        }
    }
}

/// How well a provider enforces one channel feature. `Required` means something for `users`
/// only: on places or `dm_only` it's `Yes`. Listening is `Yes` or `Experimental`: a type declared
/// with any other `listen` can't be listened to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "level", rename_all = "lowercase")]
pub enum Support {
    No,
    Yes,
    /// `users` only: the provider answers nobody without it.
    Required,
    /// A noun phrase for the warning, e.g. `Slack channel limits`.
    Experimental {
        feature: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelTypeSupport {
    pub kind: ChannelKind,
    /// `Yes` or `Experimental`: listening to this type at all. Any other level can't listen.
    pub listen: Support,
    /// Slack `channel`, Telegram `chats`.
    pub places: Support,
    /// `users`; `Required` allowed.
    pub users: Support,
    pub dm_only: Support,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelSupport {
    /// A type missing here can't be listened to.
    pub types: Vec<ChannelTypeSupport>,
}

impl ChannelSupport {
    pub fn get(&self, kind: ChannelKind) -> Option<&ChannelTypeSupport> {
        self.types.iter().find(|t| t.kind == kind)
    }
}

/// M8 spec §3.1: what `import --path` means to a provider's `list`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ListPaths {
    /// `--path` means nothing to this provider.
    #[default]
    No,
    /// `list` finds agents on its own, and `--path` adds workspaces.
    Optional,
    /// `list` finds nothing without `--path`: the tool keeps no list of its workspaces.
    Required,
}

impl ListPaths {
    pub fn is_no(&self) -> bool {
        *self == ListPaths::No
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    /// `None`: the provider has no channels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<ChannelSupport>,
    /// M8: whether `list` takes `--path` workspaces. Omitted when `No`.
    #[serde(default, skip_serializing_if = "ListPaths::is_no")]
    pub list_paths: ListPaths,
}
