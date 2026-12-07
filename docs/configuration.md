# Configuration

`escadre.yaml` declares the agents you want to manage. Escadre reads role files and skills, checks provider capabilities, and renders each provider's native configuration.

## Minimal configuration

Create `roles/reviewer.md` with your agent's instructions, then save this as `escadre.yaml`:

```yaml
version: 1

agents:
  reviewer:
    provider: claude-code
    workspace: ./agents/reviewer
    role: ./roles/reviewer.md
    rights:
      allow: [files.read]
      ask: [files.write, web.fetch]
      deny: [shell]
```

```bash
escadre validate
escadre plan
```

`validate` checks the configuration and referenced files. `plan` also reads managed resources to show what would change. Neither applies agent configuration.

## Top-level fields

| Field | Purpose |
| --- | --- |
| `version` | Configuration format. Use `1`; this is independent of the CLI version. |
| `agents` | Map of agent names to definitions. Required; use `{}` for an empty configuration. |
| `tools` | Named MCP servers available to agents. |
| `targets` | SSH host groups or provider accounts. See [Targets](#targets). |
| `channels` | Named Slack or Telegram bots. See [Channels](channels.md). |
| `people` | Owners' Slack and Telegram user IDs. See [Teams](teams.md). |
| `state` | Local or git state backend. Defaults to local. See [State](state.md). |

Unknown fields and duplicate YAML keys are errors. Agent, tool, target, and channel names start with a lowercase letter and contain only lowercase letters, digits, and dashes, up to 63 characters. Tool names cannot be `shell`, `files`, or `web`.

## Agent fields

| Field | Required | Behavior |
| --- | --- | --- |
| `provider` | Yes | A built-in provider name or an executable plugin name. See [Supported providers](supported-providers.md). |
| `role` | Yes | Path to a UTF-8 instructions file. Escadre removes leading YAML front matter. |
| `workspace` | Provider-dependent | Agent directory. Most local and SSH providers require one. Hermes uses a named profile; API providers do not use a workspace. |
| `model` | Provider-dependent | Model identifier understood by the provider. Escadre does not translate model names between tools. |
| `skills` | No | List of skill directories. Defaults to `[]`. |
| `tools` | No | Names from the top-level `tools` map. Defaults to `[]`. |
| `rights` | No | `allow`, `ask`, and `deny` lists. Unlisted rights follow provider-specific behavior. |
| `on` | No | Target name. Omit for the local machine or the API provider's default account. |
| `listens` | No | Names from `channels`. A channel can belong to only one agent. |
| `owner` | No | Email, `@handle`, or `@org/team`. Required by `validate --strict`. Quote handles in YAML. |
| `audience` | No | `shared` by default, or `private`. Private agents require an owner; no built-in provider currently enforces private channels. See [Teams](teams.md#private-agents). |
| `budget` | No | Monthly amount such as `50usd/month`. No built-in provider currently enforces this field; setting it fails validation. |

Provider checks can reject fields or combinations they cannot enforce. An available provider can still have experimental capabilities. Read its notes before changing providers.

## Paths and source files

Local `role`, `skills`, and `workspace` paths resolve relative to the configuration file, not your shell's current directory. Absolute paths are accepted; `~/` refers to your local home.

For an SSH agent, `workspace` must start with `/` or `~/`. It resolves on each target host. Role files and skills still come from the machine running Escadre. An SSH `identity` path also refers to that machine.

Escadre refuses your home directory itself as a workspace. See [How it works](how-it-works.md#workspaces-and-links) for symlink and deletion rules.

### Skills

Each skill is a directory containing `SKILL.md`. Its directory name becomes its skill name.

```text
skills/code-review/
  SKILL.md                 # Skill instructions
  references/checklist.md  # Supporting text
```

Add `skills: [./skills/code-review]` to an agent. Files must be UTF-8 text. Escadre reads nested files, skips hidden entries and symlinks inside the skill, and rejects duplicate skill directory names within one agent.

The provider determines where the skill is copied or uploaded. See the [basic example](../examples/basic/README.md) for a working skill.

## MCP tools

Declare a server under `tools`, then include its name in an agent's `tools` list. A server uses exactly one transport:

| Transport | Required field | Optional fields |
| --- | --- | --- |
| Standard input/output | `command` | `args`, `env` |
| HTTP | `url` | `headers` |

The [basic example](../examples/basic/escadre.yaml) declares a GitHub MCP server:

```yaml
tools:
  github:
    command: npx
    args: ["-y", "@modelcontextprotocol/server-github"]
    env:
      GITHUB_PERSONAL_ACCESS_TOKEN: ${GITHUB_TOKEN}
```

Add `tools: [github]` to the agent. Its provider starts or connects to the MCP server when the agent runs; Escadre writes the server configuration.

HTTP servers cannot have `args` or `env`. Command-based servers cannot have `headers`. Provider support for transports, headers, and variable placement differs; `plan` reports unsupported combinations.

## Rights

Put a right in one of three lists: `allow` to run without asking, `ask` to require approval, or `deny` to block it.

| Right | Controls |
| --- | --- |
| `shell` | Shell commands |
| `files.read` | Built-in file reading tools |
| `files.write` | Built-in file writing tools |
| `web.fetch` | Built-in URL fetching |
| `web.search` | Built-in web search |
| `github.*` | Every MCP tool in the declared `github` server |
| `github.get_pull_request` | One named MCP tool in that server |

MCP rights use `<server>.<tool>` or `<server>.*`. The server must be in the agent's `tools` list. A specific tool entry overrides its server-wide entry when the provider supports that distinction. Putting the same right in different lists is an error.

An omitted right does **not** mean `deny`. Providers differ: a capability can require approval, remain enabled, be disabled, or make the plan fail because Escadre cannot verify its enforcement. Use explicit rights for restrictions you depend on and review every plan warning.

Allowing shell commands can bypass restrictions on built-in file and web tools. Set `shell` to `deny` if those restrictions must also prevent access through commands.

See [Supported providers](supported-providers.md) for limits such as Codex's inability to ask before shell commands.

## Variables and secrets

Reference credentials as `${NAME}`. Variable names use uppercase letters, digits, and underscores, with a letter or underscore first.

Channel tokens and target API keys must be exactly one variable reference, such as `${SLACK_BOT_TOKEN}`. MCP tool fields support references according to the provider; do not assume arbitrary shell expansion or interpolation in role files.

There are two resolution paths:

| Where the value is used | Where to set it |
| --- | --- |
| Escadre needs the value to write a token or call an account API | The environment running Escadre, or `.env` beside `escadre.yaml`. A nonempty environment value takes precedence. |
| The provider keeps a variable reference in native configuration | The environment of the agent tool or gateway when it starts. A local Escadre `.env` does not export variables into that process or an SSH host. |

For example, the basic Claude Code agent reads `GITHUB_TOKEN` when its MCP server starts. Hermes and Kimi Code write some tool values during apply. See each [provider's notes](supported-providers.md).

Plans can use placeholders for missing values that an apply will need. `plan --offline` reads no secret values and does not inspect live resources. Set credentials before `apply`; use `doctor` to find missing prerequisites.

Keep `.env` and `.escadre/` out of git. Escadre masks resolved secrets in output and does not store their values in state. Some providers require plaintext tokens in generated files; the plan reports that behavior.

## Targets

| Target type | Fields |
| --- | --- |
| SSH hosts | Required `hosts`; optional `user`, `port`, and local `identity` path |
| Provider account | Required `api_key: ${VARIABLE_NAME}` |

Reference a target with an agent's `on` field. A target cannot combine `hosts` with `api_key`. See [Deploying to machines](machines.md) for both forms.

## Editor validation

The [JSON Schema](../crates/escadre/schema.json) ships in the npm package as `escadre/schema.json`. After installing Escadre as a project dependency, a YAML editor that supports schema comments can use:

```yaml
# yaml-language-server: $schema=./node_modules/escadre/schema.json
```

Place this above your configuration. The schema checks structure; `escadre validate` also checks referenced files, names, transport combinations, and provider constraints.

[All documentation](README.md)
