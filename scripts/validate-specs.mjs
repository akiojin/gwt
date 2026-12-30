#!/usr/bin/env node
// spec-validate: format and consistency checks for specs/<area>/<id>.md.
// Rules come from specs/core/spec-management.md (FR-001..FR-004, FR-009,
// FR-011, AC-001, AC-002). Only checks that every existing spec file passes
// are enforced here; stricter ones are added after the files are fixed.
//
// Usage: node scripts/validate-specs.mjs [--root <repo>] [file ...]
// With no file, every spec file is checked. With files, only those are
// reported, but ID uniqueness and depends_on still use the whole tree.
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { basename, dirname, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

const HEADINGS = [
  "目的と対象範囲",
  "対象外",
  "用語",
  "振る舞い",
  "機能要件",
  "受け入れ基準",
  "非機能要件",
  "依存仕様",
  "変更履歴",
];
const STATUSES = new Set(["current", "retired"]);

function unquote(value) {
  return value.trim().replace(/^(["'])(.*)\1$/, "$2");
}

/** Reads the fixed front matter keys; lists are block (`- x`) or flow (`[x]`). */
export function parseFrontMatter(text) {
  const match = /^---\r?\n([\s\S]*?)\r?\n---\r?\n/.exec(text);
  if (!match) return null;
  const fields = {};
  let key = null;
  for (const line of match[1].split(/\r?\n/)) {
    const pair = /^([A-Za-z_]+):\s*(.*)$/.exec(line);
    if (pair) {
      key = pair[1];
      const value = pair[2].trim();
      if (value.startsWith("[")) {
        fields[key] = value.replace(/^\[|\]$/g, "").split(",").map(unquote).filter(Boolean);
      } else {
        fields[key] = value === "" ? [] : unquote(value);
      }
      continue;
    }
    const item = /^\s+-\s*(.+)$/.exec(line);
    if (item && key && Array.isArray(fields[key])) fields[key].push(unquote(item[1]));
  }
  return { fields, body: text.slice(match[0].length) };
}

/** Drops fenced code blocks so examples inside them are not read as content. */
export function withoutFences(body) {
  const kept = [];
  let fence = null;
  for (const line of body.split(/\r?\n/)) {
    const mark = /^\s*(```+|~~~+)/.exec(line);
    if (mark && (fence === null || mark[1].startsWith(fence))) {
      fence = fence === null ? mark[1].slice(0, 3) : null;
      continue;
    }
    if (fence === null) kept.push(line);
  }
  return kept;
}

// A title may stand with the ID: `**FR-074（execution lifecycle）**`. The files
// moved from Issues also have `- FR-065:` without the bold.
const CRITERION = "((?:FR|AC|NF|NFR|INV)-[A-Za-z0-9][A-Za-z0-9-]*)";
const DEFINITION = new RegExp(
  `^\\s*[-*]\\s+(?:\\*\\*${CRITERION}(?:\\s*(?:（[^*]*）|\\([^*]*\\))|\\s*[:：])?\\*\\*|${CRITERION}\\s*[:：])`,
);

/** The ID a line of a spec defines (spec-management FR-025), if it does. */
export function definedCriterion(line) {
  const match = DEFINITION.exec(line);
  return match?.[1] ?? match?.[2];
}

function listSpecFiles(specsDir) {
  const files = [];
  if (!existsSync(specsDir)) return files;
  for (const area of readdirSync(specsDir).sort()) {
    const areaDir = join(specsDir, area);
    if (!statSync(areaDir).isDirectory()) continue;
    for (const name of readdirSync(areaDir).sort()) {
      if (name.endsWith(".md")) files.push(join(areaDir, name));
    }
  }
  return files;
}

export function validateSpecs(root, only = []) {
  const specsDir = join(root, "specs");
  const all = listSpecFiles(specsDir);
  const parsed = new Map(all.map((file) => [file, parseFrontMatter(readFileSync(file, "utf8"))]));
  const owners = new Map();
  for (const [file, spec] of parsed) {
    const id = spec?.fields.id;
    if (typeof id === "string") owners.set(id, [...(owners.get(id) ?? []), file]);
  }
  const targets = only.length ? only.map((file) => resolve(file)) : all;
  const problems = [];
  for (const file of targets) {
    const shown = relative(root, file).split(sep).join("/");
    const report = (rule, detail) => problems.push(`${shown}: ${rule}: ${detail}`);
    if (!parsed.has(file)) {
      report("path", "not a spec file at specs/<area>/<id>.md");
      continue;
    }
    const spec = parsed.get(file);
    if (!spec) {
      report("front-matter", "missing YAML front matter");
      continue;
    }
    const { fields, body } = spec;
    const name = basename(file, ".md");
    const area = basename(dirname(file));
    if (fields.id !== name) report("id", `"${fields.id}" does not match the file name "${name}"`);
    if (fields.area !== area) report("area", `"${fields.area}" does not match the folder "${area}"`);
    const sameId = (owners.get(fields.id) ?? []).filter((other) => other !== file);
    if (sameId.length) {
      report("id-unique", `also declared by ${sameId.map((other) => relative(root, other).split(sep).join("/")).join(", ")}`);
    }
    for (const key of ["version", "revision"]) {
      if (!/^\d+$/.test(String(fields[key] ?? ""))) report(key, `"${fields[key]}" is not an integer`);
    }
    if (!STATUSES.has(fields.status)) report("status", `"${fields.status}" is not current or retired`);
    const dependsOn = Array.isArray(fields.depends_on) ? fields.depends_on : [fields.depends_on].filter(Boolean);
    for (const dependency of dependsOn) {
      if (!owners.has(dependency)) report("depends_on", `"${dependency}" is not the id of a spec file`);
    }
    const lines = withoutFences(body);
    const found = lines.map((line) => /^## (.+?)\s*$/.exec(line)?.[1]).filter((heading) => HEADINGS.includes(heading));
    const missing = HEADINGS.filter((heading) => !found.includes(heading));
    if (missing.length) report("headings", `missing ${missing.join("／")}`);
    else if (found.join("\n") !== HEADINGS.join("\n")) report("headings", `out of order or repeated: ${found.join("／")}`);
    const checkbox = lines.findIndex((line) => /^\s*[-*] \[[ xX]\]/.test(line));
    if (checkbox >= 0) report("checkbox", `criteria carry no checkboxes: "${lines[checkbox].trim()}"`);
    const start = lines.findIndex((line) => /^## 非機能要件\s*$/.test(line));
    if (start >= 0) {
      const rest = lines.slice(start + 1);
      const end = rest.findIndex((line) => /^## /.test(line));
      const section = (end < 0 ? rest : rest.slice(0, end)).join("").trim();
      if (!section) report("non-functional", "the section is empty; write the targets or なし");
    }
  }
  return { checked: targets.length, problems };
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2);
  let root = fileURLToPath(new URL("..", import.meta.url));
  const flag = args.indexOf("--root");
  if (flag >= 0) root = resolve(args.splice(flag, 2)[1] ?? "");
  const { checked, problems } = validateSpecs(resolve(root), args);
  for (const problem of problems) console.error(problem);
  if (problems.length) {
    console.error(`spec-validate: ${problems.length} problem(s) in ${checked} file(s)`);
    process.exit(1);
  }
  console.log(`spec-validate: ${checked} file(s) ok`);
}
