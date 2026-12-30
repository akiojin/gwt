// Runs browser specs that need the real gwt. Each file gets a gwt of its own, in
// a home of its own, with the stand-in GitHub and tools of the rehearsal: no
// account, no key and no network is used.
//
//   cargo build -p gwt --bin gwt --bin gwtd
//   node scripts/run-live-visual-tests.mjs chrome.spec.ts … [-- <playwright options>]
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import pm from "../crates/gwt/playwright/tests/_helpers/pm-state.cjs";
import { open } from "../crates/gwt/tests/rehearsal/rig.mjs";

const { seedFixturePm } = pm;

const root = resolve(import.meta.dirname, "..");
const split = process.argv.indexOf("--"), specs = process.argv.slice(2, split < 0 ? undefined : split), options = split < 0 ? [] : process.argv.slice(split + 1);
const LIMIT = Number(process.env.GWT_LIVE_SPEC_LIMIT_MS ?? 240_000);
// Specs that start a gwt of their own wait for one of these words.
const OWN = Object.fromEntries(["ACCOUNT_ADOPTION", "ACCOUNTS_POOL", "RECOVERY_RECEIPTS", "RETIRED_RESTORE", "CLOSED_OWNER", "COORDINATION_HARNESS", "EXACT_RELAUNCH", "ISSUE_6842", "QUEUE_LAUNCH", "LAUNCH_WIZARD_HELPER", "AGENT_IDLE_WAKE", "REMOTE_COMMAND_RECOVERY", "ROUTE_BUDGET_GATE", "TASK_EXPERIENCE", "UPDATE_DRAIN_GHOST", "STARTUP_TRAY"].map(name => [`GWT_PLAYWRIGHT_${name}`, "1"]));

function run(chosen, env, report) {
  const child = spawn("bash", [join(root, process.env.GWT_LIVE_RUNNER ?? "scripts/run-visual-tests.sh"), ...chosen, "--workers=1", "--retries=0", "--reporter=json", ...options],
    { cwd: root, env: { ...process.env, ...env, PLAYWRIGHT_JSON_OUTPUT_NAME: report }, stdio: ["ignore", "ignore", "inherit"], detached: true });
  const limit = setTimeout(() => { try { process.kill(-child.pid, "SIGKILL"); } catch { /* it has ended */ } }, LIMIT);
  return new Promise(done => child.once("close", code => { clearTimeout(limit); done(code); }));
}

function* results(suite, path = []) {
  for (const { title, line, tests } of suite.specs ?? []) for (const test of tests) yield { title: [...path, title].join(" › "), line, theme: test.projectName, status: test.status, skip: test.annotations.find(note => note.type === "skip")?.description, ms: test.results.reduce((sum, row) => sum + row.duration, 0), page: test.results.at(-1)?.attachments?.find(file => file.name === "error-context")?.path, error: `${test.results.at(-1)?.error?.message ?? ""}\nline ${test.results.at(-1)?.error?.location?.line}` };
  for (const inner of suite.suites ?? []) yield* results(inner, [...path, inner.title]);
}

const plain = text => text.replace(/\x1b\[[0-9;]*m/g, "");
const out = mkdtempSync(join(tmpdir(), "gwt-live-specs-")), count = {};
for (const named of specs) {
  // `file:12:34` runs the tests at those lines alone.
  const [spec, ...at] = named.split(":"), from = Date.now(), report = join(out, `${spec}.json`), text = readFileSync(join(root, "crates/gwt/playwright/tests", spec), "utf8"), own = !/GWT_PLAYWRIGHT_BASE_URL/.test(text);
  let rig, env = OWN, trouble = "";
  try {
    if (!own) {
      rig = await open({ home: mkdtempSync(join(tmpdir(), "gwt-fresh-home.")), files: text.includes("Cargo.toml") ? { "Cargo.toml": readFileSync(join(root, "Cargo.toml"), "utf8") } : {}, codex: folder => `[projects.${JSON.stringify(folder("rehearsal"))}]\ntrust_level = "trusted"\n` });
      const { hash } = JSON.parse(await new Promise((done, fail) => {
        const child = spawn(join(root, "target/debug/gwtd"), [], { cwd: rig.project, env: rig.env, stdio: ["pipe", "pipe", "ignore"] });
        let text = ""; child.stdout.on("data", data => { text += data; }); child.once("error", fail); child.once("close", () => done(text));
        child.stdin.end(JSON.stringify({ schema_version: 1, operation: "issue.monitor.status", params: {} }));
      })).project_store;
      const state = rig.at(`.gwt/projects/${hash}/project-state`);
      mkdirSync(state, { recursive: true });
      // Neither the PM nor work of its own starts under the test.
      seedFixturePm(state);
      writeFileSync(join(state, "issue-monitor.json"), JSON.stringify({ enabled: false, max_active_agents: 1, priority_order: [] }));
      await rig.start();
      // As a person does it at the first look, or its question covers the page.
      const key = await rig.openProject(), found = await rig.until("the project is looked at", () => rig.latest("migration_detected", key));
      rig.sendPage({ kind: "start_migration", tab_id: found.tab_id });
      await rig.until("the project is ready", () => rig.latest("migration_done", key), 120_000);
      rig.page.close();
      // What some of these specs ask for, to be sure that this home is theirs to change.
      for (const [name] of text.matchAll(/issue-\d+-isolated\.json/g)) writeFileSync(rig.at(name), JSON.stringify({ project: rig.project, repo_hash: hash, url: rig.url }));
      env = { ...OWN, GWT_PLAYWRIGHT_BASE_URL: rig.url, GWT_PLAYWRIGHT_CHECK_HOME: rig.home, GWT_PLAYWRIGHT_PROJECT_ROOT: rig.project, GWT_PLAYWRIGHT_CHECKOUT_ROOT: root, GWT_PLAYWRIGHT_PROJECT_HASH: hash,
        GWT_PLAYWRIGHT_PROJECT_KEY: key, GWT_PLAYWRIGHT_PROJECT_STATE: state, GWT_PLAYWRIGHT_MONITOR_PREFS: join(state, "issue-monitor.json"),
        GWT_PLAYWRIGHT_BRANCH_NAME: "develop", GWT_PLAYWRIGHT_GWTD: join(root, "target/debug/gwtd"), GWT_PLAYWRIGHT_PID: String(rig.gwt.child.pid) };
    }
    const code = await run(at.length ? at.map(line => `${spec}:${line}`) : [spec], env, report);
    if (code === null) trouble = `stopped after ${LIMIT / 1000}s`;
  } catch (error) { trouble = error.message; }
  let rows = [];
  try { const read = JSON.parse(readFileSync(report, "utf8")); rows = read.suites.flatMap(suite => [...results(suite)]); trouble ||= read.errors.map(row => plain(row.message)).join("; ").slice(0, 400); } catch (error) { trouble ||= `no report: ${error.message}`; }
  console.log(`\n== ${spec} (${own ? "own gwt" : "one gwt"}, ${((Date.now() - from) / 1000).toFixed(0)}s)${trouble ? ` TROUBLE ${trouble}` : ""}`);
  if (trouble) count.trouble = (count.trouble ?? 0) + 1;
  for (const row of rows) {
    count[row.status] = (count[row.status] ?? 0) + 1;
    console.log(`${{ expected: "PASS", skipped: "SKIP", unexpected: "FAIL", flaky: "FLAKY" }[row.status]} ${row.line} ${row.theme.replace("chromium-", "")} ${(row.ms / 1000).toFixed(1)}s ${row.title.slice(0, 160)}${row.skip ? ` | ${row.skip}` : ""}`);
    if (row.status === "unexpected") console.log(plain(row.error ?? "").split("\n").filter(line => line.trim()).slice(0, 30).map(line => `    ${line.slice(0, 1800)}`).join("\n"));
    if (row.status === "unexpected" && row.page && process.env.GWT_LIVE_SHOW_PAGE) console.log(readFileSync(row.page, "utf8").split("# Page snapshot").at(-1).split("\n").slice(0, 220).join("\n"));
  }
  if (rig) { if (trouble && existsSync(rig.at("gwt.log"))) console.log(readFileSync(rig.at("gwt.log"), "utf8").slice(-1500)); await rig.close(); rmSync(rig.home, { recursive: true, force: true, maxRetries: 20, retryDelay: 500 }); }
}
console.log(`\nTOTAL ${JSON.stringify(count)}`);
process.exitCode = count.unexpected || count.trouble ? 1 : 0;
