// Issue #4538 AC-1 / AC-2: one browser tab is one route. `/` is the Hub,
// `/p/<repo-hash>` is exactly one Project, and anything else is not found.
// The hash is the canonical 16-hex ProjectKey; a route never carries a path.

import { createAppChrome } from "./app-chrome.js";
import { createDetachedIslandContainer, mountIsland, replacePage } from "./react/islands.js";
import { say } from "./say.js";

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

// A link to one message of the project's PM: its page opens the PM tab on it.
export const projectPmMessageUrlPath = (projectKey, message) => `${projectUrlPath(projectKey)}?${new URLSearchParams({ view: "chat", message })}`;

export const HUB_URL_PATH = "/";
// Issue #7639: `/` opens on Home; this link opens its Projects view.
export const HUB_DECISIONS_URL_PATH = "/?view=decisions";
export const HUB_PROJECTS_URL_PATH = "/?view=projects";
export const HUB_OPEN_URL_PATH = "/?view=open";
// What gwt itself opens when the person chose the last screen (machine_settings.rs).
export const HUB_LAST_VIEW = "last";
// Home, ready to type to the Project Manager.
export const HUB_TALK_URL_PATH = "/?view=home&focus=message";
const HUB_OPEN_FOLDER_URL_PATH = "/?action=open-folder";

// The screens of a project that a link to its page can open (`?view=`).
export const PROJECT_SCREENS = Object.freeze(["chat", "needs", "issues", "specs", "notifications", "index", "logs", "terminals", "updates", "bug", "project-settings", "pm-settings", "task-settings"]);

// The project last looked at in this browser. It only decides where a
// project's screen opens from Home, so a browser without storage loses nothing.
const LAST_PROJECT_KEY = "gwt.lastProject";
export function readLastProject(view) {
  try { return view.localStorage.getItem(LAST_PROJECT_KEY) || ""; } catch { return ""; }
}
export function keepLastProject(view, projectKey) {
  try { view.localStorage.setItem(LAST_PROJECT_KEY, projectKey); } catch { /* see readLastProject */ }
}

// Where this browser was last, for "When gwt opens: The last screen". It holds
// names only, so the address is always built here.
const LAST_PLACE_KEY = "gwt.lastPlace";
const LINKED_SCREENS = Object.freeze({ "project-agents": "agents", task: "issues", "task-spec": "issues", themes: "issues", agent: "issues" });
export function keepLastPlace(view, projectKey, surface) {
  try { view.localStorage.setItem(LAST_PLACE_KEY, `${projectKey || ""} ${surface || ""}`); } catch { /* see readLastProject */ }
}
export function readLastPlace(view) {
  let kept = "";
  try { kept = view.localStorage.getItem(LAST_PLACE_KEY) || ""; } catch { /* see readLastProject */ }
  const [projectKey, surface = ""] = kept.split(" ");
  if (!PROJECT_KEY_PATTERN.test(projectKey)) return { projectKey: null, url: null, screen: surface };
  const screen = LINKED_SCREENS[surface] || surface;
  const linked = ["agents", "settings"].includes(screen) || PROJECT_SCREENS.includes(screen);
  return { projectKey, screen, url: `${projectUrlPath(projectKey)}${linked ? `?view=${screen}` : ""}` };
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
// server's `/p/<invalid>` response. A project gwt knows, whose `folder` it
// could not open, says why and what to do.
export function renderRouteNotFound(doc, folder = null) {
  doc.title = folder ? say`gwt — ${folder.title} did not open` : say`gwt — Project not found`;
  const content = createDetachedIslandContainer(doc);
  mountIsland("route-not-found", content, { homeHref: HUB_URL_PATH, folder, projectsHref: HUB_PROJECTS_URL_PATH, openHref: HUB_OPEN_FOLDER_URL_PATH, chooseHref: HUB_OPEN_URL_PATH,
    onRetry: () => doc.defaultView.location.reload() });
  // Issue #7740: every page carries the shared header and footer.
  const view = doc.defaultView;
  const page = createAppChrome({ document: doc, handlers: {
    pm: () => view.location.assign(HUB_URL_PATH),
    projects: () => view.location.assign(HUB_PROJECTS_URL_PATH),
    open: () => view.location.assign(HUB_OPEN_URL_PATH),
  } }).mountPage();
  replacePage(doc, "route-body", [page.header, page.side, content, page.footer, page.tabs]);
  return content;
}
