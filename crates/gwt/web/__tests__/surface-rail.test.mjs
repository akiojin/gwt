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

test("the navigation is one column beside the page and a sheet above the tabs at 860px and below", () => {
  assert.match(componentsCss, /grid-template-columns:\s*var\(--app-side-width\) 1fr;/);
  const narrow = componentsCss.match(/@media \(max-width: 860px\) \{([\s\S]*?)\n\}/);
  assert.ok(narrow, "expected a max-width: 860px block in components.css");
  assert.match(narrow[1], /grid-template-areas:[\s\S]*"tabs"/);
  assert.match(narrow[1], /\.workspace-tools \{\s*display: none;/);
  assert.match(narrow[1], /\.workspace-tools:is\(\[data-sheet="more"\], \[data-sheet="tasks"\]\) \{[^}]*position: fixed;/);
});

test("the selected surface is marked by a 2px accent edge, not only by color", () => {
  assert.match(
    componentsCss,
    /\.workspace-tools \.app-head__item\[aria-current="page"\],\s*\.side-row\[aria-current="page"\] \{[^}]*box-shadow: inset 2px 0 0 var\(--color-accent\);/,
  );
  assert.match(componentsCss, /\.project-screens__tab\[aria-current="page"\] \{[^}]*border-bottom-color: var\(--color-accent\);/);
});
