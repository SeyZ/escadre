# How it works

Escadre reads your desired configuration, compares it with managed resources, and applies the difference. It runs as a CLI, with no server or daemon.

Each provider reads and writes its tool's native configuration locally, over SSH, or through an API. Your agent tools run the agents and enforce their permissions.

## From configuration to resources

1. Escadre loads `escadre.yaml`, role files, and skills.
2. The provider checks which settings it can enforce and renders the resources it needs.
3. `plan` compares those resources with recorded state and current content.
4. `apply` computes a fresh plan, asks for confirmation, writes changes, and updates state.

`plan --offline` compares configuration with recorded state without inspecting live resources. It can still fetch shared state from git. Use `drift` to check for changes made outside Escadre.

State lives in `.escadre/state.json` by default. Teams can share it through a dedicated git ref, separate from their configuration branch. See [State](state.md).

## What Escadre owns

A resource can be a whole file, a marked block, selected JSON keys, or a provider API object. A provider that shares a file preserves the parts it does not manage. Rewriting JSON or JSON5 as plain JSON can remove comments and formatting.

Escadre refuses to overwrite unmanaged resources. Use [import](importing.md) to adopt existing configuration.

Removing an agent from the configuration and applying deletes its recorded resources. `destroy` removes all agents in the selected state. Both include resources adopted by import. Removing a configuration entry alone changes nothing until you apply.

Changes are not transactional across all resources. If an operation fails, inspect the diagnostics and [recovery steps](state.md#recover-from-an-interrupted-apply) before retrying.

## Workspaces and links

Give each agent a folder of its own. A workspace that is your home folder, as `"~"`, `~/` or written out in full, stops `plan`, since the agent's settings would replace yours:

```
  ✕ reviewer: its workspace is your home folder, so Escadre would write your own settings as the agent's  escadre.yaml:6:5
    → use a folder under your home, such as ~/agents/reviewer
```

The workspace folder itself can be a link, but the folders inside it that hold the files Escadre manages can't. `plan` stops before anything is written:

```
  ✕ reviewer: .claude/settings.json goes through a link at .claude, so Escadre won't write there
    → replace the link with a folder
```

A managed file in the workspace that you replace with a link becomes a regular file again on the next `apply`, and the file the link pointed to is left alone. Outside the workspace, links are followed: when your tool's config in your home, such as `~/.codex/config.toml`, links into your dotfiles, Escadre writes the file the link points to, keeps its mode, and leaves the link in place.

Escadre records the folder each file really landed in. Before it removes a file, it checks that the file's folder still resolves there, so a link changed since can't point a removal at another folder:

```
  ✕ reviewer: CLAUDE.md now resolves to another folder than the one Escadre wrote to, so Escadre won't remove it
    → check the links on the way to CLAUDE.md, or remove it by hand
```

When a file Escadre would remove is already gone, `apply` and `destroy` say so instead of reporting a silent success:

```
  ! reviewer: CLAUDE.md isn't there anymore, so Escadre had nothing to remove
```

[All documentation](README.md)
