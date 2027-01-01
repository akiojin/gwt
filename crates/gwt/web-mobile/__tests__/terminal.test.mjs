import { after, test } from "node:test";
import assert from "node:assert/strict";
import { mkdtemp, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { parseHTML } from "linkedom";
import { build } from "../build.mjs";

// The terminal's own library comes with the built page. This one only keeps
// what is written into it.
const built = await mkdtemp(path.join(tmpdir(), "gwt-mobile-terminal-"));
after(() => rm(built, { recursive: true }));
await build(built);
// The folder is named by its content.
const target = path.join(built, (await readdir(built)).find(name => /^[0-9a-f]{12}$/.test(name)));
await writeFile(path.join(target, "package.json"), '{"type":"module"}');
await writeFile(
  path.join(target, "vendor/xterm.mjs"),
  `export class Terminal {
    constructor(options) { Object.assign(this, { options, cols: options.cols, rows: options.rows, text: "", sizes: [] }); }
    open() {}
    write(bytes, done) { this.text += Buffer.from(bytes).toString(); done?.(); }
    resize(cols, rows) { Object.assign(this, { cols, rows }); this.sizes.push([cols, rows, this.text]); }
    dispose() { this.disposed = true; }
    textarea = globalThis.document.createElement("textarea");
    asked = [];
    parser = {
      registerCsiHandler: ({ prefix = "", intermediates = "", final }, take) => this.asked.push([prefix + intermediates + final, take([])]),
      registerDcsHandler: ({ intermediates, final }, take) => this.asked.push(["DCS " + intermediates + final, take([])]),
      registerOscHandler: (code, take) => this.asked.push(["OSC " + code, take("?"), take("rgb:00/00/00")]),
    };
    onData(typed) { this.typed = typed; }
    attachCustomKeyEventHandler(press) { this.press = press; }
    selection = "";
    hasSelection() { return Boolean(this.selection); }
    getSelection() { return this.selection; }
    clearSelection() { this.selection = ""; }
    buffer = { active: { baseY: 0, viewportY: 0 } };
    onSelectionChange(done) { this.selected = done; }
    onScroll(done) { this.scrolled = done; }
    scrollLines(lines) { const active = this.buffer.active; active.viewportY = Math.max(0, Math.min(active.baseY, active.viewportY + lines)); }
    modes = { mouseTrackingMode: "none" };
    focus() { this.focused = true; }
  }`,
);
globalThis.requestAnimationFrame = () => 0;
globalThis.cancelAnimationFrame = () => {};
// What the page listens to from its start.
const page = {};
globalThis.addEventListener = (kind, take) => (page[kind] = take);
const { TerminalScreen } = await import(pathToFileURL(path.join(target, "terminal.js")));
globalThis.addEventListener = () => {};
const { keptWords } = await import("../project.js");

const base64 = text => Buffer.from(text).toString("base64");
const snapshot = (id, text) => ({ kind: "terminal_snapshot", id, data_base64: base64(text) });
const grid = (id, cols, rows) => ({ type: "pane_grid", id, cols, rows });
const output = (id, text) => ({ kind: "terminal_output", id, data_base64: base64(text) });
/// The project as the PC sends it. The last window is the one in front.
const project = (...ids) => ({
  kind: "workspace_state",
  workspace: {
    tabs: [{ title: "Shop", workspace: { windows: ids.map((id, z_index) => ({ id, title: `Window ${id}`, preset: "agent", z_index })) } }],
  },
});

function open(kept = keptWords(), atDesk = false) {
  const { document } = parseHTML("<!doctype html><html><body></body></html>");
  globalThis.document = document;
  globalThis.addEventListener = globalThis.removeEventListener = () => {};
  globalThis.getComputedStyle = () => ({ getPropertyValue: () => "" });
  globalThis.Option = function (text, value, _default, selected) {
    const option = Object.assign(document.createElement("option"), { value, selected });
    option.textContent = text;
    return option;
  };
  const element = (name, properties = {}, ...children) => {
    const node = document.createElement(name);
    // linkedom's select cannot be set.
    if (name === "select") Object.defineProperty(node, "value", { value: "", writable: true });
    Object.assign(node, properties);
    node.append(...children);
    return node;
  };
  const sent = [], sizes = [];
  const connection = { resyncs: 0, resync: () => connection.resyncs++, input: (...typed) => sent.push(typed),
    size: (id, { cols, rows }) => sizes.push([id, cols, rows]) };
  const screen = new TerminalScreen(document.body, connection, element, kept, atDesk);
  // What a phone measures: how many columns and rows its screen has room for.
  let room = [45, 30];
  Object.defineProperty(screen.view, "offsetWidth", { value: 45, configurable: true });
  screen.measure = () => room && { cols: room[0], rows: room[1] };
  const turn = async (...size) => {
    room = size;
    Object.defineProperty(screen.view, "offsetWidth", { value: size[0], configurable: true });
    screen.resize();
    await new Promise(resolve => setTimeout(resolve, 250));
  };
  const write = text => {
    screen.line.value = text;
    screen.line.oninput?.();
  };
  const send = () => document.querySelector("form").onsubmit({ preventDefault() {} });
  const names = () => [...screen.choose.querySelectorAll("option")].map(option => option.value);
  return { screen, connection, sent, sizes, turn, write, send, names };
}

test("a long history is not asked for again, only output without end is", () => {
  const { screen, connection } = open();
  screen.receive(project("a"));
  screen.receive(snapshot("a", "h".repeat(600 * 1024)));
  screen.receive(output("a", "one"));
  screen.receive(output("a", "two"));
  assert.equal(connection.resyncs, 0, "the history itself does not count");
  assert.ok(screen.terminal.text.endsWith("onetwo"));
  for (let part = 0; part < 6; part++) screen.receive(output("a", "o".repeat(100 * 1024)));
  assert.equal(connection.resyncs, 1);
});

test("a new list of terminals keeps the ones that stay, their screens and their words", () => {
  const { screen, sent, write, send, names } = open();
  screen.receive(project("a", "b"));
  screen.receive(snapshot("a", "history of a"));
  screen.receive(snapshot("b", "history of b"));
  screen.show("a");
  write("half a line");
  const shown = screen.terminal;
  screen.receive(project("a", "b", "c"));
  assert.deepEqual(names(), ["a", "b", "c"]);
  screen.receive(project("a", "c"));
  assert.deepEqual(names(), ["a", "c"]);
  assert.equal(screen.shown, "a");
  assert.equal(screen.choose.querySelector("option[selected]").value, "a");
  assert.equal(screen.terminal, shown, "the screen is not drawn anew");
  assert.equal(shown.disposed, undefined);
  assert.equal(screen.line.value, "half a line");
  screen.receive(output("c", "new"));
  screen.show("c");
  assert.equal(screen.terminal.text, "new");
  screen.show("a");
  assert.equal(screen.terminal.text, "history of a");
  assert.equal(screen.line.value, "half a line");

  // The words were for the terminal that closes, not for the next one, and
  // they stay with it until the person is done with them.
  screen.receive(project("c"));
  assert.equal(screen.shown, "a");
  assert.deepEqual([...screen.choose.querySelectorAll("option")].map(node => node.textContent), ["Window c", "Window a (ended)"]);
  write("");
  screen.receive(project("c"));
  assert.equal(screen.problem.textContent, "Window a has ended.");
  assert.equal(screen.shown, "c");
  assert.equal(screen.line.value, "");
  write("ls");
  send();
  assert.deepEqual(sent, [], "not at once: the press may have been for the last one");
  screen.cameAt -= 1_000;
  send();
  assert.deepEqual(sent, [["c", "ls\r"]]);
  assert.equal(screen.line.value, "");
  screen.receive(project());
  assert.match(screen.view.textContent, /No terminal is open/);
  screen.receive(project("d"));
  assert.equal(screen.shown, "d");
});

test("a line half-written for a terminal outlives a lost connection", () => {
  const kept = keptWords();
  const first = open(kept);
  first.screen.receive(project("a", "b"));
  first.screen.show("a");
  first.write("git comm");
  first.screen.dispose();
  const { screen, write, send } = open(kept);
  assert.equal(screen.line.readOnly, true, "nothing is typed for no terminal");
  screen.receive(project("a", "b"));
  assert.equal(screen.shown, "a");
  assert.equal(screen.line.value, "git comm");
  assert.equal(screen.line.readOnly, false);
  write("git commit");
  send();
  screen.dispose();
  const last = open(kept);
  last.screen.receive(project("a", "b"));
  assert.equal(last.screen.line.value, "", "what was sent does not come back");
});

test("the terminal in use here gets this screen's size, once, and gives it up to the computer", async () => {
  const kept = keptWords();
  const { screen, sizes, sent, turn, write, send } = open(kept);
  screen.receive(project("a", "b"));
  screen.receive(grid("b", 120, 40));
  screen.receive(snapshot("b", "wide"));
  await turn(45, 30);
  assert.deepEqual(sizes, [], "a phone that only looks changes nothing");

  screen.use();
  screen.use();
  assert.deepEqual(sizes, [["b", 45, 30]]);
  screen.receive(output("b", " text"));
  screen.receive(grid("b", 45, 30));
  assert.deepEqual(screen.terminal.sizes, [[45, 30, "wide text"]], "what was made for the old size is drawn first");
  assert.equal(screen.terminal.options.fontSize, 11);

  // A computer that is back and sends no screen of it leaves nothing old.
  screen.forget(new Set(["b"]));
  assert.match(screen.terminal.text, /wide/);

  // The keyboard takes lines away while a line is typed, also from a press
  // while it is open; a turn is another width.
  screen.uncovered = look => look();
  await turn(45, 12);
  screen.use();
  assert.equal(sizes.length, 1);
  screen.uncovered = null;
  await turn(90, 14);
  assert.deepEqual(sizes.at(-1), ["b", 90, 14]);
  screen.receive(grid("b", 90, 14));

  screen.receive(grid("b", 120, 40));
  await turn(45, 30);
  assert.equal(sizes.length, 2, "the computer uses it now");
  assert.equal(screen.terminal.cols, 120);
  screen.uncovered = look => look();
  await turn(45, 12);
  write("ls");
  send();
  assert.deepEqual(sizes.at(-1), ["b", 45, 30], "typing here takes it back, with all its lines");
  screen.uncovered = null;
  await turn(45, 30);
  assert.equal(sizes.length, 3);
  assert.deepEqual(sent, [["b", "ls\r"]]);

  // Another terminal is seen as it was drawn, and gets the size as well.
  screen.receive(grid("a", 100, 30));
  screen.receive(snapshot("a", "old"));
  screen.receive(grid("a", 80, 24));
  screen.show("a");
  assert.deepEqual([screen.terminal.text, screen.terminal.sizes.at(-1)], ["old", [80, 24, "old"]]);
  screen.use();
  assert.deepEqual(sizes.at(-1), ["a", 45, 30]);
  screen.receive(grid("a", 45, 30));
  screen.away = true;
  screen.use();
  await turn(90, 14);
  assert.deepEqual(sizes.at(-1), ["a", 45, 30], "nothing is sent to a computer that is away");
  screen.dispose();

  // New screens after a longer loss go on as it was left, and wait for the
  // size the terminal has now.
  const back = open(kept);
  back.screen.receive(project("a", "b"));
  await back.turn(90, 14);
  assert.deepEqual(back.sizes, []);
  back.screen.receive(grid("a", 45, 30));
  await back.turn(90, 14);
  assert.deepEqual(back.sizes, [["a", 90, 14]]);
  back.screen.receive(grid("a", 90, 14));
  back.screen.dispose();

  // It was used on the computer meanwhile.
  const later = open(kept);
  later.screen.receive(project("a", "b"));
  later.screen.receive(grid("a", 120, 32));
  await later.turn(45, 30);
  assert.deepEqual(later.sizes, [], "it is not taken back");
  later.screen.dispose();
});

// mobile-remote-access FR-034, AC-050
test("a window without a screen gives its place to a terminal that has one, or says why", t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const words = ({ screen }) => screen.view.querySelector(".blank")?.textContent;
  const late = () => t.mock.timers.tick(2_000);
  const one = open();
  one.screen.receive(project());
  assert.match(words(one), /No terminal is open in this project.*Open one in gwt/);

  // Only the PM's window is there, and the PM does not run.
  one.screen.receive(project("pm"));
  assert.equal(words(one), undefined, "it may still come");
  one.screen.receive(snapshot("pm", "\x1b[?25h\x1b[m\x1b[H\x1b[J"));
  late();
  assert.match(words(one), /Window pm has nothing to show/);

  // The person opens a terminal on the computer.
  one.screen.receive(project("new", "pm"));
  one.screen.receive(snapshot("new", "$ "));
  late();
  assert.equal(one.screen.shown, "new");
  assert.equal(one.screen.terminal.text, "$ ");
  assert.equal(words(one), undefined);

  // What they choose themselves stays, and shows once it runs.
  one.screen.pick("pm");
  one.screen.receive(output("new", "more"));
  late();
  assert.equal(one.screen.shown, "pm");
  assert.match(words(one), /Window pm has nothing to show/);
  one.screen.receive(output("pm", "Hello"));
  assert.equal(words(one), undefined);
  one.screen.dispose();
});

/// An empty window in front of a terminal that has something to show.
function emptyInFront(t, kept) {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const one = open(kept);
  one.screen.receive(project("agent", "pm"));
  one.screen.receive(snapshot("pm", "\x1b[H\x1b[J"));
  one.screen.receive(snapshot("agent", "hello"));
  return one;
}

// What is typed is meant for the terminal on the screen, never for one that
// came to its place by itself (FR-034, AC-050).
for (const [what, act, sent] of [
  ["a key", one => one.screen.type("l"), [["pm", "l"], ["pm", "\r"]]],
  ["unsent words", one => one.write("rm notes"), [["pm", "\r"]]],
  ["a tap", one => one.screen.view.onclick(), [["pm", "\r"]]],
  ["the open keyboard", one => one.screen.line.onfocus(), [["pm", "\r"]]],
]) {
  test(`${what} keeps the terminal it was meant for`, t => {
    const one = emptyInFront(t);
    act(one);
    t.mock.timers.tick(2_000);
    assert.equal(one.screen.shown, "pm");
    one.screen.type("\r");
    assert.deepEqual(one.sent, sent);
    one.screen.dispose();
  });
}

test("a terminal that came by itself takes nothing at once", t => {
  const one = emptyInFront(t);
  t.mock.timers.tick(2_000);
  assert.equal(one.screen.shown, "agent");
  one.screen.type("\r");
  one.screen.view.onclick();
  one.write("ls");
  one.send();
  assert.deepEqual(one.sent, []);
  assert.equal(one.screen.line.value, "ls", "the words stay");
  one.screen.cameAt -= 1_000;
  one.send();
  assert.deepEqual(one.sent, [["agent", "ls\r"]]);

  // Also in the place of one that closed.
  one.screen.receive(project("pm"));
  one.screen.type("\r");
  assert.equal(one.sent.length, 1);
  one.screen.dispose();
});

test("a terminal that goes on writing does not put off the look at an empty one", t => {
  const one = emptyInFront(t);
  for (let each = 0; each < 7; each++) {
    t.mock.timers.tick(300);
    one.screen.receive(output("agent", "x"));
  }
  assert.equal(one.screen.shown, "agent");
  one.screen.dispose();
});

test("the terminal chosen on an earlier visit is waited for", t => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  const kept = keptWords();
  const before = open(kept);
  before.screen.receive(project("agent", "mine"));
  before.screen.pick("mine");
  before.screen.dispose();
  const now = open(kept);
  now.screen.receive(project("mine", "agent"));
  now.screen.receive(snapshot("agent", "hello"));
  t.mock.timers.tick(2_000);
  assert.equal(now.screen.shown, "mine");
  now.screen.receive(snapshot("mine", "late"));
  assert.equal(now.screen.terminal.text, "late");
  now.screen.dispose();
});

test("a terminal nobody chose here keeps its size", async () => {
  const { screen, sizes, turn } = open();
  screen.receive(project("a", "b"));
  screen.receive(grid("b", 120, 40));
  screen.receive(grid("a", 100, 30));
  screen.use();
  screen.receive(grid("b", 45, 30));
  screen.receive(project("a"));
  await turn(45, 30);
  assert.equal(screen.shown, "a", "it took the place of a closed one");
  assert.deepEqual(sizes, [["b", 45, 30]]);
  screen.dispose();
});

test("a computer that cannot size a terminal leaves it as it is", async () => {
  const { screen, sizes, turn } = open();
  screen.receive(project("a"));
  screen.receive(grid("a", 120, 40));
  screen.receive(snapshot("a", "wide"));
  screen.use();
  screen.use();
  await turn(45, 30);
  assert.equal(sizes.length, 1, "it is asked once");
  assert.equal(screen.terminal.cols, 120);
  screen.dispose();
});

// mobile-remote-access FR-044, AC-044
test("at a computer the person types into the terminal itself", () => {
  const { screen, connection, sent } = open(keptWords(), true);
  screen.receive(project("a"));
  screen.receive(snapshot("a", "$ "));
  const { terminal } = screen;
  assert.equal(terminal.options.disableStdin, false);
  assert.equal(document.querySelector("footer").hidden, true, "a line to type in is for a phone");
  terminal.typed("ls\r");
  terminal.typed("\x1b[I");
  assert.deepEqual(sent, [["a", "ls\r"]], "whether this window is in front is not the program's matter");
  // gwt on the computer answers what a program asks its terminal.
  assert.deepEqual(terminal.asked.map(([ask]) => ask), ["c", ">c", "n", "?n", "t", "$p", "?$p", "DCS $q", "OSC 4", "OSC 10", "OSC 11", "OSC 12"]);
  assert.ok(terminal.asked.every(([, taken, setting]) => taken === true && !setting));
  screen.away = true;
  terminal.typed("rm");
  assert.equal(sent.length, 1, "nothing typed while the computer is away arrives later");
  screen.away = false;
  screen.follows(connection);
  assert.equal(open().screen.atDesk, false);
});

test("the copy keys are those of the computer the person sits at", async t => {
  const before = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  t.after(() => Object.defineProperty(globalThis, "navigator", before));
  const press = async (platform, keys, selection = "", refuse = false) => {
    const copied = [];
    const writeText = async text => (refuse ? Promise.reject(new Error("refused")) : copied.push(text));
    Object.defineProperty(globalThis, "navigator", { configurable: true, value: { platform, clipboard: { writeText } } });
    const { screen } = open(keptWords(), true);
    screen.receive(project("a"));
    const { terminal } = screen;
    terminal.selection = selection;
    const event = { type: "keydown", key: keys.at(-1), ctrlKey: keys.includes("Ctrl"), metaKey: keys.includes("Cmd"), shiftKey: keys.includes("Shift"), altKey: false, preventDefault() {} };
    // What the terminal does not get, the program does not get either.
    const toProgram = terminal.press(event);
    await new Promise(resolve => setTimeout(resolve));
    return { toProgram, copied, selection: terminal.selection };
  };
  const windows = "Win32", mac = "MacIntel", linux = "Linux x86_64";
  assert.deepEqual(await press(windows, ["Ctrl", "c"], "text"), { toProgram: false, copied: ["text"], selection: "" });
  assert.deepEqual(await press(windows, ["Ctrl", "c"]), { toProgram: true, copied: [], selection: "" }, "it stops the program");
  assert.deepEqual(await press(windows, ["Ctrl", "c"], "text", true), { toProgram: false, copied: [], selection: "text" }, "the next try copies too");
  assert.deepEqual(await press(mac, ["Ctrl", "c"], "text"), { toProgram: true, copied: [], selection: "text" }, "it stops the program on a Mac");
  assert.deepEqual((await press(mac, ["Cmd", "c"], "text")).copied, [], "the browser itself copies");
  assert.equal((await press(linux, ["Ctrl", "c"], "text")).toProgram, true);
  assert.deepEqual((await press(linux, ["Ctrl", "Shift", "C"], "text")).copied, ["text"]);
  for (const platform of [windows, linux]) assert.equal((await press(platform, ["Ctrl", "v"])).toProgram, false, "the browser pastes from here");
  assert.equal((await press(mac, ["Ctrl", "v"])).toProgram, true);
});

// The computer sends a terminal's whole screen again whenever much was written.
test("a new screen waits while the person converts, selects or reads back", async () => {
  const later = () => new Promise(resolve => setTimeout(resolve, 5));
  const uses = {
    convert: [
      ({ textarea }) => textarea.dispatchEvent(new document.defaultView.Event("compositionstart")),
      ({ textarea }) => textarea.dispatchEvent(new document.defaultView.Event("compositionend")),
    ],
    select: [terminal => (terminal.selection = "text"), terminal => (terminal.clearSelection(), terminal.selected())],
    "read back": [
      terminal => (terminal.buffer.active = { baseY: 90, viewportY: 20 }),
      terminal => ((terminal.buffer.active.viewportY = 90), terminal.scrolled()),
    ],
  };
  for (const [name, [begin, end]] of Object.entries(uses)) {
    const { screen, connection } = open(keptWords(), true);
    screen.receive(project("a", "b"));
    screen.show("a");
    screen.receive(snapshot("a", "one"));
    const { terminal } = screen;
    begin(terminal);
    screen.receive(snapshot("a", "one two"));
    screen.receive(output("a", " three"));
    assert.equal(screen.terminal, terminal, `${name}: the terminal stays`);
    assert.ok(terminal.text.endsWith(" three"), "and goes on");
    end(terminal);
    await later();
    assert.notEqual(screen.terminal, terminal, `${name}: done`);
    assert.equal(screen.terminal.text, "one two three");
    const drawn = screen.terminal;
    end(drawn);
    await later();
    assert.equal(screen.terminal, drawn, "it is drawn once");

    // What was there before the connection was lost may be old.
    begin(screen.terminal);
    screen.follows(connection);
    screen.receive(snapshot("a", "after"));
    assert.equal(screen.terminal.text, "after", `${name}: a new connection does not wait`);

    begin(screen.terminal);
    screen.receive(snapshot("a", "latest"));
    screen.show("b");
    screen.show("a");
    assert.equal(screen.terminal.text, "latest", `${name}: another terminal ends it`);

    // Too much was written meanwhile: the screen that waited is dropped, and
    // the terminal stays full until the next one comes.
    const full = screen.terminal;
    begin(full);
    screen.receive(snapshot("a", "waits"));
    screen.receive(output("a", "o".repeat(600 * 1024)));
    end(full);
    await later();
    assert.equal(screen.terminal, full, `${name}: nothing to draw yet`);
    screen.receive(snapshot("a", "next"));
    assert.equal(screen.terminal.text, "next");
  }
});

test("a line sent or put away in the middle of a conversion ends it first, whole", () => {
  const { screen, sent, write, send } = open();
  screen.receive(project("a", "b"));
  screen.receive(snapshot("a", "ready"));
  screen.receive(snapshot("b", "ready"));
  screen.show("a");
  const { line } = screen, ended = [];
  line.select = line.blur = () => {};
  Object.defineProperty(document, "activeElement", { get: () => line });
  document.execCommand = (command, _ui, text) => {
    if (command === "insertText") ended.push([line.value, text]);
    return true;
  };
  for (const leave of [send, () => screen.show("b")]) {
    write("日本語");
    page.compositionstart({ target: line });
    leave();
    // The field still held it all.
    assert.deepEqual(ended.pop(), ["日本語", "日本語"]);
    assert.equal(line.value, "");
  }
  assert.deepEqual(sent, [["a", "日本語\r"]]);
  screen.show("a");
  assert.equal(line.value, "日本語", "what was not sent is kept");
  assert.equal(ended.length, 0);
});

// mobile-remote-access FR-061, AC-065
test("only terminals that run can be chosen, each by one short line, the PM's first", () => {
  const { screen } = open();
  const list = project("task", "old", "older", "pm", "done", "long");
  const named = { pm: ["Start Work", "running"], old: ["pm/resident", "stopped"], older: ["pm/resident", "error"], task: ["Rename it", "waiting", 42],
    done: ["Write it", "stopped", 43], long: ["#4777 端末の一覧に、前に終わった物が全部出てしまう", "running", 4777] };
  for (const pane of list.workspace.tabs[0].workspace.windows) [pane.purpose_title, pane.status, pane.linked_issue_number] = named[pane.id];
  screen.pmOf = () => ({ now: "pm", earlier: ["old", "older"] });
  screen.receive(list);
  assert.deepEqual([...screen.choose.children].map(node => node.textContent), ["PM", "#42 Rename it", "#4777 端末の一覧に、前に終わった物…"]);
  assert.equal(screen.shown, "pm", "it starts at the PM's");
  assert.equal(screen.choose.hidden, false);
  // One of the Tasks screen that ended meanwhile.
  screen.pick("done");
  assert.equal(screen.shown, "pm");
  assert.match(screen.problem.textContent, /That terminal does not run now/);
  screen.receive({ ...list, workspace: { tabs: [{ workspace: { windows: list.workspace.tabs[0].workspace.windows.filter(({ id }) => id === "pm" || id === "old") } }] } });
  assert.equal(screen.choose.hidden, true, "nothing to choose");
});

test("the PM's terminal takes the place of one that ended, and says so", () => {
  const { screen } = open();
  const list = (...ended) => {
    const all = project("pm", "task");
    for (const pane of all.workspace.tabs[0].workspace.windows) pane.status = ended.includes(pane.id) ? "stopped" : "running";
    return all;
  };
  screen.receive(list());
  assert.equal(screen.shown, "task", "the PM is not known yet");
  screen.pmOf = () => ({ now: "pm", earlier: [] });
  screen.rename();
  assert.deepEqual([screen.shown, screen.problem.hidden], ["pm", true]);
  screen.pick("task");
  screen.receive(list());
  assert.equal(screen.shown, "task", "the person chose it");
  screen.receive(list("task"));
  assert.deepEqual([screen.shown, screen.problem.textContent], ["pm", "Window task has ended. This is the PM's terminal."]);
  // Another PM took over: that is still the PM.
  screen.problem.hidden = true;
  screen.pmOf = () => ({ now: "task", earlier: ["pm"] });
  screen.receive(list("pm"));
  assert.deepEqual([screen.shown, screen.problem.hidden], ["task", true]);
});

/// The PM's terminal and one of a task, each with how it is.
const both = (pm, task) => {
  const all = project("task", "pm");
  const status = { pm, task };
  all.workspace.tabs[0].workspace.windows = all.workspace.tabs[0].workspace.windows.filter(({ id }) => status[id]);
  for (const pane of all.workspace.tabs[0].workspace.windows) pane.status = status[pane.id];
  return all;
};

test("when the PM's terminal ends, nothing meant for the PM goes to an agent", () => {
  const { screen, sent, write, send } = open();
  screen.pmOf = () => ({ now: "pm", earlier: [] });
  screen.receive(both("running", "running"));
  screen.pick("pm");
  screen.receive(both(null, "running"));
  screen.receive(both(null, "waiting"));
  assert.equal(screen.shown, null);
  assert.match(screen.view.textContent, /The PM's terminal has ended/);
  assert.equal(screen.choose.hidden, false, "the person can choose the other one");
  assert.equal(screen.line.readOnly, true);
  write("hello PM");
  screen.cameAt -= 1_000;
  send();
  screen.type("y");
  assert.deepEqual(sent, []);
  screen.receive(both("running", "running"));
  assert.equal(screen.shown, "pm", "it comes back");
  // The next one is told before its window is in the list.
  screen.pmOf = () => ({ now: "next", earlier: ["pm"] });
  screen.receive(both("running", "running"));
  assert.equal(screen.shown, "pm", "nothing took its place yet");
});

test("a PM that is known to be gone before the list says so is still the PM", () => {
  const { screen, sent, send, write } = open();
  let now = "pm";
  screen.pmOf = () => ({ now, earlier: [] });
  screen.receive(both("running", "running"));
  now = null;
  screen.rename();
  screen.receive(both(null, "running"));
  screen.receive(both(null, "waiting"));
  assert.equal(screen.shown, null);
  assert.equal(screen.choose.value, "", "the other one can still be chosen");
  write("deploy it");
  send();
  assert.deepEqual(sent, []);
  assert.equal(screen.isAwaited("task"), true);
  assert.equal(screen.isAwaited("pm"), false);
});

for (const atDesk of [false, true]) {
  test(`keys wait after the terminal in view ended and another came${atDesk ? ", also at a computer" : ""}`, () => {
    const { screen, sent } = open(keptWords(), atDesk);
    screen.pmOf = () => ({ now: "pm", earlier: [] });
    screen.receive(both("running", "running"));
    screen.pick("task");
    screen.receive(both("running", null));
    screen.cameAt -= 1_000;
    screen.type("y");
    assert.deepEqual([screen.shown, sent], ["pm", []]);
    assert.match(screen.problem.textContent, /^PM is shown now/);
    assert.equal(Boolean(screen.problem.closest("[hidden]")), false, "it can be read");
    screen.view.onclick();
    screen.type("y");
    assert.deepEqual(sent, [["pm", "y"]]);
  });
}

test("words for a terminal that ended while another computer was in front are still there", () => {
  const kept = keptWords();
  const before = open(kept);
  before.screen.receive(both("running", "running"));
  before.screen.pick("task");
  before.write("long draft");
  before.screen.dispose();
  const { screen, write } = open(kept);
  screen.pmOf = () => ({ now: "pm", earlier: [] });
  screen.receive(both("running", null));
  assert.deepEqual([...screen.choose.querySelectorAll("option")].map(node => node.textContent), ["PM", "Window task (ended)"]);
  screen.pick("task");
  assert.equal(screen.line.value, "long draft");
  write("");
  assert.deepEqual([...screen.choose.querySelectorAll("option")].map(node => node.textContent), ["PM"]);
});

test("a terminal that is asked for before it is in the list opens once it is", () => {
  const { screen } = open();
  const shown = [];
  screen.onShow = () => shown.push(screen.shown);
  screen.pmOf = () => ({ now: "pm", earlier: [] });
  screen.receive(both("running", null));
  assert.equal(screen.pick("task"), false, "nothing is sized for it");
  screen.receive(both("running", "running"));
  assert.equal(screen.shown, "task");
  assert.deepEqual(shown, ["pm", "task"], "the computer is told of each");
});

test("a phone draws the signs of a terminal as text, also one that comes in two parts", () => {
  const { screen } = open();
  screen.receive(project("a"));
  const bytes = Buffer.from("⏺ ✔ #1 ● 日本");
  screen.receive({ ...snapshot("a", ""), data_base64: bytes.subarray(0, 2).toString("base64") });
  screen.receive({ ...output("a", ""), data_base64: bytes.subarray(2).toString("base64") });
  assert.equal(screen.terminal.text, "● ✔\uFE0E #1 ● 日本");
});

test("lines that the person reads stay when a new screen comes, until they go back", async () => {
  const { screen } = open();
  screen.receive(project("a"));
  screen.receive(snapshot("a", "first"));
  screen.terminal.buffer.active = { baseY: 40, viewportY: 12 };
  screen.receive(snapshot("a", "second"));
  assert.equal(screen.terminal.text, "first");
  screen.moved();
  assert.equal(screen.latest.hidden, false);
  screen.terminal.scrollToBottom = () => (screen.terminal.buffer.active.viewportY = 40);
  screen.latest.onclick();
  assert.equal(screen.terminal.text, "second");
  assert.equal(screen.latest.hidden, true);
});

/// A terminal of 10 lines, each 20 pixels high, and what is higher than the view.
function finger(screen, { preset = "agent", status = "running", active = {}, mouse = "none", higher = 0 } = {}) {
  const list = project("a");
  Object.assign(list.workspace.tabs[0].workspace.windows[0], { preset, status });
  screen.receive(list);
  screen.receive(snapshot("a", "lines"));
  const drawn = Object.assign(document.createElement("div"), { className: "xterm-screen" });
  Object.defineProperty(drawn, "clientHeight", { value: 200 });
  screen.view.append(drawn);
  let top = higher;
  Object.defineProperty(screen.view, "scrollTop", { get: () => top, set: to => (top = Math.max(0, Math.min(higher, to))), configurable: true });
  const { terminal } = screen;
  Object.assign(terminal, { rows: 10, buffer: { active: { baseY: 0, viewportY: 0, type: "normal", ...active } }, modes: { mouseTrackingMode: mouse } });
  const turns = [];
  screen.turn = times => turns.push(times);
  return { terminal, turns, move: (by, glides) => screen.scroll(by, { x: 0, y: 0 }, glides) };
}

test("a finger tells a program what the wheel at the computer tells it", () => {
  const UP = "\x1b[5~", DOWN = "\x1b[6~";
  const agent = open();
  const pages = finger(agent.screen);
  pages.move(-100);
  assert.equal(pages.move(-200, true), false, "no page turns by itself afterwards");
  pages.move(50);
  assert.deepEqual([agent.sent, pages.turns], [[["a", UP + UP], ["a", DOWN]], []], "never the arrows, which choose");
  agent.screen.isUnsure = () => true;
  pages.move(-100);
  assert.equal(agent.sent.length, 2, "not while the computer may be away");

  const mouse = open();
  const wheel = finger(mouse.screen, { mouse: "vt200" });
  wheel.move(-80);
  assert.deepEqual([mouse.sent, wheel.turns], [[], [-2]]);

  // Lines that the terminal kept are its own, also those of such an agent.
  const kept = open();
  const own = finger(kept.screen, { mouse: "vt200", active: { baseY: 100, viewportY: 100 } });
  own.move(-60);
  assert.deepEqual([own.terminal.buffer.active.viewportY, kept.screen.latest.hidden, own.turns, kept.sent], [97, false, [], []]);

  const ended = open();
  const still = finger(ended.screen, { mouse: "vt200" });
  ended.write("and now?");
  ended.screen.receive(project());
  still.move(-100);
  assert.deepEqual([still.turns, ended.sent], [[], []], "a program that ended hears nothing");
});

test("the last lines of a terminal that is higher than the screen come back with the finger", () => {
  for (const mouse of ["vt200", "none"]) {
    const { screen, sent } = open();
    const { move, turns } = finger(screen, { mouse, higher: 280 });
    move(-300);
    assert.equal(screen.view.scrollTop, 0);
    for (let step = 0; step < 100; step++) move(3);
    assert.equal(screen.view.scrollTop, 280);
    assert.deepEqual([turns, sent], [[], []], "first what is there already");
  }
});

test("the terminal of a PM that ends stays while the person looks at it or wrote for it", () => {
  const { screen, sent, write } = open();
  const list = status => {
    const all = project("task", "pm");
    Object.assign(all.workspace.tabs[0].workspace.windows[1], { status });
    return all;
  };
  screen.pmOf = () => ({ now: "pm", earlier: [] });
  screen.receive(list("running"));
  screen.show("pm");
  write("yes, delete the old");
  screen.pmOf = () => ({ now: null, earlier: ["pm"] });
  screen.receive(list("stopped"));
  assert.deepEqual([screen.shown, screen.line.value], ["pm", "yes, delete the old"]);
  screen.show("task");
  screen.receive(list("stopped"));
  screen.show("pm");
  assert.equal(screen.line.value, "yes, delete the old");
  assert.deepEqual(sent, []);
  screen.show("task");
  screen.kept.lines.delete("pm");
  screen.receive(list("stopped"));
  assert.deepEqual([...screen.choose.querySelectorAll("option")].map(option => option.value), ["task"]);
});

test("what is typed while the computer is asked for goes to it, or the line comes back", () => {
  const { screen, sent, sizes, write, send } = open();
  let told = 0, unsure = true;
  screen.receive(project("a"));
  screen.receive(grid("a", 80, 24));
  screen.refused = () => told++;
  screen.isUnsure = () => unsure;
  const learn = isThere => {
    unsure = false;
    screen.known(isThere);
    unsure = true;
  };
  write("go on");
  send();
  screen.type("\x1b");
  assert.deepEqual([sent, sizes, screen.line.value], [[], [], ""]);
  learn(true);
  assert.deepEqual([sent, sizes, told], [[["a", "go on\r"], ["a", "\x1b"]], [["a", 45, 30]], 0]);

  for (const words of ["and", "then"]) {
    write(words);
    send();
  }
  write("more");
  learn(false);
  assert.deepEqual([sent.length, screen.line.value, told], [2, "and\nthen\nmore", 1]);

  // The program ended meanwhile, or the person went to another computer.
  send();
  const ended = project("a");
  ended.workspace.tabs[0].workspace.windows[0].status = "stopped";
  screen.receive(ended);
  learn(true);
  assert.deepEqual([sent.length, screen.line.value, screen.problem.hidden], [2, "and\nthen\nmore", false]);
  screen.receive(project("a"));
  send();
  screen.dispose();
  assert.deepEqual([sent.length, screen.kept.lines.get("a"), told], [2, "and\nthen\nmore", 1]);
});

test("a line for a program that ended stays, and the person is told", () => {
  const { screen, sent, write, send } = open();
  const list = project("a");
  screen.receive(list);
  write("yes");
  list.workspace.tabs[0].workspace.windows[0].status = "stopped";
  screen.receive(list);
  send();
  assert.deepEqual([sent, screen.line.value, screen.problem.hidden], [[], "yes", false]);
  // One that was only interrupted can go on.
  list.workspace.tabs[0].workspace.windows[0].status = "interrupted";
  screen.receive(list);
  send();
  assert.deepEqual([sent, screen.line.value], [[["a", "yes\r"]], ""]);
});
