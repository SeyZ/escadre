//! M4's channel providers for handovers (M4 spec §6): `bots` and `relay` write one file of
//! channel resources per host, as OpenClaw does, and `VALUES` resolves their channels' tokens.
//! `handover.rs` and the M9 tests that move bots under a shared lock use them.

use escadre_provider::Resource;

use super::{FakeProvider, every_channel_feature, fake};

/// A channel provider named `name` whose channel resources sit in one file per host
/// (`$BOTS_FILE`, else `~/<name>`), keyed by channel name, like OpenClaw's accounts:
/// `mem:<file>#/<channel>`. Its other resource is the role, `mem:~/<agent>/<name>.md`.
pub fn bots(name: &str) -> FakeProvider {
    bots_writing(name, name)
}

/// `bots(name)`, writing the files `bots(files)` writes.
pub fn bots_writing(name: &str, files: &str) -> FakeProvider {
    let files = files.to_string();
    fake()
        .named(name)
        .with_capabilities(every_channel_feature())
        .materializing()
        .reading(&["BOTS_FILE"])
        .with_host_render(move |agent, host| {
            let file = host
                .env
                .get("BOTS_FILE")
                .cloned()
                .unwrap_or_else(|| format!("{}/{files}", host.home));
            let mut resources = vec![Resource {
                id: format!("mem:{}/{}/{files}.md", host.home, agent.name),
                label: "role".into(),
                content: agent.role.clone(),
                channel: None,
                uploads: Vec::new(),
            }];
            for channel in &agent.channels {
                let mut content = format!("agent={}\n", agent.name);
                for name in channel.secret_vars() {
                    let value = agent.vars.get(name).map_or("", |v| v.expose());
                    content.push_str(&format!("{name}={value}\n"));
                }
                for user in channel.users() {
                    content.push_str(&format!("user={user}\n"));
                }
                resources.push(Resource {
                    id: format!("mem:{file}#/{}", channel.name()),
                    label: format!("bots ({})", channel.name()),
                    content,
                    channel: Some(channel.name().to_string()),
                    uploads: Vec::new(),
                });
            }
            resources
        })
}

pub const CHANNELS: &str = "channels:\n  support:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\n  alerts:\n    type: telegram\n    token: ${ALERTS_BOT_TOKEN}\n";

pub fn agent(name: &str, provider: &str, listens: &str) -> String {
    format!("  {name}:\n    provider: {provider}\n    role: ./role.md\n    listens: [{listens}]\n")
}

pub const VALUES: &[(&str, &str)] = &[
    ("SLACK_BOT_TOKEN", "xoxb-1-example"),
    ("SLACK_APP_TOKEN", "xapp-1-example"),
    ("ALERTS_BOT_TOKEN", "123456:example-token"),
    ("PAGER_BOT_TOKEN", "654321:example-token"),
];
