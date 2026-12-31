import test from "node:test";
import assert from "node:assert/strict";
import { characterWidth, installServerWidths } from "../terminal-widths.js";

async function xterm(t) {
  const stubs = {
    window: globalThis,
    document: { createElement: () => ({}), documentElement: { style: {} } },
    requestAnimationFrame: callback => setTimeout(callback, 0),
  };
  for (const [key, value] of Object.entries(stubs)) {
    const descriptor = Object.getOwnPropertyDescriptor(globalThis, key);
    if (descriptor) continue;
    Object.defineProperty(globalThis, key, { configurable: true, value });
    t.after(() => { delete globalThis[key]; });
  }
  const { Terminal } = await import("../vendor/xterm/xterm.mjs");
  const terminal = new Terminal({ cols: 40, rows: 4, allowProposedApi: true });
  t.after(() => terminal.dispose());
  return terminal;
}

const columnAfter = (terminal, text) => new Promise(resolve => {
  terminal.write(`\r${text}`, () => resolve(terminal.buffer.active.cursorX));
});

test("characters take the columns the server counts", () => {
  const widths = text => [...text].map(value => characterWidth(value.codePointAt(0)));
  assert.deepEqual(widths("aé─│…"), [1, 1, 1, 1, 1]);
  assert.deepEqual(widths("あ漢한Ａ"), [2, 2, 2, 2]);
  assert.deepEqual(widths("✅⏳🚀🤖🫠"), [2, 2, 2, 2, 2]);
  assert.deepEqual(widths("\u0301\u200d\ufe0f"), [0, 0, 0]);
  assert.deepEqual(widths("\x1b\x7f\x9f"), [0, 0, 0]);
  assert.equal(characterWidth(0x10ffff), 1);
});

test("the vendored xterm places text after an emoji where the server does", async t => {
  const terminal = await xterm(t);
  assert.equal(await columnAfter(terminal, "🚀 ok"), 4, "xterm's own table counts one column");
  installServerWidths(terminal);
  assert.equal(await columnAfter(terminal, "🚀 ok"), 5);
  assert.equal(await columnAfter(terminal, "あ✅─"), 5);
  // A mark joins the character before it, whatever that one's width is.
  assert.equal(await columnAfter(terminal, "e\u0301あ\u3099x"), 4);
  const line = terminal.buffer.active.getLine(0);
  assert.deepEqual([0, 1, 3].map(x => line.getCell(x).getChars()), ["e\u0301", "あ\u3099", "x"]);
});
