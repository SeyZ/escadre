# CLI

Run `escadre --version` to print the CLI version and `escadre <command> --help` for command-specific help. With no global installation, prefix commands with `npx`, as in `npx escadre plan`.

## Commands

| Command | Description |
| --- | --- |
| `escadre init` | Create a starter configuration |
| `escadre validate` | Check configuration and provider compatibility |
| `escadre plan` | Preview changes |
| `escadre apply` | Apply changes |
| `escadre drift` | Find changes made outside Escadre |
| `escadre import` | Adopt existing agents |
| `escadre status` | Compare agents with configuration and state |
| `escadre doctor` | Check tools, credentials, hosts, and accounts |
| `escadre destroy` | Remove all agents recorded in this state |
| `escadre owners` | Print CODEOWNERS lines |
| `escadre state push <file>` | Replace state under its lock |
| `escadre state unlock <id>` | Remove an interrupted run's lock |

## Global options

| Option | Behavior |
| --- | --- |
| `--config <path>` | Read this configuration file. By default, search the current directory and its parents for the nearest `escadre.yaml`. `init` instead writes `./escadre.yaml`. |
| `--yes`, `-y` | Skip confirmation. For `import`, write what the preview shows. |
| `--json` | Print one JSON document and never prompt. |
| `--help`, `-h` | Show help. |

Relative paths inside the config resolve from its directory, regardless of where you run the command.

```bash
escadre plan --config ./agents/escadre.yaml
```

## Create and validate

| Command | Option | Behavior |
| --- | --- | --- |
| `init` | `--example <name>` | Copy a bundled [example](../examples/README.md) instead of detecting installed tools. |
| `validate` | `--strict` | Require an `owner` on every agent. |

`init` does not overwrite files. `validate` checks the configuration, referenced files, and provider rules. Use `doctor` to check runtime prerequisites and connectivity.

## Plan and apply

```bash
escadre plan
escadre apply
```

`apply` computes a new plan and asks for confirmation. It does not consume a saved plan file.

| Command | Option | Behavior |
| --- | --- | --- |
| `plan` | `--offline` | Compare desired configuration with recorded state without contacting agent hosts or provider accounts. Shared state can still require a git fetch. This does not check live drift. |
| `apply` | `--handover` | Confirm that old gateways have stopped before moving channel bots. |
| `apply` | `--init-state` | Initialize missing shared state on the first apply. |
| `apply` | `--force-unlock <id>` | Remove the named interrupted run's lock, then continue. |

Use `--yes` for unattended applies. Stop old gateways before `--handover`; Escadre does not stop them for you. See [Channels](channels.md) and [State](state.md).

## Import

`import` previews by default. Add `--yes` to write the import.

| Argument or option | Behavior |
| --- | --- |
| `<name>…` | Import only these agents. Omit to consider all discovered agents. |
| `--provider <provider>` | Discover agents for one provider. |
| `--on <target>` | Read a declared target instead of the local machine. |
| `--path <dir>` | Inspect a workspace. Requires `--provider`. Repeat for multiple paths; the provider must support explicit paths. |
| `--as <name>` | Rename the single named agent being imported. |
| `--owner <owner>` | Set the imported agents' owner. Quote `@handles` in YAML. |
| `--init-state` | Initialize shared state when none exists. |
| `--force-unlock <id>` | Remove the named interrupted run's lock before writing. |

`--force-unlock` requires `--yes` because it changes state. See [Importing agents](importing.md) for previews, credentials, and ownership of existing files.

## Inspect and remove agents

`status` reports whether each agent matches its desired configuration, recorded state, and current resources. `drift` checks managed resources against what Escadre recorded. `doctor` reports setup problems with suggested fixes.

`destroy` removes all agents recorded in the selected state. It asks for confirmation unless you pass `--yes`. To remove one agent, delete its entry from `escadre.yaml`, review `plan`, then run `apply`.

`destroy` also accepts `--force-unlock <id>`. Deletion includes managed files that existed before import. See [State](state.md).

## Owners and state

```bash
escadre owners --add @acme/platform
```

`owners` prints CODEOWNERS lines; it does not edit `.github/CODEOWNERS`. Repeat `--add` to add multiple owners to every line.

`state push <file>` validates the replacement state and asks for confirmation. It accepts `--force-unlock <id>`. `state unlock <id>` removes only the lock with that ID. Copy the 12-character ID from the lock diagnostic; remove it only after confirming its run has stopped.

See [Teams](teams.md) for reviews and [State](state.md) for migration and recovery.

## JSON output

```bash
npx escadre plan --json
escadre apply --yes --json
```

After argument parsing succeeds, `--json` writes one document to stdout, including errors. It contains `version`, `command`, `ok`, and `diagnostics`, plus command-specific fields such as `changes`, `summary`, or `status`. See a [plan JSON example](../scripts/fixtures/plan.json).

JSON mode never prompts. Use `--yes` for `apply`, `destroy`, or `state push`; `import --json` remains a preview unless you add `--yes`. Invalid CLI arguments are reported as text on stderr.

## Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Command completed successfully. A plan can contain changes and still exit `0`. |
| `1` | Invalid arguments, configuration errors, failed operations, or missing required confirmation. |
| `2` | `drift` found changes, or `status` found a drifted or missing agent. |

Warnings alone do not make a command fail.

[All documentation](README.md)
