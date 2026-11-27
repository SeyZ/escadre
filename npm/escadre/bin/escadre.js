#!/usr/bin/env node
"use strict";

// Runs the native escadre binary from the package that matches this platform.
const { spawnSync } = require("node:child_process");

const platform = `${process.platform}-${process.arch}`;
const fromSource = "build it from source: https://github.com/escadre/escadre/blob/main/CONTRIBUTING.md#running-your-build";
const packages = {
  "darwin-arm64": "@escadre/cli-darwin-arm64",
  "darwin-x64": "@escadre/cli-darwin-x64",
  "linux-arm64": "@escadre/cli-linux-arm64",
  "linux-x64": "@escadre/cli-linux-x64",
};

function binary() {
  if (process.env.ESCADRE_BINARY) return process.env.ESCADRE_BINARY;
  const name = packages[platform];
  if (!name) {
    fail(`escadre has no prebuilt binary for ${platform}. To run it, ${fromSource}`);
  }
  try {
    return require.resolve(`${name}/bin/escadre`);
  } catch {
    fail(`${name} isn't installed. Reinstall escadre, or ${fromSource}`);
  }
}

function fail(message) {
  process.stderr.write(`${message}\n`);
  process.exit(1);
}

const result = spawnSync(binary(), process.argv.slice(2), { stdio: "inherit" });
if (result.error) fail(result.error.message);
if (result.signal) process.kill(process.pid, result.signal);
process.exit(result.status ?? 1);
