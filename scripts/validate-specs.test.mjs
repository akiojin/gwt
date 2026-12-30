// spec-validate: one fixture tree per rule, mutated from a spec that passes.
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";

import { readSpecFile } from "./spec-file.mjs";
import { changeProblems, validateSpecs } from "./validate-specs.mjs";

const HEADINGS = ["目的と対象範囲", "対象外", "用語", "振る舞い", "機能要件", "受け入れ基準", "非機能要件", "依存仕様", "変更履歴"];

function spec({ id = "alpha", area = "core", front = {}, headings = HEADINGS, sections = {} } = {}) {
  const fields = { id, title: "t", area, version: 1, revision: 1, status: "current", depends_on: "[]", ...front };
  const head = Object.entries(fields).map(([key, value]) => `${key}: ${value}`).join("\n");
  const body = headings.map((heading) => `## ${heading}\n\n${sections[heading] ?? "なし"}\n`).join("\n");
  return `---\n${head}\n---\n\n# t\n\n${body}`;
}

function problemsFor(t, files, only = []) {
  const root = mkdtempSync(join(tmpdir(), "gwt-spec-validate-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  for (const [path, text] of Object.entries(files)) {
    mkdirSync(dirname(join(root, path)), { recursive: true });
    writeFileSync(join(root, path), text);
  }
  return validateSpecs(root, only.map((path) => join(root, path))).problems;
}

test("a well-formed tree passes, and README/MIGRATION at the top are not specs", (t) => {
  const files = {
    "specs/README.md": "# readme\n",
    "specs/MIGRATION.md": "- [ ] not a spec\n",
    "specs/core/alpha.md": spec(),
    "specs/gui/beta.md": spec({ id: "beta", area: "gui", front: { depends_on: "\n  - alpha" } }),
  };
  assert.deepEqual(problemsFor(t, files), []);
});

const cases = [
  ["front-matter", { "specs/core/alpha.md": "# no front matter\n" }],
  ["id", { "specs/core/alpha.md": spec({ id: "other" }) }],
  ["area", { "specs/core/alpha.md": spec({ area: "gui" }) }],
  ["id-unique", { "specs/core/alpha.md": spec(), "specs/gui/alpha.md": spec({ area: "gui" }) }],
  ["version", { "specs/core/alpha.md": spec({ front: { version: "v1" } }) }],
  ["revision", { "specs/core/alpha.md": spec({ front: { revision: "" } }) }],
  ["status", { "specs/core/alpha.md": spec({ front: { status: "draft" } }) }],
  ["depends_on", { "specs/core/alpha.md": spec({ front: { depends_on: "\n  - missing" } }) }],
  ["headings", { "specs/core/alpha.md": spec({ headings: HEADINGS.filter((heading) => heading !== "用語") }) }],
  ["headings", { "specs/core/alpha.md": spec({ headings: [...HEADINGS.slice(1), HEADINGS[0]] }) }],
  ["checkbox", { "specs/core/alpha.md": spec({ sections: { 受け入れ基準: "- [ ] AC-001: x" } }) }],
  ["conflict-mark", { "specs/core/alpha.md": spec({ sections: { 振る舞い: "<<<<<<< HEAD\nx\n=======\ny\n>>>>>>> develop" } }) }],
  ["conflict-mark", { "specs/core/alpha.md": spec().replace("version: 1", "<<<<<<< HEAD\nversion: 1\n=======\nversion: 2\n>>>>>>> develop") }],
  ["criterion-form", { "specs/core/alpha.md": spec({ sections: { 機能要件: "- **FR-001: x" } }) }],
  ["criterion-form", { "specs/core/alpha.md": spec({ sections: { 機能要件: "- FR-001**: x" } }) }],
  ["non-functional", { "specs/core/alpha.md": spec({ sections: { 非機能要件: "" } }) }],
];
for (const [rule, files] of cases) {
  test(`reports ${rule}`, (t) => {
    const problems = problemsFor(t, files);
    assert.ok(problems.some((problem) => problem.includes(`: ${rule}: `)), problems.join("\n"));
  });
}

test("content inside a fenced block is not read as headings or checkboxes", (t) => {
  const fenced = "```markdown\n## 用語\n- [ ] example\n<<<<<<< HEAD\n- **FR-001: x\n```";
  assert.deepEqual(problemsFor(t, { "specs/core/alpha.md": spec({ sections: { 振る舞い: fenced } }) }), []);
});

test("named files limit the report but still see the whole tree", (t) => {
  const files = {
    "specs/core/alpha.md": spec(),
    "specs/core/broken.md": "# no front matter\n",
    "specs/gui/beta.md": spec({ id: "beta", area: "gui", front: { depends_on: "\n  - alpha" } }),
  };
  assert.deepEqual(problemsFor(t, files, ["specs/gui/beta.md"]), []);
  assert.equal(problemsFor(t, files, ["specs/README.md"]).length, 1);
});

const RULES = { 機能要件: "- **FR-001**: a\n- **FR-002（title）**: b", 受け入れ基準: "- **AC-001**: c" };
const before = (sections = {}, front = {}) => spec({ sections: { ...RULES, ...sections }, front });
const after = (sections = {}, front = {}) => before(sections, { version: 2, ...front });
const read = (text) => text && readSpecFile("specs/core/alpha.md", text);
const rulesOf = (was, now) => changeProblems(read(was), read(now)).map(([rule]) => rule);

const changes = [
  ["criterion-gone", before(), after({ 機能要件: "- **FR-001**: a" })],
  ["criterion-twice", before(), after({ 機能要件: `${RULES.機能要件}\n- **FR-002**: other` })],
  ["criterion-place", before(), after({ 振る舞い: "- **FR-003**: d" })],
  ["criterion-place", before(), after({ 機能要件: `${RULES.機能要件}\n- **AC-002**: d` })],
  ["version-raise", before(), before({ 用語: "x" })],
  ["version-raise", before({}, { version: 3 }), after()],
  ["criterion-twice", null, before({ 機能要件: "- **FR-001**: a\n- **FR-001**: b" })],
  ["criterion-place", null, before({ 設計: "", 振る舞い: "- **AC-002**: a" })],
];
for (const [rule, was, now] of changes) {
  test(`a change is reported for ${rule}${was === null ? " in a new spec" : ""}`, () => assert.deepEqual(rulesOf(was, now), [rule]));
}

test("a rule may move, change, retire or become a kept 欠番 line", () => {
  const kept = "- **FR-002（title）**: 欠番（誤って振った）\n- **FR-001**: 廃止済み。a\n- **FR-003**: new";
  assert.deepEqual(rulesOf(before(), after({ 機能要件: kept })), []);
  assert.deepEqual(rulesOf(before(), after({ 用語: "wording" }, { version: 1, revision: 2 })), []);
  assert.deepEqual(rulesOf(null, before()), []);
});

test("a rule that is still there in a form nobody reads is told to be rewritten", () => {
  for (const line of ["- FR-002（replaced in v2）: b", "- **FR-002: 欠番**", "- FR-002 は欠番", "- ~~**FR-002**: b~~"]) {
    assert.deepEqual(rulesOf(before(), after({ 機能要件: `- **FR-001**: a\n${line}` })), ["criterion-form"], line);
  }
});

test("a repeated or misplaced number from before is not reported again", () => {
  const old = { 振る舞い: "- **AC-009**: x", 機能要件: "- **FR-001**: a\n- **FR-001**: b" };
  assert.deepEqual(rulesOf(before(old), after({ ...old, 用語: "x" })), []);
});

test("the base is where the branch left it, and a deleted or renamed spec is reported", (t) => {
  const root = mkdtempSync(join(tmpdir(), "gwt-spec-validate-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const git = (...args) => execFileSync("git", ["-C", root, "-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", ...args], { stdio: "pipe" });
  const write = (path, text) => {
    mkdirSync(dirname(join(root, path)), { recursive: true });
    writeFileSync(join(root, path), text);
  };
  const commit = () => {
    git("add", "-A");
    git("commit", "-q", "-m", "c");
  };
  git("init", "-q", "-b", "main");
  for (const id of ["alpha", "beta"]) write(`specs/core/${id}.md`, spec({ id, sections: RULES }));
  commit();
  git("checkout", "-q", "-b", "work");
  write("specs/core/alpha.md", spec({ sections: { ...RULES, 用語: "x" } }));
  write("specs/core/alpha.bind.yaml", "spec: alpha\n");
  write("specs/core/gamma.md", spec({ id: "gamma", sections: { 機能要件: "- **AC-001**: a" } }));
  commit();
  git("checkout", "-q", "main");
  write("specs/core/beta.md", spec({ id: "beta", sections: { ...RULES, 用語: "x" }, front: { version: 2 } }));
  commit();
  git("checkout", "-q", "work");
  const names = () => validateSpecs(root, [], "main").problems.map((problem) => problem.split(": ").slice(0, 2).join(" "));
  assert.deepEqual(names(), ["specs/core/alpha.md version-raise", "specs/core/gamma.md criterion-place"]);
  assert.deepEqual(validateSpecs(root).problems, []);
  write("specs/core/delta.md", spec({ id: "delta", sections: { 機能要件: "- **FR-001**: a\n- **FR-001**: b" } }));
  assert.ok(names().includes("specs/core/delta.md criterion-twice"), "a spec that is not in Git yet is compared too");
  rmSync(join(root, "specs/core/delta.md"));
  renameSync(join(root, "specs/core/beta.md"), join(root, "specs/core/moved.md"));
  assert.ok(names().includes("specs/core/beta.md spec-gone"));
  assert.throws(() => validateSpecs(root, [], "no-such-rev"));
});

test("--base without a commit is refused, not taken as no base", () => {
  const { status, stderr } = spawnSync(process.execPath, [join(import.meta.dirname, "validate-specs.mjs"), "--base"], { encoding: "utf8" });
  assert.equal(status, 2, stderr);
});
