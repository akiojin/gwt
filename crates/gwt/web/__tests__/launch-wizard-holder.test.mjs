// Another session already holds the work a launch is for. The wizard asks once
// what to do with it, and locks until gwt says what came of it.
import { test } from "node:test";
import assert from "node:assert/strict";
import { launchWizardHarness } from "./launch-wizard-harness.mjs";

const holder = (extra = {}) => ({ fingerprint: "fp/exact value", holder_session_id: "session-1", holder_window_id: "window/exact value",
  holder_summary: "Local holder", stop_available: true, move_available: true, ...extra });
const ACTION = { fingerprint: "fp/exact value", window_id: "window/exact value" };
const [MOVE, CANCEL, STOP] = ["#wizard-back-button", "#wizard-cancel-button", "#wizard-submit-button"];

async function asked(extra, options) {
  const page = await launchWizardHarness(options);
  page.show({ holder_decision: holder(extra) });
  return page;
}

test("the question replaces Back and Launch, with Move first, Cancel second and Stop last", async () => {
  const page = await asked();
  const buttons = [...page.find(".wizard-actions").children];
  assert.deepEqual(buttons.map(button => button.textContent), ["Move existing pane", "Cancel", "Stop and start successor"]);
  assert.deepEqual(buttons.map(button => button.classList.contains("destructive")), [false, false, true]);
  assert.match(page.body(), /Local holder/);
});

test("what cannot be done is off, with its reason, and Cancel still works", async () => {
  const page = await asked({ holder_summary: "Remote holder · Unknown runtime", stop_available: false, stop_unavailable_reason: "Remote holders cannot be stopped here.",
    move_available: false, move_unavailable_reason: "Unknown windows cannot be moved." });
  assert.match(page.body(), /Remote holder · Unknown runtime.*Remote holders cannot be stopped here\..*Unknown windows cannot be moved\./);
  assert.deepEqual([page.find(MOVE).disabled, page.find(STOP).disabled], [true, true]);
  page.click(CANCEL);
  assert.deepEqual(page.sent, [{ kind: "cancel" }]);
});

test("without its exact window nothing can be done to the session, whatever gwt offers", async () => {
  const page = await asked({ holder_window_id: null, holder_summary: "" });
  assert.deepEqual([page.find(MOVE).disabled, page.find(STOP).disabled], [true, true]);
  assert.match(page.body(), /Session session-1 is holding this work\./);
});

test("each answer is sent once with the exact session, and never kept for a later connection", async () => {
  const page = await asked();
  page.click(STOP);
  page.click(STOP);
  assert.deepEqual(page.sent, [{ kind: "stop_and_start_successor", ...ACTION }]);
  assert.deepEqual(page.options, [{ queueIfDisconnected: false }]);
  page.show({ holder_decision: holder(), error: "The holder stop was not confirmed." });
  assert.equal(page.find("[role=alert]").textContent, "The holder stop was not confirmed.");
  page.click(MOVE);
  assert.deepEqual(page.last(), { kind: "move_existing_pane", ...ACTION });
});

test("the wizard stays locked while gwt repeats the same question or starts the successor", async () => {
  const page = await asked();
  page.click(STOP);
  for (const extra of [{}, { launch_materialization_pending: true, launch_materialization_message: "Starting successor..." }]) {
    page.show({ holder_decision: holder(), ...extra });
    assert.equal(page.find(STOP).textContent, "Stopping...");
    assert.deepEqual([STOP, CANCEL].map(button => page.find(button).disabled), [true, true]);
    let prevented = false;
    assert.equal(page.surface.handleWizardEscapeKeydown({ preventDefault() { prevented = true; } }), true);
    assert.equal(prevented, true);
  }
  assert.match(page.body(), /Starting successor\.\.\./);
  assert.equal(page.sent.length, 1);
});

test("an answer lost with the connection can be given again, unless the start went on", async () => {
  const page = await asked();
  page.click(STOP);
  const reconnect = extra => {
    page.surface.handleLaunchWizardTransportChange(false);
    page.surface.handleLaunchWizardTransportChange(true);
    page.show({ holder_decision: holder(), ...extra });
  };
  reconnect({ launch_materialization_pending: true });
  assert.equal(page.find(STOP).disabled, true);
  reconnect();
  assert.equal(page.find(STOP).textContent, "Stop and start successor");
  page.click(STOP);
  assert.equal(page.sent.length, 2);
});

test("an answer that never went out can be given again once gwt repeats the question", async () => {
  const page = await asked({}, { sendResult: "unavailable" });
  page.click(STOP);
  page.show({ holder_decision: holder() });
  page.click(STOP);
  assert.equal(page.sent.length, 2);
});

test("the keyboard starts on Cancel when the question arrives", async () => {
  const page = await launchWizardHarness();
  page.show({});
  page.find(STOP).focus();
  page.show({ holder_decision: holder() });
  assert.ok(page.document.activeElement === page.find(CANCEL));
});
