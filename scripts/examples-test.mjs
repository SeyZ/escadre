// Tests the GitHub Actions example's comment script with Node alone: no network, no GitHub.
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const require = createRequire(import.meta.url);
const comment = require(join(root, "examples/github-actions/.github/escadre/plan-comment.js"));
const { render } = comment;
const fixture = (name) => readFileSync(join(root, "scripts/fixtures", name), "utf8");
const MARKER = "<!-- escadre plan -->";

const tests = [];
const test = (name, fn) => tests.push([name, fn]);

const plan = (changes, extra = {}) => ({
  version: 1,
  command: "plan",
  offline: true,
  ok: true,
  diagnostics: [],
  changes,
  summary: { create: 0, update: changes.length, destroy: 0 },
  ...extra,
});
const update = (extra) => ({
  agent: "support",
  provider: "hermes",
  action: "update",
  afterCreate: false,
  rights: [],
  listens: [],
  resources: [],
  ...extra,
});

test("renders the example's offline plan as committed", () => {
  assert.equal(render(JSON.parse(fixture("plan.json"))), fixture("plan-comment.md"));
});

test("says where each handover comes from", () => {
  const body = render(plan([update({
    listens: [
      { sign: "+", channel: "help", handover: { agent: "support", provider: "openclaw", host: "ops-1.internal" } },
      { sign: "~", channel: "alerts", handover: { agent: "oncall", provider: "hermes", released: true } },
    ],
  })]));
  assert.ok(body.includes("<code>+ listens help (handover from support on openclaw at ops-1.internal)</code>"), body);
  assert.ok(body.includes("<code>~ listens alerts (handover from oncall on hermes, removed earlier)</code>"), body);
});

test("notes a secret that differs and what wasn't checked", () => {
  const body = render(plan([update({
    resources: [
      { action: "update", label: "CLAUDE.md", host: "ops-1.internal", outside: "secret" },
      { action: "update", label: ".env", outside: "unchecked", unset: ["A", "B"] },
      { action: "update", label: "config.yaml", outside: "unchecked", unset: ["A"] },
    ],
  })]));
  assert.ok(body.includes("<code>~ ops-1.internal:CLAUDE.md (secret value differs)</code>"), body);
  assert.ok(body.includes("<code>~ .env (not checked: A, B aren't set)</code>"), body);
  assert.ok(body.includes("<code>~ config.yaml (not checked: A isn't set)</code>"), body);
});

test("asks for inputs the last apply didn't record", () => {
  const body = render(plan([update({ inputsRecorded: false })]));
  assert.ok(body.includes("<code>? inputs (not recorded by the last apply)</code>"), body);
});

test("fences diagnostics with more backticks than they hold", () => {
  const body = render(plan([], {
    ok: false,
    diagnostics: [{ severity: "error", code: "x/y", message: "a ```` b", agent: "support" }],
  }));
  assert.ok(body.includes("\n`````\n✕ support: a ```` b\n`````\n"), body);
  assert.ok(body.includes("The plan failed, so this pull request can't be applied yet."), body);
});

test("escapes what could break the table or end the comment", () => {
  const body = render(plan([update({
    agent: "a|b",
    resources: [{ action: "update", label: "<!-- x --> & `y`\nz" }],
  })]));
  const rows = body.split("\n").filter((line) => line.startsWith("|"));
  assert.equal(rows.length, 3, "header, rule and one row");
  assert.ok(rows[2].includes("a&#124;b"), rows[2]);
  assert.ok(rows[2].includes("<code>~ &lt;!-- x --&gt; &amp; `y` z</code>"), rows[2]);
  assert.ok(!body.slice(MARKER.length).includes("<!--"), body);
});

test("says when there is no plan", () => {
  assert.equal(render(null), `${MARKER}\n### escadre plan\n\nescadre didn't produce a plan. See the job log.\n`);
});

test("creates its comment, then updates only its own, and writes the summary once a run", async () => {
  const dir = mkdtempSync(join(tmpdir(), "escadre-comment-"));
  const cwd = process.cwd();
  try {
    process.chdir(dir);
    writeFileSync("plan.json", fixture("plan.json"));
    let comments = [];
    const calls = [];
    const github = {
      paginate: async (_list, args) => {
        calls.push(["list", args.issue_number]);
        return comments;
      },
      rest: {
        issues: {
          listComments: () => {},
          createComment: async (args) => calls.push(["create", args.issue_number, args.body]),
          updateComment: async (args) => calls.push(["update", args.comment_id, args.body]),
        },
      },
    };
    let summaries = 0;
    const core = { summary: { addRaw() { return this; }, async write() { summaries += 1; } } };
    const context = { repo: { owner: "acme", repo: "agents" }, issue: { number: 7 } };
    const body = fixture("plan-comment.md");
    await comment({ github, context, core });
    assert.deepEqual(calls, [["list", 7], ["create", 7, body]]);
    assert.equal(summaries, 1);
    comments = [
      { id: 1, user: { login: "someone" }, body: `${MARKER}\nmine` },
      { id: 2, user: { login: "other[bot]" }, body: `${MARKER}\ntheirs` },
      { id: 3, user: { login: "github-actions[bot]" }, body: `${MARKER}\nold` },
    ];
    calls.length = 0;
    await comment({ github, context, core });
    assert.deepEqual(calls, [["list", 7], ["update", 3, body]]);
    assert.equal(summaries, 2);
  } finally {
    process.chdir(cwd);
    rmSync(dir, { recursive: true, force: true });
  }
});

let failed = 0;
for (const [name, fn] of tests) {
  try {
    await fn();
    console.log(`ok - ${name}`);
  } catch (error) {
    failed += 1;
    console.log(`not ok - ${name}\n${error.stack}`);
  }
}
console.log(`${tests.length - failed} of ${tests.length} passed`);
if (failed > 0) process.exit(1);
