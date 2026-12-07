# Writing a provider

```yaml
version: 1

agents:
  reviewer:
    provider: notes
    workspace: ./agents/reviewer
    role: ./roles/reviewer.md
```

A provider turns one agent definition from `escadre.yaml` into a tool's native configuration: the files, or API objects, that tool reads. With `provider: notes`, Escadre looks for a provider named `notes`, asks it what `reviewer` needs, and writes, compares and removes those resources through it.

Escadre's own providers ship inside the `escadre` binary. Anyone can add one as a plugin: an executable named `escadre-provider-notes` on your `PATH`. This guide walks through the contract every provider follows, then how [built-in providers](#built-in-providers) and [plugins](#plugins) plug into it. The [complete example](#a-complete-plugin) is a working plugin you can build from this repository.

## The provider trait

Every provider implements `Provider` from the `escadre-provider` crate ([`crates/escadre-provider/src/provider.rs`](../crates/escadre-provider/src/provider.rs)). Implement six required methods; the rest have defaults. These signatures outline the interface; the [complete plugin](#a-complete-plugin) provides runnable code.

```rust
impl Provider for Notes {
    fn name(&self) -> &str { "notes" }
    fn check(&self, agent: &AgentSpec) -> Vec<Diagnostic> { /* ... */ }
    fn render(&self, agent: &AgentSpec, host: &HostInfo) -> Result<Vec<Resource>> { /* ... */ }
    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> { /* ... */ }
    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> { /* ... */ }
    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> { /* ... */ }
}
```

| Method | What it does |
|---|---|
| `name` | The name `provider:` uses in `escadre.yaml`. |
| `env` | Environment variables the provider reads. Those that are set reach it in `ctx.env`. |
| `check` | Static checks on an agent, with no I/O. Codes start with the provider's name (`notes/...`). |
| `render` | The resources the agent needs on a host. Pure: no I/O, and the same input always gives the same output. |
| `inspect` | A read-only look at the host. Never writes, never runs the agent, never contacts a model. An error stops `plan`, `apply` and `destroy` before anything is written. |
| `owns` | Whether the provider could have written an id, with no I/O. Escadre checks it before deleting anything, so an id from a hand-edited state file never reaches `remove`. |
| `read` | The current content of a resource, `None` when it doesn't exist. |
| `write` | Writes a resource so that `read` gives back exactly its content. |
| `remove` | Removes a resource. Removing one that's already gone succeeds. |
| `capabilities` | What the provider can enforce, such as channels. The default has none. |
| `materializes` | Variables whose values the provider writes to the host for an agent, among those its channels and tools reference. |
| `env_presence` | Host variables whose presence, never their value, `inspect` checks. |
| `gateway_name` | How to name what serves the agent's channels in messages. |
| `gateway_hint` | One line printed after an applied change of an agent with channels. |
| `unmanaged_fix` | The fix shown when a resource the agent needs already exists and Escadre doesn't manage it. |
| `apply_note` | One line printed after an applied change of any agent. |
| `take_warnings` | Warnings from the last write or remove that succeeded anyway. |
| `detect` | Whether the provider's tool is installed, for `init`, `import` and `doctor`. Never fails. |
| `starter` | The agent `init` writes for this provider. |
| `list` | The agents already on the machine, for `import`. Reads only. |
| `ping` | One read-only request proving an API account answers with its key. |
| `normalize` | The normal form of a resource's text, so `import` can tell an existing file matches what `render` writes. |

### Resources

```rust
Resource {
    id: "file:/home/you/project/agents/reviewer/NOTES.md".into(),
    label: "NOTES.md".into(),
    content: "You review pull requests.\n".into(),
    channel: None,
    uploads: Vec::new(),
}
```

Each resource has an `id` that's unique and stable, so Escadre can find it again in its state, and a `label` that `plan` prints. A file's id is `file:` followed by its absolute path. Escadre records a hash of each `content` it writes, which is how `plan` and `drift` see changes. Keep secret values out of ids and labels.

### Shared files

When a file also belongs to the user or the tool, own only your part of it:

- A managed block is the text between a `BEGIN escadre:<name>` and an `END escadre:<name>` comment line. Its id is `file:<path>#escadre:<name>`, and everything outside the markers stays yours. See `block_id`, `read_block`, `write_block` and `remove_block`.
- Key-level ownership covers JSON and JSON5 files such as a tool's settings: the provider owns single keys or array elements and keeps every other key. A changed file is rewritten as plain JSON, so its comments and JSON5 syntax aren't kept. See `kit::json_keys`.

### Testing

```rust
#[test]
fn passes_the_conformance_suite() {
    conformance(&Notes, &[Case::new("minimal", agent())]);
}
```

`escadre_provider::testing` (feature `testing`) holds the conformance suite and an in-memory file system. It checks, for each case, that `render` is pure, ids are unique, labeled and owned, every write reads back exactly, removing twice works and leaves nothing behind, and `check` codes carry the provider's name, plus the rules on variables and secret values.

## Built-in providers

Each built-in provider is its own crate:

```text
providers/notes/
  Cargo.toml
  src/lib.rs
  tests/conformance.rs
```

1. Create the crate under `providers/<name>`. In the root `Cargo.toml`, add it to the workspace `members` and to `[workspace.dependencies]`, then add it to the dependencies in `crates/escadre/Cargo.toml`.
2. Register it in `builtins()` in [`crates/escadre/src/providers.rs`](../crates/escadre/src/providers.rs). A built-in name always wins over a plugin with the same name.
3. Give it its own test suite under `providers/<name>/tests`, including the conformance suite.
4. Add the provider to [Supported providers](supported-providers.md) and the [README](../README.md#providers), with the status `Experimental` until its behavior is verified against the tool's official docs.

Tests never run the real tool and never read your real home: use temp directories and the in-memory file system.

## Plugins

A plugin is an executable named `escadre-provider-<name>` in one of your `PATH` directories. The name starts with a lowercase letter and holds only lowercase letters, digits and dashes, up to 63 characters. Escadre runs the first executable file with that name in an absolute `PATH` directory, starts it at most once per command, and closes its stdin when it's done. A plugin that hasn't exited two seconds later is stopped.

The plugin speaks JSON-RPC 2.0 over stdin and stdout, one JSON object per line. Write logs to stderr: stdout carries the protocol, and Escadre masks secret values in every stderr line before showing it. The plugin starts with an empty environment except `PATH`. Declare the variables you read in `initialize`'s `env`: those that are set arrive in the `env` of `render`, `inspect`, `read`, `write`, `remove`, `detect` and `list`.

| Method | When Escadre calls it | Params | Result |
|---|---|---|---|
| `initialize` | Once, right after starting the plugin | `{ protocol }` | `{ name, protocol, capabilities?, env?, envPresence? }` |
| `check` | Each command that reads `escadre.yaml`, once per agent | `{ agent }` | `{ diagnostics }` |
| `render` | When Escadre needs an agent's resources, such as in `validate`, `plan` and `apply` | `{ agent, home, env }` | `{ resources }` |
| `inspect` | Before Escadre compares an agent with the host, such as in `plan`, `apply` and `status` | `{ agent, home, env, envPresent?, systemRoot?, state? }` | `{ diagnostics }` |
| `read` | When Escadre compares a resource with what it recorded | `{ id, home, env, envPresent? }` | `{ content }` (`null` when missing) |
| `write` | `apply`, for each created or changed resource | `{ resource, home, env, envPresent? }` | `{}` |
| `remove` | `apply` and `destroy`, for each resource an agent no longer needs | `{ id, home, env, envPresent? }` | `{}` |
| `materializes` | Before `render` | `{ agent }` | `{ names }` |
| `takeWarnings` | After each change | `{}` | `{ diagnostics }` |
| `applyNote` | After each applied change of an agent | `{ agent: name, action }` | `{ note }` |
| `gatewayName` | When a message names what serves an agent's channels | `{ agent: name }` | `{ name }` |
| `gatewayHint` | While building the plan, for each change of an agent with channels, before anything is written | `{ agent: name, action }` | `{ hint }` |
| `unmanagedFix` | When a resource the agent needs exists and Escadre doesn't manage it | `{ agent, resource }` | `{ fix }` |
| `detect` | `init`, `import` and `doctor` | `{ home, env, envPresent?, systemRoot? }` | `{ detection }` |
| `starter` | `init` | `{}` | `{ starter }` |
| `list` | `import` | `{ home, env, envPresent?, systemRoot?, paths }` | `{ agents }` |
| `normalize` | `import`, for each file it compares | `{ id, text }` | `{ text }` |

The `initialize` handshake sends `{ "protocol": 1 }`. Answer with protocol `1` and the name after `escadre-provider-` (`notes` for `escadre-provider-notes`), or Escadre stops with `provider/protocol`. In `check`, `render`, `inspect`, `materializes` and `unmanagedFix`, `agent` is the whole agent, as in the request below. In `applyNote`, `gatewayName` and `gatewayHint`, `agent: name` means it's only the agent's name, a string. `action` is `create`, `update` or `destroy`.

Every method after `remove` is optional: answer error `-32601` (method not found) and Escadre uses the trait's default. A provider error is code `-32000`, with a diagnostic in `data` when there is one:

```json
{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"reviewer needs a workspace"}}
```

For `takeWarnings`, `applyNote`, `gatewayName`, `gatewayHint`, `unmanagedFix`, `normalize` and `starter`, any error other than `-32601` becomes Escadre's own `provider/failed`, and your message and `data` are dropped. After a change that's done, it's only a warning, and a failed `starter` means no starter. A `materializes` error is held back and fails that agent's next `render`.

### A render request

Each message is one line on the wire, shown here across several. Escadre sends:

```json
{"jsonrpc":"2.0","id":4,"method":"render","params":{
  "agent":{"name":"reviewer","provider":"notes",
    "workspace":"/home/you/project/agents/reviewer",
    "role":"You review pull requests.\n","skills":[],"tools":[],
    "rights":{"allow":[],"ask":[],"deny":[]},
    "sources":{"workspace":"./agents/reviewer","role":"./roles/reviewer.md","roleLine":1}},
  "home":"/home/you","env":{}}}
```

The plugin answers:

```json
{"jsonrpc":"2.0","id":4,"result":{"resources":[{
  "id":"file:/home/you/project/agents/reviewer/NOTES.md",
  "label":"NOTES.md","content":"You review pull requests.\n"}]}}
```

### Your plugin's file system

Reach the host through Escadre rather than directly. While Escadre waits on `inspect`, `read`, `write`, `remove`, `detect` or `list`, your plugin can send its own requests on stdout and read the answers on stdin, so the same plugin works on this machine and over SSH:

- `fs/read`, `fs/write`, `fs/writePrivate`, `fs/remove`, `fs/exists`, `fs/listDir` and `fs/entries`, with absolute paths. During `detect` and `list`, every write is refused.
- `probe/which` and `probe/version`, during `detect` only.

With `escadre_provider::plugin::serve`, `ctx.fs` sends these for you.

`owns` isn't part of the protocol, so make `read`, `write` and `remove` refuse any id your plugin doesn't write.

### A complete plugin

[`crates/escadre-provider/examples/minimal_plugin.rs`](../crates/escadre-provider/examples/minimal_plugin.rs) is the `notes` provider: it writes each agent's role to `NOTES.md` in its workspace. `render` gives one resource:

```rust
Ok(vec![Resource {
    id: format!("file:{workspace}/NOTES.md"),
    label: "NOTES.md".into(),
    content: agent.role.clone(),
    channel: None,
    uploads: Vec::new(),
}])
```

`read`, `write` and `remove` go through `ctx.fs`, after checking the id is one of theirs:

```rust
fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
    ctx.fs.write(path(&resource.id)?, &resource.content)
}
```

`main` hands the provider to `serve`, which answers every method in the table:

```rust
fn main() -> ExitCode {
    escadre_provider::plugin::serve(Notes)
}
```

Until `escadre-provider` is published, build your own plugin against a clone of this repository, as a path dependency:

```toml
[dependencies]
escadre-provider = { path = "../escadre/crates/escadre-provider" }
```

To try the example, build it and copy it into a directory on your `PATH`, such as `~/.local/bin`:

```bash
cargo build -p escadre-provider --example minimal_plugin
mkdir -p ~/.local/bin
cp target/debug/examples/minimal_plugin ~/.local/bin/escadre-provider-notes
```

Install the CLI with `npm install --global escadre`, or use [your local build](../CONTRIBUTING.md#running-your-build). Write the role file the `escadre.yaml` at the top of this guide points to, then apply it:

```bash
mkdir -p roles && echo "Review pull requests." > roles/reviewer.md
```

```text
$ escadre apply --yes

  + reviewer  notes  create

  1 to create

  ✓ reviewer  notes  created

  Done. 1 created.
```

[All documentation](README.md)
