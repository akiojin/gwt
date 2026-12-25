#!/usr/bin/env node
// What a release holds of the specs, as one JSON file (Issue #9158,
// specs/core/spec-management.md FR-041, AC-025): the ID and version of every
// spec at the released commit, and per criterion what its bound tests say.
//
// A criterion's `result`:
//   passed / failed  every bound test file ran on the released commit
//   not_run          a test is bound, but no result of this run covers it
//   unbound          no test is bound to it; that is never shown as a pass
//   excluded         the binding says why no test applies
//
// Usage: node scripts/release_spec_evidence.mjs --tag <tag> --out <file> [--notes <file>]
//            [--passed-by <script>]...
// It fails when the specs or their bindings cannot be read. A failed bound
// test is a result, not a reason to fail: the verify jobs decide the release.
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { parseArgs } from "node:util";
import { fileURLToPath } from "node:url";

import { buildRegistry, checkBindings } from "./spec-bindings.mjs";

/** Runs a test file that needs no installed packages; null for any other kind. */
function runTestFile(root, file) {
  if (!/^scripts\/[^/]+\.test\.mjs$/.test(file)) return null;
  // Under `node --test` the variable makes a child report to its parent
  // instead of through its exit code.
  const { NODE_TEST_CONTEXT: _, ...env } = process.env;
  return spawnSync(process.execPath, ["--test", file], { cwd: root, env, stdio: "ignore", timeout: 300_000 }).status === 0;
}

/** `passedBy` names scripts a job of this run passed; the tests they list passed with it. */
export function evidence(root, tag, { rev = "HEAD", passedBy = [] } = {}) {
  const { errors } = checkBindings(root, { rev });
  if (errors.length) throw new Error(`the bindings cannot be read:\n${errors.join("\n")}`);
  const registry = buildRegistry(root, rev);
  if (!registry.specs.length) throw new Error("no specs found");
  const listed = new Set(passedBy.flatMap((file) => readFileSync(join(root, file), "utf8").split(/[\s"']+/)));
  const outcomes = new Map();
  const outcome = (file) => {
    if (!outcomes.has(file)) outcomes.set(file, listed.has(file) || runTestFile(root, file));
    return outcomes.get(file);
  };
  const resultOf = (row) => {
    if (row.state === "excluded") return { result: "excluded", reason: row.reason };
    const tests = row.files.verify ?? [];
    if (!tests.length) return { result: "unbound" };
    const results = tests.map(outcome);
    if (results.includes(false)) return { result: "failed", tests };
    return { result: results.includes(null) ? "not_run" : "passed", tests };
  };
  const counts = { passed: 0, failed: 0, not_run: 0, unbound: 0, excluded: 0 };
  const specs = registry.specs.map((spec) => {
    const criteria = Object.fromEntries([
      ...Object.entries(spec.criteria).map(([id, row]) => [id, resultOf(row)]),
      ...spec.unbound.map((id) => [id, { result: "unbound" }]),
    ].sort(([a], [b]) => (a < b ? -1 : 1)));
    if (spec.status === "current") for (const { result } of Object.values(criteria)) counts[result] += 1;
    const { id, path, version, revision, status } = spec;
    return { id, path, version, revision, status, criteria };
  });
  return { schema: 1, tag, commit: registry.rev, counts, specs };
}

export function notes({ counts, specs }, file) {
  const current = specs.filter((spec) => spec.status === "current").length;
  return `Specs: ${current} current. Criteria: ${counts.passed} passed, ${counts.failed} failed, ${counts.not_run} with a test not run for this list, ${counts.unbound} with no test bound, ${counts.excluded} excluded. Details: ${file}`;
}

function main() {
  const { values } = parseArgs({ options: {
    tag: { type: "string" },
    out: { type: "string" },
    notes: { type: "string" },
    "passed-by": { type: "string", multiple: true, default: [] },
    root: { type: "string", default: fileURLToPath(new URL("..", import.meta.url)) },
  } });
  if (!values.tag || !values.out) throw new Error("--tag and --out are required");
  const report = evidence(values.root, values.tag, { passedBy: values["passed-by"] });
  writeFileSync(values.out, `${JSON.stringify(report, null, 1)}\n`);
  const text = notes(report, values.out.split("/").at(-1));
  if (values.notes) writeFileSync(values.notes, `${text}\n`);
  console.log(text);
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  try {
    main();
  } catch (error) {
    console.error(`release spec evidence: ${error.message}`);
    process.exitCode = 1;
  }
}
