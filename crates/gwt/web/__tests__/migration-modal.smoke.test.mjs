// SPEC-1934 US-6 DOM smoke test for the Migration confirmation modal renderer.
// Mounts the modal markup from index.html in a linkedom Document and asserts
// the renderer paints the correct body for each stage (confirm / running /
// error). Mirrors branch-cleanup.smoke.test.mjs.

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { parseHTML } from "linkedom";

import { renderMigrationModal } from "../migration-modal.js";

const here = dirname(fileURLToPath(import.meta.url));
const indexHtmlPath = resolve(here, "..", "index.html");
const indexHtml = readFileSync(indexHtmlPath, "utf8");

const originalWindow = globalThis.window;
test.afterEach(() => { globalThis.window = originalWindow; });

function mount() {
  const { document } = parseHTML(indexHtml);
  globalThis.window = document.defaultView;
  const modalEl = document.getElementById("migration-modal");
  assert.ok(modalEl, "expected #migration-modal in index.html");
  const dialogEl = modalEl.querySelector(".modal-shell");
  assert.ok(
    dialogEl,
    "expected #migration-modal to contain a .modal-shell child",
  );
  const createNode = (tagName, className, textContent) => {
    const node = document.createElement(tagName);
    if (className) node.className = className;
    if (textContent !== undefined) node.textContent = textContent;
    return node;
  };
  return { document, modalEl, dialogEl, createNode };
}

function makeState(overrides = {}) {
  return {
    migrationModal: {
      open: true,
      stage: "confirm",
      tabId: "tab-1",
      projectRoot: "/Users/akiojin/Workbench/gwt",
      branch: "develop",
      hasDirty: false,
      lockedWorktrees: [],
      hasSubmodules: false,
      phase: "confirm",
      percent: 0,
      message: "",
      recovery: "",
      ...overrides,
    },
  };
}

const noop = () => {};

test("closed migration modal: clears dialog and removes .open", () => {
  const { modalEl, dialogEl, createNode } = mount();
  modalEl.classList.add("open");
  dialogEl.appendChild(createNode("div", "stale", "leftover"));

  renderMigrationModal({
    modalEl,
    dialogEl,
    state: { migrationModal: { open: false } },
    createNode,
    onMigrate: noop,
    onClose: noop,
  });

  assert.equal(modalEl.classList.contains("open"), false);
  assert.equal(dialogEl.firstChild, null);
});

test("confirm stage says what changes, and offers the change or leaving (SPEC-1934 FR-032 / FR-064)", () => {
  const { modalEl, dialogEl, createNode } = mount();
  const pressed = [];
  renderMigrationModal({
    modalEl,
    dialogEl,
    state: makeState(),
    createNode,
    onMigrate: () => pressed.push("change"),
    onLeave: () => pressed.push("leave"),
    onClose: noop,
  });

  assert.equal(modalEl.classList.contains("open"), true);
  assert.match(
    dialogEl.textContent,
    /Change how this folder is laid out/,
    "header should be present",
  );
  assert.match(dialogEl.textContent, /\/Users\/akiojin\/Workbench\/gwt/);
  assert.match(dialogEl.textContent, /into the folder “develop”/);
  assert.match(dialogEl.textContent, /no agent starts in this project/);
  assert.doesNotMatch(dialogEl.textContent, /Bare|Worktree|Normal Git|Migrat/);
  const buttons = dialogEl.querySelectorAll("button");
  const labels = Array.from(buttons).map((b) => b.textContent);
  assert.deepEqual(
    labels,
    ["Not now", "Change the layout"],
    "nothing goes on without the change",
  );
  for (const button of buttons) button.click();
  assert.deepEqual(pressed, ["leave", "change"]);
});

test("confirm stage disables the change, and only that, when locked worktrees are present", () => {
  const { modalEl, dialogEl, createNode } = mount();
  renderMigrationModal({
    modalEl,
    dialogEl,
    state: makeState({ lockedWorktrees: ["/repo/wt one", "/repo/$b"] }),
    createNode,
    onMigrate: noop,
    onClose: noop,
  });

  const buttons = Array.from(dialogEl.querySelectorAll("button"));
  const migrate = buttons.find((b) => b.textContent === "Change the layout");
  assert.ok(migrate, "the change must be offered");
  assert.equal(migrate.disabled, true);
  assert.equal(buttons.find((b) => b.textContent === "Not now").disabled, false);
  // Which folders, and what to do about them.
  assert.equal(dialogEl.querySelector(".migration-modal-locked pre").textContent,
    'git worktree unlock "/repo/wt one"\ngit worktree unlock "/repo/\\$b"');
  assert.match(dialogEl.textContent, /locked 2 work folders.*reload this page/s);
});

test("running stage shows phase label and progress bar", () => {
  const { modalEl, dialogEl, createNode } = mount();
  renderMigrationModal({
    modalEl,
    dialogEl,
    state: makeState({ stage: "running", phase: "bareify", percent: 42 }),
    createNode,
    onMigrate: noop,
    onClose: noop,
  });

  assert.match(dialogEl.textContent, /Changing how the folder is laid out/);
  assert.match(dialogEl.textContent, /Moving Git's records/);
  const progress = dialogEl.querySelector("progress");
  assert.ok(progress, "progress bar present");
  assert.equal(Number(progress.getAttribute("value")), 42);
});

test("error stage exposes the failing phase, message, and recovery hint", () => {
  const { modalEl, dialogEl, createNode } = mount();
  renderMigrationModal({
    modalEl,
    dialogEl,
    state: makeState({
      stage: "error",
      phase: "worktrees",
      message: "git worktree add failed",
      recovery: "rolled_back",
    }),
    createNode,
    onMigrate: noop,
    onClose: noop,
  });

  assert.match(dialogEl.textContent, /The layout could not change/);
  assert.match(dialogEl.textContent, /Making a folder for each branch/);
  assert.match(dialogEl.textContent, /git worktree add failed/);
  assert.match(dialogEl.textContent, /put back as it was/);
  const buttons = dialogEl.querySelectorAll("button");
  assert.equal(buttons.length, 1, "only Close button");
  assert.equal(buttons[0].textContent, "Close");
});

test("error stage Close button invokes onClose without flipping migration_pending (SPEC-1934 US-7 / FR-032)", () => {
  const { modalEl, dialogEl, createNode } = mount();
  let closed = 0;
  renderMigrationModal({
    modalEl,
    dialogEl,
    state: makeState({
      stage: "error",
      phase: "worktrees",
      message: "boom",
      recovery: "rolled_back",
    }),
    createNode,
    onMigrate: noop,
    onClose: () => {
      closed += 1;
    },
  });

  const close = Array.from(dialogEl.querySelectorAll("button")).find(
    (b) => b.textContent === "Close",
  );
  assert.ok(close, "Close button must exist on the error stage");
  close.dispatchEvent(new modalEl.ownerDocument.defaultView.Event("click", { bubbles: true }));
  assert.equal(
    closed,
    1,
    "Close routes through onClose (UI-only dismiss); no skip/quit fan-out",
  );
});

test("running and error stages expose selectable DOM text without overlay copy shim", () => {
  const { modalEl, dialogEl, createNode } = mount();
  renderMigrationModal({
    modalEl,
    dialogEl,
    state: makeState({ stage: "running", phase: "bareify", percent: 42 }),
    createNode,
    onMigrate: noop,
    onClose: noop,
  });

  assert.match(dialogEl.textContent, /Moving Git's records/);
  assert.ok(
    dialogEl.querySelector(".migration-modal-phase-label"),
    "running phase label must be plain DOM text for native WebView selection",
  );
  assert.equal(
    dialogEl.querySelector(".overlay-copy-button"),
    null,
    "migration modal must not install the terminal overlay copy shim",
  );

  renderMigrationModal({
    modalEl,
    dialogEl,
    state: makeState({
      stage: "error",
      phase: "worktrees",
      message: "git worktree add failed",
      recovery: "rolled_back",
    }),
    createNode,
    onMigrate: noop,
    onClose: noop,
  });

  const errorMessage = dialogEl.querySelector(".migration-modal-error-message");
  assert.ok(errorMessage, "error message must render as a DOM text node");
  assert.equal(errorMessage.textContent, "git worktree add failed");
  assert.equal(
    dialogEl.querySelector(".overlay-copy-button"),
    null,
    "error modal must rely on native selection instead of an overlay copy shim",
  );
});

test("migration progress batches frames while modal lifecycle and actions stay synchronous", async t => {
  const { document, modalEl, dialogEl, createNode } = mount();
  const previousDocument = globalThis.document;
  globalThis.document = document;
  t.after(() => { globalThis.document = previousDocument; });
  const source = readFileSync(resolve(here, '../project-shell-surface.js'), 'utf8')
    .replace('renderMigrationModalView({', 'renders++; renderMigrationModalView({')
    .concat('\nexport let renders = 0;')
    .replace(/from "\/(.*?)"/g, (_, name) => `from "${new URL(`../${name}`, import.meta.url).href}"`);
  const shell = await import(`data:text/javascript;base64,${Buffer.from(source).toString('base64')}`);
  const frames = new Set();
  const flush = () => { for (const callback of [...frames]) { frames.delete(callback); callback(); } };
  const sent = [];
  let left = 0;
  const controller = shell.createProjectShellSurface({
    send: message => {
      if (message.kind === 'start_migration') {
        assert.equal(dialogEl.querySelector('button'), null, 'the choice disappears before send');
        assert.equal(dialogEl.getAttribute('aria-busy'), 'true');
      }
      sent.push(message);
    },
    createNode,
    onLeaveProject: () => { left += 1; },
    windowCatalogModel: { subscribeFrame: () => () => {} },
    migrationModal: modalEl, migrationDialog: dialogEl,
    scheduleFrame: callback => { frames.add(callback); return () => frames.delete(callback); },
  });
  t.after(() => controller.dispose());
  const detected = { kind: 'migration_detected', tab_id: 'tab-1', project_root: '/repo' };
  const progress = percent => ({ kind: 'migration_progress', tab_id: 'tab-1', phase: 'bareify', percent });
  controller.applyMigrationReceiveEvent(detected);
  assert.ok(modalEl.classList.contains('open'));
  dialogEl.querySelector('button').click();
  assert.equal(left, 1, 'Not now leaves the page');
  assert.deepEqual(sent, [], 'and the project stays unchanged and asks again');
  assert.ok(modalEl.classList.contains('open'));
  left = 0;
  dialogEl.querySelector('.primary').click();
  assert.deepEqual(sent, [{ kind: 'start_migration', tab_id: 'tab-1' }]);
  assert.equal(dialogEl.querySelector('button'), null);
  assert.equal(dialogEl.getAttribute('aria-busy'), 'true');
  const initialRenders = shell.renders;
  flush();
  assert.equal(shell.renders, initialRenders, 'pending frame must not repeat synchronous stage rendering');
  const progressBar = dialogEl.querySelector('progress');
  assert.equal(dialogEl.querySelector('#' + progressBar.getAttribute('aria-labelledby')).textContent, 'Checking the folder');
  const before = dialogEl.innerHTML;
  for (let percent = 1; percent <= 50; percent += 1) controller.applyMigrationReceiveEvent(progress(percent));
  controller.applyMigrationReceiveEvent({ ...progress(99), tab_id: 'unrelated' });
  assert.equal(dialogEl.innerHTML, before, 'running progress waits for the frame');
  assert.equal(frames.size, 1);
  flush();
  assert.equal(shell.renders, initialRenders + 1);
  assert.ok(dialogEl.querySelector('progress') === progressBar, 'progress updates preserve the labelled progress element');
  assert.equal(progressBar.getAttribute('value'), '50');
  assert.match(dialogEl.textContent, /Moving Git's records/);
  controller.applyMigrationReceiveEvent(progress(60));
  controller.applyMigrationReceiveEvent({ kind: 'migration_error', tab_id: 'tab-1', message: 'Failure' });
  assert.match(dialogEl.textContent, /Failure/);
  const errorRenders = shell.renders;
  flush();
  assert.equal(shell.renders, errorRenders);
  dialogEl.querySelector('button').click();
  assert.equal(modalEl.classList.contains('open'), false);
  controller.applyMigrationReceiveEvent(detected);
  dialogEl.querySelector('.primary').click();
  controller.applyMigrationReceiveEvent(progress(70));
  controller.applyMigrationReceiveEvent({ kind: 'migration_done', tab_id: 'tab-1' });
  assert.equal(modalEl.classList.contains('open'), false);
  flush();
  assert.equal(modalEl.classList.contains('open'), false);
  controller.applyMigrationReceiveEvent(detected);
  dialogEl.querySelector('.primary').click();
  controller.applyMigrationReceiveEvent(progress(80));
  controller.dispose();
  assert.equal(left, 0);
  assert.equal(frames.size, 0, 'dispose cancels pending presentation');
});
