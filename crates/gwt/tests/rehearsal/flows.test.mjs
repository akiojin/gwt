// A task from the request to the report, with the real gwt. The PM, the agents
// and GitHub are stand-ins: no account, no key and no network is used.
//
//   cargo build -p gwt --bin gwt --bin gwtd
//   cargo build -p gwt --example rehearsal_phone
//   node --test crates/gwt/tests/rehearsal/flows.test.mjs
//
// GWT_REHEARSAL_BIN names the folder of another build.
import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, readdirSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { rm } from "node:fs/promises";
import { createHash } from "node:crypto";
import { basename, join } from "node:path";
import { layOlderHome } from "./older-home.mjs";
import { open, sleep } from "./rig.mjs";

const ASKED = "Please make it say goodbye as well as hello.", TITLE = "Say goodbye as well as hello";
const NUMBER = 2; // The theme is #1.

// The flows run side by side, and most of their time is waiting. Only the start
// of a gwt keeps a machine busy, so they start one after another. With more than
// eight at once a machine of four cores is late enough to change what happens.
let started = Promise.resolve();
const afterTheOthers = work => { const own = started.then(work); started = own.catch(() => {}); return own; };

async function walk({ older, ...options }, body) {
  // The home of a person who used that version before.
  if (older) options.home = layOlderHome(older);
  const rig = await open(options), passed = [], began = Date.now();
  const step = async (name, work) => { const from = Date.now(); const value = await work(); passed.push(`${((Date.now() - began) / 1000).toFixed(0)}s  ${name} (${((Date.now() - from) / 1000).toFixed(1)}s)`); return value; };
  try {
    await afterTheOthers(() => step("gwt starts and opens the project", async () => {
      await rig.start();
      // The first one is opened last, so it is the page the person looks at.
      for (const name of (options.projects ?? ["rehearsal"]).toReversed()) {
        const key = await rig.openProject(name);
        if (!older) {
          const found = await rig.until("the project is looked at", () => rig.latest("migration_detected", key));
          rig.sendPage({ kind: "start_migration", tab_id: found.tab_id });
          await rig.until("the project is ready", () => rig.latest("migration_done", key), 120_000);
        }
        await rig.until("the PM runs", () => rig.latest("pm_status", key)?.is_running, 120_000);
        if (!older) rig.sendPage({ kind: "set_project_autonomy", running: true, automatic: true });
      }
    }));
    await body(watching(rig), step);
    await step("nothing waits for the person at the end", () => assert.deepEqual(open_notices(rig).filter(row => row.category === "decision"), []));
    await step("no tool asked for an answer that only a person can give", () => assert.deepEqual(rig.lines("questions.jsonl").filter(row => !options.asks?.(row.cwd)), []));
    await step("nothing stopped a stand-in part", () => {
      assert.deepEqual(rig.lines("mistakes.jsonl"), []);
      // Only while gwt starts again may a note of an agent not get there.
      if (!rig.startedAgain) assert.deepEqual(rig.lines("notes-not-taken.jsonl"), []);
    });
    console.log(passed.join("\n"));
  } catch (error) {
    const refused = rig.lines("operations.jsonl").filter(row => !row.ok).map(row => `${row.operation}: ${String(row.output).slice(0, 600)}`);
    console.log([...passed, `STOPPED: ${error.message}`, `kept in ${rig.home}`, JSON.stringify(rig.latest("side_list")?.tasks), JSON.stringify(rig.latest("issue_monitor_inbox")?.items.map(({ issue, launch_plan, ...item }) => item)),
      JSON.stringify(open_notices(rig)), ...rig.lines("mistakes.jsonl").map(row => row.error), ...refused.slice(-5), ...standing(rig)].join("\n"));
    rig.keepRecords("stopped");
    writeFileSync(rig.at("messages.jsonl"), rig.messages.map(said => JSON.stringify(said)).join("\n"));
    throw error;
  } finally { await rig.close(); }
  // A daemon may still write its last lines. The other walks go on meanwhile,
  // and some of them go by the clock.
  await rm(rig.home, { recursive: true, force: true, maxRetries: 20, retryDelay: 500 });
}

// Who waited for whom when it stopped. The log can be read where the kept home
// cannot.
function standing(rig) {
  const read = (path, otherwise) => { try { return JSON.parse(readFileSync(rig.at(path), "utf8")); } catch { return otherwise; } };
  const short = (text, most = 100) => String(text ?? "").replace(/\s+/g, " ").slice(0, most), kept = ".gwt/machine-state/overall-pm", untold = ".gwt/sessions/hook-live";
  const who = new Map(rig.lines("typed.jsonl").map(row => [row.session, row.cwd.slice(-40)])), hooks = Map.groupBy(rig.lines("hooks.jsonl"), row => row.session);
  const records = existsSync(rig.at(untold)) ? readdirSync(rig.at(untold), { recursive: true }).filter(name => name.endsWith(".json")) : [];
  return ["--- the last each one was told, and its last hooks",
    ...[...who].flatMap(([session, cwd]) => [`${session.slice(0, 8)} ${cwd}`, ...rig.lines("typed.jsonl").filter(row => row.session === session).slice(-2).map(row => `  ${row.at} told: ${short(row.text)}`), ...(hooks.get(session) ?? []).slice(-6).map(row => `  ${row.at} ${row.event} ${row.code} after ${row.ms} ms ${short(row.stderr)}`)]),
    "--- what gwt last showed of each window",
    ...new Map(rig.messages.filter(said => said.kind === "terminal_status").map(said => [said.id, `${new Date(said.received).toISOString()} ${said.id.slice(-24)} ${said.status} ${short(said.detail)}`])).values(),
    "--- hooks that could not tell gwt", ...records.map(name => [name, read(`${untold}/${name}`, {})]).filter(([, { pending, health }]) => pending || health?.consecutive_failures).map(([name, { pending, health }]) => `${name.slice(-20)} pending=${pending?.source_event} ${short(health?.last_failure_at)} ${short(health?.last_error, 200)}`),
    "--- the overall PM's chat", ...rig.lines(`${kept}/conversation.jsonl`).slice(-15).map(row => `${row.at} ${row.kind} ${row.author ?? row.project ?? (row.to ?? []).map(to => to.project)} ${short(row.text)}`),
    "--- what waits to be handed out", ...read(`${kept}/deliveries.json`, []).map(row => `${row.to} ${row.kind} since ${row.at} handed ${row.handed_at ?? "never"} (${row.handouts})`)];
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

// A limit that ends at a full minute, at least `ms` from now, as its clock shows minutes.
function limitFor(ms) {
  const ends = new Date(Math.ceil((Date.now() + ms) / 60_000) * 60_000), hour = ends.getUTCHours();
  return { limit: `${hour % 12 || 12}:${String(ends.getUTCMinutes()).padStart(2, "0")}${hour < 12 ? "am" : "pm"}`, until: ends.getTime() };
}
const FIRST = ".claude", LONG = 3 * 60 * 60_000;
const isAgent = cwd => cwd.endsWith(`issue-${NUMBER}`), isPm = cwd => /[/\\]pm[/\\]runtime$/.test(cwd);
const sum = file => createHash("sha256").update(readFileSync(file)).digest("hex");
// Only where conversations are: the locks beside them come and go while it reads.
const conversationIn = (home, session) => (existsSync(join(home, "projects")) ? readdirSync(join(home, "projects"), { recursive: true }) : [])
  .filter(name => basename(name) === `${session}.jsonl`).map(name => join("projects", name))[0];

// The person adds a second account of Claude Code; which agents start on it,
// and which on the first.
async function signedInTwice(rig) {
  const home = `.gwt/accounts/claude/${await rig.addAccount()}`;
  const on = folder => (own = () => true) => rig.lines("claude-starts.jsonl").filter(row => (row.env.CLAUDE_CONFIG_DIR ?? rig.at(FIRST)) === rig.at(folder) && own(row.cwd));
  const sessions = own => new Set(rig.lines("typed.jsonl").filter(row => own(row.cwd) && conversationIn(rig.at(home), row.session)).map(row => row.session));
  const works = own => { const its = sessions(own); return rig.lines("hooks.jsonl").filter(row => row.event === "PostToolUse" && its.has(row.session)).length; };
  return { home, starts: on(home), first: on(FIRST), sessions, works };
}

// Before gwt starts an agent for a task it reads the settings of this computer,
// finds out whose project it is, and looks whether the settings are still the
// same. With the address of the project written twice it asks git for it, and
// here the settings change while git answers. So every start is refused, until
// the function that this returns is called.
function refuseStarts(rig) {
  const config = (...words) => execFileSync("git", ["config", ...words], { cwd: join(rig.project, `work/issue-${NUMBER}`), env: rig.env, encoding: "utf8" }).trim();
  const address = config("remote.origin.url"), on = rig.at("refuse-starts"), git = rig.at("bin/git");
  const [first, ...rest] = readFileSync(git, "utf8").split("\n");
  writeFileSync(on, "");
  writeFileSync(`${git}.new`, [first, `[ "$*" = "remote get-url origin" ] && [ -e '${on}' ] && touch '${rig.at(".gwt/machine-state/agent-settings.json")}'`, ...rest].join("\n"), { mode: 0o755 });
  renameSync(`${git}.new`, git);
  config("--add", "remote.origin.url", address);
  return () => { rmSync(on); config("--replace-all", "remote.origin.url", address); };
}

// What the person can see, in the words of a rehearsal.
function watching(rig) {
  const agents = () => rig.lines("operations.jsonl").filter(row => row.cwd.endsWith(`issue-${NUMBER}`));
  return Object.assign(rig, {
    task: () => rig.latest("side_list")?.tasks.find(task => task.issue_number === NUMBER),
    // Every task, as the page adds up what gwt sends of the list.
    tasks: () => {
      const rows = new Map();
      for (const said of rig.messages) {
        if (said.kind !== "side_list") continue;
        if (said.full) rows.clear();
        for (const id of said.removed ?? []) rows.delete(id);
        for (const task of said.tasks) rows.set(task.id, task);
      }
      return [...rows.values()].sort((a, b) => a.issue_number - b.issue_number);
    },
    notices: () => open_notices(rig),
    // How much the agent has done, in tools.
    done: () => { const own = new Set(agents().map(row => row.session)); return rig.lines("hooks.jsonl").filter(row => own.has(row.session) && row.event === "PostToolUse").length; },
    async goesOn(what, more = 3) { const from = rig.done(); await rig.until(what, () => rig.done() >= from + more, 90_000); },
    homeView: () => rig.ask({ kind: "load_home_conversation", request_id: 9 }, "home_conversation"),
    homePage: async () => (await rig.homeView()).projects.find(project => project.project_key === rig.key),
    // The PM's answers to "How is this project doing?" that stand in its chat.
    answers: async () => (await rig.homePage()).conversation.messages.filter(row => row.role === "assistant" && /and I changed nothing\.$/.test(row.text)).length,
    // The chat with the overall PM: what the person sees in it, and each thing
    // that PM or a project's PM was told in its terminal.
    all: async () => (await rig.homeView()).all,
    pms: () => rig.processes().filter(({ args }) => /\/parts\/claude\.cjs/.test(args) && args.includes("$gwt-pm")).map(({ pid }) => pid).sort(),
    told: words => rig.lines("typed.jsonl").filter(row => row.text === words).map(row => row.cwd),
    said: async (words, from = 0) => (await rig.all()).messages.slice(from).find(row => row.author === "pm" && !row.decision && words.test(row.text)),
    isClaimed: async () => (await rig.github()).issues.find(issue => issue.number === NUMBER).comments.some(row => /gwt-auto-improve:/.test(row.body) && /"status":\s*"active"/.test(row.body)),
    // The last turn of the PM is over, and what was typed last had its turn.
    pmRests() {
      const typed = rig.lines("typed.jsonl").findLast(row => isPm(row.cwd));
      const last = rig.lines("hooks.jsonl").findLast(row => row.session === typed?.session);
      return last?.event === "Stop" && last.at > typed.at && Date.now() - Date.parse(last.at) > 1500 && typed;
    },
    async asks() {
      await rig.tell(ASKED);
      await rig.until("the task is on GitHub", async () => (await rig.github()).issues.some(issue => issue.title === TITLE), 60_000, 1000);
    },
    async question() {
      const question = await rig.until("the agent asks", async () => (await rig.homePage()).decisions[0], 180_000, 1500);
      assert.deepEqual(rig.latest("side_list").tasks.map(task => task.title), [TITLE], "one task, and the PM is none");
      return question;
    },
    // gwt keeps words for a PM between two accounts, and those that come while
    // it types something of its own.
    async takes(words) { const sent = await rig.tell(words); assert.ok(sent.ok, JSON.stringify(sent)); },
    answer: question => rig.send({ kind: "home_answer_decision", project_key: rig.key, decision_id: question.id, answer: question.options[0], request_id: 10 }),
    async finishes() {
      await rig.until("the pull request is merged", async () => (await rig.github()).pulls.some(pull => pull.state === "MERGED" || pull.merged), 300_000, 2000);
      await rig.until("the task and its theme are closed", async () => (await rig.github()).issues.every(issue => issue.state === "CLOSED"), 180_000, 2000);
      await rig.until("the PM reports", () => rig.lines("operations.jsonl").some(row => row.operation === "pm.report.post" && row.ok && /now says goodbye/.test(JSON.stringify(row.params))), 60_000, 1000);
    },
  });
}

describe("a task from the request to the report", { concurrency: 8, timeout: 660_000 }, () => {
  // The person asks while the PM still starts.
  test("asked, answered, stopped, put back, merged and reported", () => walk({ pace: 12, boot: 3000 }, async (rig, step) => {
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
      assert.ok(await rig.isClaimed(), "no other computer may start the task");
    });
    // Signed out, the agent and the PM both stop, and gwt starts again before
    // anyone signs in: its windows then have other ids.
    await step("an ended sign-in is one notice for each that it stops, and says what to do", async () => {
      const told = () => rig.notices().filter(row => row.category === "decision" || /reauthentication/.test(row.details));
      // Not into the turn that the PM goes on with after the limit. It would be
      // refused twice at once, and the question counts as an answer to the first
      // notice, so gwt waits up to a minute until it shows the second.
      await rig.until("the PM is through with its turn", () => rig.pmRests());
      rig.weather({ signedOut: true });
      rig.tell("How is it going?");
      await rig.until("the notices on the sign-in", () => told().length >= 2);
      await sleep(3000);
      assert.deepEqual(told().map(row => [row.title, row.issue_number]).sort(), [["Sign in again", null], ["Sign in again", NUMBER]].sort(), JSON.stringify(told()));
    });
    const starts = rig.lines("claude-starts.jsonl").length;
    await step("gwt is killed, starts again, and the agent is still there", async () => {
      await rig.kill(); await sleep(1000);
      await rig.start(); await rig.openProject();
      await rig.until("the list has the task", () => ["running", "waiting"].includes(rig.task()?.state), 90_000);
      assert.equal(rig.notices().filter(row => row.title === "Sign in again").length, 2, JSON.stringify(rig.notices()));
    });
    await step("signed in again and put back, it goes on", async () => {
      rig.weather({});
      rig.sendPage({ kind: "issue_monitor_requeue", issue_number: NUMBER });
      await rig.goesOn("the agent works after the sign-in");
      assert.ok(!rig.notices().some(row => row.title === "Sign in again" && row.issue_number === NUMBER));
    });
    await step("signed in again, it goes on by itself", async () => {
      rig.weather({ signedOut: true });
      await rig.until("the notice on the sign-in", () => rig.notices().some(row => row.title === "Sign in again" && row.issue_number === NUMBER));
      await sleep(1000);
      rig.signIn();
      await rig.goesOn("the agent works without anyone putting its task back");
      assert.equal(rig.lines("claude-starts.jsonl").length, starts, "nobody had to start again");
      await rig.until("no notice asks to sign in", () => !rig.notices().some(row => row.title === "Sign in again"));
    });
    await step("checked, reviewed, merged and reported", () => rig.finishes());
    assert.ok(!rig.lines("operations.jsonl").some(row => row.operation === "pm.report.post" && /usage limit has reset/.test(row.params.question)), "the PM answers people only");
  }));

  // pm-agent FR-231: asked what something is for, a PM once said what is wrong
  // with it, and left it at that.
  test("a question shows what is wrong, and it gets repaired without being asked for", () => walk({ pace: 12 }, async (rig, step) => {
    await step("the PM answers first", async () => {
      await rig.takes("What is the greeting for?");
      await rig.until("its answer is in the chat", async () => (await rig.homePage()).conversation.messages.some(row => row.role === "assistant" && /it would be better if it did both/.test(row.text)), 60_000, 1000);
    });
    await step("gwt hands it back until there is work", async () => {
      await rig.until("the task is on GitHub", async () => (await rig.github()).issues.some(issue => issue.title === TITLE), 60_000, 1000);
      const [first, second] = rig.lines("handed-back.jsonl").map(row => JSON.stringify(row.refused));
      assert.match(first, /say what you found/);
      assert.match(second, /sound like something to change/);
    });
    await step("the person reads what changes", () => rig.until("the number of the task", async () => (await rig.homePage()).conversation.messages.some(row => row.role === "assistant" && row.text.includes(`#${NUMBER}`)), 60_000, 1000));
    const question = await step("the agent starts and asks", () => rig.question());
    await step("it goes on after the answer", async () => { rig.answer(question); await rig.goesOn("the agent works"); });
    await step("a plain question makes no task", async () => {
      const before = await rig.answers(), tasks = (await rig.github()).issues.length;
      await rig.takes("How is this project doing?");
      await rig.until("the answer", async () => await rig.answers() > before, 90_000, 1000);
      assert.equal((await rig.github()).issues.length, tasks);
    });
    await step("checked, reviewed, merged and reported", () => rig.finishes());
  }));

  // pm-agent AS-PM-RESTART-FAST-EXIT. Claude Code deletes old conversations.
  test("the conversation of the PM is gone from its tool", () => walk({ pace: 12 }, async (rig, step) => {
    const ask = async what => { const from = await rig.answers(); await rig.takes("How is this project doing?"); await rig.until(what, async () => await rig.answers() > from, 60_000, 1000); };
    await step("the PM answers", () => ask("the first answer"));
    const starts = () => rig.lines("claude-starts.jsonl").filter(row => isPm(row.cwd));
    const before = starts().length;
    await step("a new conversation takes its place", async () => {
      await rig.powerCut();
      rmSync(rig.at(`${FIRST}/projects`), { recursive: true, force: true });
      await rig.start(); await rig.openProject();
      await rig.until("the PM starts anew", () => starts().slice(before).find(row => !row.argv.includes("--resume")), 90_000);
      await sleep(10_000);
      assert.ok(starts().length - before <= 3, `started ${starts().length - before} times`);
    });
    await step("the PM answers again", () => ask("the second answer"));
  }));

  test("the conversation of a PM on Codex is gone", () => walk({ pace: 12, codex: () => 'model = "gpt-6-astra"\n', codexWorks: true }, async (rig, step) => {
    const starts = () => rig.lines("codex-starts.jsonl").filter(row => isPm(row.cwd));
    const ask = async what => { const from = await rig.answers(); await rig.takes("How is this project doing?"); await rig.until(what, async () => await rig.answers() > from, 120_000, 1000); };
    await step("the PM goes to Codex and answers", async () => {
      rig.weather({ limits: { [FIRST]: limitFor(LONG) } });
      await rig.takes("How is this project doing?");
      await rig.until("Codex starts", () => starts().length === 1, 120_000);
      // Its own answer, so that gwt knows which conversation it is.
      await ask("the first answer");
    });
    await step("a new conversation takes its place", async () => {
      await rig.powerCut();
      rmSync(rig.at(".codex/sessions"), { recursive: true, force: true });
      await rig.start(); await rig.openProject();
      await rig.until("it looks for the old one", () => starts().slice(1).find(row => row.argv.includes("resume")), 90_000);
      await rig.until("the PM starts anew", () => starts().slice(2).find(row => !row.argv.includes("resume")), 90_000);
      await sleep(10_000);
      assert.ok(starts().length <= 4, `started ${starts().length} times`);
    });
    await step("the PM answers again", () => ask("the second answer"));
  }));

  // scheduler AC-048. A limit takes the task off its agent for a moment, and the
  // next look, some 20 seconds later, gives it back.
  test("a limit, and the machine goes down right after it", () => walk({ pace: 12 }, async (rig, step) => {
    await step("the PM makes a theme and one task", () => rig.asks());
    const question = await step("the agent starts and asks", () => rig.question());
    const limit = limitFor(100_000), recorded = rig.at(".gwt/usage/account-limits.json");
    await step("the limit is recorded, and all ends", async () => {
      rig.weather(limit);
      rig.answer(question);
      const end = Date.now() + 60_000;
      while (!existsSync(recorded)) { assert.ok(Date.now() < end, "no limit was recorded"); await sleep(5); }
      await rig.powerCut();
    });
    const agents = () => rig.lines("claude-starts.jsonl").filter(row => isAgent(row.cwd));
    const before = agents().length;
    await step("the agent is back in its conversation", async () => {
      await rig.start(); await rig.openProject();
      const back = await rig.until("the agent starts again", () => agents()[before], 60_000);
      assert.ok(back.argv.includes("--resume"), JSON.stringify(back.argv));
    });
    await step("it goes on by itself after the limit", async () => {
      await sleep(Math.max(0, limit.until - Date.now()));
      await rig.goesOn("the agent works after the limit");
      assert.equal(agents().length, before + 1, "nothing else started for the task");
    });
    await step("checked, reviewed, merged and reported", () => rig.finishes());
  }));

  // The seat host is off until a person turns it on. With it, an agent outlives
  // the gwtd that started it, gwt itself, and an update.
  // The update comes while the agent still works: about 30 s after the answer,
  // and later on a busy machine.
  test("with the seat host: an ended gwtd, an ended gwt and an update on the way", { skip: process.platform === "win32" && "a seat host needs a Unix socket" }, () => walk({ pace: 60, updates: true, config: "[project_owner]\nseat_host = true\n" }, async (rig, step) => {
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
      // The PM ends its turn while no gwt is there to hear it. The rest of the
      // walk needs a PM that is woken again.
      rig.weather({ held: "Stop", in: "pm/runtime" });
      await rig.takes("How is this project doing?");
      await rig.until("the PM is about to end its turn", () => rig.lines("held.jsonl").length);
      const impact = await rig.update(() => rig.weather({}));
      // Every agent at work goes on, and nothing else is counted.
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

  // agent-management FR-252. They write to the one settings file of Codex, and
  // the person marked the fifth project as untrusted there.
  const OPEN = ["greeter", "clock", "poem", "tally"];
  test("four Codex agents started by hand at once, and one in a project that is not trusted", () => walk({
    projects: [...OPEN, "private"], codex: folder => `model = "gpt-6-astra"\n\n[projects."${folder("private")}"]\ntrust_level = "untrusted"\n`,
    asks: cwd => cwd.includes("/work/private/"),
  }, async (rig, step) => {
    const starts = () => rig.lines("codex-starts.jsonl"), of = name => starts().filter(row => row.cwd.startsWith(rig.at(`work/${name}/work/`)));
    const settings = () => readFileSync(rig.at(".codex/config.toml"), "utf8").split(/^(?=\[)/m);
    const levels = () => Object.fromEntries(settings().map(part => /^\[projects\."(.*)"\]\s*trust_level = "(\w+)"/.exec(part)).filter(Boolean).map(([, folder, level]) => [folder, level]));
    await step("each starts in a folder of its own", async () => {
      for (const page of Object.values(rig.pages)) page.send(JSON.stringify({ kind: "start_by_hand", target: "one_off", request: "Look around.", tool: "codex" }));
      await rig.until("five agents", () => starts().length >= 5, 120_000);
      for (const name of [...OPEN, "private"]) assert.equal(of(name).length, 1, name);
    });
    // launch-wizard FR-198: without an Issue, the request is what names it.
    await step("each has the name of what the person asked for", () => rig.until("five names", () =>
      Object.keys(rig.pages).every(page => JSON.stringify(rig.latest("workspace_state", page) ?? {}).includes('"purpose_title":"Look around"'))));
    await step("only what gwt made for the four is trusted, with its hooks", () => {
      const made = OPEN.map(name => of(name)[0].cwd);
      assert.deepEqual(levels(), { [rig.at("work/private")]: "untrusted", ...Object.fromEntries(made.map(folder => [folder, "trusted"])) });
      assert.equal(of("private")[0].level, "untrusted", "it asks as in a folder that is not trusted");
      assert.match(settings()[0], /^model = "gpt-6-astra"$/m, "what the person wrote stays");
      for (const folder of made) assert.equal(settings().filter(part => part.startsWith(`[hooks.state."${folder}/.codex/hooks.json:`)).length, 5, `the hooks of ${folder}`);
    });
    await step("the four rest at their prompt, and the fifth asks the person", async () => {
      const keys = Object.keys(rig.pages).toReversed(), names = [...OPEN, "private"]; // The first one is opened last.
      const shown = name => rig.messages.filter(said => said.kind === "terminal_status" && said.page === keys[names.indexOf(name)] && said.id.endsWith("::agent-2"));
      await rig.until("the four rest", () => OPEN.every(name => shown(name).at(-1)?.status === "idle"));
      assert.deepEqual(names.filter(name => shown(name).some(said => said.status === "waiting")), ["private"]);
      assert.deepEqual(open_notices(rig).filter(row => row.category === "decision").map(row => row.message), ["Look around is waiting for your input."]);
      rig.pages[keys.at(-1)].send(JSON.stringify({ kind: "terminal_input", id: shown("private")[0].id, data: "\r" }));
      await rig.until("the fifth goes on", () => shown("private").at(-1).status === "idle");
    });
  }));

  // multi-account-pool-proxy FR-010, AC-023; agent-seat-and-conversation FR-029, FR-030.
  for (const [length, tokens] of [["short", 1200], ["long", 120_000]]) {
    test(`two accounts: the first is at its limit, and a ${length} conversation goes on with the second`, () => walk({ pace: 12, tokens }, async (rig, step) => {
      const second = await step("the person adds a second account", () => signedInTwice(rig));
      // The conversation that `own` has on the first account goes on with the second.
      const moves = async (what, own, limit) => {
        // A wake by gwt may have met the limit before this, and moved the PM.
        const { session } = rig.lines("typed.jsonl").findLast(row => own(row.cwd) && conversationIn(rig.at(FIRST), row.session)), file = rig.at(FIRST, conversationIn(rig.at(FIRST), session));
        await limit();
        const start = await rig.until(`${what} starts on the second account`, () => second.starts(own)[0], 90_000), stays = sum(file);
        if (length === "short") {
          assert.ok(start.argv.includes("--fork-session"), JSON.stringify(start.argv));
          assert.equal(start.argv[start.argv.indexOf("--resume") + 1], file);
        } else {
          assert.ok(!start.argv.includes("--resume") && !start.argv.includes("--fork-session"), JSON.stringify(start.argv));
          // Claude Code cuts off what is longer than this. The limit is the last it said.
          await rig.until("it is told what the one before knew", () => rig.lines("hooks.jsonl").some(row => row.event === "SessionStart" && second.sessions(own).has(row.session)
            && /You go on from another conversation[^]*The last exchange, word for word[^]*You've hit your 5-hour limit/.test(JSON.parse(row.stdout).hookSpecificOutput.additionalContext.slice(0, 10_000))));
        }
        return () => assert.equal(sum(file), stays, "the conversation before stays as it was");
      };
      await step("the PM makes a theme and one task", () => rig.asks());
      const question = await step("the agent starts and asks", () => rig.question());
      assert.deepEqual(second.starts(), [], "the first account comes first");
      // Its menu stays open: nobody is there to close it, and gwt types nothing in it.
      const menu = length === "short";
      const agentStays = await step("the agent reaches the limit and goes on with the second account", () => moves("the agent", isAgent, () => {
        rig.weather({ limits: { [FIRST]: { ...limitFor(LONG), menu } } });
        rig.answer(question);
      }));
      await step("it works on", () => rig.until("the agent works on the second account", () => second.works(isAgent) > 3));
      const HOW = "How is this project doing?";
      const pmStays = await step("the PM reaches the limit at a question", () => moves("the PM", isPm, () => rig.takes(HOW)));
      await step("and answers it from the second account", () => rig.until("the answer", () => rig.lines("operations.jsonl").some(row => row.operation === "pm.report.post" && row.ok && row.params.question === HOW), 90_000, 1000));
      const first = second.first().length;
      await step("checked, reviewed, merged and reported", () => rig.finishes());
      agentStays(); pmStays();
      assert.deepEqual(rig.lines("chosen.jsonl"), []);
      assert.equal(second.first().length, first, "nothing starts on the account at its limit, the reviewer neither");
      assert.deepEqual(rig.notices().filter(row => /limit|account/i.test(row.title)), [], "nothing is left to say about the limit");
    }));
  }

  // launch-resolver FR-024, FR-031. New work takes the accounts in turn, so the
  // reviewer starts on the second. The first words of a long task only name its file.
  test("two accounts: a reviewer meets a limit nobody knew of with its first words", () => walk({ pace: 12 }, async (rig, step) => {
    const second = await step("the person adds a second account", () => signedInTwice(rig)), isReviewer = cwd => cwd.endsWith("/.intake");
    await step("the PM makes a theme and one task", () => rig.asks());
    const question = await step("the agent starts and asks", () => rig.question());
    rig.weather({ limits: { [second.home]: { ...limitFor(LONG), in: "/.intake" } } });
    rig.answer(question);
    // gwt closes the reviewer on its verdict, so what gwt keeps says that it took it.
    await step("gwt takes the verdict", () => rig.until("the review has passed", () => JSON.parse(readFileSync(rig.at(`.gwt/projects/${rig.key}/project-state/issue-monitor.json`), "utf8"))
      .autonomous_records?.some(row => row.issue_number === NUMBER && row.review_passed), 300_000));
    await step("checked, reviewed, merged and reported", () => rig.finishes());
    assert.deepEqual([second.starts(isReviewer).length, second.first(isReviewer).length], [1, 1]);
    assert.deepEqual(second.starts(isAgent), [], "the agent at work met no limit");
    const verdicts = file => rig.lines(file).filter(row => row.operation === "scheduler.review_verdict");
    assert.deepEqual(verdicts("asked.jsonl").map(row => second.sessions(isReviewer).has(row.session)), [false], "the one on the first account gives it");
    assert.ok(verdicts("operations.jsonl").every(row => row.ok));
  }));

  // scheduler FR-105, AC-079 (#9836). Nobody asks for the review again, and gwt
  // is not opened again.
  test("the start of the review is refused, and it starts again by itself", () => walk({ pace: 12 }, async (rig, step) => {
    const reviewers = () => rig.lines("claude-starts.jsonl").filter(row => row.cwd.endsWith("/.intake"));
    const record = () => JSON.parse(readFileSync(rig.at(`.gwt/projects/${rig.key}/project-state/issue-monitor.json`), "utf8")).autonomous_records?.find(row => row.issue_number === NUMBER);
    const head = async () => (await rig.github()).pulls.map(pull => pull.headSha);
    await step("the PM makes a theme and one task", () => rig.asks());
    const question = await step("the agent starts and asks", () => rig.question());
    const allow = refuseStarts(rig);
    rig.answer(question);
    const refused = await step("the start of the review is refused, and the task says when the next try is", async () => {
      const hold = await rig.until("the review waits", () => /waits to start, next try at .*spawn admission changed/.test(record()?.review_dispatch_hold?.reason) && record(), 300_000);
      assert.deepEqual(reviewers(), [], "no reviewer runs");
      assert.ok(!hold.review_attempts && !hold.review_passed, "no try is used up");
      return head();
    });
    allow();
    await step("the review starts by itself", () => rig.until("a reviewer runs", () => reviewers().length, 180_000));
    await step("checked, reviewed, merged and reported", () => rig.finishes());
    const verdicts = rig.lines("operations.jsonl").filter(row => row.operation === "scheduler.review_verdict");
    assert.deepEqual(verdicts.map(row => [row.ok, row.params.reviewed_sha]), refused.map(sha => [true, sha]), "one verdict, on the change whose review was refused");
    assert.deepEqual(await head(), refused, "that change is the one that was merged");
    assert.equal(reviewers().length, 1);
    assert.deepEqual(rig.lines("operations.jsonl").filter(row => /queue|review|launch|start/.test(row.operation)).map(row => row.operation), ["scheduler.queue.push", "scheduler.review_verdict"], "nobody asked for it again");
    assert.ok(!rig.startedAgain && rig.gwt.code === undefined, "it is still the same gwt");
  }));

  // The person's own "go on with the next account", at no limit at all.
  test("two accounts: the person moves an agent that waits for an answer", () => walk({ pace: 12 }, async (rig, step) => {
    const second = await step("the person adds a second account", () => signedInTwice(rig));
    await step("the PM makes a theme and one task", () => rig.asks());
    const question = await step("the agent starts and asks", () => rig.question());
    const { window_id: id } = rig.tasks().find(row => row.issue_number === NUMBER);
    await step("it goes on with the second account, and waits there", async () => {
      rig.sendPage({ kind: "resume_next_pool_account", id, account_id: basename(second.home) });
      await rig.until("the agent starts on the second account", () => second.starts(isAgent).length === 1, 60_000);
      await sleep(3000);
      assert.equal(second.works(isAgent), 0, "nobody has told it anything");
    });
    await step("the answer reaches it there", async () => {
      rig.answer(question);
      await rig.goesOn("the agent works");
      assert.ok(second.works(isAgent) > 0);
    });
    await step("checked, reviewed, merged and reported", () => rig.finishes());
    assert.deepEqual([second.first(isAgent).length, second.starts(isAgent).length], [1, 1], "the agent moved once");
    assert.equal(second.starts().length, 2, "the review takes the turn after the account that the agent started on");
  }));

  // The one whose limit ends first takes the work, whichever it is, and gwt may
  // end while everything waits.
  for (const [name, killed] of [["", null], [", and gwt is killed while it waits", "kill"], [", and the machine goes down while it waits", "powerCut"]]) {
    test(`two accounts, both at their limits${name}`, () => walk({ pace: 12 }, async (rig, step) => {
      const second = await step("the person adds a second account", () => signedInTwice(rig));
      await step("the PM makes a theme and one task", () => rig.asks());
      const question = await step("the agent starts and asks", () => rig.question());
      // The limits come once gwt has told the PM of the agent, a minute after its
      // last turn, and the PM has read it. A question that meets these words is
      // gone when the machine goes down, and one asked after both accounts
      // refused them is not taken until an account is free (#9703 solves this).
      if (killed === "powerCut") await step("gwt has told the PM of the agent", () => rig.until("the PM is through with it", () => rig.pmRests()?.text?.startsWith("[gwt]"), 120_000));
      const soon = limitFor(100_000), late = limitFor(LONG);
      const shown = () => rig.messages.findLast(said => said.kind === "terminal_status" && said.status === "waiting")?.detail ?? "";
      await step("it waits for the account that has room again first", async () => {
        // With its menu open, on both: the person is told all the same.
        const menu = !killed;
        rig.weather({ limits: { [FIRST]: { ...soon, menu }, [second.home]: { ...late, menu } } });
        rig.answer(question);
        await rig.until("the agent started on both", () => second.starts(isAgent).length === 1);
        await rig.until("the window says until when", () => shown().includes(new Date(soon.until).toISOString().slice(0, 16)));
        const told = await rig.until("the notice on the limit", () => rig.notices().find(row => row.issue_number === NUMBER && row.title === "At its usage limit"));
        assert.equal(told.category, "info");
        assert.deepEqual(rig.notices().filter(row => row.category === "decision"), []);
      });
      const HOW = "How is this project doing?";
      await step("the PM waits too, with a question it was asked", async () => {
        await rig.takes(HOW);
        await rig.until("the PM started on both", () => second.starts(isPm).length === 1, 60_000);
        await sleep(3000);
        assert.equal(await rig.answers(), 0);
      });
      let first = second.first(isAgent).length;
      if (killed) await step("gwt starts again", async () => {
        await rig[killed](); await sleep(1000);
        await rig.start(); await rig.openProject();
      });
      await step("nobody tries before that", async () => {
        // A gwt that remembers nothing of the limits may ask each account once.
        const again = killed === "powerCut" ? 1 : 0;
        await sleep(Math.max(0, soon.until - Date.now() - 2000));
        // By the time of each start: a busy machine may look a little late.
        assert.equal(second.first(isAgent).filter(row => Date.parse(row.at) < soon.until).length, first + again);
        first += again;
      });
      const starts = second.starts(isAgent).length;
      await step("it goes on with the first account", async () => {
        await rig.goesOn("the agent works again");
        assert.equal(second.first(isAgent).length, first + 1);
      });
      await step("and the PM answers its question, once", async () => {
        await rig.until("the answer", rig.answers, 120_000, 1000);
        await sleep(3000);
        assert.equal(await rig.answers(), 1);
      });
      await step("checked, reviewed, merged and reported", () => rig.finishes());
      assert.equal(second.starts(isAgent).length, starts, "nothing starts on the account at its limit any more");
      assert.deepEqual(rig.lines("chosen.jsonl"), []);
    }));
  }

  test("two accounts: three agents reach the limit of the first at once", () => walk({ pace: 60 }, async (rig, step) => {
    const MANY = [2, 3, 4], at = number => cwd => cwd.endsWith(`issue-${number}`);
    rig.sendPage({ kind: "set_issue_monitor_max_active_agents", max_active_agents: 3 });
    await step("the PM makes three tasks", async () => {
      await rig.tell("Please make it say goodbye in three ways.");
      await rig.until("the tasks are on GitHub", async () => (await rig.github()).issues.length === 4, 60_000, 1000);
    });
    const questions = await step("three agents ask", () => rig.until("three questions", async () => { const { decisions } = await rig.homePage(); return decisions.length === 3 && decisions; }, 240_000, 1500));
    // Only now: new work takes the accounts of a tool in turn.
    const second = await step("the person adds a second account", () => signedInTwice(rig));
    await step("each goes on with the second account, once", async () => {
      for (const question of questions) rig.answer(question);
      await rig.until("all three work", () => MANY.every(number => rig.lines("operations.jsonl").some(row => at(number)(row.cwd) && row.operation === "decision.record")));
      rig.weather({ limits: { [FIRST]: limitFor(LONG) } });
      await rig.until("all three work on the second", () => MANY.every(number => second.works(at(number)) > 3), 90_000);
      await sleep(5000);
      for (const number of MANY) { assert.equal(second.first(at(number)).length, 1); assert.equal(second.starts(at(number)).length, 1); }
    });
    await step("none counts as failed", async () => {
      assert.deepEqual(rig.tasks().map(task => [task.issue_number, task.state]), MANY.map(number => [number, "running"]));
      const { gui_status: { autonomous_issues: rows } } = await rig.operation("scheduler.status");
      assert.deepEqual(rows.map(row => [row.issue_number, row.attempts]).sort(), MANY.map(number => [number, 0]));
    });
  }));

  // Nothing of Claude Code can be opened by Codex, so it starts over with what gwt
  // has on record. The answer comes after the change, to the one that did not ask.
  test("two tools: Claude Code is at its limit, and Codex takes the work over", () => walk({ pace: 12, codex: () => 'model = "gpt-6-astra"\n', codexWorks: true }, async (rig, step) => {
    const codex = own => rig.lines("codex-starts.jsonl").filter(row => own(row.cwd)), claude = own => rig.lines("claude-starts.jsonl").filter(row => own(row.cwd)).length;
    // The tool of new work is drawn. Codex is off while the task starts. gwt
    // refuses to switch off what it has not registered yet.
    const said = (kind, from = 0) => rig.messages.slice(from).findLast(row => row.kind === kind);
    const uses = async on => {
      const from = rig.messages.length;
      rig.sendPage({ kind: "set_account_used", account_id: "codex", on });
      await rig.until(`Codex is ${on ? "on" : "off"}`, () => {
        assert.equal(said("execution_environment_error", from)?.message, undefined);
        // A view that was read just before the switch may come last.
        rig.sendPage({ kind: "get_execution_environments" });
        const view = said("execution_environments", from)?.view;
        return view?.accounts.some(row => row.id === "codex") && view.accounts_off.includes("codex") === !on;
      }, 60_000, 1000);
    };
    await step("the person switches Codex off", async () => {
      await rig.until("Codex is registered", () => { rig.sendPage({ kind: "get_execution_environments" }); return said("execution_environments")?.view.accounts.some(row => row.id === "codex"); }, 60_000, 1000);
      await uses(false);
    });
    await step("the PM makes a theme and one task", () => rig.asks());
    const question = await step("the agent starts and asks", () => rig.question());
    assert.deepEqual([claude(isAgent), codex(isAgent).length], [1, 0]);
    await uses(true);
    await step("at the limit the work goes to Codex", async () => {
      rig.weather({ limits: { [FIRST]: limitFor(LONG) } });
      rig.answer(question);
      await rig.until("Codex starts", () => codex(isAgent).length === 1, 120_000);
      const told = await rig.until("it is told what it takes over", () => rig.lines("typed.jsonl").findLast(row => isAgent(row.cwd))?.text.match(/takes over unfinished work.*handover\.read/s));
      assert.ok(told);
    });
    const HOW = "How is this project doing?";
    // Its folder is gwt's own, so Codex begins there without a question.
    await step("the PM goes to Codex too, and nobody is asked", async () => {
      // gwt keeps what is said to it on its way there.
      await rig.takes(HOW);
      await rig.until("Codex starts", () => codex(isPm).length === 1, 120_000);
    });
    await step("the PM answers the question it was asked before", async () => {
      await rig.until("the answer", rig.answers, 120_000, 1000);
      assert.equal(codex(isPm).length, 1);
      const { hooks } = JSON.parse(readFileSync(`${codex(isPm)[0].cwd}/.codex/hooks.json`, "utf8"));
      assert.deepEqual(Object.entries(hooks).flatMap(([event, groups]) => groups.flatMap(group => group.hooks.filter(hook => hook.additionalContextLimit).map(hook => [event, hook.additionalContextLimit]))), [["SessionStart", 10000]], "what gwt says at the start arrives whole");
    });
    await step("checked, reviewed, merged and reported", () => rig.finishes());
    assert.deepEqual([claude(isAgent), codex(isAgent).length], [1, 1], "nobody starts twice");
  }));

  // The overall PM is off until a person turns it on. With it the person needs
  // one chat for every project, and each project keeps a PM of its own.
  test("with the overall PM: two projects from one chat", () => walk({ projects: ["greeter", "clock"], pace: 12 }, async (rig, step) => {
    const HOW = "How is every project doing? Change nothing.", greeter = rig.key;
    const clock = Object.keys(rig.pages).find(key => key !== greeter);
    const before = rig.pms(), kept = () => { const now = rig.pms(); assert.deepEqual(before.filter(pid => !now.includes(pid)), [], "the projects' PMs are the same ones"); return now; };
    assert.equal(before.length, 2);
    assert.equal(await rig.all(), undefined, "there is no such chat while it is off");
    let overall;
    await step("turned on, one overall PM starts beside them", async () => {
      await rig.operation("pm.overall.set", { enabled: true });
      await rig.until("the overall PM runs", async () => (await rig.all())?.pm_state === "running", 120_000, 1000);
      const now = kept(); assert.equal(now.length, 3);
      overall = now.find(pid => !before.includes(pid));
      assert.deepEqual((await rig.homeView()).projects.map(project => project.project_key).sort(), [greeter, clock].sort(), "its own place is no project");
    });
    await step("a question about every project comes back as one answer", async () => {
      await rig.tell(HOW, "");
      await rig.until("both projects are in the chat", async () => { const { messages } = await rig.all(); return ["greeter", "clock"].every(name => messages.some(row => row.author === "pm" && row.text.includes(`From ${name}: ${name}: `))); }, 300_000, 2000);
      assert.equal(new Set(rig.told(HOW)).size, 3, "the overall PM and both others got the person's exact words");
      assert.equal(rig.told(HOW).length, 3, "and each got them once");
    });
    // Asked once more while something goes wrong around the overall PM: both
    // projects answer all the same.
    const despite = async (words, wrong, happened) => {
      const from = (await rig.all()).messages.length, hooks = rig.lines("hooks.jsonl").length;
      rig.weather(wrong);
      await rig.tell(words, "");
      await rig.until("it went wrong", () => rig.lines("hooks.jsonl").slice(hooks).some(happened), 60_000);
      rig.weather({});
      await rig.until("both projects are in the chat again", async () => { const { messages } = await rig.all(); return ["greeter", "clock"].every(name => messages.slice(from).some(row => row.author === "pm" && row.text.includes(`From ${name}: ${name}: `))); }, 120_000, 2000);
      assert.equal(rig.told(words).length, 3, "each got the words once");
    };
    // Nothing comes after the end of a turn that would tell it once more, and
    // the answers wait for a PM that is free.
    await step("the answers also come when gwt did not hear that the overall PM's turn ended", () => despite("How is every project doing now? Change nothing.", { unheard: "Stop" }, row => row.unheard));
    // The PM has to know which message its turn answers, however long the
    // record takes.
    await step("the answers also come when the record was in use as the question came", () => despite("How is every project doing today? Change nothing.", { crowded: "UserPromptSubmit" }, row => row.crowded));
    await step("a question in one project's channel stays there", async () => {
      const asked = "How is this project doing?";
      await rig.tell(asked, clock);
      await rig.until("its PM answers", () => rig.lines("operations.jsonl").some(row => row.operation === "pm.report.post" && row.ok && row.params.question === asked), 120_000, 1000);
      assert.equal(rig.told(asked).length, 1);
    });
    await step("a request with no project in it waits for the person to choose", async () => {
      await rig.tell(ASKED, "");
      const message = await rig.until("the chat offers the projects", async () => (await rig.all()).messages.find(row => row.text === ASKED && row.candidates.length), 120_000, 1000);
      assert.deepEqual(message.candidates.map(row => row.project_key).sort(), [greeter, clock].sort());
      assert.equal(rig.told(ASKED).length, 1, "no project has it yet");
      const moved = await rig.ask({ kind: "home_message_move", message_id: message.id, project_keys: [greeter], request_id: 31 }, "home_message_result");
      assert.ok(moved.ok, moved.error);
      await rig.until("the task is on GitHub", async () => (await rig.github()).issues.some(issue => issue.title === TITLE), 180_000, 1000);
      assert.deepEqual((await rig.github(undefined, "clock")).issues, [], "the other project has none of it");
    });
    await step("the agent's question is in the same chat, and the answer reaches it", async () => {
      const row = await rig.until("the question", async () => (await rig.all()).messages.find(row => row.decision && !row.decision.decision.answer), 180_000, 1500);
      assert.equal(row.decision.project_key, greeter);
      rig.answer(row.decision.decision);
      await rig.goesOn("the agent works");
    });
    await step("gwt is killed and starts again, with the same three PMs", async () => {
      await rig.kill(); await sleep(1000);
      await rig.start(); await rig.openProject("clock"); await rig.openProject("greeter");
      await rig.until("the overall PM is back", async () => (await rig.all())?.pm_state === "running", 120_000, 1000);
      assert.ok(kept().includes(overall)); assert.equal(rig.pms().length, 3);
    });
    await step("checked, reviewed, merged and reported", () => rig.finishes());
    await step("the result is in the chat, once", async () => {
      await rig.until("the overall PM tells it", () => rig.said(/From greeter: It is done/), 180_000, 1500);
      await sleep(5000);
      assert.equal((await rig.all()).messages.filter(row => /It is done/.test(row.text)).length, 1);
    });
    await step("turned off, only the overall PM ends", async () => {
      await rig.operation("pm.overall.set", { enabled: false });
      await rig.until("it ends", () => !rig.pms().includes(overall), 60_000);
      assert.deepEqual(kept(), before);
      assert.equal(await rig.all(), undefined);
    });
  }));

  // mobile-remote-access FR-063 and FR-064. How a phone itself comes back is
  // walked in mobile_link_test.rs and phone-page.spec.ts.
  test("an update with nobody at the computer, and phone connections are on again", () => walk({ pace: 12, updates: true }, async (rig, step) => {
    let port;
    await step("phone connections are off until a person turns them on", async () => {
      assert.equal((await rig.phones({ action: "status" })).enabled, false);
      assert.equal((await rig.phones({ action: "enable" })).enabled, true);
      port = (await rig.phones({ action: "fixed_port", on: true })).link.udp_port;
      assert.ok(port);
      rig.sendPage({ kind: "set_auto_apply_updates", enabled: true });
      await rig.until("automatic updates are on", () => rig.latest("update_settings")?.status.auto_apply_updates_effective);
    });
    await step("gwt updates by itself, with no page open", () => rig.updateWithNobodyThere());
    await step("phone connections are on again, at the same port", async () => {
      await rig.until("they are on", async () => (await rig.phones({ action: "status" })).enabled, 130_000);
      const view = await rig.phones({ action: "status" });
      assert.deepEqual([view.link.udp_port, view.link.udp_port_problem, view.resuming, view.unsaved_choice], [port, null, null, null]);
    });
    await step("what the person turns off stays off", async () => {
      await rig.phones({ action: "disable" });
      // The next one takes the storage as soon as this one is gone.
      rig.quit(); await rig.until("gwt has ended", () => !rig.processes().some(({ args }) => /\/app\/gwt( |$)/.test(args)), 60_000);
      await rig.start(); await sleep(3_000);
      const view = await rig.phones({ action: "status" });
      assert.deepEqual([view.enabled, view.resuming], [false, null]);
    });
  }));

  // mobile-remote-access FR-065. The PC's screen and its PM take no part in the
  // answer: only what the person presses on the phone lets gwt act.
  test("the person is away and lets gwt download its update from the phone", () => walk({ pace: 12, updates: true, phone: true }, async (rig, step) => {
    const answers = () => rig.lines("typed.jsonl").filter(row => isPm(row.cwd) && /^Answer to /.test(row.text));
    const runs = () => rig.lines("update-downloads.jsonl");
    let phone, version, question;
    await step("the phone shows the project, and nothing waits", async () => {
      phone = await rig.connectPhone();
      await rig.until("the project on the phone", () => phone.now);
      assert.deepEqual(phone.now.questions, []);
    });
    await step("the phone asks the PM for the new version, and gets the question with all it means", async () => {
      version = rig.updates.offer();
      const found = await rig.ask({ kind: "check_for_updates" }, "update_check_result");
      if (!found.result) await rig.until("the update is found", () => rig.messages.findLast(row => row.kind === "update_check_result" && row.result));
      await phone.ask({ ask: "tell", text: `Please get gwt ${version}.` });
      question = await rig.until("the question on the phone", () => phone.now.questions[0], 120_000);
      const words = JSON.stringify(question);
      assert.ok(words.includes(version) && words.includes("You asked for the newest version."), words);
      assert.deepEqual([question.sure, question.exact, question.on_computer], [undefined, true, false], "a download can be thrown away, so one press is enough");
      // gwt shows the question before the call that made it has come back.
      await rig.until("the PM's call is over", () => runs().length, 30_000);
      assert.deepEqual([runs().map(row => row.performed), rig.updates.fetched()], [[false], 0], "nothing has happened before the answer");
    });
    await step("one press on the phone lets gwt download it, once", async () => {
      await phone.ask({ ask: "choose", question: question.id, option: 0 });
      await assert.rejects(phone.ask({ ask: "choose", question: question.id, option: 0 }), /no longer waits/);
      await rig.until("the download", () => rig.updates.fetched(), 120_000);
      await rig.until("the PM's second call", () => runs().length > 1);
      await rig.until("nothing waits on the phone", () => phone.now.questions.length === 0);
      await sleep(3_000);
      assert.deepEqual([answers().length, runs().map(row => row.performed), rig.updates.fetched()], [1, [false, true], 1]);
    });
  }));

  // mobile-remote-access FR-071.
  test("the person is away and updates gwt from the phone's own screens, and the phone comes back", () => walk({ pace: 12, updates: true, phone: true }, async (rig, step) => {
    let phone, version;
    const hears = (kind, which = () => true) => rig.until(`${kind} on the phone`, () => phone.screen.find(row => row.kind === kind && which(row)), 120_000);
    await step("the phone opens the computer's screens", async () => {
      phone = await rig.connectPhone();
      await phone.openScreens();
      await hears("update_settings").catch(() => phone.askScreen({ kind: "get_update_settings" }));
    });
    await step("it looks for the new version and has gwt download it, and no other folder reaches the phone", async () => {
      version = rig.updates.offer();
      phone.askScreen({ kind: "check_for_updates" });
      await hears("update_check_result", row => row.result?.latest === version);
      phone.askScreen({ kind: "apply_update_start" });
      assert.deepEqual(await hears("update_ready"), { kind: "update_ready", version, asset_path: "" });
      assert.equal(rig.updates.fetched(), 1);
      phone.askScreen({ kind: "get_update_restart_impact", request_id: "phone" });
      await hears("update_restart_impact", row => row.request_id === "phone");
      const ofTheUpdate = phone.screen.filter(row => /update/.test(row.kind));
      assert.ok(ofTheUpdate.length);
      // The page knows its own project by its folder, as on the computer.
      const withFolder = ofTheUpdate.map(({ project_root: _own, ...row }) => JSON.stringify(row)).filter(row => row.includes(rig.home));
      assert.deepEqual(withFolder.map(row => row.slice(0, 2_000)), [], "where gwt keeps things stays on the computer");
    });
    await step("a restart that nobody confirmed does not happen", async () => {
      phone.askScreen({ kind: "apply_update_restart_now" });
      const refused = await rig.until("the refusal", () => phone.screen.find(row => row.type === "screen_refused"));
      assert.deepEqual([refused.kind, refused.why], ["apply_update_restart_now", "sure"]);
      await sleep(3_000);
      assert.equal(rig.gwt.code, undefined);
    });
    await step("confirmed, gwt updates, and the phone is back without the computer", async () => {
      await rig.replaced(() => phone.askScreen({ kind: "apply_update_restart_now", sure: true }));
      phone = await rig.phoneAgain();
      await rig.until("the project on the phone", () => phone.now, 60_000);
      await phone.openScreens();
      phone.askScreen({ kind: "get_update_settings" });
      const { status } = await hears("update_settings");
      assert.equal(status.last_apply_result?.to_version ?? status.history?.[0]?.to_version, version);
    });
  }));

  // mobile-remote-access FR-073.
  test("the person is away and adds an account from the phone", () => walk({ pace: 12, phone: true }, async (rig, step) => {
    let phone, login;
    const hears = (kind, which = () => true) => rig.until(`${kind} on the phone`, () => phone.screen.findLast(row => row.kind === kind && which(row)), 60_000);
    const answers = data => phone.askScreen({ kind: "pool_account_login_input", login_id: login.login_id, data });
    const added = row => row.view.accounts.find(account => account.id === login.account_id);
    await step("the sign-in asks on the phone, and nothing opens on the computer", async () => {
      phone = await rig.connectPhone();
      await phone.openScreens();
      phone.askScreen({ kind: "add_pool_account", tool: "claude" });
      login = await hears("pool_account_login_started");
      const said = () => phone.screen.filter(row => row.kind === "pool_account_login_output").map(row => atob(row.data_base64)).join("");
      await rig.until("the link", () => /https:\/\/claude\.com\/cai\/oauth\/authorize\?code=true&state=s{300}\s[^]*Paste code here/.test(said()), 30_000);
    });
    await step("the page of the maker takes the place of gwt's, and the next page goes on", async () => {
      await phone.openScreens();
      answers("");
      const again = await hears("pool_account_login_started", row => row.said_base64);
      assert.equal(again.login_id, login.login_id);
      assert.match(atob(again.said_base64), /Paste code here/);
      answers("one-time\r");
      await hears("pool_account_login_finished", row => row.login_id === login.login_id);
    });
    await step("the account is there for every project, and says where it came from", async () => {
      phone.askScreen({ kind: "get_execution_environments" });
      const account = added(await hears("execution_environments", row => added(row)?.sign_in === "signed_in"));
      assert.ok(account.added_on_phone.phone);
      const heard = JSON.stringify(phone.screen.filter(row => /^(execution_environment|pool_account|provider_usage)/.test(row.kind)));
      assert.ok(!heard.includes(rig.home), "where gwt keeps things stays on the computer");
      assert.ok(!heard.includes("fixture-only"), "and so does the sign-in");
      rig.sendPage({ kind: "get_execution_environments" });
      await rig.until("the computer's page has it", () => { const row = rig.messages.findLast(row => row.kind === "execution_environments"); return row && added(row)?.added_on_phone; });
    });
    await step("it is deleted only once the person said so twice", async () => {
      const ask = { kind: "delete_pool_account", account_id: login.account_id };
      phone.askScreen(ask);
      const refused = await rig.until("the refusal", () => phone.screen.find(row => row.type === "screen_refused"));
      assert.deepEqual([refused.kind, refused.why], ["delete_pool_account", "sure"]);
      phone.askScreen({ ...ask, sure: true });
      await rig.until("it is gone", () => { const row = phone.screen.findLast(row => row.kind === "execution_environments"); return !added(row); }, 60_000);
    });
  }));

  // installer-and-update FR-125. gwt says once that there is a new version.
  test("a new version is known, then automatic updates are switched on, and gwt updates by itself", () => walk({ pace: 12, updates: true }, async (rig, step) => {
    await step("gwt updates by itself, with no page open", () => rig.updateWithNobodyThere(async () => {
      // Time for a download that nobody switched on.
      await sleep(3_000);
      assert.equal(rig.latest("update_ready"), undefined);
      // As the PM saves it, from a process of its own.
      const file = rig.at(".gwt/config.toml"), before = existsSync(file) ? readFileSync(file, "utf8") : "";
      assert.doesNotMatch(before, /^auto_apply_updates *= *true/m);
      writeFileSync(file, `auto_apply_updates = true\n${before.replace(/^auto_apply_updates.*\n/m, "")}`);
    }));
  }));

  // Nobody but this knows what gwt meets on a PC that has used it: records of
  // the version before, and tools that were answered there. Whatever is asked
  // here, by a tool or by gwt, is asked on each of those PCs after the update.
  test("after the update from the version before: a task is done, and nobody is asked", { skip: process.platform !== "linux" && "the records name the folders of a Linux home" }, () => walk({ older: "9.187.0", projects: ["greeter", "clock"], pace: 12, codex: () => "", codexWorks: true }, async (rig, step) => {
    const HOW = "How is this project doing?", [clock, greeter] = Object.keys(rig.pages), OLD = [5, 6, 7];
    const json = file => JSON.parse(readFileSync(rig.at(file), "utf8")), state = `.gwt/projects/${greeter}/project-state`;
    const conversation = async key => (await rig.homeView()).projects.find(project => project.project_key === key).conversation.messages;
    const told = async key => (await conversation(key)).filter(row => row.role === "assistant" && /and I changed nothing\.$/.test(row.text)).length;
    const takes = (words, key) => rig.until("the PM takes it", async () => (await rig.tell(words, key)).ok, 60_000, 1000);
    // A task that was stopped before gwt started stands in no list, so what gwt
    // says of the queue is read.
    const stopped = () => (rig.latest("issue_monitor_status", greeter)?.status.task_stops ?? []).filter(row => row.state === "stopped" && row.by === "person").map(row => row.issue_number);
    // Who was started, and where. The PMs are not told here.
    const started = () => [...new Set([...rig.lines("claude-starts.jsonl"), ...rig.lines("codex-starts.jsonl")].map(row => row.cwd.replace(rig.home, "~")))].filter(cwd => !isPm(cwd));
    await step("the tasks and the conversations of before are there", async () => {
      await rig.until("the tasks that the person stopped", () => stopped().length === OLD.length, 60_000);
      assert.deepEqual(stopped(), OLD);
      assert.ok((await conversation(greeter)).some(row => row.text === "Please make it say goodbye in three ways."));
    });
    await step("both PMs answer", async () => {
      for (const key of [greeter, clock]) {
        const before = await told(key);
        await takes(HOW, key);
        await rig.until("the PM answers", async () => await told(key) > before, 120_000, 1000);
      }
    });
    const pulls = (await rig.github()).pulls.length;
    const task = await step("a new task starts, and its agent asks how to do it", async () => {
      const last = Math.max(...(await rig.github()).issues.map(issue => issue.number));
      await takes(ASKED);
      const question = await rig.until("the agent asks", async () => (await rig.homePage()).decisions.find(row => row.issue > last), 180_000, 1500);
      rig.answer(question); return question.issue;
    });
    await step("it is merged and closed", async () => {
      await rig.until("the pull request is merged", async () => (await rig.github()).pulls.slice(pulls).some(pull => pull.state === "MERGED" || pull.merged), 300_000, 2000);
      await rig.until("the task is closed", async () => (await rig.github()).issues.find(issue => issue.number === task).state === "CLOSED", 180_000, 2000);
    });
    await step("the PC starts gwt again, and both PMs still answer", async () => {
      rig.quit(); await rig.gwt.over; rig.startedAgain = true;
      // From here on only what the new gwt says counts.
      rig.messages.length = 0;
      await rig.start(); for (const name of ["clock", "greeter"]) { const key = await rig.openProject(name); await rig.until("the PM runs", () => rig.latest("pm_status", key)?.is_running, 120_000); }
      for (const key of [greeter, clock]) { const before = await told(key); await takes(HOW, key); await rig.until("the PM answers", async () => await told(key) > before, 120_000, 1000); }
    });
    await step("nobody else was started, and what was stopped stays stopped", async () => {
      assert.deepEqual(started().sort(), ["~/work/greeter/.intake", `~/work/greeter/work/issue-${task}`], "one agent, and the one that reviewed it");
      await rig.until("the tasks that the person stopped", () => stopped().length === OLD.length, 60_000);
      assert.deepEqual(stopped(), OLD);
    });
    await step("beside the person's own answers, only folders that gwt made are trusted", () => {
      const trusted = Object.entries(json(".claude.json").projects).filter(([, row]) => row.hasTrustDialogAccepted).map(([folder]) => folder.replace(rig.home, "~"));
      const codex = [...readFileSync(rig.at(".codex/config.toml"), "utf8").matchAll(/^\[projects\."(.*)"\]$/gm)].map(([, folder]) => folder.replace(rig.home, "~"));
      // The new task may go to either tool, and each hears only of its own folders.
      const person = ["~/work/clock", "~/work/greeter"], room = key => `~/.gwt/projects/${key}/pm/runtime`;
      const beyond = (folders, known) => folders.filter(folder => !known.includes(folder));
      assert.deepEqual(beyond(person, trusted), []);
      assert.deepEqual(beyond(trusted, [...person, room(greeter), "~/work/greeter/greeter.git"]), []);
      assert.deepEqual(beyond(codex, [room(clock), "~/work/greeter/.intake", `~/work/greeter/work/issue-${task}`]), []);
    });
  }));
});
