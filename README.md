<div align="center">
  <a href="https://github.com/escadre/escadre">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset=".github/assets/logo-dark.svg">
      <img alt="Escadre logo" src=".github/assets/logo-light.svg" height="128">
    </picture>
  </a>
  <h1>Escadre</h1>

<a href="docs/supported-providers.md"><img alt="11 providers" src="https://img.shields.io/badge/providers-11-000000.svg?style=for-the-badge&labelColor=000000"></a>
<a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-000000.svg?style=for-the-badge&labelColor=000000"></a>
<a href="CONTRIBUTING.md"><img alt="Built with Rust 1.88 or newer" src="https://img.shields.io/badge/rust-1.88%2B-000000.svg?style=for-the-badge&logo=rust&labelColor=000000"></a>
<a href="docs/README.md"><img alt="Status: early development" src="https://img.shields.io/badge/status-early%20development-000000.svg?style=for-the-badge&labelColor=000000"></a>

</div>

Escadre is infrastructure as code for AI agents.

Every agent tool has its own config: `.claude/settings.json`, `config.toml`, `openclaw.json`. Add a few agents and a few machines, and you're copying permissions by hand. Nobody reviews them. Nobody knows what drifted.

Define your agents once in `escadre.yaml`. `escadre plan` shows every change. `escadre apply` ships it.

- **Review permissions like code.** Every change goes through a pull request.
- **Switch tools in one line.** Claude Code today, Codex tomorrow.
- **Nothing dropped silently.** If a tool can't enforce a rule, the plan fails.
- **Nothing to host.** A CLI and a state file. It deploys over the `ssh` you already use.

<p align="center">
  <img alt="escadre applies a Claude Code agent, stops its move to Codex because Codex can't ask before shell, then moves it once shell is denied" src=".github/assets/demo.gif" width="800">
</p>

## Getting Started

> [!NOTE]
> Escadre is in early development and isn't published yet. To try the commands below, build it from source (see [Running Your Build](CONTRIBUTING.md#running-your-build)) and run `escadre` in place of `npx escadre`.

```bash
npx escadre init
```

`init` finds the agent tools on your machine and writes a starter `escadre.yaml` with an agent for each:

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

Already have agents? `npx escadre import` brings them under management. The [Getting Started guide](docs/getting-started.md) walks through both.

## Providers

| Available | Experimental |
|---|---|
| Claude Code, Codex, OpenClaw, Hermes Agent, Claude Managed Agents | Gemini CLI, Cursor, OpenCode, Pi, Kimi Code, Grok Build |

Official providers ship inside the `escadre` binary, and anyone can publish one as a plugin. See [Supported Providers](docs/supported-providers.md) for what each one enforces, and the [provider guide](docs/providers.md) to write your own.

## Documentation

- [Getting Started](docs/getting-started.md): your first agent, and importing the ones you have
- [Switching Providers](docs/switching-providers.md): move an agent to another tool
- [Deploying to Machines](docs/machines.md): SSH hosts and provider accounts
- [Channels](docs/channels.md): Slack and Telegram bots, and secrets
- [Teams](docs/teams.md): owners, shared state in git, and pull requests
- [CLI](docs/cli.md), [State](docs/state.md) and [How It Works](docs/how-it-works.md)

Complete configurations live in [`examples/`](examples). Start one with `npx escadre init --example basic`.

## Contributing

Escadre is early, and design feedback is the most useful contribution right now. Open an issue, especially if you know a provider's internals well.

[CONTRIBUTING.md](CONTRIBUTING.md) explains how to build and test Escadre and what a good pull request contains. To add a provider, start with the [provider guide](docs/providers.md).

## Security

If you find a security vulnerability in Escadre, **_report it privately and don't open a public issue_**. [SECURITY.md](SECURITY.md) explains how.

## License

Escadre is released under the [MIT License](LICENSE).
