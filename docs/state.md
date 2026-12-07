# State

State records the resources Escadre manages, their provider, and hashes of their expected content. Escadre uses it to compare changes, detect drift, and decide what it can remove.

## Local state

By default, state lives in `.escadre/state.json`, next to `escadre.yaml`. A lock in the same directory prevents concurrent writes.

Hashes use content with variable references, not resolved secret values. State also contains machine-specific paths. Keep `.escadre/` out of git:

```gitignore
.escadre/
```

Keep a backup of state. Losing it does not remove agents, but Escadre loses the record of what it owns. Restore a backup or use [import](importing.md) where the provider supports it.

## Shared state

Use the git backend when several people or CI jobs manage the same agents:

```yaml
state:
  backend: git
  remote: origin
  prefix: refs/escadre
```

`remote` and `prefix` are optional; these are their defaults. State lives at `refs/escadre/state`, with a lock at `refs/escadre/lock`. It is separate from the files on your branch.

Shared state requires git 2.38 or newer. Apply from an up-to-date branch in a full clone, with the configuration and its role and skill files committed. See [Teams](teams.md#shared-state) for repository permissions and CI requirements.

### Start with no existing state

Commit the configuration, then initialize shared state on the first apply:

```bash
npx escadre apply --init-state
```

Later applies use `npx escadre apply`. `--init-state` is for creating missing shared state, not replacing an existing record.

### Move local state to git

If Escadre already manages agents locally, preserve that ownership record. Back up `.escadre/state.json`, configure the git backend, and commit the configuration. Then run:

```bash
npx escadre state push .escadre/state.json
npx escadre plan
```

`state push` validates and saves the record under the shared lock. It does not change agent files or account resources. Once the git backend is configured, Escadre no longer uses the local state as its active record.

An agent in a provider account belongs to the state that created it. Another checkout or CI job needs that shared state to manage it. Without the API key, a plan cannot inspect the account.

## Recover from an interrupted apply

An apply is not a transaction across all resources. Completed changes can remain after a failure. Read the diagnostics, restore missing credentials or connectivity, then inspect `plan` before retrying.

If a lock remains, confirm the old process or CI job has stopped. Remove only the ID printed by the diagnostic:

```bash
npx escadre state unlock <lock-id>
npx escadre plan
```

Do not remove a running job's lock: that job can still write resources and save state.

## Edit state

Use this for recovery, such as abandoning resources on a permanently deleted host. Back up the current state and edit a copy. For the default git backend:

```bash
git fetch origin refs/escadre/state && git show FETCH_HEAD:state.json > state.json
```

Edit `state.json`, then save it under the lock:

```bash
npx escadre state push state.json
```

For local state, copy `.escadre/state.json` to a separate file, edit that copy, then pass it to `state push`.

`state push` checks the replacement and asks for confirmation. Use your configured remote and prefix if they differ from the defaults.

Removing a resource record abandons it; it does not delete the resource on the host or in the account. Update `escadre.yaml` too if you no longer want Escadre to manage that agent or target.

Removing an agent through `apply` or `destroy` does delete its recorded resources, including files adopted by import. See [How it works](how-it-works.md) for deletion and shared-file behavior.

[All documentation](README.md)
