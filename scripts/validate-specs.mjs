#!/usr/bin/env node
// spec-validate: format and consistency checks for specs/<area>/<id>.json, and for the
// Markdown form of a project that began before.
// Rules come from specs/core/spec-management.md (FR-001..FR-004, FR-009,
// FR-011, AC-001, AC-002). Only checks that every existing spec file passes
// are enforced here; stricter ones are added after the files are fixed.
//
// Usage: node scripts/validate-specs.mjs [--root <repo>] [--base <rev>] [file ...]
// With no file, every spec file is checked. With files, only those are
// reported, but ID uniqueness and depends_on still use the whole tree.
// With --base, what changed since that commit is checked as well: a rule that
// is gone, a number used twice, a rule in the wrong section and a version that
// did not go up (FR-053). A checkout behind the base compares from where it left.
import { spawnSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { basename, dirname, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

import { CRITERION, definedCriterion, jsonProblems, readSpecFile, SPEC_PATH, specName, withoutFences } from "./spec-file.mjs";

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

// The section a new rule of each kind belongs in (FR-004).
const HOME = { FR: "機能要件", AC: "受け入れ基準", NF: "非機能要件", NFR: "非機能要件", INV: "不変条件" };
// A line that starts with a number and has the bold on one side of it only.
const HALF_BOLD = new RegExp(`^\\s*(?:[-*]\\s*)?(?:\\*\\*${CRITERION}(?![^*]*\\*\\*)|${CRITERION}(?:（[^*]*）|\\([^*]*\\))?\\*\\*)`);
const CONFLICT_MARK = /^(?:<{7}|\|{7}|>{7})(?: |$)|^={7}$/;

// A list item that starts with a number, however it goes on. JSON has a key for
// the number of each, also of those that Markdown never read as a rule.
const NUMBERED = new RegExp(`^\\s*[-*]\\s+\\**(${CRITERION})`);

/** Every rule a spec defines, in order: `{ id, section }`. */
export function criteriaOf(body, rule = definedCriterion) {
  const found = [];
  let section = "";
  for (const line of withoutFences(body)) {
    const heading = /^## (.+?)\s*$/.exec(line);
    if (heading) section = heading[1];
    const id = rule(line);
    if (id) found.push({ id, section });
  }
  return found;
}

const countBy = (values) => values.reduce((counts, value) => counts.set(value, (counts.get(value) ?? 0) + 1), new Map());

/**
 * What a person reads: neither the bindings nor the blank lines. For a spec
 * that goes from Markdown to JSON, the marks around a number and its title are
 * the form, and so is the ending of a file that is named: the others went too.
 */
function wording({ fields, body }, form) {
  const read = (line) => (form ? line.replace(/([a-z0-9])\.(?:md|json)\b/g, "$1").replace(/^\s*[-*]\s|[*:：（）()—\s]/g, "") : line.trim());
  const header = Object.entries(fields).map(([key, value]) => `${key}: ${value}`);
  return [...header, ...body.split("\n").map(read)].filter((line) => line && !/: $/.test(line)).join("\n");
}

/**
 * What a change of one spec may not do. `was` and `now` are the spec as
 * `readSpecFile` gives it; `was` is null for a new spec. A number is given up in place, as
 * `- **FR-012**: 欠番（reason）`, so a line that defines it always stays.
 */
export function changeProblems(was, now) {
  const problems = [];
  const [old, current] = [was ? criteriaOf(was.body) : [], criteriaOf(now.body)];
  const [oldCount, count] = [countBy(old.map(({ id }) => id)), countBy(current.map(({ id }) => id))];
  for (const id of oldCount.keys()) {
    if (count.has(id)) continue;
    const line = withoutFences(now.body).find((text) => new RegExp(`^\\s*[-*]\\s+[*~]*${id}(?![A-Za-z0-9-])`).test(text));
    if (line) problems.push(["criterion-form", `${id} is no longer read as a rule; write it as "- **${id}**: " or "- **${id}（title）**: ": "${line.trim().slice(0, 60)}"`]);
    else problems.push(["criterion-gone", `${id} is no longer defined; keep the rule and mark it 廃止済み, or leave "- **${id}**: 欠番（reason）" in its place`]);
  }
  const form = Boolean(was) && Boolean(was.spec) !== Boolean(now.spec);
  const same = was && wording(was, form) === wording(now, form);
  // The same words in the other form: what else is wrong was wrong before.
  if (form && same) return problems;
  const known = form ? criteriaOf(was.body, (line) => NUMBERED.exec(line)?.[1]) : old;
  const knownCount = countBy(known.map(({ id }) => id));
  for (const [id, times] of count) {
    if (times > Math.max(1, knownCount.get(id) ?? 0)) problems.push(["criterion-twice", `${id} is defined ${times} times; a new rule takes the next unused number`]);
  }
  const places = new Set(known.map(({ id, section }) => `${id} ${section}`));
  for (const { id, section } of current) {
    const home = HOME[id.split("-")[0]];
    if (home && section !== home && !places.has(`${id} ${section}`)) problems.push(["criterion-place", `${id} is defined under ${section || "no heading"}; it belongs in ${home}`]);
  }
  if (!was || same) return problems;
  const stamp = ({ fields }) => [Number(fields.version), Number(fields.revision)];
  const [[oldVersion, oldRevision], [version, revision]] = [stamp(was), stamp(now)];
  if (version < oldVersion || (version === oldVersion && revision <= oldRevision)) {
    problems.push(["version-raise", `the file changed and is still v${version} r${revision} (it was v${oldVersion} r${oldRevision}); take in the target branch first, then go above its version for a change in meaning, or its revision for wording`]);
  }
  return problems;
}

/**
 * The specs changed since the branch left `base`, by path without the ending:
 * the path and the text there, and the path now. Either is null when there is
 * none, so a spec that changes its form is one change.
 */
function changedSpecs(root, base) {
  const git = (...args) => {
    const { status, stdout, stderr } = spawnSync("git", ["-C", root, "-c", "core.quotePath=false", ...args], { encoding: "utf8", maxBuffer: 1 << 28 });
    if (status !== 0) throw new Error(`git ${args[0]}: ${stderr.trim()}`);
    return stdout;
  };
  const from = git("merge-base", base, "HEAD").trim();
  const fields = git("diff", "--name-status", "--no-renames", "-z", from, "--", "specs").split("\0").slice(0, -1);
  // A spec that nobody has added to Git yet is a new one.
  for (const path of git("ls-files", "--others", "--exclude-standard", "-z", "--", "specs").split("\0")) {
    if (path) fields.push("A", path);
  }
  const changed = new Map();
  for (let at = 0; at + 1 < fields.length; at += 2) {
    const [status, path] = [fields[at], fields[at + 1]];
    if (!SPEC_PATH.test(path)) continue;
    const name = specName(path);
    const change = changed.get(name) ?? { was: null, now: null };
    if (status !== "A") change.was = [path, git("show", `${from}:${path}`)];
    if (status !== "D") change.now = path;
    changed.set(name, change);
  }
  return changed.values();
}

function listSpecFiles(specsDir) {
  const files = [];
  if (!existsSync(specsDir)) return files;
  for (const area of readdirSync(specsDir).sort()) {
    const areaDir = join(specsDir, area);
    if (!statSync(areaDir).isDirectory()) continue;
    for (const name of readdirSync(areaDir).sort()) {
      if (/^[^.].*\.(json|md)$/.test(name)) files.push(join(areaDir, name));
    }
  }
  return files;
}

export function validateSpecs(root, only = [], base = null) {
  const specsDir = join(root, "specs");
  const all = listSpecFiles(specsDir);
  const texts = new Map(all.map((file) => [file, readFileSync(file, "utf8")]));
  const parsed = new Map(all.map((file) => [file, readSpecFile(file, texts.get(file))]));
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
      report("path", "not a spec file at specs/<area>/<id>.json");
      continue;
    }
    const spec = parsed.get(file);
    // The version is where two pull requests meet most, so the header is read too.
    const mark = withoutFences(texts.get(file)).find((line) => CONFLICT_MARK.test(line));
    if (mark) report("conflict-mark", `a merge conflict is left: "${mark}"`);
    if (file.endsWith(".json")) for (const [rule, detail] of jsonProblems(texts.get(file))) report(rule, detail);
    else if (!spec) report("front-matter", "missing YAML front matter");
    if (!spec) continue;
    const { fields, body } = spec;
    const name = specName(basename(file));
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
    for (const line of lines.filter((text) => HALF_BOLD.test(text))) {
      report("criterion-form", `write the number as "- **FR-001**: ": "${line.trim().slice(0, 60)}"`);
    }
  }
  for (const { was, now } of base ? changedSpecs(root, base) : []) {
    const path = now ?? was[0];
    if (only.length && !targets.includes(join(root, path))) continue;
    if (!now) {
      problems.push(`${path}: spec-gone: a spec is not deleted or renamed; set its status to retired (FR-009)`);
      continue;
    }
    const [before, after] = [was && readSpecFile(...was), parsed.get(join(root, now))];
    if (!after || (was && !before)) continue;
    for (const [rule, detail] of changeProblems(before, after)) problems.push(`${path}: ${rule}: ${detail}`);
  }
  return { checked: targets.length, problems };
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2);
  let root = fileURLToPath(new URL("..", import.meta.url));
  const flag = args.indexOf("--root");
  if (flag >= 0) root = resolve(args.splice(flag, 2)[1] ?? "");
  const from = args.indexOf("--base");
  const base = from >= 0 ? args.splice(from, 2)[1] : null;
  if (from >= 0 && !base) {
    console.error("spec-validate: --base takes a commit");
    process.exit(2);
  }
  const { checked, problems } = validateSpecs(resolve(root), args, base);
  for (const problem of problems) console.error(problem);
  if (problems.length) {
    console.error(`spec-validate: ${problems.length} problem(s) in ${checked} file(s)`);
    process.exitCode = 1;
  } else {
    console.log(`spec-validate: ${checked} file(s) ok`);
  }
}
