# How It Works

Escadre is a CLI and a state file. There's no server to run and nothing to host. On a team, the state file lives in your git repository, next to your agents.

Each provider package knows how to read and write its tool's native configuration, over SSH or through an API. Your providers keep running your agents and enforcing their permissions. Escadre writes the configuration, shows you the diff, and tells you when something drifts.

## Workspaces and Links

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
