import test from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import "./jsx-loader.mjs";
import { CloseProjectModal } from "../src/surfaces/CloseProjectModal.jsx";
import { createUiStateStore } from "../../web/ui-state-store.js";

globalThis.IS_REACT_ACT_ENVIRONMENT = true;

test("close project dialog renders preview and preserves exact actions during reconciliation", async () => {
  const { document, window } = parseHTML("<html><body><div id='root'></div></body></html>");
  globalThis.document = document;
  globalThis.window = window;
  const store = createUiStateStore({ preview: { title: "Alpha", choice_required: true, project_wide: true, view_count: 2,
    running_agents: [{ display_name: "Agent", branch: "main" }] }, intent: null, unknown: false, absent: false, retrySameIntent: false });
  const calls = [];
  const root = createRoot(document.getElementById("root"));
  await act(async () => root.render(React.createElement(CloseProjectModal, { store, onCancel: () => calls.push("cancel"),
    onConfirm: choice => calls.push(choice), onReconcile: () => calls.push("check"), onRetry: () => calls.push("retry") })));
  assert.match(document.body.textContent, /Alpha: close all 2 project views/);
  assert.match(document.body.textContent, /Agent \(main\)/);
  await act(async () => document.querySelector('[data-role="close-project-stop"]').click());
  assert.deepEqual(calls, ["stop"]);
  await act(async () => store.update(() => ({ preview: null, intent: { choice: "stop" }, unknown: true, absent: true, retrySameIntent: false })));
  assert.match(document.body.textContent, /No saved receipt/);
  assert.equal(document.body.textContent.includes("Retry same choice"), false);
  await act(async () => document.querySelector("button").click());
  assert.deepEqual(calls, ["stop", "check"]);
  await act(async () => root.unmount());
});
