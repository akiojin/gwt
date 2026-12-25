import test from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import React, { act } from "react";
import { createRoot } from "react-dom/client";
import "./jsx-loader.mjs";
import { useFocusTrap } from "../src/hosts/useFocusTrap.js";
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
  assert.equal(document.querySelector('[data-role="close-project-confirm"]').textContent, "Close project");
  await act(async () => document.querySelector('[data-role="close-project-stop"]').click());
  assert.deepEqual(calls, [], "choosing sends nothing");
  assert.equal(document.querySelector('[data-role="close-project-confirm"]').textContent, "Stop and close");
  await act(async () => document.querySelector('[data-role="close-project-confirm"]').click());
  assert.deepEqual(calls, ["stop"]);
  await act(async () => store.update(() => ({ preview: null, intent: { choice: "stop" }, unknown: true, absent: true, retrySameIntent: false })));
  assert.match(document.body.textContent, /No saved receipt/);
  assert.equal(document.body.textContent.includes("Retry same choice"), false);
  await act(async () => document.querySelector("button").click());
  assert.deepEqual(calls, ["stop", "check"]);
  await act(async () => root.unmount());
});

test("focus trap wraps in both directions, stays mounted on refresh and releases on close", async t => {
  const { document, window } = parseHTML("<html><body><button id='outside'></button><div id='root'></div></body></html>");
  const previousWindow = globalThis.window;
  globalThis.window = window;
  const outside = document.getElementById("outside");
  let active = outside;
  Object.defineProperty(document, "activeElement", { get: () => active });
  const proto = window.HTMLElement.prototype;
  const originalFocus = proto.focus;
  proto.focus = function () { active = this; };
  const root = createRoot(document.getElementById("root"));
  t.after(async () => {
    await act(async () => root.unmount());
    await new Promise(resolve => setImmediate(resolve));
    proto.focus = originalFocus;
    globalThis.window = previousWindow;
  });
  function Dialog({ open, empty }) {
    const ref = useFocusTrap(open);
    if (!open) return null;
    if (empty) return React.createElement("div", { ref, tabIndex: -1 });
    return React.createElement("div", { ref, tabIndex: -1 },
      React.createElement("button", { id: "first" }),
      React.createElement("button", { id: "middle" }),
      React.createElement("button", { id: "last" }),
      React.createElement("button", { disabled: true }),
      React.createElement("button", { "aria-disabled": "true" }));
  }
  const render = (open, empty = false) => act(async () => root.render(React.createElement(Dialog, { open, empty })));
  function press(key, shiftKey = false) {
    const event = new window.Event("keydown", { bubbles: true, cancelable: true });
    Object.assign(event, { key, shiftKey });
    document.dispatchEvent(event);
    return event.defaultPrevented;
  }
  await render(true);
  assert.equal(active.id, "first");
  press("Tab", true);
  assert.equal(active.id, "last");
  await render(true);
  assert.equal(active.id, "last");
  press("Tab");
  assert.equal(active.id, "first");
  document.getElementById("middle").focus();
  assert.equal(press("Tab"), false);
  outside.focus();
  assert.equal(press("Escape"), false);
  press("Tab");
  assert.equal(active.id, "first");
  outside.focus();
  press("Tab", true);
  assert.equal(active.id, "last");
  const dialog = document.querySelector("[tabindex]");
  await render(true, true);
  assert.equal(press("Tab"), true);
  assert.equal(active, dialog);
  await render(false);
  assert.equal(active.id, "outside");
  assert.equal(press("Tab"), false);
});
