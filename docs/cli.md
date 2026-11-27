# CLI

| Command | Description |
|---|---|
| `escadre init` | Create a starter `escadre.yaml` for the tools on this machine |
| `escadre validate` | Check your configuration |
| `escadre plan` | Preview changes |
| `escadre apply` | Apply changes |
| `escadre drift` | Show changes made outside Escadre |
| `escadre import` | Bring existing agents under management |
| `escadre status` | Show every agent and whether it matches `escadre.yaml` |
| `escadre doctor` | Check your setup and point at fixes |
| `escadre destroy` | Remove agents |
| `escadre owners` | Print CODEOWNERS lines for your agents |
| `escadre state` | Work on the state and its lock directly |

Add `--json` to any command to get one JSON document on stdout instead of text:

```bash
npx escadre plan --json
```

With `--json`, Escadre never prompts, so `apply` and `destroy` need `--yes`. Exit codes stay the same: 0 on success, 1 on an error, 2 when `drift` finds changes or `status` finds an agent drifted or missing.
