// A task from the request to the report, with the real gwt. The PM, the agents
// and GitHub are stand-ins: no account, no key and no network is used.
//
//   cargo build -p gwt --bin gwt --bin gwtd
//   node --test crates/gwt/tests/rehearsal/flows.test.mjs
//
// GWT_REHEARSAL_BIN names the folder of another build.
import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { rmSync, writeFileSync } from "node:fs";
import { open, sleep } from "./rig.mjs";

const ASKED = "Please make it say goodbye as well as hello.", TITLE = "Say goodbye as well as hello";
const NUMBER = 2; // The theme is #1.

async function walk(options, body) {
  const rig = await open(options), passed = [], began = Date.now();
  const step = async (name, work) => { const from = Date.now(); const value = await work(); passed.push(`${((Date.now() - began) / 1000).toFixed(0)}s  ${name} (${((Date.now() - from) / 1000).toFixed(1)}s)`); return value; };
  try {
    await step("gwt starts and opens the project", async () => {
      await rig.start(); await rig.openProject();
      const found = await rig.until("the project is looked at", () => rig.latest("migration_detected"));
      rig.sendPage({ kind: "start_migration", tab_id: found.tab_id });
      await rig.until("the project is ready", () => rig.latest("migration_done"), 120_000);
      await rig.until("the PM runs", () => rig.latest("pm_status")?.is_running, 120_000);
      rig.sendPage({ kind: "set_project_autonomy", running: true, automatic: true });
    });
    await body(watching(rig), step);
    await step("nothing waits for the person at the end", () => assert.deepEqual(open_notices(rig).filter(row => row.category === "decision"), []));
    await step("nothing stopped a stand-in part", () => assert.deepEqual(rig.lines("mistakes.jsonl"), []));
    console.log(passed.join("\n"));
  } catch (error) {
    const refused = rig.lines("operations.jsonl").filter(row => !row.ok).map(row => `${row.operation}: ${String(row.output).slice(0, 600)}`);
    console.log([...passed, `STOPPED: ${error.message}`, `kept in ${rig.home}`, JSON.stringify(rig.latest("side_list")?.tasks), JSON.stringify(rig.latest("issue_monitor_inbox")?.items.map(({ issue, launch_plan, ...item }) => item)),
      JSON.stringify(open_notices(rig)), ...rig.lines("mistakes.jsonl").map(row => row.error), ...refused.slice(-5)].join("\n"));
    writeFileSync(rig.at("messages.jsonl"), rig.messages.map(said => JSON.stringify(said)).join("\n"));
    throw error;
  } finally { await rig.close(); }
  // A daemon may still write its last lines.
  rmSync(rig.home, { recursive: true, force: true, maxRetries: 20, retryDelay: 500 });
}

function open_notices(rig) {
  const rows = new Map();
  for (const said of rig.messages) {
    if (said.kind !== "notice_list") continue;
    if (said.full) rows.clear();
    for (const id of said.removed ?? []) rows.delete(id);
    for (const row of said.notices) rows.set(row.id, row);
  }
  return [...rows.values()].filter(row => !row.resolved).map(({ category, title, message, details, issue_number }) => ({ category, title, message, details, issue_number }));
}

// What the person can see, in the words of a rehearsal.
function watching(rig) {
  const agents = () => rig.lines("operations.jsonl").filter(row => row.cwd.endsWith(`issue-${NUMBER}`));
  return Object.assign(rig, {
    task: () => rig.latest("side_list")?.tasks.find(task => task.issue_number === NUMBER),
    notices: () => open_notices(rig),
    // How much the agent has done, in tools.
    done: () => { const own = new Set(agents().map(row => row.session)); return rig.lines("hooks.jsonl").filter(row => own.has(row.session) && row.event === "PostToolUse").length; },
    async goesOn(what, more = 3) { const from = rig.done(); await rig.until(what, () => rig.done() >= from + more, 90_000); },
    homePage: async () => (await rig.ask({ kind: "load_home_conversation", request_id: 9 }, "home_conversation")).projects[0],
    async asks() {
      await rig.tell(ASKED);
      await rig.until("the task is on GitHub", async () => (await rig.github()).issues.some(issue => issue.title === TITLE), 60_000, 1000);
    },
    async question() {
      const question = await rig.until("the agent asks", async () => (await rig.homePage()).decisions[0], 180_000, 1500);
      assert.deepEqual(rig.latest("side_list").tasks.map(task => task.title), [TITLE], "one task, and the PM is none");
      return question;
    },
    answer: question => rig.send({ kind: "home_answer_decision", project_key: rig.key, decision_id: question.id, answer: question.options[0], request_id: 10 }),
    async finishes() {
      await rig.until("the pull request is merged", async () => (await rig.github()).pulls.some(pull => pull.state === "MERGED" || pull.merged), 300_000, 2000);
      await rig.until("the task and its theme are closed", async () => (await rig.github()).issues.every(issue => issue.state === "CLOSED"), 180_000, 2000);
      await rig.until("the PM reports", () => rig.lines("operations.jsonl").some(row => row.operation === "pm.report.post" && row.ok && /now says goodbye/.test(JSON.stringify(row.params))), 60_000, 1000);
    },
  });
}

describe("a task from the request to the report", { concurrency: true, timeout: 540_000 }, () => {
  test("asked, answered, stopped, put back, merged and reported", () => walk({ pace: 12 }, async (rig, step) => {
    await step("the PM makes a theme and one task", () => rig.asks());
    const question = await step("the agent starts and asks", () => rig.question());
    await step("it may wait for the answer", async () => {
      await rig.until("the agent rests", () => rig.lines("hooks.jsonl").some(row => row.event === "Stop" && rig.lines("operations.jsonl").some(done => done.session === row.session && done.operation === "decision.register")));
      assert.deepEqual(rig.lines("stop-blocks.jsonl").filter(row => row.cwd.endsWith(`issue-${NUMBER}`)), []);
    });
    await step("it goes on after the answer", async () => { rig.answer(question); await rig.goesOn("the agent works"); });
    await step("“stop” stops it, and it stays stopped", async () => {
      rig.sendPage({ kind: "stop_task", request_id: 72, issue_number: NUMBER, how: "now", next: "hold" });
      await rig.until("gwt says it is stopped", () => rig.latest("stop_task_result"));
      await rig.until("the list says it is stopped", () => rig.task()?.state === "stopped");
      const at = rig.done(); await sleep(12_000);
      assert.equal(rig.done(), at, "nobody works on it");
      assert.equal(rig.task()?.state, "stopped");
    });
    await step("“put it back” starts it again", async () => {
      rig.sendPage({ kind: "issue_monitor_queue_push", issue_numbers: [NUMBER] });
      await rig.goesOn("the agent works again");
    });
    await step("checked, reviewed, merged and reported", () => rig.finishes());
  }));

  test("a limit, an ended sign-in and a killed gwt on the way", () => walk({ pace: 12 }, async (rig, step) => {
    await step("the PM makes a theme and one task", () => rig.asks());
    const question = await step("the agent starts and asks", () => rig.question());
    // A limit counts once it has stood on the screen for two minutes, and its
    // clock shows minutes.
    const ends = new Date(Math.ceil((Date.now() + 150_000) / 60_000) * 60_000), hour = ends.getUTCHours();
    await step("at its limit it says so, and asks for nothing", async () => {
      rig.weather({ limit: `${hour % 12 || 12}:${String(ends.getUTCMinutes()).padStart(2, "0")}${hour < 12 ? "am" : "pm"}`, until: ends.getTime() });
      rig.answer(question);
      const told = await rig.until("the notice on the limit", () => rig.notices().find(row => row.title === "At its usage limit" && row.issue_number === NUMBER), 150_000);
      assert.equal(told.category, "info");
      assert.deepEqual(rig.notices().filter(row => row.category === "decision"), []);
    });
    await step("it goes on by itself after the limit", async () => {
      await sleep(Math.max(0, ends.getTime() - Date.now()));
      await rig.goesOn("the agent works after the limit");
      assert.ok(!rig.notices().some(row => row.title === "At its usage limit" && row.issue_number === NUMBER));
    });
    await step("an ended sign-in is one notice that says what to do", async () => {
      rig.weather({ signedOut: true });
      await rig.until("the notice on the sign-in", () => rig.notices().some(row => row.title === "Sign in again" && row.issue_number === NUMBER));
      await sleep(3000);
      const about = rig.notices().filter(row => row.issue_number === NUMBER ? row.category === "decision" : /issue #2/i.test(row.details) && /reauthentication/.test(row.details));
      assert.equal(about.length, 1, JSON.stringify(about));
    });
    await step("signed in again and put back, it goes on", async () => {
      rig.weather({});
      rig.sendPage({ kind: "issue_monitor_requeue", issue_number: NUMBER });
      await rig.goesOn("the agent works after the sign-in");
      assert.ok(!rig.notices().some(row => row.title === "Sign in again" && row.issue_number === NUMBER));
    });
    await step("gwt is killed, starts again, and the agent is still there", async () => {
      const starts = rig.lines("claude-starts.jsonl").length;
      await rig.kill(); await sleep(1000);
      await rig.start(); await rig.openProject();
      await rig.until("the list has the task", () => ["running", "waiting"].includes(rig.task()?.state), 90_000);
      await rig.goesOn("the agent works after the restart");
      assert.equal(rig.lines("claude-starts.jsonl").length, starts, "nobody had to start again");
    });
    await step("checked, reviewed, merged and reported", () => rig.finishes());
    assert.ok(!rig.lines("operations.jsonl").some(row => row.operation === "pm.report.post" && /usage limit has reset/.test(row.params.question)), "the PM answers people only");
  }));

  // The seat host is off until a person turns it on. With it, an agent outlives
  // the gwtd that started it, gwt itself, and an update.
  test("with the seat host: an ended gwtd, an ended gwt and an update on the way", { skip: process.platform === "win32" && "a seat host needs a Unix socket" }, () => walk({ pace: 40, updates: true, config: "[project_owner]\nseat_host = true\n" }, async (rig, step) => {
    const seats = () => rig.processes().filter(({ args }) => args.includes("/parts/claude.cjs")).map(({ pid }) => pid).sort();
    const hosts = () => rig.processes().filter(({ args }) => args.includes("__gwt-seat-host"));
    const same = async (before, what) => {
      await rig.goesOn(what);
      assert.deepEqual(seats(), before, "the same agents go on, and there is no second one");
    };
    await step("the PM makes a theme and one task", () => rig.asks());
    const question = await step("the agent starts and asks", () => rig.question());
    const before = seats();
    await step("every agent has a host", () => { assert.equal(before.length, 2); assert.equal(hosts().length, 2); });
    await step("it goes on after the answer", async () => { rig.answer(question); await rig.goesOn("the agent works"); });
    await step("the project's gwtd is killed, and the agent goes on", async () => {
      // The one that gwt started, and not an operation an agent runs just now.
      const owners = rig.processes().filter(({ args, parent }) => parent === rig.gwt.child.pid && args.endsWith("/gwtd"));
      assert.equal(owners.length, 1);
      for (const { pid } of owners) process.kill(pid, "SIGKILL");
      await same(before, "the agent works after its gwtd ended");
    });
    await step("gwt is killed, starts again, and the agent is still there", async () => {
      await rig.kill(); await sleep(1000);
      await rig.start(); await rig.openProject();
      await rig.until("the list has the task", () => ["running", "waiting"].includes(rig.task()?.state), 90_000);
      await same(before, "the agent works after the restart");
    });
    await step("an update restarts gwt, and the agent goes on", async () => {
      const impact = await rig.update();
      // Every agent at work goes on. The PM that rests between two requests is
      // not at work, so the dialog counts it on neither side.
      const working = impact.blocking.filter(({ kind }) => kind === "active_pane").length;
      assert.ok(working > 0, JSON.stringify(impact));
      assert.equal(impact.continuing_agents, working, JSON.stringify(impact));
      await rig.openProject();
      await same(before, "the agent works after the update");
    });
    await step("checked, reviewed, merged and reported", () => rig.finishes());
    await step("quitting gwt ends everything", async () => {
      rig.quit();
      await rig.until("nothing is left", () => !rig.processes().some(({ args }) => /gwtd?( |$)|claude\.cjs/.test(args)), 60_000);
    });
  }));
});
