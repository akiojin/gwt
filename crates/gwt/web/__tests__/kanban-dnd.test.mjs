import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const here = dirname(fileURLToPath(import.meta.url));
// SPEC-3064 Phase 3 (E6d): the Kanban renderers moved from app.js into
// knowledge-kanban-surface.js; source-pattern asserts scan both files so
// shared helpers kept in app.js (clamp, createKnowledgeMarkdownBody) and
// the moved renderers stay covered.
const appSource = [
  readFileSync(resolve(here, "../app.js"), "utf8"),
  readFileSync(resolve(here, "../knowledge-kanban-surface.js"), "utf8"),
].join("\n");

test("Issue 8632: queue moves remain independent of retired lifecycle writes", () => {
  assert.doesNotMatch(appSource, /update_knowledge_bridge_phase|knowledge_bridge_phase_updated/);
  assert.match(appSource, /issue_monitor_queue_push/);
  assert.match(appSource, /issue_monitor_queue_remove/);
});

test("SPEC issue-window-sole-work-surface FR-048: rows are moved by buttons, not by dragging", () => {
  const surface = readFileSync(resolve(here, "../knowledge-kanban-surface.js"), "utf8");
  assert.doesNotMatch(surface, /draggable|dragstart|"drop"/);
});
