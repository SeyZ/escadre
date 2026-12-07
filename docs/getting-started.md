# Getting Started

This guide takes you from nothing to a running agent, then brings the agents you already have under management.

Requires Node.js 22 or newer on macOS or Linux, plus the agent tool you want to configure. `npx` downloads the prebuilt binary for your platform. See [Installation](installation.md) for a global install or standalone binary.

```bash
npx escadre init
```

`init` finds the agent tools on your machine and writes a starter `escadre.yaml` with an agent for each, plus a role file. It asks no questions and never overwrites a file.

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

To start from an example instead, run `npx escadre init --example basic`.

## Bringing Existing Agents

Already have agents? `import` finds them and shows what it would add to `escadre.yaml`. Nothing changes until you pass `--yes`.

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

`import` never touches your agents' files. When a file says the same thing Escadre would write but formats it differently, `import` lists it, and your next `apply` rewrites it in Escadre's format. Tokens that OpenClaw, Hermes and Kimi Code keep in their files become variables, and `import` tells you which ones to set. Other tools' files must already read their tokens from variables: when one holds a token, `import` tells you how to move it. When an agent uses something Escadre can't express, `import` leaves it alone and tells you what to change, and that change never gives the agent more access.

Once an agent is imported, Escadre manages its files. Running `destroy`, or removing the agent from `escadre.yaml` and running `apply`, deletes them, including the ones that existed before you imported it.

`import` copies each agent's instructions and skills into `roles/` and `skills/`, so check both folders for tokens before you commit.

## Checking Your Agents

```
$ npx escadre status

  reviewer  claude-code  ok       on ci
  support   hermes       drifted  on ops

  2 agents: 1 ok, 1 drifted
```

`escadre doctor` checks your setup without changing anything: `escadre.yaml`, the state file, your variables, your SSH hosts, the tools on each machine and your provider accounts. Each problem comes with a fix.
