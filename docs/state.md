# State

Escadre records what it manages in `.escadre/state.json`, next to your `escadre.yaml`. The file holds hashes of what Escadre wrote, never a secret or anything derived from one. It also records paths on this machine, so keep `.escadre/` out of git:

```gitignore
.escadre/
```

With [shared state](teams.md#shared-state), the state lives in git instead. To change it by hand, fetch a copy, edit it, and save it back under the lock:

```bash
git fetch origin refs/escadre/state && git show FETCH_HEAD:state.json > state.json
npx escadre state push state.json
```

`state push` checks the file before it replaces the state, and asks first.

An agent in a provider account belongs to the state that created it: another checkout or a CI job can't manage it until you share that state, and without the key its `plan` can't see the account, so it shows the agent as new.
