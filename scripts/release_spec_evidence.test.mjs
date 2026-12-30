// Issue #9158; specs/core/spec-management.md FR-041 / AC-025.
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { evidence } from "./release_spec_evidence.mjs";

const spec = (id, status, body) => `---\nid: ${id}\narea: core\nversion: 3\nrevision: 2\nstatus: ${status}\n---\n\n${body}\n`;
const FILES = {
  "specs/core/a.md": spec("a", "current", ["FR-001", "AC-001", "AC-002", "AC-003", "AC-004", "AC-005", "AC-006", "AC-007"].map((id) => `- **${id}**: x`).join("\n")),
  "specs/core/old.md": spec("old", "retired", "- **AC-001**: x"),
  "specs/core/a.bind.yaml": `spec: a
criteria:
  FR-001:
    impl:
      - scripts/good.test.mjs
  AC-001:
    verify:
      - scripts/good.test.mjs
  AC-002:
    verify:
      - scripts/good.test.mjs
      - scripts/bad.test.mjs
  AC-003:
    verify:
      - crates/x/tests/x.rs
  AC-004:
    excluded: decided by the owner
  AC-005:
    impl:
      - scripts/good.test.mjs
  AC-006:
    verify:
      - web/listed.test.mjs
`,
  "scripts/good.test.mjs": 'import test from "node:test";\ntest("x", () => {});\n',
  "scripts/bad.test.mjs": 'import test from "node:test";\ntest("x", () => { throw new Error("no"); });\n',
  "scripts/run-web.sh": "node --test \\\n  web/listed.test.mjs\n",
  "web/listed.test.mjs": "",
  "crates/x/tests/x.rs": "",
};

function fixture(t, files) {
  const root = mkdtempSync(join(tmpdir(), "gwt-spec-evidence-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  for (const [path, text] of Object.entries(files)) {
    mkdirSync(dirname(join(root, path)), { recursive: true });
    writeFileSync(join(root, path), text);
  }
  const git = (...args) => execFileSync("git", ["-C", root, "-c", "user.name=t", "-c", "user.email=t@example.com", ...args], { encoding: "utf8" });
  git("init", "-q");
  git("add", ".");
  git("commit", "-qm", "x");
  return { root, head: git("rev-parse", "HEAD").trim() };
}

test("every spec has its version, and only a criterion whose tests passed says so", (t) => {
  const { root, head } = fixture(t, FILES);
  const report = evidence(root, "v1.2.3", { passedBy: ["scripts/run-web.sh"] });
  assert.equal(report.tag, "v1.2.3");
  assert.equal(report.commit, head);
  assert.deepEqual(report.specs.map(({ id, version, revision, status }) => [id, version, revision, status]), [["a", 3, 2, "current"], ["old", 3, 2, "retired"]]);
  const results = Object.fromEntries(Object.entries(report.specs[0].criteria).map(([id, entry]) => [id, entry.result]));
  assert.deepEqual(results, {
    "AC-001": "passed", "AC-002": "failed", "AC-003": "not_run", "AC-004": "excluded",
    "AC-005": "unbound", "AC-006": "passed", "AC-007": "unbound", "FR-001": "unbound",
  });
  assert.equal(report.specs[0].criteria["AC-004"].reason, "decided by the owner");
  // The retired spec is listed, not counted.
  assert.deepEqual(report.counts, { passed: 2, failed: 1, not_run: 1, unbound: 3, excluded: 1 });
  // Without the job that ran it, the same test has no result.
  assert.equal(evidence(root, "v1.2.3").specs[0].criteria["AC-006"].result, "not_run");
});

test("the command writes the asset and the line for the release text, and fails with the reason", (t) => {
  const script = fileURLToPath(new URL("release_spec_evidence.mjs", import.meta.url));
  const run = (root) => spawnSync(process.execPath, [script, "--root", root, "--tag", "v1.2.3", "--out", join(root, "out.json"), "--notes", join(root, "notes.txt")], { encoding: "utf8" });
  const good = fixture(t, FILES).root;
  assert.equal(run(good).status, 0);
  assert.equal(JSON.parse(readFileSync(join(good, "out.json"), "utf8")).tag, "v1.2.3");
  assert.match(readFileSync(join(good, "notes.txt"), "utf8"), /^Specs: 1 current\. Criteria: 1 passed, 1 failed, .*out\.json\n$/);

  const broken = fixture(t, { ...FILES, "specs/core/a.bind.yaml": "spec: a\ncriteria:\n  AC-099:\n    verify:\n      - scripts/good.test.mjs\n" }).root;
  const result = run(broken);
  assert.equal(result.status, 1);
  assert.match(result.stderr, /release spec evidence: the bindings cannot be read:[\s\S]*AC-099/);
  assert.equal(run(fixture(t, { "README.md": "x" }).root).status, 1);
});
