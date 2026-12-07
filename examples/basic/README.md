# Basic example

One Claude Code agent that reviews pull requests, with a skill and a GitHub MCP server. Install and authenticate Claude Code first.

Create the example in a new directory:

```bash
npx escadre@latest init --example basic
npx escadre plan
```

`escadre.yaml` defines the `reviewer` agent. It reads files and pull requests, asks before it comments on an issue, and never runs shell commands. Its role is in `roles/reviewer.md`, and `skills/code-review` holds the skill it uses. Claude Code reads `GITHUB_TOKEN` from its environment when it starts the GitHub tool, so set it where you run the agent.

Review the plan, then apply and start Claude Code:

```bash
npx escadre apply
cd agents/reviewer
claude
```

Add `.escadre/` and `.env` to your `.gitignore`. See [Configuration](../../docs/configuration.md) to change the agent, or [Examples](../README.md) for the CI setup.
