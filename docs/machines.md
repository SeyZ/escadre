# Deploying to machines

Use an SSH target to configure an agent on one or more hosts. Install and authenticate the agent tool on each host first, and check that your local `ssh` can connect.

Add this target and agent to `escadre.yaml`, and create the local role file:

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

Role files and skills are read locally and copied to the hosts. Relative source paths resolve from your configuration directory. See [Paths and source files](configuration.md#paths-and-source-files).

If a host is gone for good, remove its resource records from a copy of state and save it with `escadre state push`. Escadre cannot reach that host to delete its files. See [Editing state](state.md#edit-state).

## Provider accounts

An API target selects credentials for a provider account:

```yaml
targets:
  prod:
    api_key: ${PROD_ANTHROPIC_API_KEY}
```

Set `on: prod` on a compatible agent. API targets cannot have `hosts`, and SSH targets cannot have `api_key`. See the [Claude Managed Agents example](supported-providers.md#claude-managed-agents) for the agent definition.

[All documentation](README.md)
