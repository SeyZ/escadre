# Teams

Give every agent an owner. Its audience is `shared` by default, for a team, or `private`, for its owner alone.

For a configuration with a `support` [channel](channels.md):

```yaml
agents:
  support:
    provider: openclaw
    owner: "@acme/support"
    workspace: ~/agents/support
    role: ./roles/support.md
    listens: [support]
  reviewer:
    provider: claude-code
    owner: "@alice"
    audience: private
    workspace: ~/agents/reviewer
    role: ./roles/reviewer.md
```

An owner is an email address, a `@handle` or a `@org/team`. Quote handles, since YAML reserves `@`.

`plan` shows who owns each agent, so every review starts there:

```
$ npx escadre plan

  + support   openclaw     create  owned by @acme/support
      + listens  support
  + reviewer  claude-code  create  owned by @alice  (private)

  2 to create
```

To require an owner on every agent, run `escadre validate --strict` in CI.

## Private agents

Private channels require a provider that enforces both direct-message-only delivery and an owner allowlist. **No built-in provider currently supports both.** OpenClaw cannot enforce `users` or `dm_only`; Hermes requires `users` but cannot enforce `dm_only`.

The configuration format supports these restrictions for capable provider plugins. Add the owner to `people` and restrict each channel:

```yaml
people:
  "@alice":
    slack: U024BE7LH

channels:
  personal:
    type: slack
    token: ${PERSONAL_SLACK_BOT_TOKEN}
    app_token: ${PERSONAL_SLACK_APP_TOKEN}
    users: [U024BE7LH]
    dm_only: true
```

To make an agent private, set `owner: "@alice"` and `audience: private`. If it listens to `personal`, its provider must enforce both restrictions; otherwise `plan` fails. Without channels, `audience` records ownership but does not set operating-system permissions on the workspace.

When the agent is ready for the team, change `audience` to `shared` and review its channel restrictions in a pull request.

## Shared state

On your own, state lives in `.escadre/state.json`. On a team, keep it in your git repository, so everyone works from the same state:

```yaml
state:
  backend: git
```

For new agents, commit the configuration and run `npx escadre apply --init-state` once. If you already have local state, [migrate it first](state.md#move-local-state-to-git).

Escadre keeps state on `refs/escadre/state` in `origin`, away from your branches. Mutating commands hold a lock on `refs/escadre/lock` to prevent concurrent writes.

Every save records its source commit. `apply` refuses state from a commit your checkout does not contain, so apply from an up-to-date `main`. Its history is a git log:

```bash
git fetch origin refs/escadre/state && git log -p FETCH_HEAD
```

If a run was interrupted, the next one tells you which lock it left:

```bash
npx escadre state unlock 3f9a1c07b2de
```

Only remove a lock once you know its run has stopped: a run that is still going can save after its lock is gone.

Shared state needs git 2.38 or newer. `apply` and `destroy` also need a full clone, checked out on a branch, with every file `escadre.yaml` reads committed.

Avoid partial clones (`--filter`): on git older than 2.44, reading the state in one can fetch missing objects. Role files and skills can be links, followed once: a link to another link is refused, so point each one straight at the file.

To keep the state somewhere other than `origin`, set `remote` to another remote name, a URL, or a path outside your checkout written in full, without `~`.

Anyone who can push to the repository can rewrite the state, and the next apply acts on it, so protect it like your main branch. Branch rules don't cover `refs/escadre/`; with `prefix: refs/heads/escadre`, the state and its lock become branches your rulesets apply to. A ruleset that restricts updates or deletions there must still let the apply job update `escadre/state` and create and delete `escadre/lock`, or every apply fails.

## Pull requests

Preview a pull request without agent hosts or account credentials:

```bash
npx escadre plan --offline
```

This compares `escadre.yaml` with recorded state. It can still fetch state from git; it does not check live drift.

The [GitHub Actions example](../examples/github-actions/README.md) posts plans on pull requests and applies merges to `main` in a protected environment. Its CODEOWNERS file requests reviews from each agent's owner. Print those lines with:

```bash
npx escadre owners
```

[All documentation](README.md)
