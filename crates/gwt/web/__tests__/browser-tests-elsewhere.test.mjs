// The browser suite skips what needs the real gwt, and a skipped test looks
// like one that passed. crates/gwt/playwright/elsewhere.json names each of them.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";
import test from "node:test";

const suite = resolve(import.meta.dirname, "../../playwright");
const require = createRequire(import.meta.url);
const SkipsReporter = require(join(suite, "skips-reporter.cjs"));
const list = JSON.parse(readFileSync(join(suite, "elsewhere.json"), "utf8"));

test("every test in the list is still in its file, once", () => {
  const rows = SkipsReporter.named(list), escape = text => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  assert.equal(new Set(rows.map(String)).size, rows.length);
  for (const [file, title] of rows) {
    const source = readFileSync(join(suite, "tests", file), "utf8"), last = title.split(" › ").at(-1);
    // A title may be written with a part that changes.
    const written = source.includes(last) || [...source.matchAll(/`((?:[^`\\]|\\.)*\$\{(?:[^`\\]|\\.)*)`/g)]
      .some(([, text]) => new RegExp(`^${text.split(/\$\{[^}]*\}/).map(escape).join(".*")}$`).test(last));
    assert.ok(written, `${file} has no test "${last}"`);
  }
});

test("a test that no check runs says why, and one of another check names it", () => {
  const checks = readFileSync(resolve(suite, "../../../.github/workflows/test.yml"), "utf8");
  for (const { why } of list.none) assert.ok(why.trim());
  for (const { check, file, test: title } of list.otherChecks) {
    const [, step] = check.split("test.yml: "), at = checks.indexOf(`- name: ${step}\n`);
    assert.ok(at > 0, check);
    const body = checks.slice(at, checks.indexOf("\n      - name:", at + 1));
    assert.ok(body.includes(file), `${step} does not run ${file}`);
    const chosen = body.match(/--grep '([^'$]+)\$?'/)[1];
    assert.ok(title.replaceAll(" › ", " ").includes(chosen), `${step} does not choose "${title}"`);
  }
});

test("a run fails for a skip that is not in the list, and for one in the list that ran", () => {
  const { error } = console, said = [];
  console.error = text => said.push(text);
  try {
    const end = (tests, status = "passed") => {
      const reporter = new SkipsReporter();
      reporter.onBegin({}, { allTests: () => tests.map(([file, title, outcome]) => ({ location: { file: `/tests/${file}` }, titlePath: () => ["", "chromium-dark", file, ...title.split(" › ")], outcome: () => outcome })) });
      return reporter.onEnd({ status });
    };
    const [[file, title]] = SkipsReporter.named(list);
    assert.equal(end([[file, title, "skipped"], ["chrome.spec.ts", "a new one", "expected"]]), undefined);
    assert.deepEqual(end([["chrome.spec.ts", "a new one", "skipped"]]), { status: "failed" });
    assert.match(said.at(-1), /skipped, and not in the list: chrome\.spec\.ts › a new one/);
    assert.deepEqual(end([[file, title, "expected"]]), { status: "failed" });
    assert.match(said.at(-1), /ran here, so take it out of the list/);
    assert.equal(end([["chrome.spec.ts", "a new one", "skipped"]], "interrupted"), undefined);
  } finally { console.error = error; }
});
