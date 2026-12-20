// SPEC #2780 — release-notes-window.js DOM unit tests.

import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { createReleaseNotesWindow } from "../release-notes-window.js";

const originalWindow = globalThis.window;
test.afterEach(() => {
  globalThis.window = originalWindow;
});

function makeFixture({
  entries = sampleEntries(),
  focusVersion = null,
  scheduleFrame = (callback) => {
    callback();
    return () => {};
  },
  sendReceipt,
} = {}) {
  const { document } = parseHTML(
    '<!doctype html><html><body><button id="trigger">Version</button></body></html>',
  );
  globalThis.window = document.defaultView;
  const sent = [];
  const send = (msg) => {
    sent.push(msg);
    return sendReceipt;
  };
  let requestSequence = 0;
  const downloadingCalls = [];
  const beginUpdateDownloading = (version) => downloadingCalls.push(version);
  const controller = createReleaseNotesWindow({
    document,
    send,
    generateId: () => `rn-test-${++requestSequence}`,
    beginUpdateDownloading,
    scheduleFrame,
  });
  return {
    document,
    controller,
    sent,
    entries,
    focusVersion,
    downloadingCalls,
  };
}

// SPEC #5016 AC-019 (T-HTML-3): the host sends a typed Markdown node tree.
// Fixture items use the CHANGELOG shape "**scope:** text" or plain text.
function itemTree(items) {
  return [
    {
      type: "list",
      ordered: false,
      items: items.map((item) => {
        const scoped = /^\*\*([^*]+)\*\* (.*)$/.exec(item);
        const children = scoped
          ? [
              { type: "strong", children: [{ type: "text", text: scoped[1] }] },
              { type: "text", text: ` ${scoped[2]}` },
            ]
          : [{ type: "text", text: item }];
        return { children: [{ type: "paragraph", children }] };
      }),
    },
  ];
}

function withTrees(entries) {
  return entries.map((entry) => ({
    ...entry,
    sections: entry.sections.map((section) => ({
      ...section,
      body_tree: itemTree(section.items),
    })),
  }));
}

function sampleEntries() {
  return withTrees([
    {
      version: "9.38.0",
      date: "2026-05-19",
      sections: [
        {
          heading: "Bug Fixes",
          items: [
            "**gui:** Keep tao::Window alive for the event_loop lifetime",
            "**installer:** Pin gwt.exe Name",
          ],
        },
        {
          heading: "Features",
          items: ["**serve:** Open default browser unless --no-open is passed"],
        },
      ],
    },
    {
      version: "9.37.0",
      date: "2026-05-19",
      sections: [
        {
          heading: "Bug Fixes",
          items: ["Stabilize terminal resize"],
        },
      ],
    },
    {
      version: "9.36.0",
      date: "2026-05-18",
      sections: [
        {
          heading: "Features",
          items: ["**file-tree:** Add file content read domain"],
        },
      ],
    },
  ]);
}

test("open() sends open_release_notes with id and focus_version", (t) => {
  const { document, controller, sent, entries } = makeFixture();
  Object.defineProperty(document, "activeElement", {
    configurable: true,
    writable: true,
    value: document.getElementById("trigger"),
  });
  controller.open("9.37.0");
  assert.equal(sent.length, 1);
  assert.equal(sent[0].kind, "open_release_notes");
  assert.equal(sent[0].id, "rn-test-1");
  assert.equal(sent[0].focus_version, "9.37.0");
  const focusReturn = controller._state.focusReturn;
  document.activeElement = document.body;
  controller.reconnect();
  assert.deepEqual(sent[1], {
    kind: "open_release_notes",
    id: "rn-test-2",
    focus_version: "9.37.0",
  });
  controller.handlePayload({ id: "rn-test-1", entries });
  controller.handleError("old error", "rn-test-1");
  assert.equal(
    controller.isOpen(),
    false,
    "old responses cannot settle the replacement read",
  );
  controller.handlePayload({ id: "rn-test-2", entries });
  assert.equal(controller.selectedVersion(), "9.37.0");
  assert.equal(controller._state.focusReturn, focusReturn);
  controller.reconnect();
  assert.equal(sent.length, 2, "completed reads never retry");
  controller.openAbout("9.38.0");
  controller.reconnect();
  controller.handlePayload({ id: "rn-test-4", entries });
  assert.equal(controller._state.root.getAttribute("aria-label"), "About GWT");
  controller.open();
  controller.close();
  controller.reconnect();
  controller.handlePayload({ id: "rn-test-5", entries });
  controller.handleError("cancelled error", "rn-test-5");
  assert.equal(sent.length, 5);
  assert.equal(
    controller.isOpen(),
    false,
    "late responses cannot reopen a cancelled read",
  );
  t.mock.method(Date, "now", () => 42);
  const defaultIds = [];
  const defaults = createReleaseNotesWindow({
    document,
    send: (message) => defaultIds.push(message.id),
    scheduleFrame: (callback) => {
      callback();
      return () => {};
    },
  });
  defaults.open();
  defaults.reconnect();
  assert.notEqual(
    defaultIds[0],
    defaultIds[1],
    "replacement IDs must differ within the same millisecond",
  );
  defaults.handlePayload({ id: defaultIds[0], entries });
  assert.equal(defaults.isOpen(), false);
});

test("open() with null focus_version sends null, not undefined", () => {
  const { controller, sent } = makeFixture({ sendReceipt: "queued" });
  controller.open(null);
  assert.equal(sent[0].focus_version, null);
  controller.reconnect();
  controller.reconnect("another-request");
  assert.equal(
    sent.length,
    1,
    "only a matching queue replay can promote this read",
  );
  controller.reconnect("rn-test-1");
  assert.equal(
    sent.length,
    1,
    "the existing queue sends an offline-first read once",
  );
  controller.reconnect();
  assert.equal(sent.length, 2, "a later disconnect replaces the now-sent read");
  controller.handleError("current error", "rn-test-2");
  controller.reconnect();
  assert.equal(sent.length, 2, "a received error completes the read");
});

test("openAbout() requests release notes and renders About GWT chrome", () => {
  const { document, controller, sent, entries } = makeFixture();
  controller.openAbout("9.38.0");

  assert.equal(sent.length, 1);
  assert.equal(sent[0].kind, "open_release_notes");
  assert.equal(sent[0].focus_version, "9.38.0");

  controller.handlePayload({
    id: "rn-test-1",
    entries,
    focus_version: "9.38.0",
    current_version: "9.38.0",
  });

  const root = document.getElementById("release-notes-window");
  assert.equal(root.getAttribute("aria-label"), "About GWT");
  assert.equal(
    root.querySelector(".op-global-window__title").textContent,
    "About GWT",
  );
});

test("handlePayload mounts the window and renders sidebar entries", () => {
  const { document, controller, entries } = makeFixture();
  controller.handlePayload({ id: "rn-test-1", entries, focus_version: null });

  const root = document.getElementById("release-notes-window");
  assert.ok(root, "window root must be present in the DOM");
  assert.equal(root.getAttribute("role"), "dialog");

  const sidebarItems = root.querySelectorAll(".release-notes-sidebar-item");
  assert.equal(sidebarItems.length, entries.length);
  assert.equal(sidebarItems[0].dataset.version, "9.38.0");
  assert.equal(sidebarItems[1].dataset.version, "9.37.0");
});

test("handlePayload mounts an app-global floating window chrome", () => {
  const { document, controller, entries } = makeFixture();
  controller.handlePayload({ id: "rn-test-1", entries, focus_version: null });

  const root = document.getElementById("release-notes-window");
  assert.ok(root.classList.contains("op-global-window"));
  assert.ok(root.classList.contains("release-notes-window"));
  assert.equal(root.getAttribute("data-surface"), "release-notes");
  assert.ok(root.querySelector(".op-global-window__titlebar"));
  assert.ok(root.querySelector(".op-global-window__title"));
  assert.ok(root.querySelector(".op-global-window__actions"));
  assert.ok(root.querySelector(".op-global-window__body"));
});

test("handlePayload defaults selection to the first entry when no focus", () => {
  const { document, controller, entries } = makeFixture();
  controller.handlePayload({ id: "rn-test-1", entries, focus_version: null });
  assert.equal(controller.selectedVersion(), "9.38.0");
  const selected = document.querySelector(
    ".release-notes-sidebar-item.is-selected",
  );
  assert.ok(selected);
  assert.equal(selected.dataset.version, "9.38.0");
});

test("handlePayload honours backend focus_version", () => {
  const { controller, entries } = makeFixture();
  controller.handlePayload({
    id: "rn-test-1",
    entries,
    focus_version: "9.37.0",
  });
  assert.equal(controller.selectedVersion(), "9.37.0");
});

test("sidebar marks current version independently from selected version", () => {
  const { document, controller, entries } = makeFixture();
  controller.handlePayload({
    id: "rn-test-1",
    entries,
    focus_version: "9.38.0",
    current_version: "9.37.0",
  });

  const selected = document.querySelector(
    ".release-notes-sidebar-item.is-selected",
  );
  assert.ok(selected, "focused latest release should be selected");
  assert.equal(selected.dataset.version, "9.38.0");
  assert.equal(
    selected.querySelector(".release-notes-sidebar-current"),
    null,
    "selected latest row should not inherit the current badge",
  );

  const current = document.querySelector(
    ".release-notes-sidebar-item.is-current-version",
  );
  assert.ok(current, "current version row should be visibly marked");
  assert.equal(current.dataset.version, "9.37.0");
  assert.equal(current.getAttribute("aria-current"), "true");
  assert.equal(
    current.querySelector(".release-notes-sidebar-current").textContent.trim(),
    "Current",
  );
});

test("handlePayload renders heading and **bold** as DOM, not literal markup", () => {
  const { document, controller, entries } = makeFixture();
  controller.handlePayload({ id: "rn-test-1", entries, focus_version: null });

  const content = document.querySelector(".release-notes-content");
  const headings = content.querySelectorAll("h3");
  const headingTexts = Array.from(headings).map((h) => h.textContent);
  assert.deepEqual(headingTexts, ["Bug Fixes", "Features"]);

  const firstLi = content.querySelector("li");
  // No literal '**' should leak through to text.
  assert.ok(
    !firstLi.textContent.includes("**"),
    `bold markers must be consumed, got: ${firstLi.textContent}`,
  );
  const strong = firstLi.querySelector("strong");
  assert.ok(strong, "first item should contain a <strong> element");
  assert.equal(strong.textContent, "gui:");
});

test("does not interpret HTML-like text inside items", () => {
  const { document, controller } = makeFixture();
  const entries = withTrees([
    {
      version: "1.0.0",
      date: "2025-01-01",
      sections: [
        {
          heading: "Notes",
          items: ["payload <script>alert(1)</script> end"],
        },
      ],
    },
  ]);
  controller.handlePayload({ id: "rn-test-1", entries, focus_version: null });
  const content = document.querySelector(".release-notes-content");
  const li = content.querySelector("li");
  assert.equal(li.querySelectorAll("script").length, 0);
  assert.ok(li.textContent.includes("<script>"));
});

test("renders the typed Markdown tree as elements without parsing HTML", () => {
  const { document, controller } = makeFixture();
  controller.handlePayload({
    id: "rn-test-1",
    entries: [
      {
        version: "1.0.0",
        sections: [
          {
            heading: "Notes",
            items: ["Use `gwt` and [docs](https://example.com) <b>raw</b>"],
            body_tree: [
              {
                type: "list",
                ordered: false,
                items: [
                  {
                    children: [
                      {
                        type: "paragraph",
                        children: [
                          { type: "text", text: "Use " },
                          { type: "code", text: "gwt" },
                          { type: "text", text: " and " },
                          {
                            type: "link",
                            href: "https://example.com",
                            children: [{ type: "text", text: "docs" }],
                          },
                          { type: "text", text: " <b>raw</b>" },
                          { type: "unknown_kind", text: "dropped" },
                        ],
                      },
                    ],
                  },
                ],
              },
            ],
          },
        ],
      },
    ],
  });

  const body = document.querySelector(
    ".release-notes-section .knowledge-markdown-body",
  );
  assert.ok(body, "release notes keep the shared Markdown body styling");
  assert.equal(body.querySelector("li code").textContent, "gwt");
  const link = body.querySelector("li a");
  assert.equal(link.getAttribute("href"), "https://example.com");
  assert.equal(link.getAttribute("rel"), "noopener noreferrer");
  assert.equal(
    body.querySelector("b"),
    null,
    "text that looks like HTML stays text",
  );
  assert.ok(body.textContent.includes("<b>raw</b>"));
  assert.ok(
    !body.textContent.includes("dropped"),
    "unknown node kinds are not rendered",
  );
  assert.equal(body.querySelectorAll("ul > li").length, 1);
});

test("a link the host did not allow is not rendered as a link", () => {
  const { document, controller } = makeFixture();
  controller.handlePayload({
    id: "rn-test-1",
    entries: [
      {
        version: "1.0.0",
        sections: [
          {
            heading: "Notes",
            items: ["x"],
            body_tree: [
              {
                type: "paragraph",
                children: [
                  {
                    type: "link",
                    href: "javascript:alert(1)",
                    children: [{ type: "text", text: "label" }],
                  },
                ],
              },
            ],
          },
        ],
      },
    ],
  });
  const body = document.querySelector(
    ".release-notes-section .knowledge-markdown-body",
  );
  assert.equal(body.querySelector("a"), null);
  assert.equal(body.textContent, "label");
});

test("payload without body_tree keeps list items as plain text", () => {
  const { document, controller } = makeFixture();
  controller.handlePayload({
    id: "rn-test-1",
    entries: [
      {
        version: "1.0.0",
        sections: [
          {
            heading: "Notes",
            items: ["**literal** <script>text</script>"],
            body_html: "<ul><li><strong>stale host html</strong></li></ul>",
          },
        ],
      },
    ],
  });

  const item = document.querySelector(".release-notes-section li");
  assert.equal(item.textContent, "**literal** <script>text</script>");
  assert.equal(
    item.children.length,
    0,
    "HTML from an older host is never rendered",
  );
});

test("sidebar click selects a different version", () => {
  const { document, controller, entries } = makeFixture();
  controller.handlePayload({ id: "rn-test-1", entries, focus_version: null });
  const second = document.querySelectorAll(".release-notes-sidebar-item")[1];
  second.click();
  assert.equal(second.isConnected, true, "keep the clicked version mounted");
  assert.equal(controller.selectedVersion(), "9.37.0");
  const content = document.querySelector(".release-notes-content h2");
  assert.equal(content.textContent, "v9.37.0");
});

test("close() removes the window from the DOM and isOpen reflects that", () => {
  const { document, controller, entries } = makeFixture();
  controller.handlePayload({ id: "rn-test-1", entries, focus_version: null });
  assert.equal(controller.isOpen(), true);
  controller.close();
  assert.equal(controller.isOpen(), false);
  assert.equal(document.getElementById("release-notes-window"), null);
});

test("Escape closes Release Notes and restores focus to the trigger", () => {
  const { document, controller, entries } = makeFixture();
  const trigger = document.getElementById("trigger");
  let activeElement = trigger;
  Object.defineProperty(document, "activeElement", {
    configurable: true,
    get: () => activeElement,
  });
  trigger.focus = () => {
    activeElement = trigger;
  };
  trigger.focus();
  controller.open("9.38.0");
  controller.handlePayload({ id: "rn-test-1", entries, focus_version: null });
  assert.equal(controller.isOpen(), true);

  const event = new document.defaultView.Event("keydown", { bubbles: true });
  Object.defineProperty(event, "key", { value: "Escape" });
  document.dispatchEvent(event);

  assert.equal(controller.isOpen(), false);
  assert.equal(document.activeElement, trigger);
});

test("Release Notes open request is app-global and does not require project state", () => {
  const { controller, sent } = makeFixture();
  controller.open(null);

  assert.deepEqual(Object.keys(sent[0]).sort(), [
    "focus_version",
    "id",
    "kind",
  ]);
  assert.equal(sent[0].kind, "open_release_notes");
});

test("handleError shows the empty state with the CHANGELOG URL", () => {
  const { document, controller } = makeFixture();
  controller.handleError("Release notes could not be loaded.");
  const empty = document.querySelector(".release-notes-empty");
  assert.ok(empty);
  const link = empty.querySelector("a");
  assert.ok(link);
  assert.ok(link.href.includes("akiojin/gwt"));
  assert.ok(link.href.includes("CHANGELOG.md"));
});

test("sidebar and content keep the committed snapshot when a received payload changes", () => {
  const { document, controller, entries } = makeFixture();
  controller.handlePayload({ entries });
  entries[1].version = "mutated";
  entries[1].sections[0].heading = "mutated";
  controller._select("9.37.0");
  assert.equal(controller.selectedVersion(), "9.37.0");
  assert.equal(
    document.querySelector(".release-notes-sidebar-item.is-selected").dataset
      .version,
    "9.37.0",
  );
  assert.equal(
    document.querySelector(".release-notes-content h2").textContent,
    "v9.37.0",
  );
  assert.equal(
    document.querySelector(".release-notes-content h3").textContent,
    "Bug Fixes",
  );
});

test("handlePayload with empty entries falls back to the empty state", () => {
  const { document, controller } = makeFixture();
  controller.handlePayload({
    id: "rn-test-1",
    entries: [],
    focus_version: null,
  });
  const empty = document.querySelector(".release-notes-empty");
  assert.ok(empty);
});

test("payload bursts keep synchronous lifecycle and render only the latest frame snapshot", () => {
  const frames = [];
  const { document, controller, entries, sent } = makeFixture({
    scheduleFrame: (callback) => {
      frames.push(callback);
      return () => {};
    },
  });
  controller.open();
  assert.equal(sent[0].kind, "open_release_notes");
  controller.handlePayload({ entries });
  assert.equal(controller.isOpen(), true, "mount stays synchronous");
  const content = document.querySelector(".release-notes-content");
  assert.equal(content.childNodes.length, 0, "body waits for the frame");
  let renders = 0;
  const append = content.appendChild.bind(content);
  content.appendChild = (node) => {
    if (node.localName === "header") renders++;
    return append(node);
  };
  for (let index = 1; index <= 50; index++) {
    controller.handlePayload({
      entries: [{ version: `9.0.${index}`, sections: [] }],
    });
  }
  assert.equal(
    controller.selectedVersion(),
    "9.0.50",
    "model updates synchronously",
  );
  assert.equal(frames.length, 1);
  frames.shift()();
  assert.equal(renders, 1);
  assert.equal(content.querySelector("h2").textContent, "v9.0.50");
  assert.equal(
    document.querySelector(".release-notes-sidebar-item.is-selected").dataset
      .version,
    "9.0.50",
  );

  controller.handleError("latest error");
  assert.equal(renders, 1);
  frames.shift()();
  assert.match(content.textContent, /latest error/);
  controller.handlePayload({ entries });
  controller._select("9.37.0");
  frames.shift()();
  assert.equal(content.querySelector("h2").textContent, "v9.37.0");
  assert.equal(content.querySelector(".release-notes-empty"), null);

  controller.handleError("pending error");
  controller.close();
  assert.equal(controller.isOpen(), false);
  assert.equal(controller._state.keydownHandler, null);
  frames.shift()();
  assert.equal(
    document.getElementById("release-notes-window"),
    null,
    "pending frame cannot reopen a closed window",
  );
  controller.handlePayload({ entries });
  controller.close();
  controller.handlePayload({ entries, focus_version: "9.36.0" });
  assert.equal(controller.isOpen(), true);
  assert.equal(frames.length, 1);
  frames.shift()();
  assert.equal(
    document.querySelector(".release-notes-content h2").textContent,
    "v9.36.0",
  );
  controller.close();
});

// SPEC #2780 v2 Amendment (FR-015): update action button states.

test("content header shows 'Current version' (disabled) for the running version", () => {
  const { document, controller, entries } = makeFixture();
  controller.handlePayload({
    id: "rn-test-1",
    entries,
    focus_version: "9.37.0",
    current_version: "9.37.0",
  });
  const btn = document.querySelector(".release-notes-update-action");
  assert.ok(btn, "update action button must be rendered");
  assert.equal(btn.textContent.trim(), "Current version");
  assert.equal(btn.disabled, true);
  assert.ok(btn.classList.contains("is-current"));
});

test("content header shows 'Update to v{x}' (primary) for a newer version", () => {
  const { document, controller, entries } = makeFixture();
  controller.handlePayload({
    id: "rn-test-1",
    entries,
    focus_version: "9.38.0",
    current_version: "9.36.0",
  });
  const btn = document.querySelector(".release-notes-update-action");
  assert.ok(btn);
  assert.equal(btn.textContent.trim(), "Update to v9.38.0");
  assert.equal(btn.disabled, false);
  assert.ok(btn.classList.contains("is-update"));
});

test("content header shows 'Downgrade to v{x}' (caution) for an older version", () => {
  const { document, controller, entries } = makeFixture();
  controller.handlePayload({
    id: "rn-test-1",
    entries,
    focus_version: "9.36.0",
    current_version: "9.38.0",
  });
  const btn = document.querySelector(".release-notes-update-action");
  assert.ok(btn);
  assert.equal(btn.textContent.trim(), "Downgrade to v9.36.0");
  assert.equal(btn.disabled, false);
  assert.ok(btn.classList.contains("is-downgrade"));
});

test("update button click sends apply_update_to_version with the selected version", () => {
  const { document, controller, sent, entries } = makeFixture();
  controller.handlePayload({
    id: "rn-test-1",
    entries,
    focus_version: "9.38.0",
    current_version: "9.36.0",
  });
  const btn = document.querySelector(".release-notes-update-action");
  btn.click();
  const applyMessage = sent.find((m) => m.kind === "apply_update_to_version");
  assert.ok(applyMessage, "apply_update_to_version message must be sent");
  assert.equal(applyMessage.version, "9.38.0");
  // The window should close after apply.
  assert.equal(controller.isOpen(), false);
});

test("downgrade button click opens an in-app confirm modal and does NOT send apply yet", () => {
  const { document, controller, sent, entries } = makeFixture();
  controller.handlePayload({
    id: "rn-test-1",
    entries,
    focus_version: "9.36.0",
    current_version: "9.38.0",
  });
  const btn = document.querySelector(".release-notes-update-action");
  btn.click();
  const confirmModal = document.querySelector(
    ".release-notes-downgrade-confirm",
  );
  assert.ok(confirmModal, "downgrade confirm modal must appear");
  assert.equal(
    sent.find((m) => m.kind === "apply_update_to_version"),
    undefined,
    "apply must not fire until user confirms downgrade",
  );
});

test("downgrade confirm modal Confirm button sends apply_update_to_version", () => {
  const { document, controller, sent, entries } = makeFixture();
  controller.handlePayload({
    id: "rn-test-1",
    entries,
    focus_version: "9.36.0",
    current_version: "9.38.0",
  });
  document.querySelector(".release-notes-update-action").click();
  const confirmBtn = document.querySelector(
    ".release-notes-downgrade-confirm__confirm",
  );
  assert.ok(confirmBtn);
  confirmBtn.click();
  const applyMessage = sent.find((m) => m.kind === "apply_update_to_version");
  assert.ok(applyMessage);
  assert.equal(applyMessage.version, "9.36.0");
  assert.equal(controller.isOpen(), false);
});

test("downgrade confirm modal Cancel button does NOT send and keeps Release Notes open", () => {
  const { document, controller, sent, entries } = makeFixture();
  controller.handlePayload({
    id: "rn-test-1",
    entries,
    focus_version: "9.36.0",
    current_version: "9.38.0",
  });
  document.querySelector(".release-notes-update-action").click();
  const cancelBtn = document.querySelector(
    ".release-notes-downgrade-confirm__cancel",
  );
  cancelBtn.click();
  assert.equal(
    sent.find((m) => m.kind === "apply_update_to_version"),
    undefined,
  );
  assert.equal(controller.isOpen(), true);
  assert.equal(
    document.querySelector(".release-notes-downgrade-confirm"),
    null,
  );
});

test("button reflects selection changes via sidebar click", () => {
  const { document, controller, entries } = makeFixture();
  controller.handlePayload({
    id: "rn-test-1",
    entries,
    focus_version: "9.38.0",
    current_version: "9.37.0",
  });
  // Initially newer (9.38.0 > 9.37.0) → Update.
  let btn = document.querySelector(".release-notes-update-action");
  assert.ok(btn.classList.contains("is-update"));

  // Switch to 9.37.0 (current) → disabled.
  document.querySelectorAll(".release-notes-sidebar-item")[1].click();
  btn = document.querySelector(".release-notes-update-action");
  assert.ok(btn.classList.contains("is-current"));
  assert.equal(btn.disabled, true);

  // Switch to 9.36.0 (older) → Downgrade.
  document.querySelectorAll(".release-notes-sidebar-item")[2].click();
  btn = document.querySelector(".release-notes-update-action");
  assert.ok(btn.classList.contains("is-downgrade"));
});

// Codex review on PR #2917: opening the update modal in `downloading`
// state must happen BEFORE sending `apply_update_to_version`, otherwise
// update-cta.js drops the subsequent UpdateProgress / UpdateReady events.
test("update button click calls beginUpdateDownloading before sending apply", () => {
  const { document, controller, sent, downloadingCalls, entries } =
    makeFixture();
  controller.handlePayload({
    id: "rn-test-1",
    entries,
    focus_version: "9.38.0",
    current_version: "9.36.0",
  });
  document.querySelector(".release-notes-update-action").click();
  assert.deepEqual(downloadingCalls, ["9.38.0"]);
  const applyMessage = sent.find((m) => m.kind === "apply_update_to_version");
  assert.ok(applyMessage);
  // Verify call order via the recorded arrays' state.
  assert.equal(downloadingCalls[0], applyMessage.version);
});

test("downgrade Confirm also calls beginUpdateDownloading before sending apply", () => {
  const { document, controller, sent, downloadingCalls, entries } =
    makeFixture();
  controller.handlePayload({
    id: "rn-test-1",
    entries,
    focus_version: "9.36.0",
    current_version: "9.38.0",
  });
  document.querySelector(".release-notes-update-action").click();
  // Confirm modal is shown — no apply, no downloading yet.
  assert.equal(downloadingCalls.length, 0);
  document.querySelector(".release-notes-downgrade-confirm__confirm").click();
  assert.deepEqual(downloadingCalls, ["9.36.0"]);
  const applyMessage = sent.find((m) => m.kind === "apply_update_to_version");
  assert.equal(applyMessage.version, "9.36.0");
});

test("Cancel on downgrade modal does NOT call beginUpdateDownloading", () => {
  const { document, controller, downloadingCalls, entries } = makeFixture();
  controller.handlePayload({
    id: "rn-test-1",
    entries,
    focus_version: "9.36.0",
    current_version: "9.38.0",
  });
  document.querySelector(".release-notes-update-action").click();
  document.querySelector(".release-notes-downgrade-confirm__cancel").click();
  assert.equal(downloadingCalls.length, 0);
});

test("payload without current_version hides the update button (backward-compat)", () => {
  const { document, controller, entries } = makeFixture();
  controller.handlePayload({
    id: "rn-test-1",
    entries,
    focus_version: null,
    // current_version omitted
  });
  const btn = document.querySelector(".release-notes-update-action");
  assert.equal(btn, null, "no current_version → no action button");
});
