// The Issues window and the workspace overview, read from their source and CSS.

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
const appJs = readFileSync(resolve(here, "../app.js"), "utf8");
const knowledgeSurfaceSource = readFileSync(
  resolve(here, "../knowledge-kanban-surface.js"),
  "utf8",
);
const appSource = [appJs, knowledgeSurfaceSource].join("\n");
const componentsCss = readFileSync(
  resolve(here, "../styles/components.css"),
  "utf8",
);

test("Knowledge windows install periodic cache-first refresh for external state changes", () => {
  assert.match(
    appSource,
    /KNOWLEDGE_AUTO_REFRESH_INTERVAL_MS/,
    "expected a named Knowledge auto-refresh interval constant",
  );
  assert.match(
    appSource,
    /ensureKnowledgeAutoRefresh/,
    "expected Knowledge windows to install an auto-refresh helper",
  );
  assert.match(
    appSource,
    /setInterval[\s\S]{0,900}?refreshVisibleKnowledgeWindows\(\)/,
    "expected auto-refresh to publish a visibility-gated revision check",
  );
  const refreshFlush = knowledgeSurfaceSource.slice(
    knowledgeSurfaceSource.indexOf("function flushVisibleKnowledgeWindows("),
    knowledgeSurfaceSource.indexOf("function clearKnowledgeBridgeState("),
  );
  assert.match(refreshFlush, /kind: "check_knowledge_revision"/);
  assert.match(refreshFlush, /requestKnowledgeBridge\(windowId, state\.kind, false\)/,
    "changed revisions must stay cache-first");
  assert.doesNotMatch(
    refreshFlush,
    /requestKnowledgeBridge\([^)]*,\s*true\s*\)/,
    "auto-refresh must not surface GitHub auth failures while cached entries are visible",
  );
  assert.match(
    appSource,
    /state\.loading\s*\|\|\s*state\.refreshing\s*\|\|\s*state\.searching\s*\|\|\s*state\.searchInFlight/,
    "expected auto-refresh to skip while user-visible work is active",
  );
});

test("app initializes Launch Pending before Knowledge surface construction", () => {
  const launchPendingDeclaration = appSource.indexOf(
    "const launchPending = createLaunchPendingController({",
  );
  const knowledgeSurfaceConstruction = appSource.indexOf("createKnowledgeKanbanSurface({");
  assert.notEqual(
    launchPendingDeclaration,
    -1,
    "expected app.js to declare the shared Launch Pending controller",
  );
  assert.notEqual(
    knowledgeSurfaceConstruction,
    -1,
    "expected app.js to construct the Knowledge surface",
  );
  assert.ok(
    launchPendingDeclaration < knowledgeSurfaceConstruction,
    "Knowledge surface wiring must not read launchPending before it is initialized",
  );
});

test("Issue/SPEC semantic search uses an OPEN-only direct WebSocket send", () => {
  const directSend = appJs.match(
    /function sendKnowledgeSemanticSearchNow\(message\) \{[\s\S]*?\n      \}/,
  )?.[0];
  assert.ok(directSend, "expected a dedicated semantic direct-send helper");
  assert.match(directSend, /activeSocket\.readyState !== WebSocket\.OPEN/);
  assert.match(directSend, /activeSocket\.send\(JSON\.stringify\(message\)\)/);
  assert.doesNotMatch(
    directSend,
    /pendingMessages|\bsend\(message\)/,
    "semantic direct send must have no path into the generic pending queue",
  );
  assert.doesNotMatch(
    knowledgeSurfaceSource,
    /Searching semantic index/,
    "Issue semantic searching status stays silent",
  );
});

test("Kanban removes legacy open and closed list scope controls", () => {
  assert.doesNotMatch(
    appSource,
    /data-knowledge-scope/,
    "Kanban should not render the legacy Open/Closed scope toggle",
  );
  assert.doesNotMatch(
    appSource,
    /listScope|list_scope|switchKnowledgeListScope/,
    "Kanban should not keep the legacy listScope request contract",
  );
});

test("Workspace Overview List + Detail panes own their scroll boundaries", () => {
  const listPaneRule = componentsCss.match(/\.workspace-overview-list-pane\s*\{[^}]+\}/);
  assert.ok(
    listPaneRule,
    "expected .workspace-overview-list-pane rule in components.css",
  );
  assert.match(
    listPaneRule[0],
    /overflow:\s*auto/,
    "Workspace list pane must own overflow for long Workspace and agent lists",
  );

  const queueRule = componentsCss.match(/\.workspace-agent-queue\s*\{[^}]+\}/);
  assert.ok(queueRule, "expected .workspace-agent-queue rule in components.css");
  assert.match(
    queueRule[0],
    /border-top:/,
    "Unassigned Agents must remain visually separated from Workspace rows",
  );

  const detailRule = componentsCss.match(/\.workspace-overview-detail-pane\s*\{[^}]+\}/);
  assert.ok(
    detailRule,
    "expected .workspace-overview-detail-pane rule in components.css",
  );
  assert.match(detailRule[0], /min-height:\s*0/);
  assert.match(detailRule[0], /overflow:\s*auto/);
  assert.doesNotMatch(
    componentsCss,
    /\.workspace-kanban-board|\.workspace-unassigned\b|\.workspace-kanban-detail-pane/,
    "Workspace Overview must not keep retired Workspace-specific Kanban CSS hooks",
  );
});

test("Kanban card click uses targeted Issue/SPEC selection", () => {
  assert.match(
    appSource,
    /knowledge-detail-pane/,
    "expected Knowledge Bridge to retain the right-side detail pane",
  );
  assert.match(
    appSource,
    /addEventListener\("click"[\s\S]{0,500}?requestKnowledgeDetail/,
    "expected card click to request detail inside the split-pane Kanban surface",
  );
  assert.match(
    appSource,
    /function renderKnowledgeSelection[\s\S]{0,1600}?renderKnowledgeDetailOnly/,
    "expected Issue/SPEC selection to update row/card identity and the right pane through a targeted renderer",
  );
  assert.match(
    appSource,
    /if \(explicit\) \{\s*renderKnowledgeSelection/,
    "explicit selection uses the targeted renderer",
  );
  assert.doesNotMatch(
    appSource,
    /requestKnowledgeDetail\(windowId, state\.kind, entry\.number\);\s*renderKnowledgeBridge/,
    "the shared click handler must let the kind-aware dispatcher choose full versus targeted rendering",
  );
});

test("Knowledge detail surfaces related Work and Session traces with Focus or Resume actions", () => {
  assert.match(
    appSource,
    /related_works/,
    "expected Knowledge detail renderer to consume related_works",
  );
  assert.match(
    appSource,
    /related_work_count[\s\S]{0,300}?related_session_count|related_session_count[\s\S]{0,300}?related_work_count/,
    "expected Knowledge list rows/cards to surface related Work and Session counts",
  );
  const relatedStart = appSource.indexOf("function knowledgeRelatedLiveSessionIds");
  assert.ok(relatedStart >= 0, "expected related session focus/resume helpers");
  const relatedEnd = appSource.indexOf(
    "function filteredIssueEntries",
    relatedStart,
  );
  assert.ok(relatedEnd > relatedStart, "expected related helpers before the list");
  const relatedBody = appSource.slice(relatedStart, relatedEnd);
  assert.match(
    relatedBody,
    /function findKnowledgeRelatedLiveWindow\(agent,\s*session(?:,\s*liveSessionWindowsByConversation)?\)/,
    "running related session detection must see both the Work agent and Session row",
  );
  assert.match(
    relatedBody,
    /session\?\.agent_session_id/,
    "running related session detection should compare the agent-tool conversation id",
  );
  assert.match(
    relatedBody,
    /session\?\.is_active !== false[\s\S]{0,240}?agent\?\.session_id|agent\?\.session_id[\s\S]{0,240}?session\?\.is_active !== false/,
    "Work-level session ids should only focus the current Session row",
  );
  assert.match(
    relatedBody,
    /windowData\?\.session_id/,
    "running related session detection should compare the live window session id",
  );
  assert.match(
    appSource,
    /getWorkspaceWindows:\s*\(\)\s*=>[\s\S]{0,240}?allProjectWindowIds\(\)[\s\S]{0,240}?workspaceWindowById/,
    "Knowledge surface must scan project workspace windows, not only mounted terminal maps",
  );
  assert.match(
    relatedBody,
    /getWorkspaceWindows/,
    "running related session detection should include project workspace windows",
  );
  assert.match(
    knowledgeSurfaceSource,
    /findKnowledgeRelatedLiveWindow\(\s*agent,\s*item, liveWindows/,
    "per-session actions must pass the specific Session row to live-window detection",
  );
  assert.match(
    relatedBody,
    /liveSessionWindowsByConversation/,
    "related sessions should build a conversation-id live window index across related gwt sessions",
  );
  assert.match(
    relatedBody,
    /const conversationWindow[\s\S]{0,220}?liveSessionWindowsByConversation\?\.get/,
    "past rows for a conversation that is currently live in another gwt session should render Focus, not Resume",
  );
  assert.match(
    appSource,
    /scheduleKnowledgeRelatedWorkRefresh/,
    "Knowledge windows should expose a cache-first refresh hook for Work/Session changes",
  );
  const relatedRefreshStart = knowledgeSurfaceSource.indexOf(
    "function scheduleKnowledgeRelatedWorkRefresh",
  );
  const relatedRefreshEnd = knowledgeSurfaceSource.indexOf(
    "function applyLocalKnowledgeFilter",
    relatedRefreshStart,
  );
  assert.ok(
    relatedRefreshStart >= 0 && relatedRefreshEnd > relatedRefreshStart,
    "expected a bounded Related Work refresh scheduler",
  );
  assert.match(
    knowledgeSurfaceSource.slice(relatedRefreshStart, relatedRefreshEnd),
    /requestKnowledgeBridge\(windowId,\s*state.kind,\s*false\)/,
    "Related Work outcome refreshes must remain cache-first",
  );
  assert.match(
    appSource,
    /function renderActiveWorkProjection\(snapshot\)[\s\S]{0,1200}?scheduleKnowledgeRelatedWorkRefresh\(\)/,
    "active Work projection changes should refresh Knowledge related Work traces",
  );
  assert.match(
    appSource,
    /case "workspace_resume_agent_started":[\s\S]{0,500}?scheduleKnowledgeRelatedWorkRefresh\(true\)/,
    "Resume/Launch acks should refresh Knowledge related Session traces",
  );
  assert.match(
    relatedBody,
    /resume_workspace_agent/,
    "historical related sessions should reuse the Workspace resume event",
  );
  assert.match(
    knowledgeSurfaceSource,
    /openRelated[\s\S]{0,120}?focusWindowLocally[\s\S]{0,80}?sendWindowFocus/,
    "running related sessions should reuse the normal window focus path",
  );
  assert.doesNotMatch(
    relatedBody,
    /Launch Agent/,
    "related sessions should not open a new Launch Agent flow",
  );
  assert.match(
    componentsCss,
    /\.knowledge-related-works\b/,
    "expected CSS hook for related Work detail rows",
  );
});

test("Issue Related Work Resume shares one canonical operation identity with pending and payload (FR-628)", () => {
  const resumeStart = knowledgeSurfaceSource.indexOf(
    "function resumeKnowledgeRelatedSession",
  );
  assert.ok(resumeStart >= 0, "expected the Issue Related Work Resume producer");
  const resumeEnd = knowledgeSurfaceSource.indexOf(
    "function filteredIssueEntries",
    resumeStart,
  );
  assert.ok(resumeEnd > resumeStart, "expected a bounded Related Work Resume producer");
  const resumeSource = knowledgeSurfaceSource.slice(resumeStart, resumeEnd);

  assert.match(
    resumeSource,
    /const operationId = createLaunchOperationId\("resume"\);/,
    "the producer must create one canonical Resume operation identity",
  );
  assert.match(
    resumeSource,
    /launchPending\.begin\(\s*knowledgeRelatedWorkPendingKey\(sessionId\),\s*"Resume",\s*operationId,?\s*\)/,
    "the pending entry must retain that exact operation identity",
  );
  assert.match(
    resumeSource,
    /send\(\{[\s\S]*?kind:\s*"resume_workspace_agent",[\s\S]*?operation_id:\s*operationId,[\s\S]*?session_id:\s*sessionId,/,
    "the outbound Resume request must carry the same operation identity",
  );
});
