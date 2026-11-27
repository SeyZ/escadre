# Deploying to Machines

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

If a host is gone for good, remove its resources from `.escadre/state.json`, since Escadre can't reach it to delete them. With shared state, edit a copy and save it with `escadre state push` (see [State](state.md)).

Agents that run in a provider account use a target with an `api_key` instead of `hosts`.
