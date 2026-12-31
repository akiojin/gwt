// SPEC-2008 FR-035 follow-up DOM smoke test for the Branch Cleanup modal
// renderer. Mounts the modal markup in a linkedom Document and asserts the
// renderer fills the .modal-shell with the correct body for each stage. This
// guards against regressions where only the modal chrome paints (the v9.11.0
// bug that motivated this branch).

import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { pathToFileURL } from "node:url";
import { dirname, resolve } from "node:path";
import { parseHTML } from "linkedom";

import { renderBranchCleanupModal } from "../branch-cleanup-modal.js";

const here = dirname(fileURLToPath(import.meta.url));
const indexHtmlPath = resolve(here, "..", "index.html");
const indexHtml = readFileSync(indexHtmlPath, "utf8");

async function loadBranchesCleanupSurfaceForTest() {
  const tempDir = mkdtempSync(join(tmpdir(), "gwt-branches-cleanup-test-"));
  const modulePath = join(tempDir, "branches-cleanup-surface.mjs");
  const source = readFileSync(resolve(here, "../branches-cleanup-surface.js"), "utf8")
    .replace(
      'from "/branch-cleanup-modal.js"',
      `from ${JSON.stringify(pathToFileURL(resolve(here, "../branch-cleanup-modal.js")).href)}`,
    )
    .replace(
      'from "/ui-state-store.js"',
      `from ${JSON.stringify(pathToFileURL(resolve(here, "../ui-state-store.js")).href)}`,
    )
    .replace(
      'from "/say.js"',
      `from ${JSON.stringify(pathToFileURL(resolve(here, "../say.js")).href)}`,
    );
  writeFileSync(modulePath, source);
  try {
    return await import(pathToFileURL(modulePath).href);
  } finally {
    rmSync(tempDir, { recursive: true, force: true });
  }
}

const originalWindow = globalThis.window;
test.afterEach(() => { globalThis.window = originalWindow; });

function mount() {
  const { document } = parseHTML(indexHtml);
  globalThis.window = document.defaultView;
  const modalEl = document.getElementById("branch-cleanup-modal");
  assert.ok(modalEl, "expected #branch-cleanup-modal in index.html");
  const dialogEl = modalEl.querySelector(".modal-shell");
  assert.ok(
    dialogEl,
    "expected #branch-cleanup-modal to contain a .modal-shell child (SPEC-2008 FR-035)",
  );
  return { document, modalEl, dialogEl };
}

function makeState(overrides = {}) {
  return {
    cleanupModal: {
      open: true,
      stage: "confirm",
      deleteRemote: false,
      forceFilesystemDelete: false,
      progress: null,
      results: [],
      timeoutId: null,
      ...overrides.cleanupModal,
    },
  };
}

function makeEntry(name, overrides = {}) {
  return {
    name,
    cleanup_ready: true,
    cleanup: {
      availability: "safe",
      upstream: null,
      merge_target: null,
      execution_branch: null,
      risks: [],
      ...overrides.cleanup,
    },
    ...overrides,
  };
}

test("closed modal: clears the dialog and removes .open", () => {
  const { modalEl, dialogEl } = mount();
  modalEl.classList.add("open");
  dialogEl.appendChild(dialogEl.ownerDocument.createElement("div"));

  renderBranchCleanupModal({
    modalEl,
    dialogEl,
    windowId: null,
    state: null,
    selectedEntries: [],
    onCancel: () => {},
    onSubmit: () => {},
    onDeleteRemoteToggle: () => {},
  });

  assert.equal(modalEl.classList.contains("open"), false);
  assert.equal(dialogEl.childNodes.length, 0);
});

test("confirm stage: renders title, list, Cancel and Run cleanup buttons", () => {
  const { modalEl, dialogEl } = mount();
  const state = makeState();
  const entries = [makeEntry("feature/a"), makeEntry("feature/b")];
  let cancelCalls = 0;
  let submitCalls = 0;

  renderBranchCleanupModal({
    modalEl,
    dialogEl,
    windowId: "win-1",
    state,
    selectedEntries: entries,
    onCancel: () => {
      cancelCalls += 1;
    },
    onSubmit: () => {
      submitCalls += 1;
    },
    onDeleteRemoteToggle: () => {},
  });

  assert.equal(modalEl.classList.contains("open"), true);
  const heading = dialogEl.querySelector("h2");
  assert.ok(heading, "expected an <h2> heading inside the dialog");
  assert.equal(heading.textContent, "Clean up branches");

  const items = dialogEl.querySelectorAll(".branch-cleanup-item");
  assert.equal(items.length, entries.length);

  const buttons = Array.from(dialogEl.querySelectorAll("button")).map(
    (b) => b.textContent,
  );
  assert.deepEqual(buttons.sort(), ["Cancel", "Run cleanup"]);

  const cancelBtn = Array.from(dialogEl.querySelectorAll("button")).find(
    (b) => b.textContent === "Cancel",
  );
  const submitBtn = Array.from(dialogEl.querySelectorAll("button")).find(
    (b) => b.textContent === "Run cleanup",
  );
  cancelBtn.click();
  submitBtn.click();
  assert.equal(cancelCalls, 1);
  assert.equal(submitCalls, 1);
});

test("confirm stage: deleteRemote toggle appears when any entry has upstream", () => {
  const { modalEl, dialogEl } = mount();
  const state = makeState();
  const entries = [
    makeEntry("feature/x", {
      cleanup: {
        availability: "risky",
        upstream: "origin/feature/x",
        risks: ["remote_tracking"],
      },
    }),
  ];
  let toggledTo = null;

  renderBranchCleanupModal({
    modalEl,
    dialogEl,
    windowId: "win-1",
    state,
    selectedEntries: entries,
    onCancel: () => {},
    onSubmit: () => {},
    onDeleteRemoteToggle: (checked) => {
      toggledTo = checked;
    },
  });

  const checkbox = dialogEl.querySelector(
    ".branch-cleanup-toggle-row input[type='checkbox']",
  );
  assert.ok(
    checkbox,
    "expected the 'Also delete matching remote branches' toggle to render",
  );
  assert.equal(checkbox.checked, false);
  checkbox.checked = true;
  checkbox.dispatchEvent(new dialogEl.ownerDocument.defaultView.Event("click", { bubbles: true }));
  assert.equal(toggledTo, true);
});

test("confirm stage: remote-delete toggle is forced off for protected base branches", () => {
  // SPEC-2009 FR-070: selecting a protected base branch (e.g. develop) must
  // disable the remote-delete toggle and force it off — local cleanup only.
  const { modalEl, dialogEl } = mount();
  const state = makeState({ cleanupModal: { deleteRemote: true } });
  const entries = [
    makeEntry("develop", {
      cleanup: {
        availability: "risky",
        upstream: "origin/develop",
        risks: ["protected_base"],
      },
    }),
  ];

  renderBranchCleanupModal({
    modalEl,
    dialogEl,
    windowId: "win-1",
    state,
    selectedEntries: entries,
    onCancel: () => {},
    onSubmit: () => {},
    onDeleteRemoteToggle: () => {},
  });

  const checkbox = dialogEl.querySelector(
    ".branch-cleanup-toggle-row input[type='checkbox']",
  );
  assert.ok(checkbox, "expected the remote-delete toggle row to render");
  assert.equal(checkbox.disabled, true, "remote-delete must be disabled for protected base");
  assert.equal(checkbox.checked, false, "remote-delete must be forced off for protected base");
  const noteTexts = Array.from(
    dialogEl.querySelectorAll(".branch-cleanup-toggle-row span"),
  ).map((node) => node.textContent);
  assert.ok(
    noteTexts.some((text) => /protected/i.test(text)),
    "expected a protected-remote explanation note",
  );
});

test("confirm stage: force filesystem delete toggle is explicit opt-in", () => {
  const { dialogEl, modalEl } = mount();
  const state = makeState();
  let toggledTo = null;

  renderBranchCleanupModal({
    modalEl,
    dialogEl,
    windowId: "win-1",
    state,
    selectedEntries: [makeEntry("work/old")],
    onCancel: () => {},
    onSubmit: () => {},
    onDeleteRemoteToggle: () => {},
    onForceFilesystemDeleteToggle: (checked) => {
      toggledTo = checked;
    },
  });

  const labels = Array.from(dialogEl.querySelectorAll(".branch-cleanup-toggle-row"));
  const forceRow = labels.find((row) =>
    row.textContent.includes("Force remove remaining worktree files"),
  );
  assert.ok(forceRow, "expected force filesystem cleanup checkbox");
  const checkbox = forceRow.querySelector("input[type='checkbox']");
  assert.ok(checkbox);
  assert.equal(checkbox.checked, false);

  checkbox.checked = true;
  checkbox.dispatchEvent(new dialogEl.ownerDocument.defaultView.Event("click", { bubbles: true }));

  assert.equal(toggledTo, true);
});

test("running stage: renders running heading and copy", () => {
  const { modalEl, dialogEl } = mount();
  const state = makeState({
    cleanupModal: {
      open: true,
      stage: "running",
      progress: {
        current: {
          branch: "work/b",
          index: 2,
          total: 3,
          message: "Removing work/b",
        },
        items: [
          { branch: "work/a", status: "done", message: "Deleted local branch" },
          { branch: "work/b", status: "running", message: "Removing work/b" },
          { branch: "work/c", status: "pending", message: "" },
        ],
      },
    },
  });

  const render = () => renderBranchCleanupModal({
    modalEl,
    dialogEl,
    windowId: "win-1",
    state,
    selectedEntries: [makeEntry("feature/a"), makeEntry("feature/b")],
    onCancel: () => {},
    onSubmit: () => {},
    onDeleteRemoteToggle: () => {},
  });

  render();
  const heading = dialogEl.querySelector("h2");
  assert.equal(heading.textContent, "Cleaning up branches");
  const running = dialogEl.querySelector(".branch-cleanup-running");
  assert.ok(running);
  assert.match(running.textContent, /Cleaning 2 of 3: work\/b/);
  const rows = dialogEl.querySelectorAll(".branch-cleanup-progress-item");
  assert.equal(rows.length, 3);
  assert.match(rows[1].textContent, /work\/b/);
  assert.match(rows[1].textContent, /Running/);

  state.cleanupModal.progress.items[1].status = "done";
  render();
  assert.ok(dialogEl.querySelectorAll(".branch-cleanup-progress-item")[1] === rows[1],
    "progress updates must preserve the branch row");
  assert.equal(rows[1].dataset.status, "done");
});

test("running stage: queued branches show preparing feedback before first progress event", () => {
  const { modalEl, dialogEl } = mount();
  const state = makeState({
    cleanupModal: {
      open: true,
      stage: "running",
      progress: {
        current: null,
        items: [
          { branch: "work/a", status: "pending", message: "" },
          { branch: "work/b", status: "pending", message: "" },
        ],
      },
    },
  });

  renderBranchCleanupModal({
    modalEl,
    dialogEl,
    windowId: "win-1",
    state,
    selectedEntries: [makeEntry("work/a"), makeEntry("work/b")],
    onCancel: () => {},
    onSubmit: () => {},
    onDeleteRemoteToggle: () => {},
  });

  const running = dialogEl.querySelector(".branch-cleanup-running");
  assert.ok(running);
  assert.equal(running.getAttribute("aria-live"), "polite");
  assert.match(running.textContent, /Preparing cleanup queue for 2 branches/);

  const statuses = Array.from(
    dialogEl.querySelectorAll(".branch-cleanup-progress-status"),
  ).map((node) => node.textContent);
  assert.deepEqual(statuses, ["Queued", "Queued"]);
});

test("result stage: renders summary, per-result rows and Close button", () => {
  const { modalEl, dialogEl } = mount();
  const state = makeState({
    cleanupModal: {
      open: true,
      stage: "result",
      results: [
        {
          branch: "feature/a",
          status: "success",
          message: "Deleted",
          execution_branch: null,
        },
        {
          branch: "feature/b",
          status: "failed",
          message: "Conflict",
          execution_branch: "feature/b@worktree",
        },
      ],
    },
  });
  let closed = 0;

  renderBranchCleanupModal({
    modalEl,
    dialogEl,
    windowId: "win-1",
    state,
    selectedEntries: [],
    onCancel: () => {
      closed += 1;
    },
    onSubmit: () => {},
    onDeleteRemoteToggle: () => {},
  });

  const heading = dialogEl.querySelector("h2");
  assert.equal(heading.textContent, "Cleanup result");
  const summary = dialogEl.querySelector(".branch-cleanup-results-summary");
  assert.equal(summary.textContent, "1 cleaned up, 1 failed");

  const items = dialogEl.querySelectorAll(".branch-cleanup-item");
  assert.equal(items.length, 2);
  const executionLine = Array.from(
    dialogEl.querySelectorAll(".branch-cleanup-item-copy"),
  ).find((node) => node.textContent === "Executed as feature/b@worktree");
  assert.ok(executionLine, "expected execution_branch line for feature/b");

  const buttons = Array.from(dialogEl.querySelectorAll("button"));
  assert.equal(buttons.length, 1);
  assert.equal(buttons[0].textContent, "Close");
  buttons[0].click();
  assert.equal(closed, 1);
});

test("Workspace-owned cleanup result re-renders the modal even without a Branches list", async () => {
  const { createBranchesCleanupSurface } = await loadBranchesCleanupSurfaceForTest();
  const { modalEl, dialogEl } = mount();
  const sent = [];
  let workspaceRenderCount = 0;
  const workspaceWindowId = "workspace-window";
  const surface = createBranchesCleanupSurface({
    send: (message) => sent.push(message),
    branchCleanupModal: modalEl,
    branchCleanupDialog: dialogEl,
    getActiveWorkProjection: () => null,
    renderWorkspaceWindows: () => {
      workspaceRenderCount += 1;
    },
  });

  surface.openWorkspaceCleanup(
    {
      branch: "work/20260615-0125",
      remote_delete_available: false,
    },
    workspaceWindowId,
  );
  // Nothing has judged the worktree yet, so the dialog must not promise.
  assert.doesNotMatch(dialogEl.textContent, /\bsafe\b/);
  assert.match(dialogEl.textContent, /Checked again before anything is deleted/);
  const submitButton = Array.from(dialogEl.querySelectorAll("button")).find(
    (button) => button.textContent === "Run cleanup",
  );
  assert.ok(submitButton, "expected Workspace cleanup confirm action");
  submitButton.click();

  assert.equal(sent.length, 1);
  assert.equal(sent[0].kind, "run_branch_cleanup");
  assert.equal(dialogEl.querySelector("h2").textContent, "Cleaning up branches");

  surface.applyBranchCleanupReceiveEvent({
    kind: "branch_cleanup_result",
    id: workspaceWindowId,
    operation_id: sent[0].operation_id,
    results: [
      {
        branch: "work/20260615-0125",
        execution_branch: "work/20260615-0125",
        status: "success",
        message: "Deleted local branch",
      },
    ],
  });

  assert.equal(dialogEl.querySelector("h2").textContent, "Cleanup result");
  assert.match(dialogEl.textContent, /Deleted local branch/);
  assert.equal(workspaceRenderCount, 1);
});

// Issue #4433: cleanup progress/result used to be replied to the originating
// client only, and a mid-cleanup disconnect was rendered as a cleanup failure.
// A reconnected client must be able to re-sync the running operation instead.
function mountCleanupSurface(surfaceModule) {
  const { modalEl, dialogEl } = mount();
  const sent = [];
  const surface = surfaceModule.createBranchesCleanupSurface({
    send: (message) => sent.push(message),
    branchCleanupModal: modalEl,
    branchCleanupDialog: dialogEl,
    getActiveWorkProjection: () => null,
    renderWorkspaceWindows: () => {},
  });
  return { surface, sent, dialogEl };
}

test("Issue #5531: a resync asks only for the cleanup that these windows still run", async () => {
  const surfaceModule = await loadBranchesCleanupSurfaceForTest();
  const { surface, sent } = mountCleanupSurface(surfaceModule);
  for (const [id, operation_id] of [["branches", "cleanup-keep"], ["other-project", "cleanup-other"]]) {
    surface.applyBranchCleanupReceiveEvent({ kind: "branch_cleanup_progress", id, operation_id, branch: "work/keep" });
  }

  surface.syncRunningBranchCleanups(["branches", "never-cleaned"]);

  assert.deepEqual(sent, [
    { kind: "sync_branch_cleanup", id: "branches", operation_id: "cleanup-keep" },
  ]);
  assert.equal(surface.readBranchCleanupState("branches").stage, "running");
});

// SPEC repository-browser-window FR-084 to FR-086: the dialog only
// offers what the check let through and says why the rest stays.
test("a checked cleanup lists what goes and what stays, and offers no way to drop changes", async () => {
  const surfaceModule = await loadBranchesCleanupSurfaceForTest();
  const { surface, sent, dialogEl } = mountCleanupSurface(surfaceModule);
  const button = label => Array.from(dialogEl.querySelectorAll("button")).find(node => node.textContent === label);
  const kept = [{ branch: "work/issue-13", reason: "Its worktree has 2 uncommitted changes" }];
  surface.openCheckedCleanup("repository-screen", {
    base: "develop", ready: [{ branch: "work/issue-12", pushed: true }, { branch: "work/issue-9", pushed: false }], kept,
  });
  assert.match(dialogEl.textContent, /Delete 2 selected branches, each with its worktree/);
  assert.match(dialogEl.querySelector("[data-cleanup-kept]").textContent, /work\/issue-13.*2 uncommitted changes/);
  assert.doesNotMatch(dialogEl.textContent, /discard/i);
  const [remote, force] = dialogEl.querySelectorAll('input[type="checkbox"]');
  assert.equal(remote.checked, false, "the branch on GitHub stays unless it is ticked");
  assert.equal(force.checked, false);
  button("Run cleanup").click();
  assert.equal(sent.length, 1);
  assert.deepEqual([sent[0].kind, sent[0].id, sent[0].branches, sent[0].delete_remote],
    ["run_branch_cleanup", "repository-screen", ["work/issue-12", "work/issue-9"], false]);

  surface.openCheckedCleanup("nothing-ready", { base: "develop", ready: [], kept });
  assert.equal(dialogEl.querySelector("h2").textContent, "Nothing can be cleaned up");
  assert.ok(!button("Run cleanup"), "there is nothing to run");
});

test("Issue #4433: a cleanup run is tagged with an operation id", async () => {
  const surfaceModule = await loadBranchesCleanupSurfaceForTest();
  const windowId = "branches-1";
  const { surface, sent, dialogEl } = mountCleanupSurface(surfaceModule);

  surface.openWorkspaceCleanup(
    { branch: "work/old", remote_delete_available: false },
    windowId,
  );
  Array.from(dialogEl.querySelectorAll("button"))
    .find((button) => button.textContent === "Run cleanup")
    .click();

  assert.equal(sent.length, 1);
  assert.equal(sent[0].kind, "run_branch_cleanup");
  assert.equal(typeof sent[0].operation_id, "string");
  assert.ok(sent[0].operation_id.length > 0);
});

test("Issue #4433: losing the connection mid-cleanup does not fake a failure", async () => {
  const surfaceModule = await loadBranchesCleanupSurfaceForTest();
  const windowId = "branches-1";
  const { surface, sent, dialogEl } = mountCleanupSurface(surfaceModule);

  surface.openWorkspaceCleanup(
    { branch: "work/old", remote_delete_available: false },
    windowId,
  );
  Array.from(dialogEl.querySelectorAll("button"))
    .find((button) => button.textContent === "Run cleanup")
    .click();
  const operationId = sent[0].operation_id;

  surface.markRunningBranchCleanupsInterrupted();

  assert.equal(
    dialogEl.querySelector("h2").textContent,
    "Cleaning up branches",
    "a disconnect must not flip the modal to a cleanup result",
  );
  assert.doesNotMatch(dialogEl.textContent, /Connection lost/);
  assert.match(dialogEl.textContent, /Reconnecting/);

  // On reconnect the client re-subscribes to the operation it started.
  sent.length = 0;
  surface.syncRunningBranchCleanups();
  assert.deepEqual(sent, [
    { kind: "sync_branch_cleanup", id: windowId, operation_id: operationId },
  ]);

  // The replayed result lands normally and clears the reconnect notice.
  surface.applyBranchCleanupReceiveEvent({
    kind: "branch_cleanup_result",
    id: windowId,
    operation_id: operationId,
    results: [
      {
        branch: "work/old",
        execution_branch: "work/old",
        status: "success",
        message: "Deleted local branch",
      },
    ],
  });
  assert.equal(dialogEl.querySelector("h2").textContent, "Cleanup result");
  assert.match(dialogEl.textContent, /Deleted local branch/);
});

test("Issue #4433: a superseded operation's events are ignored", async () => {
  const surfaceModule = await loadBranchesCleanupSurfaceForTest();
  const windowId = "branches-1";
  const { surface, sent, dialogEl } = mountCleanupSurface(surfaceModule);

  surface.openWorkspaceCleanup(
    { branch: "work/old", remote_delete_available: false },
    windowId,
  );
  Array.from(dialogEl.querySelectorAll("button"))
    .find((button) => button.textContent === "Run cleanup")
    .click();

  surface.applyBranchCleanupReceiveEvent({
    kind: "branch_cleanup_result",
    id: windowId,
    operation_id: "a-previous-run",
    results: [
      {
        branch: "work/stale",
        execution_branch: "work/stale",
        status: "failed",
        message: "Stale failure from a previous cleanup",
      },
    ],
  });

  assert.equal(
    dialogEl.querySelector("h2").textContent,
    "Cleaning up branches",
    "a result from a superseded operation must not replace the running view",
  );
  assert.doesNotMatch(dialogEl.textContent, /Stale failure/);
  void sent;
});

test("Issue #4433: closing a finished cleanup releases its backend status", async () => {
  const surfaceModule = await loadBranchesCleanupSurfaceForTest();
  const windowId = "branches-1";
  const { surface, sent, dialogEl } = mountCleanupSurface(surfaceModule);

  surface.openWorkspaceCleanup(
    { branch: "work/old", remote_delete_available: false },
    windowId,
  );
  Array.from(dialogEl.querySelectorAll("button"))
    .find((button) => button.textContent === "Run cleanup")
    .click();
  const operationId = sent[0].operation_id;

  surface.applyBranchCleanupReceiveEvent({
    kind: "branch_cleanup_result",
    id: windowId,
    operation_id: operationId,
    results: [],
  });

  sent.length = 0;
  Array.from(dialogEl.querySelectorAll("button"))
    .find((button) => button.textContent === "Close")
    .click();

  assert.deepEqual(sent, [
    {
      kind: "clear_branch_cleanup_status",
      id: windowId,
      operation_id: operationId,
    },
  ]);
});

test("Issue #4433: an interrupted cleanup can still be dismissed by the user", async () => {
  const surfaceModule = await loadBranchesCleanupSurfaceForTest();
  const windowId = "branches-1";
  const { surface, sent, dialogEl } = mountCleanupSurface(surfaceModule);

  surface.openWorkspaceCleanup(
    { branch: "work/old", remote_delete_available: false },
    windowId,
  );
  Array.from(dialogEl.querySelectorAll("button"))
    .find((button) => button.textContent === "Run cleanup")
    .click();
  surface.markRunningBranchCleanupsInterrupted();

  const dismiss = Array.from(dialogEl.querySelectorAll("button")).find(
    (button) => button.textContent === "Close",
  );
  assert.ok(dismiss, "an interrupted cleanup must offer a way out of the modal");
  dismiss.click();
  assert.equal(surface.readBranchCleanupState(windowId).open, false);
  void sent;
});

test("Issue #4433: a reloaded client adopts a cleanup it never started", async () => {
  const surfaceModule = await loadBranchesCleanupSurfaceForTest();
  const windowId = "branches-1";
  const { surface, dialogEl } = mountCleanupSurface(surfaceModule);

  // A WebView reload wipes the page state, so the backend replays the live
  // operation on the initial sync and the client has nothing to match it to.
  surface.applyBranchCleanupReceiveEvent({
    kind: "branch_cleanup_progress",
    id: windowId,
    operation_id: "op-from-before-the-reload",
    branch: "work/old",
    execution_branch: "work/old",
    index: 1,
    total: 2,
    phase: "running",
    message: "Removing work/old",
  });

  assert.equal(dialogEl.querySelector("h2").textContent, "Cleaning up branches");
  assert.match(dialogEl.textContent, /Cleaning 1 of 2: work\/old/);
  assert.equal(
    surface.readBranchCleanupState(windowId).operationId,
    "op-from-before-the-reload",
  );
});

test("Issue #4433: late progress does not reopen a finished cleanup", async () => {
  const surfaceModule = await loadBranchesCleanupSurfaceForTest();
  const windowId = "branches-1";
  const { surface, dialogEl } = mountCleanupSurface(surfaceModule);
  const operationId = "op-1";

  surface.applyBranchCleanupReceiveEvent({
    kind: "branch_cleanup_result",
    id: windowId,
    operation_id: operationId,
    results: [
      {
        branch: "work/old",
        execution_branch: "work/old",
        status: "success",
        message: "Deleted local branch",
      },
    ],
  });
  assert.equal(dialogEl.querySelector("h2").textContent, "Cleanup result");

  surface.applyBranchCleanupReceiveEvent({
    kind: "branch_cleanup_progress",
    id: windowId,
    operation_id: operationId,
    branch: "work/old",
    execution_branch: "work/old",
    index: 1,
    total: 1,
    phase: "running",
    message: "Removing work/old",
  });

  assert.equal(
    dialogEl.querySelector("h2").textContent,
    "Cleanup result",
    "a progress frame that arrives after the result must not rewind the modal",
  );
});


test("cleanup snapshots own received data and release closed window state", async () => {
  const surfaceModule = await loadBranchesCleanupSurfaceForTest();
  const windowId = "workspace-immutable";
  const { surface, dialogEl } = mountCleanupSurface(surfaceModule);
  const results = [{ branch: "work/old", status: "success", message: "Original result" }];
  surface.applyBranchCleanupReceiveEvent({
    kind: "branch_cleanup_result", id: windowId, operation_id: "immutable-op", results,
  });
  const previous = surface.readBranchCleanupState(windowId);
  assert.ok(Object.isFrozen(previous));
  assert.ok(Object.isFrozen(previous.results[0]));
  results[0].message = "Mutated payload";
  assert.match(dialogEl.textContent, /Original result/);
  assert.doesNotMatch(dialogEl.textContent, /Mutated payload/);
  surface.closeBranchCleanupModal(windowId);
  assert.equal(previous.stage, "result", "old snapshots remain stable after a transition");
  assert.equal(surface.readBranchCleanupState(windowId).open, false);
  surface.applyBranchCleanupReceiveEvent({
    kind: "branch_cleanup_result", id: "other-owner", operation_id: "other-op", results: [],
  });
  const activeHeading = dialogEl.querySelector("h2");
  surface.clearBranchCleanupForWindow(windowId);
  assert.equal(surface.readBranchCleanupState(windowId), null);
  assert.equal(dialogEl.querySelector("h2"), activeHeading, "unrelated removal does not rebuild the active dialog");
});

test("a refused request ends only the cleanup that is running for it", async () => {
  const surfaceModule = await loadBranchesCleanupSurfaceForTest();
  const { surface, dialogEl } = mountCleanupSurface(surfaceModule);
  const refuse = id => surface.applyBranchCleanupReceiveEvent({ kind: "branch_error", id, message: "<b>Cleanup failed</b>" });

  refuse("branches");
  assert.equal(surface.readBranchCleanupState("branches"), null, "an error for no run opens nothing");

  surface.openWorkspaceCleanup([{ branch: "work/old" }, { branch: "work/older" }], "branches");
  refuse("branches");
  assert.equal(surface.readBranchCleanupState("branches").stage, "confirm", "an unanswered dialog stays");
  Array.from(dialogEl.querySelectorAll("button"))
    .find(button => button.textContent === "Run cleanup").click();
  refuse("other");
  assert.equal(surface.readBranchCleanupState("branches").stage, "running");
  refuse("branches");
  assert.deepEqual(surface.readBranchCleanupState("branches").results.map(({ branch, status }) => [branch, status]),
    [["work/old", "failed"], ["work/older", "failed"]]);
  assert.match(dialogEl.textContent, /<b>Cleanup failed<\/b>/);
  assert.equal(dialogEl.querySelector("b"), null, "a message is text, never markup");
});
