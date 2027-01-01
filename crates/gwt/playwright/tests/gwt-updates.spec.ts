// SPEC release-notes-window FR-026..FR-034: the "gwt updates" screen shows the
// version in use, the state of its update and every release, and applies
// nothing without the update dialog's confirmation.
import { test, expect } from "@playwright/test";
import { APP_PROJECT_KEY, APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";

type Message = Record<string, any>;

const CHECKED_AT = "2026-12-23T01:00:00Z";
const paragraph = (text: string) => ({ children: [{ type: "paragraph", children: [{ type: "text", text }] }] });
const section = (heading: string, items: string[]) => ({
  heading, items, body_tree: [{ type: "list", ordered: false, items: items.map(paragraph) }],
});
const ENTRIES = [
  { version: "9.62.0", date: "2026-12-23", sections: [
    section("Features", ["Show the record and plan of each agent, with the reason it waits and what it needs next", "Split notifications by what they need"]),
    section("Bug Fixes", ["Resume a paused session"]),
    section("Documentation", ["Describe the update history"]), section("Miscellaneous Tasks", ["Sort the build steps", "Name the test shards"]),
  ] },
  { version: "9.61.0", date: "2026-12-20", sections: [section("Bug Fixes", ["Keep the window while the event loop lives"])] },
  { version: "9.60.0", date: "2026-12-14", sections: [section("Features", ["Add a list of themes"])] },
];

async function openProject(page: any, theme: string, windows: object[] = []) {
  const errors: string[] = [];
  page.on("console", (message: any) => { if (message.type() === "error") errors.push(message.text()); });
  page.on("pageerror", (error: Error) => errors.push(error.message));
  await page.addInitScript((value: string) => localStorage.setItem("gwt:ui:theme", value), theme);
  await installEmbeddedRoutes(page);
  const sent: Message[] = [];
  const host: { send: (event: Message) => void; status: Message } = {
    send: () => { throw new Error("the project socket is not open"); },
    status: { auto_apply_updates: false, auto_apply_updates_effective: false, update_drain: null },
  };
  await page.routeWebSocket(/\/ws(?:\?|$)/, (socket: any) => {
    // The Hub socket of a project page stays silent in this fixture.
    if (!new URL(socket.url()).searchParams.has("repo_hash")) return;
    host.send = event => socket.send(JSON.stringify(event));
    const settings = () => host.send({ kind: "update_settings", project_root: "/fixture", status: host.status });
    socket.onMessage((raw: unknown) => {
      if (typeof raw !== "string") return;
      const message = JSON.parse(raw);
      sent.push(message);
      if (message.kind === "open_release_notes") {
        host.send({ kind: "release_notes_payload", id: message.id, current_version: "9.61.0",
          focus_version: message.focus_version, entries: ENTRIES });
      }
      if (message.kind === "get_update_settings") settings();
      if (message.kind === "set_auto_apply_updates") {
        host.status = { ...host.status, auto_apply_updates: message.enabled, auto_apply_updates_effective: message.enabled };
        settings();
      }
    });
    host.send({ kind: "workspace_state", workspace: {
      app_version: "9.61.0",
      tabs: [{ id: "tab-1", title: "Update Fixture", project_key: APP_PROJECT_KEY, project_root: "/fixture", kind: "git",
        workspace: { viewport: { x: 0, y: 0, zoom: 1 }, windows } }],
      active_tab_id: "tab-1", recent_projects: [],
    } });
    host.send({ kind: "update_state", state: "available", current: "9.61.0", latest: "9.62.0",
      asset_url: "https://example.test/asset", release_url: "https://example.test/release", checked_at: CHECKED_AT });
  });
  await page.goto(APP_URL);
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
  await expect(page.locator("#app-version")).toContainText("9.62.0");
  await page.locator("#app-version").click();
  const screen = page.locator("#release-notes-window");
  await expect(screen.getByRole("heading", { level: 1, name: "gwt updates" })).toBeVisible();
  return { errors, host, screen, sent, kinds: (kind: string) => sent.filter(message => message.kind === kind) };
}

test("the screen shows the update and its notes, and fits every width", async ({ page }, info) => {
  const theme = info.project.name.includes("light") ? "light" : "dark";
  const { errors, screen, kinds } = await openProject(page, theme);
  await expect(screen.locator("[data-updates-version]")).toHaveText("9.61.0");
  await expect(screen.locator("[data-updates-status]")).toHaveText("Update available (9.62.0)");
  const newest = screen.locator('.gwt-updates__release[data-version="9.62.0"]');
  await expect(newest.getByRole("button", { expanded: true })).toBeVisible();
  await expect(newest).toContainText("Split notifications by what they need");
  // What only the builders of gwt can notice is there, and folded.
  await expect(newest.getByText("Changes for the people who build gwt")).toBeVisible();
  await expect(newest.getByText("Name the test shards")).toBeHidden();
  // The corner notice would say the same thing twice.
  await expect(page.locator("#update-cta")).toBeHidden();

  for (const [width, height] of [[1440, 1000], [1024, 900], [390, 844], [360, 800]]) {
    await page.setViewportSize({ width, height });
    await expect(screen.locator("[data-updates-apply]")).toBeVisible();
    const overflow = await page.evaluate(() => {
      const root = document.getElementById("release-notes-window")!;
      return Math.max(root.scrollWidth - root.clientWidth, document.documentElement.scrollWidth - window.innerWidth);
    });
    expect(overflow, `nothing scrolls sideways at ${width}px`).toBeLessThanOrEqual(0);
    const path = info.outputPath(`gwt-updates-${width}.png`);
    await page.screenshot({ path });
    await info.attach(`gwt-updates-${width}`, { path, contentType: "image/png" });
  }

  const autoUpdate = screen.getByRole("switch", { name: "Update automatically" });
  await expect(autoUpdate).toHaveAttribute("aria-checked", "false");
  await autoUpdate.click();
  await expect(autoUpdate).toHaveAttribute("aria-checked", "true");
  expect(kinds("set_auto_apply_updates")).toHaveLength(1);
  expect(errors).toEqual([]);
});

test("an update waits for the next start, and a restart asks first", async ({ page }, info) => {
  const theme = info.project.name.includes("light") ? "light" : "dark";
  const { errors, host, screen, kinds } = await openProject(page, theme);

  await screen.getByRole("button", { name: "Update when gwt next opens" }).click();
  await expect.poll(() => kinds("apply_update_start").length).toBe(1);
  host.status = { ...host.status, staged_update: { version: "9.62.0", applies_on_next_start: true } };
  host.send({ kind: "update_ready", version: "9.62.0", asset_path: "/asset" });
  await expect.poll(() => kinds("apply_update_later").length).toBe(1);
  host.send({ kind: "update_apply_pending_persisted", version: "9.62.0" });
  await expect(screen.locator("[data-updates-reserved]")).toHaveText("Updates when gwt next opens");
  await expect(page.locator("#update-modal")).toHaveCount(0);

  await screen.getByRole("button", { name: "Update now" }).click();
  const modal = page.locator("#update-modal");
  await expect(modal).toHaveAttribute("data-state", "ready");
  expect(kinds("apply_update_restart_now"), "the dialog is the only place that restarts gwt").toEqual([]);
  const path = info.outputPath("gwt-updates-confirm.png");
  await page.screenshot({ path });
  await info.attach("gwt-updates-confirm", { path, contentType: "image/png" });
  expect(errors).toEqual([]);
});

// FR-035.
test("an update names the tasks it waits for, and a press opens one", async ({ page }, info) => {
  const theme = info.project.name.includes("light") ? "light" : "dark";
  const agent = { id: "tab-1::agent-1", title: "Claude Code", preset: "agent", geometry: { x: 80, y: 80, width: 560, height: 340 }, geometry_revision: 0,
    z_index: 1, status: "running", minimized: false, maximized: false, pre_maximize_geometry: null, persist: true, agent_id: "claude", agent_name: "Claude Code",
    session_id: "session-1", tab_group_id: null, tab_group_active: false, placement: { kind: "canvas" }, linked_issue_number: 8231 };
  const { errors, host, screen, kinds } = await openProject(page, theme, [agent]);
  const pane = (window_id: string, label: string) => ({ kind: "active_pane", window_id, label, state: "running" });
  const drain = (blocking: object[]) => host.send({ kind: "issue_monitor_status", status: { enabled: true, autonomous_mode: false, state: "update_drain",
    update_drain: { version: "9.62.0", since: CHECKED_AT, reason: "auto", blocking } } });
  host.send({ kind: "side_list", full: true, projects: [{ project_key: APP_PROJECT_KEY, title: "Update Fixture", project_root: "/fixture", running: 1 }],
    tasks: [{ id: "t1", project_key: APP_PROJECT_KEY, title: "Split the output panel into tabs and keep the scroll position of each",
      state: "running", issue_number: 8231, window_id: "tab-1::agent-1", started_at_ms: 1 }] });
  drain([pane("tab-1::agent-1", "Update Fixture: agent-1"), pane("other::agent-4", "Another project: Import the price list")]);
  const rows = screen.locator(".gwt-updates__waiting-row");
  await expect(rows).toHaveCount(2);
  await expect(screen.locator("[data-updates-waiting]")).toContainText("Waiting for 2 tasks to finish.");
  await expect(rows.nth(1)).toContainText("Another project: Import the price list");
  await expect(screen.locator("[data-updates-waiting-task]")).toHaveCount(1);
  for (const [width, height] of [[1440, 1000], [1024, 900], [390, 844], [360, 800]]) {
    await page.setViewportSize({ width, height });
    expect(await screen.evaluate(node => node.scrollWidth - node.clientWidth), `nothing scrolls sideways at ${width}px`).toBeLessThanOrEqual(0);
    const path = info.outputPath(`gwt-updates-waiting-${width}.png`);
    await page.screenshot({ path });
    await info.attach(`gwt-updates-waiting-${width}`, { path, contentType: "image/png" });
  }
  await page.setViewportSize({ width: 1440, height: 1000 });
  drain([pane("tab-1::agent-1", "Update Fixture: agent-1")]);
  await expect(rows).toHaveCount(1);
  await rows.first().click();
  await expect(page.locator(".split-pane .task-talk")).toBeVisible();
  await expect(screen).toBeHidden();
  expect(kinds("apply_update_restart_now")).toEqual([]);
  expect(errors).toEqual([]);
});

// mobile-remote-access FR-071 (AC-081). Both colours are pictured here, since a
// develop pull request runs this file in the dark project alone.
for (const theme of ["dark", "light"]) {
  test(`on a phone in ${theme}, the update dialog keeps its buttons however many tasks it waits for`, async ({ page }, info) => {
    const { errors, host, screen, kinds } = await openProject(page, theme);
    const shoot = async (name: string) => {
      const path = info.outputPath(`gwt-updates-phone-${name}-${theme}.png`);
      await page.screenshot({ path });
      await info.attach(`gwt-updates-phone-${name}-${theme}`, { path, contentType: "image/png" });
    };
    const title = (issue: number) => `Keep the saved values when page ${issue} moves to another place`;
    const blocking = Array.from({ length: 24 }, (_, index) => ({ kind: "active_execution", worktree: `/a/long/way/to/the/folder/of/issue-${8100 + index}`,
      project_key: APP_PROJECT_KEY, issue_number: 8100 + index, title: title(8100 + index) }));
    const drain = (rows: object[]) => host.send({ kind: "issue_monitor_status", status: { enabled: true, autonomous_mode: false, state: "update_drain",
      update_drain: { version: "9.62.0", since: CHECKED_AT, reason: "auto", blocking: rows } } });
    drain(blocking);
    await expect(screen.locator(".gwt-updates__waiting-row")).toHaveCount(24);
    await page.setViewportSize({ width: 390, height: 664 });
    await shoot("screen");

    await screen.locator("[data-updates-apply]").click();
    const modal = page.locator("#update-modal");
    await expect(modal).toHaveAttribute("data-variant", "anyway");
    const rows = modal.locator(".update-modal__waiting li");
    await expect(rows).toHaveCount(24);
    await expect(rows.first()).toContainText(`#8100 ${title(8100)}`);
    await expect(modal).not.toContainText("/a/long/way");
    const keeps = async () => {
      for (const part of ["#update-modal-title", "[data-update-modal-stop-waiting]", "[data-update-modal-restart-now]"]) {
        await expect(modal.locator(part)).toBeInViewport({ ratio: 0.99 });
      }
    };
    await keeps();
    expect(await page.evaluate(() => document.documentElement.scrollWidth - innerWidth), "nothing scrolls sideways").toBeLessThanOrEqual(0);
    await shoot("dialog-many");
    // The last one is read with the buttons still there.
    await rows.last().scrollIntoViewIfNeeded();
    await expect(rows.last()).toBeInViewport({ ratio: 0.9 });
    await keeps();
    await shoot("dialog-many-last");

    // An open dialog follows what is left.
    drain(blocking.slice(0, 2));
    await expect(rows).toHaveCount(2);
    await shoot("dialog-two");

    await modal.locator("[data-update-modal-restart-now]").click();
    // The screen behind the dialog asks the same question for itself.
    const asked = () => kinds("get_update_restart_impact").map(({ request_id }) => String(request_id)).filter(id => id.startsWith("update-restart-"));
    await expect.poll(() => asked().length).toBe(1);
    expect(kinds("apply_update_restart_now"), "a restart asks first").toEqual([]);
    host.send({ kind: "update_restart_impact", request_id: asked()[0], issue_numbers: [8100, 8101],
      blocking: [8100, 8101].map(issue => ({ kind: "active_pane", window_id: `tab-1::agent-${issue}`, label: `#${issue}`, state: "running" })) });
    await expect(modal.locator("[data-update-modal-confirm-restart]")).toBeInViewport({ ratio: 0.99 });
    await shoot("dialog-sure");
    expect(errors).toEqual([]);
  });
}

test("a downgrade is confirmed before anything is requested", async ({ page }, info) => {
  const theme = info.project.name.includes("light") ? "light" : "dark";
  const { errors, screen, kinds } = await openProject(page, theme);
  const older = screen.locator('.gwt-updates__release[data-version="9.60.0"]');
  await older.getByRole("button", { expanded: false }).click();
  await older.getByRole("button", { name: "Downgrade to v9.60.0" }).click();
  const dialog = page.getByRole("dialog", { name: "Downgrade to v9.60.0?" });
  await expect(dialog).toContainText("Data formats are not guaranteed");
  expect(kinds("apply_update_to_version")).toEqual([]);
  await dialog.getByRole("button", { name: "Cancel" }).click();
  await expect(dialog).toHaveCount(0);
  expect(kinds("apply_update_to_version")).toEqual([]);
  expect(errors).toEqual([]);
});

// FR-036, FR-037.
test("the history is read at every width, and going back asks first", async ({ page }, info) => {
  const theme = info.project.name.includes("light") ? "light" : "dark";
  const { errors, host, screen, kinds } = await openProject(page, theme);
  const result = (outcome: string, from_version: string, to_version: string, recorded_at: string, extra = {}) =>
    ({ outcome, from_version, to_version, observed_version: to_version, attempt: 1, recorded_at, ...extra });
  host.status = { ...host.status, auto_apply_updates: true, auto_apply_updates_effective: true, update_hours: "night", history: [
    result("success", "9.60.0", "9.61.0", "2026-12-20T14:02:00Z"),
    result("failure", "9.60.0", "9.61.0", "2026-12-20T13:40:00Z", { attempt: 3,
      message: "Could not download https://github.com/akiojin/gwt/releases/download/v9.61.0/gwt-macos-arm64.tar.gz: the connection was lost" }),
    result("success", "9.61.0", "9.60.0", "2026-12-18T02:10:00Z"),
  ] };
  host.send({ kind: "update_settings", project_root: "/fixture", status: host.status });
  const rows = screen.locator(".gwt-updates__history-row");
  await expect(rows).toHaveCount(3);
  await expect(screen).toContainText("gwt updates by itself between 23:00 and 6:00");
  for (const [width, height] of [[1440, 1000], [1024, 900], [390, 844], [360, 800]]) {
    await page.setViewportSize({ width, height });
    await rows.first().scrollIntoViewIfNeeded();
    expect(await screen.evaluate(node => node.scrollWidth - node.clientWidth), `nothing scrolls sideways at ${width}px`).toBeLessThanOrEqual(0);
    const path = info.outputPath(`gwt-updates-history-${width}.png`);
    await page.screenshot({ path });
    await info.attach(`gwt-updates-history-${width}`, { path, contentType: "image/png" });
  }
  await page.setViewportSize({ width: 1440, height: 1000 });
  await screen.getByRole("button", { name: "Go back to 9.60.0" }).click();
  const dialog = page.getByRole("dialog", { name: "Downgrade to v9.60.0?" });
  await expect(dialog).toContainText("Automatic updates turn off");
  expect(kinds("apply_update_to_version")).toEqual([]);
  const path = info.outputPath("gwt-updates-go-back.png");
  await page.screenshot({ path });
  await info.attach("gwt-updates-go-back", { path, contentType: "image/png" });
  await dialog.getByRole("button", { name: "Confirm downgrade" }).click();
  expect(kinds("set_auto_apply_updates")).toMatchObject([{ enabled: false }]);
  expect(kinds("apply_update_to_version")).toMatchObject([{ version: "9.60.0" }]);
  expect(errors).toEqual([]);
});

// SPEC installer-and-update FR-108 (AC-123).
test("an installed update that waits for Windows says what to do", async ({ page }, info) => {
  const theme = info.project.name.includes("light") ? "light" : "dark";
  const { errors, host, screen } = await openProject(page, theme);
  host.status = { ...host.status, awaiting_os_restart: "9.62.0" };
  host.send({ kind: "update_settings", project_root: "/fixture", status: host.status });
  await expect(screen.locator("[data-updates-status]")).toHaveText("9.62.0 is installed");
  await expect(screen.locator("[data-updates-os-restart]")).toContainText("Restart Windows to start using 9.62.0.");
  await expect(screen.locator("[data-updates-apply]")).toHaveCount(0);
  for (const [width, height] of [[1440, 1000], [390, 844]]) {
    await page.setViewportSize({ width, height });
    expect(await screen.evaluate(node => node.scrollWidth - node.clientWidth), `nothing scrolls sideways at ${width}px`).toBeLessThanOrEqual(0);
    const path = info.outputPath(`gwt-updates-os-restart-${width}.png`);
    await page.screenshot({ path });
    await info.attach(`gwt-updates-os-restart-${width}`, { path, contentType: "image/png" });
  }
  expect(errors).toEqual([]);
});
