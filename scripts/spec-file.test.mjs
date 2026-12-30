// Tests for scripts/spec-file.mjs (specs/core/spec-management.md AC-042..AC-046).
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";

import { checkBindings, lookupFile } from "./spec-bindings.mjs";
import { bindingsOf, formatSpec, jsonProblems, markdownBody, parseSpecJson, readSpecFile, sentences } from "./spec-file.mjs";
import { changeProblems, validateSpecs } from "./validate-specs.mjs";

const fixture = (name) => readFileSync(new URL(`./fixtures/spec-file/${name}`, import.meta.url), "utf8");
const SAMPLE = fixture("sample.json");
const BODY = fixture("sample.body.txt");
const spec = () => JSON.parse(SAMPLE);
const rules = (text) => jsonProblems(text).map(([rule]) => rule);

test("JSON is read as the one text all readers write out (AC-042)", () => {
  assert.equal(markdownBody(spec()), BODY);
  const read = readSpecFile("specs/core/sample.json", SAMPLE);
  assert.equal(read.body, BODY);
  assert.deepEqual([read.fields.version, read.fields.revision, read.fields.issues], [3, 2, [8153]]);
});

test("the written form is one, and a second pass changes nothing (AC-043)", () => {
  assert.deepEqual(jsonProblems(SAMPLE), []);
  assert.equal(formatSpec(spec()), SAMPLE);
  const { sections, intro, ...header } = spec();
  const shuffled = JSON.stringify({ sections, intro, ...Object.fromEntries(Object.entries(header).reverse()) });
  assert.equal(formatSpec(JSON.parse(shuffled)), SAMPLE);
  assert.deepEqual(rules(shuffled), ["json-format"]);
  assert.deepEqual(rules(SAMPLE.replace('"version": 3,', '"version": 3.0,')), ["json-format"]);
});

test("sentences join to what they were", () => {
  const texts = ["", "。", "。。", "「中。」と外。次", "（中。）次。\n", "`a。b`。", "\n\n", "a\n。b", "終わり。**\n次", BODY];
  for (const text of texts) assert.equal([sentences(text)].flat().join(""), text);
  assert.deepEqual(sentences("一。二。（三。）四「五。」六。"), ["一。", "二。", "（三。）", "四「五。」六。"]);
});

test("a broken or badly shaped file is told with its place (AC-044)", () => {
  const cut = SAMPLE.replace('"version": 3,', '"version": 3');
  assert.match(jsonProblems(cut)[0][1], /^line 6, column 3: /);
  assert.match(jsonProblems(SAMPLE.slice(0, 900))[0][1], /^line \d+, column \d+: /);
  assert.equal(readSpecFile("specs/core/sample.json", cut), null);
  const wrong = [
    [(s) => delete s.issues, /"issues" is missing/],
    [(s) => (s.version = "3"), /"version" is not a whole number/],
    [(s) => (s.owner = "x"), /"owner" is not a key/],
    [(s) => (s.sections[4].entries[1].id = "FR 1"), /sections\[4\] \(機能要件\)\[1\] \(FR 1\)\.id is not a number such as FR-001/],
    [(s) => (s.sections[4].entries[1].tex = "x"), /\.tex does not belong/],
    [(s) => delete s.sections[4].entries[1].text, /\.text is missing/],
    [(s) => (s.sections[4].entries[3].status = "gone"), /\.status is not "retired" or "unused"/],
    [(s) => s.sections[4].entries.push({}), /is none of/],
  ];
  for (const [change, message] of wrong) {
    const broken = spec();
    change(broken);
    const [[rule, detail]] = jsonProblems(JSON.stringify(broken));
    assert.equal(rule, "json");
    assert.match(detail, message);
  }
});

test("a key given twice is told, wherever it stands (AC-044)", () => {
  const twice = SAMPLE.replace('  "status": "current",', '  "status": "retired",\n  "status": "current",');
  assert.match(jsonProblems(twice)[0][1], /^line 8, column 3: the key "status" is given twice/);
  const inside = SAMPLE.replace('"id": "FR-001",', '"id": "FR-001",\n          "id": "FR-009",');
  assert.match(jsonProblems(inside)[0][1], /the key "id" is given twice/);
});

test("a numbered rule and a heading are not hidden in a text", () => {
  const hidden = spec();
  hidden.sections[4].entries.push({ item: "FR-009: x" }, { text: "## 用語" });
  assert.deepEqual(rules(formatSpec(hidden)), ["criterion-form", "json-form"]);
});

test("the schema names the keys the check knows", () => {
  const schema = JSON.parse(readFileSync(new URL("../specs/spec.schema.json", import.meta.url), "utf8"));
  assert.deepEqual(schema.required.sort(), Object.keys(spec()).sort());
  const probe = (kind, key) => {
    const broken = spec();
    broken.sections[2].entries = [{ ...kind, [key]: {} }];
    return parseSpecJson(JSON.stringify(broken)).problem;
  };
  for (const { properties, required } of schema.$defs.entry.oneOf) {
    const kind = Object.fromEntries(required.map((key) => [key, key === "id" ? "FR-001" : key === "version" || key === "revision" ? 1 : "x"]));
    for (const key of Object.keys(properties)) assert.doesNotMatch(probe(kind, key), /does not belong/, key);
    assert.match(probe(kind, "other"), /does not belong/);
  }
});

test("a JSON specification holds its bindings (AC-045)", (t) => {
  assert.deepEqual(Object.keys(bindingsOf(spec()).criteria), ["FR-002", "AC-001", "AC-3431-RD1"]);
  const root = mkdtempSync(join(tmpdir(), "gwt-spec-file-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const git = (...args) => execFileSync("git", ["-C", root, "-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", ...args], { stdio: "pipe" });
  const write = (path, text) => {
    mkdirSync(dirname(join(root, path)), { recursive: true });
    writeFileSync(join(root, path), text);
  };
  git("init", "-q");
  for (const path of ["src/a.rs", "tests/a.rs", "a/a.rs", "b/b.rs"]) write(path, "x\n");
  write("specs/core/sample.json", SAMPLE);
  git("add", "-A");
  git("commit", "-q", "-m", "c");
  assert.deepEqual(checkBindings(root), { errors: [], warnings: [] });
  assert.deepEqual(lookupFile(root, "HEAD", "src/a.rs").map(({ spec: id, criteria }) => [id, criteria]), [["sample", ["FR-002"]]]);
});

const markdown = (body, version = 3) =>
  `---\nid: sample\ntitle: 見本 — "引用"と: 記号\narea: core\nversion: ${version}\nrevision: 2\nstatus: current\ndepends_on:\n  - other\nissues:\n  - 8153\nsupersedes_issues: []\n---\n${body}`;
const change = (was, now) => changeProblems(readSpecFile("specs/core/sample.md", was), readSpecFile("specs/core/sample.json", now)).map(([rule]) => rule);

test("going from Markdown to JSON is compared rule by rule and word by word (AC-046)", () => {
  assert.deepEqual(change(markdown(BODY), SAMPLE), []);
  // The older form of a number is the same rule.
  assert.deepEqual(change(markdown(BODY.replace("- **AC-001**: ", "- AC-001: ").replace("**FR-001（題）**（原典 US-1）: ", "FR-001（題）（原典 US-1）: ")), SAMPLE), []);
  const dropped = spec();
  dropped.sections[4].entries.splice(2, 1);
  assert.deepEqual(change(markdown(BODY), formatSpec(dropped)), ["criterion-gone", "version-raise"]);
  assert.deepEqual(change(markdown(BODY), SAMPLE.replace("前の決まり。", "前の別の決まり。")), ["version-raise"]);
  assert.deepEqual(change(markdown(BODY, 2), SAMPLE), []);
  // A number that Markdown did not read as a rule was there before all the same.
  const quoted = (body) => body.replace("\n## 機能要件\n\n", "\n## 機能要件\n\n- **FR-008** 前の書き方。\n- **FR-008**: 前の書き方。\n");
  const twice = spec();
  const rule = { id: "FR-008", text: "前の書き方。" };
  twice.sections.find(({ heading }) => heading === "機能要件").entries.unshift(rule, { ...rule, text: "直した書き方。" });
  assert.deepEqual(change(markdown(quoted(BODY)), formatSpec(twice)), ["version-raise"]);
  assert.deepEqual(change(markdown(BODY), formatSpec(twice)), ["criterion-twice", "version-raise"]);
  // The specs it names became JSON with it.
  assert.ok(BODY.includes("specs/core/other.md"));
  assert.deepEqual(change(markdown(BODY), SAMPLE.replaceAll("specs/core/other.md", "specs/core/other.json")), []);
});

test("one specification has one file, and a binding alone raises no version", (t) => {
  const root = mkdtempSync(join(tmpdir(), "gwt-spec-file-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  mkdirSync(join(root, "specs/core"), { recursive: true });
  writeFileSync(join(root, "specs/core/sample.json"), SAMPLE);
  assert.deepEqual(validateSpecs(root).problems, ['specs/core/sample.json: depends_on: "other" is not the id of a spec file']);
  writeFileSync(join(root, "specs/core/sample.md"), markdown(BODY));
  assert.equal(validateSpecs(root).problems.filter((problem) => problem.includes("id-unique")).length, 2);
  const bound = readSpecFile("x.json", SAMPLE.replace('"src/**"', '"src/a.rs"'));
  assert.deepEqual(changeProblems(readSpecFile("x.json", SAMPLE), bound), []);
});

test("a break is named where it is, and nothing passes that gwt cannot read", () => {
  const place = (text) => parseSpecJson(text).problem?.split(": ")[0];
  assert.equal(place('{\n  "id": tru,\n  "title": "x"\n}\n'), "line 2, column 12");
  assert.equal(place('{\n<<<<<<< HEAD\n  "id": "x"\n}\n'), "line 2, column 1");
  assert.equal(place('{\n  "id": "x"\n'), "line 3, column 1");
  assert.match(parseSpecJson(SAMPLE.replace("8153", "-8153")).problem, /"issues" is not a list of whole numbers/);
  assert.match(parseSpecJson(SAMPLE.replace('"title": "', '"title": "\\ud800')).problem, /"title" is not/);
});
