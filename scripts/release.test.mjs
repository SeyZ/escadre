import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { checksums, inspectTarball, platforms, releaseVersion, repo, tarballName } from "./release.mjs";

function fixture(t) {
  const root = mkdtempSync(join(tmpdir(), "escadre-publish-test-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const output = join(root, "dist");
  const bin = join(root, "bin");
  const home = join(root, "home");
  for (const directory of [output, bin, home]) mkdirSync(directory);
  const version = releaseVersion();
  const packages = [];
  for (const platform of [...platforms, null]) {
    const directory = platform ? `cli-${platform}` : "escadre";
    const name = platform ? `@seyz/escadre-${platform}` : "escadre";
    const stage = join(root, directory, "package");
    mkdirSync(join(stage, "bin"), { recursive: true });
    copyFileSync(join(repo, "npm", directory, "package.json"), join(stage, "package.json"));
    copyFileSync(join(repo, "LICENSE"), join(stage, "LICENSE"));
    writeFileSync(join(stage, "README.md"), "# Escadre\n");
    if (platform) writeFileSync(join(stage, "bin/escadre"), "fake binary for publication tests\n");
    else {
      writeFileSync(join(stage, "bin/escadre.js"), "// fake launcher for publication tests\n");
      copyFileSync(join(repo, "crates/escadre/schema.json"), join(stage, "schema.json"));
    }
    const path = join(output, tarballName(name, version));
    execFileSync("tar", ["-czf", path, "-C", dirname(stage), ...[
      "package/package.json", "package/LICENSE", "package/README.md",
      ...(platform ? ["package/bin/escadre"] : ["package/bin/escadre.js", "package/schema.json"]),
    ]]);
    if (platform) {
      execFileSync("tar", ["-czf", join(output, `escadre-v${version}-${platform}.tar.gz`),
        "-C", join(stage, "bin"), "escadre", "-C", stage, "LICENSE"]);
    }
    packages.push({ name, path, integrity: `sha512-${createHash("sha512").update(readFileSync(path)).digest("base64")}` });
  }
  const state = join(root, "registry.json");
  writeFileSync(state, JSON.stringify({ packages, published: {}, uploads: [] }));
  const npm = join(bin, "npm");
  writeFileSync(npm, `#!${process.execPath}
const fs = require("node:fs");
const path = process.env.TEST_REGISTRY;
const state = JSON.parse(fs.readFileSync(path, "utf8"));
const [command, value] = process.argv.slice(2);
if (command === "view") {
  let integrity = state.published[value];
  if (integrity && state.delayed) {
    state.views ||= {};
    state.visible ||= {};
    state.views[value] = (state.views[value] || 0) + 1;
    if (state.views[value] === 1) integrity = null;
    else state.visible[value] = true;
    fs.writeFileSync(path, JSON.stringify(state));
  }
  console.log(JSON.stringify(integrity || { error: { code: "E404" } }));
  process.exit(integrity ? 0 : 1);
}
if (command === "publish") {
  const pkg = state.packages.find((pkg) => pkg.path === value);
  if (!pkg) throw new Error("Unexpected tarball: " + value);
  if (pkg.name === "escadre" && state.delayed
    && state.packages.some((p) => p.name !== "escadre" && !state.visible?.[p.name + "@${version}"])) {
    throw new Error("The launcher was published before its native dependencies became available.");
  }
  state.published[pkg.name + "@${version}"] = pkg.integrity;
  state.uploads.push(pkg.name);
  fs.writeFileSync(path, JSON.stringify(state));
  process.exit(0);
}
throw new Error("Unexpected npm command: " + command);
`);
  chmodSync(npm, 0o755);
  return {
    output, version, packages,
    read: () => JSON.parse(readFileSync(state, "utf8")),
    save: (value) => writeFileSync(state, JSON.stringify(value)),
    publish: () => spawnSync(process.execPath, [join(repo, "scripts/release.mjs"), "publish", output], {
      encoding: "utf8",
      env: { PATH: `${bin}:/usr/bin:/bin`, HOME: home, TEST_REGISTRY: state },
    }),
  };
}

test("publishes every native dependency before the launcher and resumes without re-uploading", (t) => {
  const release = fixture(t);
  const first = release.publish();
  assert.equal(first.status, 0, first.stderr);
  assert.deepEqual(release.read().uploads, [...platforms.map((platform) => `@seyz/escadre-${platform}`), "escadre"]);
  const retry = release.publish();
  assert.equal(retry.status, 0, retry.stderr);
  assert.equal(release.read().uploads.length, 5, "a retry must not publish any version twice");
});

test("rejects a conflicting published version before uploading any package", (t) => {
  const release = fixture(t);
  const state = release.read();
  state.published[`escadre@${release.version}`] = "sha512-different-release";
  release.save(state);
  const result = release.publish();
  assert.equal(result.status, 1);
  assert.match(result.stderr, /already published with different contents/);
  assert.deepEqual(release.read().uploads, [], "all packages must be checked before the first upload");
});

test("waits for asynchronously processed native packages before publishing the launcher", (t) => {
  const release = fixture(t);
  release.save({ ...release.read(), delayed: true });
  const result = release.publish();
  assert.equal(result.status, 0, result.stderr);
  assert.equal(release.read().uploads.length, 5);
  assert.equal(release.read().visible[`escadre@${release.version}`], true);
});

test("rejects a native package whose executable was omitted from the tarball", (t) => {
  const release = fixture(t);
  const pkg = release.packages[0];
  const root = dirname(dirname(pkg.path));
  const source = join(root, `cli-${platforms[0]}`);
  execFileSync("tar", ["-czf", pkg.path, "-C", source, "package/package.json", "package/LICENSE", "package/README.md"]);
  assert.throws(() => inspectTarball(pkg.path, pkg.name, release.version), /missing package\/bin\/escadre/);
});

test("checks downloaded artifacts against their existing checksums", (t) => {
  const release = fixture(t);
  checksums(release.output);
  const path = join(release.output, "SHA256SUMS");
  const expected = readFileSync(path, "utf8");
  writeFileSync(path, expected.replace(/^[a-f0-9]/, (digit) => digit === "0" ? "1" : "0"));
  assert.throws(() => checksums(release.output), /do not match SHA256SUMS/);
});
