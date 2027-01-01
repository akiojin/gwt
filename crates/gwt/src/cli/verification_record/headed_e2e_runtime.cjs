// Preloaded in Playwright child processes. Measure successful launches and pages;
// project.use is insufficient because test fixtures can override it.
const fs = require("node:fs");
const path = require("node:path");

// NODE_OPTIONS also reaches unrelated Node children. Only initialize for an
// entry inside the running Playwright package; unknown boundaries supply no proof.
const moduleRoot = process.env.GWT_HEADED_E2E_MODULE_ROOT;
const entry = moduleRoot && process.argv[1] ? path.relative(moduleRoot, process.argv[1]) : undefined;
if (process.env.GWT_HEADED_E2E_REPORT && entry && entry !== ".." &&
    !entry.startsWith(`..${path.sep}`) && !path.isAbsolute(entry)) {
  // Recent Playwright assigns TEST_WORKER_INDEX after Node preloads execute.
  const append = value => {
    if (process.env.TEST_WORKER_INDEX === undefined) return;
    const output = `${process.env.GWT_HEADED_E2E_REPORT}.worker-${process.env.TEST_WORKER_INDEX}.jsonl`;
    fs.appendFileSync(output, JSON.stringify(value) + "\n");
  };
  try {
    const paths = [process.env.GWT_HEADED_E2E_MODULE_ROOT, path.dirname(process.argv[1] || process.cwd()), process.cwd()].filter(Boolean);
    const { chromium } = require(require.resolve("playwright-core", { paths }));
    const { test } = require(require.resolve("playwright/test", { paths }));
    // Issue #9937: the running browser says which mode it is in. Its options
    // only say what was asked for, and PWDEBUG changes the mode after them. A
    // context cannot override this user agent. No answer supplies no proof.
    const measure = async open => {
      let session;
      try {
        session = await open();
        return /\bHeadlessChrome\//.test((await session.send("Browser.getVersion")).userAgent);
      } catch {
        return undefined;
      } finally {
        try { await session?.detach(); } catch { /* The browser closed first. */ }
      }
    };
    const instrumentContext = (context, mode) => {
      const newPage = context.newPage;
      context.newPage = async function (...args) {
        const page = await newPage.apply(this, args);
        try {
          const info = test.info();
          append({
            testId: info.testId, retry: info.retry,
            browserName: "chromium", headless: await mode(page),
            colorScheme: context._options?.colorScheme,
          });
        } catch { /* No current test or unreadable measurement supplies no proof. */ }
        return page;
      };
      return context;
    };
    const launch = chromium.launch;
    chromium.launch = async function (...args) {
      const browser = await launch.apply(this, args);
      const asked = measure(() => browser.newBrowserCDPSession());
      for (const method of ["newContext", "_newContextForReuse"]) {
        if (typeof browser[method] !== "function") continue;
        const original = browser[method];
        browser[method] = async function (...options) {
          return instrumentContext(await original.apply(this, options), () => asked);
        };
      }
      return browser;
    };
    const persistent = chromium.launchPersistentContext;
    chromium.launchPersistentContext = async function (...args) {
      const context = await persistent.apply(this, args);
      let asked;
      return instrumentContext(context, page => asked ??= measure(() =>
        context.browser()?.newBrowserCDPSession() ?? context.newCDPSession(page)));
    };
  } catch (error) {
    append({ error: `worker measurement unavailable (${error.code || error.name})` });
  }
}
