import assert from "node:assert/strict";
import test from "node:test";
import { plan, sum } from "./live-visual-run.mjs";

const reporter = "--reporter=list,/evidence/reporter.cjs";

test("a run that is asked for nothing is the dark theme with the runner's own report", () => {
  assert.deepEqual(plan(["--shard=2/2"]), { wanted: [], part: 2, parts: 2, options: [], projects: ["chromium-dark"], reporter: "--reporter=json" });
  assert.deepEqual(plan(["a.spec.ts", "b.spec.ts"]), { wanted: ["a.spec.ts", "b.spec.ts"], part: 1, parts: 1, options: [], projects: ["chromium-dark"], reporter: "--reporter=json" });
});

// Issue #9895: verify.run puts --trace=on and its reporter after the command.
test("the options of verify.run reach Playwright with and without a separator", () => {
  const bare = plan(["pm.spec.ts", "--trace=on", reporter]);
  assert.deepEqual(bare, { wanted: ["pm.spec.ts"], part: 1, parts: 1, options: ["--trace=on"], projects: ["chromium-dark"],
    reporter: "--reporter=json,list,/evidence/reporter.cjs" });
  const separated = plan(["pm.spec.ts", "--", "--project=chromium-light", "--trace=on", reporter]);
  assert.deepEqual(separated, { ...bare, projects: ["chromium-light"] });
});

test("an asked reporter is added to the report that gives the verdict, never in its place", () => {
  assert.equal(plan(["--", "--reporter=json"]).reporter, "--reporter=json");
  assert.equal(plan(["--", "--reporter", "line,/r.cjs", "--reporter=json,/s.cjs"]).reporter, "--reporter=json,line,/r.cjs,/s.cjs");
});

test("each asked theme is a run of its own, and other options stay as they were given", () => {
  const both = plan(["pm.spec.ts", "--", "--project=chromium-dark", "--project", "chromium-light", "--project=chromium-dark", "--grep", "two words", "--workers=1"]);
  assert.deepEqual(both.projects, ["chromium-dark", "chromium-light"]);
  assert.deepEqual(both.options, ["--grep", "two words", "--workers=1"]);
});

test("an option whose value is a word of its own is read only after the separator", () => {
  // Before it, a word without dashes is a spec file: the two cannot be told apart there.
  for (const argv of [["a.spec.ts", "--project", "chromium-light", "--trace=on"], ["--grep", "two words", "a.spec.ts"], ["a.spec.ts", "--reporter"]]) {
    assert.throws(() => plan(argv), /--\w[\w-]*=value, or put it after --/, argv.join(" "));
  }
  assert.throws(() => plan(["--", "--reporter"]), /--reporter needs a value/);
  assert.deepEqual(plan(["a.spec.ts", "--quiet", "--", "--grep", "two words"]).options, ["--quiet", "--grep", "two words"]);
});

const passed = { chromium_dark_passed: 1, chromium_light_passed: 0, failed: 0, status: "passed" };

test("the evidence of every run is added up", () => {
  assert.deepEqual(sum([passed, { ...passed, chromium_dark_passed: 0, chromium_light_passed: 2, artifacts: ["/a.png"] }, { ...passed, diagnostics: ["note"] }]),
    { chromium_dark_passed: 2, chromium_light_passed: 2, failed: 0, status: "passed", artifacts: ["/a.png"], diagnostics: ["note"] });
});

test("a run without a report, a failure and a window each leave the sum without a pass", () => {
  assert.equal(sum([]).status, "missing");
  assert.deepEqual(sum([passed, undefined]), { ...passed, status: "missing" });
  assert.deepEqual(sum([{ ...passed, status: "failed", failed: 1 }, passed]), { ...passed, chromium_dark_passed: 2, failed: 1, status: "failed" });
  assert.deepEqual(sum([{ ...passed, chromium_dark_passed: 0, failed: 1, status: "failed", headed_launches: 1 }, passed]),
    { ...passed, failed: 1, status: "failed", headed_launches: 1 });
  assert.equal(sum([{ ...passed, status: "interrupted" }, { ...passed, status: "failed" }]).status, "interrupted");
});
