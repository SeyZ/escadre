# Security Policy

## Reporting a Vulnerability

Report it privately through GitHub's private vulnerability reporting: on the repository's **Security** tab, choose **Report a vulnerability**. Please don't open a public issue, pull request or discussion for it.

Include:

- The `escadre --version` output, your OS, and the provider and tool version involved.
- What an attacker controls (an `escadre.yaml`, a role file, a pull request, the shared state, a host, a plugin) and what they gain.
- The smallest `escadre.yaml` and the commands that reproduce it, with every real token, key and password removed.
- Whether it has been disclosed anywhere else.

## What to Expect

These are goals, not guarantees:

- A first reply within 3 business days.
- An assessment, and a fix plan if it's confirmed, within 14 days.
- A fixed release before any public advisory. We agree on the disclosure date with you, and credit you in the advisory unless you'd rather not be named.

## Supported Versions

Escadre is below 1.0, so only the latest release gets security fixes. Upgrade before you report, and say so if the issue is new in that release. Until the first release, report against `main`.

## Scope

Escadre is a CLI and a state file. It writes your agents' configuration (the files a tool reads, over SSH when the agent runs on another machine, or API objects in a provider account) and records what it manages in a state file. It never runs your agents and hosts nothing. Secrets come from your environment or `.env`: the state never holds a secret value or anything derived from one, and no value reaches your repository or Escadre's output. A channel token has to reach the tool that serves the channel, so providers that run a gateway, such as OpenClaw and Hermes, write it into that tool's own configuration on the host, with permissions only its user can read.

In scope, for example:

- A config, role file or skill that makes Escadre write, read or remove a file outside what it manages.
- A secret value reaching the state, the plan, `--json` output or an error message.
- Shared state or a git repository that makes Escadre run code, or trust a checkout it shouldn't. Escadre never trusts a repository a pull request can write: its git runs skip local hooks, the filesystem monitor and any bare repository found in the checkout, and it refuses a checkout made with `--separate-git-dir` or a submodule checkout.

Out of scope:

- Vulnerabilities in the agent tools themselves. Report those to each tool's maintainers.
- Plugins. An `escadre-provider-<name>` on your `PATH` is code you chose to run, so trust it as such.
- Anyone who can push to your repository rewriting the shared state. That's how shared state works, and the next apply acts on it, so protect `refs/escadre/` like your main branch (see [Shared State](docs/teams.md#shared-state)).
