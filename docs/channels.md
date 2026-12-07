# Channels

A channel connects a Slack or Telegram bot to one agent. Escadre rejects configurations that attach the same channel to multiple agents.

Create the bot and its credentials separately. Escadre configures the connection; you run the gateway. The following fragment attaches both bots to an OpenClaw agent:

```yaml
channels:
  support:
    type: slack
    token: ${SLACK_BOT_TOKEN}
    app_token: ${SLACK_APP_TOKEN}
  alerts:
    type: telegram
    token: ${ALERTS_BOT_TOKEN}

agents:
  support:
    provider: openclaw
    workspace: ~/agents/support
    role: ./roles/support.md
    listens: [support, alerts]
```

| Field | Applies to | Restriction |
| --- | --- | --- |
| `channel` | Slack | One channel ID |
| `chats` | Telegram | Allowed chat IDs |
| `users` | Both | Allowed user IDs |
| `dm_only` | Both | Direct messages only |

OpenClaw supports channel and chat limits experimentally. Hermes requires `users` on every channel but cannot limit channels or chats. Neither supports `dm_only`; private channels are not available with built-in providers. Unsupported restrictions fail the plan. See [Supported providers](supported-providers.md) and [Private agents](teams.md#private-agents).

## Move a bot

When a bot moves to another agent, provider or machine, Escadre takes it off the old agent before it gives it to the new one. A running gateway doesn't notice, so stop the old one first, then confirm:

```bash
npx escadre apply --handover
```

## Secrets

Tokens are always variables. Escadre reads them from your environment, then from a `.env` file next to `escadre.yaml`:

```bash
SLACK_BOT_TOKEN=xoxb-...
SLACK_APP_TOKEN=xapp-...
```

Add `.env` to your `.gitignore`. `plan` works without the tokens; `apply` needs them. Escadre masks resolved values in output and does not store them in state.

Some providers write plaintext tokens into generated files. The plan tells you which ones. Keep those files out of git too. See [Variables and secrets](configuration.md#variables-and-secrets).

## Switching with channels

Channels move with the agent when it changes provider. Providers differ in what they can enforce (Hermes needs `users` on every channel, OpenClaw can't limit users yet), so `plan` tells you which line to change:

```diff
 channels:
   support:
     type: slack
     token: ${SLACK_BOT_TOKEN}
     app_token: ${SLACK_APP_TOKEN}
+    users: [U024BE7LH]
   alerts:
     type: telegram
     token: ${ALERTS_BOT_TOKEN}
+    users: [123456789]

 agents:
   support:
-    provider: openclaw
+    provider: hermes
```

```
$ npx escadre plan

  + support  hermes    create
      ~ listens  support  (handover from support on openclaw)
      ~ listens  alerts  (handover from support on openclaw)
  - support  openclaw  destroy (after create)

  1 to create, 1 to destroy
```

Stop the OpenClaw gateway, then run `npx escadre apply --handover`. Escadre sets up the new agent, moves its bots, then removes the old one.

[All documentation](README.md)
