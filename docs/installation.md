# Installation

## npm

Requires Node.js 22 or newer.

```bash
npm install --global escadre
escadre --version
```

The `escadre` package selects a prebuilt native binary through npm's optional dependencies. Installation runs no scripts and compiles no code.

To run a command without a global install:

```bash
npx escadre@latest init
```

Install your agent tool separately. Escadre configures it; it does not install the tool or sign in to its account.

## Platforms

| Platform | Architectures | Binary |
| --- | --- | --- |
| macOS 11 or newer | Apple Silicon, Intel | Native Mach-O executable |
| Linux | ARM64, x86-64 | Static musl executable |

On Windows, install Node.js and Escadre inside a supported Linux distribution in WSL 2. There is no native Windows package.

Linux binaries run without a system glibc dependency. SSH targets still need a POSIX login shell, the agent tool, and an SSH connection.

## Pin a version

Use an exact version in CI:

```bash
npm install --global escadre@0.1.1
```

To keep the version in a project's lockfile:

```bash
npm install --save-dev --save-exact escadre@0.1.1
npx escadre --version
```

## Update

```bash
npm install --global escadre@latest
escadre --version
```

To return to a previous version, install its exact version. Changing the CLI version does not apply changes to your agents.

## Standalone binary

Download the archive for your platform and `SHA256SUMS` from [GitHub Releases](https://github.com/SeyZ/escadre/releases). Standalone binaries do not require Node.js.

For example, after downloading the macOS Apple Silicon archive:

```bash
shasum -a 256 escadre-v0.1.1-darwin-arm64.tar.gz
```

Compare the result with that archive's entry in `SHA256SUMS`, then extract and install:

```bash
tar -xzf escadre-v0.1.1-darwin-arm64.tar.gz
mkdir -p ~/.local/bin
install -m 755 escadre ~/.local/bin/escadre
```

Add `~/.local/bin` to your `PATH`, then run `escadre --version`.

## Troubleshooting

**The native package is missing.** npm must install optional dependencies. Reinstall with them enabled:

```bash
npm install --global escadre --include=optional
```

If you use a registry mirror, it must serve both `escadre` and its `@seyz/escadre-*` dependencies.

**Your platform has no prebuilt binary.** Use one of the platforms above or, on macOS or Linux, [build from source](../CONTRIBUTING.md#running-your-build). Source builds require Rust 1.88 or newer.

**The CLI runs, but an agent cannot be configured.** Run `escadre doctor` in your configuration directory. It checks the tools, credentials, hosts, and accounts your configuration needs.

Continue with [Getting started](getting-started.md) to create and run your first agent.

[All documentation](README.md)
