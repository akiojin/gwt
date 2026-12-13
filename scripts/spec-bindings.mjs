#!/usr/bin/env node
// spec-bindings: criterion-to-code bindings for specs/<area>/<id>.md.
// Rules come from specs/core/spec-management.md FR-021..FR-031 and
// AC-007..AC-017. Bindings live beside each spec in
// specs/<area>/<id>.bind.yaml. The registry is generated from one commit and
// never committed (FR-007); every command reads specs and bindings from the
// same commit.
//
// Usage:
//   node scripts/spec-bindings.mjs check [--rev <rev>] [--base <rev>]
//   node scripts/spec-bindings.mjs registry [--rev <rev>] [--out <file>]
//   node scripts/spec-bindings.mjs lookup <path> [--rev <rev>]
// --rev defaults to HEAD. --root <repo> overrides the repository root.
// Exit codes: 0 ok, 1 check failed, 2 usage error or unreadable commit.
import { execFileSync, spawnSync } from "node:child_process";
import { writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { parseFrontMatter, withoutFences } from "./validate-specs.mjs";

const SPEC_PATH = /^specs\/([^/]+)\/([^/]+)\.md$/;
const BIND_PATH = /^specs\/([^/]+)\/([^/]+)\.bind\.yaml$/;
const DEFINITION = /^\s*[-*]\s+\*\*((?:FR|AC|NF|NFR|INV)-[A-Za-z0-9][A-Za-z0-9-]*)\*\*/;
const CRITERION_KEYS = ["impl", "verify", "excluded"];
const INVARIANT_KEYS = ["from", "to"];
// FR-026: the meaning of an invariant belongs to the spec file.
const MEANING_KEYS = new Set(["kind", "text", "description", "scope", "meaning", "rule", "statement", "summary", "title"]);

// ---------------------------------------------------------------- Git access

/** One commit: its SHA, its tracked files and a batch reader (FR-030, AC-015). */
function openCommit(root, rev) {
  let sha;
  try {
    sha = execFileSync("git", ["-C", root, "rev-parse", "--verify", "--quiet", `${rev}^{commit}`], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
    }).trim();
  } catch {
    sha = "";
  }
  if (!sha) throw new Error(`cannot read commit ${rev}`);
  const listing = execFileSync("git", ["-C", root, "ls-tree", "-r", "--name-only", "-z", sha], {
    encoding: "utf8",
    maxBuffer: 1 << 30,
  });
  const files = listing.split("\0").filter(Boolean).sort();
  const read = (paths) => {
    const contents = new Map();
    if (!paths.length) return contents;
    const result = spawnSync("git", ["-C", root, "cat-file", "--batch"], {
      input: paths.map((path) => `${sha}:${path}\n`).join(""),
      maxBuffer: 1 << 30,
    });
    if (result.status !== 0) throw new Error(`cannot read files of commit ${sha}`);
    const out = result.stdout;
    let offset = 0;
    for (const path of paths) {
      const end = out.indexOf(10, offset);
      const header = out.subarray(offset, end).toString("utf8").split(" ");
      offset = end + 1;
      if (header[1] !== "blob") continue;
      const size = Number(header[2]);
      contents.set(path, out.subarray(offset, offset + size).toString("utf8"));
      offset += size + 1;
    }
    return contents;
  };
  return { sha, files, read };
}

// ------------------------------------------------------------- YAML subset

/** Map, string and string-list YAML only (FR-022). Returns { value } or { error }. */
export function parseBindingYaml(text) {
  const lines = [];
  text.split(/\r?\n/).forEach((raw, index) => {
    if (!raw.trim() || /^\s*#/.test(raw)) return;
    const indent = /^ */.exec(raw)[0].length;
    lines.push({ number: index + 1, indent, text: raw.slice(indent).replace(/\s+$/, ""), tab: /^\s*\t/.test(raw) });
  });
  const fail = (line, message) => {
    throw Object.assign(new Error(message), { line: line?.number });
  };
  const scalar = (line, raw) => {
    const value = raw.trim();
    if (/^"(.*)"$/.test(value) || /^'(.*)'$/.test(value)) return value.slice(1, -1);
    if (value === "{}") return {};
    if (value.startsWith("[")) {
      if (!value.endsWith("]")) fail(line, "unterminated list");
      return value.slice(1, -1).split(",").map((item) => item.trim().replace(/^(["'])(.*)\1$/, "$2")).filter(Boolean);
    }
    if (/^[&*!|>{%@`]/.test(value)) fail(line, `unsupported YAML value "${value}"`);
    return value.replace(/\s+#.*$/, "");
  };
  const block = (start, indent) => {
    let index = start;
    const first = lines[index];
    if (first.text === "-" || first.text.startsWith("- ")) {
      const items = [];
      while (index < lines.length && lines[index].indent === indent) {
        const line = lines[index];
        if (!(line.text === "-" || line.text.startsWith("- "))) fail(line, "a list cannot be mixed with keys");
        const rest = line.text.slice(1).trim();
        if (!rest || /^[^"'\s][^:]*:(\s|$)/.test(rest)) fail(line, "list items must be strings");
        items.push(scalar(line, rest));
        index += 1;
      }
      if (index < lines.length && lines[index].indent > indent) fail(lines[index], "unexpected indentation");
      return [items, index];
    }
    const map = {};
    while (index < lines.length && lines[index].indent === indent) {
      const line = lines[index];
      const pair = /^([^\s:#"'][^:]*?):(?:\s+(.*))?$/.exec(line.text);
      if (!pair) fail(line, `expected "key: value", found "${line.text}"`);
      const key = pair[1];
      if (Object.hasOwn(map, key)) fail(line, `duplicate key "${key}"`);
      index += 1;
      if (pair[2] !== undefined && pair[2].trim() !== "") {
        map[key] = scalar(line, pair[2]);
      } else if (index < lines.length && lines[index].indent > indent) {
        [map[key], index] = block(index, lines[index].indent);
      } else {
        map[key] = null;
      }
    }
    if (index < lines.length && lines[index].indent > indent) fail(lines[index], "unexpected indentation");
    return [map, index];
  };
  try {
    const tab = lines.find((line) => line.tab);
    if (tab) fail(tab, "indent with spaces, not tabs");
    if (!lines.length) return { value: {} };
    if (lines[0].indent !== 0) fail(lines[0], "unexpected indentation");
    const [value, index] = block(0, 0);
    if (index < lines.length) fail(lines[index], "unexpected indentation");
    return { value };
  } catch (error) {
    return { error: `line ${error.line ?? "?"}: ${error.message}` };
  }
}

// ------------------------------------------------------------------- globs

function globProblem(glob) {
  if (typeof glob !== "string" || !glob) return "a glob must be a non-empty string";
  if (glob.startsWith("/") || glob.startsWith("./") || glob.includes("\\") || glob.split("/").includes("..")) {
    return `"${glob}" must be a path relative to the repository root with / separators`;
  }
  return null;
}

function globToRegExp(glob) {
  let source = "";
  for (let index = 0; index < glob.length; ) {
    if (glob.startsWith("**/", index)) {
      source += "(?:.*/)?";
      index += 3;
    } else if (glob.startsWith("**", index)) {
      source += ".*";
      index += 2;
    } else if (glob[index] === "*") {
      source += "[^/]*";
      index += 1;
    } else if (glob[index] === "?") {
      source += "[^/]";
      index += 1;
    } else {
      source += glob[index].replace(/[.+^${}()|[\]\\]/g, "\\$&");
      index += 1;
    }
  }
  return new RegExp(`^${source}$`);
}

function matchAll(globs, files) {
  const patterns = (globs ?? []).map(globToRegExp);
  return files.filter((file) => patterns.some((pattern) => pattern.test(file)));
}

// ------------------------------------------------------------------- model

function readSpec(path, text) {
  const parsed = parseFrontMatter(text);
  if (!parsed) return null;
  const { fields, body } = parsed;
  const criteria = new Set();
  const invariants = new Set();
  for (const line of withoutFences(body)) {
    const id = DEFINITION.exec(line)?.[1];
    if (!id) continue;
    (id.startsWith("INV-") ? invariants : criteria).add(id);
  }
  return {
    id: fields.id,
    area: fields.area,
    path,
    version: Number(fields.version),
    revision: Number(fields.revision),
    status: fields.status,
    criteria,
    invariants,
  };
}

/** Schema check of one parsed binding file (FR-022, FR-023, FR-026). */
function readBinding(path, value, report) {
  const binding = { spec: null, criteria: {}, invariants: {} };
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    report("(root)", "the file must be a map");
    return binding;
  }
  for (const key of Object.keys(value)) {
    if (!["spec", "criteria", "invariants"].includes(key)) report(key, "unknown key; use spec, criteria or invariants");
  }
  if (typeof value.spec === "string" && value.spec) binding.spec = value.spec;
  else report("spec", "must be the spec id");
  const globs = (keyPath, list) => {
    if (!Array.isArray(list)) {
      report(keyPath, "must be a list of globs");
      return null;
    }
    if (!list.length) {
      report(keyPath, "must list at least one glob");
      return null;
    }
    const problems = list.map(globProblem).filter(Boolean);
    for (const problem of problems) report(keyPath, problem);
    return problems.length ? null : [...list];
  };
  const section = (name) => {
    const entries = value[name];
    if (entries === undefined) return {};
    if (entries === null || typeof entries !== "object" || Array.isArray(entries)) {
      report(name, "must be a map from ID to its binding");
      return {};
    }
    return entries;
  };
  for (const [id, entry] of Object.entries(section("criteria"))) {
    const at = `criteria.${id}`;
    if (entry === null || typeof entry !== "object" || Array.isArray(entry)) {
      report(at, "needs impl, verify or excluded");
      continue;
    }
    let valid = true;
    for (const key of Object.keys(entry)) {
      if (!CRITERION_KEYS.includes(key)) {
        report(`${at}.${key}`, "unknown key; use impl, verify or excluded");
        valid = false;
      }
    }
    if ("verify" in entry && !id.startsWith("AC-")) {
      report(`${at}.verify`, "verify binds acceptance criteria (AC-*) only");
      valid = false;
    }
    const result = {};
    for (const key of ["impl", "verify"]) {
      if (!(key in entry)) continue;
      const list = globs(`${at}.${key}`, entry[key]);
      if (list) result[key] = list;
      else valid = false;
    }
    if ("excluded" in entry) {
      if (typeof entry.excluded !== "string" || !entry.excluded.trim()) {
        report(`${at}.excluded`, "an exclusion needs a reason");
        valid = false;
      } else if ("impl" in entry || "verify" in entry) {
        report(`${at}.excluded`, "an excluded criterion cannot also have impl or verify");
        valid = false;
      } else {
        result.excluded = entry.excluded;
      }
    }
    if (!CRITERION_KEYS.some((key) => key in entry)) {
      report(at, "needs impl, verify or excluded");
      valid = false;
    }
    if (valid) binding.criteria[id] = result;
  }
  for (const [id, entry] of Object.entries(section("invariants"))) {
    const at = `invariants.${id}`;
    if (entry === null || typeof entry !== "object" || Array.isArray(entry)) {
      report(at, "needs from or to");
      continue;
    }
    let valid = true;
    for (const key of Object.keys(entry)) {
      if (INVARIANT_KEYS.includes(key)) continue;
      valid = false;
      if (MEANING_KEYS.has(key)) report(`${at}.${key}`, "the meaning of an invariant belongs to the spec file; bind only from and to");
      else report(`${at}.${key}`, "unknown key; use from or to");
    }
    const result = {};
    for (const key of INVARIANT_KEYS) {
      if (!(key in entry)) continue;
      const list = globs(`${at}.${key}`, entry[key]);
      if (list) result[key] = list;
      else valid = false;
    }
    if (!INVARIANT_KEYS.some((key) => key in entry)) {
      report(at, "needs from or to");
      valid = false;
    }
    if (valid) binding.invariants[id] = result;
  }
  return binding;
}

/** Specs and bindings of one commit, with the problems found while reading. */
function readModel(root, rev) {
  const commit = openCommit(root, rev);
  const specPaths = commit.files.filter((file) => SPEC_PATH.test(file));
  const bindPaths = commit.files.filter((file) => BIND_PATH.test(file));
  const contents = commit.read([...specPaths, ...bindPaths]);
  const specs = new Map();
  for (const path of specPaths) {
    const spec = readSpec(path, contents.get(path) ?? "");
    if (spec && typeof spec.id === "string") specs.set(path, spec);
  }
  const errors = [];
  const bindings = [];
  for (const path of bindPaths) {
    const report = (keyPath, message) => errors.push(`${path}: ${keyPath}: ${message}`);
    const [, area, stem] = BIND_PATH.exec(path);
    const parsed = parseBindingYaml(contents.get(path) ?? "");
    if (parsed.error) {
      report("(root)", parsed.error);
      continue;
    }
    const binding = readBinding(path, parsed.value, report);
    // FR-024 / AC-014: file stem, spec key and spec file id agree.
    const spec = specs.get(`specs/${area}/${stem}.md`);
    if (!spec) {
      report("spec", `no spec file specs/${area}/${stem}.md for this binding file`);
      continue;
    }
    if (binding.spec !== null && binding.spec !== stem) report("spec", `"${binding.spec}" does not match the file name "${stem}"`);
    if (spec.id !== stem) report("spec", `the spec file id "${spec.id}" does not match the file name "${stem}"`);
    if (binding.spec !== stem || spec.id !== stem) continue;
    // FR-025 / AC-008: only IDs the spec defines.
    for (const id of Object.keys(binding.criteria)) {
      if (!spec.criteria.has(id)) {
        report(`criteria.${id}`, `${id} is not defined in ${spec.path}`);
        delete binding.criteria[id];
      }
    }
    for (const id of Object.keys(binding.invariants)) {
      if (!spec.invariants.has(id)) {
        report(`invariants.${id}`, `${id} is not defined in ${spec.path}`);
        delete binding.invariants[id];
      }
    }
    bindings.push({ path, spec, binding });
  }
  return { sha: commit.sha, files: commit.files, specs: [...specs.values()], bindings, errors };
}

// ---------------------------------------------------------------- registry

function registryOf(model) {
  const byId = new Map(model.bindings.map((entry) => [entry.spec.id, entry]));
  const specs = [];
  const files = new Map();
  const index = (file, spec, kind, id) => {
    if (!files.has(file)) files.set(file, new Map());
    const perSpec = files.get(file);
    if (!perSpec.has(spec.id)) {
      perSpec.set(spec.id, { spec: spec.id, version: spec.version, revision: spec.revision, criteria: new Set(), invariants: new Set() });
    }
    perSpec.get(spec.id)[kind].add(id);
  };
  for (const spec of [...model.specs].sort((a, b) => a.id.localeCompare(b.id))) {
    const entry = byId.get(spec.id);
    const criteria = {};
    for (const id of Object.keys(entry?.binding.criteria ?? {}).sort()) {
      const binding = entry.binding.criteria[id];
      if (binding.excluded !== undefined) {
        criteria[id] = { state: "excluded", reason: binding.excluded };
        continue;
      }
      const record = { state: "bound", files: {} };
      for (const key of ["impl", "verify"]) {
        if (!binding[key]) continue;
        record[key] = binding[key];
        record.files[key] = matchAll(binding[key], model.files);
        if (spec.status === "current") for (const file of record.files[key]) index(file, spec, "criteria", id);
      }
      criteria[id] = record;
    }
    const invariants = {};
    for (const id of Object.keys(entry?.binding.invariants ?? {}).sort()) {
      const binding = entry.binding.invariants[id];
      const record = { files: {} };
      for (const key of INVARIANT_KEYS) {
        if (!binding[key]) continue;
        record[key] = binding[key];
        record.files[key] = matchAll(binding[key], model.files);
        if (spec.status === "current") for (const file of record.files[key]) index(file, spec, "invariants", id);
      }
      invariants[id] = record;
    }
    specs.push({
      id: spec.id,
      area: spec.area,
      path: spec.path,
      version: spec.version,
      revision: spec.revision,
      status: spec.status,
      bind: entry?.path ?? null,
      criteria,
      invariants,
      unbound: [...spec.criteria].filter((id) => !(id in criteria)).sort(),
    });
  }
  const fileIndex = {};
  for (const file of [...files.keys()].sort()) {
    fileIndex[file] = [...files.get(file).values()]
      .sort((a, b) => a.spec.localeCompare(b.spec))
      .map((row) => ({ ...row, criteria: [...row.criteria].sort(), invariants: [...row.invariants].sort() }));
  }
  return { rev: model.sha, specs, files: fileIndex };
}

/** The generated registry of one commit (FR-030). */
export function buildRegistry(root, rev = "HEAD") {
  return registryOf(readModel(root, rev));
}

/** Registry rows that do not reflect the binding files of the commit (AC-013). */
export function verifyRegistry(root, rev, registry) {
  const model = readModel(root, rev);
  const problems = [];
  if (registry.rev !== model.sha) problems.push(`registry: generated from ${registry.rev}, not ${model.sha}`);
  const specs = new Map((registry.specs ?? []).map((spec) => [spec.id, spec]));
  const same = (a, b) => JSON.stringify(a ?? null) === JSON.stringify(b ?? null);
  for (const { path, spec, binding } of model.bindings) {
    const row = specs.get(spec.id);
    if (!row || row.bind !== path) {
      problems.push(`registry: ${path} is not reflected for ${spec.id}`);
      continue;
    }
    for (const [id, entry] of Object.entries(binding.criteria)) {
      const got = row.criteria?.[id];
      const state = entry.excluded !== undefined ? "excluded" : "bound";
      if (!got || got.state !== state || !same(got.impl, entry.impl) || !same(got.verify, entry.verify) || !same(got.reason, entry.excluded)) {
        problems.push(`registry: ${spec.id} ${id} does not reflect ${path}`);
      }
    }
    for (const [id, entry] of Object.entries(binding.invariants)) {
      const got = row.invariants?.[id];
      if (!got || !same(got.from, entry.from) || !same(got.to, entry.to)) problems.push(`registry: ${spec.id} ${id} does not reflect ${path}`);
    }
    const extra = [
      ...Object.keys(row.criteria ?? {}).filter((id) => !(id in binding.criteria)),
      ...Object.keys(row.invariants ?? {}).filter((id) => !(id in binding.invariants)),
    ];
    for (const id of extra) problems.push(`registry: ${spec.id} ${id} has no source in ${path}`);
  }
  return problems;
}

/** Specs, criteria and invariants bound to one file (FR-031, AC-012). */
export function lookupFile(root, rev, file) {
  const path = file.replace(/\\/g, "/").replace(/^\.\//, "");
  return buildRegistry(root, rev).files[path] ?? [];
}

// ------------------------------------------------------------------ checks

/** Shrink between base and head bindings, both matched on head files (FR-029). */
function shrinkProblems(base, head) {
  const errors = [];
  const warnings = [];
  const headById = new Map(head.bindings.map((entry) => [entry.spec.id, entry]));
  const current = new Set(head.specs.filter((spec) => spec.status === "current").map((spec) => spec.id));
  const compare = (kind, keys, at, before, after, sink, label) => {
    for (const key of keys) {
      if (!before?.[key]) continue;
      const was = new Set(matchAll(before[key], head.files));
      const now = new Set(matchAll(after?.[key], head.files));
      const removed = !after?.[key];
      const proper = now.size < was.size && [...now].every((file) => was.has(file));
      if (removed || proper) {
        const lost = [...was].filter((file) => !now.has(file));
        sink.push(
          `${at}: ${kind}.${label}.${key} shrank${removed ? " (removed)" : ""}; no longer covers ${lost.length ? lost.join(", ") : "its previous globs"}`,
        );
      }
    }
  };
  for (const { path, spec, binding } of base.bindings) {
    if (!current.has(spec.id)) continue;
    const after = headById.get(spec.id)?.binding;
    const at = headById.get(spec.id)?.path ?? path;
    for (const [id, entry] of Object.entries(binding.criteria)) {
      compare("criteria", ["impl", "verify"], at, entry, after?.criteria[id], warnings, id);
    }
    for (const [id, entry] of Object.entries(binding.invariants)) {
      compare("invariants", INVARIANT_KEYS, at, entry, after?.invariants[id], errors, id);
    }
  }
  for (let index = 0; index < errors.length; index += 1) {
    errors[index] += " (an invariant shrink needs the spec approver's approval; no approval route exists yet, see #8568)";
  }
  return { errors, warnings };
}

/** The required spec-binding checks (FR-022..FR-030). Throws on an unreadable commit. */
export function checkBindings(root, { rev = "HEAD", base } = {}) {
  const model = readModel(root, rev);
  const errors = [...model.errors];
  const warnings = [];
  // FR-028 / AC-009: every glob of a current spec matches a tracked file.
  for (const { path, spec, binding } of model.bindings) {
    if (spec.status !== "current") continue;
    const sections = [
      ["criteria", binding.criteria, ["impl", "verify"]],
      ["invariants", binding.invariants, INVARIANT_KEYS],
    ];
    for (const [name, entries, keys] of sections) {
      for (const [id, entry] of Object.entries(entries)) {
        for (const key of keys) {
          for (const glob of entry[key] ?? []) {
            if (!matchAll([glob], model.files).length) errors.push(`${path}: ${name}.${id}.${key}: "${glob}" matches no tracked file (${id})`);
          }
        }
      }
    }
  }
  // AC-013: deterministic generation that reflects every binding file.
  const first = JSON.stringify(registryOf(model));
  const second = JSON.stringify(buildRegistry(root, model.sha));
  if (first !== second) errors.push("registry: two generations from the same commit differ");
  errors.push(...verifyRegistry(root, model.sha, JSON.parse(first)));
  if (base !== undefined) {
    const shrink = shrinkProblems(readModel(root, base), model);
    errors.push(...shrink.errors);
    warnings.push(...shrink.warnings);
  }
  return { errors, warnings };
}

// --------------------------------------------------------------------- CLI

function main(argv) {
  const args = [...argv];
  const option = (name) => {
    const at = args.indexOf(name);
    if (at < 0) return undefined;
    const [, value] = args.splice(at, 2);
    if (value === undefined) throw new Error(`${name} needs a value`);
    return value;
  };
  const root = resolve(option("--root") ?? fileURLToPath(new URL("..", import.meta.url)));
  const rev = option("--rev") ?? "HEAD";
  const command = args.shift();
  if (command === "check") {
    const base = option("--base");
    const { errors, warnings } = checkBindings(root, { rev, base });
    for (const warning of warnings) console.error(`warning: ${warning}`);
    for (const error of errors) console.error(error);
    if (errors.length) {
      console.error(`spec-bindings: ${errors.length} problem(s)`);
      return 1;
    }
    console.log(`spec-bindings: ok${warnings.length ? ` with ${warnings.length} warning(s) for review` : ""}`);
    return 0;
  }
  if (command === "registry") {
    const out = option("--out");
    const text = `${JSON.stringify(buildRegistry(root, rev), null, 2)}\n`;
    if (out) writeFileSync(out, text);
    else process.stdout.write(text);
    return 0;
  }
  if (command === "lookup" && args.length === 1) {
    process.stdout.write(`${JSON.stringify(lookupFile(root, rev, args[0]), null, 2)}\n`);
    return 0;
  }
  console.error("usage: spec-bindings.mjs check [--rev <rev>] [--base <rev>] | registry [--rev <rev>] [--out <file>] | lookup <path> [--rev <rev>]");
  return 2;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    process.exitCode = main(process.argv.slice(2));
  } catch (error) {
    console.error(`spec-bindings: ${error.message}`);
    process.exitCode = 2;
  }
}
