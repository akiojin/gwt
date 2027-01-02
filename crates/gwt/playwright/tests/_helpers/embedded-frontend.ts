/* SPEC-1939 Phase 12 — shared Playwright fixture for the embedded gwt
 * frontend.
 *
 * Provides a `page.route` handler that serves `crates/gwt/web/**` directly
 * so behaviour specs can boot the full frontend without launching a live
 * `gwt` GUI process. The companion specs install their own WebSocket stub
 * so they can drive deterministic backend events. See
 * `tests/kanban.spec.ts` and `tests/index-status.spec.ts` for examples.
 */
import path from "node:path";
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";

const WEB_ROOT = path.resolve(process.cwd(), "crates/gwt/web");

// Issue #4538: `/` is the Hub; the Project workspace lives at
// `/p/<repo-hash>`. Behaviour specs drive the Project app, so APP_URL is a
// fixed Project route and HUB_URL is the root picker.
export const ORIGIN_URL = "http://gwt-playwright.local/";
export const APP_PROJECT_KEY = "0123456789abcdef";
export const APP_URL = `${ORIGIN_URL}p/${APP_PROJECT_KEY}`;
export const HUB_URL = ORIGIN_URL;
// Issue #7639: `/` opens on Home; the picker is its Projects view.
export const HUB_PROJECTS_URL = `${ORIGIN_URL}?view=projects`;

const ROOT_MODULES = new Set([
  "app.js",
  "pm-chat.js",
  // Monitor: why work does not start, and addresses in terminal output.
  "monitor-issues.js",
  "start-notes.js",
  "asked-twice.js",
  "issue-talk.js",
  "terminal-links.js",
  "terminal-widths.js",
  // Issue #7648 — Execution environments island host imported by app.js.
  "execution-environments.js",
  "login-text.js",
  // Issue #7740 — shared header and footer imported by app.js, hub-app.js and frontend-route.js.
  "app-chrome.js",
  // Issue #7639 — Home conversation host imported by hub-app.js.
  "home-conversation.js",
  "project-chat.js",
  "site-work.js",
  "task-screen.js",
  "task-conversation.js",
  "task-sessions.js",
  "task-standing.js",
  "task-answers.js",
  "composer-files.js",
  "outbox.js",
  "side-list.js",
  "screen-history.js",
  "project-picture.js",
  "project-list-now.js",
  "all-notices.js",
  "notice-list.js",
  "tasks-view.js",
  "recent.js",
  "finished-work.js",
  "needs-you.js",
  "chat-notices.js",
  "pm-notices.js",
  "pm-reply.js",
  "attachment-upload.js",
  // Issue #7731 — first-run setup host imported by hub-app.js and settings-surface.js.
  "first-run-setup.js",
  "initial-setup.js",
  "setup-python.js",
  "open-project.js",
  "project-execution-environments.js",
  "projects-folder.js",
  "registration-notice.js",
  "project-specs.js",
  "project-page.js",
  "say.js",
  "project-themes.js",
  "project-requests.js",
  "repository-screen.js",
  // SPEC #7007 T-014 — typed window command error presentation imported by app.js.
  "window-command-error.js",
  // Issue #4538 — route bootstrap, route helpers, and the Hub picker.
  "frontend-bootstrap.js",
  "frontend-route.js",
  "hub-app.js",
  // SPEC-2008 Phase 38 — Agent Kanban window surface.
  "agent-kanban-surface.js",
  "agent-activity-model.js",
  // SPEC-2013 2026-06-16 amendment — quiet Agent completion notices.
  "agent-completion-notifications.js",
  "project-page-metadata.js",
  // SPEC #3206 — shared floating-toast primitive (alerts + notification history).
  "toast-host.js",
  // SPEC #3206 v2 — notification center (bell + unread badge + drawer).
  "notification-center.js",
  "notification-settings.js",
  "notification-storage.js",
  // SPEC-3064 Phase 3 (E6c) — Board & Logs window surface.
  "logs-surface.js",
  "command-output.js",
  "message-storage.js",
  "branch-cleanup-modal.js",
  // SPEC-2009 Phase 7 (FR-064..FR-067): Branches detail-check reconnect
  // self-heal / last-known retention / stale-load guard.
  // SPEC-3064 Phase 3 (E6b) — Branches window & branch cleanup surface.
  "branches-cleanup-surface.js",
  // SPEC-2013 FR-012 — confirm modal shown when closing a project tab
  // while one or more agent panes are still running.
  "close-project-confirm-modal.js",
  "phone-connection.js",
  "hub-machine-screens.js",
  "github-apps.js",
  "github-sign-in.js",
  "supported-agents.js",
  "agent-tools.js",
  "project-autonomy.js",
  "qr-code.js",
  "project-execution-policy-model.js",
  "time-format.js",
  // Issue #2704 — terminal-focus guard for modal-friendly workspace renders.
  "clone-modal-focus-guard.js",
  // SPEC-3064 Phase 3 (E6a) — File Tree window surface.
  // Issue #4777 T-1 — rail surface selection (Issues / Agents / Board / Settings).
  "surface-rail.js",
  "split-surfaces.js",
  "agents-surface.js",
  "agent-avatar.js",
  "focus-trap.js",
  "startup-metrics.js",
  "hotkey.js",
  "shortcuts.js",
  "index-settings-panel.js",
  // SPEC-3431 FR-026 — PM settings panel.
  "pm-settings-panel.js",
  // SPEC-2014 2026-05-29 — Launch Agent setting controls (reasoning slider +
  // Auto toggle, count-adaptive segmented/select, boolean toggle).
  "launch-controls.js",
  "launch-pending-controller.js",
  // SPEC-3064 Phase 3 (E5) — Launch Wizard surface.
  "launch-wizard-surface.js",
  "confirm-sheet.js",
  "start-by-hand.js",
  "connection-overlay.js",
  // Issue #2698 PR 1 (B7) — defer destructive wizard re-renders.
  // SPEC-3064 Phase 3 (E6d) — Knowledge Bridge (Kanban) window surface.
  "knowledge-kanban-surface.js",
  "control-explanations.js",
  "migration-modal.js",
  "operator-shell.js",
  "folder-picker.js",
  // SPEC-3064 Phase 3 (E6e) — Profile window surface.
  "profile-window-surface.js",
  // SPEC-3064 Phase 3 (E3) — Project Index window surface.
  "project-index-search-surface.js",
  // SPEC-3064 Phase 3 (E7) — Project & workspace shell chrome surface.
  "project-shell-surface.js",
  // SPEC-2013 2026-06-16 amendment — internal Project Switcher popover.
  // SPEC-3064 Phase 3 (E1) — provider usage & rate limits surface.
  "provider-usage-surface.js",
  // SPEC-3015 — generated protocol enum contract + extracted window runtime
  // state helpers.
  "protocol-enums.js",
  // SPEC-3245 — shared semantic worktree form presentation helpers.
  "workspace-window.js",
  "footer-info.js",
  "window-worktree-form.js",
  "window-runtime-state.js",
  // SPEC #2780 — Release Notes window opened from #app-version label.
  "release-notes-window.js",
  "bug-report.js",
  "guide.js",
  "developer-mode.js",
  "team-settings.js",
  "pm-overview.js",
  "home-path.js",
  "project-cleanup.js",
  "project-containers.js",
  // SPEC-2809 — Console window per-kind tab live tail.
  // SPEC-3064 Phase 3 (E4) — Settings windows surface.
  "settings-surface.js",
  "project-hooks.js",
  "project-memory.js",
  "socket-receive-dispatcher.js",
  "ui-state-store.js",
  // Issue #3365 — render-key exception safety + degradation banner.
  "issue-render-sync.js",
  "render-degradation-banner.js",
  "workspace-state-notice.js",
  "react/islands.js",
  // SPEC-3064 Phase 3 (E2) — terminal attachments & clipboard surface.
  "terminal-attachments.js",
  "terminal-copy-shortcut.js",
  "terminal-context-menu.js",
  "terminal-output-buffer.js",
  "terminal-wheel-scroll.js",
  "terminal-viewport-reflow.js",
  // Issue #7702 — IME commit gate imported by app.js.
  "terminal-input-commit.js",
  "theme-manager.js",
  "theme-toggle.js",
  "ui-trace-profiler.js",
  "ui-trace-wiring.js",
  "update-cta.js",
  "issue-other-surface.js",
  // SPEC-2359 US-42 — Workspace Resume Picker modal renderer.
]);

// These pages have no gwt behind them, and how a task stands is gwt's to say
// (work-item-model-unification FR-018). The Tasks surface is served with a
// stand-in that answers from gwt's own table, for what the fixture sends.
// A decision changes what gwt sends even when no window or queue row changed.
const TASKS_SURFACE = "/knowledge-kanban-surface.js";
const REAL_TASKS_SURFACE = "/knowledge-kanban-surface.real.js";
const WAITS = "/usage limit reached|^Resuming with another account$|^Waiting to resume/";

async function standInFor(pathname: string): Promise<string | null> {
  if (pathname !== TASKS_SURFACE) return null;
  const tests = path.join(WEB_ROOT, "__tests__");
  const [core, table] = await Promise.all([readFile(path.join(tests, "task-standings-core.mjs"), "utf8"),
    readFile(path.join(tests, "fixtures/task-states.json"), "utf8")]);
  return `${core.replace("export function standIn", "function standIn")}
import { createKnowledgeKanbanSurface as real } from "${REAL_TASKS_SURFACE}";
export * from "${REAL_TASKS_SURFACE}";
const { withStandings } = standIn(${table});
export function createKnowledgeKanbanSurface(deps) {
  const { agentActivityModel, windowCatalogModel, getWorkspaceWindows } = deps;
  const questions = new Set();
  const surface = withStandings(real(deps), number => {
    const ids = (agentActivityModel?.read().byIssue[number] ?? []).map(agent => agent.window_id);
    const { runtimeStates = {}, waitingDetails = {} } = windowCatalogModel?.read().catalog ?? {};
    const windows = getWorkspaceWindows?.() ?? [], detail = ids.map(id => waitingDetails[id]).find(Boolean) ?? null;
    return { detail, asked: questions.has(number) ? "waiting" : ${WAITS}.test(detail ?? "") ? "paused" : null,
      agents: ids.map(id => runtimeStates[id] ?? windows.find(item => item.id === id)?.status ?? "running") };
  }, [agentActivityModel, windowCatalogModel].filter(Boolean), () => [...questions]);
  globalThis.__gwtAsked = (number, question) => {
    if (question) questions.add(number);
    else questions.delete(number);
    surface.tellStandings();
  };
  return surface;
}
`;
}

/** `origin` stands for the address the person reached gwt at. */
export async function installEmbeddedRoutes(page: any, origin = ORIGIN_URL): Promise<void> {
  await page.route(`${origin}**`, async (route: any) => {
    const url = new URL(route.request().url());
    // Settings > System asks for the phone connection when it opens. This
    // stands in for a build that has none; a test of its own registers more.
    if (url.pathname === "/internal/mobile/panel") {
      await route.fulfill({ json: { available: false, pairing: { stage: "none" } } });
      return;
    }
    const standIn = await standInFor(url.pathname);
    if (standIn) {
      await route.fulfill({ body: standIn, contentType: "text/javascript" });
      return;
    }
    const assetPath = resolveAssetPath(url.pathname);
    if (!assetPath) {
      await route.fulfill({
        status: 404,
        contentType: "text/plain",
        body: `No test asset for ${url.pathname}`,
      });
      return;
    }
    await route.fulfill({
      path: assetPath,
      contentType: contentTypeFor(assetPath),
    });
  });
}

// Native CDP pages deliberately avoid Playwright's page and route fixtures.
export async function serveEmbeddedFrontend() {
  const server = createServer(async (request, response) => {
    const pathname = new URL(request.url ?? "/", ORIGIN_URL).pathname;
    if (pathname === "/favicon.ico") {
      response.writeHead(204).end();
      return;
    }
    const assetPath = resolveAssetPath(pathname);
    try {
      const standIn = await standInFor(pathname);
      if (standIn) {
        response.writeHead(200, { "Content-Type": "text/javascript" }).end(standIn);
        return;
      }
      if (assetPath) {
        const body = await readFile(assetPath);
        response.writeHead(200, { "Content-Type": contentTypeFor(assetPath) }).end(body);
        return;
      }
    } catch { /* Report a missing fixture asset to the browser. */ }
    response.writeHead(404).end();
  });
  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolve);
  });
  const address = server.address();
  if (!address || typeof address === "string") throw new Error("Missing embedded fixture server address");
  return {
    origin: `http://127.0.0.1:${address.port}`,
    close: () => new Promise<void>((resolve, reject) => {
      server.close(error => error ? reject(error) : resolve());
    }),
  };
}

function resolveAssetPath(pathname: string): string | null {
  if (pathname === "/" || pathname === "/index.html" || /^\/p\/[0-9a-f]{16}$/.test(pathname)) {
    return path.join(WEB_ROOT, "index.html");
  }
  // The words of the language gwt shows; in English there are none.
  // GWT_SCREEN_LANGUAGE=ja shows every screen of a test in Japanese.
  if (pathname === "/words.js") {
    const language = process.env.GWT_SCREEN_LANGUAGE;
    return path.join(WEB_ROOT, language ? `words/${path.basename(language)}.js` : "words.js");
  }
  if (pathname === "/assets/xterm/xterm.css") {
    return path.join(WEB_ROOT, "vendor/xterm/xterm.css");
  }
  if (pathname === "/assets/xterm/xterm.mjs") {
    return path.join(WEB_ROOT, "vendor/xterm/xterm.mjs");
  }
  if (pathname === "/assets/xterm/addon-fit.mjs") {
    return path.join(WEB_ROOT, "vendor/xterm/addon-fit.mjs");
  }
  // SPEC-2009 Phase 2b: highlight.js bundled module + dark theme.
  if (pathname === "/assets/highlight/highlight.min.js") {
    return path.join(WEB_ROOT, "vendor/highlight/highlight.min.js");
  }
  if (pathname === "/assets/highlight/github-dark.min.css") {
    return path.join(WEB_ROOT, "vendor/highlight/github-dark.min.css");
  }
  if (pathname.startsWith("/assets/fonts/")) {
    return path.join(WEB_ROOT, "fonts", path.basename(pathname));
  }
  if (pathname.startsWith("/site/")) {
    return path.join(WEB_ROOT, "site", path.basename(pathname));
  }
  if (pathname.startsWith("/styles/")) {
    return path.join(WEB_ROOT, "styles", path.basename(pathname));
  }
  const moduleName = pathname === REAL_TASKS_SURFACE ? TASKS_SURFACE.slice(1) : pathname.slice(1);
  if (ROOT_MODULES.has(moduleName)) {
    return path.join(WEB_ROOT, moduleName);
  }
  return null;
}

function contentTypeFor(assetPath: string): string {
  if (assetPath.endsWith(".html")) return "text/html";
  if (assetPath.endsWith(".css")) return "text/css";
  if (assetPath.endsWith(".js") || assetPath.endsWith(".mjs")) {
    return "text/javascript";
  }
  if (assetPath.endsWith(".woff2")) return "font/woff2";
  if (assetPath.endsWith(".png")) return "image/png";
  return "application/octet-stream";
}
