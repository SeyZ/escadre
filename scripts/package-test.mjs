#!/usr/bin/env node
// Packs the npm launcher and this platform's binary package, installs both into a temp project and
// checks that the installed escadre runs. Then checks a `cargo install --path` build the same way.
import { spawnSync } from "node:child_process";
import { chmodSync, copyFileSync, cpSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const repo = join(dirname(fileURLToPath(import.meta.url)), "..");
const launcher = JSON.parse(readFileSync(join(repo, "npm/escadre/package.json"), "utf8"));
const platform = `${process.platform}-${process.arch}`;
const platformName = `@escadre/cli-${platform}`;
const platformDir = join(repo, "npm", `cli-${platform}`);
const example = join(repo, "examples/basic/escadre.yaml");
const temp = mkdtempSync(join(tmpdir(), "escadre-package-"));
const home = join(temp, "home");
mkdirSync(home);
// A codex agent, named the long way, so the installed binary proves it ships the codex provider.
const codex = join(temp, "codex");
mkdirSync(codex);
writeFileSync(join(codex, "reviewer.md"), "Review pull requests.\n");
writeFileSync(
  join(codex, "escadre.yaml"),
  'agents:\n  reviewer:\n    provider: "@escadre/codex"\n    workspace: ./ws\n    role: ./reviewer.md\n    rights:\n      allow: [files.read]\n      deny: [shell]\n',
);
// An openclaw agent listening to a channel, so the installed binary proves it ships the openclaw provider.
const openclaw = join(temp, "openclaw");
mkdirSync(openclaw);
writeFileSync(join(openclaw, "support.md"), "Answer support questions.\n");
writeFileSync(
  join(openclaw, "escadre.yaml"),
  "channels:\n  alerts:\n    type: telegram\n    token: ${ALERTS_BOT_TOKEN}\nagents:\n  support:\n    provider: openclaw\n    workspace: ./ws\n    role: ./support.md\n    listens: [alerts]\n",
);
// A hermes agent listening to a channel, so the installed binary proves it ships the hermes provider.
const hermes = join(temp, "hermes");
mkdirSync(hermes);
writeFileSync(join(hermes, "support.md"), "Answer support questions.\n");
writeFileSync(
  join(hermes, "escadre.yaml"),
  "channels:\n  help:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\n    users: [U024BE7LH]\nagents:\n  support:\n    provider: hermes\n    role: ./support.md\n    listens: [help]\n",
);
// A claude-managed-agents agent, so the installed binary proves it ships that provider. validate
// never reads its key and sends nothing.
const managed = join(temp, "managed");
mkdirSync(managed);
writeFileSync(join(managed, "researcher.md"), "Research questions.\n");
writeFileSync(
  join(managed, "escadre.yaml"),
  "agents:\n  researcher:\n    provider: claude-managed-agents\n    model: claude-opus-5-5\n    role: ./researcher.md\n",
);
// A gemini-cli agent, named the long way, so the installed binary proves it ships the gemini-cli
// provider. Like the others it's only validated: validate reads no settings file and runs nothing.
const gemini = join(temp, "gemini-cli");
mkdirSync(gemini);
writeFileSync(join(gemini, "reviewer.md"), "Review pull requests.\n");
writeFileSync(
  join(gemini, "escadre.yaml"),
  'agents:\n  reviewer:\n    provider: "@escadre/gemini-cli"\n    workspace: ./ws\n    role: ./reviewer.md\n    rights:\n      ask: [files.write]\n',
);
// A cursor agent, named the long way, so the installed binary proves it ships the cursor provider.
// It's only validated too: validate reads no Cursor config and never runs agent.
const cursor = join(temp, "cursor");
mkdirSync(cursor);
writeFileSync(join(cursor, "reviewer.md"), "Review pull requests.\n");
writeFileSync(
  join(cursor, "escadre.yaml"),
  'agents:\n  reviewer:\n    provider: "@escadre/cursor"\n    workspace: ./ws\n    role: ./reviewer.md\n    rights:\n      ask: [shell]\n',
);
// An opencode agent, named the long way, so the installed binary proves it ships the opencode
// provider. It's only validated too: validate reads no OpenCode config and never runs opencode.
const opencode = join(temp, "opencode");
mkdirSync(opencode);
writeFileSync(join(opencode, "reviewer.md"), "Review pull requests.\n");
writeFileSync(
  join(opencode, "escadre.yaml"),
  'agents:\n  reviewer:\n    provider: "@escadre/opencode"\n    workspace: ./ws\n    role: ./reviewer.md\n    rights:\n      deny: [shell]\n',
);
// A pi agent, named the long way, so the installed binary proves it ships the pi provider. Pi
// never asks, so it allows what it runs, as its starter does. It's only validated too: validate
// reads no Pi settings and never runs pi.
const pi = join(temp, "pi");
mkdirSync(pi);
writeFileSync(join(pi, "reviewer.md"), "Review pull requests.\n");
writeFileSync(
  join(pi, "escadre.yaml"),
  'agents:\n  reviewer:\n    provider: "@escadre/pi"\n    workspace: ./ws\n    role: ./reviewer.md\n    rights:\n      allow: [files.read, files.write, shell]\n',
);
// A kimi agent, named the long way, so the installed binary proves it ships the kimi provider.
// Kimi has no starter, so the agent only denies shell. It's only validated too: validate reads no
// Kimi settings and never runs kimi.
const kimi = join(temp, "kimi");
mkdirSync(kimi);
writeFileSync(join(kimi, "reviewer.md"), "Review pull requests.\n");
writeFileSync(
  join(kimi, "escadre.yaml"),
  'agents:\n  reviewer:\n    provider: "@escadre/kimi"\n    workspace: ./ws\n    role: ./reviewer.md\n    rights:\n      deny: [shell]\n',
);
// A grok-build agent, named the long way, so the installed binary proves it ships the grok-build
// provider. It allows reads and web searches, as its starter does: Grok Build runs web searches
// without asking. It's only validated too: validate reads no Grok Build settings and never runs
// grok.
const grok = join(temp, "grok-build");
mkdirSync(grok);
writeFileSync(join(grok, "reviewer.md"), "Review pull requests.\n");
writeFileSync(
  join(grok, "escadre.yaml"),
  'agents:\n  reviewer:\n    provider: "@escadre/grok-build"\n    workspace: ./ws\n    role: ./reviewer.md\n    rights:\n      allow: [files.read, web.search]\n',
);

function fail(message) {
  console.error(`package test failed: ${message}`);
  process.exit(1);
}

function run(command, args, options = {}) {
  const result = spawnSync(command, args, { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"], ...options });
  if (result.error) fail(`${command}: ${result.error.message}`);
  return result;
}

function must(command, args, options = {}) {
  const result = run(command, args, options);
  if (result.status !== 0) fail(`${command} ${args.join(" ")} exited with ${result.status}\n${result.stdout}${result.stderr}`);
  return result;
}

function expect(label, result, status, stdout) {
  if (result.status !== status || (stdout !== undefined && result.stdout !== stdout)) {
    fail(`${label}: expected exit ${status} and ${JSON.stringify(stdout)}, got ${result.status} and ${JSON.stringify(result.stdout)}\n${result.stderr}`);
  }
}

/** Runs the installed escadre the way a user would, with a fresh home. */
function check(label, binary, extraEnv = {}) {
  const env = { ...process.env, HOME: home, NO_COLOR: "1", ...extraEnv };
  delete env.CLAUDE_CONFIG_DIR;
  delete env.CODEX_HOME;
  delete env.OPENCLAW_CONFIG_PATH;
  delete env.OPENCLAW_STATE_DIR;
  delete env.OPENCLAW_PROFILE;
  delete env.HERMES_HOME;
  delete env.ANTHROPIC_API_KEY;
  delete env.GEMINI_CLI_SYSTEM_SETTINGS_PATH;
  delete env.CURSOR_CONFIG_DIR;
  delete env.XDG_CONFIG_HOME;
  delete env.OPENCODE_CONFIG;
  delete env.OPENCODE_CONFIG_DIR;
  delete env.OPENCODE_CONFIG_CONTENT;
  delete env.OPENCODE_DISABLE_CLAUDE_CODE_PROMPT;
  delete env.PI_CODING_AGENT_DIR;
  delete env.KIMI_CODE_HOME;
  delete env.GROK_HOME;
  delete env.GROK_CONFIG;
  delete env.GROK_CONFIG_PATH;
  delete env.GROK_SANDBOX;
  expect(`${label} --version`, run(binary, ["--version"], { env }), 0, `escadre ${launcher.version}\n`);
  expect(`${label} validate`, run(binary, ["validate", "--config", example], { env }), 0, "\n  ✓ escadre.yaml is valid (1 agent)\n");
  expect(`${label} validate (codex)`, run(binary, ["validate", "--config", join(codex, "escadre.yaml")], { env }), 0, "\n  ✓ escadre.yaml is valid (1 agent)\n");
  expect(`${label} validate (openclaw)`, run(binary, ["validate", "--config", join(openclaw, "escadre.yaml")], { env }), 0, "\n  ✓ escadre.yaml is valid (1 agent)\n");
  expect(`${label} validate (hermes)`, run(binary, ["validate", "--config", join(hermes, "escadre.yaml")], { env }), 0, "\n  ✓ escadre.yaml is valid (1 agent)\n");
  expect(`${label} validate (claude-managed-agents)`, run(binary, ["validate", "--config", join(managed, "escadre.yaml")], { env }), 0, "\n  ✓ escadre.yaml is valid (1 agent)\n");
  expect(`${label} validate (gemini-cli)`, run(binary, ["validate", "--config", join(gemini, "escadre.yaml")], { env }), 0, "\n  ✓ escadre.yaml is valid (1 agent)\n");
  expect(`${label} validate (cursor)`, run(binary, ["validate", "--config", join(cursor, "escadre.yaml")], { env }), 0, "\n  ✓ escadre.yaml is valid (1 agent)\n");
  expect(`${label} validate (opencode)`, run(binary, ["validate", "--config", join(opencode, "escadre.yaml")], { env }), 0, "\n  ✓ escadre.yaml is valid (1 agent)\n");
  expect(`${label} validate (pi)`, run(binary, ["validate", "--config", join(pi, "escadre.yaml")], { env }), 0, "\n  ✓ escadre.yaml is valid (1 agent)\n");
  expect(`${label} validate (kimi)`, run(binary, ["validate", "--config", join(kimi, "escadre.yaml")], { env }), 0, "\n  ✓ escadre.yaml is valid (1 agent)\n");
  expect(`${label} validate (grok-build)`, run(binary, ["validate", "--config", join(grok, "escadre.yaml")], { env }), 0, "\n  ✓ escadre.yaml is valid (1 agent)\n");
  expect(`${label} validate (missing config)`, run(binary, ["validate", "--config", join(temp, "missing.yaml")], { env }), 1);
}

if (!existsSync(platformDir)) fail(`there's no npm/cli-${platform} package`);
must("cargo", ["build", "--release", "--locked", "-p", "escadre"], { cwd: repo, stdio: ["ignore", "inherit", "inherit"] });
// Cargo builds into CARGO_TARGET_DIR when it is set, relative to the repository.
const binary = join(resolve(repo, process.env.CARGO_TARGET_DIR || "target"), "release/escadre");

// Stage the two packages as they would be published. Only this platform's binary package is built,
// so the launcher keeps only that optional dependency and the install stays offline.
const stage = join(temp, "stage");
cpSync(join(repo, "npm/escadre"), join(stage, "escadre"), { recursive: true });
copyFileSync(join(repo, "crates/escadre/schema.json"), join(stage, "escadre/schema.json"));
copyFileSync(join(repo, "README.md"), join(stage, "escadre/README.md"));
const staged = { ...launcher, optionalDependencies: { [platformName]: launcher.optionalDependencies[platformName] } };
writeFileSync(join(stage, "escadre/package.json"), `${JSON.stringify(staged, null, 2)}\n`);
cpSync(platformDir, join(stage, "cli"), { recursive: true });
mkdirSync(join(stage, "cli/bin"), { recursive: true });
copyFileSync(binary, join(stage, "cli/bin/escadre"));
chmodSync(join(stage, "cli/bin/escadre"), 0o755);

const packs = join(temp, "packs");
mkdirSync(packs);
for (const dir of ["escadre", "cli"]) must("npm", ["pack", "--pack-destination", packs], { cwd: join(stage, dir) });
const tarballs = readdirSync(packs).map((name) => join(packs, name));
if (tarballs.length !== 2) fail(`expected 2 tarballs, got ${tarballs.join(", ")}`);

const project = join(temp, "project");
mkdirSync(project);
must("npm", ["init", "-y"], { cwd: project });
must("npm", ["install", "--offline", "--no-audit", "--no-fund", ...tarballs], { cwd: project });
const installed = join(project, "node_modules/.bin/escadre");
check("npm package", installed);
check("npm launcher with ESCADRE_BINARY", installed, { ESCADRE_BINARY: binary });

// Without this platform's package, the launcher tells you how to build Escadre from source.
rmSync(join(project, "node_modules", platformName), { recursive: true, force: true });
const bare = { ...process.env, HOME: home };
delete bare.ESCADRE_BINARY;
const missing = run(installed, ["--version"], { env: bare });
const advice = `${platformName} isn't installed. Reinstall escadre, or build it from source: https://github.com/escadre/escadre/blob/main/CONTRIBUTING.md#running-your-build\n`;
if (missing.status !== 1 || missing.stdout !== "" || missing.stderr !== advice) {
  fail(`launcher without ${platformName}: expected exit 1 and ${JSON.stringify(advice)} on stderr, got ${missing.status} and ${JSON.stringify(missing.stderr)}`);
}

const root = join(temp, "cargo");
must("cargo", ["install", "--path", "crates/escadre", "--root", root, "--locked", "--target-dir", join(repo, "target")], { cwd: repo });
check("cargo install", join(root, "bin/escadre"));

rmSync(temp, { recursive: true, force: true });
console.log("package test passed");
