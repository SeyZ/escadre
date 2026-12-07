# Contributing

```bash
corepack enable
pnpm build && pnpm test && pnpm typecheck && pnpm lint
pnpm package:test
pnpm examples:test
pnpm release:test
```

That's everything CI runs, on Ubuntu and macOS. If it passes on your machine, your pull request is ready for review.

## Setting up

You need:

- Rust 1.88 or newer (the workspace's `rust-version`), with `rustfmt` and `clippy`.
- Node.js 22, for the npm package test and the GitHub Actions example.
- git 2.38 or newer. Shared state needs it, and its tests run real git.

The `packageManager` field in `package.json` pins pnpm. With Corepack installed, `corepack enable` enables its shims; running `pnpm` selects the pinned version.

## Building and testing

| Command | What it runs |
|---|---|
| `pnpm build` | `cargo build --workspace --locked` |
| `pnpm test` | `cargo test --workspace --locked`, every crate and provider |
| `pnpm typecheck` | `cargo check --workspace --all-targets --locked`, examples included |
| `pnpm lint` | `cargo fmt --all --check`, then `cargo clippy` with warnings as errors |
| `pnpm package:test` | Packs the npm package, installs it offline into a temp project and runs it, then does the same with `cargo install --path` |
| `pnpm examples:test` | Tests the GitHub Actions example's comment script with Node alone |
| `pnpm release:test` | Checks publication order and retries against a local fake npm registry |

To run one test file while you work, build the fake tool first. `pnpm test` builds it for you, but a focused run doesn't:

```bash
cargo build -p escadre-fake-tool
cargo test -p escadre --test doctor
```

A provider's own tests don't need it:

```bash
cargo test -p escadre-codex
```

Run `cargo fmt --all` before you commit.

## Running your build

To run your checkout instead of the published package:

```bash
cargo build --locked
./target/debug/escadre --help
```

Put `target/debug` on your `PATH` to run it as `escadre` from any directory.

See [Releasing](docs/releasing.md) to build, verify, and publish a version.

## Repository layout

- `crates/escadre`: the CLI, and the end-to-end tests in `crates/escadre/tests`.
- `crates/escadre-core`: loads, validates, plans and applies an `escadre.yaml`.
- `crates/escadre-provider`: the contract every provider implements, the plugin protocol and the conformance suite.
- `crates/escadre-fake-tool`: a stand-in for the agent tools in tests. It only ever answers `--version`.
- `providers/claude-code`: the `claude-code` provider.
- `providers/claude-managed-agents`: the `claude-managed-agents` provider.
- `providers/codex`: the `codex` provider.
- `providers/cursor`: the `cursor` provider.
- `providers/gemini-cli`: the `gemini-cli` provider.
- `providers/grok-build`: the `grok-build` provider.
- `providers/hermes`: the `hermes` provider.
- `providers/kimi`: the `kimi` provider.
- `providers/openclaw`: the `openclaw` provider.
- `providers/opencode`: the `opencode` provider.
- `providers/pi`: the `pi` provider.
- `npm/`: the `escadre` npm launcher and one binary package per platform.
- `examples/`: complete configurations. `pnpm test` validates and plans each one.
- `docs/`: the user guides, linked from [docs/README.md](docs/README.md), and the guide to [Writing a provider](docs/providers.md). The tests in `crates/escadre/tests/example.rs` run the README's and the guides' examples against the binary.
- `scripts/`: the package and example tests, and a generator for the provider kit's JSON fixtures.

## Adding a provider

Each built-in provider is a crate under `providers/<name>`, registered in `crates/escadre/src/providers.rs`, with its own tests including the conformance suite, a row in the table of [Supported providers](docs/supported-providers.md), and its name in the README's Providers table. [Writing a provider](docs/providers.md#built-in-providers) walks through each step. If you'd rather ship it yourself, the same guide shows how to write a plugin.

Before you start, open an issue with the tool's official docs, so we can agree on what the provider can enforce.

## Test rules

Tests must never touch your machine or the network:

- Use temp directories for every home, workspace and state file. Never read or write the real `HOME` or a tool's real config directory.
- Never run the real agent tools. The CLI tests put `escadre-fake-tool` on `PATH` under each tool's name, next to `/usr/bin` and `/bin`, and never your own `PATH`.
- Never contact a network service: no real SSH host, API or key. Secrets in fixtures are obviously fake.
- Run real git only against temp repositories, with remotes that are bare repositories in temp directories, and never with your own git config.

Every change in behavior comes with a test that fails without it.

## Commits

Start each commit subject with its type (`feat`, `fix`, `docs`, `test`, `ci`) and an optional scope:

```text
feat: add the kimi provider
fix(examples): escape Markdown in the plan comment
docs: add the provider guide
```

Keep each commit to one change, and explain why in the body when the subject can't.

## Issues and pull requests

A good bug report has the output of `escadre --version`, the provider and its tool's version, your OS, a redacted `escadre.yaml`, and the command you ran with its full output. Remove every token, key and password before you post.

A good pull request does one thing, says why, and links its issue. It adds tests, passes `pnpm lint`, updates the README or the guides in `docs/` when behavior changes, and holds no real secret in a fixture. For anything larger than a fix, open an issue first.

To report a vulnerability, don't open an issue: follow [SECURITY.md](SECURITY.md).
