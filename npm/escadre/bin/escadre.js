#!/usr/bin/env node
"use strict";

// Runs the native escadre binary from the package that matches this platform.
const { spawnSync } = require("node:child_process");
const { version } = require("../package.json");

const platform = `${process.platform}-${process.arch}`;
const fromSource = "build it from source: https://github.com/SeyZ/escadre/blob/main/CONTRIBUTING.md#running-your-build";
const packages = {
  "darwin-arm64": "@seyz/escadre-darwin-arm64",
  "darwin-x64": "@seyz/escadre-darwin-x64",
  "linux-arm64": "@seyz/escadre-linux-arm64",
  "linux-x64": "@seyz/escadre-linux-x64",
};

function binary() {
  if (process.env.ESCADRE_BINARY) return process.env.ESCADRE_BINARY;
  const name = packages[platform];
  if (!name) {
    if (process.platform === "win32") {
      fail("escadre runs on macOS and Linux. On Windows, install Node.js and run npm install --global escadre inside WSL 2.");
    }
    fail(`escadre has no prebuilt binary for ${platform}. To run it, ${fromSource}`);
  }
  try {
    return require.resolve(`${name}/bin/escadre`);
  } catch {
    fail(`${name} isn't installed. Run npm install escadre@${version} --include=optional (add --global for a global install), or ${fromSource}`);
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
