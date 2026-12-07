<div align="center">
  <a href="https://github.com/SeyZ/escadre">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset=".github/assets/logo-dark.svg">
      <img alt="Escadre logo" src=".github/assets/logo-light.svg" height="128">
    </picture>
  </a>
  <h1>Escadre</h1>
</div>

Escadre is infrastructure as code for AI agents.

Define roles, skills, MCP tools, and permissions in `escadre.yaml`. Escadre plans the changes and writes each provider's native configuration.

[Documentation](docs/README.md) · [Quick start](#quick-start) · [Providers](#providers) · [Examples](examples/README.md)

## Quick start

Install on macOS or Linux with Node.js 22 or newer:

```bash
npm install --global escadre
```

npm selects the prebuilt binary for your platform. No Rust toolchain or install scripts are required.

Install your agent tool separately, then create your configuration:

```bash
mkdir my-agents
cd my-agents
escadre init
```

To run without a global install, use `npx escadre@latest init`. See [Installation](docs/installation.md) for standalone binaries, pinned versions, and updates.

`init` detects installed agent tools and writes `escadre.yaml` and `roles/assistant.md`, without overwriting existing files. If no tool is ready, it writes a Claude Code starter with setup instructions.

A Claude Code agent in `escadre.yaml`:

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

Edit the role file, then preview and apply:

```bash
escadre plan
escadre apply
```

For this agent, Escadre writes the role to `agents/assistant/CLAUDE.md` and permissions to `agents/assistant/.claude/settings.json`. Start Claude Code in that workspace.

Escadre configures agents; providers run them and enforce their permissions. Local state lives in `.escadre/state.json`. Keep `.escadre/` out of git, or configure [shared state](docs/teams.md#shared-state).

## Review changes before applying

`plan` shows changes to roles, tools, and permissions before `apply` writes them.

Unsupported rights stop the plan. Experimental behavior produces warnings.

Changing providers starts with one line:

```diff
 agents:
   assistant:
-    provider: claude-code
+    provider: codex
```

This change fails the plan for the starter above: Escadre's Codex provider cannot ask before running shell commands. Move `shell` to `allow` or `deny` to proceed.

<p align="center">
  <img alt="Escadre applies a Claude Code agent, rejects a move to Codex while shell requires approval, then completes the move after shell is denied" src=".github/assets/demo.gif" width="800">
</p>

See [Switching providers](docs/switching-providers.md).

## Bring existing agents under management

Preview the agents Escadre can import, then write the configuration:

```bash
escadre import
escadre import --yes
```

Import copies instructions and skills into your configuration directory and records existing agent files without changing them.

Removing an imported agent from `escadre.yaml` and applying deletes its managed files, including files that predate the import.

Check for changes made outside Escadre:

```bash
escadre status
escadre drift
```

See [Importing agents](docs/importing.md) and [State](docs/state.md).

## Target machines and provider accounts

An agent without `on` is configured locally. Add a target to configure it on SSH hosts or in a provider account.

| Target | How it works |
| --- | --- |
| Local workspace | Writes native configuration on your machine. |
| SSH hosts | Writes agent files using your existing `ssh`, keys, and SSH config. |
| Provider account | Creates and updates managed agents through the provider's API. |

Escadre needs no server or daemon. SSH hosts need the agent tool and a POSIX login shell; Escadre does not install the tool or start its processes.

See [Deploying to machines](docs/machines.md). For Slack and Telegram agents, see [Channels](docs/channels.md).

## Plan in pull requests

Keep roles, skills, and `escadre.yaml` in git. Use the `git` state backend to share state through a dedicated git ref, with a lock around each apply.

```bash
escadre plan --offline --json
```

This compares your configuration with recorded state without contacting agent hosts or provider accounts. It does not check live drift.

The [GitHub Actions example](examples/github-actions) posts plans on pull requests and applies merges to `main` from a protected environment. See [Teams](docs/teams.md) for ownership, shared state, and setup requirements.

## Providers

All 11 built-in providers ship in the Escadre binary.

| Available | Experimental |
|---|---|
| Claude Code, Codex, OpenClaw, Hermes Agent, Claude Managed Agents | Gemini CLI, Cursor, OpenCode, Pi, Kimi Code, Grok Build |

Capabilities vary by provider, including those marked available. See [Supported providers](docs/supported-providers.md) for permission mappings, experimental features, and setup requirements.

To add a provider without rebuilding Escadre, put an `escadre-provider-<name>` executable on your `PATH` and reference it as `provider: <name>`. See [Writing a provider](docs/providers.md).

## Documentation

Browse the [documentation](docs/README.md), or go straight to a task:

- [Getting started](docs/getting-started.md): configure and run your first agent.
- [Configuration](docs/configuration.md): every YAML field, paths, skills, tools, and permissions.
- [CLI reference](docs/cli.md): commands, JSON output, and exit codes.
- [State](docs/state.md): shared state, migration, recovery, and locks.
- [Troubleshooting](docs/troubleshooting.md): setup failures, missing variables, and interrupted applies.
- [Examples](examples/README.md): complete configurations, including a code review agent and a GitHub Actions workflow.

Run `escadre doctor` to check your configuration, tools, hosts, and accounts. Each reported problem includes a suggested fix.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) to build, test, or add a provider. Open an issue to discuss configuration design or provider behavior.

## Security

Report vulnerabilities privately using [SECURITY.md](SECURITY.md).

## License

[MIT](LICENSE)
