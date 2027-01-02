const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");
const Reporter = require("./headed_e2e_reporter.cjs");

function trace(colorScheme, { headless = true, browserName = "chromium", launch = true, version = 7 } = {}) {
  return [
    { type: "context-options", origin: "testRunner", version },
    ...(launch ? [
      { type: "before", callId: "launch", apiName: "browserType.launch", params: { headless: String(headless) } },
      { type: "after", callId: "launch" },
    ] : []),
    { type: "context-options", origin: "library", version, browserName, options: { colorScheme } },
  ];
}

async function capture(results, status = "passed", runnerError = false, outputDir, runtime = [], anyMode = false) {
  const temporary = fs.mkdtempSync(path.join(os.tmpdir(), "gwt-headed-test-"));
  const report = path.join(temporary, "report.json");
  const previous = process.env.GWT_HEADED_E2E_REPORT;
  const previousNodeOptions = process.env.NODE_OPTIONS;
  const previousModuleRoot = process.env.GWT_HEADED_E2E_MODULE_ROOT;
  process.env.GWT_HEADED_E2E_REPORT = report;
  try {
    const reporter = new Reporter();
    assert.equal(reporter.anyMode, false, "the repository copy has no marker");
    reporter.anyMode = anyMode;
    reporter.traceEvents = async result => {
      if (result.trace instanceof Error) throw result.trace;
      return result.trace;
    };
    reporter.runtimeContexts = () => runtime;
    reporter.onBegin({ projects: [{ outputDir }] });
    for (const [colorScheme, resultStatus, events = trace(colorScheme), workerIndex = 0, attachments = []] of results) {
      const currentTest = { id: colorScheme, parent: { project: () => ({ use: { headless: true, browserName: "chromium", colorScheme } }) } };
      const result = { status: resultStatus, workerIndex, trace: events, attachments };
      reporter.onTestEnd(currentTest, result);
    }
    if (runnerError) reporter.onError(new Error("runner failed"));
    const ended = await reporter.onEnd({ status });
    assert.equal(process.env.NODE_OPTIONS, previousNodeOptions);
    assert.equal(process.env.GWT_HEADED_E2E_MODULE_ROOT, previousModuleRoot);
    const written = JSON.parse(fs.readFileSync(report, "utf8"));
    // Playwright takes the reporter's verdict as the verdict of the run.
    assert.deepEqual(ended, written.status === status ? undefined : { status: written.status });
    return written;
  } finally {
    if (previous === undefined) delete process.env.GWT_HEADED_E2E_REPORT;
    else process.env.GWT_HEADED_E2E_REPORT = previous;
    if (previousNodeOptions === undefined) delete process.env.NODE_OPTIONS;
    else process.env.NODE_OPTIONS = previousNodeOptions;
    fs.rmSync(temporary, { recursive: true, force: true });
  }
}

test("records actual headless Chromium passes in both themes", async () => {
  assert.deepEqual(await capture([["dark", "passed"], ["light", "passed"]]), {
    chromium_dark_passed: 1, chromium_light_passed: 1, failed: 0, status: "passed",
  });
});

test("records readable absolute paths for screenshot and trace attachments", async () => {
  const temporary = fs.mkdtempSync(path.join(os.tmpdir(), "gwt-headed-artifacts-"));
  const screenshot = path.join(temporary, "screenshot.png");
  const archive = path.join(temporary, "trace.zip");
  fs.writeFileSync(screenshot, "screenshot");
  fs.writeFileSync(archive, "trace");
  try {
    const evidence = await capture([["dark", "passed", trace("dark"), 0, [
      { name: "screenshot", path: path.relative(process.cwd(), screenshot) },
      { name: "trace", path: archive },
      { name: "missing", path: path.join(temporary, "missing.png") },
      { name: "inline", body: Buffer.from("inline") },
    ]]]);
    assert.deepEqual(evidence.artifacts, [screenshot, archive]);
    assert.ok(evidence.artifacts.every(artifact => path.isAbsolute(artifact)));
    assert.deepEqual(evidence.artifacts.map(artifact => fs.readFileSync(artifact, "utf8")), ["screenshot", "trace"]);
  } finally {
    fs.rmSync(temporary, { recursive: true, force: true });
  }
});

test("persists inline PNG attachments beyond reporter cleanup", async () => {
  const outputDir = fs.mkdtempSync(path.join(os.tmpdir(), "gwt-headed-output-"));
  const png = Buffer.from("png attachment");
  try {
    const evidence = await capture([["dark", "passed", trace("dark"), 0, [
      { name: "dark screenshot", contentType: "image/png", body: png },
      { name: "text", contentType: "text/plain", body: Buffer.from("text") },
      { name: "another screenshot", contentType: "image/png", body: png },
    ]]], "passed", false, outputDir);
    assert.equal(evidence.artifacts.length, 2);
    assert.notEqual(evidence.artifacts[0], evidence.artifacts[1]);
    for (const artifact of evidence.artifacts) {
      assert.ok(path.isAbsolute(artifact));
      assert.ok(artifact.startsWith(outputDir + path.sep));
      assert.equal(path.extname(artifact), ".png");
      assert.deepEqual(fs.readFileSync(artifact), png);
    }
  } finally {
    fs.rmSync(outputDir, { recursive: true, force: true });
  }
});

test("all skipped and browser-unused tests do not supply evidence", async () => {
  const evidence = await capture([["dark", "skipped"], ["light", "passed", []]]);
  assert.equal(evidence.chromium_dark_passed + evidence.chromium_light_passed, 0);
});

test("a browser that opened a window fails the run, whatever the project settings say", async () => {
  const evidence = await capture([
    ["dark", "passed", trace("dark", { headless: false })],
    ["light", "passed", trace("light", { browserName: "firefox" })],
  ]);
  assert.equal(evidence.chromium_dark_passed + evidence.chromium_light_passed, 0);
  assert.deepEqual([evidence.headed_launches, evidence.failed, evidence.status], [1, 1, "failed"]);
  assert.match(evidence.diagnostics.join("\n"), /opened a window/);
});

test("measured headless Chromium passes count, and nothing else does", async () => {
  const results = [["dark", "passed", trace("dark")], ["light", "passed", trace("light")]];
  const local = await capture(results);
  assert.deepEqual([local.chromium_dark_passed, local.chromium_light_passed, local.failed], [1, 1, 0]);
  assert.equal(local.headed_launches, undefined, "a run without a window keeps the report as it was");
  const measured = await capture([["dark", "passed", []]], "passed", false, undefined,
    [{ browserName: "chromium", headless: true, colorScheme: "dark" }]);
  assert.equal(measured.chromium_dark_passed, 1);
  const firefox = await capture([["dark", "passed", trace("dark", { browserName: "firefox" })]]);
  assert.equal(firefox.chromium_dark_passed, 0, "only Chromium is evidence");
  const failed = await capture([["dark", "failed", trace("dark")]], "failed");
  assert.deepEqual([failed.chromium_dark_passed, failed.failed], [0, 1]);
});

// gwtd writes the marker beside its copy outside the gwt repository: the
// browser mode of another project's tests is that project's to decide.
test("another project's Chromium counts in either mode, as before", async () => {
  const headed = [["dark", "passed", trace("dark", { headless: false })], ["light", "passed", trace("light", { headless: false })]];
  const traced = await capture(headed, "passed", false, undefined, [], true);
  assert.deepEqual(traced, { chromium_dark_passed: 1, chromium_light_passed: 1, failed: 0, status: "passed" });
  const measured = await capture([["dark", "passed", []]], "passed", false, undefined,
    [{ browserName: "chromium", headless: false, colorScheme: "dark" }, { browserName: "chromium", colorScheme: "light" }], true);
  assert.deepEqual([measured.chromium_dark_passed, measured.chromium_light_passed, measured.headed_launches], [1, 1, undefined]);
  const firefox = await capture([["dark", "passed", trace("dark", { browserName: "firefox" })]], "passed", false, undefined, [], true);
  assert.equal(firefox.chromium_dark_passed, 0, "only Chromium is evidence");
});

// PWDEBUG opens a window after the launch options were read, so what a trace
// says was asked for proves nothing while it is set.
test("a trace is no proof of the mode while the debugger can change it", async () => {
  const previous = process.env.PWDEBUG;
  process.env.PWDEBUG = "1";
  try {
    const asked = await capture([["dark", "passed", trace("dark")]]);
    assert.deepEqual([asked.chromium_dark_passed, asked.failed, asked.status], [0, 0, "passed"]);
    assert.match(asked.diagnostics.join("\n"), /no headless Chromium proof/);
    const measured = await capture([["dark", "passed", trace("dark")]], "passed", false, undefined,
      [{ browserName: "chromium", headless: true, colorScheme: "dark" }]);
    assert.equal(measured.chromium_dark_passed, 1, "what the running browser said still counts");
  } finally {
    if (previous === undefined) delete process.env.PWDEBUG;
    else process.env.PWDEBUG = previous;
  }
});

test("a mode that nobody measured is not counted and is not called headed", async () => {
  const unknown = await capture([["dark", "passed", []]], "passed", false, undefined,
    [{ browserName: "chromium", colorScheme: "dark" }]);
  assert.deepEqual([unknown.chromium_dark_passed, unknown.failed, unknown.status], [0, 0, "passed"]);
  assert.equal(unknown.headed_launches, undefined);
  assert.match(unknown.diagnostics.join("\n"), /no headless Chromium proof/);
});

test("one window among headless runs fails the run and keeps the honest counts", async () => {
  const evidence = await capture([
    ["dark", "passed", trace("dark")],
    ["light", "passed", trace("light")],
    ["dark", "passed", trace("dark", { headless: false }), 1],
  ]);
  assert.deepEqual([evidence.chromium_dark_passed, evidence.chromium_light_passed], [1, 1]);
  assert.deepEqual([evidence.headed_launches, evidence.failed, evidence.status], [1, 1, "failed"]);
  const already = await capture([["dark", "failed", trace("dark", { headless: false })]], "failed");
  assert.deepEqual([already.headed_launches, already.failed], [1, 1], "a failed test is one failure");
});

test("runtime theme override and browser reuse are measured", async () => {
  const evidence = await capture([
    ["dark", "passed", trace("light")],
    ["dark", "passed", trace("light", { launch: false })],
  ]);
  assert.equal(evidence.chromium_dark_passed, 0);
  assert.equal(evidence.chromium_light_passed, 2);
});

test("compatible trace structures do not depend on a version allowlist", async () => {
  const evidence = await capture([["dark", "passed", trace("dark", { version: 99 })]]);
  assert.equal(evidence.chromium_dark_passed, 1);
});

test("v8 launch titles preserve runtime headless proof", async () => {
  const events = trace("dark", { version: 8 }).map(event => event.type === "before"
    ? { ...event, apiName: undefined, class: "Test", method: "pw:api", title: "Launch browser" }
    : event);
  const evidence = await capture([["dark", "passed", events]]);
  assert.equal(evidence.chromium_dark_passed, 1);
});

test("real v8 fixtures of headed runs are refused in both themes", async () => {
  const results = ["dark", "light"].map(theme => [theme, "passed", fs.readFileSync(
    path.join(__dirname, "fixtures", `playwright-v8-${theme}.trace`), "utf8"
  ).trim().split("\n").map(JSON.parse)]);
  const evidence = await capture(results);
  assert.equal(evidence.chromium_dark_passed + evidence.chromium_light_passed, 0);
  assert.deepEqual([evidence.headed_launches, evidence.failed, evidence.status], [2, 2, "failed"]);
});

test("v10 fixtures fall back to measured worker contexts, never project settings", async () => {
  const results = ["dark", "light"].map(theme => [theme, "passed", fs.readFileSync(
    path.join(__dirname, "fixtures", `playwright-v10-${theme}.trace`), "utf8"
  ).trim().split("\n").map(JSON.parse)]);
  const contexts = [{ browserName: "chromium", headless: true, colorScheme: "light" }];
  const evidence = await capture(results, "passed", false, undefined, contexts);
  assert.equal(evidence.chromium_dark_passed, 0, "runtime theme takes precedence");
  assert.equal(evidence.chromium_light_passed, 2);
  assert.match(evidence.diagnostics.join("\n"), /worker.*fallback/);
  const headed = await capture(results, "passed", false, undefined, [{ ...contexts[0], headless: false }]);
  assert.equal(headed.chromium_dark_passed + headed.chromium_light_passed, 0);
  assert.deepEqual([headed.headed_launches, headed.failed, headed.status], [2, 2, "failed"]);
  const missing = await capture(results);
  assert.equal(missing.chromium_dark_passed + missing.chromium_light_passed, 0);
  assert.match(missing.diagnostics.join("\n"), /headless.*proof/);
});

test("unreadable and unsupported traces use actual worker proof with a diagnostic", async () => {
  const runtime = [{ browserName: "chromium", headless: true, colorScheme: "dark" }];
  const evidence = await capture([["dark", "passed", []]], "passed", false, undefined, runtime);
  assert.equal(evidence.chromium_dark_passed, 1);
  assert.match(evidence.diagnostics.join("\n"), /fallback/);
  const unreadable = await capture([["dark", "passed", new SyntaxError("invalid trace")]], "passed", false, undefined, runtime);
  assert.equal(unreadable.chromium_dark_passed, 1);
  assert.match(unreadable.diagnostics.join("\n"), /trace unavailable.*SyntaxError/);
});

test("unrelated Node helpers do not resolve Playwright or write worker proof", () => {
  const moduleRoot = path.join(os.tmpdir(), "gwt-node-modules", "playwright");
  const workerEntry = path.join(moduleRoot, "lib", "common", "process.js");
  const runtime = fs.readFileSync(path.join(__dirname, "headed_e2e_runtime.cjs"), "utf8");
  for (const [entry, root] of [
    [undefined, moduleRoot],
    [path.join(`${moduleRoot}-helper`, "writer.js"), moduleRoot],
    [workerEntry, undefined],
  ]) {
    const calls = [];
    const load = name => name === "node:fs" ? { appendFileSync: () => calls.push("worker proof") } : require(name);
    load.resolve = name => { calls.push(name); throw new Error("unrelated helper"); };
    vm.runInNewContext(runtime, {
      require: load, process: { argv: entry ? ["node", entry] : ["node"], cwd: () => os.tmpdir(), env: {
        TEST_WORKER_INDEX: "3", GWT_HEADED_E2E_REPORT: "unused-report.json",
        GWT_HEADED_E2E_MODULE_ROOT: root,
      } },
    });
    assert.deepEqual(calls, [], `unexpected worker initialization for ${entry || "inline Node"}`);
  }
});

test("worker measurement asks the running browser, and binds pages to test, retry, and worker", async () => {
  const temporary = fs.mkdtempSync(path.join(os.tmpdir(), "gwt-headed-worker-"));
  try {
    const reportPath = path.join(temporary, "report.json");
    const agents = { headless: "Mozilla/5.0 HeadlessChrome/159.0.0.0 Safari/537.36", window: "Mozilla/5.0 Chrome/159.0.0.0 Safari/537.36" };
    const detached = [];
    // What the options ask for is the opposite of what each browser says it is.
    const browser = (answer, asked) => {
      const context = { _options: { colorScheme: "dark" }, newPage: async () => "page" };
      return { _options: { headless: asked }, newContext: async () => context, newBrowserCDPSession: async () => {
        if (!answer) throw new Error("not Chromium");
        return { send: async method => ({ userAgent: method === "Browser.getVersion" && agents[answer] }), detach: async () => detached.push(answer) };
      } };
    };
    const launches = [browser("headless", false), browser("window", true), browser(undefined, true)];
    const persistent = { _options: { colorScheme: "light" }, newPage: async () => "page", browser: () => null,
      newCDPSession: async () => ({ send: async () => ({ userAgent: agents.headless }), detach: async () => detached.push("page") }) };
    const chromium = { launch: async () => launches.shift(), launchPersistentContext: async () => persistent };
    const info = { testId: "actual-test", retry: 1 };
    const load = name => name === "playwright-core" ? { chromium }
      : name === "playwright/test" ? { test: { info: () => info } } : require(name);
    load.resolve = name => name;
    vm.runInNewContext(fs.readFileSync(path.join(__dirname, "headed_e2e_runtime.cjs"), "utf8"), {
      require: load, process: { argv: ["node", path.join(temporary, "lib", "common", "process.js")], cwd: () => temporary, env: {
        TEST_WORKER_INDEX: "3", GWT_HEADED_E2E_REPORT: reportPath, GWT_HEADED_E2E_MODULE_ROOT: temporary,
      } },
    });
    for (let launch = 0; launch < 3; ++launch) {
      const created = await (await chromium.launch()).newContext();
      assert.equal(await created.newPage(), "page");
    }
    assert.equal(await (await chromium.launchPersistentContext()).newPage(), "page");
    const reporter = new Reporter();
    reporter.reportPath = reportPath;
    const result = { workerIndex: 3, retry: 1 };
    const measured = { testId: "actual-test", retry: 1, browserName: "chromium" };
    assert.deepEqual(reporter.runtimeContexts("actual-test", result), [
      { ...measured, headless: true, colorScheme: "dark" },
      { ...measured, headless: false, colorScheme: "dark" },
      { ...measured, colorScheme: "dark" },
      { ...measured, headless: true, colorScheme: "light" },
    ]);
    assert.deepEqual(detached, ["headless", "window", "page"], "every question closes its own session");
    assert.deepEqual(reporter.runtimeContexts("other-test", result), []);
    assert.deepEqual(reporter.runtimeContexts("actual-test", { ...result, retry: 0 }), []);
    assert.deepEqual(reporter.runtimeContexts("actual-test", { ...result, workerIndex: 4 }), []);
  } finally {
    fs.rmSync(temporary, { recursive: true, force: true });
  }
});

test("missing traces and another worker's browser fail closed", async () => {
  const evidence = await capture([
    ["dark", "passed", []],
    ["light", "passed", trace("light", { launch: false }), 1],
  ]);
  assert.equal(evidence.chromium_dark_passed + evidence.chromium_light_passed, 0);
});

test("failed, timed out, and interrupted tests remain failures", async () => {
  const evidence = await capture([["dark", "failed"], ["light", "timedOut"], ["dark", "interrupted"]], "failed");
  assert.equal(evidence.failed, 3);
  assert.equal(evidence.status, "failed");
});

test("runner errors remain failures even after both themes pass", async () => {
  const evidence = await capture([["dark", "passed"], ["light", "passed"]], "failed", true);
  assert.equal(evidence.failed, 1);
  assert.equal(evidence.status, "failed");
});
