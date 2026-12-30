// The one page of a browser tab, across what it shows one after another: Home
// and projects (project-per-browser-tab FR-047 to FR-049). The address names
// it, as ever. Going to another one ends the first whole, with all it held, and
// starts the next in its place: only the navigation's own state stays.
import { createAppChrome } from "./app-chrome.js";
import { parseFrontendRoute } from "./frontend-route.js";
import { keepNavigationScroll, keepPage, keepProjectParts, markIslands, markPageRoute, unmountIslandsAfter } from "./react/islands.js";
import { holdStores } from "./ui-state-store.js";
import { say } from "./say.js";

const opensInPlace = event => !event.defaultPrevented && !event.button
  && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey;

// `loadProject` brings in the module of a project's page, which Home does
// without until somebody is about to open one.
export function createPages({ window, document, loadProject }) {
  const chrome = createAppChrome({ document });
  const resetPage = keepPage(document);
  const kinds = new Map();
  let shown = null, frame = null, waiting = null, left = false;
  // The scripts of a page are those of the gwt that served it. Once another
  // version answers, the next page loads its address and gets the new ones.
  let served = "", outdated = false;
  const gwtAnswered = version => {
    if (!version) return;
    served ||= version;
    outdated = version !== served;
  };
  // A project that is not there leaves a view in place of the whole page.
  let replaced = false;
  const pageReplaced = () => { replaced = true; };

  // Home narrowed to what waits for the person has an address of its own.
  function pageAt(href) {
    const url = new URL(href, window.location.href);
    const { kind, projectKey } = parseFrontendRoute(url.pathname);
    if (url.origin !== window.location.origin || kind === "not_found") return null;
    return { kind, projectKey, id: projectKey ?? (url.searchParams.get("view") === "decisions" ? "decisions" : "home"),
      address: `${url.pathname}${url.search}${url.hash}` };
  }

  // What a kind of page draws around all it shows, and what each may draw on.
  function openFrame(page) {
    const kept = new window.AbortController();
    const endStores = holdStores();
    const value = kinds.get(page.kind).frame({ signal: kept.signal, chrome });
    frame = { kind: page.kind, value, islands: markIslands(document), resetParts: keepProjectParts(document),
      end() { kept.abort(); endStores(); } };
  }

  function show(page, { first = false, startedAt = window.performance.now(), place = null } = {}) {
    markPageRoute(document, page.kind);
    if (!frame && kinds.get(page.kind).frame) openFrame(page);
    const life = new window.AbortController();
    const { signal } = life;
    let used = false;
    // The press that chose this page belongs to the one before it.
    if (!first) for (const type of ["pointerdown", "keydown"]) window.addEventListener(type, () => { used = true; }, { capture: true, signal });
    shown = { ...page, life, endStores: holdStores(), leave: () => {} };
    // An answer that a page still waited for when it was left moves nobody.
    const openFromHere = (url, how) => { if (!signal.aborted) open(url, how); };
    shown.leave = kinds.get(page.kind).mount({ window, document, chrome, frame: frame?.value, signal, open: openFromHere, gwtAnswered, pageReplaced,
      first, startedAt, place, ...(!first && { touched: () => used }) });
  }

  // Another page of the same kind keeps the frame as it is drawn.
  function end(next) {
    shown.life.abort();
    shown.leave();
    const keeps = frame && next.kind === frame.kind;
    unmountIslandsAfter(document, keeps ? frame.islands : 0);
    shown.endStores();
    if (keeps) { frame.resetParts(); return; }
    frame?.end();
    frame = null;
    resetPage();
  }

  const load = (url, replace) => { if (replace) window.location.replace(url); else window.location.assign(url); };

  // Whatever goes wrong on the way, the browser loads the address as it always
  // did, so nobody stays on half a page.
  function change(page, settings, { url = null, replace = false } = {}) {
    if (left) return;
    if (outdated || replaced) {
      if (url) load(url, replace); else window.location.reload();
      return;
    }
    let moved = !url;
    const giveUp = error => {
      window.console?.error?.(say`gwt: this page did not open in place`, error);
      left = true;
      if (moved) window.location.reload(); else window.location.assign(url);
    };
    if (!kinds.has(page.kind)) {
      // The page in view stays until the other one can take its place.
      const run = () => change(page, settings, { url, replace });
      waiting = { kind: page.kind, run };
      loadProject().catch(error => { if (waiting?.run === run) giveUp(error); });
      return;
    }
    waiting = null;
    try {
      const scrollBack = keepNavigationScroll(document);
      end(page);
      if (url) window.history[replace ? "replaceState" : "pushState"](null, "", url);
      moved = true;
      show(page, settings);
      scrollBack();
    } catch (error) { giveUp(error); }
  }

  // Goes to an address of gwt: in place when it is another page's.
  function open(url, { replace = false } = {}) {
    const page = pageAt(url);
    if (!page || page.id === shown.id) {
      load(url, replace);
      return;
    }
    change(page, { startedAt: window.performance.now() }, { url: page.address, replace });
  }

  const linkOf = event => event.target?.closest?.("a[href]");
  // A link stays a link: the browser still opens it in a tab of its own.
  document.addEventListener("click", event => {
    const link = opensInPlace(event) ? linkOf(event) : null;
    if (!link || !shown || link.hasAttribute("download") || (link.target && link.target !== "_self")) return;
    const page = pageAt(link.href);
    if (!page || page.id === shown.id) return;
    event.preventDefault();
    open(link.href);
  });
  // Somebody on the way to a project's link will need its module.
  for (const type of ["pointerover", "focusin"]) document.addEventListener(type, event => {
    if (kinds.has("project") || !shown || outdated) return;
    const link = linkOf(event);
    if (link && pageAt(link.href)?.kind === "project") loadProject().catch(() => {});
  });

  // Back and Forward name the page in the address, and its screen in the entry.
  window.addEventListener("popstate", event => {
    const page = pageAt(window.location.href);
    waiting = null;
    if (page && shown && page.id !== shown.id) change(page, { place: event.state?.gwtPlace ?? null });
  });

  // Back can bring this page out of the browser's memory after it gave up.
  window.addEventListener("pageshow", event => { if (event.persisted && left) window.location.reload(); });

  return {
    // The page that the browser loaded this address for.
    start(route) {
      const page = pageAt(window.location.href);
      const run = () => show(page, { first: true, startedAt: 0 });
      if (kinds.has(route.kind)) run(); else waiting = { kind: route.kind, run };
    },
    provide(kind, page) {
      if (kinds.has(kind)) return;
      kinds.set(kind, page);
      if (waiting?.kind === kind) { const { run } = waiting; waiting = null; run(); }
    },
  };
}

let pages = null;
export const bootPages = options => (pages = createPages(options));
// A module that draws one kind of page says so when it has loaded.
export const providePage = (kind, page) => pages.provide(kind, page);
