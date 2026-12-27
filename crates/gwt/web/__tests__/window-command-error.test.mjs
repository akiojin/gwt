import test from "node:test";
import assert from "node:assert/strict";
import { windowCommandErrorPresentation } from "../window-command-error.js";

// SPEC #7007 T-014: window_command_error events carry only an internal
// backend message. The presentation translates each operation into the
// impact and the next supported action; the original wording stays
// reachable as details and is never the primary text.

const RAW = "owner health: Some(Degraded); owner identity mismatch. Automatic recovery stopped after 10 attempts";

test("resize failures explain the stale size and how to refresh it", () => {
  const presentation = windowCommandErrorPresentation({ id: "agent-1", operation: "resize", message: RAW });
  assert.equal(presentation.key, "window-command:agent-1:resize");
  assert.equal(presentation.title, "Resize failed");
  assert.match(presentation.message, /terminal size may be out of date/i);
  assert.match(presentation.message, /[Rr]eopen the window/);
  assert.doesNotMatch(presentation.message, /owner identity mismatch/);
  assert.equal(presentation.details, RAW);
});

test("input failures say that the input did not arrive and where to write instead", () => {
  const presentation = windowCommandErrorPresentation({ id: "agent-1", operation: "input", message: RAW });
  assert.equal(presentation.title, "Input failed");
  assert.match(presentation.message, /did not reach the window/);
  assert.match(presentation.message, /conversation of its task/);
  assert.equal(presentation.details, RAW);
});

// Issue #9048: typing into a window that still starts is no failure, and
// reopening the window would not help.
test("input while a window starts asks to type again later, not to reopen", () => {
  const presentation = windowCommandErrorPresentation({ id: "agent-1", operation: "input_while_starting", message: RAW });
  assert.equal(presentation.title, "Still starting");
  assert.match(presentation.message, /was not delivered/);
  assert.match(presentation.message, /once it has started/);
  assert.doesNotMatch(presentation.message, /[Rr]eopen/);
  assert.equal(presentation.passing, true);
  assert.equal(windowCommandErrorPresentation({ id: "agent-1", operation: "input" }).passing, false);
});

test("stop failures warn the window may still be running and offer a retry", () => {
  const presentation = windowCommandErrorPresentation({ id: "agent-1", operation: "stop", message: RAW });
  assert.equal(presentation.title, "Stop failed");
  assert.match(presentation.message, /may still be running/);
  assert.match(presentation.message, /try stopping it again/);
  assert.equal(presentation.details, RAW);
});

// SPEC #3340 FR-012 / AS-08: a refused Restart names the concrete reason the
// backend wrote for the user and the way to continue the work.
test("restart refusals show the reason and point to Resume from the Work", () => {
  const reason = "The agent worktree no longer exists.";
  const presentation = windowCommandErrorPresentation({ id: "agent-1", operation: "restart", message: reason });
  assert.equal(presentation.key, "window-command:agent-1:restart");
  assert.equal(presentation.title, "Restart failed");
  assert.equal(presentation.message, `${reason} Resume the agent from its Work instead.`);
  assert.equal(presentation.details, reason);
});

test("a restart refusal without a reason still says what to do next", () => {
  const presentation = windowCommandErrorPresentation({ id: "agent-1", operation: "restart", message: null });
  assert.equal(presentation.message, "The agent was not restarted. Resume the agent from its Work instead.");
});

test("unknown operations fall back to a generic typed presentation", () => {
  const presentation = windowCommandErrorPresentation({ id: "agent-1", operation: "teleport", message: RAW });
  assert.equal(presentation.key, "window-command:agent-1:teleport");
  assert.equal(presentation.title, "Window command failed");
  assert.match(presentation.message, /was not delivered/);
  assert.equal(presentation.details, RAW);
});

test("presentations never promise storage or recovery outcomes", () => {
  for (const operation of ["resize", "input", "stop", "other"]) {
    const { message } = windowCommandErrorPresentation({ id: "a", operation, message: RAW });
    assert.doesNotMatch(message, /work is kept|restart fixes|will recover|saved work is safe/i);
  }
});

test("a missing backend message leaves details empty instead of inventing one", () => {
  const presentation = windowCommandErrorPresentation({ id: "a", operation: "input", message: null });
  assert.equal(presentation.details, null);
});
