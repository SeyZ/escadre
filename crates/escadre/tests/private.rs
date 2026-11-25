//! Private agents on the built-in providers with channels (M9 spec §3.2): `validate` names what
//! each provider lacks on each channel, and says no built-in provider enforces both keys yet.

mod common;

use common::project_with;

/// Alice's private `assistant` on `provider`, on a Slack and a Telegram channel kept to her
/// direct messages. `listens` is line 24: the Slack channel at column 15, Telegram at 29.
fn assistant(provider: &str, audience: &str) -> String {
    format!(
        "people:\n  \"@alice\":\n    slack: U024BE7LH\n    telegram: 123456789\nchannels:\n  assistant-dm:\n    type: slack\n    token: ${{SLACK_BOT_TOKEN}}\n    app_token: ${{SLACK_APP_TOKEN}}\n    users: [U024BE7LH]\n    dm_only: true\n  assistant-tg:\n    type: telegram\n    token: ${{TELEGRAM_BOT_TOKEN}}\n    users: [123456789]\n    dm_only: true\nagents:\n  assistant:\n    provider: {provider}\n    owner: \"@alice\"\n    audience: {audience}\n    workspace: ~/agents/assistant\n    role: ./reviewer.md\n    listens: [assistant-dm, assistant-tg]\n"
    )
}

/// `audience/unsupported`'s fix for channels of type `kind`.
fn move_it(kind: &str) -> String {
    format!(
        "    → make assistant shared, or move it to a provider that enforces dm_only and users on {kind} channels (no built-in provider does yet)\n"
    )
}

#[test]
fn says_openclaw_cant_enforce_dm_only_or_users_on_either_channel() {
    project_with(&assistant("openclaw", "private"))
        .escadre()
        .arg("validate")
        .assert()
        .code(1)
        .stdout("")
        .stderr(format!(
            "  ✕ assistant: assistant is private, but openclaw can't enforce dm_only or users on slack channels  escadre.yaml:24:15\n{}  ✕ assistant: assistant is private, but openclaw can't enforce dm_only or users on telegram channels  escadre.yaml:24:29\n{}",
            move_it("slack"),
            move_it("telegram"),
        ));
}

#[test]
fn says_hermes_cant_enforce_dm_only_and_keeps_its_listening_warning() {
    let experimental = |channel: &str, col: usize| {
        format!(
            "  ! assistant: hermes support for channels through one gateway per profile is experimental  escadre.yaml:24:{col}\n    → test it after apply, or remove {channel} from listens\n"
        )
    };
    project_with(&assistant("hermes", "private"))
        .escadre()
        .arg("validate")
        .assert()
        .code(1)
        .stdout("")
        .stderr(format!(
            "{}  ✕ assistant: assistant is private, but hermes can't enforce dm_only on slack channels  escadre.yaml:24:15\n{}{}  ✕ assistant: assistant is private, but hermes can't enforce dm_only on telegram channels  escadre.yaml:24:29\n{}",
            experimental("assistant-dm", 15),
            move_it("slack"),
            experimental("assistant-tg", 29),
            move_it("telegram"),
        ));
}

#[test]
fn gives_a_shared_agent_m4s_channel_checks_back() {
    project_with(&assistant("hermes", "shared"))
        .escadre()
        .arg("validate")
        .assert()
        .code(1)
        .stdout("")
        .stderr(concat!(
            "  ✕ assistant: hermes can't limit a channel to direct messages  escadre.yaml:11:5\n",
            "    → remove dm_only from channels.assistant-dm, or move assistant to a provider that can\n",
            "  ✕ assistant: hermes can't limit a channel to direct messages  escadre.yaml:16:5\n",
            "    → remove dm_only from channels.assistant-tg, or move assistant to a provider that can\n",
            "  ! assistant: hermes support for channels through one gateway per profile is experimental  escadre.yaml:24:15\n",
            "    → test it after apply, or remove assistant-dm from listens\n",
            "  ! assistant: hermes support for channels through one gateway per profile is experimental  escadre.yaml:24:29\n",
            "    → test it after apply, or remove assistant-tg from listens\n",
        ));
}
