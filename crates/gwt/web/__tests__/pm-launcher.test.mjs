/* SPEC-3431 FR-018〜FR-022 — Project Manager surfaces.
 *
 * The header opens PM decisions and Agent roster exposes the terminal.
 * The footer tracks PM status independently of the active surface.
 * These are structure/contract assertions over the real
 * index.html + components.css, in the style of operator-chrome-structure.
 */

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";
import { parseHTML } from "linkedom";

import { shouldShowWindowWorktreeBadge } from "../window-worktree-form.js";
import { createFooterInfo } from "../footer-info.js";
import { createUiStateStore } from "../ui-state-store.js";
import { projectManagerState } from "../pm-settings-panel.js";
import { say, said } from "../say.js";

const here = dirname(fileURLToPath(import.meta.url));
const html = readFileSync(resolve(here, "../index.html"), "utf8");
const componentsCss = readFileSync(resolve(here, "../styles/components.css"), "utf8");
const tokensCss = readFileSync(resolve(here, "../styles/tokens.css"), "utf8");
const appJs = readFileSync(resolve(here, "../app.js"), "utf8");

test("Issue #3823: PM titles use only their own typed operation activity", () => {
  const definitions = ["windowDisplayTitle", "windowTitleTooltip"].map(name =>
    appJs.match(new RegExp(`      function ${name}\\([^]*?\\n      \\}`))[0]).join("\n");
  const { title, tooltip } = new Function("PM_WINDOW_TITLE", "say", "said", `${definitions};
    return { title: windowDisplayTitle, tooltip: windowTitleTooltip };`)("Project Manager", say, said);
  const foreign = {
    is_pm: true, agent_name: "Maple", title: "Another agent failed",
    dynamic_title: "Board: workspace.ensure refused", purpose_title: "Fix worker",
    dynamic_title_detail: "Other agent's blocked report", status: "error",
  };
  assert.equal(title(foreign), "Project Manager — Starting");
  assert.equal(tooltip(foreign), title(foreign), "a tooltip must not reintroduce worker text");
  assert.equal(title({ ...foreign, pm_activity: "reconciling" }), "Project Manager — Reconciling");
  assert.equal(title({ ...foreign, pm_activity: "driving_pr" }), "Project Manager — Driving PRs");
  assert.equal(title({ ...foreign, pm_activity: "registering_issue" }), "Project Manager — Registering issues");
  assert.equal(title({ ...foreign, pm_activity: "deciding" }), "Project Manager — Making a decision");
  assert.equal(title({ ...foreign, pm_activity: "waiting" }), "Project Manager — Waiting for work");
  // Issue #7922 AC-4: a PM whose periodic wake has not arrived for several
  // intervals says so instead of repeating its last operation.
  assert.equal(title({ ...foreign, pm_activity: "stalled" }), "Project Manager — Not receiving wakes");
  assert.equal(title({ ...foreign, pm_activity: "words_wait" }), "Project Manager — Send or clear the text in its terminal");
  assert.equal(title({ ...foreign, pm_activity: "Other agent's failure", agent_name: null }), "Project Manager — Starting");
  assert.equal(title({ ...foreign, pm_activity: "reconciling", status: "idle" }),
    title({ ...foreign, pm_activity: "reconciling", status: "running" }), "runtime state belongs to badges");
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
  assert.deepEqual(calls, [{ windowId: "pm", notifyFocus: true, terminal: false, serial: 1 }]);
});

test("AC-11: opening an Issue never returns PM auxiliary Settings as its detail target", () => {
  const start = appJs.indexOf("      function focusOrSpawnPreset(");
  const end = appJs.indexOf("      document.addEventListener", start);
  const document = doc();
  const windows = [{ id: "pm-settings", preset: "settings", surface_owner: "pm" }], sent = [], focused = [];
  let read = true;
  const state = { catalog: { appState: { active_tab_id: "tab" } } };
  const open = new Function("normalizeSurfacePreset", "document", "CustomEvent", "activeWorkspace",
    "isSingletonSurfacePreset", "openExistingSurfaceWindow", "windowCatalogModel", "frontendUnits", "projectIsRead", "catalogActiveWindows",
    `${appJs.slice(start, end)}; return focusOrSpawnPreset;`)(value => value, document,
    document.defaultView.CustomEvent, () => ({ windows }), () => true, data => focused.push(data.id),
    { read: () => state, update: reducer => Object.assign(state, reducer(state)) },
    { socketTransport: { send: message => sent.push(message) } }, () => read, () => windows);
  assert.equal(open("issue"), null);
  assert.deepEqual(sent, [{ kind: "create_window", preset: "issue" }]);
  windows.push({ id: "issue", preset: "issue" });
  assert.equal(open("issue"), "issue");
  assert.deepEqual(focused, ["issue"]);
  // The address of the page may name a screen before the windows are known.
  read = false;
  assert.equal(open("issue"), null);
  assert.equal(sent.length, 1, "no second window is asked for");
  assert.deepEqual(state.pendingSurface, { preset: "issue", surfaceOwner: null, tabId: null });
});

test("#8519: the header owns PM navigation without a duplicate launcher", () => {
  assert.equal(doc().querySelector("#op-pm-entry, #canvas-pm-launcher"), null);
  assert.doesNotMatch(componentsCss, /\.canvas-pm-launcher|\.op-rail__pm-dot/);
  assert.match(appJs, /pm: \(\) => openPage\(HUB_URL_PATH\)/);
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
  assert.match(appJs, /PM_WINDOW_TITLE\s*=\s*say`Project Manager`/);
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

test("FR-021: PM starts absent in the shared footer", () => {
  const document = doc();
  createFooterInfo({ document });
  assert.equal(document.getElementById("app-foot-pm").dataset.pmState, "absent");
});

test("#3812 AC-5: paused autonomy remains separate from PM residency", () => {
  const document = doc();
  const start = appJs.indexOf("      const pmLauncherModel = createUiStateStore(");
  const end = appJs.indexOf("      // A task opens on its own screen", start);
  assert.ok(start >= 0 && end > start);
  const { update, setPaused, setStatus } = new Function("footerInfo", "createUiStateStore", "isWindowWithinViewport", "projectManagerState", `
    let pmWindowId = null;
    const readPmWindowState = () => ({ windows: {} });
    const applyPmDecisions = () => {};
    const applyPmReviewAttention = () => {};
    ${appJs.slice(start, end)}
    return {
      update: updatePmLauncher,
      setPaused: paused => pmLauncherModel.update(state => ({ ...state, paused })),
      setStatus: pmStatus => pmLauncherModel.update(state => ({ ...state, projectStatus: projectManagerState(pmStatus) })),
    };
  `)(createFooterInfo({ document }), createUiStateStore, () => true, projectManagerState);
  const entry = document.getElementById("app-foot-pm");

  setPaused(true);
  update({ windows: [] });
  assert.equal(entry.dataset.pmState, "absent");
  assert.equal(entry.dataset.pmPaused, "true");
  assert.match(entry.title, /patrol paused/i);
  assert.equal(entry.textContent, "PM: Not running", "the state is written, not only colored");

  update({ windows: [{ id: "pm", is_pm: true, status: "running" }] });
  assert.equal(entry.dataset.pmState, "running");
  assert.equal(entry.dataset.pmPaused, "true");
  setPaused(false);
  assert.equal(entry.dataset.pmState, "running");
  assert.equal(entry.dataset.pmPaused, "false");
  assert.doesNotMatch(entry.title, /patrol paused/i);
  // Issue #8511: once pm_status arrives it decides running, like Agents does.
  setStatus({ project_key: "p", available: true, paused: false, auto_start: true, loop_interval_secs: 60, is_running: false });
  assert.equal(entry.dataset.pmState, "stopped", "a running pane with a stopped PM is not shown as running");
  setStatus({ project_key: "p", available: true, paused: false, auto_start: true, loop_interval_secs: 60, is_running: false,
    start_block: { reason: "r", required_operation: "o", restart_clears_it: false } });
  assert.match(entry.title, /cannot start/);
  setStatus({ project_key: "p", available: true, paused: false, auto_start: true, loop_interval_secs: 60, is_running: true });
  assert.equal(entry.dataset.pmState, "running");
  assert.match(appJs, /pmSettingsPanel\.subscribeProjectStatus[\s\S]{0,200}pmLauncherModel\.update/);
});

test("The Project Manager settings frame its exact terminal", () => {
  assert.match(appJs, /createPmSettingsPanel\(\{[\s\S]{0,900}onOpenTerminal: windowId => requestWindowFrame\(windowId\)/);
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
  assert.match(appJs, /shouldShowRuntimeStatus\(windowData\) && !windowData\.is_pm && windowData\.preset !== "shell"/);
});
