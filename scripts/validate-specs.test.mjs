// spec-validate: one fixture tree per rule, mutated from a spec that passes.
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";

import { validateSpecs } from "./validate-specs.mjs";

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
  ["non-functional", { "specs/core/alpha.md": spec({ sections: { 非機能要件: "" } }) }],
];
for (const [rule, files] of cases) {
  test(`reports ${rule}`, (t) => {
    const problems = problemsFor(t, files);
    assert.ok(problems.some((problem) => problem.includes(`: ${rule}: `)), problems.join("\n"));
  });
}

test("content inside a fenced block is not read as headings or checkboxes", (t) => {
  const fenced = "```markdown\n## 用語\n- [ ] example\n```";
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
