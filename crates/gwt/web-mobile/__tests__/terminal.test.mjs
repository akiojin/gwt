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
    constructor(options) { this.options = options; this.cols = options.cols; this.text = ""; }
    open() {}
    write(bytes) { this.text += Buffer.from(bytes).toString(); }
    dispose() { this.disposed = true; }
  }`,
);
const { TerminalScreen } = await import(pathToFileURL(path.join(target, "terminal.js")));

const { keptWords } = await import("../project.js");

const base64 = text => Buffer.from(text).toString("base64");
const snapshot = (id, text) => ({ kind: "terminal_snapshot", id, data_base64: base64(text) });
const output = (id, text) => ({ kind: "terminal_output", id, data_base64: base64(text) });
/// The project as the PC sends it. The last window is the one in front.
const project = (...ids) => ({
  kind: "workspace_state",
  workspace: {
    tabs: [{ title: "Shop", workspace: { windows: ids.map((id, z_index) => ({ id, title: `Window ${id}`, preset: "agent", z_index })) } }],
  },
});

function open(kept = keptWords()) {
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
  const sent = [];
  const connection = { resyncs: 0, resync: () => connection.resyncs++, input: (...typed) => sent.push(typed) };
  const screen = new TerminalScreen(document.body, connection, element, kept);
  const write = text => {
    screen.line.value = text;
    screen.line.oninput?.();
  };
  const send = () => document.querySelector("form").onsubmit({ preventDefault() {} });
  const names = () => [...screen.choose.querySelectorAll("option")].map(option => option.value);
  return { screen, connection, sent, write, send, names };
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

  // The words were for the terminal that closes, not for the next one.
  screen.receive(project("c"));
  assert.equal(screen.shown, "c");
  assert.equal(screen.line.value, "");
  write("ls");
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
