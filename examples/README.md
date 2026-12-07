# Examples

Start with a local code review agent, or copy the GitHub Actions setup for a team.

| Example | What it configures | How to use it |
| --- | --- | --- |
| [Basic](basic/README.md) | Claude Code, a code review skill, and a GitHub MCP server | `escadre init --example basic` in a new directory |
| [GitHub Actions](github-actions/README.md) | PR plans, applies on `main`, shared state, SSH hosts, and an API agent | Copy the directory, including `.github/`, into your agents repository |

## Try the basic example

```bash
mkdir review-agent
cd review-agent
npx escadre@latest init --example basic
npx escadre plan
```

The basic example is bundled in the CLI. `init --example` writes its configuration, role, and skill files; it does not copy README files or dotfiles. Add `.escadre/` and `.env` to your `.gitignore`.

The GitHub Actions example is a repository template and is not available through `init --example`. Its workflow and script must be copied from the repo.

Install and authenticate your agent tools separately. See [Getting started](../docs/getting-started.md) for the apply and startup steps, and [Configuration](../docs/configuration.md) to adapt either example.
