import assert from "node:assert/strict";
import test from "node:test";

import { parseHTML } from "linkedom";
import { createWindowHeader } from "../window-header.js";

import {
  shouldShowWindowWorktreeBadge,
  windowWorktreeBadgeView,
  windowWorktreeData,
  windowWorktreeForm,
} from "../window-worktree-form.js";

test("assigned Agent name replaces the worktree badge while retaining its metadata", () => {
  const { document } = parseHTML("<span></span>");
  const badge = document.querySelector("span");
  renderWindowWorktreeBadge(badge, {
    preset: "agent", agent_id: "codex", agent_name: "Lumen", lane_kind: "execution",
  });
  assert.equal(badge.textContent, "Lumen");
  assert.equal(badge.dataset.worktreeForm, "branch-backed");
  assert.equal(badge.dataset.worktreeLabel, "Branch-backed");
  assert.match(badge.getAttribute("aria-label"), /Lumen/);
  assert.match(badge.getAttribute("aria-label"), /Branch-backed worktree/);
});

test("unnamed Agent badges show their work title and late assignment replaces it", () => {
  const { document } = parseHTML("<span></span>");
  const badge = document.querySelector("span");
  const data = { preset: "agent", agent_id: "codex", title: "Fix cache", lane_kind: "execution" };
  renderWindowWorktreeBadge(badge, data);
  assert.equal(badge.textContent, "Fix cache");
  renderWindowWorktreeBadge(badge, { ...data, agent_name: "Lumen" });
  assert.equal(badge.textContent, "Lumen");
  renderWindowWorktreeBadge(badge, { ...data, is_pm: true });
  assert.equal(badge.hidden, true, "the PM retains its separate role identity");
});

test("legacy wire lane values adapt to semantic worktree forms", () => {
  assert.equal(windowWorktreeForm({ lane_kind: "intake" }), "ephemeral");
  assert.equal(windowWorktreeForm({ laneKind: "execution" }), "branch-backed");
  assert.equal(windowWorktreeForm({ lane_kind: "unknown" }), "unknown");
  assert.equal(windowWorktreeForm({ lane_kind: "garbage" }), "unknown");
  assert.equal(windowWorktreeForm({}), "unknown");
});

test("badge view keeps worktree form separate from provider identity", () => {
  const ephemeral = windowWorktreeBadgeView({
    preset: "agent",
    agent_id: "codex",
    agent_color: "cyan",
    lane_kind: "intake",
  });
  const branchBacked = windowWorktreeBadgeView({
    preset: "agent",
    agent_id: "codex",
    agent_color: "cyan",
    lane_kind: "execution",
  });

  assert.deepEqual(ephemeral, {
    form: "ephemeral",
    label: "Ephemeral",
    shortLabel: "codex",
    symbol: "Ø",
    ariaLabel: "codex — Ephemeral branchless worktree",
    title: "codex — Ephemeral branchless worktree",
    providerColor: "cyan",
  });
  assert.deepEqual(branchBacked, {
    form: "branch-backed",
    label: "Branch-backed",
    shortLabel: "codex",
    symbol: "B",
    ariaLabel: "codex — Branch-backed worktree",
    title: "codex — Branch-backed worktree",
    providerColor: "cyan",
  });
});

test("unknown worktree form is visible for restored agents but not ordinary panels", () => {
  assert.equal(
    shouldShowWindowWorktreeBadge({ preset: "agent" }),
    true,
  );
  assert.equal(
    shouldShowWindowWorktreeBadge({ preset: "file_tree", lane_kind: "unknown" }),
    false,
  );
  assert.equal(
    shouldShowWindowWorktreeBadge({ preset: "file_tree", lane_kind: "intake" }),
    false,
  );
  assert.deepEqual(windowWorktreeBadgeView({ preset: "agent" }), {
    form: "unknown",
    label: "Unknown worktree form",
    shortLabel: "Agent",
    symbol: "?",
    ariaLabel: "Agent — Unknown worktree form",
    title: "Agent — Unknown worktree form",
    providerColor: "",
  });
});

function header(handlers = {}) {
  const { document, window } = parseHTML('<html><body><div class="workspace-window"><div class="window-body"></div></div></body></html>');
  globalThis.window ??= window;
  globalThis.document ??= document;
  const element = document.querySelector(".workspace-window");
  return { element, window, model: createWindowHeader({ element, ...handlers }), find: selector => element.querySelector(`.titlebar ${selector}`) };
}

test("a window carries its worktree form, and its badge says it in words", () => {
  const windowData = { preset: "agent", agent_id: "codex", lane_kind: "intake" };
  assert.deepEqual(windowWorktreeData(windowData), { worktreeForm: "ephemeral", worktreeLabel: "Ephemeral", worktreeSymbol: "Ø" });
  const { model, find } = header();
  model.set({ worktree: windowWorktreeBadgeView(windowData) });
  const badge = find(".window-worktree-badge");
  assert.equal(badge.hidden, false);
  assert.equal(badge.getAttribute("data-worktree-form"), "ephemeral");
  assert.equal(badge.textContent, "codex");
  assert.equal(badge.getAttribute("role"), "img");
  assert.equal(badge.getAttribute("aria-label"), "codex — Ephemeral branchless worktree");
  assert.equal(badge.title, "codex — Ephemeral branchless worktree");
  model.set({ worktree: null });
  const none = find(".window-worktree-badge");
  assert.equal(none.outerHTML, '<span hidden class="window-worktree-badge"></span>', "a panel without one keeps nothing of it");
});

test("the header sits above the body, shows the state in words, and offers only what the window can do", () => {
  const calls = [];
  const { element, window, model, find } = header(Object.fromEntries(["Home", "Agents", "Restart", "OpenIssue", "Press"]
    .map(name => [`on${name}`, () => calls.push(name)])));
  assert.equal(element.lastElementChild.className, "window-body");
  const press = selector => {
    find(selector).dispatchEvent(new window.Event("pointerdown", { bubbles: true }));
    find(selector).dispatchEvent(new window.Event("click", { bubbles: true }));
  };
  for (const action of ["pm-home", "pm-agents", "restart", "open-issue"]) assert.equal(find(`[data-action="${action}"]`).hidden, true, action);
  model.set({ title: "<b>Fix</b> login", tooltip: "Fix login · the whole purpose", role: "Codex", restart: true, openIssue: true,
    status: { state: "error", label: "Error", title: "Stopped by an error: disk full", name: "Error: Stopped by an error: disk full", shown: true } });
  assert.deepEqual([find(".title-text").textContent, find(".title-text").title, find(".title-text b")], ["<b>Fix</b> login", "Fix login · the whole purpose", null]);
  const chip = find(".status-chip");
  assert.equal(chip.className, "status-chip error");
  assert.deepEqual([chip.title, chip.getAttribute("aria-label"), find(".status-label").textContent], ["Stopped by an error: disk full", "Error: Stopped by an error: disk full", "Error"]);
  assert.equal(find(".window-role-badge").textContent, "Codex");
  press('[data-action="restart"]');
  press('[data-action="open-issue"]');
  assert.deepEqual(calls, ["Restart", "OpenIssue"], "a control does not also choose the window");
  press(".title-text");
  assert.equal(calls.at(-1), "Press");
  model.set({ role: "", home: true, status: { ...{ state: "running", label: "Running" }, shown: false } });
  assert.deepEqual([find(".window-role-badge").hidden, find(".status-chip").hidden, find('[data-action="pm-home"]').hidden], [true, true, false]);
  model.dispose();
  assert.equal(element.querySelector(".titlebar"), null);
});
