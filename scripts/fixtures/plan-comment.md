<!-- escadre plan -->
### escadre plan

```
! researcher: claude-managed-agents support for rights, which a session can override, is experimental
  → start sessions with the agent's id and no agent_with_overrides, so they use its latest version
```

| | Agent | Provider | Owner | Changes |
|---|---|---|---|---|
| ~ | reviewer | claude-code on ops | <code>@alice</code> | update<br><code>&#126; audience shared &#40;was private&#41;</code><br><code>&#126; role</code> |
| ~ | researcher | claude-managed-agents | <code>@acme/research</code> | update<br><code>+ allow files.read</code> |
| + | triager | claude-code on ops | <code>bob@acme.com</code> | create<br><code>+ deny shell</code> |

1 to create, 2 to update

Offline: compared escadre.yaml with the recorded state only. No host, account or file was read.
