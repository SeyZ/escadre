# Getting started

Configure an agent, review the files Escadre will write, then start it with your agent tool.

Requires Node.js 22 or newer on macOS or Linux. Install and authenticate your agent tool first. This guide uses Claude Code; see [Supported providers](supported-providers.md) for other tools and their limits.

## Create a configuration

```bash
mkdir my-agents
cd my-agents
npx escadre@latest init
```

`init` detects ready agent tools on your machine. It writes `escadre.yaml` and `roles/assistant.md`, without prompting or overwriting existing files. If none are ready, it writes a Claude Code starter and tells you to install Claude Code or change the provider.

With only Claude Code detected, the starter contains:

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

The role file contains your agent's instructions. Edit it before applying. Relative paths resolve from the directory containing `escadre.yaml`.

When several tools are ready, `init` creates one starter per provider, with names such as `claude-code-assistant`. Use the workspace path from your generated file in the commands below.

See [Configuration](configuration.md) to add skills, MCP tools, or a model.

## Preview and apply

```bash
npx escadre plan
npx escadre apply
```

`plan` reads the configuration and existing resources. It writes no agent configuration. `apply` computes the plan again, asks for confirmation, and writes the changes.

For this Claude Code agent, Escadre writes:

```text
my-agents/
  escadre.yaml                  # Desired agent configuration
  roles/assistant.md            # Instructions you edit
  agents/assistant/
    CLAUDE.md                   # Generated instructions
    .claude/settings.json       # Generated permissions
  .escadre/state.json           # Recorded managed resources
```

Add `.escadre/` to your `.gitignore`. Keep the role and `escadre.yaml` in git. Edit these source files, then run `plan` and `apply` again to update the agent.

## Start the agent

Start Claude Code in the generated workspace:

```bash
cd agents/assistant
claude
```

Escadre does not launch the agent or run a daemon. Other providers have different startup or workspace trust requirements; follow their [provider notes](supported-providers.md).

## Checking your agents

Run `status` from your configuration directory or any directory beneath it. For example, a configuration with two agents could report:

```
$ npx escadre status

  reviewer  claude-code  ok       on ci
  support   hermes       drifted  on ops

  2 agents: 1 ok, 1 drifted
```

`escadre doctor` checks `escadre.yaml`, state, variables, SSH hosts, installed tools, and provider accounts. Each problem comes with a fix. Tool detection can run version commands; for OpenCode, that can update its cache.

`status` compares the desired configuration, recorded state, and current resources. `drift` reports resources changed outside Escadre. See the [CLI reference](cli.md#inspect-and-remove-agents) for exit codes and removal commands.

## Bringing existing agents

Use [Importing agents](importing.md) to manage existing workspaces without rewriting their files during import.

To try a complete configuration in a new directory, run `npx escadre init --example basic`. See [Examples](../examples/README.md) for the bundled starter and CI template, or [Installation](installation.md) to install the CLI globally.

[All documentation](README.md)
