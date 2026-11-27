// Turns plan.json into one pull request comment, updated on every push.
// Owners are shown as code, so the comment doesn't notify anyone:
// CODEOWNERS already asks them to review.
const fs = require("node:fs");

const MARKER = "<!-- escadre plan -->";
const BOT = "github-actions[bot]";
const SIGNS = { create: "+", update: "~", destroy: "-", delete: "-" };
const NOTES = { changed: "changed outside Escadre", deleted: "deleted outside Escadre", secret: "secret value differs" };
// GitHub refuses a comment over 65,536 characters. This leaves room for the note.
const LIMIT = 65000;
const TOO_LONG = "The plan is too long for a comment. See the job log.";
const HEADER = ["| | Agent | Provider | Owner | Changes |", "|---|---|---|---|---|"];
const NAMED = { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" };

function flat(text) {
  return String(text).replace(/[\r\n]+/g, " ");
}

// HTML, the table's pipes, and what Markdown reads inside <code> tags (links, emphasis, issue
// references) all become entities, so a name or label shows as plain text.
function esc(text) {
  return flat(text).replace(/[&<>"|`*_[\]()~\\#:!]/g, (c) => NAMED[c] ?? `&#${c.charCodeAt(0)};`);
}

function code(text) {
  return `<code>${esc(text)}</code>`;
}

function fence(lines) {
  const longest = Math.max(2, ...lines.map((l) => Math.max(0, ...(l.match(/`+/g) ?? []).map((r) => r.length))));
  return "`".repeat(longest + 1);
}

function note(resource) {
  if (resource.outside === "unchecked") {
    const names = resource.unset ?? [];
    return ` (not checked: ${names.join(", ")} ${names.length > 1 ? "aren't" : "isn't"} set)`;
  }
  return resource.outside ? ` (${NOTES[resource.outside]})` : "";
}

function where(diagnostic) {
  const { agent, host } = diagnostic;
  if (agent && host) return `${agent} on ${host}: `;
  if (agent) return `${agent}: `;
  if (host) return `${host}: `;
  return "";
}

function lines(change) {
  const out = [];
  for (const o of change.ownership ?? []) {
    out.push(`${o.sign} ${o.key} ${o.value}` + (o.was ? ` (was ${o.was})` : ""));
  }
  for (const r of change.rights ?? []) {
    out.push(`${r.sign} ${r.level} ${r.right}`);
  }
  for (const l of change.listens ?? []) {
    const h = l.handover;
    const from = h ? ` (handover from ${h.agent} on ${h.provider}${h.host ? ` at ${h.host}` : ""}${h.released ? ", removed earlier" : ""})` : "";
    out.push(`${l.sign} listens ${l.channel}${from}`);
  }
  for (const key of change.inputs ?? []) {
    out.push(`~ ${key}`);
  }
  if (change.inputsRecorded === false) {
    out.push("? inputs (not recorded by the last apply)");
  }
  if (change.action === "update") {
    for (const r of change.resources ?? []) {
      out.push(`${SIGNS[r.action]} ${r.host ? r.host + ":" : ""}${r.label}${note(r)}`);
    }
  }
  return out;
}

function render(doc) {
  const out = [MARKER, "### escadre plan", ""];
  if (doc === null) {
    out.push("escadre didn't produce a plan. See the job log.");
    return out.join("\n") + "\n";
  }
  if (doc.diagnostics.length > 0) {
    const text = [];
    for (const d of doc.diagnostics) {
      text.push(flat(`${d.severity === "error" ? "✕" : "!"} ${where(d)}${d.message}`));
      if (d.fix) text.push(flat(`  → ${d.fix}`));
    }
    const f = fence(text);
    out.push(f, ...text, f, "");
  }
  const changes = doc.changes ?? [];
  if (!doc.ok) {
    out.push("The plan failed, so this pull request can't be applied yet.");
  } else if (changes.length === 0) {
    out.push("No changes. escadre.yaml matches the recorded state.");
  } else {
    out.push(...HEADER);
    for (const c of changes) {
      // A name read from the state can be hidden (null in --json); code() keeps any other name,
      // mentions and links included, as plain text.
      let provider = "another provider";
      if (c.provider != null) provider = code(c.target ? `${c.provider} on ${c.target}` : c.provider);
      const agent = c.agent == null ? "an agent Escadre doesn't show" : code(c.agent);
      const owner = c.owner ? code(c.owner) + (c.audience === "private" ? " (private)" : "") : "none";
      const action = c.afterCreate ? "destroy (after create)" : c.action;
      const details = [esc(action), ...lines(c).map(code)].join("<br>");
      out.push(`| ${SIGNS[c.action]} | ${agent} | ${provider} | ${owner} | ${details} |`);
    }
    const { create, update, destroy } = doc.summary;
    const parts = [];
    if (create) parts.push(`${create} to create`);
    if (update) parts.push(`${update} to update`);
    if (destroy) parts.push(`${destroy} to destroy`);
    out.push("", parts.join(", "));
  }
  if (doc.offline) {
    out.push("", "Offline: compared escadre.yaml with the recorded state only. No host, account or file was read.");
  }
  return out.join("\n") + "\n";
}

// The body, cut at a whole line to fit in a comment, with a note saying so.
function fit(body) {
  if (body.length <= LIMIT) return body;
  const end = `\n\n${TOO_LONG}\n`;
  const kept = [];
  let length = 0;
  let fence = null;
  for (const line of body.split("\n")) {
    // Room for this line, a fence to close and the note.
    const closing = /^`{3,}$/.test(line) ? 0 : (fence ?? line).length + 1;
    if (length + line.length + 1 + closing + end.length > LIMIT) break;
    kept.push(line);
    length += line.length + 1;
    if (/^`{3,}$/.test(line)) fence = fence === null ? line : null;
  }
  // A table cut before its first row goes too, with the blank lines above it.
  if (kept.at(-1) === HEADER[1]) kept.splice(-2);
  while (kept.at(-1) === "") kept.pop();
  if (fence !== null) kept.push(fence);
  return kept.join("\n") + end;
}

module.exports = async function comment({ github, context, core }) {
  let doc = null;
  try {
    doc = JSON.parse(fs.readFileSync("plan.json", "utf8"));
  } catch {
    doc = null;
  }
  const full = render(doc);
  await core.summary.addRaw(full).write();
  const body = fit(full);
  const { owner, repo } = context.repo;
  const issue_number = context.issue.number;
  const comments = await github.paginate(github.rest.issues.listComments, { owner, repo, issue_number, per_page: 100 });
  const previous = comments.find((c) => c.user?.login === BOT && c.body?.startsWith(MARKER));
  if (previous) {
    await github.rest.issues.updateComment({ owner, repo, comment_id: previous.id, body });
  } else {
    await github.rest.issues.createComment({ owner, repo, issue_number, body });
  }
};
module.exports.render = render;
module.exports.fit = fit;
