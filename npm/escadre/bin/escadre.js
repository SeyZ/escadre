#!/usr/bin/env node
"use strict";

// Runs the native escadre binary from the package that matches this platform.
const { spawnSync } = require("node:child_process");

const platform = `${process.platform}-${process.arch}`;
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
    fail(`escadre has no prebuilt binary for ${platform}. Install it from source with: cargo install escadre`);
  }
  try {
    return require.resolve(`${name}/bin/escadre`);
  } catch {
    fail(`${name} isn't installed. Reinstall escadre, or install it from source with: cargo install escadre`);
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
