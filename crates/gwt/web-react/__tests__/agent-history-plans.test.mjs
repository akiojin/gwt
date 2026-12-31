// Issue #7649: the times and results of the project's Agent history.
import test from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import "../__tests__/jsx-loader.mjs";
import { AgentHistory } from "../src/surfaces/AgentHistory.jsx";

globalThis.IS_REACT_ACT_ENVIRONMENT = true;
// A reader in Kyoto sees their own clock, not UTC.
process.env.TZ = "Asia/Tokyo";

async function mount(rows, props = {}) {
  const { document, window } = parseHTML("<!doctype html><html><body></body></html>");
  globalThis.document = document;
  globalThis.window = window;
  await act(async () => createRoot(document.body).render(React.createElement(AgentHistory, { rows, switches: [], pm: { text: "Project Manager", face: { glyph: "P" } }, ...props })));
  return { document, text: part => [...document.querySelectorAll(`.agent-history__${part}`)].map(node => node.textContent) };
}
const row = (key, extra = {}) => ({ key, role: "implementation", title: "", issues: [], provider: "codex", model: null, recordedName: "", ...extra });

test("a time that was not recorded is named, and never guessed", async () => {
  const { text } = await mount([row("a", { startedAt: "2026-11-20T10:00:00Z", endedAt: "2026-11-20T11:30:00Z" }), row("b", { startedAt: "2026-11-20T10:00:00Z" }),
    row("c", { startedAt: "2026-11-20T10:00:00Z", live: true }), row("d", { endedAt: "2026-11-20T11:30:00Z" }), row("e", { startedAt: "not a time" })]);
  assert.deepEqual(text("period"), ["2026-11-20 19:00 – 2026-11-20 20:30", "Started 2026-11-20 19:00", "Since 2026-11-20 19:00", "Ended 2026-11-20 20:30", "Time not recorded"]);
});

test("a result is told in words, and one left open by a closed gwt is not running now", async () => {
  const { text } = await mount([row("a", { result: "WaitingInput" }), row("b", { result: "Unknown" }), row("c", { result: "Running", known: true }),
    row("d", { result: "Stopped", known: true }), row("e", { live: true, waiting: true }), row("f")]);
  assert.deepEqual(text("result"), ["Waiting for input", "Not recorded", "Not running now", "Stopped", "Waiting for input", "Not recorded"]);
});

test("a tool and a model that were not recorded are said to be so", async () => {
  const { document, text } = await mount([row("a"), row("b", { provider: null }), row("c", { provider: "my-tool", role: null, model: "m" }), row("d", { role: "pm", provider: "claude", reasoning: "high" })]);
  assert.deepEqual(text("tool"), ["Implementation · Codex · Tool default", "Implementation", "my-tool · m", "Claude Code · Tool default"]);
  assert.deepEqual(text("task"), ["No linked issue", "No linked issue", "No linked issue", "PProject Manager"]);
  assert.match(document.querySelector(".agent-history__details").textContent, /Codex \(not one of this project's tools\)/);
  assert.match([...document.querySelectorAll(".agent-history__details")].at(-1).textContent, /ThinkingHigh/);
});
