// settings-and-profiles FR-041: "How to use gwt".
import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { createGuide } from "../guide.js";

const settled = async () => { for (let turn = 0; turn < 3; turn += 1) await new Promise(resolve => setImmediate(resolve)); };

test("the guide lists its questions, each with its answer, and closes", async () => {
  const { document, window } = parseHTML("<!doctype html><html><body></body></html>");
  globalThis.document = document;
  globalThis.window = window;
  const guide = createGuide({ document });
  assert.equal(document.querySelector("[role=dialog]"), null);
  guide.open();
  await settled();
  assert.deepEqual([...document.querySelectorAll("[data-guide-topic]")].map(topic => topic.dataset.guideTopic), ["ask", "needs", "home", "tasks", "accounts", "stop", "worktrees", "terminals", "phone"]);
  for (const topic of document.querySelectorAll("[data-guide-topic]")) assert.ok(topic.querySelector("p").textContent.length > 40);
  document.querySelector("[data-guide-close]").click();
  await settled();
  assert.equal(document.querySelector("[role=dialog]"), null);
});
