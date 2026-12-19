/* SPEC-3431 FR-018〜FR-022 — Project Manager surfaces.
 *
 * The PM is the user's single conversational window, so the frontend owes it
 * three things the rest of the canvas does not get: a permanent launcher, a
 * one-click path that always lands on it, and chrome that tells it apart from
 * ordinary agent panes. These are structure/contract assertions over the real
 * index.html + components.css, in the style of operator-chrome-structure.
 */

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { parseHTML } from "linkedom";

import { shouldShowWindowWorktreeBadge } from "../window-worktree-form.js";
import { createUiStateStore } from "../ui-state-store.js";
import { projectManagerState } from "../pm-settings-panel.js";
import { projectPm } from "../app-chrome.js";

const here = dirname(fileURLToPath(import.meta.url));
const html = readFileSync(resolve(here, "../index.html"), "utf8");
const componentsCss = readFileSync(resolve(here, "../styles/components.css"), "utf8");
const tokensCss = readFileSync(resolve(here, "../styles/tokens.css"), "utf8");
const appJs = readFileSync(resolve(here, "../app.js"), "utf8");

test("Issue #3823: PM titles use only their own typed operation activity", () => {
  const definitions = ["windowDisplayTitle", "windowTitleTooltip"].map(name =>
    appJs.match(new RegExp(`      function ${name}\\([^]*?\\n      \\}`))[0]).join("\n");
  let roster = { project_key: "p1", revision: "1", members: [] };
  const { title, tooltip } = new Function("PM_WINDOW_TITLE", "projectPm", "rosterModel", `${definitions};
    return { title: windowDisplayTitle, tooltip: windowTitleTooltip };`)("Project Manager", projectPm, { read: () => roster });
  const foreign = {
    is_pm: true, agent_name: "Maple", title: "Another agent failed",
    dynamic_title: "Board: workspace.ensure refused", purpose_title: "Fix worker",
    dynamic_title_detail: "Other agent's blocked report", status: "error",
  };
  assert.equal(title(foreign), "Project Manager · Maple — Starting");
  assert.equal(tooltip(foreign), title(foreign), "a tooltip must not reintroduce worker text");
  assert.equal(title({ ...foreign, pm_activity: "reconciling" }), "Project Manager · Maple — Reconciling");
  assert.equal(title({ ...foreign, pm_activity: "driving_pr" }), "Project Manager · Maple — Driving PRs");
  assert.equal(title({ ...foreign, pm_activity: "registering_issue" }), "Project Manager · Maple — Registering issues");
  assert.equal(title({ ...foreign, pm_activity: "deciding" }), "Project Manager · Maple — Making a decision");
  assert.equal(title({ ...foreign, pm_activity: "waiting" }), "Project Manager · Maple — Waiting for work");
  // Issue #7922 AC-4: a PM whose periodic wake has not arrived for several
  // intervals says so instead of repeating its last operation.
  assert.equal(title({ ...foreign, pm_activity: "stalled" }), "Project Manager · Maple — Not receiving wakes");
  assert.equal(title({ ...foreign, pm_activity: "Other agent's failure", agent_name: null }), "Project Manager — Starting");
  assert.equal(title({ ...foreign, pm_activity: "reconciling", status: "idle" }),
    title({ ...foreign, pm_activity: "reconciling", status: "running" }), "runtime state belongs to badges");
  // Issue #8012: the ledger's PM names the pane, and nothing names it before
  // the ledger loads, so a reload never paints the window's catalog name.
  roster = { ...roster, members: [{ member_id: "o", name: "Ozawa", pm_project_key: "p1" }] };
  assert.equal(title({ ...foreign, pm_activity: "reconciling" }), "Project Manager · Ozawa — Reconciling");
  roster = { project_key: "p1", revision: null, members: [] };
  assert.equal(title({ ...foreign, pm_activity: "reconciling" }), "Project Manager — Reconciling");
});

function doc() {
  return parseHTML(html).document;
}

test("AC-11: PM framing publishes its target without releasing the layout", () => {
  const start = appJs.indexOf("      function frameWindow(");
  const end = appJs.indexOf("      // A window the user asked", start);
  const calls = [];
  const data = { id: "pm", preset: "codex", is_pm: true };
  const frame = new Function("workspaceWindowById", "windowWithSettingsSection", "surfaceForWindow", "windowCatalogModel", "splitSurfaces", `
    ${appJs.slice(start, end)}; return frameWindow;
  `)(() => data, value => value, () => "pm", {
    update: reduce => { const state = reduce({}); if (state.navigation) calls.push(state.navigation); },
  }, {
    close: () => assert.fail("must not expose other Canvas windows"),
    hasLayout: true,
  });
  frame("pm");
  assert.deepEqual(calls, [{ windowId: "pm", notifyFocus: true, serial: 1 }]);
});

test("AC-11: opening an Issue never returns PM auxiliary Settings as its detail target", () => {
  const start = appJs.indexOf("      function focusOrSpawnPreset(");
  const end = appJs.indexOf("      document.addEventListener", start);
  const document = doc();
  const windows = [{ id: "pm-settings", preset: "settings", surface_owner: "pm" }], sent = [], focused = [];
  const open = new Function("normalizeSurfacePreset", "document", "CustomEvent", "activeWorkspace",
    "isSingletonSurfacePreset", "openExistingSurfaceWindow", "windowCatalogModel", "frontendUnits",
    `${appJs.slice(start, end)}; return focusOrSpawnPreset;`)(value => value, document,
    document.defaultView.CustomEvent, () => ({ windows }), () => true, data => focused.push(data.id),
    { update: reducer => reducer({ catalog: { appState: { active_tab_id: "tab" } } }) },
    { socketTransport: { send: message => sent.push(message) } });
  assert.equal(open("issue"), null);
  assert.deepEqual(sent, [{ kind: "create_window", preset: "issue" }]);
  windows.push({ id: "issue", preset: "issue" });
  assert.equal(open("issue"), "issue");
  assert.deepEqual(focused, ["issue"]);
});

test("FR-018: PM launcher は rail の Navigate グループ先頭にある", () => {
  const document = doc();
  const entry = document.getElementById("op-pm-entry");
  assert.ok(entry, "rail に PM ランチャーが必要");
  assert.ok(
    entry.classList.contains("op-rail__item"),
    "既存 rail の文法に乗ること",
  );

  const navigateGroup = entry.closest(".op-rail__group");
  assert.equal(navigateGroup?.getAttribute("aria-label"), "Navigate");
  const items = [...navigateGroup.querySelectorAll(".op-rail__item")];
  assert.equal(items[0]?.id, "op-pm-entry", "PM が Navigate の先頭に来ること");
});

test("FR-018: PM launcher はアクセシブルな名前を持つ", () => {
  const document = doc();
  const entry = document.getElementById("op-pm-entry");
  assert.equal(entry.getAttribute("aria-label"), "Project Manager");
  // アイコンは装飾なので支援技術から隠す。
  assert.equal(
    entry.querySelector(".op-rail__icon")?.getAttribute("aria-hidden"),
    "true",
  );

  assert.equal(document.getElementById("canvas-pm-launcher"), null);
});

test("PM navigation uses the permanent rail without a floating canvas launcher", () => {
  assert.ok(doc().getElementById("op-pm-entry"));
  assert.equal(doc().getElementById("canvas-pm-launcher"), null);
  assert.doesNotMatch(componentsCss, /\.canvas-pm-launcher/);
});

test("FR-020: PM の role トークンは両テーマに定義され raw color を使わない", () => {
  const themes = tokensCss.match(/--color-role-pm:\s*[^;]+;/g) ?? [];
  // dark / light / forced-colors の 3 ブロック。
  assert.equal(themes.length, 3, `--color-role-pm は 3 テーマ必要: ${themes}`);

  // PM の面は必ずトークン経由で塗る（生 hex/rgb の直書き禁止）。
  const pmRules = componentsCss
    .split("\n")
    .filter((line) => /op-rail__pm-dot|data-pm="true"|op-rail__item--pm/.test(line));
  assert.ok(pmRules.length > 0, "PM の CSS が存在すること");
  const pmBlockStart = componentsCss.indexOf(".op-rail__item--pm");
  const pmBlock = componentsCss.slice(pmBlockStart);
  assert.doesNotMatch(
    pmBlock,
    /#[0-9a-fA-F]{3,8}\b|\brgba?\(/,
    "PM の CSS は Operator トークンのみを使う",
  );
});

test("FR-020: PM ウィンドウは『何であるか』を文字で名乗る", () => {
  // 実機レビュー（2026-08-05）で判明した欠陥の回帰固定。
  // 初版は既存 role badge に色を付けただけで、表示文字列は通常の
  // エージェント窓と同じ "Claude Code" のままだった。色は補助であって
  // 識別子ではない — タイトルと badge が PM だと名乗る必要がある。
  assert.match(
    appJs,
    /function windowDisplayTitle\(windowData\)\s*\{[\s\S]*?windowData\?\.is_pm/,
    "PM 窓のタイトルは PM だと分かる文字列にする",
  );
  assert.match(appJs, /PM_WINDOW_TITLE\s*=\s*"Project Manager"/);
  // role badge は agent 名ではなく PM を出す。
  assert.match(
    appJs,
    /function windowRoleBadgeLabel\(windowData\)\s*\{[\s\S]*?windowData\?\.is_pm[\s\S]*?PM_ROLE_BADGE/,
  );
  assert.match(appJs, /PM_ROLE_BADGE\s*=\s*"PM"/);
});

test("FR-020: PM ウィンドウは worktree-form badge を出さない", () => {
  // PM は作業 worktree の形態を表す worker ではないため、worktree-form badge は
  // 意味を持たないノイズになる。
  assert.equal(
    shouldShowWindowWorktreeBadge({
      is_pm: true,
      preset: "agent",
      lane_kind: "execution",
    }),
    false,
  );
});

test("FR-020: PM ウィンドウは左アクセント帯と塗り badge で識別する", () => {
  assert.match(
    componentsCss,
    /\.workspace-window\[data-pm="true"\]\s*\{[^}]*border-left:[^}]*var\(--color-role-pm\)/,
    "左アクセント帯が必要",
  );
  assert.match(
    componentsCss,
    /\.workspace-window\[data-pm="true"\]\s+\.window-role-badge\s*\{[^}]*background:\s*var\(--color-role-pm\)/,
    "role badge は塗りつぶしにする",
  );
  // 色だけに頼らない（形でも分かる）ことを固定。
  assert.match(componentsCss, /\.workspace-window\[data-pm="true"\][^{]*\{[^}]*border-left/);
});

test("FR-021: rail の PM 状態は running / stopped / absent を持つ", () => {
  const document = doc();
  assert.equal(
    document.getElementById("op-pm-entry").dataset.pmState,
    "absent",
    "PM 未起動が初期状態",
  );
  for (const state of ["running", "stopped"]) {
    assert.ok(
      componentsCss.includes(`[data-pm-state="${state}"]`),
      `${state} のスタイルが必要`,
    );
  }
  // light テーマで surface 差だけに頼らないため、状態はドットで表す。
  assert.match(
    componentsCss,
    /\[data-pm-state="running"\]\s+\.op-rail__pm-dot\s*\{[^}]*background:\s*var\(--color-role-pm\)/,
  );
});

test("#3812 AC-5: paused autonomy remains separate from PM residency", () => {
  const document = doc();
  const start = appJs.indexOf("      const pmLauncherModel = createUiStateStore(");
  const end = appJs.indexOf("      function openHomeDecisions()", start);
  assert.ok(start >= 0 && end > start);
  const { update, setPaused, setStatus } = new Function("document", "createUiStateStore", "isWindowWithinViewport", "projectManagerState", `
    let pmWindowId = null;
    const readPmWindowState = () => ({ windows: {} });
    const applyPmDecisions = () => {};
    const applyPmReviewAttention = () => {};
    ${appJs.slice(start, end)}
    return {
      update: updatePmLauncher,
      setPaused: paused => pmLauncherModel.update(state => ({ ...state, paused })),
      setStatus: pmStatus => pmLauncherModel.update(state => ({ ...state, pmStatus })),
    };
  `)(document, createUiStateStore, () => true, projectManagerState);
  const entry = document.getElementById("op-pm-entry");

  setPaused(true);
  update({ windows: [] });
  assert.equal(entry.dataset.pmState, "absent");
  assert.equal(entry.dataset.pmPaused, "true");
  assert.match(entry.title, /autonomous loop paused/i);

  update({ windows: [{ id: "pm", is_pm: true, status: "running" }] });
  assert.equal(entry.dataset.pmState, "running");
  assert.equal(entry.dataset.pmPaused, "true");
  setPaused(false);
  assert.equal(entry.dataset.pmState, "running");
  assert.equal(entry.dataset.pmPaused, "false");
  assert.doesNotMatch(entry.title, /autonomous loop paused/i);
  // Issue #8511: once pm_status arrives it decides running, like Agents does.
  setStatus({ project_key: "p", available: true, paused: false, auto_start: true, loop_interval_secs: 60, is_running: false });
  assert.equal(entry.dataset.pmState, "stopped", "a running pane with a stopped PM is not shown as running");
  setStatus({ project_key: "p", available: true, paused: false, auto_start: true, loop_interval_secs: 60, is_running: false,
    start_block: { reason: "r", required_operation: "o", restart_clears_it: false } });
  assert.match(entry.title, /cannot start/);
  setStatus({ project_key: "p", available: true, paused: false, auto_start: true, loop_interval_secs: 60, is_running: true });
  assert.equal(entry.dataset.pmState, "running");
  assert.match(
    componentsCss,
    /\[data-pm-paused="true"\]\s+\.op-rail__pm-dot\s*\{[^}]*background:\s*var\(--color-state-idle\)/,
  );
  assert.match(appJs, /case "pm_status":[\s\S]{0,420}pmLauncherModel\.update\(state => \(\{ \.\.\.state, paused: Boolean\(event\.paused\), pmStatus: event \}\)\)/);
});

test("The PM rail opens Agents, which frames the exact PM terminal", () => {
  assert.match(appJs, /getElementById\(id\)\?\.addEventListener\("click",[\s\S]*?openAgents\("ledger"\)/);
  assert.match(appJs, /if \(pm\?\.is_pm && pm\.session_id === sessionId\) requestWindowFrame\(windowId\)/);
});

test("FR-019: 死んだ server-driven center 契約は残さない", () => {
  // center オプションが残っている限り 4 つ目の誤用が生まれる。実際、
  // PM 以外に Runtime Health と Issues の Focus も同じ理由で
  // 効いていなかった。
  assert.doesNotMatch(
    appJs,
    /center:\s*true/,
    "focusWindowRemotely の center 経路は撤去する",
  );
  assert.doesNotMatch(
    appJs,
    /function focusWindowRemotely\([^)]*center/,
    "focusWindowRemotely は center を受け取らない",
  );
});

test("PM fixed surface cannot close or restart its resident session (Issue #4777 AC13)", () => {
  assert.doesNotMatch(appJs, /requestCloseWindow|kind:\s*"close_window"/);
  assert.match(appJs, /!isAgentWindow \|\| windowData\.is_pm \|\| windowData\.preset === "shell"/);
});
