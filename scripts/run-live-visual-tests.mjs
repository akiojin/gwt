// Runs the browser tests that need the real gwt: those under "live" in
// crates/gwt/playwright/elsewhere.json. Each file gets a gwt of its own, in a
// home of its own, with the stand-in GitHub and tools of the rehearsal: no
// account, no key and no network is used. A test that is skipped, or that is
// no longer there, fails the run.
//
//   cargo build -p gwt --bin gwt --bin gwtd
//   node scripts/run-live-visual-tests.mjs [--shard=1/2] [file.spec.ts …] [-- <playwright options>]
//
// The browser is headless (Issue #9937). Each --project that is asked for is
// a theme, run apart with a gwt of its own; without one it is chromium-dark.
// Under `verify.run`, GWT_HEADED_E2E_REPORT gets the evidence of every run
// added up, and a run that left none fails.
import { spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import pm from "../crates/gwt/playwright/tests/_helpers/pm-state.cjs";
import { open } from "../crates/gwt/tests/rehearsal/rig.mjs";
import { plan, sum } from "./live-visual-run.mjs";

const { seedFixturePm } = pm;
const root = resolve(import.meta.dirname, ".."), tests = join(root, "crates/gwt/playwright/tests");
const { wanted, part, parts, options, projects, reporter } = plan(process.argv.slice(2));
const evidence = process.env.GWT_HEADED_E2E_REPORT, measured = [];
// The slowest file took four minutes on a runner.
const LIMIT = 10 * 60_000;
// Specs that start a gwt of their own wait for one of these words.
const OWN = Object.fromEntries(["ACCOUNT_ADOPTION", "ACCOUNTS_POOL", "AGENT_IDLE_WAKE", "CLOSED_OWNER", "COORDINATION_HARNESS", "EXACT_RELAUNCH", "ISSUE_6842", "LAUNCH_WIZARD_HELPER", "QUEUE_LAUNCH", "RECOVERY_RECEIPTS", "REMOTE_COMMAND_RECOVERY", "RETIRED_RESTORE", "ROUTE_BUDGET_GATE", "STARTUP_TRAY", "TASK_EXPERIENCE", "UPDATE_DRAIN_GHOST"].map(name => [`GWT_PLAYWRIGHT_${name}`, "1"]));

function playwright(spec, titles, env, report, theme) {
  const grep = titles.map(title => title.split(" › ").join(" ").replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join("|");
  // Each run writes the evidence of its own browser; they are added up at the end.
  if (evidence) { measured.push(`${evidence}.${measured.length}`); env = { ...env, GWT_HEADED_E2E_REPORT: measured.at(-1) }; }
  const child = spawn("bash", [join(root, "scripts/run-visual-tests.sh"), spec, `--grep=(${grep})$`, `--project=${theme}`, "--workers=1", "--retries=0", "--trace=retain-on-failure", reporter, ...options],
    { cwd: root, env: { ...process.env, ...env, PLAYWRIGHT_JSON_OUTPUT_NAME: report }, stdio: ["ignore", "ignore", "inherit"], detached: true });
  const limit = setTimeout(() => { try { process.kill(-child.pid, "SIGKILL"); } catch { /* it has ended */ } }, LIMIT);
  return new Promise(done => child.once("close", code => { clearTimeout(limit); done(code); }));
}

function* results(suite, path = []) {
  for (const { title, tests: runs } of suite.specs ?? []) for (const run of runs) {
    const last = run.results.at(-1);
    yield { title: [...path, title].join(" › "), status: run.status, skip: run.annotations.find(note => note.type === "skip")?.description,
      ms: run.results.reduce((sum, row) => sum + row.duration, 0), error: last?.error && `${last.error.message}\n${last.error.location ? `line ${last.error.location.line}` : ""}` };
  }
  for (const inner of suite.suites ?? []) yield* results(inner, [...path, inner.title]);
}

// One gwt with one project, as a person has it after the first look at it.
async function project(text) {
  const rig = await open({ home: mkdtempSync(join(tmpdir(), "gwt-fresh-home.")), codex: folder => `[projects.${JSON.stringify(folder("rehearsal"))}]\ntrust_level = "trusted"\n` });
  try {
    const { hash } = JSON.parse(await new Promise((done, fail) => {
      const child = spawn(join(root, "target/debug/gwtd"), [], { cwd: rig.project, env: rig.env, stdio: ["pipe", "pipe", "ignore"] });
      let said = ""; child.stdout.on("data", data => { said += data; }); child.once("error", fail); child.once("close", () => done(said));
      child.stdin.end(JSON.stringify({ schema_version: 1, operation: "issue.monitor.status", params: {} }));
    })).project_store;
    const state = rig.at(`.gwt/projects/${hash}/project-state`);
    mkdirSync(state, { recursive: true });
    // Neither the PM nor work of its own starts under the test.
    seedFixturePm(state);
    writeFileSync(join(state, "issue-monitor.json"), JSON.stringify({ enabled: false, max_active_agents: 1, priority_order: [] }));
    await rig.start();
    // Its question at the first look would cover the page.
    const key = await rig.openProject(), found = await rig.until("the project is looked at", () => rig.latest("migration_detected", key));
    rig.sendPage({ kind: "start_migration", tab_id: found.tab_id });
    await rig.until("the project is ready", () => rig.latest("migration_done", key), 120_000);
    rig.page.close();
    // Some specs ask for this, to be sure that the home is theirs to change.
    for (const [name] of text.matchAll(/issue-\d+-isolated\.json/g)) writeFileSync(rig.at(name), JSON.stringify({ project: rig.project, repo_hash: hash, url: rig.url }));
    return { rig, env: { ...OWN, GWT_PLAYWRIGHT_BASE_URL: rig.url, GWT_PLAYWRIGHT_CHECK_HOME: rig.home, GWT_PLAYWRIGHT_PROJECT_ROOT: rig.project, GWT_PLAYWRIGHT_CHECKOUT_ROOT: root,
      GWT_PLAYWRIGHT_PROJECT_HASH: hash, GWT_PLAYWRIGHT_PROJECT_KEY: key, GWT_PLAYWRIGHT_PROJECT_STATE: state, GWT_PLAYWRIGHT_MONITOR_PREFS: join(state, "issue-monitor.json"),
      GWT_PLAYWRIGHT_BRANCH_NAME: "develop", GWT_PLAYWRIGHT_GWTD: join(root, "target/debug/gwtd"), GWT_PLAYWRIGHT_PID: String(rig.gwt.child.pid) } };
  } catch (error) { await rig.close().catch(() => {}); throw error; }
}

const plain = text => text.replace(/\x1b\[[0-9;]*m/g, "");
const { live } = JSON.parse(readFileSync(join(root, "crates/gwt/playwright/elsewhere.json"), "utf8"));
const unknown = wanted.filter(file => !live[file]);
if (unknown.length) throw new Error(`not under "live" in elsewhere.json: ${unknown.join(", ")}`);
const files = Object.keys(live).filter((file, index) => (wanted.length ? wanted.includes(file) : index % parts === part - 1));
const out = mkdtempSync(join(tmpdir(), "gwt-live-specs-")), wrong = [];
let passed = 0;
for (const [file, theme] of files.flatMap(file => projects.map(theme => [file, theme]))) {
  const from = Date.now(), report = join(out, `${file}.${theme}.json`), text = readFileSync(join(tests, file), "utf8"), left = new Set(live[file]);
  let rig, env = OWN, trouble = "", ended = 0;
  const before = wrong.length;
  try {
    if (/GWT_PLAYWRIGHT_BASE_URL/.test(text)) ({ rig, env } = await project(text));
    ended = await playwright(file, live[file], env, report, theme);
    if (ended === null) trouble = `stopped after ${LIMIT / 60_000} minutes`;
  } catch (error) { trouble = error.message; }
  let rows = [];
  try { const read = JSON.parse(readFileSync(report, "utf8")); rows = read.suites.flatMap(suite => [...results(suite)]); trouble ||= read.errors.map(row => plain(row.message)).join("; ").slice(0, 400); } catch (error) { trouble ||= `no report: ${error.message}`; }
  console.log(`\n${file} [${theme}] (${((Date.now() - from) / 1000).toFixed(0)}s)`);
  for (const { title, status, skip, ms, error } of rows) {
    left.delete(title);
    if (status === "expected") { passed += 1; console.log(`  passed ${(ms / 1000).toFixed(1)}s ${title}`); continue; }
    wrong.push(`${file} › ${title}`);
    console.log(`  ${status === "skipped" ? `SKIPPED (${skip})` : "FAILED"} ${title}`);
    if (error) console.log(plain(error).split("\n").filter(line => line.trim()).slice(0, 30).map(line => `      ${line.slice(0, 400)}`).join("\n"));
  }
  for (const title of left) { wrong.push(`${file} › ${title}`); console.log(`  NO RESULT ${title}`); }
  if (ended && wrong.length === before) trouble ||= `every test passed, and Playwright still ended with ${ended}`;
  if (trouble) { wrong.push(`${file}: ${trouble}`); console.log(`  ${trouble}`); if (rig) try { console.log(readFileSync(rig.at("gwt.log"), "utf8").slice(-1500)); } catch { /* it wrote none */ } }
  if (rig) { await rig.close(); rmSync(rig.home, { recursive: true, force: true, maxRetries: 20, retryDelay: 500 }); }
}
if (evidence) {
  const reports = measured.map(path => { try { return JSON.parse(readFileSync(path, "utf8")); } catch { wrong.push(`no browser evidence: ${path}`); return undefined; } });
  writeFileSync(evidence, JSON.stringify(sum(reports)));
}
console.log(`\n${passed} passed${wrong.length ? `, and these did not:\n  ${wrong.join("\n  ")}` : ""}`);
process.exitCode = wrong.length || !passed ? 1 : 0;
