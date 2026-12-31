import test from "node:test";
import assert from "node:assert/strict";
import { createTerminalLinkProvider, findAddresses } from "../terminal-links.js";

const cell = (value, width = 1) => ({ getChars: () => value, getWidth: () => width });
function terminal(rows) {
  const lines = rows.map(({ text, wrapped = false }) => {
    const cells = [...text].flatMap(value => /[\u3040-\u9fff]/.test(value) ? [cell(value, 2), cell("", 0)] : [cell(value)]);
    return { isWrapped: wrapped, length: cells.length, getCell: index => cells[index] };
  });
  return { buffer: { active: { getLine: index => lines[index] } } };
}
const linksAt = (term, row, open = () => {}) => {
  let result;
  createTerminalLinkProvider(term, open).provideLinks(row, links => { result = links; });
  return result || [];
};

test("addresses are found without the sentence around them", () => {
  const found = text => findAddresses(text).map(item => item.address);
  assert.deepEqual(found("See https://example.com/a?b=1#c."), ["https://example.com/a?b=1#c"]);
  assert.deepEqual(found("(http://localhost:3000/) and [https://example.com/x]"), ["http://localhost:3000/", "https://example.com/x"]);
  assert.deepEqual(found("https://example.com/a_(b)"), ["https://example.com/a_(b)"]);
  assert.deepEqual(found("ftp://example.com javascript:alert(1) file:///etc/passwd https://"), []);
});

test("only a click with Ctrl or Command opens the address", () => {
  const opened = [];
  const [link] = linksAt(terminal([{ text: "Open https://example.com/pull/1 now" }]), 1, url => opened.push(url));
  assert.deepEqual(link.range, { start: { x: 6, y: 1 }, end: { x: 31, y: 1 } });
  link.activate({});
  assert.deepEqual(opened, []);
  link.activate({ ctrlKey: true });
  link.activate({ metaKey: true });
  assert.deepEqual(opened, ["https://example.com/pull/1", "https://example.com/pull/1"]);
});

test("a wrapped address is one link from every row it is on, after wide characters", () => {
  const term = terminal([{ text: "\u78ba\u8a8d https://exam" }, { text: "ple.com/long", wrapped: true }, { text: "next" }]);
  for (const row of [1, 2]) {
    const [link] = linksAt(term, row);
    assert.equal(link.text, "https://example.com/long");
    assert.deepEqual(link.range, { start: { x: 6, y: 1 }, end: { x: 12, y: 2 } });
  }
  assert.deepEqual(linksAt(term, 3), []);
});
