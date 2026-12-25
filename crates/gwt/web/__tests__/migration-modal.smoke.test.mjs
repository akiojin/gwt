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

test("confirm stage paints title, project root, and an Accept-only action button (SPEC-1934 US-7 / FR-032)", () => {
  const { modalEl, dialogEl, createNode } = mount();
  renderMigrationModal({
    modalEl,
    dialogEl,
    state: makeState(),
    createNode,
    onMigrate: noop,
    onClose: noop,
  });

  assert.equal(modalEl.classList.contains("open"), true);
  assert.match(
    dialogEl.textContent,
    /Migrate to Bare \+ Worktree layout/,
    "header should be present",
  );
  assert.match(dialogEl.textContent, /gwt/);
  const buttons = dialogEl.querySelectorAll("button");
  assert.equal(buttons.length, 1, "Accept-only: Migrate is the sole action");
  const labels = Array.from(buttons).map((b) => b.textContent);
  assert.deepEqual(
    labels,
    ["Migrate"],
    "Skip / Quit buttons must not be rendered",
  );
});

test("confirm stage disables Migrate when locked worktrees are present", () => {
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
  const migrate = buttons.find((b) => b.textContent === "Migrate");
  assert.ok(migrate, "Migrate button must exist");
  assert.equal(migrate.disabled, true);
  // Which folders, and what to do about them: the dialog has no other way out.
  assert.equal(dialogEl.querySelector(".migration-modal-locked pre").textContent,
    'git worktree unlock "/repo/wt one"\ngit worktree unlock "/repo/\\$b"');
  assert.match(dialogEl.textContent, /2 worktrees are locked.*reload this page/s);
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

  assert.match(dialogEl.textContent, /Migrating repository/);
  assert.match(dialogEl.textContent, /Building bare repository/);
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

  assert.match(dialogEl.textContent, /Migration failed/);
  assert.match(dialogEl.textContent, /Setting up worktrees/);
  assert.match(dialogEl.textContent, /git worktree add failed/);
  assert.match(dialogEl.textContent, /rolled back/);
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

  assert.match(dialogEl.textContent, /Building bare repository/);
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
  const controller = shell.createProjectShellSurface({
    send: message => {
      if (message.kind === 'start_migration') {
        assert.equal(dialogEl.querySelector('button'), null, 'Migrate disappears before send');
        assert.equal(dialogEl.getAttribute('aria-busy'), 'true');
      }
      sent.push(message);
    },
    createNode,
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
  assert.deepEqual(sent, [{ kind: 'start_migration', tab_id: 'tab-1' }]);
  assert.equal(dialogEl.querySelector('button'), null);
  assert.equal(dialogEl.getAttribute('aria-busy'), 'true');
  const initialRenders = shell.renders;
  flush();
  assert.equal(shell.renders, initialRenders, 'pending frame must not repeat synchronous stage rendering');
  const progressBar = dialogEl.querySelector('progress');
  assert.equal(dialogEl.querySelector('#' + progressBar.getAttribute('aria-labelledby')).textContent, 'Validating workspace');
  const before = dialogEl.innerHTML;
  for (let percent = 1; percent <= 50; percent += 1) controller.applyMigrationReceiveEvent(progress(percent));
  controller.applyMigrationReceiveEvent({ ...progress(99), tab_id: 'unrelated' });
  assert.equal(dialogEl.innerHTML, before, 'running progress waits for the frame');
  assert.equal(frames.size, 1);
  flush();
  assert.equal(shell.renders, initialRenders + 1);
  assert.ok(dialogEl.querySelector('progress') === progressBar, 'progress updates preserve the labelled progress element');
  assert.equal(progressBar.getAttribute('value'), '50');
  assert.match(dialogEl.textContent, /Building bare repository/);
  controller.applyMigrationReceiveEvent(progress(60));
  controller.applyMigrationReceiveEvent({ kind: 'migration_error', tab_id: 'tab-1', message: 'Failure' });
  assert.match(dialogEl.textContent, /Failure/);
  const errorRenders = shell.renders;
  flush();
  assert.equal(shell.renders, errorRenders);
  dialogEl.querySelector('button').click();
  assert.equal(modalEl.classList.contains('open'), false);
  controller.applyMigrationReceiveEvent(detected);
  dialogEl.querySelector('button').click();
  controller.applyMigrationReceiveEvent(progress(70));
  controller.applyMigrationReceiveEvent({ kind: 'migration_done', tab_id: 'tab-1' });
  assert.equal(modalEl.classList.contains('open'), false);
  flush();
  assert.equal(modalEl.classList.contains('open'), false);
  controller.applyMigrationReceiveEvent(detected);
  dialogEl.querySelector('button').click();
  controller.applyMigrationReceiveEvent(progress(80));
  controller.dispose();
  assert.equal(frames.size, 0, 'dispose cancels pending presentation');
});
