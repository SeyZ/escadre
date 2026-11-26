use std::collections::BTreeMap;
use std::fmt;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::kit::grammar::references;
use crate::{ChannelSpec, Secret};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BuiltinRight {
    #[serde(rename = "shell")]
    Shell,
    #[serde(rename = "files.read")]
    FilesRead,
    #[serde(rename = "files.write")]
    FilesWrite,
    #[serde(rename = "web.fetch")]
    WebFetch,
    #[serde(rename = "web.search")]
    WebSearch,
}

impl BuiltinRight {
    /// Every built-in right: `shell`, `files.read`, `files.write`, `web.fetch`, `web.search`.
    pub const ALL: [BuiltinRight; 5] = [
        BuiltinRight::Shell,
        BuiltinRight::FilesRead,
        BuiltinRight::FilesWrite,
        BuiltinRight::WebFetch,
        BuiltinRight::WebSearch,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            BuiltinRight::Shell => "shell",
            BuiltinRight::FilesRead => "files.read",
            BuiltinRight::FilesWrite => "files.write",
            BuiltinRight::WebFetch => "web.fetch",
            BuiltinRight::WebSearch => "web.search",
        }
    }

    pub fn from_name(name: &str) -> Option<BuiltinRight> {
        BuiltinRight::ALL
            .into_iter()
            .find(|right| right.as_str() == name)
    }
}

/// A right an agent gets. MCP rights name a tool of the agent; `name` `"*"` means every tool of that server.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(from = "RightRepr", into = "RightRepr")]
pub enum Right {
    Builtin(BuiltinRight),
    Mcp { tool: String, name: String },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum RightRepr {
    Builtin { name: BuiltinRight },
    Mcp { tool: String, name: String },
}

impl From<RightRepr> for Right {
    fn from(repr: RightRepr) -> Self {
        match repr {
            RightRepr::Builtin { name } => Right::Builtin(name),
            RightRepr::Mcp { tool, name } => Right::Mcp { tool, name },
        }
    }
}

impl From<Right> for RightRepr {
    fn from(right: Right) -> Self {
        match right {
            Right::Builtin(name) => RightRepr::Builtin { name },
            Right::Mcp { tool, name } => RightRepr::Mcp { tool, name },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "transport", rename_all = "lowercase")]
pub enum ToolSpec {
    Stdio {
        name: String,
        command: String,
        args: Vec<String>,
        env: IndexMap<String, String>,
    },
    Http {
        name: String,
        url: String,
        headers: IndexMap<String, String>,
    },
}

impl ToolSpec {
    pub fn name(&self) -> &str {
        match self {
            ToolSpec::Stdio { name, .. } | ToolSpec::Http { name, .. } => name,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillFile {
    /// Posix path relative to the skill directory.
    pub path: String,
    pub content: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillSpec {
    pub name: String,
    /// Sorted by path.
    pub files: Vec<SkillFile>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rights {
    pub allow: Vec<Right>,
    pub ask: Vec<Right>,
    pub deny: Vec<Right>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Budget {
    pub amount: f64,
    /// Always `"usd"` in M1.
    pub currency: String,
    /// Always `"month"` in M1.
    pub period: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSpec {
    pub name: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Absolute path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// The role file's content, front matter stripped.
    pub role: String,
    pub skills: Vec<SkillSpec>,
    /// In the agent's order.
    pub tools: Vec<ToolSpec>,
    pub rights: Rights,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<Budget>,
    /// The channels the agent listens to, in `listens` order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub channels: Vec<ChannelSpec>,
    /// Exactly the names `Provider::materializes` returned for this agent: values when resolved,
    /// placeholders otherwise. Empty while `check` and `materializes` run.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub vars: BTreeMap<String, Secret>,
    /// M8: where its files come from, for messages.
    #[serde(default, skip_serializing_if = "Sources::is_empty")]
    pub sources: Sources,
}

/// M8: where an agent's files come from, as `escadre.yaml` writes them. Never rendered; shown in
/// messages, and M9's recorded inputs hash `workspace` for `plan --offline`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sources {
    /// `workspace` as written (`~/agents/reviewer`), `None` without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// `role` as written (`./roles/reviewer.md`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub role: String,
    /// The line of the role file `AgentSpec::role` starts at: 1, or the line after its front
    /// matter. 0 when unknown.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub role_line: usize,
    /// Each entry of `skills` as written (`./skills/code-review`), in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
}

impl Sources {
    pub fn is_empty(&self) -> bool {
        *self == Sources::default()
    }
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

impl AgentSpec {
    /// Every variable the agent's channels and tools name: channel secrets (token, then app token,
    /// in `listens` order), then each `${NAME}` in its tools, in order, each name once.
    pub fn referenced_variables(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        let mut add = |name: &str| {
            if !names.iter().any(|n| n == name) {
                names.push(name.to_string());
            }
        };
        for channel in &self.channels {
            channel.secret_vars().into_iter().for_each(&mut add);
        }
        for tool in &self.tools {
            let values: Vec<&str> = match tool {
                ToolSpec::Stdio {
                    command, args, env, ..
                } => std::iter::once(command.as_str())
                    .chain(args.iter().map(String::as_str))
                    .chain(env.values().map(String::as_str))
                    .collect(),
                ToolSpec::Http { url, headers, .. } => std::iter::once(url.as_str())
                    .chain(headers.values().map(String::as_str))
                    .collect(),
            };
            for value in values {
                references(value).into_iter().for_each(&mut add);
            }
        }
        names
    }
}

/// A file a provider uploads when it writes a resource (M6 spec §4.3). `Debug` shows the
/// content's length only.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Upload {
    /// Posix path, e.g. `cite-sources/SKILL.md`.
    pub path: String,
    pub content: String,
}

impl fmt::Debug for Upload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Upload")
            .field("path", &self.path)
            .field("content", &Bytes(self.content.len()))
            .finish()
    }
}

/// `<N bytes>` in a `Debug`.
pub(crate) struct Bytes(pub(crate) usize);

impl fmt::Debug for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<{} bytes>", self.0)
    }
}

/// `Debug` shows the content's length only: it may hold secret values.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Resource {
    pub id: String,
    pub label: String,
    pub content: String,
    /// This resource binds the agent to that channel (a "channel resource").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    /// M6: files the provider uploads when it writes this resource. Not compared and not hashed:
    /// `content` names them by hash, so changing them changes `content`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uploads: Vec<Upload>,
}

impl fmt::Debug for Resource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        struct Uploads(usize);
        impl fmt::Debug for Uploads {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "<{} uploads>", self.0)
            }
        }
        f.debug_struct("Resource")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("content", &Bytes(self.content.len()))
            .field("channel", &self.channel)
            .field("uploads", &Uploads(self.uploads.len()))
            .finish()
    }
}
