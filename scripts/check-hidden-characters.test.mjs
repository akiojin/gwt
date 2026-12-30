import assert from "node:assert/strict";
import test from "node:test";
import { hiddenIn } from "./check-hidden-characters.mjs";

const packed = (text, from) =>
  [...text].map((c) => String.fromCodePoint(from + c.codePointAt(0))).join("");

test("what hides a program or an order for an AI is found where it stands", () => {
  assert.deepEqual(hiddenIn(`a\nrun("${packed("x", 0xe0100)}")`), [
    { line: 2, code: "U+E0178" },
  ]);
  for (const hidden of [
    packed("obey", 0xe0000),
    "\u200b",
    "\u202e",
    "\u2067",
    "\ue001\ue002\ue003",
    "x\ufe0f",
    "\u{1f3f4}\ufe01",
  ]) {
    assert.ok(hiddenIn(`text ${hidden}`).length > 0, escape(hidden));
  }
});

test("emoji, icons and the mark at the start of a file stay", () => {
  for (const text of [
    "\ufeff# Title",
    "\u2705\ufe0f done",
    "1\ufe0f\u20e3 first",
    "\u{1f469}\u200d\u{1f4bb} and \u{1f3f3}\ufe0f\u200d\u{1f308}",
    "an icon \u{f02a2} alone",
    "\u65e5\u672c\u8a9e",
  ]) {
    assert.deepEqual(hiddenIn(text), [], escape(text));
  }
});

test("a picture may hold one by chance, but not a run of them", () => {
  assert.deepEqual(hiddenIn("\0PNG \u200b"), []);
  assert.equal(hiddenIn(`\0${packed("evil code", 0xe0100)}`).length, 9);
});
