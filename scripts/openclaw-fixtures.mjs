#!/usr/bin/env node
// Writes the expected outputs of crates/escadre-provider/tests/fixtures/json_keys: each case of
// cases.json parses its input with JSON5.parse, applies the same change json_keys makes, and
// prints the document the way OpenClaw writes its config: JSON.stringify(doc, null, 2) plus "\n".
// Run it once when a case changes, then commit the results; CI only compares against them.
//   JSON5_MODULE=/path/to/node_modules/json5 node scripts/openclaw-fixtures.mjs
import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const require = createRequire(import.meta.url);
const JSON5 = require(process.env.JSON5_MODULE ?? "json5");
const dir = join(dirname(fileURLToPath(import.meta.url)), "../crates/escadre-provider/tests/fixtures/json_keys");

/** Segments of a pointer: keys, or { member, value } selectors. */
function parsePointer(pointer) {
  return pointer.slice(1).split("/").map((raw) => {
    const s = raw.replaceAll("~1", "/").replaceAll("~0", "~");
    const m = /^\[([^=\]]+)=([^\]]*)\]$/.exec(s);
    return m ? { member: m[1], value: m[2] } : s;
  });
}

/** Object keys sorted at every depth, like json_keys::canonical. */
function canonical(value) {
  if (Array.isArray(value)) return value.map(canonical);
  if (value && typeof value === "object") {
    return Object.fromEntries(Object.keys(value).sort().map((k) => [k, canonical(value[k])]));
  }
  return value;
}

const select = (items, { member, value }) => items.findIndex((item) => item && item[member] === value);

function write(doc, segments, value) {
  let node = doc;
  segments.forEach((segment, i) => {
    const last = i === segments.length - 1;
    const fresh = () => (typeof segments[i + 1] === "object" ? [] : {});
    if (typeof segment === "string") {
      if (last) node[segment] = value;
      else node = node[segment] ??= fresh();
    } else {
      let n = select(node, segment);
      if (last) {
        if (n >= 0) node[n] = value;
        else node.unshift(value);
      } else {
        if (n < 0) {
          node.unshift({ [segment.member]: segment.value });
          n = 0;
        }
        node = node[n];
      }
    }
  });
}

const isEmpty = (v) => v && typeof v === "object" && (Array.isArray(v) ? v.length === 0 : Object.keys(v).length === 0);

function remove(node, segments) {
  const [segment, ...below] = segments;
  if (typeof segment === "string") {
    if (!(segment in node)) return false;
    if (below.length === 0) return delete node[segment];
    if (!remove(node[segment], below)) return false;
    if (isEmpty(node[segment])) delete node[segment];
    return true;
  }
  const n = select(node, segment);
  if (n < 0) return false;
  if (below.length === 0) node.splice(n, 1);
  else if (!remove(node[n], below)) return false;
  else if (isEmpty(node[n])) node.splice(n, 1);
  return true;
}

const cases = JSON.parse(readFileSync(join(dir, "cases.json"), "utf8"));
for (const c of cases) {
  const text = readFileSync(join(dir, c.input), "utf8");
  const doc = text.trim() === "" ? {} : JSON5.parse(text);
  const segments = parsePointer(c.at);
  if (c.op === "write") write(doc, segments, canonical(c.value));
  else remove(doc, segments);
  writeFileSync(join(dir, `${c.name}.expected.json`), `${JSON.stringify(doc, null, 2)}\n`);
}
