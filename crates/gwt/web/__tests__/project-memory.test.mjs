import test from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { createProjectMemory } from "../project-memory.js";

const lsof = { id: "a", date: "2026-11-28", title: "Count PTYs with lsof", task: 8241, parts: [
  { name: "Context", text: "Launches failed." }, { name: "Learning", text: "The limit was reached." }, { name: "Future Action", text: "Run lsof first." }] };
const free = { id: "b", date: "", title: "Keep a .bak file", task: null, parts: [{ name: "", text: "Before a change." }] };
const dates = { id: "c", date: "2026-11-01", title: "Dates are numbers", task: null, parts: [{ name: "Learning", text: "Convert them." }] };
const view = (entries, over = {}) => ({ total: entries.length, matched: entries.length, entries, ...over });

function fixture() {
  const { document, window } = parseHTML("<main></main>");
  Object.assign(globalThis, { window, document });
  const sent = [], tasks = [], timers = [];
  let online = true, root = "/project";
  const memory = createProjectMemory({
    send: message => { if (!online) return "unavailable"; sent.push(message); return "sent"; },
    projectRoot: () => root, openTask: number => tasks.push(number),
    setTimer: run => timers.push(run), clearTimer: () => { timers.length = 0; },
  });
  const main = document.querySelector("main");
  const reply = (entries, over = {}) => memory.receive({
    kind: "project_memory", request_id: sent.at(-1).request_id, view: Array.isArray(entries) ? view(entries) : entries,
    forgotten: null, change_error: null, error: null, ...over,
  });
  const press = action => main.querySelector(`[data-action="${action}"]`).click();
  const type = (field, value) => { field.value = value; field.dispatchEvent(new window.Event("input", { bubbles: true })); };
  const rows = () => [...main.querySelectorAll("li")].map(row => row.dataset.role === "memory" ? row.querySelector("b").textContent : row.querySelector("p")?.textContent || "editing");
  const open = entries => { memory.mount(main); memory.check(); reply(entries); };
  return { memory, main, sent, tasks, timers, reply, press, type, rows, open, set online(value) { online = value; }, set root(value) { root = value; } };
}

test("entries show what was learned, where it came from, and the rest on request", () => {
  const page = fixture();
  page.memory.mount(page.main);
  assert.match(page.main.textContent, /Loading…/);
  assert.deepEqual(page.sent, [], "nothing is read before the settings open");
  page.memory.check();
  assert.deepEqual(page.sent, [{ kind: "project_memory", request_id: 1, query: "", limit: 20 }]);
  page.reply([lsof, free]);
  assert.match(page.main.querySelector("h3").textContent, /2 entries/);
  const [first, second] = page.main.querySelectorAll("li");
  assert.equal(first.querySelector("p").textContent, "The limit was reached.");
  assert.equal(first.querySelector("details").open ?? false, false);
  assert.match(first.querySelector("dl").textContent, /When it came upLaunches failed\.Next timeRun lsof first\./);
  assert.equal(first.querySelector("time").textContent, "Nov 28, 2026");
  assert.equal(second.querySelector("details"), null);
  assert.equal(second.querySelector(".gwt-memory__origin"), null);
  assert.equal(page.main.querySelector("[data-role=find-memory]"), null, "a short list needs no search");
  page.memory.check();
  const page2 = `### Cause\n\n- **One** \`two\` ${"word ".repeat(200)}end`;
  page.reply([{ ...free, parts: [{ name: "", text: page2 }] }, lsof]);
  const long = page.main.querySelector("li");
  assert.match(long.querySelector("p").textContent, /^Cause\n\n• One two word .*word…$/s);
  assert.ok(long.querySelector("p").textContent.length <= 481);
  assert.match(long.querySelector("dd").textContent, /word end$/);
  page.press("open-memory-task");
  assert.deepEqual(page.tasks, [8241]);
});

test("an empty memory, a failure and a second try", () => {
  const page = fixture();
  page.open([]);
  assert.match(page.main.textContent, /Nothing yet\./);
  page.memory.check();
  page.reply(null, { view: null, error: "The project memory could not be read: denied" });
  assert.match(page.main.querySelector("[role=alert]").textContent, /denied/);
  page.press("retry-memory");
  page.reply([free]);
  assert.deepEqual(page.rows(), ["Keep a .bak file"]);
});

test("a correction sends every field, keeps the words when refused, and shows the new entry", () => {
  const page = fixture();
  page.open([lsof, free]);
  page.press("edit-memory");
  const [title, ...parts] = page.main.querySelectorAll("form input, form textarea");
  assert.deepEqual([title.value, parts.length], ["Count PTYs with lsof", 3]);
  page.type(parts[1], "Too many PTYs.");
  page.memory.store.read();
  page.main.querySelector("form").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  assert.deepEqual(page.sent.at(-1).change, { action: "edit", id: "a", title: "Count PTYs with lsof",
    parts: ["Launches failed.", "Too many PTYs.", "Run lsof first."] });
  const { length } = page.sent;
  page.press("save-memory");
  assert.equal(page.sent.length, length, "one change at a time");
  // Meanwhile an agent changed the entry: the words stay.
  page.reply([free], { change_error: "This memory was changed meanwhile." });
  assert.match(page.main.querySelector("form [role=alert]").textContent, /meanwhile/);
  assert.equal(page.memory.store.read().edit.parts[1], "Too many PTYs.");
  page.memory.check();
  page.reply([lsof, free]);
  page.main.querySelector("form").dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
  page.reply([{ ...lsof, id: "a2" }, free]);
  assert.equal(page.main.querySelector("form"), null);
  assert.equal(page.memory.store.read().returned, "a2", "the keyboard goes on from the corrected entry");
});

test("a forgotten entry can be put back where it was, also after others went", () => {
  const page = fixture();
  page.open([lsof, free, dates]);
  const forget = (at, id, rest) => {
    page.main.querySelectorAll("[data-action=forget-memory]")[at].click();
    assert.deepEqual(page.sent.at(-1).change, { action: "forget", id });
    page.reply(rest, { forgotten: { text: `## ${id}\n`, before: "next" } });
  };
  forget(1, "b", [lsof, dates]);
  assert.deepEqual(page.rows(), ["Count PTYs with lsof", "Forgotten: Keep a .bak file. Tasks no longer read it.", "Dates are numbers"]);
  forget(0, "a", [dates]);
  assert.deepEqual(page.rows().map(row => row.slice(0, 16)), ["Forgotten: Count", "Forgotten: Keep ", "Dates are number"]);
  forget(0, "c", []);
  assert.equal(page.rows().length, 3, "the way back stays when nothing is left");
  page.main.querySelectorAll("[data-action=restore-memory]")[1].click();
  assert.deepEqual(page.sent.at(-1).change, { action: "restore", text: "## b\n", before: "next" });
  page.reply([free]);
  assert.deepEqual(page.rows().map(row => row.slice(0, 16)), ["Forgotten: Count", "Forgotten: Dates", "Keep a .bak file"]);
  assert.equal(page.memory.store.read().returned, "b");
});

test("a long memory is searched and continued by the server, and late answers are ignored", () => {
  const page = fixture();
  page.open(view([lsof], { total: 243, matched: 243 }));
  assert.match(page.main.textContent, /1 of 243 entries/);
  page.press("more-memory");
  assert.deepEqual([page.sent.at(-1).limit, page.sent.at(-1).query], [70, ""]);
  const late = page.sent.at(-1).request_id;
  const find = page.main.querySelector("[data-role=find-memory]");
  page.type(find, "lso");
  page.type(find, "lsof");
  assert.equal(page.timers.length, 1);
  page.timers[0]();
  assert.deepEqual(page.sent.at(-1), { kind: "project_memory", request_id: late + 1, query: "lsof", limit: 20 });
  page.memory.receive({ request_id: late, view: view([dates]), error: null });
  assert.deepEqual(page.rows(), ["Count PTYs with lsof"]);
  page.reply(view([], { total: 243 }));
  assert.match(page.main.textContent, /Nothing has every word of "lsof"\./);
});

test("a search result shows its entry, a lost change is said, and another project starts anew", () => {
  const page = fixture();
  page.memory.show("Count PTYs");
  page.open([lsof]);
  assert.deepEqual(page.sent, [{ kind: "project_memory", request_id: 1, query: "Count PTYs", limit: 20 }]);
  assert.equal(page.memory.store.read().reveal, 1);
  page.press("forget-memory");
  page.online = false;
  page.memory.connected();
  assert.match(page.main.querySelector("[role=alert]").textContent, /may not have been made/);
  page.press("forget-memory");
  assert.equal(page.sent.filter(message => message.change).length, 1, "a change is never sent twice by itself");
  page.online = true;
  page.memory.connected();
  assert.equal(page.sent.at(-1).change, undefined);
  page.reply([lsof]);
  page.press("forget-memory");
  page.memory.receive({ request_id: 0, view: view([]) });
  page.type(page.main.querySelector("[data-role=find-memory]"), "words");
  page.timers[0]();
  assert.ok(page.sent.at(-1).change, "the words wait for the change");
  page.reply([]);
  assert.deepEqual([page.sent.at(-1).query, page.sent.at(-1).change], ["words", undefined]);
  page.root = "/other";
  page.memory.check();
  assert.deepEqual([page.sent.at(-1).query, page.memory.store.read().view], ["", null]);
});
