// Issue #4538: the single HTML entrypoint for `/` and `/p/<repo-hash>`.
// The route decides which application loads: Home never loads the Project
// workspace before somebody is about to open a project, and a Project tab
// starts with it.
import { parseFrontendRoute, renderRouteNotFound } from "./frontend-route.js";
import { mountHubApp } from "./hub-app.js";
import { bootPages } from "./project-page.js";
import { loadPageModule, markPageRoute } from "./react/islands.js";

// The Project app is added as a module script element rather than a dynamic
// import(): an inserted script delays the document `load` event until it has
// run, so "page loaded" keeps meaning "application wired" (dynamic imports do
// not delay `load`).
const PROJECT_APP_MODULE = "/app.js";

export function bootFrontendRoute({ window: win, document: doc, loadProject = () => import("/app.js") }) {
  const route = parseFrontendRoute(win.location.pathname);
  markPageRoute(doc, route.kind);
  if (route.kind === "not_found") {
    renderRouteNotFound(doc);
    return route;
  }
  const pages = bootPages({ window: win, document: doc, loadProject });
  pages.provide("hub", { mount: options => mountHubApp(options).leave });
  pages.start(route);
  if (route.kind === "project") loadPageModule(doc, PROJECT_APP_MODULE);
  return route;
}

if (typeof window !== "undefined" && typeof document !== "undefined") {
  bootFrontendRoute({ window, document });
}
