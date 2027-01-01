const fs = require("node:fs");
const path = require("node:path");

// Issue #9937: in the gwt repository Playwright runs headless only. A passing
// test counts when its Chromium was measured headless; one that opened a window
// fails the run. The names keep "headed" for the records and commands that
// already use them.
// Trace API parameters include test.use overrides that project.use omits.
module.exports = class HeadedE2eReporter {
  constructor() {
    this.reportPath = process.env.GWT_HEADED_E2E_REPORT;
    this.result = { chromium_dark_passed: 0, chromium_light_passed: 0, failed: 0, status: "interrupted" };
    this.tests = [];
    // Per worker: true headless, false a window, undefined not known.
    this.workerHeadless = new Map();
    // gwtd writes this marker beside its own copy outside the gwt repository.
    // The browser mode of another project's tests is that project's to decide:
    // there a Chromium counts in either mode, as it did before.
    this.anyMode = fs.existsSync(path.join(__dirname, "any-mode"));
    // PWDEBUG opens a window after the launch options were read, so what a
    // trace says was asked for is no proof while it is set.
    this.debugger = !["", "0", "false"].includes(String(process.env.PWDEBUG ?? "").trim().toLowerCase());
    this.attachmentIndex = 0;
  }

  onBegin(config) {
    this.outputDir = config.projects[0]?.outputDir;
    // Playwright starts its workers after onBegin. Preserve existing preloads.
    this.nodeOptions = process.env.NODE_OPTIONS;
    this.moduleRoot = process.env.GWT_HEADED_E2E_MODULE_ROOT;
    const preload = path.join(__dirname, "headed_e2e_runtime.cjs");
    try {
      process.env.GWT_HEADED_E2E_MODULE_ROOT = path.dirname(require.resolve("playwright/test", {
        paths: [path.dirname(process.argv[1] || process.cwd()), process.cwd()],
      }));
    } catch { /* The trace decoder can still supply legacy runtime proof. */ }
    process.env.NODE_OPTIONS = `${this.nodeOptions || ""} --require ${JSON.stringify(preload)}`.trim();
  }

  onTestEnd(test, result) {
    if (["failed", "timedOut", "interrupted"].includes(result.status)) this.result.failed += 1;
    for (const attachment of result.attachments || []) {
      let artifact;
      try {
        if (attachment.path) {
          artifact = path.resolve(attachment.path);
          if (!fs.statSync(artifact).isFile()) continue;
        } else if (this.outputDir && attachment.contentType === "image/png" && attachment.body) {
          const directory = path.resolve(this.outputDir, "gwt-attachments");
          fs.mkdirSync(directory, { recursive: true });
          artifact = path.join(directory, `attachment-${this.attachmentIndex++}.png`);
          fs.writeFileSync(artifact, attachment.body);
        } else {
          continue;
        }
      } catch {
        continue;
      }
      (this.result.artifacts ??= []).push(artifact);
    }
    this.tests.push({ testId: test.id, result });
  }

  onError() {
    this.result.failed += 1;
  }

  async traceEvents(result) {
    const attachment = result.attachments?.find(item => item.name === "trace" && item.path);
    if (!attachment) return [];
    // Resolve the package used by the running CLI, including script wrappers.
    const paths = [path.dirname(process.argv[1] || process.cwd()), process.cwd()];
    let ZipFile;
    for (const module of ["playwright-core/lib/utils", "playwright-core/lib/coreBundle"]) {
      try {
        const exports = require(require.resolve(module, { paths }));
        ZipFile = exports.ZipFile || exports.utils?.ZipFile;
        if (ZipFile) break;
      } catch { /* Try the running Playwright's other layout. */ }
    }
    if (!ZipFile) throw new Error("Playwright ZIP reader unavailable");
    const archive = new ZipFile(attachment.path);
    try {
      const events = [];
      for (const entry of await archive.entries()) {
        if (entry.endsWith(".trace")) {
          const lines = (await archive.read(entry)).toString("utf8").split("\n").filter(Boolean);
          for (const line of lines) events.push(JSON.parse(line));
        }
      }
      return events;
    } finally {
      archive.close();
    }
  }

  // The themes this test proved in a headless Chromium, and whether its
  // browser opened a window.
  traceThemes(result, events) {
    const headers = events.filter(event => event.type === "context-options");
    // Decode the fields we use, rather than pinning a trace version number.
    if (!headers.length) {
      this.workerHeadless.delete(result.workerIndex);
      return { themes: new Set(), window: false };
    }
    const launches = events.filter(event => event.type === "before" &&
      (["browserType.launch", "browserType.launchPersistentContext", "browserType.connect", "browserType.connectOverCDP"].includes(event.apiName) ||
        (event.class === "Test" && event.method === "pw:api" && event.title === "Launch browser")));
    if (launches.length) {
      const completed = new Set(events.filter(event => event.type === "after" && !event.error).map(event => event.callId));
      const asked = launches.map(event => String(event.params?.headless));
      const started = launches.every(event => completed.has(event.callId));
      this.workerHeadless.set(result.workerIndex, this.anyMode ? started || undefined
        : asked.includes("false") ? false
          : started && !this.debugger && asked.every(mode => mode === "true") ? true : undefined);
    }
    const headless = this.workerHeadless.get(result.workerIndex);
    if (result.status !== "passed" || headless !== true) return { themes: new Set(), window: headless === false };
    return { themes: new Set(headers.filter(header => header.origin === "library" &&
      header.browserName === "chromium").map(header => header.options?.colorScheme)), window: false };
  }

  runtimeContexts(testId, result) {
    const file = `${this.reportPath}.worker-${result.workerIndex}.jsonl`;
    if (!fs.existsSync(file)) return [];
    return fs.readFileSync(file, "utf8").trim().split("\n").filter(Boolean).map(JSON.parse)
      .filter(record => record.testId === testId && record.retry === result.retry);
  }

  diagnostic(reason) {
    if ((this.result.diagnostics ??= []).includes(reason)) return;
    this.result.diagnostics.push(reason);
    console.error(`gwt browser evidence: ${reason}`);
  }

  async onEnd(result) {
    for (const { testId, result: test } of this.tests) {
      let themes = new Set(), window = false;
      try {
        ({ themes, window } = this.traceThemes(test, await this.traceEvents(test)));
      } catch (error) {
        this.workerHeadless.delete(test.workerIndex);
        this.diagnostic(`trace unavailable (${error.code || error.name}); trying worker measurement fallback`);
      }
      let contexts = [];
      try {
        contexts = this.runtimeContexts(testId, test);
      } catch (error) {
        this.diagnostic(`worker measurement unreadable (${error.code || error.name})`);
      }
      if (contexts.length) {
        if (!themes.size && !window) this.diagnostic("trace has no headless launch proof; using measured worker context fallback");
        const chromium = contexts.filter(context => context.browserName === "chromium");
        window ||= !this.anyMode && chromium.some(context => context.headless === false);
        themes = new Set(chromium.filter(context => this.anyMode || context.headless === true).map(context => context.colorScheme));
      }
      if (window) {
        this.result.headed_launches = (this.result.headed_launches ?? 0) + 1;
        if (test.status === "passed") this.result.failed += 1;
        this.diagnostic("a browser opened a window; Playwright runs headless only, so the run fails");
        continue;
      }
      if (test.status !== "passed") continue;
      if (!themes.size) this.diagnostic("no headless Chromium proof in trace or worker measurement; test not counted");
      if (themes.has("dark")) this.result.chromium_dark_passed += 1;
      if (themes.has("light")) this.result.chromium_light_passed += 1;
    }
    if (this.nodeOptions === undefined) delete process.env.NODE_OPTIONS;
    else process.env.NODE_OPTIONS = this.nodeOptions;
    if (this.moduleRoot === undefined) delete process.env.GWT_HEADED_E2E_MODULE_ROOT;
    else process.env.GWT_HEADED_E2E_MODULE_ROOT = this.moduleRoot;
    this.result.status = this.result.headed_launches && result.status === "passed" ? "failed" : result.status;
    fs.writeFileSync(this.reportPath, JSON.stringify(this.result));
    // Playwright takes this as the verdict of the run, so the command fails too.
    return this.result.status === result.status ? undefined : { status: this.result.status };
  }
};
