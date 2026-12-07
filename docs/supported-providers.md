# Supported providers

All 11 providers ship in the `escadre` binary. Install only `escadre`; the aliases below are configuration names, not separate npm packages. You can omit the `@escadre/` prefix, as in `provider: codex`.

| Provider | Provider alias | Status |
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

## Before you apply

Grok Bot isn't supported: it has no configuration you can write. Grok Build, xAI's coding CLI, is.

Experimental providers can't enforce every right yet. `plan` fails for each right a provider can't enforce, including the ones you leave out of `rights`, and tells you which levels work there. When something Escadre writes relies on behavior that isn't confirmed yet, `plan` warns you.

Some tools load an agent's settings only after you trust its workspace, the first time you run them there. Escadre never relies on that trust for an agent's rights: anything that would only hold once you trust the folder is an error in `plan`. Trust the folder anyway, or the tool skips the tools and skills Escadre wrote.

## Claude Code

Escadre writes `CLAUDE.md`, workspace permissions, MCP configuration, and skills. Start `claude` in the workspace after applying. See [Getting started](getting-started.md) for a complete setup.

## Codex

Escadre's Codex provider cannot ask before shell commands. Put `shell` in `allow` or `deny`. Escadre also adds a workspace trust entry to `~/.codex/config.toml`, preserving unrelated settings. See [Switching providers](switching-providers.md) for the plan and permission diagnostic.

## Gemini CLI

Escadre writes `GEMINI.md`, `.gemini/settings.json`, and workspace skills. It can allow or ask before file writes and deny MCP tools. It cannot enforce shell or web restrictions; unlisted shell and web rights produce warnings. Allowing file reads is also experimental.

## Cursor

On Cursor, rights apply to the `agent` command, not the editor, and asking needs `"approvalMode": "allowlist"` in your Cursor CLI config. Escadre hasn't confirmed whether `agent` reads `.cursor/cli.json` in a folder you haven't trusted, so trust the workspace when `agent` asks.

Escadre doesn't read the `AGENTS.md` files, rules, MCP servers or skills in the workspace's subfolders or the folders above it, any subagent folder, or the MCP tool allowlist of Cursor's Enterprise dashboard, so review those yourself.

## OpenCode

On OpenCode, an agent that asks before or denies anything can't hand work to subagents, so they can't get around its rules. Escadre writes `opencode.json` in a format both OpenCode 1.1 and 2.2 read, and `plan` warns you when a model names a variant (`#high`), which only 2.x supports.

Your tools' variables go into that file as `{env:NAME}`, which OpenCode replaces with each value as plain text before it reads the file, so a value holding a `"` can break it.

Escadre can't read the organization defaults OpenCode may fetch from a remote `.well-known/opencode`, so review those yourself. When `doctor`, `init` or `import` looks for OpenCode, it runs `opencode --version`, which may update OpenCode's cache.

## Pi

On Pi, the `.pi` settings, tools and skills Escadre writes load only after you trust the workspace, so run `pi` there once after the first `apply` and trust it.

In a tool's `env` and `headers`, `plan` accepts a variable only as the whole value (`${NAME}`), or after `Bearer` in a header, and refuses any other `$` there and any value starting with `!`, which Pi runs as a command.

`plan` also checks what Pi loads from outside the workspace, such as your `~/.pi/agent` settings, MCP servers, extensions and instructions, and the instructions in the folders above it. It warns you about them and never changes them, and when your settings never trust projects, turn off Pi's MCP support, or define their own server for a tool the agent restricts, `plan` stops with an error.

## Kimi Code

On Kimi Code, start each agent in its workspace with the `kimi --agent-file` command `apply` prints: plain `kimi` doesn't load the agent's rights. Escadre writes your tools' values into `.kimi-code/mcp.json` with mode 600 and lists that file in `.kimi-code/.gitignore`, and `plan` reminds you that the agent can read it.

Variables work only in a tool's `env` and `headers`, and `plan` refuses a `$` there that doesn't start a `${NAME}`.

Allowed MCP tools are matched by their names exactly as `escadre.yaml` writes them, so if Kimi Code renames a tool whose name holds characters other than letters and digits, it stays off, and `plan` warns you about those names. `plan` also refuses to deny a single tool whose full name runs past 64 characters while you allow its server as a whole, since Kimi Code may shorten that name.

## Grok Build

On Grok Build, the `AGENTS.md`, skills and MCP servers Escadre writes load only once you trust the workspace, so trust it when `grok` asks, or start it with `grok --trust`.

Grok Build expands `$NAME` as well as `${NAME}` in your tools' values, so `plan` refuses a `$` that doesn't start a `${NAME}`. It runs web searches without asking, so list `web.search` in `allow`.

`plan` also fails when your own Grok Build settings, `GROK_CONFIG` or `GROK_CONFIG_PATH` could let the agent act without asking where it should ask, including on the rights you leave out of `rights`, which rely on Grok Build asking by default. It warns you about managed settings that can override what Escadre writes, and when a macOS managed preferences file for Grok Build exists, since Escadre can't read what it sets.

## OpenClaw

OpenClaw agents live in your existing `openclaw.json`. Escadre adds each agent's entry, its channel accounts and their bindings, keeps the rest of the file (rewritten as plain JSON, as OpenClaw does), and tells you when to restart the gateway. Agents that listen to channels need every channel routed through a binding:

```json
{ "agents": { "ownership": "explicit" } }
```

Channels you set up yourself in that file then need a binding too, or they stop reaching your agents. When Escadre removes its last agent entry, account or binding, it also removes the list or object it leaves empty, even one you added yourself.

## Hermes Agent

Each Hermes agent gets its own profile, named after the agent, in `~/.hermes/profiles` (or `$HERMES_HOME/profiles`). Escadre writes the agent's `SOUL.md` and skills there, plus its own blocks of `config.yaml` and `.env`, every file with mode 600, and leaves the rest of the profile to you and Hermes. Hermes answers channels through a gateway that you run, one per agent, with whatever keeps your services up:

```bash
hermes -p support gateway
```

`apply` tells you when to start, restart or stop it; Escadre never runs `hermes` itself. Parts of Hermes support are experimental, channels included, and `plan` warns about each one.

Put your model API key in the profile's `.env` (`~/.hermes/profiles/support/.env`), outside Escadre's blocks. Tool tokens are written into the profile when you apply, so set them where you run Escadre.

## Claude Managed Agents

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

Replace the example MCP URL with your server and choose a full model ID available to your account. Unlisted rights ask before running, except file reads are allowed and web search is off. Review these defaults when switching providers. The agent keeps only each tool's url: put tool tokens in a vault and pass it when your app starts a session.

`apply` prints the agent's id and version after each create or update, and removing an agent archives it. Sessions already running, sessions your app pins to an older version, and sessions started with overrides keep the configuration they started with.

Each skill becomes a custom skill in the agent's account, and Escadre deletes the ones the agent stops using. Skills and rights are experimental here, and `plan` warns when you use them. Escadre never starts a session and never creates an environment, a vault or a credential.

Escadre sends the key only in the `authorization` header, over HTTPS. Behind a proxy, set `HTTPS_PROXY` or `ALL_PROXY`: Escadre opens a tunnel through it, so the proxy sees the host name but never the key. It honors `NO_PROXY`, ignores `HTTP_PROXY` and refuses SOCKS proxies.

It also ignores `ANTHROPIC_BASE_URL`, so a gateway you set up for Claude Code never sees the key. To reach the API at another URL, set `ESCADRE_ANTHROPIC_BASE_URL`: it takes `https://` URLs, and `http://` only on `127.0.0.1` or `[::1]`.

## Provider plugins

Quoted aliases such as `provider: "@escadre/codex"` select built-in providers. Keep the quotes because YAML reserves a leading `@`.

To add an external provider, put an executable on your `PATH`: `provider: acme` runs `escadre-provider-acme`. See [Writing a provider](providers.md).

[All documentation](README.md)
