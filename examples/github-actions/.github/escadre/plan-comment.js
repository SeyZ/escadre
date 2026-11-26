// Turns plan.json into one pull request comment, updated on every push.
// Owners are shown as code, so the comment doesn't notify anyone:
// CODEOWNERS already asks them to review.
const fs = require("node:fs");

const MARKER = "<!-- escadre plan -->";
const BOT = "github-actions[bot]";
const SIGNS = { create: "+", update: "~", destroy: "-", delete: "-" };
const NOTES = { changed: "changed outside Escadre", deleted: "deleted outside Escadre", secret: "secret value differs" };

function flat(text) {
  return String(text).replace(/[\r\n]+/g, " ");
}

function esc(text) {
  return flat(text)
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("|", "&#124;");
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
    out.push("| | Agent | Provider | Owner | Changes |", "|---|---|---|---|---|");
    for (const c of changes) {
      const provider = c.target ? `${c.provider} on ${c.target}` : c.provider;
      const owner = c.owner ? code(c.owner) + (c.audience === "private" ? " (private)" : "") : "none";
      const action = c.afterCreate ? "destroy (after create)" : c.action;
      const details = [esc(action), ...lines(c).map(code)].join("<br>");
      out.push(`| ${SIGNS[c.action]} | ${esc(c.agent)} | ${esc(provider)} | ${owner} | ${details} |`);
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

module.exports = async function comment({ github, context, core }) {
  let doc = null;
  try {
    doc = JSON.parse(fs.readFileSync("plan.json", "utf8"));
  } catch {
    doc = null;
  }
  const body = render(doc);
  await core.summary.addRaw(body).write();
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
