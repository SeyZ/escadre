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
  assert.ok(body.includes("<code>+ listens help &#40;handover from support on openclaw at ops-1.internal&#41;</code>"), body);
  assert.ok(body.includes("<code>&#126; listens alerts &#40;handover from oncall on hermes, removed earlier&#41;</code>"), body);
});

test("notes a secret that differs and what wasn't checked", () => {
  const body = render(plan([update({
    resources: [
      { action: "update", label: "CLAUDE.md", host: "ops-1.internal", outside: "secret" },
      { action: "update", label: ".env", outside: "unchecked", unset: ["A", "B"] },
      { action: "update", label: "config.yaml", outside: "unchecked", unset: ["A"] },
    ],
  })]));
  assert.ok(body.includes("<code>&#126; ops-1.internal&#58;CLAUDE.md &#40;secret value differs&#41;</code>"), body);
  assert.ok(body.includes("<code>&#126; .env &#40;not checked&#58; A, B aren't set&#41;</code>"), body);
  assert.ok(body.includes("<code>&#126; config.yaml &#40;not checked&#58; A isn't set&#41;</code>"), body);
});

test("asks for inputs the last apply didn't record", () => {
  const body = render(plan([update({ inputsRecorded: false })]));
  assert.ok(body.includes("<code>? inputs &#40;not recorded by the last apply&#41;</code>"), body);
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
  assert.ok(rows[2].includes("<code>&#126; &lt;&#33;-- x --&gt; &amp; &#96;y&#96; z</code>"), rows[2]);
  assert.ok(!body.slice(MARKER.length).includes("<!--"), body);
});

test("keeps Markdown in names and labels from turning into links or bold text", () => {
  const body = render(plan([update({
    agent: "**b**",
    resources: [{ action: "update", label: "[x](https://e) _i_ ~s~ #1 ![p] \\" }],
  })]));
  const row = body.split("\n").find((line) => line.startsWith("| ~ |"));
  assert.ok(row.includes("| <code>&#42;&#42;b&#42;&#42;</code> |"), row);
  assert.ok(row.includes("<code>&#126; &#91;x&#93;&#40;https&#58;//e&#41; &#95;i&#95; &#126;s&#126; &#35;1 &#33;&#91;p&#93; &#92;</code>"), row);
  for (const c of "*_[]()~\\#:!`") {
    assert.ok(!row.slice("| ~ |".length).replace(/&#\d+;/g, "").includes(c), `${c} in ${row}`);
  }
});

test("shows agent and provider names as code, so mentions and links stay plain text", () => {
  const body = render(plan([update({ agent: "@octocat www.example.com", provider: "@team/x", target: "#1" })]));
  const row = body.split("\n").find((line) => line.startsWith("| ~ |"));
  assert.ok(row.includes("| <code>@octocat www.example.com</code> |"), row);
  assert.ok(row.includes("| <code>@team/x on &#35;1</code> |"), row);
});

test("names an agent the plan doesn't show", () => {
  const body = render(plan([update({ agent: null, provider: null })]));
  const row = body.split("\n").find((line) => line.startsWith("| ~ |"));
  assert.ok(row.includes("| an agent Escadre doesn't show | another provider |"), row);
});

const TOO_LONG = "The plan is too long for a comment. See the job log.";
const LIMIT = 65536;

test("cuts a plan too long for a comment at a whole row and says so", () => {
  const many = Array.from({ length: 3000 }, (_, i) => update({ agent: `agent-${i}`, resources: [{ action: "update", label: "x".repeat(40) }] }));
  const body = render(plan(many));
  assert.ok(body.length > LIMIT, "the test plan must be too long");
  const cut = comment.fit(body);
  assert.ok(cut.length <= 65000, cut.length);
  assert.ok(cut.startsWith(`${MARKER}\n### escadre plan\n`), cut.slice(0, 80));
  assert.ok(cut.endsWith(`\n\n${TOO_LONG}\n`), cut.slice(-200));
  const rows = cut.split("\n").filter((line) => line.startsWith("| ~ |"));
  assert.ok(rows.length > 0 && rows.every((row) => row.endsWith(" |")), "whole rows only");
  assert.ok(body.startsWith(cut.slice(0, cut.length - TOO_LONG.length - 2)), "a prefix of the plan");
  assert.equal(comment.fit(render(plan([update({})]))), render(plan([update({})])), "a short plan stays whole");
});

test("leaves no header-only table when the first row doesn't fit", () => {
  const body = render(plan([update({ agent: "a".repeat(70000) })]));
  assert.ok(body.length > LIMIT, "the test plan must be too long");
  assert.equal(comment.fit(body), `${MARKER}\n### escadre plan\n\n${TOO_LONG}\n`);
  const diagnostics = [{ severity: "warning", code: "x/y", message: "check this" }];
  assert.equal(
    comment.fit(render(plan([update({ agent: "a".repeat(70000) })], { diagnostics }))),
    `${MARKER}\n### escadre plan\n\n\`\`\`\n! check this\n\`\`\`\n\n${TOO_LONG}\n`,
  );
});

test("closes the diagnostics fence when the cut falls inside it", () => {
  const diagnostics = Array.from({ length: 2000 }, (_, i) => ({ severity: "warning", code: "x/y", message: `warning ${i} ${"w".repeat(60)}` }));
  const cut = comment.fit(render(plan([], { ok: false, diagnostics })));
  assert.ok(cut.length <= 65000, cut.length);
  const fences = cut.split("\n").filter((line) => /^`{3,}$/.test(line));
  assert.equal(fences.length, 2, "opened and closed");
  assert.ok(cut.endsWith(`\n\`\`\`\n\n${TOO_LONG}\n`), cut.slice(-200));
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
    // A plan too long for a comment is posted cut.
    const many = Array.from({ length: 3000 }, (_, i) => update({ agent: `agent-${i}`, resources: [{ action: "update", label: "x".repeat(40) }] }));
    writeFileSync("plan.json", JSON.stringify(plan(many)));
    calls.length = 0;
    await comment({ github, context, core });
    assert.equal(calls[1][0], "update");
    assert.ok(calls[1][2].length <= 65000 && calls[1][2].endsWith(`${TOO_LONG}\n`), calls[1][2].slice(-100));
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
