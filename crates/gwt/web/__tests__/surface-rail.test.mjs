/* Issue #4777 T-1 — the rail picks one of four surfaces.
 *
 * Issues / Agents / Board / Settings are the only places the user can be.
 * Each rail entry carries an icon and a visible label, reports the selected
 * surface with aria-pressed, and asks the host to open the surface on click.
 * Below 860px the rail turns into a horizontal strip across the top.
 */

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath, pathToFileURL } from "node:url";
import { dirname, resolve } from "node:path";
import { parseHTML } from "linkedom";

const here = dirname(fileURLToPath(import.meta.url));
const html = readFileSync(resolve(here, "../index.html"), "utf8");
const componentsCss = readFileSync(resolve(here, "../styles/components.css"), "utf8");

async function importSurfaceRail() {
  return import(pathToFileURL(resolve(here, "../surface-rail.js")).href);
}

test("surfaceForPreset folds every window preset into one of the four surfaces", async () => {
  const { surfaceForPreset } = await importSurfaceRail();
  const cases = {
    issue: "issues",
    issue_monitor: "issues",
    agent_kanban: "issues",
    spec: "issues",
    index: "issues",
    work: "issues",
    workspace: "issues",
    agent: "works",
    claude: "works",
    codex: "works",
    shell: "settings",
    console: "settings",
    board: "board",
    settings: "settings",
    branches: "issues",
    profile: "settings",
    logs: "settings",
    file_tree: "settings",
    pr: "issues",
    memo: "board",
  };
  for (const [preset, surface] of Object.entries(cases)) {
    assert.equal(surfaceForPreset(preset), surface, `preset ${preset}`);
  }
  for (const preset of ["unknown", "", null, undefined]) {
    assert.equal(surfaceForPreset(preset), null, `preset ${preset} belongs to no surface`);
  }
});

test("surfaceForWindow puts the PM apart from the agents by its role marker", async () => {
  const { surfaceForWindow } = await importSurfaceRail();
  assert.equal(surfaceForWindow({ preset: "claude", is_pm: true }), "pm");
  assert.equal(surfaceForWindow({ preset: "claude", is_pm: false }), "works");
  assert.equal(surfaceForWindow({ preset: "board" }), "board");
  assert.equal(surfaceForWindow({ preset: "settings", settingsSection: "issues" }), "settings");
  assert.equal(surfaceForWindow({ preset: "settings", settingsSection: "system" }), "settings");
  assert.equal(surfaceForWindow(null), null);
});

test("surface ownership retains authoritative roles and only routes the dedicated auxiliary views", async () => {
  const { surfaceForWindow } = await importSurfaceRail();
  assert.equal(surfaceForWindow({ preset: "shell", is_pm: true, surface_owner: "agents" }), "pm");
  for (const preset of ["agent", "claude", "codex"]) {
    assert.equal(surfaceForWindow({ preset, surface_owner: "pm", agent_name: null }), "works");
  }
  assert.equal(surfaceForWindow({ preset: "settings", surface_owner: "pm", settingsSection: "issues" }), "pm");
  assert.equal(surfaceForWindow({ preset: "settings", settingsSection: "issues" }), "settings", "legacy settings section stays a configuration route");
  assert.equal(surfaceForWindow({ preset: "shell", surface_owner: "agents" }), "settings");
  assert.equal(surfaceForWindow({ preset: "shell" }), "settings", "ordinary Shell has a rail host");
});

test("Issue #8708 separates project navigation from application tools", () => {
  const { document } = parseHTML(html);
  const surfacesGroup = document.getElementById("op-rail");
  assert.deepEqual(Array.from(surfacesGroup.querySelectorAll("button"), item =>
    item.dataset.surface || item.dataset.cmd), ["themes", "issues", "works", "agents", "board", "specs", "notifications", "open-index"]);
  const tools = document.getElementById("app-tools");
  assert.deepEqual(Array.from(tools.querySelectorAll("button"), item =>
    item.dataset.surface || item.dataset.cmd || item.id),
    ["settings", "branches", "open-logs", "open-profile"]);
  assert.equal(document.querySelector('#op-pm-entry, #op-pm-settings-button, [data-surface="pm"]'), null);
  const items = Array.from(surfacesGroup.querySelectorAll("[data-surface]"));
  assert.deepEqual(
    items.map((item) => item.dataset.surface),
    ["themes", "issues", "works", "agents", "board", "specs", "notifications"],
  );
  assert.deepEqual(
    items.map((item) => item.querySelector(".op-rail__surface-label")?.textContent.trim()),
    ["Themes", "Issues", "Monitor", "Agent history", "Board", "Specs", "Notifications"],
  );
  for (const item of items) {
    assert.equal(item.tagName, "BUTTON");
    assert.equal(item.getAttribute("type"), "button");
    assert.ok(item.querySelector(".op-rail__surface-icon"), `${item.dataset.surface} carries an icon`);
    assert.equal(item.getAttribute("aria-pressed"), "false");
    assert.ok(item.getAttribute("title"), `${item.dataset.surface} explains itself on hover`);
  }
  // The existing ⌘G Issues entry keeps its id so its wiring stays intact.
  assert.equal(items[1].id, "op-workspace-overview-entry");
  // Issue #7643: Themes leads the group, above the Issues it groups.
  assert.equal(items[0].dataset.surface, "themes");
});

test("applySurfaceSelection presses exactly the selected surface", async () => {
  const { applySurfaceSelection } = await importSurfaceRail();
  const { document } = parseHTML(html);
  const pressed = () =>
    Array.from(document.querySelectorAll("[data-surface]"))
      .filter((item) => item.getAttribute("aria-pressed") === "true")
      .map((item) => item.dataset.surface);

  applySurfaceSelection(document, "board");
  assert.deepEqual(pressed(), ["board"]);
  applySurfaceSelection(document, "agents");
  assert.deepEqual(pressed(), ["agents"]);
  applySurfaceSelection(document, "pm");
  assert.deepEqual(pressed(), []);
  applySurfaceSelection(document, null);
  assert.deepEqual(pressed(), []);
  // A window with an entry of its own is marked there, not on its host.
  const own = () => [...document.querySelectorAll("[data-window-preset]")]
    .filter(item => item.getAttribute("aria-pressed") === "true").map(item => item.dataset.windowPreset);
  for (const [surface, preset] of [["settings", "logs"], ["settings", "profile"], ["issues", "index"]]) {
    applySurfaceSelection(document, surface, preset);
    assert.deepEqual([pressed(), own()], [[], [preset]]);
  }
  applySurfaceSelection(document, "settings", "settings");
  assert.deepEqual([pressed(), own()], [["settings"], []]);
});

test("installSurfaceRail asks the host to open the clicked surface", async () => {
  const { installSurfaceRail } = await importSurfaceRail();
  const { document, window } = parseHTML(html);
  const opened = [];
  installSurfaceRail(document, { openSurface: (surface) => opened.push(surface) });
  for (const surface of ["settings", "agents", "board", "issues"]) {
    document
      .querySelector(`[data-surface="${surface}"]`)
      .dispatchEvent(new window.Event("click", { bubbles: true }));
  }
  assert.deepEqual(opened, ["settings", "agents", "board", "issues"]);
});

test("the navigation is one column beside the page and a sheet above the tabs at 860px and below", () => {
  assert.match(componentsCss, /grid-template-columns:\s*var\(--app-side-width\) 1fr;/);
  const narrow = componentsCss.match(/@media \(max-width: 860px\) \{([\s\S]*?)\n\}/);
  assert.ok(narrow, "expected a max-width: 860px block in components.css");
  assert.match(narrow[1], /grid-template-areas:[\s\S]*"tabs"/);
  assert.match(narrow[1], /\.workspace-tools \{\s*display: none;/);
  assert.match(narrow[1], /\.workspace-tools:has\(~ \.app-tabs \[aria-expanded="true"\]\) \{[^}]*position: fixed;/);
});

test("the selected surface is marked by a 2px accent edge, not only by color", () => {
  assert.match(
    componentsCss,
    /\.op-rail__surface\[aria-pressed="true"\] \{[^}]*border-left-color: var\(--color-accent\);/,
  );
});
