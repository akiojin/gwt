import assert from "node:assert/strict";
import test from "node:test";

import { parseHTML } from "linkedom";
import { createWorkspaceWindow } from "../workspace-window.js";

import {
  shouldShowWindowWorktreeBadge,
  windowWorktreeBadgeView,
  windowWorktreeData,
  windowWorktreeForm,
} from "../window-worktree-form.js";

test("the badge names the agent, else its work, and never the PM", () => {
  const data = { preset: "agent", agent_id: "codex", title: "Fix cache", lane_kind: "execution" };
  assert.equal(windowWorktreeBadgeView(data).shortLabel, "Fix cache");
  const named = windowWorktreeBadgeView({ ...data, agent_name: "Lumen" });
  assert.deepEqual([named.shortLabel, named.form, named.label], ["Lumen", "branch-backed", "Branch-backed"]);
  assert.match(named.ariaLabel, /Lumen.*Branch-backed worktree/);
  assert.equal(shouldShowWindowWorktreeBadge({ ...data, is_pm: true }), false, "the PM retains its separate role identity");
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
  const { document, window } = parseHTML("<html><body></body></html>");
  globalThis.window ??= window;
  globalThis.document ??= document;
  const model = createWorkspaceWindow({ document, id: "agent-1", ...handlers });
  document.body.append(model.element);
  return { element: model.element, window, model, find: selector => model.element.querySelector(`.titlebar ${selector}`) };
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
  model.set({ preset: "logs", surface: "logs" });
  assert.equal(element.lastElementChild.className, "window-body");
  const press = selector => {
    find(selector).dispatchEvent(new window.Event("pointerdown", { bubbles: true }));
    find(selector).dispatchEvent(new window.Event("click", { bubbles: true }));
  };
  for (const action of ["pm-home", "restart", "open-issue"]) assert.equal(find(`[data-action="${action}"]`).hidden, true, action);
  model.set({ title: "<b>Fix</b> login", tooltip: "Fix login · the whole purpose", role: "Codex", restart: true,
    issue: { issueNumber: 7, title: "Fix login", primary: { key: "error", label: "Error", tone: "danger" }, secondary: [], actions: [] },
    status: { state: "error", label: "Error", title: "Stopped by an error: disk full", name: "Error: Stopped by an error: disk full", shown: true } });
  assert.deepEqual([find(".title-text").textContent, find(".title-text").title, find(".title-text b")], ["<b>Fix</b> login", "Fix login · the whole purpose", null]);
  const chip = find(".status-chip");
  assert.equal(chip.className, "status-chip error");
  assert.deepEqual([chip.title, chip.getAttribute("aria-label"), find(".status-label").textContent], ["Stopped by an error: disk full", "Error: Stopped by an error: disk full", "Error"]);
  assert.equal(find(".window-role-badge").textContent, "Codex");
  const reason = () => element.querySelector(".titlebar + .window-reason")?.textContent;
  assert.equal(reason(), undefined, "nothing to explain takes no room");
  model.set({ reason: "disk full" });
  assert.equal(reason(), "disk full", "the reason can be read without a mouse");
  model.set({ reason: "" });
  assert.equal(reason(), undefined);
  press('[data-action="restart"]');
  press('[data-action="open-issue"]');
  assert.deepEqual(calls, ["Restart", "OpenIssue"], "a control does not also choose the window");
  press(".title-text");
  assert.equal(calls.at(-1), "Press");
  model.set({ preset: "agent", surface: "terminal" });
  model.terminalRoot().dispatchEvent(new window.Event("mousedown", { bubbles: true }));
  assert.deepEqual(calls.slice(-2), ["Press", "Press"], "a press on the terminal chooses the window too");
  model.set({ role: "", home: true, status: { ...{ state: "running", label: "Running" }, shown: false } });
  assert.deepEqual([find(".window-role-badge").hidden, find(".status-chip").hidden, find('[data-action="pm-home"]').hidden], [true, true, false]);
  model.dispose();
  assert.equal(element.querySelector(".titlebar"), null);
});

test("a window's element says what it shows, and keeps its body until it changes what it is", () => {
  const { element, model } = header();
  assert.equal(element.dataset.id, "agent-1");
  model.set({ preset: "agent", surface: "terminal", pm: "true", agentState: "running", agentColor: "codex", ...windowWorktreeData({ preset: "agent", agent_id: "codex", lane_kind: "intake" }) });
  assert.equal(element.className, "workspace-window surface-terminal");
  assert.deepEqual({ ...element.dataset }, { id: "agent-1", preset: "agent", pm: "true", agentState: "running", agentColor: "codex",
    worktreeForm: "ephemeral", worktreeLabel: "Ephemeral", worktreeSymbol: "Ø" });
  const body = model.body(), terminal = model.terminalRoot();
  assert.ok(terminal.parentElement === body && body.className === "window-body");
  const issue = { issueNumber: 7, title: "Fix login", primary: { key: "running", label: "Running", tone: "active" }, secondary: [], actions: [{ action: "open-issue", label: "Open Issue", aria: "Open Issue #7" }] };
  model.set({ issue, title: "Fix login", pm: null, agentColor: null });
  assert.ok(model.body() === body && model.terminalRoot() === terminal && terminal.isConnected, "the terminal stays where it is");
  assert.equal(body.firstElementChild.className, "issue-window-header");
  assert.equal(element.className, "workspace-window surface-terminal has-issue-header");
  assert.deepEqual([element.dataset.pm, element.dataset.agentColor], [undefined, undefined]);
  assert.equal(element.querySelector('[data-action="open-issue"].icon-button').hidden, false);
  model.set({ issue: null });
  assert.equal(element.querySelector(".issue-window-header"), null);
  assert.ok(model.terminalRoot() === terminal && terminal.isConnected);
  model.set({ preset: "settings", surface: "settings" });
  assert.ok(model.body() !== body && !body.isConnected && model.body().childElementCount === 0, "another screen gets an empty body");
  model.dispose();
  assert.equal(element.isConnected, false);
});
