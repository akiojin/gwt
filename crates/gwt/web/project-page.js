// The page of a project, across the projects it shows one after another
// (project-per-browser-tab FR-047 to FR-049). The address names the project, as
// ever. Going to another one ends the first whole, with all it held, and starts
// the next in its place: nothing but the frame around it stays.
import { parseFrontendRoute } from "./frontend-route.js";
import { keepProjectParts, markIslands, unmountIslandsAfter } from "./react/islands.js";
import { holdStores } from "./ui-state-store.js";

const opensInPlace = event => !event.defaultPrevented && !event.button
  && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey;

export function startProjectPage({ window, document, chrome, mount }) {
  const islands = markIslands(document);
  const resetParts = keepProjectParts(document);
  let shown = null, left = false;
  // The scripts of a page are those of the gwt that served it. Once another
  // version answers, the next project loads its address and gets the new ones.
  let served = "", outdated = false;
  const gwtAnswered = version => {
    if (!version) return;
    served ||= version;
    outdated = version !== served;
  };
  // A project that is not there leaves a view in place of the whole page.
  let replaced = false;
  const pageReplaced = () => { replaced = true; };

  function show(projectKey, { first = false, startedAt = window.performance.now(), place = null } = {}) {
    const project = new window.AbortController();
    const { signal } = project;
    let used = false;
    // The press that chose this project belongs to the one before it.
    if (!first) for (const type of ["pointerdown", "keydown"]) window.addEventListener(type, () => { used = true; }, { capture: true, signal });
    shown = { projectKey, project, endStores: holdStores(), leave: () => {} };
    // An answer that a project still waited for when it was left moves nobody.
    const openFromHere = url => { if (!signal.aborted) open(url); };
    shown.leave = mount({ signal, open: openFromHere, gwtAnswered, pageReplaced, first, startedAt, place, ...(!first && { touched: () => used }) });
  }

  // Whatever goes wrong on the way, the browser loads the address as it always
  // did, so nobody stays on half a project.
  function change(projectKey, settings, url = null) {
    if (left) return;
    if (outdated || replaced) {
      if (url) window.location.assign(url); else window.location.reload();
      return;
    }
    let moved = !url;
    try {
      shown.project.abort();
      shown.leave();
      unmountIslandsAfter(document, islands);
      shown.endStores();
      resetParts();
      if (url) window.history.pushState(null, "", url);
      moved = true;
      show(projectKey, settings);
    } catch (error) {
      window.console?.error?.("gwt: this project did not open in place", error);
      left = true;
      if (moved) window.location.reload(); else window.location.assign(url);
    }
  }

  // Goes to an address of gwt: in place when it is another project's.
  function open(url) {
    const target = new URL(url, window.location.href);
    const { kind, projectKey } = parseFrontendRoute(target.pathname);
    if (target.origin !== window.location.origin || kind !== "project" || projectKey === shown.projectKey) {
      window.location.assign(url);
      return;
    }
    change(projectKey, { startedAt: window.performance.now() }, `${target.pathname}${target.search}${target.hash}`);
  }

  // A link stays a link: the browser still opens it in a tab of its own.
  document.addEventListener("click", event => {
    const link = opensInPlace(event) ? event.target?.closest?.("a[href]") : null;
    if (!link || link.hasAttribute("download") || (link.target && link.target !== "_self")) return;
    const target = new URL(link.href, window.location.href);
    const { kind, projectKey } = parseFrontendRoute(target.pathname);
    if (target.origin !== window.location.origin || kind !== "project" || projectKey === shown.projectKey) return;
    event.preventDefault();
    open(target.href);
  });

  // Back and Forward name the project in the address, and its screen in the entry.
  window.addEventListener("popstate", event => {
    const { kind, projectKey } = parseFrontendRoute(window.location.pathname);
    if (kind === "project" && projectKey !== shown.projectKey) change(projectKey, { place: event.state?.gwtPlace ?? null });
  });

  // Back can bring this page out of the browser's memory after it gave up.
  window.addEventListener("pageshow", event => { if (event.persisted && left) window.location.reload(); });

  show(parseFrontendRoute(window.location.pathname).projectKey, { first: true, startedAt: 0 });
}
