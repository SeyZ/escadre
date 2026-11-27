# Teams

Give every agent an owner. Its audience is `shared` by default, for a team, or `private`, for its owner alone.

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

A private agent answers only its owner, in direct messages. Each of its channels needs `dm_only: true` and `users` set to the owner's ID, which you declare once:

```yaml
people:
  "@alice":
    slack: U024BE7LH
```

Its provider has to enforce both. If it can't, `plan` fails and names what's missing. When a private agent is ready for the whole team, change `audience` to `shared` in a pull request.

To require an owner on every agent, run `escadre validate --strict` in CI.

## Shared State

On your own, state lives in `.escadre/state.json`. On a team, keep it in your git repository, so everyone works from the same state:

```yaml
state:
  backend: git
```

Escadre keeps it on `refs/escadre/state` in `origin`, away from your branches, and holds a lock on `refs/escadre/lock` while `apply` or `destroy` runs, so two applies never overlap. Every save records the commit it came from, and `apply` refuses a state saved from a commit your checkout doesn't have, so apply from `main`. Its history is a git log:

```bash
git fetch origin refs/escadre/state && git log -p FETCH_HEAD
```

If a run was interrupted, the next one tells you which lock it left:

```bash
npx escadre state unlock 3f9a1c07b2de
```

Only remove a lock once you know its run has stopped: a run that is still going can save after its lock is gone.

Shared state needs git 2.38 or newer. `apply` and `destroy` also need a full clone, checked out on a branch, with every file `escadre.yaml` reads committed. Avoid partial clones (`--filter`): on git older than 2.44, reading the state in one can fetch missing objects. Role files and skills can be links, followed once: a link to another link is refused, so point each one straight at the file. To keep the state somewhere other than `origin`, set `remote` to another remote name, a URL, or a path outside your checkout written in full, without `~`.

Anyone who can push to the repository can rewrite the state, and the next apply acts on it, so protect it like your main branch. Branch rules don't cover `refs/escadre/`; with `prefix: refs/heads/escadre`, the state and its lock become branches your rulesets apply to. A ruleset that restricts updates or deletions there must still let the apply job update `escadre/state` and create and delete `escadre/lock`, or every apply fails.

## Pull Requests

```bash
npx escadre plan --offline
```

compares `escadre.yaml` with the recorded state without reaching any host or account, so a pull request can be planned with no secrets. [`examples/github-actions`](../examples/github-actions) runs it on every pull request, posts the result as a comment, and applies every merge to `main` in a protected environment that holds your secrets. Its CODEOWNERS file asks each agent's owner to review that agent's role. Print those lines for your agents with:

```bash
npx escadre owners
```
