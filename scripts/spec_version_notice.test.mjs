// specs/core/spec-management.md FR-040 / AC-024, Issue #9160.
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { changedCriteria, claimedSpecs } from "./spec_version_notice.mjs";

const script = fileURLToPath(new URL("spec_version_notice.mjs", import.meta.url));

const spec = (id, version, revision, body, { depends = [], status = "current" } = {}) =>
  `---\nid: ${id}\narea: core\nversion: ${version}\nrevision: ${revision}\nstatus: ${status}\ndepends_on: [${depends.join(", ")}]\n---\n\n${body}\n`;

const V1 = "- **FR-001**: keeps.\n- **FR-002**: old words\n  and a second line.\n- **FR-003**: goes.";
const V2 = "- **FR-001**: keeps.\n- **FR-002**: old words\n  and another second line.\n- **AC-001**: arrives.";

/** A repository with one commit per step, and a `gh` that keeps its Issues in a file. */
function fixture(t, steps, issues) {
  const root = mkdtempSync(join(tmpdir(), "gwt-spec-notice-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const git = (...args) => execFileSync("git", ["-C", root, "-c", "user.name=t", "-c", "user.email=t@example.com", ...args], { encoding: "utf8" });
  git("init", "-q");
  mkdirSync(join(root, "specs/core"), { recursive: true });
  for (const files of steps) {
    for (const [name, text] of Object.entries(files)) writeFileSync(join(root, "specs/core", `${name}.md`), text);
    git("add", "specs");
    git("commit", "-qm", "step");
  }
  const bin = join(root, "bin"), state = join(root, "issues.json");
  mkdirSync(bin);
  writeFileSync(state, JSON.stringify(issues));
  writeFileSync(join(bin, "gh"), `#!/usr/bin/env node
const fs = require("node:fs");
const state = ${JSON.stringify(state)};
const issues = JSON.parse(fs.readFileSync(state, "utf8"));
const args = process.argv.slice(2);
if (process.env.GH_FAILS) { console.error("HTTP 503"); process.exit(1); }
const path = args.find((arg) => arg.startsWith("repos/"));
const number = Number(/issues\\/(\\d+)\\/comments/.exec(path)?.[1]);
const issue = issues.find((entry) => entry.number === number);
if (args.includes("POST")) {
  issue.comments.push({ body: args.at(-1).slice("body=".length) });
  fs.writeFileSync(state, JSON.stringify(issues));
} else {
  process.stdout.write(JSON.stringify([issue ? issue.comments : issues]));
}
`);
  chmodSync(join(bin, "gh"), 0o755);
  return {
    comments: () => Object.fromEntries(JSON.parse(readFileSync(state, "utf8")).map((issue) => [issue.number, issue.comments.map((comment) => comment.body)])),
    run: (args = [], env = {}) => spawnSync(process.execPath, [script, "--root", root, "--base", "HEAD~1", "--repo", "o/r", ...args], {
      encoding: "utf8", env: { ...process.env, ...env, PATH: `${bin}:${process.env.PATH}` },
    }),
  };
}

const issue = (number, body, extra = {}) => ({ number, body, comments: [], ...extra });

test("AC-024: a raised version tells the Issue that takes the spec on, once, with the dependents", (t) => {
  const f = fixture(t, [
    { base: spec("base", 1, 4, V1), user: spec("user", 1, 1, "x", { depends: ["base"] }), old: spec("old", 1, 1, "x", { depends: ["base"], status: "retired" }) },
    { base: spec("base", 2, 1, V2) },
  ], [
    issue(1, "Spec: specs/core/base.md FR-002"),
    issue(2, "See specs/core/base.md FR-002 for the background."),
    issue(3, "仕様: `specs/core/user.md` FR-001"),
    issue(4, "Spec: specs/core/base.md FR-001", { pull_request: {} }),
  ]);
  const first = f.run();
  assert.equal(first.status, 0, first.stderr);
  const told = f.comments();
  assert.equal(told[1].length, 1);
  assert.match(told[1][0], /`specs\/core\/base\.md`: v1 → v2/);
  assert.match(told[1][0], /変わった基準: FR-002、AC-001、FR-003\n/);
  assert.match(told[1][0], /頼っている仕様: `specs\/core\/user\.md`\n/);
  assert.deepEqual([told[2], told[3], told[4]], [[], [], []]);

  // A re-run of the same merge adds nothing.
  assert.match(f.run().stdout, /#1: already told/);
  assert.equal(f.comments()[1].length, 1);
});

test("a revision alone, a new spec and a lowered version are not news", (t) => {
  const f = fixture(t, [
    { base: spec("base", 2, 1, V1), down: spec("down", 3, 1, V1) },
    { base: spec("base", 2, 2, V2), down: spec("down", 2, 1, V2), fresh: spec("fresh", 5, 1, V1) },
  ], [issue(1, "Spec: specs/core/base.md FR-001, specs/core/down.md FR-001, specs/core/fresh.md FR-001")]);
  const result = f.run([], { GH_FAILS: "1" });
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /no spec version went up/);
  assert.deepEqual(f.comments()[1], []);
});

test("an Issue that takes on two raised specs gets one comment", (t) => {
  const f = fixture(t, [
    { a: spec("a", 1, 1, V1), b: spec("b", 7, 1, "x") },
    { a: spec("a", 2, 1, V2), b: spec("b", 8, 1, "y") },
  ], [issue(1, "- **Spec:** specs/core/a.md FR-001, specs/core/b.md FR-001")]);
  assert.equal(f.run().status, 0);
  const [comment, ...rest] = f.comments()[1];
  assert.deepEqual(rest, []);
  assert.match(comment, /a\.md`: v1 → v2[\s\S]*b\.md`: v7 → v8[\s\S]*基準のほかの本文だけ/);
});

test("a GitHub failure is reported, and a dry run posts nothing", (t) => {
  const f = fixture(t, [{ base: spec("base", 1, 1, V1) }, { base: spec("base", 2, 1, V2) }], [issue(1, "Spec: specs/core/base.md FR-001")]);
  const failed = f.run([], { GH_FAILS: "1" });
  assert.equal(failed.status, 1);
  assert.match(failed.stderr, /spec version notice: HTTP 503/);
  assert.match(f.run(["--dry-run"]).stdout, /#1: would be told/);
  assert.deepEqual(f.comments()[1], []);
});

// The two readers of the claim line agree on what is a claim.
test("a changed criterion is named when a title stands with its ID", () => {
  const body = (text) => `- **FR-001（a title）**: ${text}\n- **FR-002**: keeps.`;
  assert.deepEqual(changedCriteria(body("old"), body("new")), ["FR-001"]);
});

test("the claim line is read as crates/gwt/src/spec_assignments.rs reads it", () => {
  const paths = (body) => [...claimedSpecs(body)].sort();
  assert.deepEqual(
    paths("- 仕様: `specs/monitor/agent-presets.md` FR-010・FR-011、`specs/core/agent-registry.md` FR-031〜FR-034"),
    ["specs/core/agent-registry.md", "specs/monitor/agent-presets.md"],
  );
  assert.deepEqual(paths("**Spec:** specs/core/a.md (v3) FR-001 to 003"), ["specs/core/a.md"]);
  for (const body of ["See specs/core/a.md FR-001.", "Spec: the wording of FR-001", "```\nSpec: specs/core/a.md FR-001\n```", "Special: specs/core/a.md FR-001", null]) {
    assert.deepEqual(paths(body), [], String(body));
  }
});

test("the workflow runs after a merge to develop and stops nothing else", () => {
  const path = fileURLToPath(new URL("../.github/workflows/spec-version-notice.yml", import.meta.url));
  assert.ok(existsSync(path));
  const workflow = readFileSync(path, "utf8");
  assert.match(workflow, /push:\n    branches: \[develop\]\n    paths: \["specs\/\*\*\.md", "specs\/\*\/\*\.json"\]/);
  assert.doesNotMatch(workflow, /pull_request|workflow_call|contents: write/);
});
