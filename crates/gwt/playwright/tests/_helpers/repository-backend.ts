/* A stub backend for the Branches screen (SPEC repository-browser-window
 * FR-077 to FR-109). Installed in the page before the app loads, so it may only
 * use what it is given.
 */
export type RepositoryFixture = {
  view: unknown;
  files: Record<string, unknown[]>;
  contents: Record<string, unknown>;
  kept: Record<string, string>;
};

const agent = (id: string, name: string) => ({ window_id: `tab-1::${id}`, name });
const branch = (name: string, extra: Record<string, unknown> = {}) => ({
  name, shared: false, upstream: `origin/${name}`, upstream_gone: false, ahead: 0, behind: 0,
  updated: "2026-12-22 18:20:00 +0900", issue: null, worktree: null, agents: [], kept: "Not merged into origin/develop", ...extra,
});
const worktree = (place: string, name: string | null, extra: Record<string, unknown> = {}) => ({
  path: `/fixture/${place}`, place, branch: name, agents: [], kept: null, readable: true, ...extra,
});
const text = (value: string) => ({ state: "text", text: value });

export const REPOSITORY: RepositoryFixture = {
  view: {
    path: "/fixture", base: "develop",
    branches: [
      branch("develop", { shared: true, behind: 2, worktree: "/fixture/develop", kept: "A shared branch" }),
      branch("main", { shared: true, behind: 14, kept: "A shared branch" }),
      branch("work/issue-142-invoice-export", { ahead: 3, issue: 142, worktree: "/fixture/work/issue-142", agents: [agent("agent-1", "Hana")] }),
      branch("work/issue-138-csv-import-of-long-customer-names", { ahead: 1, behind: 6, issue: 138, worktree: "/fixture/work/issue-138" }),
      branch("work/issue-131-login-timeout", { upstream_gone: true, issue: 131, worktree: "/fixture/work/issue-131" }),
      branch("work/issue-127-table-widths", { upstream: null, issue: 127, kept: null }),
    ],
    worktrees: [
      worktree("develop", "develop", { kept: "gwt works from this folder" }),
      worktree("work/issue-142", "work/issue-142-invoice-export", { agents: [agent("agent-1", "Hana")], kept: "In use by Hana" }),
      worktree("work/issue-138", "work/issue-138-csv-import-of-long-customer-names", { kept: "Has work that is not in origin/develop" }),
      worktree("work/issue-131", "work/issue-131-login-timeout"),
      worktree("work/issue-120", "work/issue-120-old-report", { kept: "Its folder is missing", readable: false }),
    ],
    github: [
      { name: "work/issue-151-monthly-report-with-a-long-name-from-another-computer", author: "Aki Mori", updated: "2026-12-24 09:12:00 +0900", issue: 151, merged: false },
      { name: "feature/dark-theme", author: "Ren Sato", updated: "2026-12-11 16:40:00 +0900", issue: null, merged: false },
      { name: "fix/typo", author: "Ren Sato", updated: "2026-11-30 11:05:00 +0900", issue: null, merged: true },
    ],
    github_checked_at: "2026-12-26T05:02:00Z",
    saved_work: {
      total: 24,
      copies: [
        { branch: "work/issue-119-export-of-very-long-customer-names", saved_at: "2026-12-25T02:14:09Z", commit: "4f1c2d8e9b7a6053c1d2e3f405162738495a6b7c", based_on: "9a8b7c6d5e4f30211203f4e5d6c7b8a99a8b7c6d", files: ["src/export/customers.ts", "src/export/columns.ts", "docs/資料.md"], file_count: 3, restore: "git branch recovered/work/issue-119-20261225T021409Z-4f1c2d8e9b7a 4f1c2d8e9b7a6053c1d2e3f405162738495a6b7c" },
        { branch: "work/issue-98", saved_at: "2026-12-11T09:40:00Z", commit: "0b1c2d3e4f5061728394a5b6c7d8e9f00b1c2d3e", files: ["notes.txt"], file_count: 1, restore: "git branch recovered/work/issue-98-20261211T094000Z-0b1c2d3e4f50 0b1c2d3e4f5061728394a5b6c7d8e9f00b1c2d3e" },
      ],
    },
    auto_cleanup: { device: "off", project: null, repository_known: true, recent: [] },
  },
  files: {
    "": [
      { path: "docs", name: "docs", directory: true },
      { path: "src", name: "src", directory: true },
      { path: ".gitignore", name: ".gitignore", directory: false },
      { path: "README.md", name: "README.md", directory: false },
    ],
    src: [
      { path: "src/export", name: "export", directory: true },
      { path: "src/main.ts", name: "main.ts", directory: false },
    ],
  },
  contents: {
    "src/main.ts": text("import { createServer } from \"./server\";\n\n// Starts the application and keeps the port it was given.\nconst server = createServer({ port: 3000 });\nserver.start();\n"),
  },
  kept: { "work/issue-127-table-widths": "Its last commit is not in origin/develop" },
};

export function installRepositoryBackend({ fixture, appOrigin, theme }: { fixture: RepositoryFixture; appOrigin: string; theme: string }) {
  // Init scripts can also run in the opaque document before app navigation.
  if (location.origin === appOrigin) localStorage.setItem("gwt:ui:theme", theme);
  (window as any).__gwtPlaywrightTestBridge = true;
  const sent: unknown[] = [];
  (window as any).__repositorySent = sent;
  const view = fixture.view as any;
  const clearing = { allowed: false, saved_work_days: 0 };
  let unused = [
    { id: "0000000000000001", folder: "~/Workspace/an-old-project-with-a-rather-long-folder-name", last_used: "2026-02-11T03:00:00Z", bytes: 398_000 },
    { id: "0000000000000002", folder: null, last_used: "2026-05-30T03:00:00Z", bytes: 14_000 },
  ];
  // The one in issue-131 is in a folder that can go as a whole.
  let buildCaches: { worktree: string; kept: string | null }[] = [
    { worktree: "/fixture/develop", kept: "gwt works from this folder" },
    { worktree: "/fixture/work/issue-142", kept: "In use by Hana" },
    { worktree: "/fixture/work/issue-138", kept: null },
    { worktree: "/fixture/work/issue-131", kept: null },
  ];
  const cacheBytes = (worktree: string) => worktree.endsWith("issue-131") ? 4_110_000_000 : worktree.endsWith("issue-138") ? 11_400_000_000 : 91_200_000_000;
  const projectKey = location.pathname.split("/")[2];
  class FixtureWebSocket extends EventTarget {
    static CONNECTING = 0;
    static OPEN = 1;
    static CLOSING = 2;
    static CLOSED = 3;
    readyState = 0;
    url: string;
    constructor(url: string) {
      super();
      this.url = url;
      setTimeout(() => { this.readyState = 1; this.dispatchEvent(new Event("open")); }, 0);
    }
    send(raw: string) {
      const message = JSON.parse(raw);
      sent.push(message);
      if (message.kind === "frontend_ready" && location.pathname !== "/") {
        this.emit({ kind: "workspace_state", workspace: {
          app_version: "playwright", active_tab_id: "tab-1", recent_projects: [],
          tabs: [{
            id: "tab-1", title: "Invoice app", project_root: "/fixture", project_key: projectKey, kind: "git",
            workspace: { viewport: { x: 0, y: 0, zoom: 1 }, windows: [] },
          }],
        } });
      }
      if (message.kind === "repository") {
        const reply = (body: object) => this.emit({ kind: "repository", request_id: message.request_id, ...body });
        if (message.action === "load") reply({ reply: "view", view });
        if (message.action === "check_github") {
          view.github = [{ name: "hotfix/pushed-just-now", author: "Aki Mori", updated: "2026-12-26 14:10:00 +0900", issue: null, merged: false }, ...view.github];
          reply({ reply: "view", view });
        }
        if (message.action === "list_files") reply({ reply: "files", entries: fixture.files[message.directory] ?? [], truncated: false });
        if (message.action === "read_file") reply({ reply: "file", content: fixture.contents[message.path] });
        if (message.action === "set_auto_cleanup") {
          view.auto_cleanup.project = message.mode;
          reply({ reply: "auto_cleanup", auto_cleanup: view.auto_cleanup });
        }
        if (message.action === "clearing") reply({ reply: "clearing", clearing });
        if (message.action === "set_clearing") {
          clearing.allowed = message.allowed ?? clearing.allowed;
          clearing.saved_work_days = message.saved_work_days ?? clearing.saved_work_days;
          reply({ reply: "clearing", clearing });
        }
        if (message.action === "clear_saved_work") {
          view.saved_work = { total: view.saved_work.total - message.commits.length, copies: view.saved_work.copies.filter((copy: any) => !message.commits.includes(copy.commit)) };
          reply({ reply: "saved_work_cleared", cleared: { commits: message.commits, kept: [] } });
        }
        if (message.action === "set_projects_aside") {
          const moved = unused.filter(({ id }) => message.all || message.projects.includes(id));
          unused = unused.filter(project => !moved.includes(project));
          reply({ reply: "projects_set_aside", moved: moved.length, folder: "~/.gwt/project-quarantine/2f1c6a0e-9d1b-4b7e-8a53-5f0d2c7b9e11" });
        }
        if (message.action === "measure_folder") reply({ reply: "folder_size", size: {
          bytes: message.worktree.endsWith("issue-131") ? 4_820_000_000 : 96_300_000_000,
          build_cache: buildCaches.some(({ worktree }) => worktree === message.worktree) ? cacheBytes(message.worktree) : 0,
        } });
        if (message.action === "build_caches") reply({ reply: "build_caches", build_caches: { caches: buildCaches, free_bytes: 38_600_000_000 } });
        if (message.action === "check_build_cache") reply({ reply: "build_cache_check", kept: null, bytes: message.measured ? null : cacheBytes(message.worktree) });
        if (message.action === "clear_build_cache") {
          buildCaches = buildCaches.filter(({ worktree }) => worktree !== message.worktree);
          reply({ reply: "build_cache_cleared", kept: null, bytes: cacheBytes(message.worktree), free_bytes: 50_000_000_000 });
        }
        if (message.action === "saved_work") reply({ reply: "saved_work", saved_work: view.saved_work });
        if (message.action === "check_saved_work") reply({ reply: "saved_work_check",
          kept: message.commit.startsWith("0b1c") ? null : "Changes are only here: docs/資料.md, src/export/columns.ts, src/export/customers.ts" });
        if (message.action === "unused_projects") reply({ reply: "unused_projects", unused_projects: {
          total: unused.length, bytes: unused.reduce((sum, { bytes }) => sum + bytes, 0), manifest: `seen-${unused.length}`, projects: unused,
        } });
        if (message.action === "check_cleanup") {
          message.branches.forEach((name: string, index: number) => reply({
            reply: "cleanup_check", branch: name, kept: fixture.kept[name] ?? null, index: index + 1, total: message.branches.length,
          }));
        }
      }
      if (message.kind === "run_branch_cleanup") {
        view.worktrees = view.worktrees.filter((row: any) => !message.branches.includes(row.branch));
        view.branches = view.branches.filter((row: any) => !message.branches.includes(row.name));
        this.emit({ kind: "branch_cleanup_result", id: message.id, operation_id: message.operation_id, results: message.branches.map(
          (name: string) => ({ branch: name, execution_branch: name, status: "success", message: "Deleted local branch" })) });
      }
    }
    close() { this.readyState = 3; this.dispatchEvent(new CloseEvent("close")); }
    emit(event: unknown) {
      setTimeout(() => this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(event) })), 0);
    }
  }
  (window as any).WebSocket = FixtureWebSocket;
}
