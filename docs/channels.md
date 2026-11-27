# Channels

Declare where work comes from once, then attach it to an agent. A channel is one bot, and only one agent can listen to it, so a message never gets two answers.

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

Add `channel`, `chats` or `users` to narrow where the agent answers and who it answers. If a provider can't enforce one of them, `plan` fails and tells you.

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

Add `.env` to your `.gitignore`. `plan` works without them, so reviews don't need your production tokens; `apply` needs them. Values never reach your repo, Escadre's state or its output, and errors name the variable or the `.env` line, never the value. When a provider keeps tokens in plaintext on the machine, `plan` tells you.

## Switching With Channels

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
