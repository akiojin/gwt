import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { mountIsland } from "../react/islands.js";

const { window, document } = parseHTML("<html><body></body></html>");
globalThis.window ??= window;
globalThis.document ??= document;

function mountHost(props) {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const opened = [];
  // Like xterm: fills the element once and is moved when another one asks for it.
  const terminal = document.createElement("div");
  const open = (id, root) => { opened.push(id); if (terminal.parentElement !== root) root.appendChild(terminal); };
  const island = mountIsland("terminal-host", container, { open, ...props });
  return { container, island, opened, terminal, open };
}

test("the terminal is handed over once, however often its parent updates (Issue #9188 AC-1)", () => {
  const { container, island, opened, terminal, open } = mountHost({ id: "agent-1", sessionId: "s-1" });
  const root = container.querySelector(".terminal-root");
  assert.ok(root.contains(terminal), "the terminal is in place as soon as the host is mounted");
  root.title = "Scroll to review history.";
  for (let round = 0; round < 50; round++) {
    island.update({ id: "agent-1", sessionId: "s-1", onSelect: () => round, open: (...args) => open(...args) });
  }
  assert.deepEqual(opened, ["agent-1"]);
  assert.equal(container.querySelector(".terminal-root"), root);
  assert.equal(terminal.parentElement, root);
  assert.equal(root.title, "Scroll to review history.", "what the terminal set on its element stays");
  island.unmount();
});

test("another session asks for its terminal in the same element", () => {
  const { container, island, opened, open } = mountHost({ id: "agent-1", sessionId: "s-1" });
  const root = container.querySelector(".terminal-root");
  island.update({ id: "agent-1", sessionId: "s-2", open });
  assert.deepEqual(opened, ["agent-1", "agent-1"]);
  assert.equal(container.querySelector(".terminal-root"), root);
  island.unmount();
});

test("a terminal that moved to another host is not touched when this one goes away (AC-4)", () => {
  const first = mountHost({ id: "agent-1", sessionId: "s-1" });
  const borrowed = document.createElement("div");
  document.body.appendChild(borrowed);
  borrowed.appendChild(first.terminal);
  first.island.unmount();
  assert.equal(first.container.querySelector(".terminal-root"), null);
  assert.equal(first.terminal.parentElement, borrowed);
});
