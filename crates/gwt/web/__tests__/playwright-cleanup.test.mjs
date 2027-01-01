import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { readFileSync, realpathSync } from "node:fs";
import { resolve } from "node:path";
import { once } from "node:events";
import { fileURLToPath } from "node:url";
import { setTimeout as delay } from "node:timers/promises";
import test from "node:test";

import guard from "../../playwright/browser-guard.cjs";

const { headlessOnly, measuredHeadless, refuseWindow, windowRequests } = guard;
const options = fileURLToPath(new URL("../../playwright/launch-options.cjs", import.meta.url));

// A stand-in that deliberately survives loss of its parent, unlike a healthy
// Chrome that exits when its DevTools pipe closes. No browser install needed.
async function worker(t, profile) {
  const proc = spawn(process.execPath, ["-e", `
    const { args } = require(process.argv[1])[process.argv[2]];
    const browser = require("node:child_process").spawn(process.execPath,
      ["-e", "process.send(1); process.disconnect(); setTimeout(() => {}, 45000)", "--", ...args],
      { detached: true, windowsHide: true, stdio: ["ignore", "ignore", "inherit", "ipc"] });
    browser.once("message", () => process.send(browser.pid));
  `, options, profile], { stdio: ["ignore", "ignore", "inherit", "ipc"] });
  t.after(() => proc.kill());
  const [pid] = await Promise.race([
    once(proc, "message"),
    once(proc, "exit").then(() => { throw new Error("worker exited before launch"); }),
  ]);
  t.after(() => { if (alive(pid)) process.kill(pid, "SIGKILL"); });
  return { proc, pid };
}

function alive(pid) {
  try {
    process.kill(pid, 0);
    // A container init may defer reaping an already exited orphan.
    return process.platform !== "linux" || !/^State:\s+Z/m.test(readFileSync(`/proc/${pid}/status`, "utf8"));
  }
  catch (error) { if (["ESRCH", "ENOENT"].includes(error.code)) return false; throw error; }
}

test("abrupt worker exit reaps only its own browser", async t => {
  const peer = await worker(t, "desktop");
  for (const profile of ["desktop", "inventory", "backpressure"]) {
    const victim = await worker(t, profile);
    assert.equal(alive(victim.pid), true);
    victim.proc.kill("SIGKILL");
    for (let i = 0; i < 150 && alive(victim.pid); ++i) await delay(100);
    assert.equal(alive(victim.pid), false, `${profile} browser survived worker exit`);
    assert.equal(alive(peer.pid), true, `${profile} cleanup stopped the peer`);
  }
});

// Issue #9937 AC-1: every tracked file that can start Playwright, by any
// route: CI steps, shell and PowerShell runners, Node launchers, configs,
// specs and the measurements under docs/perf. Recorded results are not code.
test("no tracked workflow, runner, launcher, config or spec can ask for a browser window", () => {
  const root = resolve(realpathSync(new URL("../../", import.meta.url)), "../..");
  const paths = execFileSync("git", ["ls-files", "-z"], { cwd: root, encoding: "utf8", maxBuffer: 64 << 20 }).split("\0");
  // The boundary names the switches that it refuses, and its spec asks for
  // each to see it refused; the reporter and its worker probe record the mode
  // that they measured and start nothing.
  const reads = new Set(["crates/gwt/playwright/browser-guard.cjs",
    "crates/gwt/playwright/tests/headless-only.spec.ts",
    "crates/gwt/src/cli/verification_record/headed_e2e_reporter.cjs",
    "crates/gwt/src/cli/verification_record/headed_e2e_runtime.cjs"]);
  const asks = [
    [/(?:^|[\s"'`=(\[,])--(?:headed|debug|ui|ui-host|ui-port)(?![\w-])/m, "a command-line switch that opens a window"],
    [/\b(?:PWDEBUG|P01_HEADED|GWT_HEADED_E2E)(?![\w])/, "a variable that opens a window"],
    [/\bheadless["']?\s*:(?!\s*true\b)/, "a headless option that is not the literal true"],
    [/\{[^{}:]*\bheadless\s*[,}]/, "a headless option taken from a variable"],
    [/\buse\??\.headless\b/, "the configured mode read in place of the measured one"],
  ];
  const starts = /\b(?:chromium|firefox|webkit|browserType)\s*\.\s*(?:launch|launchServer|launchPersistentContext)\(/;
  const found = [], launches = [], configs = [];
  for (const path of paths) {
    if (!/\.(?:[cm]?[jt]sx?|ps1|sh|py|ya?ml)$/.test(path) || /\.test\.|^\.gwt\/|\/vendor\//.test(path) || reads.has(path)) continue;
    const code = readFileSync(`${root}/${path}`, "utf8").split("\n").filter(line => !/^\s*(?:#|\/\/|\*|\/\*)/.test(line));
    const text = code.join("\n");
    for (const [pattern, what] of asks) if (pattern.test(text)) found.push(`${path}: ${what}`);
    // A Playwright config applies the boundary itself: nothing else would.
    if (/\bdefineConfig\(/.test(text) && /@playwright\/test/.test(text)) {
      configs.push(path);
      if (!text.includes("refuseWindow(process.argv, process.env);") || !/\bheadlessOnly\(/.test(text)) {
        found.push(`${path}: a Playwright config that does not apply the headless boundary`);
      }
    }
    for (const line of code) {
      if (!starts.test(line)) continue;
      launches.push(path);
      if (!/\bheadless:\s*true\b/.test(line)) found.push(`${path}: a browser start without headless: true`);
      // A spec gets its browser type from a config that guards it; a script has no config.
      if (!path.startsWith("crates/gwt/playwright/tests/") && !/\bheadlessOnly\(/.test(text)) {
        found.push(`${path}: a direct browser start outside the headless boundary`);
      }
    }
  }
  assert.deepEqual(found, []);
  assert.deepEqual(configs.sort(), ["crates/gwt/playwright/playwright.config.ts", "scripts/diagnostics/issue-6934-owner-recovery.config.ts"]);
  // Direct launches, a browser server and the measurements: a new one is named here.
  assert.deepEqual([...new Set(launches)].sort(), [
    "crates/gwt/playwright/tests/_helpers/native-chromium.ts",
    "docs/perf/issue-8105/p01-startup.mjs",
    "scripts/diagnostics/measure-input-4172.cjs",
    "scripts/measure-startup.mjs",
  ]);
  // The six CI steps that start Playwright.
  const workflow = readFileSync(`${root}/.github/workflows/test.yml`, "utf8");
  assert.equal(workflow.match(/scripts\/run-(?:live-)?visual-tests\.(?:sh|mjs)/g).length, 6);
});

test("a request for a window is refused by name before a browser starts", () => {
  const unrelated = ["node", "cli.js", "test", "--trace=on", "--reporter=list,/tmp/reporter.cjs", "--workers=1",
    "--grep", "--headed is only a word here", "--project=chromium-dark", "--ui-mode", "--debugger", "--headless"];
  assert.deepEqual(windowRequests(unrelated, { PWDEBUG: "0", GWT_HEADED_E2E: "false", P01_HEADED: "", GWT_HEADED_E2E_REPORT: "/tmp/r.json" }), []);
  assert.doesNotThrow(() => refuseWindow(unrelated, {}));
  for (const [argv, env, name] of [
    [["--headed"], {}, "--headed"], [["--debug"], {}, "--debug"], [["--debug=cli"], {}, "--debug"],
    [["--ui"], {}, "--ui"], [["--ui-host=127.0.0.1"], {}, "--ui-host"], [["--ui-port", "0"], {}, "--ui-port"],
    [[], { PWDEBUG: "1" }, "PWDEBUG"], [[], { PWDEBUG: "console" }, "PWDEBUG"],
    [[], { GWT_HEADED_E2E: "1" }, "GWT_HEADED_E2E"], [[], { GWT_HEADED_E2E: "true" }, "GWT_HEADED_E2E"],
    [[], { P01_HEADED: "1" }, "P01_HEADED"],
  ]) {
    assert.deepEqual(windowRequests([...unrelated, ...argv], env), [name]);
    assert.throws(() => refuseWindow(argv, env), error => error.message.includes(name) && /headless only/.test(error.message));
  }
});

test("every way to start a browser is headless, whatever the caller or the project asks for", async () => {
  const started = [];
  const type = { _playwright: {},
    launch: async options => started.push(["launch", options]),
    launchServer: async options => started.push(["launchServer", options]),
    launchPersistentContext: async (directory, options) => started.push(["launchPersistentContext", directory, options]) };
  const env = {};
  assert.equal(headlessOnly(type, { argv: [], env }), type);
  headlessOnly(type, { argv: [], env });
  await type.launch();
  await type.launch({ channel: "chromium", args: ["--kept"] });
  await type.launchServer({ args: ["--remote-debugging-port=0"] });
  await type.launchPersistentContext("/profile", { colorScheme: "dark" });
  assert.deepEqual(started, [
    ["launch", { headless: true }],
    ["launch", { channel: "chromium", args: ["--kept"], headless: true }],
    ["launchServer", { args: ["--remote-debugging-port=0"], headless: true }],
    ["launchPersistentContext", "/profile", { colorScheme: "dark", headless: true }],
  ]);
  started.length = 0;
  await assert.rejects(type.launch({ headless: false }), /headless only/);
  await assert.rejects(type.launchServer({ headless: false }), /headless only/);
  await assert.rejects(type.launchPersistentContext("/profile", { headless: false }), /headless only/);
  // test.use({ headless: false }) and --headed reach a launch as the project's default.
  type._playwright._defaultLaunchOptions = { headless: false };
  await assert.rejects(type.launch(), /headless only/);
  type._playwright._defaultLaunchOptions = undefined;
  // Without Playwright's own --headless argument the browser has a window, whatever the option says.
  await assert.rejects(type.launch({ ignoreDefaultArgs: true }), /headless only/);
  await assert.rejects(type.launchServer({ ignoreDefaultArgs: ["--mute-audio", "--headless"] }), /headless only/);
  await type.launch({ ignoreDefaultArgs: ["--disable-renderer-backgrounding"] });
  assert.deepEqual(started.splice(0), [["launch", { ignoreDefaultArgs: ["--disable-renderer-backgrounding"], headless: true }]]);
  // test.use({ launchOptions }) reaches a launch as the project's default too.
  type._playwright._defaultLaunchOptions = { ignoreDefaultArgs: ["--headless"] };
  await assert.rejects(type.launch(), /headless only/);
  type._playwright._defaultLaunchOptions = { ignoreDefaultArgs: ["--disable-renderer-backgrounding"] };
  await type.launch();
  assert.deepEqual(started.splice(0), [["launch", { headless: true }]]);
  type._playwright._defaultLaunchOptions = undefined;
  // PWDEBUG opens a window after the options were read, so it is refused when set later too.
  env.PWDEBUG = "1";
  await assert.rejects(type.launch({ headless: true }), /PWDEBUG/);
  assert.deepEqual(started, [], "nothing started");
});

test("the mode of a browser is what the running browser says", async () => {
  const detached = [];
  const browser = userAgent => ({ newBrowserCDPSession: async () => ({
    send: async method => ({ userAgent: method === "Browser.getVersion" ? userAgent : "" }), detach: async () => detached.push(userAgent) }) });
  assert.equal(await measuredHeadless(browser("Mozilla/5.0 HeadlessChrome/159.0.0.0 Safari/537.36")), true);
  assert.equal(await measuredHeadless(browser("Mozilla/5.0 Chrome/159.0.0.0 Safari/537.36")), false);
  assert.equal(detached.length, 2);
  assert.equal(await measuredHeadless({ newBrowserCDPSession: async () => { throw new Error("not Chromium"); } }), undefined);
});
