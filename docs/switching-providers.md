# Switching providers

```diff
 agents:
   reviewer:
-    provider: claude-code
+    provider: codex
```

```
$ npx escadre plan

  + reviewer  codex        create
  - reviewer  claude-code  destroy (after create)

  1 to create, 1 to destroy
```

Tools that read the same `AGENTS.md` share it, so switching between them keeps that file and rewrites only what differs.

Role, skills, tools, rights and channels move with the agent. If a provider can't do something your file asks for, the plan fails and tells you what to change. Nothing is dropped silently.

```
$ npx escadre plan
  ✕ support: openclaw has no spend limits Escadre can set, but budget is set  escadre.yaml:16:5
    → remove budget, or move support to a provider that supports it
```

Codex runs shell commands inside its sandbox without asking first. If your Codex agent lists `shell` under `ask`, the plan says that right doesn't translate:

```
$ npx escadre plan
  ✕ reviewer: codex can't ask before shell  escadre.yaml:17:7
    → move shell to allow or deny
```

Escadre adds a trust entry for the agent's folder to `~/.codex/config.toml` and leaves the rest of that file as you wrote it.

[All documentation](README.md)
