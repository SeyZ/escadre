# Documentation

Escadre turns `escadre.yaml` into native agent configuration. You define roles, skills, MCP tools, and permissions. Escadre previews the changes, applies them, and records what it manages.

```bash
npm install --global escadre
escadre init
```

Requires Node.js 22 or newer on macOS or Linux. Install your agent tool separately. Escadre configures agents; your tools run them.

## Start here

| You want to… | Read |
| --- | --- |
| Install or update the CLI | [Installation](installation.md) |
| Configure your first agent | [Getting started](getting-started.md) |
| Manage agents you already have | [Importing agents](importing.md) |
| Find a working configuration | [Examples](../examples/README.md) |
| Fix a failed command | [Troubleshooting](troubleshooting.md) |

## Configure and deploy

| Guide | What it covers |
| --- | --- |
| [Configuration](configuration.md) | Every `escadre.yaml` field, paths, skills, tools, and rights |
| [Supported providers](supported-providers.md) | Provider names, setup steps, and enforcement limits |
| [Switching providers](switching-providers.md) | Move an agent and resolve permission differences |
| [Deploying to machines](machines.md) | SSH hosts and provider accounts |
| [Channels](channels.md) | Slack, Telegram, tokens, and gateway handovers |
| [Teams](teams.md) | Ownership, private agents, shared state, and PR reviews |

## Reference

- [CLI](cli.md): commands, flags, JSON output, and exit codes.
- [State](state.md): local and shared state, migration, recovery, and locks.
- [How it works](how-it-works.md): planning, managed resources, deletion, and filesystem links.
- [Writing a provider](providers.md): the Rust provider contract and executable plugin protocol.

## Work on Escadre

See [Contributing](../CONTRIBUTING.md) to build and test the CLI, [Releasing](releasing.md) to publish packages, and [Security](../SECURITY.md) to report vulnerabilities.
