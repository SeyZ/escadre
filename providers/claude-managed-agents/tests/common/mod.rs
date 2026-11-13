//! The spec's example agent (M6 spec §9), shared by the provider's tests.
#![allow(dead_code)]

use escadre_claude_managed_agents::ClaudeManagedAgents;
use escadre_claude_managed_agents::testing::FakeAccount;
use escadre_provider::{
    Account, AgentSpec, BuiltinRight, Error, FileSystem, HostInfo, PathSegment, Provider,
    ProviderContext, Resource, Right, Rights, SkillFile, SkillSpec, ToolSpec,
};
use indexmap::IndexMap;

pub const SKILL_MD: &str = "---\nname: cite-sources\ndescription: Cite every claim with a link to its source.\n---\n\nLink every claim to the page it comes from.\n";

/// A diagnostic path: segments that parse as numbers are list indexes.
pub fn path(segments: &[&str]) -> Vec<PathSegment> {
    segments
        .iter()
        .map(|s| match s.parse::<usize>() {
            Ok(i) => PathSegment::Index(i),
            Err(_) => PathSegment::from(*s),
        })
        .collect()
}

pub fn mcp(tool: &str, name: &str) -> Right {
    Right::Mcp {
        tool: tool.into(),
        name: name.into(),
    }
}

pub fn skill(name: &str, content: &str) -> SkillSpec {
    SkillSpec {
        name: name.into(),
        files: vec![SkillFile {
            path: "SKILL.md".into(),
            content: content.into(),
        }],
    }
}

pub fn url_tool(name: &str, url: &str, headers: &[(&str, &str)]) -> ToolSpec {
    ToolSpec::Http {
        name: name.into(),
        url: url.into(),
        headers: headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<IndexMap<_, _>>(),
    }
}

/// §9's `researcher`.
pub fn researcher() -> AgentSpec {
    AgentSpec {
        name: "researcher".into(),
        provider: "claude-managed-agents".into(),
        model: Some("claude-opus-5-5".into()),
        role: "You research questions and cite your sources.\n".into(),
        skills: vec![skill("cite-sources", SKILL_MD)],
        tools: vec![url_tool(
            "docs",
            "https://mcp.example.com/mcp",
            &[("Authorization", "Bearer ${DOCS_TOKEN}")],
        )],
        rights: Rights {
            allow: vec![
                Right::Builtin(BuiltinRight::FilesRead),
                Right::Builtin(BuiltinRight::WebSearch),
                mcp("docs", "search"),
            ],
            ask: vec![Right::Builtin(BuiltinRight::WebFetch)],
            deny: vec![
                Right::Builtin(BuiltinRight::Shell),
                Right::Builtin(BuiltinRight::FilesWrite),
            ],
        },
        ..AgentSpec::default()
    }
}

/// §9's resource content, exactly.
pub const DOCUMENT: &str = r#"{
  "execution_identity": {
    "type": "service_account"
  },
  "mcp_servers": [
    {
      "name": "docs",
      "type": "url",
      "url": "https://mcp.example.com/mcp"
    }
  ],
  "model": "claude-opus-5-5",
  "multiagent": null,
  "skills": [
    {
      "display_name": "escadre:researcher/cite-sources@sha256-7171133cb720613d",
      "type": "custom"
    }
  ],
  "system": "You research questions and cite your sources.",
  "tools": [
    {
      "configs": [
        {
          "enabled": false,
          "name": "bash"
        },
        {
          "enabled": false,
          "name": "edit"
        },
        {
          "enabled": true,
          "name": "web_fetch",
          "permission_policy": {
            "type": "always_ask"
          }
        },
        {
          "enabled": false,
          "name": "write"
        }
      ],
      "default_config": {
        "enabled": true,
        "permission_policy": {
          "type": "always_allow"
        }
      },
      "type": "agent_toolset_20260401"
    },
    {
      "configs": [
        {
          "enabled": true,
          "name": "search",
          "permission_policy": {
            "type": "always_allow"
          }
        }
      ],
      "default_config": {
        "enabled": true,
        "permission_policy": {
          "type": "always_ask"
        }
      },
      "mcp_server_name": "docs",
      "type": "mcp_toolset"
    }
  ]
}"#;

/// The file system no account has: every call fails, so a provider that reaches for one fails.
pub struct NoFiles;

impl FileSystem for NoFiles {
    fn read(&self, path: &str) -> escadre_provider::Result<Option<String>> {
        Err(Error::Message(format!("no file system: read {path}")))
    }
    fn write(&self, path: &str, _content: &str) -> escadre_provider::Result<()> {
        Err(Error::Message(format!("no file system: write {path}")))
    }
    fn remove(&self, path: &str, _prune_up_to: Option<&str>) -> escadre_provider::Result<()> {
        Err(Error::Message(format!("no file system: remove {path}")))
    }
}

/// The context of `account`, as the core gives it for the key in `var`.
pub fn ctx<'a>(account: &'a FakeAccount, var: &str) -> ProviderContext<'a> {
    ProviderContext {
        fs: &NoFiles,
        home: String::new(),
        env: Default::default(),
        env_present: [var.to_string()].into(),
        http: Some(account),
        account: Some(Account {
            target: None,
            key_var: var.into(),
            base_url: "http://127.0.0.1:9".into(),
        }),
    }
}

/// `agent`'s one resource.
pub fn resource(agent: &AgentSpec) -> Resource {
    ClaudeManagedAgents::default()
        .render(agent, &HostInfo::default())
        .unwrap()
        .remove(0)
}

/// A provider that has written §9's agent into `account`, the way one `apply` does.
pub fn applied(account: &FakeAccount) -> ClaudeManagedAgents {
    let provider = ClaudeManagedAgents::default();
    provider
        .write(&resource(&researcher()), &ctx(account, "ANTHROPIC_API_KEY"))
        .unwrap();
    provider
}
