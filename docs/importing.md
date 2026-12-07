# Importing agents

`import` reads existing agent configuration and previews what it would add to `escadre.yaml`. Pass `--yes` to write the configuration, copy instructions and skills, and record the existing resources in state.

## Preview existing agents

Run this from the directory where you keep your configuration. If there is no `escadre.yaml`, import can create one.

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

Use `--provider` to restrict discovery, repeat `--path` for multiple workspaces, or select agents by name:

```bash
npx escadre import reviewer --provider claude-code
npx escadre import reviewer --provider claude-code --as code-review --owner "@acme/platform"
```

Use `--on <target>` to import from an SSH target or provider account already declared in `escadre.yaml`. See [Deploying to machines](machines.md) and the [import flags](cli.md#import).

## Write the import

Review the preview, then repeat the same command with `--yes`:

```bash
npx escadre import reviewer --provider claude-code --yes
npx escadre plan
```

`import` leaves existing agent files in place. It writes source files under `roles/` and `skills/` and records the resources it adopts. If a resource has equivalent content in a different format, import lists it and the next `apply` rewrites it in Escadre's format.

If an agent uses settings Escadre cannot represent, import skips that agent and explains what to change. It does not silently discard a restriction.

## Keep credentials out of git

Tokens stored by OpenClaw, Hermes, and Kimi Code become variable references. Import lists the variables you must set. Other tools must already reference their tokens through variables; import explains how to move literal tokens when it finds them.

Inspect the copied `roles/` and `skills/` files before committing. Instructions and skill content can contain credentials that configuration checks cannot identify.

See [Variables and secrets](configuration.md#variables-and-secrets) for when values are resolved and where each provider needs them.

## Understand what import adopts

Once imported, an agent's recorded resources are managed by Escadre. Running `destroy`, or removing the agent from `escadre.yaml` and running `apply`, deletes them, including files that existed before import.

Keep a backup of the original configuration before adopting it. See [State](state.md) to inspect or recover recorded resources, and [How it works](how-it-works.md) for shared files and removal behavior.

[All documentation](README.md)
