# The `basic` Example

One Claude Code agent that reviews pull requests, with a skill and the GitHub tool.

```bash
npx escadre init --example basic
npx escadre plan
```

`escadre.yaml` defines the `reviewer` agent. It reads files and pull requests, asks before it comments on an issue, and never runs shell commands. Its role is in `roles/reviewer.md`, and `skills/code-review` holds the skill it uses. Claude Code reads `GITHUB_TOKEN` from its environment when it starts the GitHub tool, so set it where you run the agent.
