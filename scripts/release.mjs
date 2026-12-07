#!/usr/bin/env node
// Build the exact npm tarballs used by package tests, CI, and publication.
import { createHash } from "node:crypto";
import { execFileSync, spawnSync } from "node:child_process";
import { chmodSync, copyFileSync, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

export const repo = resolve(dirname(fileURLToPath(import.meta.url)), "..");
export const platforms = ["darwin-arm64", "darwin-x64", "linux-arm64", "linux-x64"];
const registry = "https://registry.npmjs.org";

function json(path) {
  return JSON.parse(readFileSync(path, "utf8"));
}

function run(command, args, options = {}) {
  return execFileSync(command, args, { encoding: "utf8", maxBuffer: 64 * 1024 * 1024, stdio: ["ignore", "pipe", "inherit"], ...options });
}

export function releaseVersion() {
  const launcher = json(join(repo, "npm/escadre/package.json"));
  const version = launcher.version;
  if (!/^\d+\.\d+\.\d+$/.test(version)) throw new Error("Release versions must be stable x.y.z versions.");
  const cargo = readFileSync(join(repo, "Cargo.toml"), "utf8");
  const rustVersion = cargo.match(/\[workspace\.package\]\s+version = "([^"]+)"/)?.[1];
  if (rustVersion !== version) throw new Error(`Cargo version ${rustVersion} differs from npm ${version}.`);
  const expected = platforms.map((platform) => `@seyz/escadre-${platform}`);
  if (JSON.stringify(Object.keys(launcher.optionalDependencies).sort()) !== JSON.stringify(expected.sort())) {
    throw new Error("The launcher must depend on all four native packages.");
  }
  for (const platform of platforms) {
    const pkg = json(join(repo, `npm/cli-${platform}/package.json`));
    const [os, cpu] = platform.split("-");
    if (pkg.name !== `@seyz/escadre-${platform}` || pkg.version !== version
      || launcher.optionalDependencies[pkg.name] !== version
      || pkg.os?.join() !== os || pkg.cpu?.join() !== cpu) {
      throw new Error(`Package metadata does not match this release: ${platform}.`);
    }
  }
  return version;
}

export function tarballName(name, version) {
  return `${name.replace(/^@/, "").replaceAll("/", "-")}-${version}.tgz`;
}

function stage(directory, output, prepare) {
  const temp = mkdtempSync(join(tmpdir(), "escadre-release-"));
  try {
    const staged = join(temp, "package");
    cpSync(join(repo, directory), staged, { recursive: true });
    copyFileSync(join(repo, "LICENSE"), join(staged, "LICENSE"));
    prepare(staged);
    mkdirSync(output, { recursive: true });
    const packed = JSON.parse(run("npm", ["pack", "--json", "--ignore-scripts", "--pack-destination", output], { cwd: staged }));
    if (packed.length !== 1) throw new Error("Expected one npm tarball.");
    return join(output, packed[0].filename);
  } finally {
    rmSync(temp, { recursive: true, force: true });
  }
}

export function packLauncher(output) {
  const version = releaseVersion();
  return stage("npm/escadre", resolve(output), (staged) => {
    copyFileSync(join(repo, "crates/escadre/schema.json"), join(staged, "schema.json"));
    const homepage = json(join(staged, "package.json")).homepage.replace(/#.*$/, "");
    const readme = readFileSync(join(repo, "README.md"), "utf8")
      .replace(/(\[[^\]]*\]\()((?![a-z]+:|#)[^)\s]+)(\))/gi,
        (_, start, path, end) => `${start}${homepage}/blob/v${version}/${path}${end}`)
      .replace(/(src|srcset)="([^":]+)"/g,
        (_, attribute, path) => `${attribute}="${homepage}/raw/v${version}/${path}"`);
    writeFileSync(join(staged, "README.md"), readme);
  });
}

export function packNative(platform, binary, output) {
  const version = releaseVersion();
  if (!platforms.includes(platform)) throw new Error(`Unsupported release platform: ${platform}.`);
  if (platform !== `${process.platform}-${process.arch}`) throw new Error(`Build and smoke-test ${platform} on its native runner.`);
  binary = resolve(binary);
  output = resolve(output);
  if (run(binary, ["--version"]).trim() !== `escadre ${version}`) throw new Error("The binary has the wrong version.");
  const tarball = stage(`npm/cli-${platform}`, output, (staged) => {
    mkdirSync(join(staged, "bin"), { recursive: true });
    copyFileSync(binary, join(staged, "bin/escadre"));
    chmodSync(join(staged, "bin/escadre"), 0o755);
    writeFileSync(join(staged, "README.md"), `# Escadre for ${platform}\n\nNative binary for [Escadre](https://github.com/SeyZ/escadre).\n\nInstall the CLI with \`npm install --global escadre\`. npm selects this package automatically.\n`);
  });
  const temp = mkdtempSync(join(tmpdir(), "escadre-binary-"));
  try {
    copyFileSync(binary, join(temp, "escadre"));
    chmodSync(join(temp, "escadre"), 0o755);
    copyFileSync(join(repo, "LICENSE"), join(temp, "LICENSE"));
    run("tar", ["-czf", join(output, `escadre-v${version}-${platform}.tar.gz`), "-C", temp, "escadre", "LICENSE"]);
  } finally {
    rmSync(temp, { recursive: true, force: true });
  }
  return tarball;
}

export function inspectTarball(path, expectedName, version) {
  const pkg = JSON.parse(run("tar", ["-xOf", path, "package/package.json"]));
  if (pkg.name !== expectedName || pkg.version !== version) throw new Error(`Unexpected package in ${path}.`);
  const files = run("tar", ["-tzf", path]).trim().split("\n");
  const required = ["package/package.json", "package/LICENSE", "package/README.md"];
  if (expectedName === "escadre") required.push("package/bin/escadre.js", "package/schema.json");
  else required.push("package/bin/escadre");
  for (const file of required) {
    if (!files.includes(file)) throw new Error(`${path} is missing ${file}.`);
  }
  if (files.some((file) => !required.includes(file))) throw new Error(`Unexpected files in ${path}: ${files.join(", ")}.`);
  const directory = expectedName === "escadre" ? "escadre" : expectedName.split("/")[1].replace(/^escadre-/, "cli-");
  const source = json(join(repo, "npm", directory, "package.json"));
  if (JSON.stringify(pkg) !== JSON.stringify(source)) throw new Error(`Packed metadata differs from the source: ${expectedName}.`);
  return { name: expectedName, path, integrity: `sha512-${createHash("sha512").update(readFileSync(path)).digest("base64")}` };
}

export function verifyRelease(output) {
  const version = releaseVersion();
  const names = [...platforms.map((platform) => `@seyz/escadre-${platform}`), "escadre"];
  return names.map((name) => inspectTarball(join(output, tarballName(name, version)), name, version));
}

export function checksums(output) {
  verifyRelease(output);
  const version = releaseVersion();
  const archives = platforms.map((platform) => `escadre-v${version}-${platform}.tar.gz`);
  const tarballs = [...platforms.map((platform) => tarballName(`@seyz/escadre-${platform}`, version)), tarballName("escadre", version)];
  const expected = [...archives, ...tarballs].sort();
  const actual = readdirSync(output).filter((name) => name !== "SHA256SUMS").sort();
  if (JSON.stringify(actual) !== JSON.stringify(expected)) throw new Error("The release must contain exactly five npm packages and four binary archives.");
  for (const platform of platforms) {
    const archive = join(output, `escadre-v${version}-${platform}.tar.gz`);
    const native = join(output, tarballName(`@seyz/escadre-${platform}`, version));
    const binary = run("tar", ["-xOf", archive, "escadre"], { encoding: "buffer" });
    const packed = run("tar", ["-xOf", native, "package/bin/escadre"], { encoding: "buffer" });
    if (!binary.equals(packed)) throw new Error(`Standalone and npm binaries differ for ${platform}.`);
  }
  const lines = expected.map((name) => `${createHash("sha256").update(readFileSync(join(output, name))).digest("hex")}  ${name}\n`);
  const checksumFile = join(output, "SHA256SUMS");
  if (existsSync(checksumFile) && readFileSync(checksumFile, "utf8") !== lines.join("")) {
    throw new Error("Release artifacts do not match SHA256SUMS.");
  }
  writeFileSync(checksumFile, lines.join(""));
}

function publishedIntegrity(name, version) {
  const result = spawnSync("npm", ["view", `${name}@${version}`, "dist.integrity", "--json", "--registry", registry], { encoding: "utf8" });
  if (result.error) throw result.error;
  let data;
  try {
    data = JSON.parse(result.stdout);
  } catch {
    throw new Error(`Could not read npm metadata for ${name}: ${result.stderr}`);
  }
  if (result.status === 0 && typeof data === "string") return data;
  if (data?.error?.code === "E404") return null;
  throw new Error(`npm metadata request failed for ${name}: ${result.stderr}`);
}

async function waitForPackages(packages, version) {
  const deadline = Date.now() + 15 * 60 * 1000;
  let pending = packages;
  let attempt = 0;
  while (pending.length) {
    pending = pending.filter((pkg) => {
      const integrity = publishedIntegrity(pkg.name, version);
      if (integrity && integrity !== pkg.integrity) {
        throw new Error(`${pkg.name}@${version} appeared with different contents.`);
      }
      return !integrity;
    });
    if (!pending.length) return;
    const names = pending.map((pkg) => `${pkg.name}@${version}`).join(", ");
    if (Date.now() >= deadline) {
      throw new Error(`Still waiting for npm to process ${names}. Check registry availability before retrying with the same tarballs.`);
    }
    if (attempt++ % 6 === 0) console.log(`Waiting for npm to process ${names}.`);
    await new Promise((resolve) => setTimeout(resolve, 5000));
  }
}

export async function publishRelease(output) {
  const version = releaseVersion();
  const packages = verifyRelease(output);
  // Check every existing version before publishing anything. A retry must never replace bytes.
  const pending = packages.filter((pkg) => {
    const existing = publishedIntegrity(pkg.name, version);
    if (existing && existing !== pkg.integrity) throw new Error(`${pkg.name}@${version} is already published with different contents.`);
    return !existing;
  });
  // npm can process uploads asynchronously. Wait for all native dependencies
  // to become available before exposing the launcher.
  const batches = [pending.filter((pkg) => pkg.name !== "escadre"), pending.filter((pkg) => pkg.name === "escadre")];
  for (const batch of batches) {
    for (const pkg of batch) {
      console.log(`Publishing ${pkg.name}@${version}`);
      run("npm", ["publish", pkg.path, "--access", "public", "--tag", "latest", "--registry", registry], { stdio: "inherit" });
    }
    await waitForPackages(batch, version);
  }
  console.log(`All five packages for Escadre ${version} are published and verified.`);
}

async function main() {
  const [command, ...args] = process.argv.slice(2);
  switch (command) {
    case "check":
      console.log(releaseVersion());
      break;
    case "native":
      if (args.length !== 3) throw new Error("Usage: release.mjs native <platform> <binary> <output>");
      console.log(packNative(...args));
      break;
    case "launcher":
      if (args.length !== 1) throw new Error("Usage: release.mjs launcher <output>");
      console.log(packLauncher(args[0]));
      break;
    case "verify":
      if (args.length !== 1) throw new Error("Usage: release.mjs verify <output>");
      checksums(args[0]);
      console.log("Verified all release artifacts and wrote SHA256SUMS.");
      break;
    case "publish":
      if (args.length !== 1) throw new Error("Usage: release.mjs publish <output>");
      await publishRelease(resolve(args[0]));
      break;
    default:
      throw new Error("Usage: release.mjs <check|native|launcher|verify|publish>");
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  main().catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
}
