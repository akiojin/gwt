// Issue #8105 / P01: launch gwt binaries with a fresh HOME and one fixture
// project, open the project page in a real Chromium a fixed delay after the
// server publishes its URL, and read `route:startup` from the isolated perf log.
// The binaries are interleaved run by run so they see the same host load.
//
// Usage:
//   GWT_PLAYWRIGHT_NODE_MODULES=<dir> node p01-startup.mjs <gwtd> <out.jsonl> <n> <open-delay-ms> \
//     <label>=<gwt binary> [<label>=<gwt binary> ...]
// The Chromium is headless; P01_HEADED is refused (Issue #9937). P01_SCREENSHOT_DIR keeps one PNG per label and theme.
import { execFileSync, spawn } from "node:child_process";
import { appendFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { homedir, loadavg, tmpdir } from "node:os";
import { join } from "node:path";
import guard from "../../../crates/gwt/playwright/browser-guard.cjs";

const [gwtd, outFile, nArg, delayArg, ...binaryArgs] = process.argv.slice(2);
const n = Number(nArg);
const delayMs = Number(delayArg);
const binaries = binaryArgs.map((arg) => arg.split("="));
const require = createRequire(join(process.env.GWT_PLAYWRIGHT_NODE_MODULES, "x.js"));
const { chromium } = require("playwright");
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const git = (cwd, ...args) => execFileSync("git", args, { cwd, stdio: ["ignore", "pipe", "pipe"] });
const screenshots = new Set();

function perfRecords(home) {
  const dir = join(home, ".gwt/logs/perf");
  if (!existsSync(dir)) return [];
  const out = [];
  for (const file of readdirSync(dir)) {
    const text = readFileSync(join(dir, file), "utf8");
    // Ignore a concurrent writer's unfinished last line; the next poll reads it.
    for (const line of text.slice(0, text.lastIndexOf("\n") + 1).split("\n")) {
      if (line) out.push(JSON.parse(line));
    }
  }
  return out;
}

async function once(browser, label, gwt, index) {
  const theme = index % 2 === 1 ? "dark" : "light";
  const home = mkdtempSync(join(tmpdir(), "gwt-p01-home."));
  mkdirSync(join(home, ".gwt"));
  if (existsSync(join(homedir(), ".gwt/runtime"))) symlinkSync(join(homedir(), ".gwt/runtime"), join(home, ".gwt/runtime"));
  for (const file of [".gitconfig", ".config"]) {
    if (existsSync(join(homedir(), file))) symlinkSync(join(homedir(), file), join(home, file));
  }
  // Fixture: one repository with three linked worktrees, no remote.
  const project = join(home, "fixture/repo");
  mkdirSync(project, { recursive: true });
  git(project, "init", "-q", "-b", "main");
  writeFileSync(join(project, "a.txt"), "a\n");
  git(project, "add", ".");
  git(project, "-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-qm", "init");
  for (const i of [1, 2, 3]) git(project, "worktree", "add", "-q", "-b", `work/f${i}`, join(home, `fixture/repo-wt-${i}`));
  const env = { ...process.env, HOME: home, USERPROFILE: home, GIT_TERMINAL_PROMPT: "0", GH_PROMPT_DISABLED: "1" };
  for (const name of ["GWT_BIN_PATH", "GWT_SESSION_ID", "GH_TOKEN", "GITHUB_TOKEN"]) delete env[name];
  const status = JSON.parse(execFileSync(gwtd, [], {
    cwd: project, env, input: JSON.stringify({ schema_version: 1, operation: "issue.monitor.status", params: {} }),
  }).toString());
  const hash = status.project_store.hash;
  // The isolated instance must not start a PM or implementation agents.
  const preferences = join(home, ".gwt/projects", hash, "project-state");
  mkdirSync(preferences, { recursive: true });
  writeFileSync(join(preferences, "pm.json"), JSON.stringify({ settings: { auto_start: false } }));
  writeFileSync(join(preferences, "issue-monitor.json"), JSON.stringify({ enabled: false, max_active_agents: 1, priority_order: [] }));
  writeFileSync(join(home, ".gwt/session.json"), JSON.stringify({
    tabs: [{ id: "p01", title: "P01 fixture", project_root: project, kind: "git" }], active_tab_id: "p01", recent_projects: [],
  }));
  const urlFile = join(home, "url");
  env.GWT_BROWSER_URL_FILE = urlFile;

  const context = await browser.newContext({ viewport: { width: 1440, height: 1000 } });
  await context.addInitScript((value) => localStorage.setItem("gwt:ui:theme", value), theme);
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(`pageerror: ${error.message}`));
  page.on("console", (message) => { if (message.type() === "error") errors.push(`console: ${message.text()}`); });
  const result = { label, index, theme, open_delay_ms: delayMs, load_average_1m: loadavg()[0] };
  const spawned = performance.now();
  const child = spawn(gwt, ["--no-tray", "--no-open"], { cwd: project, env, stdio: "ignore" });
  try {
    while (!(existsSync(urlFile) && readFileSync(urlFile, "utf8").trim())) {
      if (performance.now() - spawned > 60_000) throw new Error("the URL was not published within 60 s");
      await sleep(5);
    }
    const url = readFileSync(urlFile, "utf8").trim().replace(/\/$/, "");
    if (delayMs) await sleep(delayMs);
    await page.goto(`${url}/p/${hash}`, { waitUntil: "commit" });
    let route;
    while (!route) {
      if (performance.now() - spawned > 120_000 + delayMs) throw new Error("no route:startup sample within 120 s");
      await sleep(50);
      route = perfRecords(home).find((record) => record.target === "route:startup" && record.type === "sample");
    }
    await page.locator("#op-rail").waitFor({ state: "visible", timeout: 30_000 });
    result.data_theme = await page.locator("html").getAttribute("data-theme");
    await sleep(1_000);
    result.route_startup_ms = route.value;
    for (const record of perfRecords(home)) {
      if (record.type !== "startup_phase") continue;
      const { phase, start_ms: startMs } = record.startup;
      if (phase === "surface_ready") result.surface_ready_ms = record.value;
      if (phase === "browser_init") result.navigation_started_ms = startMs;
    }
    const shot = `${label}-${theme}`;
    if (process.env.P01_SCREENSHOT_DIR && !screenshots.has(shot)) {
      screenshots.add(shot);
      await page.screenshot({ path: join(process.env.P01_SCREENSHOT_DIR, `${shot}-delay${delayMs}.png`) });
    }
    result.errors = errors;
  } catch (error) {
    result.error = String(error);
  } finally {
    await context.close();
    child.kill("SIGTERM");
    await new Promise((resolve) => {
      const timer = setTimeout(() => { child.kill("SIGKILL"); }, 10_000);
      child.once("exit", () => { clearTimeout(timer); resolve(); });
    });
    // A late writer of the exiting process can repopulate the home once.
    try { rmSync(home, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 }); } catch {}
  }
  appendFileSync(outFile, `${JSON.stringify(result)}\n`);
  console.log(JSON.stringify(result));
}

guard.headlessOnly(chromium);
const browser = await chromium.launch({ headless: true });
try {
  for (let index = 1; index <= n; index++) {
    for (const [label, gwt] of binaries) await once(browser, label, gwt, index);
  }
} finally {
  await browser.close();
}
