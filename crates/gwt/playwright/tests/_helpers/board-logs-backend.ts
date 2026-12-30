/* A stub backend for the Board and Logs screens (SPEC board-window FR-038..047,
 * logs-window FR-014..). It answers the reads these screens send with fixed,
 * invented records, and keeps every message the page sends. */
import type { Page } from "@playwright/test";

export type BoardLogsFixture = { surface: "board" | "logs"; entries: any[]; hasMoreBefore?: boolean; config?: any; logs?: any[]; output?: any; otherLogs?: any[]; works?: any[] };

export const text = (value: string) => ({ type: "text", text: value });
const paragraph = (...children: any[]) => ({ type: "paragraph", children });
export const at = (minute: number) => new Date(Date.UTC(2026, 11, 25, 1, 0) + minute * 60_000).toISOString();

const agent = (name: string, tool: string, color: string, session: string, work: string) => ({
  author_kind: "agent", author: tool, origin_agent_name: name, agent_color: color,
  origin_agent_id: tool.toLowerCase(), origin_session_id: session, audience: work ? [work] : [],
});
const post = (id: string, minute: number, kind: string, body: string, extra: Record<string, unknown> = {}) => ({
  id, kind, body, created_at: at(minute), updated_at: at(minute), author_kind: "agent", author: "Codex", mentions: [],
  audience: [], body_tree: [paragraph(text(body))], ...extra,
});

export const boardWorks = [
  { id: "work-names", title: "Rename the export settings", branch: "work/rename-settings", linked_issue_numbers: [212], lifecycle_state: "active",
    agents: [{ session_id: "session-birch", window_id: "agent-birch", agent_id: "claude", display_name: "Claude", affiliation_status: "assigned", workspace_id: "work-names" }] },
  { id: "work-import", title: "Import large files without stopping the window, one part at a time", branch: "work/import-parts", linked_issue_numbers: [219], lifecycle_state: "active", agents: [] },
  { id: "work-done", title: "Report failed downloads", branch: "work/failed-downloads", linked_issue_numbers: [180], lifecycle_state: "done", agents: [] },
];

const birch = agent("Birch", "Claude", "yellow", "session-birch", "work-names");
const cedar = agent("Cedar", "Codex", "cyan", "session-cedar", "work-import");

export const boardEntries = [
  post("done", 0, "status", "The download list now shows why a file failed.", { ...agent("Dahlia", "Codex", "cyan", "session-dahlia", "work-done"), title: "Issue #180 is finished" }),
  post("finding", 22, "impact", "", { ...cedar, title: "The date format changed",
    body_tree: [paragraph(text("The trial API returns dates as numbers.")),
      { type: "list", ordered: false, items: [{ children: [paragraph(text("Before: "), { type: "code", text: "\"2026-12-04\"" })] }, { children: [paragraph(text("After: "), { type: "code", text: "1796342400" })] }] }],
    body: "The trial API returns dates as numbers." }),
  post("question", 35, "question", "Should the old setting names keep working for one release?", { ...birch, title: "Old setting names", mentions: [{ target_kind: "user", target: "you", label: "You" }] }),
  post("answer", 42, "status", "One release in parentheses is enough, I think.", { ...cedar, audience: ["work-names"], parent_id: "question" }),
  post("answer-2", 50, "status", "I will do that.", { ...birch, parent_id: "answer" }),
  post("handoff", 58, "handoff", "The import part is ready for a check on Windows. The steps are in the issue.", { ...cedar, mentions: [{ target_kind: "agent", target: "claude", label: "Birch" }] }),
  post("user", 64, "status", "Please finish the setting names before the import.", { author_kind: "user", author: "You" }),
];

const log = (id: number, minute: number, severity: string, source: string, message: string, extra: Record<string, unknown> = {}) => ({
  id, severity, source, message, timestamp: at(minute), project_scope: "0123456789abcdef", fields: {}, ...extra,
});

// Oldest first, as the host sends them. The last one belongs to gwt itself.
export const logEntries = [
  log(1, 0, "info", "gwt::app_runtime", "Project opened"),
  log(2, 11, "info", "gwt.process.summary", "process end", { fields: { kind: "git", label: "git fetch origin", phase: "end", exit_code: 0, duration_ms: 1240, success: true } }),
  log(3, 18, "debug", "gwt::scheduler", "Queue read", { fields: { waiting: 2 } }),
  log(4, 24, "warn", "gwt_github::client", "GitHub answered slowly", { detail: "The issue list took 4.8 s.", fields: { kind: "gh", duration_ms: 4800 } }),
  log(5, 31, "error", "gwt::launch", "The agent did not start: the terminal could not be opened", { detail: "openpty: Device not configured", fields: { issue_number: 212, kind: "agent", exit_code: 1 } }),
  log(6, 37, "info", "gwt.process.summary", "process end", { fields: { kind: "docker", label: "docker compose up --detach", phase: "end", exit_code: 125, duration_ms: 15400, success: false } }),
  log(7, 44, "info", "gwt::board", "Two new Board posts were read"),
  log(8, 50, "info", "gwt::update", "gwt is up to date", { project_scope: undefined }),
];

const printed = (minute: number, kind: string, command: number, part: string, text: string, extra: Record<string, unknown> = {}) => ({ kind, command, part, text, at: at(minute), ...extra });

// What gwt's own commands printed. The start of the first one is gone.
export const commandOutput = {
  last: 5200, cut: ["git"],
  lines: [
    printed(3, "git", 40, "output", " 41 files changed, 902 insertions(+), 377 deletions(-)"),
    printed(3, "git", 40, "end", "", { exit_code: 0, duration_ms: 3120 }),
    printed(9, "agent", 7, "note", "[worktree] The work folder of task #212 is ready"),
    printed(14, "gh", 11, "start", "$ gh issue view 212 --json title,body,labels (cwd=/work/sample-app)"),
    printed(14, "gh", 11, "output", "{\"title\":\"Rename the export settings\",\"labels\":[]}"),
    printed(14, "gh", 11, "end", "", { exit_code: 0, duration_ms: 640 }),
    printed(20, "git", 41, "start", "$ git push origin work/rename-settings (cwd=/work/sample-app)"),
    printed(20, "git", 41, "output", "To https://example.com/sample-app.git"),
    printed(20, "git", 41, "output", " ! [rejected]        work/rename-settings -> work/rename-settings (fetch first)"),
    printed(20, "git", 41, "output", "error: failed to push some refs to 'https://example.com/sample-app.git'"),
    printed(20, "git", 41, "end", "", { exit_code: 1, duration_ms: 1480 }),
    printed(26, "docker", 3, "start", "$ docker compose up --detach (cwd=/work/sample-app)"),
    printed(26, "docker", 3, "output", " Container sample-app-db-1  Starting"),
  ],
};

export async function installBoardLogsBackend(page: Pick<Page, "addInitScript">, fixture: BoardLogsFixture) {
  await page.addInitScript(boardLogsBackend, fixture);
}

// Runs in the page before any module: it must not use anything outside itself.
export function boardLogsBackend(fixture: BoardLogsFixture) {
  const page = window as any;
  page.__gwtPlaywrightTestBridge = true;
  page.__sent = [];
  const projectKey = () => location.pathname.split("/").filter(Boolean).at(-1);
  const pane = (id: string, overrides: Record<string, unknown>) => ({
    id, title: id, preset: "agent", geometry: { x: 40, y: 40, width: 560, height: 340 }, geometry_revision: 0, z_index: 1,
    status: "running", minimized: false, maximized: false, pre_maximize_geometry: null, persist: true, purpose_title: null,
    dynamic_title: null, dynamic_title_detail: null, agent_id: null, session_id: null, agent_color: null, tab_group_id: null,
    tab_group_active: false, placement: { kind: "canvas" }, ...overrides,
  });
  const windows = [
    pane("board-window", { title: "Board", preset: "board", status: "idle", z_index: fixture.surface === "board" ? 100 : 2 }),
    pane("logs-window", { title: "Logs", preset: "logs", status: "idle", z_index: fixture.surface === "logs" ? 100 : 3 }),
    pane("agent-birch", { agent_name: "Birch", agent_id: "claude", session_id: "session-birch", agent_color: "yellow", linked_issue_number: 212 }),
  ];
  const workspaceState = () => ({ kind: "workspace_state", workspace: { app_version: "playwright", active_tab_id: "tab-1", recent_projects: [], tabs: [{
    id: "tab-1", title: "sample-app", project_key: projectKey(), project_root: "/fixture", project_scope: projectKey(), kind: "git",
    workspace: { viewport: { x: 0, y: 0, zoom: 1 }, windows: windows.map(data => ({ ...data })) } }] } });
  const activity = () => ({ kind: "active_work_projection", projection: { id: "fixture", active_works: fixture.works ?? [], agents: fixture.works?.flatMap((work: any) => work.agents) ?? [],
    local_agent_activity: { project_key: projectKey(), host_id: "fixture", observed_at: new Date().toISOString(), agents: [
      { window_id: "agent-birch", session_id: "session-birch", runtime_incarnation: 1, is_pm: false, issue_number: 212 }] } } });
  let socket: any = null;
  class FixtureWebSocket extends EventTarget {
    static CONNECTING = 0; static OPEN = 1; static CLOSING = 2; static CLOSED = 3;
    readyState = 0;
    url: string;
    constructor(url: string) {
      super();
      this.url = url;
      socket = this;
      setTimeout(() => {
        this.readyState = 1;
        this.dispatchEvent(new Event("open"));
        this.emit(workspaceState());
        this.emit(activity());
      }, 0);
    }
    send(raw: string) {
      const message = JSON.parse(raw);
      page.__sent.push(message);
      if (message.kind === "load_board") this.emit({ kind: "board_entries", id: message.id, entries: fixture.entries, has_more_before: Boolean(fixture.hasMoreBefore) });
      if (message.kind === "load_board_history") this.emit({ kind: "board_history_page", id: message.id, entries: [], has_more_before: false });
      if (message.kind === "load_logs") this.emit({ kind: "log_entries", id: message.id, entries: message.project_key
        ? (fixture.otherLogs ?? []).map(entry => ({ ...entry, project_scope: message.project_key }))
        : (fixture.logs ?? []).filter(entry => Boolean(entry.project_scope) === (message.scope === "project")) });
      if (message.kind === "load_command_output" && fixture.output) this.emit({ kind: "command_output", id: message.id, after: message.after, last: fixture.output.last,
        cut: message.after ? [] : fixture.output.cut, lines: message.after ? [] : fixture.output.lines });
      if (message.kind === "export_logs") this.emit({ kind: "logs_export", id: message.id, request_id: message.request_id, file_name: "gwt-diagnostics-2026-12-25T02-00-00Z.jsonl",
        text: `${JSON.stringify({ gwt_diagnostics: 1, records: 1 })}\n${JSON.stringify({ level: "Info", message: "Project opened" })}\n`, records: 1 });
      if (message.kind === "get_project_board_config" && fixture.config) this.emit({ kind: "project_board_config", project_root: message.project_root, ...fixture.config });
      if (message.kind === "focus_window") {
        const target = windows.find(data => data.id === message.id);
        if (target) { target.z_index = Math.max(...windows.map(data => data.z_index)) + 1; this.emit(workspaceState()); }
      }
    }
    close() { this.readyState = 3; this.dispatchEvent(new CloseEvent("close")); }
    emit(payload: unknown) { setTimeout(() => this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(payload) })), 0); }
  }
  Object.defineProperty(window, "WebSocket", { configurable: true, value: FixtureWebSocket });
  page.__emit = (payload: unknown) => socket.emit(payload);
}
