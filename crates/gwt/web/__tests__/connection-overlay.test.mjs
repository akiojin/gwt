// SPEC-2359 W-17 (FR-399) — explicit full-screen overlay while the
// WebSocket bridge is down.
//
// Before this phase the only disconnect signal was a small status-strip
// label; every click during an outage was silently queued or dropped, which
// users experienced as "the app stopped responding". The overlay makes the
// outage explicit, blocks interaction that could not succeed anyway, and
// clears itself on reconnect. A short grace period keeps quick reconnect
// flaps (e.g. server-side queue rebalance) from flashing the overlay.

import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import {
  createConnectionOverlay,
  CONNECTION_OVERLAY_GRACE_MS,
  whileDisconnected,
} from "../connection-overlay.js";

function createFakeTimers() {
  const timers = new Map();
  let nextId = 1;
  return {
    setTimeoutFn(callback, ms) {
      const id = nextId;
      nextId += 1;
      timers.set(id, { callback, ms });
      return id;
    },
    clearTimeoutFn(id) {
      timers.delete(id);
    },
    fireAll() {
      for (const id of [...timers.keys()]) {
        const timer = timers.get(id);
        timers.delete(id);
        timer.callback();
      }
    },
    size() {
      return timers.size;
    },
    lastDelay: () => [...timers.values()].at(-1)?.ms,
  };
}

function createFixture() {
  const { document } = parseHTML("<html><body></body></html>");
  return { document };
}

test("dispose cancels pending or visible overlays and prevents later reconnect UI", () => {
  for (const visible of [false, true]) {
    const { document } = createFixture();
    const timers = createFakeTimers();
    const overlay = createConnectionOverlay({ document, ...timers });
    overlay.setConnected(false);
    if (visible) timers.fireAll();
    overlay.dispose();
    assert.equal(document.querySelector(".react-island"), null);
    assert.equal(timers.size(), 0);
    assert.equal(document.querySelector('.connection-overlay'), null);
    overlay.setConnected(false);
    timers.fireAll();
    assert.equal(timers.size(), 0);
    assert.equal(document.querySelector('.connection-overlay'), null);
  }
});

test("disconnect shows the overlay only after the grace period", () => {
  const fixture = createFixture();
  const timers = createFakeTimers();
  const overlay = createConnectionOverlay({
    document: fixture.document,
    ...timers,
  });

  overlay.setConnected(false);
  assert.equal(
    fixture.document.querySelector(".connection-overlay"),
    null,
    "no overlay before the grace period elapses",
  );
  assert.equal(timers.lastDelay(), CONNECTION_OVERLAY_GRACE_MS);

  timers.fireAll();

  const node = fixture.document.querySelector(".connection-overlay");
  assert.ok(node, "overlay appears once the grace period elapses");
  assert.ok(node.closest(".react-island"));
  assert.equal(node.getAttribute("role"), "alert");
  assert.match(node.textContent, /Reconnecting/);
});

test("a quick reconnect flap never shows the overlay", () => {
  const fixture = createFixture();
  const timers = createFakeTimers();
  const overlay = createConnectionOverlay({
    document: fixture.document,
    ...timers,
  });

  overlay.setConnected(false);
  overlay.setConnected(true);
  timers.fireAll();

  assert.equal(
    fixture.document.querySelector(".connection-overlay"),
    null,
    "grace timer must be cancelled by the reconnect",
  );
});

test("reconnect removes a visible overlay", () => {
  const fixture = createFixture();
  const timers = createFakeTimers();
  const overlay = createConnectionOverlay({
    document: fixture.document,
    ...timers,
  });

  overlay.setConnected(false);
  timers.fireAll();
  assert.ok(fixture.document.querySelector(".connection-overlay"));

  overlay.setConnected(true);
  assert.equal(fixture.document.querySelector(".connection-overlay"), null);
});

// gui-full-refresh FR-016: a long outage does not stay at "Reconnecting...".
test("an outage that lasts says since when and what to do, until it is back", () => {
  const { document } = createFixture();
  const timers = createFakeTimers();
  const lostAt = new Date(2026, 0, 1, 12, 34).getTime();
  const overlay = createConnectionOverlay({ document, ...timers, now: () => lostAt });
  const text = () => document.querySelector(".connection-overlay")?.textContent ?? "";
  overlay.setConnected(false);
  timers.fireAll();
  assert.match(text(), /^Reconnecting\.\.\./);
  assert.equal(timers.lastDelay(), 60_000);
  timers.fireAll();
  assert.match(text(), /^gwt is still not connectedReconnecting by itself since .*34.*\. gwt may have stopped\./);
  assert.match(text(), /quit gwt and open it again/);
  assert.equal(timers.size(), 0, "nothing goes on counting");
  overlay.setConnected(true);
  assert.equal(text(), "");
  overlay.setConnected(false);
  timers.fireAll();
  assert.match(text(), /^Reconnecting\.\.\./, "the next outage starts anew");
});

test("repeated disconnect notifications do not stack overlays or timers", () => {
  const fixture = createFixture();
  const timers = createFakeTimers();
  const overlay = createConnectionOverlay({
    document: fixture.document,
    ...timers,
  });

  overlay.setConnected(false);
  overlay.setConnected(false);
  assert.equal(timers.size(), 1, "one grace timer at a time");
  timers.fireAll();
  overlay.setConnected(false);

  assert.equal(
    fixture.document.querySelectorAll(".connection-overlay").length,
    1,
    "a single overlay element",
  );
});

test("discarded input is reported immediately and again after reconnect, independently of the overlay", () => {
  const { document } = createFixture();
  const timers = createFakeTimers();
  const notices = [];
  const overlay = createConnectionOverlay({ document, ...timers,
    onInputDropped: (connected) => notices.push(connected),
  });
  overlay.setConnected(false);
  overlay.reportInputDropped();
  assert.deepEqual(notices, [false], "do not wait for the overlay grace timer");
  assert.equal(document.querySelector(".connection-overlay"), null);
  timers.fireAll();
  overlay.setConnected(true);
  assert.deepEqual(notices, [false, true], "retain a retype reminder when the overlay disappears");
  assert.equal(document.querySelector(".connection-overlay"), null);
  overlay.setConnected(false);
  overlay.setConnected(true);
  assert.deepEqual(notices, [false, true], "a later outage without input adds no reminder");
});

test("the overlay leaves the chat alone, which tells of the outage itself", () => {
  const { document } = createFixture();
  const timers = createFakeTimers();
  const overlay = createConnectionOverlay({ document, ...timers });
  overlay.setQuiet(true);
  overlay.setConnected(false);
  timers.fireAll();
  assert.equal(document.querySelector(".connection-overlay"), null);
  overlay.setQuiet(false);
  assert.ok(document.querySelector(".connection-overlay"), "another screen still sends what is pressed");
  overlay.setConnected(true);
  assert.equal(document.querySelector(".connection-overlay"), null);
});

test("a press that replaces a record is not sent later, on what the person has not seen", () => {
  assert.equal(whileDisconnected({ kind: "restore_workspace_state_copy", copy_from: 1 }), "refuse-aloud");
  assert.equal(whileDisconnected({ kind: "retry_workspace_state_load" }), "wait");
  for (const action of ["set_clearing", "clear_saved_work", "clear_build_cache", "set_projects_aside"]) {
    assert.equal(whileDisconnected({ kind: "repository", action }), "refuse", "its screen says so");
  }
  assert.equal(whileDisconnected({ kind: "repository", action: "load" }), "wait");
});
