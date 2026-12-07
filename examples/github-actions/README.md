# Escadre in GitHub Actions

Plan every pull request. Apply every merge to `main`.

Copy this directory, including `.github/`, to the root of the repository that holds your agents. This template is not bundled with `escadre init --example`.

Replace the example SSH hosts and owners in `escadre.yaml` and `.github/CODEOWNERS`. Install and authenticate the agent tools on those hosts. Edit the role files and remove any agents you do not need before enabling the workflow.

Set `ESCADRE_VERSION` at the top of the workflow to the release you want to run. The workflow installs that exact npm version, including its prebuilt binary.

## Secrets

Create an environment named `production` in your repository's settings, limit its deployment branches to `main`, and add these to it, not to the repository:

| Name | Kind | Value |
|---|---|---|
| `ESCADRE_SSH_KEY` | secret | The private key Escadre uses to reach your hosts |
| `ESCADRE_KNOWN_HOSTS` | variable | Your hosts' lines from `~/.ssh/known_hosts` |
| `ANTHROPIC_API_KEY` | secret | The key of the account `researcher` lives in |
| `SLACK_BOT_TOKEN`, `SLACK_APP_TOKEN` | secrets | The `support` channel's tokens |

Only jobs running on `main` can use that environment, so a branch that edits the workflow can't read them. Pull requests need none of them: they're planned offline, from `escadre.yaml` and the state recorded in this repository.

Then protect `main`: require the `plan` check, and require a review from code owners.

## What happens

- Every pull request runs `escadre plan --offline` and posts the result as a comment, with each agent's owner. Pull requests from forks and from Dependabot get the same plan in the job log, without the comment.
- CODEOWNERS asks the platform team to review `escadre.yaml`, and each agent's owner to review its role. An approval from anyone listed on a line counts.
- Each merge runs `escadre apply --yes` on `main`. Merges and manual runs wait in one queue, and a newer waiting run replaces an older one.
- The state and its lock live on `refs/escadre/` in this repository. Apply refuses a state saved from a commit `main` doesn't have, so apply from `main`.

## Protect the state

Anyone who can push to this repository can rewrite `refs/escadre/state`, and the next apply on `main` acts on it: it reaches every host the state records and uses the key it names, with no pull request to review. Branch protection only covers branches, so treat push access to this repository as access to your hosts, and protect the state like `main`. To bring it under your branch rulesets, set the state's prefix to a branch:

```yaml
state:
  backend: git
  prefix: refs/heads/escadre
```

The state and its lock then show up as the branches `escadre/state` and `escadre/lock`. A ruleset that restricts updates or deletions there must still let the apply job update `escadre/state` and create and delete `escadre/lock`, or every apply fails.

The state lives in `origin` by default. To keep it in another repository, set `remote` to a remote name, a URL or a path outside this checkout, written in full: Escadre refuses a path inside the checkout, and one that starts with `~`.

## The first apply

Run this workflow from the Actions tab, on `main`, with **First apply with shared state** checked. If you already ran Escadre with a local state, run `escadre state push .escadre/state.json` from an up-to-date `main` instead.

OpenClaw on `agents-1.internal` needs `"agents": { "ownership": "explicit" }` in its `openclaw.json` before the first apply that reaches it.

## When an apply stops

- **A bot moves** to another agent, provider or machine: stop the old gateway, then run the workflow by hand with **I stopped the old gateways** checked.
- **A lock is left** by a cancelled or timed-out run: run the workflow by hand with the lock id from the error in **Remove the lock an interrupted run left**, or run `escadre state unlock <id>` from your checkout. Only do this once you know that run has stopped: a run that is still going can save after you remove its lock.
- **A host or remote stops answering**: git and ssh never prompt in CI, and the job's `timeout-minutes` stops the run. It leaves its lock, so remove it as above.
- **A gateway needs a restart**: Escadre never restarts gateways. When an apply changes `support`, its log tells you to restart the OpenClaw gateway on `agents-1.internal`.

When you add an agent, run `escadre owners --add @acme/platform` and paste its output at the end of `.github/CODEOWNERS`. The `plan` check fails until you do. `escadre owners` leaves out a role or skill whose path goes through a link, and tells you why, since CODEOWNERS can't cover what a link points to.

## Runners

The apply job checks out `main` with its full history (`fetch-depth: 0`), since `apply` refuses a shallow clone and a detached `HEAD`. Keep both if you change the checkout. Pull requests are planned from GitHub's shallow, detached checkout, which is all a plan needs.

Shared state needs git 2.38 or newer, which GitHub's runners have. Use a full clone: on git older than 2.44, reading the state in a partial clone (`--filter`) can fetch missing objects.

Role files and skills can be links, followed once: a link to another link is refused, so point each one straight at the file.

If your hosts are on a private network, run the apply job on a self-hosted runner that can reach them.

See [Teams](../../docs/teams.md) for ownership and reviews, [State](../../docs/state.md) for migration and recovery, and [Examples](../README.md) for the local setup.
