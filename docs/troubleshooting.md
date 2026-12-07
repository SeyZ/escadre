# Troubleshooting

Start in the directory containing your configuration:

```bash
escadre --version
escadre doctor
```

`doctor` checks configuration, state, variables, tools, hosts, and provider accounts. Follow the fix printed with each failed check.

## The CLI does not start

Check Node.js with `node --version`; the npm launcher requires Node.js 22 or newer. npm must install optional dependencies, including the binary for your platform:

```bash
npm install --global escadre@latest --include=optional
```

On Windows, install Node.js and Escadre inside WSL2. For registry mirrors and standalone binaries, see [Installation](installation.md#troubleshooting).

## Escadre cannot find the configuration

Escadre searches the current directory and its parents. Select another file explicitly:

```bash
escadre plan --config /path/to/agents/escadre.yaml
```

If you are starting a new project, run `escadre init` in an empty directory. It refuses to overwrite an existing config or role file.

## A provider rejects a right

Read the diagnostic's supported levels. A right accepted by one provider may fail on another. Codex, for example, cannot ask before shell commands: choose `allow` or `deny` deliberately.

Do not remove a right just to make the error disappear. Unlisted rights have provider-specific behavior. See [Rights](configuration.md#rights) and [Supported providers](supported-providers.md).

## A resource already exists

Escadre will not silently adopt an unmanaged resource it would overwrite. Use `escadre import` to preview adoption of an existing agent, or choose a separate workspace for a new agent.

See [Importing agents](importing.md). Back up existing configuration before adopting it; later removals include imported files.

## A variable is missing

Set the variable named in the error, not its literal value in `escadre.yaml`. Escadre reads values it needs from its environment, then `.env` beside the config.

For variables left in native configuration, set them in the environment that starts the agent tool or gateway. A `.env` beside `escadre.yaml` does not automatically populate that environment. See [Variables and secrets](configuration.md#variables-and-secrets).

## Apply succeeded, but the agent ignores a setting

Start the agent tool in the workspace declared in `escadre.yaml`. Some tools need you to trust that workspace before loading its skills or MCP servers. Kimi Code requires the `kimi --agent-file` command printed by `apply`.

OpenClaw and Hermes gateways may need a restart after configuration changes. Follow the action printed by `apply`; Escadre does not restart gateways. See [Supported providers](supported-providers.md).

## An apply was interrupted or a lock remains

Inspect the command output and state before retrying. An apply can leave completed changes in place; it is not a transaction across all resources.

Confirm that the old process or CI job has stopped. Then remove the exact lock named by the diagnostic:

```bash
escadre state unlock <lock-id>
escadre plan
escadre apply
```

For shared state, use an up-to-date branch in a full clone with configuration inputs committed. See [State](state.md) for initialization, migration, and recovery.

## A bot needs a handover

Stop the gateway serving the old agent, then run:

```bash
escadre apply --handover
```

This confirms the old gateway is stopped; it does not stop the gateway itself. Follow the new agent's startup or restart instructions after apply. See [Channels](channels.md).

## Report a bug

Include the CLI version, provider and agent-tool versions, OS, exact command, and a redacted configuration. Remove credentials from configuration and logs before posting. See [Contributing](../CONTRIBUTING.md#issues-and-pull-requests).

Report vulnerabilities privately through [Security](../SECURITY.md).

[All documentation](README.md)
