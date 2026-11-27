# Escadre

Escadre is infrastructure as code for AI agents.

Define your agents in a single file and deploy them to Claude Code, Codex, OpenCode, OpenClaw, Hermes and more. Review every change before it ships. Move an agent to another provider by changing one line.

> [!NOTE]
> Escadre is in early development and isn't published yet. To try the commands below, build it from source (see [Running Your Build](CONTRIBUTING.md#running-your-build)) and run `escadre` in place of `npx escadre`.

## Getting Started

```bash
npx escadre init
```

`init` finds the agent tools on your machine and writes a starter `escadre.yaml` with an agent for each, plus a role file. It asks no questions and never overwrites a file.

```yaml
version: 1

agents:
  assistant:
    provider: claude-code
    workspace: ./agents/assistant
    role: ./roles/assistant.md
    rights:
      allow: [files.read]
      ask: [files.write, shell, web.fetch]
```

Preview the changes, then apply them:

```bash
npx escadre plan
npx escadre apply
```

To start from an example instead, run `npx escadre init --example basic`.

## Bringing Existing Agents

Already have agents? `import` finds them and shows what it would add to `escadre.yaml`. Nothing changes until you pass `--yes`.

```
$ npx escadre import

  + reviewer  claude-code  ~/agents/reviewer
      + allow  files.read
      + deny   shell
      + roles/reviewer.md

  1 to import
  Run escadre import --yes to bring it under management.
```

Some tools don't keep a list of their workspaces. Point `import` at them with `npx escadre import --provider opencode --path ~/agents/reviewer`.

`import` never touches your agents' files. When a file says the same thing Escadre would write but formats it differently, `import` lists it, and your next `apply` rewrites it in Escadre's format. Tokens that OpenClaw, Hermes and Kimi Code keep in their files become variables, and `import` tells you which ones to set. Other tools' files must already read their tokens from variables: when one holds a token, `import` tells you how to move it. When an agent uses something Escadre can't express, `import` leaves it alone and tells you what to change, and that change never gives the agent more access.

Once an agent is imported, Escadre manages its files. Running `destroy`, or removing the agent from `escadre.yaml` and running `apply`, deletes them, including the ones that existed before you imported it.

`import` copies each agent's instructions and skills into `roles/` and `skills/`, so check both folders for tokens before you commit.

## Switching Providers

```diff
 agents:
   reviewer:
-    provider: claude-code
+    provider: codex
```

```
$ npx escadre plan

  + reviewer  codex        create
  - reviewer  claude-code  destroy (after create)

  1 to create, 1 to destroy
```

Tools that read the same `AGENTS.md` share it, so switching between them keeps that file and rewrites only what differs.

Role, skills, tools, rights and channels move with the agent. If a provider can't do something your file asks for, the plan fails and tells you what to change. Nothing is dropped silently.

```
$ npx escadre plan
  ✕ support: openclaw has no spend limits Escadre can set, but budget is set  escadre.yaml:16:5
    → remove budget, or move support to a provider that supports it
```

Codex runs shell commands inside its sandbox without asking first. If your Codex agent lists `shell` under `ask`, the plan says that right doesn't translate:

```
$ npx escadre plan
  ✕ reviewer: codex can't ask before shell  escadre.yaml:17:7
    → move shell to allow or deny
```

Escadre adds a trust entry for the agent's folder to `~/.codex/config.toml` and leaves the rest of that file as you wrote it.

## Deploying to Machines

```yaml
targets:
  ci:
    hosts: [ci-1.internal, deploy@ci-2.internal:2222]
    user: deploy
    port: 22
    identity: ~/.ssh/ci

agents:
  reviewer:
    provider: claude-code
    on: ci
    workspace: ~/agents/reviewer
    role: ./roles/reviewer.md
```

```
$ npx escadre plan

  + reviewer  claude-code  create  on ci

  1 to create
```

`on: ci` deploys the agent to every host in `ci`. `user` and `port` apply to hosts that don't set their own, `identity` picks a private key on your machine, and `~/` in the workspace is the home directory on each host. Agents without `on` stay on this machine.

Escadre connects with the `ssh` you already use, so your keys and `~/.ssh/config` apply. Nothing gets installed on the host: Escadre writes the agent's files and nothing else. Hosts need a POSIX shell as the login shell (sh, bash, zsh, dash; fish and csh are not supported). Escadre replaces each managed file when it writes it, so permissions you set on a managed file by hand are reset.

If a host is gone for good, remove its resources from `.escadre/state.json`, since Escadre can't reach it to delete them. With shared state, edit a copy and save it with `escadre state push` (see [State](#state)).

Agents that run in a provider account use a target with an `api_key` instead of `hosts`.

## Channels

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

### Secrets

Tokens are always variables. Escadre reads them from your environment, then from a `.env` file next to `escadre.yaml`:

```bash
SLACK_BOT_TOKEN=xoxb-...
SLACK_APP_TOKEN=xapp-...
```

Add `.env` to your `.gitignore`. `plan` works without them, so reviews don't need your production tokens; `apply` needs them. Values never reach your repo, Escadre's state or its output, and errors name the variable or the `.env` line, never the value. When a provider keeps tokens in plaintext on the machine, `plan` tells you.

### Switching With Channels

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

## Teams

Give every agent an owner. Its audience is `shared` by default, for a team, or `private`, for its owner alone.

```yaml
agents:
  support:
    provider: openclaw
    owner: "@acme/support"
    workspace: ~/agents/support
    role: ./roles/support.md
    listens: [support]
  reviewer:
    provider: claude-code
    owner: "@alice"
    audience: private
    workspace: ~/agents/reviewer
    role: ./roles/reviewer.md
```

An owner is an email address, a `@handle` or a `@org/team`. Quote handles, since YAML reserves `@`.

`plan` shows who owns each agent, so every review starts there:

```
$ npx escadre plan

  + support   openclaw     create  owned by @acme/support
      + listens  support
  + reviewer  claude-code  create  owned by @alice  (private)

  2 to create
```

A private agent answers only its owner, in direct messages. Each of its channels needs `dm_only: true` and `users` set to the owner's ID, which you declare once:

```yaml
people:
  "@alice":
    slack: U024BE7LH
```

Its provider has to enforce both. If it can't, `plan` fails and names what's missing. When a private agent is ready for the whole team, change `audience` to `shared` in a pull request.

To require an owner on every agent, run `escadre validate --strict` in CI.

### Shared State

On your own, state lives in `.escadre/state.json`. On a team, keep it in your git repository, so everyone works from the same state:

```yaml
state:
  backend: git
```

Escadre keeps it on `refs/escadre/state` in `origin`, away from your branches, and holds a lock on `refs/escadre/lock` while `apply` or `destroy` runs, so two applies never overlap. Every save records the commit it came from, and `apply` refuses a state saved from a commit your checkout doesn't have, so apply from `main`. Its history is a git log:

```bash
git fetch origin refs/escadre/state && git log -p FETCH_HEAD
```

If a run was interrupted, the next one tells you which lock it left:

```bash
npx escadre state unlock 3f9a1c07b2de
```

Only remove a lock once you know its run has stopped: a run that is still going can save after its lock is gone.

Shared state needs git 2.38 or newer. `apply` and `destroy` also need a full clone, checked out on a branch, with every file `escadre.yaml` reads committed. Avoid partial clones (`--filter`): on git older than 2.44, reading the state in one can fetch missing objects. Role files and skills can be links, followed once: a link to another link is refused, so point each one straight at the file. To keep the state somewhere other than `origin`, set `remote` to another remote name, a URL, or a path outside your checkout written in full, without `~`.

Anyone who can push to the repository can rewrite the state, and the next apply acts on it, so protect it like your main branch. Branch rules don't cover `refs/escadre/`; with `prefix: refs/heads/escadre`, the state and its lock become branches your rulesets apply to. A ruleset that restricts updates or deletions there must still let the apply job update `escadre/state` and create and delete `escadre/lock`, or every apply fails.

### Pull Requests

```bash
npx escadre plan --offline
```

compares `escadre.yaml` with the recorded state without reaching any host or account, so a pull request can be planned with no secrets. [`examples/github-actions`](examples/github-actions) runs it on every pull request, posts the result as a comment, and applies every merge to `main` in a protected environment that holds your secrets. Its CODEOWNERS file asks each agent's owner to review that agent's role. Print those lines for your agents with:

```bash
npx escadre owners
```

## Checking Your Agents

```
$ npx escadre status

  reviewer  claude-code  ok       on ci
  support   hermes       drifted  on ops

  2 agents: 1 ok, 1 drifted
```

`escadre doctor` checks your setup without changing anything: `escadre.yaml`, the state file, your variables, your SSH hosts, the tools on each machine and your provider accounts. Each problem comes with a fix.

## Providers

| Provider | Package | Status |
|---|---|---|
| Claude Code | `@escadre/claude-code` | Available |
| Codex | `@escadre/codex` | Available |
| OpenClaw | `@escadre/openclaw` | Available |
| Hermes Agent | `@escadre/hermes` | Available |
| Claude Managed Agents | `@escadre/claude-managed-agents` | Available |
| Gemini CLI | `@escadre/gemini-cli` | Experimental |
| Cursor | `@escadre/cursor` | Experimental |
| OpenCode | `@escadre/opencode` | Experimental |
| Pi | `@escadre/pi` | Experimental |
| Kimi Code | `@escadre/kimi` | Experimental |
| Grok Build | `@escadre/grok-build` | Experimental |

Grok Bot isn't supported: it has no configuration you can write. Grok Build, xAI's coding CLI, is.

Experimental providers can't enforce every right yet. `plan` fails for each right a provider can't enforce, including the ones you leave out of `rights`, and tells you which levels work there. When something Escadre writes relies on behavior that isn't confirmed yet, `plan` warns you.

Some tools load an agent's settings only after you trust its workspace, the first time you run them there. Escadre never relies on that trust for an agent's rights: anything that would only hold once you trust the folder is an error in `plan`. Trust the folder anyway, or the tool skips the tools and skills Escadre wrote.

On Cursor, rights apply to the `agent` command, not the editor, and asking needs `"approvalMode": "allowlist"` in your Cursor CLI config. Escadre hasn't confirmed whether `agent` reads `.cursor/cli.json` in a folder you haven't trusted, so trust the workspace when `agent` asks. Escadre doesn't read the `AGENTS.md` files, rules, MCP servers or skills in the workspace's subfolders or the folders above it, any subagent folder, or the MCP tool allowlist of Cursor's Enterprise dashboard, so review those yourself.

On OpenCode, an agent that asks before or denies anything can't hand work to subagents, so they can't get around its rules. Escadre writes `opencode.json` in a format both OpenCode 1.1 and 2.2 read, and `plan` warns you when a model names a variant (`#high`), which only 2.x supports. Your tools' variables go into that file as `{env:NAME}`, which OpenCode replaces with each value as plain text before it reads the file, so a value holding a `"` can break it. Escadre can't read the organization defaults OpenCode may fetch from a remote `.well-known/opencode`, so review those yourself. When `doctor`, `init` or `import` looks for OpenCode, it runs `opencode --version`, which may update OpenCode's cache.

On Pi, the `.pi` settings, tools and skills Escadre writes load only after you trust the workspace, so run `pi` there once after the first `apply` and trust it. In a tool's `env` and `headers`, `plan` accepts a variable only as the whole value (`${NAME}`), or after `Bearer` in a header, and refuses any other `$` there and any value starting with `!`, which Pi runs as a command. `plan` also checks what Pi loads from outside the workspace, such as your `~/.pi/agent` settings, MCP servers, extensions and instructions, and the instructions in the folders above it. It warns you about them and never changes them, and when your settings never trust projects, turn off Pi's MCP support, or define their own server for a tool the agent restricts, `plan` stops with an error.

On Kimi Code, start each agent in its workspace with the `kimi --agent-file` command `apply` prints: plain `kimi` doesn't load the agent's rights. Escadre writes your tools' values into `.kimi-code/mcp.json` with mode 600 and lists that file in `.kimi-code/.gitignore`, and `plan` reminds you that the agent can read it. Variables work only in a tool's `env` and `headers`, and `plan` refuses a `$` there that doesn't start a `${NAME}`. Allowed MCP tools are matched by their names exactly as `escadre.yaml` writes them, so if Kimi Code renames a tool whose name holds characters other than letters and digits, it stays off, and `plan` warns you about those names. `plan` also refuses to deny a single tool whose full name runs past 64 characters while you allow its server as a whole, since Kimi Code may shorten that name.

On Grok Build, the `AGENTS.md`, skills and MCP servers Escadre writes load only once you trust the workspace, so trust it when `grok` asks, or start it with `grok --trust`. Grok Build expands `$NAME` as well as `${NAME}` in your tools' values, so `plan` refuses a `$` that doesn't start a `${NAME}`. It runs web searches without asking, so list `web.search` in `allow`. `plan` also fails when your own Grok Build settings, `GROK_CONFIG` or `GROK_CONFIG_PATH` could let the agent act without asking where it should ask, including on the rights you leave out of `rights`, which rely on Grok Build asking by default. It warns you about managed settings that can override what Escadre writes, and when a macOS managed preferences file for Grok Build exists, since Escadre can't read what it sets.

OpenClaw agents live in your existing `openclaw.json`. Escadre adds each agent's entry, its channel accounts and their bindings, keeps the rest of the file (rewritten as plain JSON, as OpenClaw does), and tells you when to restart the gateway. Agents that listen to channels need every channel routed through a binding:

```json
{ "agents": { "ownership": "explicit" } }
```

Channels you set up yourself in that file then need a binding too, or they stop reaching your agents. When Escadre removes its last agent entry, account or binding, it also removes the list or object it leaves empty, even one you added yourself.

Each Hermes agent gets its own profile, named after the agent, in `~/.hermes/profiles` (or `$HERMES_HOME/profiles`). Escadre writes the agent's `SOUL.md` and skills there, plus its own blocks of `config.yaml` and `.env`, every file with mode 600, and leaves the rest of the profile to you and Hermes. Hermes answers channels through a gateway that you run, one per agent, with whatever keeps your services up:

```bash
hermes -p support gateway
```

`apply` tells you when to start, restart or stop it; Escadre never runs `hermes` itself. Parts of Hermes support are experimental, channels included, and `plan` warns about each one. Put your model API key in the profile's `.env` (`~/.hermes/profiles/support/.env`), outside Escadre's blocks. Tool tokens are written into the profile when you apply, so set them where you run Escadre.

Claude Managed Agents run in your Anthropic account, so there's no machine to target. Escadre creates and updates them through the API with the key in `ANTHROPIC_API_KEY`. `plan` works without it; `apply` needs it.

```yaml
tools:
  docs:
    url: https://mcp.example.com/mcp

agents:
  researcher:
    provider: claude-managed-agents
    model: claude-opus-5-5
    role: ./roles/researcher.md
    tools: [docs]
```

To manage another account, give it a target, then add `on: prod` to the agent:

```yaml
targets:
  prod:
    api_key: ${PROD_ANTHROPIC_API_KEY}
```

Use a full model id, so the same `model` line works on Claude Code too. Rights you don't list ask before running (reads are allowed and web search is off), so moving an agent here never gives it more than it had. The agent keeps only each tool's url: put tool tokens in a vault and pass it when your app starts a session. `apply` prints the agent's id and version after each create or update, and removing an agent archives it. Sessions already running, sessions your app pins to an older version, and sessions started with overrides keep the configuration they started with.

Each skill becomes a custom skill in the agent's account, and Escadre deletes the ones the agent stops using. Skills and rights are experimental here, and `plan` warns when you use them. Escadre never starts a session and never creates an environment, a vault or a credential.

Escadre sends the key only in the `authorization` header, over HTTPS. Behind a proxy, set `HTTPS_PROXY` or `ALL_PROXY`: Escadre opens a tunnel through it, so the proxy sees the host name but never the key. It honors `NO_PROXY`, ignores `HTTP_PROXY` and refuses SOCKS proxies. It also ignores `ANTHROPIC_BASE_URL`, so a gateway you set up for Claude Code never sees the key. To reach the API at another URL, set `ESCADRE_ANTHROPIC_BASE_URL`: it takes `https://` URLs, and `http://` only on `127.0.0.1` or `[::1]`.

Official providers ship inside the `escadre` binary. You can name one by its package too, as in `provider: "@escadre/codex"` (keep the quotes, YAML reserves a leading `@`). Anyone can publish one: `provider: acme` runs `escadre-provider-acme` from your `PATH`. To write one, see the [provider guide](docs/providers.md).

## CLI

| Command | Description |
|---|---|
| `escadre init` | Create a starter `escadre.yaml` for the tools on this machine |
| `escadre validate` | Check your configuration |
| `escadre plan` | Preview changes |
| `escadre apply` | Apply changes |
| `escadre drift` | Show changes made outside Escadre |
| `escadre import` | Bring existing agents under management |
| `escadre status` | Show every agent and whether it matches `escadre.yaml` |
| `escadre doctor` | Check your setup and point at fixes |
| `escadre destroy` | Remove agents |
| `escadre owners` | Print CODEOWNERS lines for your agents |
| `escadre state` | Work on the state and its lock directly |

Add `--json` to any command to get one JSON document on stdout instead of text:

```bash
npx escadre plan --json
```

With `--json`, Escadre never prompts, so `apply` and `destroy` need `--yes`. Exit codes stay the same: 0 on success, 1 on an error, 2 when `drift` finds changes or `status` finds an agent drifted or missing.

## How It Works

Escadre is a CLI and a state file. There's no server to run and nothing to host. On a team, the state file lives in your git repository, next to your agents.

Each provider package knows how to read and write its tool's native configuration, over SSH or through an API. Your providers keep running your agents and enforcing their permissions. Escadre writes the configuration, shows you the diff, and tells you when something drifts.

### Workspaces and Links

Give each agent a folder of its own. A workspace that is your home folder, as `"~"`, `~/` or written out in full, stops `plan`, since the agent's settings would replace yours:

```
  ✕ reviewer: its workspace is your home folder, so Escadre would write your own settings as the agent's  escadre.yaml:6:5
    → use a folder under your home, such as ~/agents/reviewer
```

The workspace folder itself can be a link, but the folders inside it that hold the files Escadre manages can't. `plan` stops before anything is written:

```
  ✕ reviewer: .claude/settings.json goes through a link at .claude, so Escadre won't write there
    → replace the link with a folder
```

A managed file in the workspace that you replace with a link becomes a regular file again on the next `apply`, and the file the link pointed to is left alone. Outside the workspace, links are followed: when your tool's config in your home, such as `~/.codex/config.toml`, links into your dotfiles, Escadre writes the file the link points to, keeps its mode, and leaves the link in place.

Escadre records the folder each file really landed in. Before it removes a file, it checks that the file's folder still resolves there, so a link changed since can't point a removal at another folder:

```
  ✕ reviewer: CLAUDE.md now resolves to another folder than the one Escadre wrote to, so Escadre won't remove it
    → check the links on the way to CLAUDE.md, or remove it by hand
```

When a file Escadre would remove is already gone, `apply` and `destroy` say so instead of reporting a silent success:

```
  ! reviewer: CLAUDE.md isn't there anymore, so Escadre had nothing to remove
```

## State

Escadre records what it manages in `.escadre/state.json`, next to your `escadre.yaml`. The file holds hashes of what Escadre wrote, never a secret or anything derived from one. It also records paths on this machine, so keep `.escadre/` out of git:

```gitignore
.escadre/
```

With [shared state](#shared-state), the state lives in git instead. To change it by hand, fetch a copy, edit it, and save it back under the lock:

```bash
git fetch origin refs/escadre/state && git show FETCH_HEAD:state.json > state.json
npx escadre state push state.json
```

`state push` checks the file before it replaces the state, and asks first.

An agent in a provider account belongs to the state that created it: another checkout or a CI job can't manage it until you share that state, and without the key its `plan` can't see the account, so it shows the agent as new.

## Contributing

Escadre is early, and design feedback is the most useful contribution right now. Open an issue, especially if you know a provider's internals well.

[CONTRIBUTING.md](CONTRIBUTING.md) explains how to build and test Escadre and what a good pull request contains. To add a provider, start with the [provider guide](docs/providers.md). To report a vulnerability, follow [SECURITY.md](SECURITY.md) instead of opening an issue.

## License

Escadre is released under the [MIT License](LICENSE).
