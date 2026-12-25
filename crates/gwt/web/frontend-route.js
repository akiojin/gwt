// Issue #4538 AC-1 / AC-2: one browser tab is one route. `/` is the Hub,
// `/p/<repo-hash>` is exactly one Project, and anything else is not found.
// The hash is the canonical 16-hex ProjectKey; a route never carries a path.

import { createAppChrome } from "./app-chrome.js";

const PROJECT_KEY_PATTERN = /^[0-9a-f]{16}$/;

export function parseFrontendRoute(pathname) {
  if (pathname === "/" || pathname === "/index.html") {
    return { kind: "hub", projectKey: null };
  }
  const match = /^\/p\/([^/]+)$/.exec(String(pathname || ""));
  if (match && PROJECT_KEY_PATTERN.test(match[1])) {
    return { kind: "project", projectKey: match[1] };
  }
  return { kind: "not_found", projectKey: null };
}

export function projectUrlPath(projectKey) {
  if (!PROJECT_KEY_PATTERN.test(String(projectKey || ""))) {
    throw new Error("invalid project key");
  }
  return `/p/${projectKey}`;
}

// A link to one piece of work: its window or Session while it runs, else its
// Issue. The Project page reads these once and takes them off the address.
export function projectSessionUrlPath(projectKey, { issue = null, window = null, session = null }) {
  const query = new URLSearchParams();
  if (issue != null) query.set("issue", String(issue));
  if (window) query.set("window", window);
  if (session) query.set("session", session);
  const search = query.toString();
  return search ? `${projectUrlPath(projectKey)}?${search}` : projectUrlPath(projectKey);
}

export const HUB_URL_PATH = "/";
// Issue #7639: `/` opens on Home; this link opens its Projects view.
export const HUB_DECISIONS_URL_PATH = "/?view=decisions";
export const HUB_PROJECTS_URL_PATH = "/?view=projects";
export const HUB_OPEN_URL_PATH = "/?view=open";

// The screens of a project that a link to its page can open (`?view=`).
export const PROJECT_SCREENS = Object.freeze(["chat", "needs", "themes", "issues", "works", "board", "specs", "notifications", "index", "updates", "bug"]);

// The project last looked at in this browser. It only decides where a
// project's screen opens from Home, so a browser without storage loses nothing.
const LAST_PROJECT_KEY = "gwt.lastProject";
export function readLastProject(view) {
  try { return view.localStorage.getItem(LAST_PROJECT_KEY) || ""; } catch { return ""; }
}
export function keepLastProject(view, projectKey) {
  try { view.localStorage.setItem(LAST_PROJECT_KEY, projectKey); } catch { /* see readLastProject */ }
}

// The WebSocket scope is derived from the route, never from page state:
// a Project tab always reconnects to the same Project.
export function routeWebSocketUrl(locationHref, projectKey) {
  const url = new URL(locationHref);
  url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
  url.pathname = "/ws";
  url.search = "";
  url.hash = "";
  if (projectKey) url.searchParams.set("repo_hash", projectKey);
  return url.toString();
}

// Replace the page with the path-free not-found view shared with the
// server's `/p/<invalid>` response.
export function renderRouteNotFound(doc) {
  doc.title = "gwt — Project not found";
  const main = doc.createElement("main");
  main.className = "route-not-found";
  main.dataset.routeNotFound = "";
  const title = doc.createElement("h1");
  title.className = "route-not-found__title";
  title.textContent = "Project not found";
  const copy = doc.createElement("p");
  copy.className = "route-not-found__copy";
  copy.textContent = "This project URL does not match an open or recent gwt project.";
  const home = doc.createElement("a");
  home.className = "wizard-button primary route-not-found__home";
  home.href = HUB_URL_PATH;
  home.textContent = "Go to Hub";
  main.append(title, copy, home);
  doc.body.className = "route-body";
  // Issue #7740: every page carries the shared header and footer.
  const view = doc.defaultView;
  const page = createAppChrome({ document: doc, handlers: {
    pm: () => view.location.assign(HUB_URL_PATH),
    projects: () => view.location.assign(HUB_PROJECTS_URL_PATH),
  } }).mountPage();
  doc.body.replaceChildren(page.header, page.side, main, page.footer, page.tabs);
  return main;
}
