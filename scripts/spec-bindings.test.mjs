// Tests for scripts/spec-bindings.mjs (specs/core/spec-management.md
// FR-021..FR-031, AC-007..AC-017). Each test builds a throwaway Git
// repository, because the checks read specs and bindings from one commit.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { test } from "node:test";

import { buildRegistry, checkBindings, impactOf, lookupFile, verifyRegistry } from "./spec-bindings.mjs";
import { definedCriterion } from "./validate-specs.mjs";

const HEADINGS = ["目的と対象範囲", "対象外", "用語", "振る舞い", "機能要件", "受け入れ基準", "非機能要件", "依存仕様", "変更履歴"];

function spec(id, { status = "current", version = 1, criteria = ["FR-001", "AC-001"], invariants = [], issues = [] } = {}) {
  const body = HEADINGS.map((heading) => {
    if (heading === "機能要件") return `## ${heading}\n\n${criteria.filter((c) => c.startsWith("FR")).map((c) => `- **${c}**: x`).join("\n")}\n`;
    if (heading === "受け入れ基準") return `## ${heading}\n\n${criteria.filter((c) => c.startsWith("AC")).map((c) => `- **${c}**: x`).join("\n")}\n`;
    if (heading === "非機能要件" && invariants.length) {
      return `## ${heading}\n\nなし。\n\n## 不変条件\n\n${invariants.map((i) => `- **${i}**: x`).join("\n")}\n`;
    }
    return `## ${heading}\n\nなし。\n`;
  }).join("\n");
  return `---\nid: ${id}\ntitle: t\narea: core\nversion: ${version}\nrevision: 1\nstatus: ${status}\ndepends_on: []\nissues: [${issues.join(", ")}]\n---\n\n${body}`;
}

function git(root, ...args) {
  return execFileSync("git", ["-C", root, "-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false", ...args], {
    encoding: "utf8",
  }).trim();
}

function repo(files) {
  const root = mkdtempSync(join(tmpdir(), "spec-bindings-"));
  git(root, "init", "-q");
  return { root, sha: commit(root, files) };
}

function commit(root, files) {
  for (const [path, text] of Object.entries(files)) {
    const full = join(root, path);
    if (text === null) {
      rmSync(full);
      continue;
    }
    mkdirSync(dirname(full), { recursive: true });
    writeFileSync(full, text);
  }
  git(root, "add", "-A");
  git(root, "commit", "-q", "-m", "c");
  return git(root, "rev-parse", "HEAD");
}

function withRepo(files, body) {
  const fixture = repo(files);
  try {
    return body(fixture);
  } finally {
    rmSync(fixture.root, { recursive: true, force: true });
  }
}

const BASE = {
  "specs/core/alpha.md": spec("alpha"),
  "src/a.js": "a",
  "src/b.js": "b",
  "tests/a.test.js": "t",
};

test("a spec without a binding file has only unbound criteria and passes", () => {
  withRepo(BASE, ({ root, sha }) => {
    assert.deepEqual(checkBindings(root, { rev: sha }).errors, []);
    const alpha = buildRegistry(root, sha).specs.find((s) => s.id === "alpha");
    assert.equal(alpha.bind, null);
    assert.deepEqual(alpha.unbound, ["AC-001", "FR-001"]);
  });
});

test("AC-007: a schema violation names the file and the key", () => {
  const bind = "spec: alpha\ncriteria:\n  FR-001:\n    impls:\n      - src/a.js\n";
  withRepo({ ...BASE, "specs/core/alpha.bind.yaml": bind }, ({ root, sha }) => {
    const { errors } = checkBindings(root, { rev: sha });
    assert.ok(errors.some((e) => e.includes("specs/core/alpha.bind.yaml") && e.includes("criteria.FR-001.impls")), errors.join("\n"));
  });
  const verifyOnFr = "spec: alpha\ncriteria:\n  FR-001:\n    verify:\n      - tests/a.test.js\n";
  withRepo({ ...BASE, "specs/core/alpha.bind.yaml": verifyOnFr }, ({ root, sha }) => {
    const { errors } = checkBindings(root, { rev: sha });
    assert.ok(errors.some((e) => e.includes("criteria.FR-001.verify")), errors.join("\n"));
  });
  const notAList = "spec: alpha\ncriteria:\n  FR-001:\n    impl: src/a.js\n";
  withRepo({ ...BASE, "specs/core/alpha.bind.yaml": notAList }, ({ root, sha }) => {
    const { errors } = checkBindings(root, { rev: sha });
    assert.ok(errors.some((e) => e.includes("criteria.FR-001.impl")), errors.join("\n"));
  });
});

test("AC-008: an ID the spec does not define is named", () => {
  const bind = "spec: alpha\ncriteria:\n  FR-099:\n    impl:\n      - src/a.js\ninvariants:\n  INV-009:\n    from:\n      - src/a.js\n";
  withRepo({ ...BASE, "specs/core/alpha.bind.yaml": bind }, ({ root, sha }) => {
    const { errors } = checkBindings(root, { rev: sha });
    assert.ok(errors.some((e) => e.includes("FR-099")), errors.join("\n"));
    assert.ok(errors.some((e) => e.includes("INV-009")), errors.join("\n"));
  });
});

test("an ID that stands with a title is a definition too", () => {
  const criteria = ["FR-001（a title）", "FR-002 (a title)", "FR-003:", "FR-004〜FR-006"];
  const bind = "spec: alpha\ncriteria:\n" + ["FR-001", "FR-002", "FR-003", "FR-004"].map((id) => `  ${id}:\n    impl:\n      - src/a.js\n`).join("");
  withRepo({ ...BASE, "specs/core/alpha.md": spec("alpha", { criteria }), "specs/core/alpha.bind.yaml": bind }, ({ root, sha }) => {
    const { errors } = checkBindings(root, { rev: sha });
    assert.equal(errors.length, 1, errors.join("\n"));
    assert.ok(errors[0].includes("FR-004"), errors[0]);
  });
});

test("an ID without the bold is a definition, and one in a sentence is not", () => {
  assert.equal(definedCriterion("- FR-065: x"), "FR-065");
  assert.equal(definedCriterion("- AC-075:（title）x"), "AC-075");
  assert.equal(definedCriterion("- FR-065 is told"), undefined);
  assert.equal(definedCriterion("FR-065: x"), undefined);
});

test("AC-009: a glob matching no tracked file fails for a current spec only", () => {
  const bind = "spec: alpha\ncriteria:\n  AC-001:\n    impl:\n      - src/**/*.js\n    verify:\n      - tests/missing/*.js\n";
  withRepo({ ...BASE, "specs/core/alpha.bind.yaml": bind }, ({ root, sha }) => {
    const { errors } = checkBindings(root, { rev: sha });
    assert.equal(errors.length, 1, errors.join("\n"));
    assert.ok(errors[0].includes("tests/missing/*.js") && errors[0].includes("AC-001"), errors[0]);
  });
  withRepo(
    { ...BASE, "specs/core/alpha.md": spec("alpha", { status: "retired" }), "specs/core/alpha.bind.yaml": bind },
    ({ root, sha }) => assert.deepEqual(checkBindings(root, { rev: sha }).errors, []),
  );
});

test("AC-010: every criterion has exactly one state and an exclusion needs a reason", () => {
  const bind = "spec: alpha\ncriteria:\n  FR-001:\n    excluded: retired behaviour with no code\n  AC-001:\n    impl:\n      - src/a.js\n";
  withRepo({ ...BASE, "specs/core/alpha.bind.yaml": bind }, ({ root, sha }) => {
    assert.deepEqual(checkBindings(root, { rev: sha }).errors, []);
    const alpha = buildRegistry(root, sha).specs.find((s) => s.id === "alpha");
    assert.equal(alpha.criteria["FR-001"].state, "excluded");
    assert.equal(alpha.criteria["AC-001"].state, "bound");
    assert.deepEqual(alpha.unbound, []);
  });
  for (const bad of [
    "spec: alpha\ncriteria:\n  FR-001:\n    excluded: \"\"\n",
    "spec: alpha\ncriteria:\n  FR-001:\n    excluded: reason\n    impl:\n      - src/a.js\n",
    "spec: alpha\ncriteria:\n  FR-001:\n",
  ]) {
    withRepo({ ...BASE, "specs/core/alpha.bind.yaml": bad }, ({ root, sha }) => {
      const { errors } = checkBindings(root, { rev: sha });
      assert.ok(errors.some((e) => e.includes("criteria.FR-001")), `${bad}\n${errors.join("\n")}`);
    });
  }
});

test("AC-011: a binding-only commit keeps the version and reports no inconsistency", () => {
  withRepo(BASE, ({ root, sha: base }) => {
    const head = commit(root, { "specs/core/alpha.bind.yaml": "spec: alpha\ncriteria:\n  FR-001:\n    impl:\n      - src/a.js\n" });
    const result = checkBindings(root, { rev: head, base });
    assert.deepEqual(result.errors, []);
    assert.deepEqual(result.warnings, []);
    const alpha = buildRegistry(root, head).specs.find((s) => s.id === "alpha");
    assert.equal(alpha.version, 1);
    assert.equal(alpha.revision, 1);
  });
});

test("AC-012: a file lookup returns every matching spec, criterion and invariant", () => {
  const files = {
    ...BASE,
    "specs/core/alpha.md": spec("alpha", { invariants: ["INV-001"] }),
    "specs/core/alpha.bind.yaml":
      "spec: alpha\ncriteria:\n  FR-001:\n    impl:\n      - src/*.js\n  AC-001:\n    verify:\n      - tests/a.test.js\ninvariants:\n  INV-001:\n    from:\n      - src/a.js\n    to:\n      - src/b.js\n",
    "specs/core/beta.md": spec("beta", { version: 3 }),
    "specs/core/beta.bind.yaml": "spec: beta\ncriteria:\n  FR-001:\n    impl:\n      - src/a.js\n",
  };
  withRepo(files, ({ root, sha }) => {
    assert.deepEqual(lookupFile(root, sha, "src/a.js"), [
      { spec: "alpha", version: 1, revision: 1, criteria: ["FR-001"], invariants: ["INV-001"] },
      { spec: "beta", version: 3, revision: 1, criteria: ["FR-001"], invariants: [] },
    ]);
    assert.deepEqual(lookupFile(root, sha, "README.md"), []);
  });
});

test("AC-013: the registry is deterministic and reflects every binding file", () => {
  const bind = "spec: alpha\ncriteria:\n  FR-001:\n    impl:\n      - src/*.js\n";
  withRepo({ ...BASE, "specs/core/alpha.bind.yaml": bind }, ({ root, sha }) => {
    const first = JSON.stringify(buildRegistry(root, sha));
    assert.equal(JSON.stringify(buildRegistry(root, sha)), first);
    const registry = JSON.parse(first);
    assert.deepEqual(registry.files["src/b.js"], [{ spec: "alpha", version: 1, revision: 1, criteria: ["FR-001"], invariants: [] }]);
    assert.deepEqual(verifyRegistry(root, sha, registry), []);
    delete registry.specs.find((s) => s.id === "alpha").criteria["FR-001"];
    assert.ok(verifyRegistry(root, sha, registry).some((e) => e.includes("FR-001")));
  });
});

test("AC-014: the file stem, spec key and spec id must agree", () => {
  withRepo({ ...BASE, "specs/core/alpha.bind.yaml": "spec: beta\ncriteria: {}\n" }, ({ root, sha }) => {
    assert.ok(checkBindings(root, { rev: sha }).errors.some((e) => e.includes("spec")));
  });
  withRepo({ ...BASE, "specs/core/gamma.bind.yaml": "spec: gamma\n" }, ({ root, sha }) => {
    assert.ok(checkBindings(root, { rev: sha }).errors.some((e) => e.includes("gamma")));
  });
  withRepo({ ...BASE, "specs/core/alpha.md": spec("alpha").replace("id: alpha", "id: other"), "specs/core/alpha.bind.yaml": "spec: alpha\n" }, ({ root, sha }) => {
    assert.ok(checkBindings(root, { rev: sha }).errors.some((e) => e.includes("alpha.bind.yaml")));
  });
});

test("AC-015: an unknown SHA is an error, not an unbound result", () => {
  withRepo(BASE, ({ root }) => {
    const missing = "0123456789abcdef0123456789abcdef01234567";
    assert.throws(() => lookupFile(root, missing, "src/a.js"), /cannot read commit/);
    assert.throws(() => checkBindings(root, { rev: missing }), /cannot read commit/);
  });
});

test("AC-016: criterion shrink warns, invariant shrink fails, a move is not a shrink", () => {
  const files = {
    ...BASE,
    "specs/core/alpha.md": spec("alpha", { invariants: ["INV-001"] }),
    "specs/core/alpha.bind.yaml":
      "spec: alpha\ncriteria:\n  FR-001:\n    impl:\n      - src/*.js\ninvariants:\n  INV-001:\n    from:\n      - src/*.js\n    to:\n      - tests/*.js\n",
  };
  withRepo(files, ({ root, sha: base }) => {
    const head = commit(root, {
      "specs/core/alpha.bind.yaml":
        "spec: alpha\ncriteria:\n  FR-001:\n    impl:\n      - src/a.js\ninvariants:\n  INV-001:\n    from:\n      - src/a.js\n    to:\n      - tests/*.js\n",
    });
    const { errors, warnings } = checkBindings(root, { rev: head, base });
    assert.ok(warnings.some((w) => w.includes("FR-001") && w.includes("impl")), warnings.join("\n"));
    assert.ok(errors.some((e) => e.includes("INV-001") && e.includes("from")), errors.join("\n"));
  });
  withRepo(files, ({ root, sha: base }) => {
    const head = commit(root, {
      "src/a.js": null,
      "src/b.js": null,
      "lib/a.js": "a",
      "lib/b.js": "b",
      "specs/core/alpha.bind.yaml":
        "spec: alpha\ncriteria:\n  FR-001:\n    impl:\n      - lib/*.js\ninvariants:\n  INV-001:\n    from:\n      - lib/*.js\n    to:\n      - tests/*.js\n",
    });
    const { errors, warnings } = checkBindings(root, { rev: head, base });
    assert.deepEqual(errors, []);
    assert.deepEqual(warnings, []);
  });
  withRepo(files, ({ root, sha: base }) => {
    const head = commit(root, {
      "specs/core/alpha.bind.yaml": "spec: alpha\ncriteria:\n  FR-001:\n    impl:\n      - src/*.js\n",
    });
    assert.ok(checkBindings(root, { rev: head, base }).errors.some((e) => e.includes("INV-001")));
  });
});

test("AC-017: a meaning key on an invariant is a schema violation", () => {
  const files = {
    ...BASE,
    "specs/core/alpha.md": spec("alpha", { invariants: ["INV-001"] }),
    "specs/core/alpha.bind.yaml": "spec: alpha\ninvariants:\n  INV-001:\n    kind: no-dependency\n    from:\n      - src/a.js\n",
  };
  withRepo(files, ({ root, sha }) => {
    const { errors } = checkBindings(root, { rev: sha });
    assert.ok(errors.some((e) => e.includes("invariants.INV-001.kind") && e.includes("spec file")), errors.join("\n"));
  });
});

// ---------------------------------------------------------------- phase 2

const IMPACT = {
  ...BASE,
  "specs/core/alpha.md": spec("alpha", { invariants: ["INV-001"], issues: [8568] }),
  "specs/core/alpha.bind.yaml":
    "spec: alpha\ncriteria:\n  FR-001:\n    impl:\n      - src/a.js\n  AC-001:\n    impl:\n      - src/b.js\ninvariants:\n  INV-001:\n    from:\n      - src/a.js\n",
  "docs/free.md": "free",
};

test("AC-018: a changed bound file names the spec, version, criteria and invariants", () => {
  withRepo(IMPACT, ({ root, sha: base }) => {
    const head = commit(root, { "src/a.js": "changed", "docs/free.md": "changed" });
    const { impacts, warnings } = impactOf(root, { rev: head, base });
    assert.deepEqual(impacts, [
      { spec: "alpha", version: 1, revision: 1, files: ["src/a.js"], criteria: ["FR-001"], invariants: ["INV-001"], bindings: [] },
    ]);
    assert.ok(warnings.some((w) => w.includes("alpha") && w.includes("v1") && w.includes("src/a.js") && w.includes("FR-001") && w.includes("INV-001")), warnings.join("\n"));
    assert.ok(!warnings.some((w) => w.includes("docs/free.md")));
  });
  withRepo(IMPACT, ({ root, sha: base }) => {
    const head = commit(root, { "docs/free.md": "changed" });
    assert.deepEqual(impactOf(root, { rev: head, base }), { impacts: [], warnings: [] });
  });
  withRepo(IMPACT, ({ root, sha: base }) => {
    const head = commit(root, { "src/b.js": null });
    const { impacts } = impactOf(root, { rev: head, base });
    assert.deepEqual(impacts.map((i) => [i.spec, i.files, i.criteria]), [["alpha", ["src/b.js"], ["AC-001"]]]);
  });
});

test("AC-019: a binding-only change names the criteria whose bindings changed", () => {
  withRepo(IMPACT, ({ root, sha: base }) => {
    const head = commit(root, {
      "specs/core/alpha.bind.yaml":
        "spec: alpha\ncriteria:\n  FR-001:\n    impl:\n      - src/a.js\n  AC-001:\n    impl:\n      - src/*.js\ninvariants:\n  INV-001:\n    from:\n      - src/a.js\n",
    });
    const { impacts, warnings } = impactOf(root, { rev: head, base });
    assert.deepEqual(impacts, [{ spec: "alpha", version: 1, revision: 1, files: [], criteria: [], invariants: [], bindings: ["AC-001"] }]);
    assert.ok(warnings.some((w) => w.includes("AC-001") && w.includes("binding")), warnings.join("\n"));
    assert.ok(!warnings.some((w) => w.includes("FR-001")));
  });
});

test("AC-020: a PR that references none of the spec issues is warned", () => {
  withRepo(IMPACT, ({ root, sha: base }) => {
    const head = commit(root, { "src/a.js": "changed" });
    const unrelated = impactOf(root, { rev: head, base, prText: "fix: tweak (#1)" }).warnings;
    assert.ok(unrelated.some((w) => w.includes("#8568") && w.includes("alpha")), unrelated.join("\n"));
    const related = impactOf(root, { rev: head, base, prText: "fix: tweak\n\nRefs #8568" }).warnings;
    assert.ok(!related.some((w) => w.includes("does not reference")), related.join("\n"));
    const pushed = impactOf(root, { rev: head, base }).warnings;
    assert.ok(!pushed.some((w) => w.includes("does not reference")), pushed.join("\n"));
  });
});

test("AC-021: impact warnings never fail; an unreadable commit exits 2", () => {
  const script = fileURLToPath(new URL("./spec-bindings.mjs", import.meta.url));
  withRepo(IMPACT, ({ root, sha: base }) => {
    const head = commit(root, { "src/a.js": "changed" });
    const run = (...args) => {
      try {
        execFileSync(process.execPath, [script, "impact", "--root", root, ...args], { encoding: "utf8", stdio: "pipe" });
        return 0;
      } catch (error) {
        return error.status;
      }
    };
    assert.equal(run("--rev", head, "--base", base), 0);
    assert.equal(run("--rev", head, "--base", "0123456789abcdef0123456789abcdef01234567"), 2);
  });
});
