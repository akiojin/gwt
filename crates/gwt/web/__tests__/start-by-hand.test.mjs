// "Start by hand": one sheet for every start a person makes (launch-wizard FR-192).
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { createStartByHand } from "../start-by-hand.js";
import { startableTasks } from "../tasks-view.js";

const TASKS = [{ number: 12, title: "Fix the sign-in" }, { number: 15, title: "Sort the list" }];
const CHOICES = { tools: [{ tool: null, name: "gwt picks" }, { tool: "claude", name: "Claude Code" },
  { tool: "codex", name: "Codex", unavailable: "At its limit until 18:00" }, { tool: "muse", name: "Muse Code", note: "gwt's safety hooks do not run in Muse Code." }],
local_branches: ["feature/kept"], remote_branches: ["feature/theirs"], docker: true };
const drawn = () => new Promise(resolve => setImmediate(resolve));

async function sheet({ tasks = TASKS, room = null, choices = CHOICES, open = {} } = {}) {
  const { document, window } = parseHTML("<!doctype html><html><body><button id='opener'>Start by hand</button></body></html>");
  Object.assign(globalThis, { document, window, HTMLElement: window.HTMLElement, HTMLIFrameElement: window.HTMLIFrameElement ?? class {} });
  const harness = { sent: [], acted: [], searches: [], opened: [], project: "/one", room, sendResult: "sent" };
  const start = createStartByHand({ document, send: message => { harness.sent.push(message); return harness.sendResult; },
    sendAction: action => { harness.acted.push(action); return harness.sendResult; },
    waitingTasks: () => [...tasks], room: () => harness.room, requestWorkAdvisory: request => harness.searches.push(request),
    similarWork: { opens: found => Boolean(found.target), open: found => harness.opened.push(found.title) }, currentProject: () => harness.project });
  const props = node => node[Object.keys(node).find(key => key.startsWith("__reactProps"))];
  const find = selector => document.querySelector(`.start-by-hand ${selector}`);
  Object.assign(harness, { start, find, text: () => document.querySelector(".start-by-hand").textContent,
    async open(options) { start.open(options); if (choices) harness.answer(choices); await drawn(); },
    answer: event => start.applyChoices({ request_id: harness.sent.findLast(message => message.kind === "load_start_by_hand").request_id, ...event }),
    async press(name) { const node = find(`[data-start-action="${name}"]`); assert.ok(node, name); if (!node.disabled) node.click(); await drawn(); },
    async target(id) { find(`[data-start-target="${id}"]`).click(); await drawn(); },
    async set(field, value) { props(find(`[data-start-field="${field}"]`)).onChange({ target: { value } }); await drawn(); },
    async wizard(state) { const taken = start.applyWizard(state && { one_go: true, ...state }); await drawn(); return taken; },
    starts: () => harness.sent.filter(message => message.kind === "start_by_hand") });
  if (open) await harness.open(open);
  return harness;
}

test("one press starts the chosen task, and the sheet closes once the work began", async () => {
  const page = await sheet();
  assert.equal(page.find('[data-start-field="task"]').querySelectorAll("option").length, 2);
  assert.match(page.text(), /Codex · At its limit until 18:00/);
  await page.set("tool", "claude");
  await page.set("branch", "feature/theirs");
  await page.set("place", "docker");
  await page.press("start");
  assert.deepEqual(page.starts(), [{ kind: "start_by_hand", target: "task", issue_number: 12, request: "", tool: "claude", branch: "feature/theirs", docker: true }]);
  assert.ok(page.find('[data-start-action="start"]').disabled, "a second press sends nothing");
  assert.equal(await page.wizard({ runtime_resolution_pending: true, runtime_resolution_message: "Looking at the branch" }), true);
  assert.match(page.text(), /Looking at the branch/);
  await page.wizard({ launch_materialization_pending: true, launch_materialization_message: "Preparing the folder" });
  assert.ok(page.find('[data-start-action="cancel"]').disabled);
  await page.wizard(null);
  assert.ok(!page.find("h2"));
});

test("when no tool can start the work, the reasons stand under Tool", async () => {
  const none = "No tool can start this work now.", limit = "Codex is at its usage limit";
  const choices = { ...CHOICES, tools: [{ tool: null, name: "gwt picks", unavailable: none },
    { tool: "claude", name: "Claude Code", unavailable: `Claude Code is at its usage limit until ${new Date(Date.now() + 3 * 864e5).toISOString()}` },
    { tool: "codex", name: "Codex", unavailable: `${limit} until 9999-12-31T23:59:59Z` }] };
  const page = await sheet({ choices });
  const reasons = () => [...document.querySelectorAll(".start-reasons li")].map(line => line.textContent);
  assert.equal(reasons().length, 2);
  assert.match(reasons()[0], /^Claude Code is at its usage limit until \w{3} \d+(?:, \d{4})? at \d\d:\d\d$/);
  assert.equal(reasons()[1], limit, "a time that gwt does not know is left out");
  assert.match(page.text(), /No tool can start this work now\. The reasons are under Tool\./);
  assert.ok(page.find('[data-start-action="start"]').disabled);
  assert.doesNotMatch(page.text(), /Codex · Codex/);
  await page.target("terminal");
  assert.equal(reasons().length, 0, "a terminal needs no tool");
  await page.target("one_off");
  assert.equal(reasons().length, 0, "what to do comes first");
  // Every tool waits for the same thing: it is said once.
  const full = await sheet({ choices: { ...choices, tools: choices.tools.map(tool => ({ ...tool, unavailable: "Too many tasks run." })) } });
  assert.equal(reasons().length, 0);
  assert.doesNotMatch(full.text(), /under Tool/);
});

// docker-devcontainer-ui FR-034.
test("a task whose container failed starts once on this computer, with one press", async () => {
  const page = await sheet({ open: { issue: 30, now: true } });
  assert.deepEqual(page.starts(), [{ kind: "start_by_hand", target: "task", issue_number: 30, request: "", tool: null, branch: null, docker: false }]);
  await page.wizard({ launch_materialization_pending: true, launch_materialization_message: "Preparing the folder" });
  await page.wizard(null);
  assert.ok(!page.find("h2"), "it closes once the work began");
  const full = await sheet({ room: { active: 2, max: 2 }, open: { issue: 30, now: true } });
  assert.equal(full.starts().length, 0);
  assert.match(full.text(), /2 tasks already run/);
});

// issue-monitor-autonomous-mode AC-080.
test("a Start pressed on a lost connection says so and can be pressed again", async () => {
  const page = await sheet();
  page.sendResult = "unavailable";
  await page.press("start");
  assert.match(page.text(), /not connected, so nothing was started/);
  page.sendResult = "sent";
  await page.press("start");
  assert.equal(page.starts().length, 2);
  assert.doesNotMatch(page.text(), /nothing was started/);
});

test("a reason to wait stands beside the button", async () => {
  const none = await sheet({ tasks: [] });
  assert.match(none.text(), /No task is waiting to start\./);
  assert.ok(none.find('[data-start-action="start"]').disabled);
  await none.target("one_off");
  assert.match(none.text(), /Write what the agent should do\./);
  await none.set("request", "Look at the updates");
  assert.ok(!none.find('[data-start-action="start"]').disabled);

  const full = await sheet({ room: { active: 3, max: 3 } });
  assert.match(full.text(), /3 tasks already run, and no more than 3 run at once/);
  assert.ok(full.find('[data-start-action="start"]').disabled);
  await full.target("terminal");
  assert.ok(!full.find('[data-start-action="start"]').disabled, "a terminal takes no place");
  assert.ok(!full.find('[data-start-field="tool"]'));
  await full.press("start");
  assert.deepEqual(full.starts(), [{ kind: "start_by_hand", target: "terminal", issue_number: null, request: "", tool: null, branch: null, docker: false }]);
});

test("the sheet opens on what its button stood beside", async () => {
  const branch = await sheet({ open: { branch: "feature/gone" } });
  assert.equal(branch.find('[data-start-target="one_off"]').getAttribute("aria-pressed"), "true");
  assert.ok([...branch.find('[data-start-field="branch"]').querySelectorAll("option")].some(option => option.value === "feature/gone"));
  await branch.set("request", "Finish it");
  await branch.press("start");
  assert.equal(branch.starts()[0].branch, "feature/gone");

  const task = await sheet({ open: { issue: 99 } });
  await task.press("start");
  assert.equal(task.starts()[0].issue_number, 99);
});

test("a start that is over at once closes the sheet, and one lost with the connection does not", async () => {
  const quick = await sheet();
  await quick.target("terminal");
  await quick.press("start");
  await quick.wizard(null);
  assert.ok(!quick.find("h2"), "only the end of a quick start arrives");
  assert.equal(quick.start.applyOpenError({ title: "Start by hand", message: "x" }), false, "a reason that comes later is still shown");

  const lost = await sheet();
  await lost.target("one_off");
  await lost.set("request", "Tidy the notes");
  await lost.press("start");
  lost.start.connected();
  await lost.wizard(null);
  assert.ok(lost.find("h2"), "whether it began is not known, so the words stay");
  await lost.press("cancel");
  assert.ok(!lost.find("h2"));
});

test("a start that failed says why and can be made again", async () => {
  const page = await sheet();
  await page.press("start");
  assert.equal(page.start.applyOpenError({ title: "Launch Agent", message: "x" }), false);
  assert.equal(page.start.applyOpenError({ title: "Start by hand", message: "Change the layout first." }), true);
  await drawn();
  assert.match(page.find('[role="alert"]').textContent, /Change the layout first\./);
  await page.press("start");
  await page.wizard({ error: "This branch does not say how to run in Docker." });
  assert.match(page.find('[role="alert"]').textContent, /does not say how to run in Docker/);
  await page.press("start");
  assert.equal(page.starts().length, 3);
  await page.wizard({ error: "Again" });
  await page.press("cancel");
  assert.deepEqual(page.acted, [{ kind: "cancel" }], "what gwt still holds is called off");
  assert.ok(!page.find("h2"));
});

test("a start waits for the end of the one called off before it", async () => {
  const page = await sheet();
  await page.press("start");
  await page.wizard({ runtime_resolution_pending: true });
  await page.press("cancel");
  await page.open();
  await page.press("start");
  assert.equal(page.starts().length, 1);
  assert.match(page.text(), /Calling off the start before this one/);
  await page.wizard(null);
  assert.ok(page.find("h2"), "the end of the first is not the end of the second");
  assert.equal(page.starts().length, 2);
  await page.wizard(null);
  assert.ok(!page.find("h2"));
});

test("work that an agent holds is stopped or shown, once", async () => {
  const holder = { fingerprint: "f", holder_window_id: "w", holder_summary: "Codex · work/issue-12", stop_available: true, move_available: false, move_unavailable_reason: "It runs elsewhere." };
  const page = await sheet({ open: null });
  assert.equal(await page.wizard({ holder_decision: holder, linked_issue_number: 12 }), true);
  assert.match(page.text(), /An agent already works on this\./);
  assert.match(page.text(), /It runs elsewhere\./);
  assert.ok(page.find('[data-start-action="show"]').disabled);
  page.sendResult = "unavailable";
  await page.press("replace");
  assert.match(page.text(), /gwt is not connected/);
  page.sendResult = "sent";
  await page.press("replace");
  await page.press("replace");
  assert.deepEqual(page.acted.slice(1), [{ kind: "stop_and_start_successor", fingerprint: "f", window_id: "w" }]);
});

test("similar work can be looked at, and the words come back", async () => {
  const page = await sheet({ open: { branch: "feature/kept" } });
  await page.set("request", "Look at the updates");
  await new Promise(resolve => setTimeout(resolve, 320));
  const place = page.find(".start-similar");
  assert.ok(place, "its place is there before the answer, so Start does not move");
  const [search] = page.searches;
  assert.equal(search.query, "Look at the updates");
  assert.equal(page.start.applyAdvisory({ id: "launch-wizard", request_id: search.request_id }), false);
  page.start.applyAdvisory({ id: search.id, request_id: search.request_id, results: [{ scope: "issues", title: "#3 Updates", target: { issue_number: 3 } }, { scope: "works", title: "Old" }] });
  await drawn();
  assert.equal(page.find(".start-similar").querySelectorAll("button").length, 1);
  page.find(".start-similar button").click();
  await drawn();
  assert.deepEqual(page.opened, ["#3 Updates"]);
  assert.ok(!page.find("h2"));
  await page.open({});
  assert.equal(page.find("textarea").value, "Look at the updates");
  page.project = "/two";
  page.start.escape({ preventDefault() {} });
  await page.open({});
  assert.equal(page.find("textarea"), null);
});

// Earlier work without a title of its own is named by all of its request (FR-197).
test("similar work is named in one short line, whatever its text is", async () => {
  const page = await sheet({ open: { branch: "feature/kept" } });
  await page.set("request", "Look at the updates");
  await new Promise(resolve => setTimeout(resolve, 320));
  const [search] = page.searches, target = { kind: "work" };
  const whole = `## Goal\n\n**Update** \`crates/gwt\`:\n\`\`\`bash\ncargo update\n\`\`\`\n### Steps ${"and one more ".repeat(40)}`;
  page.start.applyAdvisory({ id: search.id, request_id: search.request_id, results: [
    { scope: "works", title: whole, target }, { scope: "issues", title: "#3 Say what `#4` is", target }, { scope: "works", title: `a${"🛒".repeat(150)}`, target }] });
  await drawn();
  const [long, short, pictures] = [...page.find(".start-similar ul").querySelectorAll("li")];
  const name = long.querySelector("b").textContent;
  assert.match(name, /^Goal Update crates\/gwt: cargo update Steps and one more .*…$/);
  assert.ok(name.length <= 121, `${name.length} characters`);
  assert.equal(long.querySelector("button").getAttribute("aria-label"), `Open ${name}`);
  assert.ok(pictures.querySelector("b").textContent.isWellFormed(), "no picture is cut in half");
  assert.equal(short.querySelector("b").textContent, "#3 Say what #4 is", "the number of a task is no heading");
  long.querySelector("button").click();
  await drawn();
  assert.deepEqual(page.opened, [whole], "the work itself is as it was");
});

// "Launch now" on a queued task (issue-window-sole-work-surface FR-023).
test("the queue's own work starts from the same sheet, where the queue would run it and without a free place", async () => {
  const docker = { ...CHOICES, docker_first: true }, full = { active: 1, max: 1 };
  const page = await sheet({ room: full, open: { issue: 15, fromQueue: true }, choices: docker });
  const place = () => page.find('[data-start-field="place"]'), chosen = () => (place()[Object.keys(place()).find(key => key.startsWith("__reactProps"))].value);
  assert.equal(chosen(), "docker");
  assert.ok(!page.find('[data-start-action="start"]').disabled, "it does not wait for its turn");
  await page.press("start");
  assert.deepEqual(page.starts(), [{ kind: "start_by_hand", target: "task", issue_number: 15, request: "", tool: null, branch: null, docker: true, from_queue: true }]);

  // Pressed before gwt said where the work runs, it waits for that.
  const early = await sheet({ choices: null, open: { issue: 15, fromQueue: true } });
  await early.press("start");
  assert.match(early.text(), /Looking up where this task runs/);
  assert.deepEqual(early.starts(), []);
  early.answer(docker);
  await drawn();
  assert.deepEqual(early.starts().map(start => start.docker), [true]);
  const failed = await sheet({ choices: null, open: { issue: 15, fromQueue: true } });
  await failed.press("start");
  failed.answer({ error: "gwt is busy" });
  await drawn();
  assert.deepEqual(failed.starts(), []);
  assert.match(failed.text(), /gwt is busy.*gwt does not know yet where this task runs/);
  assert.ok(!failed.find('[data-start-action="cancel"]').disabled);
  // Without any tool set up, gwt says so itself once it is asked to start.
  const bare = await sheet({ choices: { tools: [] }, open: { issue: 15, fromQueue: true } });
  await bare.press("start");
  assert.equal(bare.starts().length, 1);

  // Another task is a start by hand like any other.
  const other = await sheet({ room: full, open: { issue: 15, fromQueue: true }, choices: docker });
  const asked = () => other.sent.filter(message => message.kind === "load_start_by_hand").map(message => [message.issue_number, message.from_queue === true]);
  await other.target("one_off");
  await other.target("task");
  await other.set("task", "12");
  assert.deepEqual(asked(), [[15, true], [15, false], [15, true], [12, false]], "which tools wait for a free place is read for what is started");
  assert.match(other.text(), /One task already runs/);
  const free = await sheet({ open: { issue: 15, fromQueue: true }, choices: docker });
  await free.set("task", "12");
  await free.press("start");
  assert.equal("from_queue" in free.starts()[0], false);

  // The place a person chose stays when the choices are read again.
  const moved = await sheet({ open: { issue: 15, fromQueue: true }, choices: docker });
  await moved.set("place", "host");
  assert.match(moved.text(), /Only this start runs on this computer/);
  moved.start.connected();
  moved.answer(docker);
  await drawn();
  await moved.press("start");
  assert.equal(moved.starts()[0].docker, false);
});

test("a wizard of another kind is left to its own screen, and an old answer changes nothing", async () => {
  const page = await sheet({ choices: null });
  assert.equal(page.start.applyWizard({ title: "Launch Agent" }), false);
  page.start.applyChoices({ request_id: -1, tools: [], docker: true });
  await drawn();
  assert.match(page.text(), /Reading the branches…/);
  page.start.connected();
  assert.equal(page.sent.filter(message => message.kind === "load_start_by_hand").length, 2, "it is asked again after a lost connection");
});

test("the waiting tasks stand in the order they would start", () => {
  const task = (number, group, position) => ({ number, title: `T${number}`, group, position });
  assert.deepEqual(startableTasks([task(1, "backlog"), task(2, "queued", 2), task(3, "active"), task(4, "queued", 1)]).map(item => item.number), [4, 2, 1]);
});
