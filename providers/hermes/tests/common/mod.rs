//! Agents, values and contexts the hermes tests share.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};

use escadre_hermes::Hermes;
use escadre_provider::{
    AgentSpec, BuiltinRight, ChannelSpec, FileSystem, HostInfo, Provider, ProviderContext, Right,
    Rights, Secret, SkillFile, SkillSpec, ToolSpec,
};

pub const P: &str = "/home/me/.hermes/profiles/support";

pub fn help() -> ChannelSpec {
    ChannelSpec::Slack {
        name: "help".into(),
        token: "SLACK_BOT_TOKEN".into(),
        app_token: "SLACK_APP_TOKEN".into(),
        channel: None,
        users: vec!["U024BE7LH".into(), "U0G9QF9C6".into()],
        dm_only: false,
    }
}

pub fn alerts() -> ChannelSpec {
    ChannelSpec::Telegram {
        name: "alerts".into(),
        token: "ALERTS_BOT_TOKEN".into(),
        chats: vec![],
        users: vec!["123456789".into()],
        dm_only: false,
    }
}

pub fn github() -> ToolSpec {
    ToolSpec::Stdio {
        name: "github".into(),
        command: "npx".into(),
        args: vec!["-y".into(), "@modelcontextprotocol/server-github".into()],
        env: [(
            "GITHUB_PERSONAL_ACCESS_TOKEN".to_string(),
            "${GITHUB_TOKEN}".to_string(),
        )]
        .into_iter()
        .collect(),
    }
}

pub fn docs() -> ToolSpec {
    ToolSpec::Http {
        name: "docs".into(),
        url: "https://docs.example.com/mcp".into(),
        headers: [
            (
                "Authorization".to_string(),
                "Bearer ${DOCS_TOKEN}".to_string(),
            ),
            ("X-Team".to_string(), "support".to_string()),
        ]
        .into_iter()
        .collect(),
    }
}

pub fn triage() -> SkillSpec {
    SkillSpec {
        name: "triage".into(),
        files: vec![
            SkillFile {
                path: "SKILL.md".into(),
                content: "# Triage\n".into(),
            },
            SkillFile {
                path: "scripts/run.sh".into(),
                content: "echo hi\n".into(),
            },
        ],
    }
}

pub fn deny(rights: &[Right]) -> Rights {
    Rights {
        deny: rights.to_vec(),
        ..Rights::default()
    }
}

/// `support` with only a role.
pub fn base() -> AgentSpec {
    AgentSpec {
        name: "support".into(),
        provider: "hermes".into(),
        role: "Answer support questions.\n".into(),
        ..Default::default()
    }
}

/// M5 spec §4.5's agent, with `vars` holding `values` (placeholders for the names left out).
pub fn example(values: &[(&str, &str)]) -> AgentSpec {
    let agent = AgentSpec {
        model: Some("anthropic/claude-opus-4.6".into()),
        skills: vec![SkillSpec {
            files: triage().files[..1].to_vec(),
            ..triage()
        }],
        tools: vec![github()],
        rights: deny(&[Right::Builtin(BuiltinRight::Shell)]),
        channels: vec![help()],
        ..base()
    };
    with_vars(agent, values)
}

pub fn with_vars(mut agent: AgentSpec, values: &[(&str, &str)]) -> AgentSpec {
    for name in Hermes.materializes(&agent) {
        let secret = values.iter().find(|(n, _)| *n == name).map_or_else(
            || Secret::placeholder(&name),
            |(_, v)| Secret::new(v.to_string()),
        );
        agent.vars.insert(name, secret);
    }
    agent
}

pub const VALUES: [(&str, &str); 3] = [
    ("SLACK_BOT_TOKEN", "xoxb-1-example"),
    ("SLACK_APP_TOKEN", "xapp-1-example"),
    ("GITHUB_TOKEN", "ghp_example0000"),
];

pub fn host(env: &[(&str, &str)]) -> HostInfo {
    HostInfo {
        home: "/home/me".into(),
        env: env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    }
}

pub fn ctx(fs: &dyn FileSystem) -> ProviderContext<'_> {
    ProviderContext {
        fs,
        home: "/home/me".into(),
        env: BTreeMap::new(),
        env_present: BTreeSet::new(),
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
    }
}
