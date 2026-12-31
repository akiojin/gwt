// The page's one React root (SPEC #6943). Every island is a portal of it, so
// the page has one tree while each island keeps the element the page gives it.
import { Component, memo, useSyncExternalStore } from "react";
import { createPortal, flushSync } from "react-dom";
import { createRoot } from "react-dom/client";
import { createDetachedIslandContainer, emptyContainer } from "../hosts/island-container.js";

// An island that fails is emptied and reported; the rest of the page stays.
// Its next update draws it again.
class IslandBoundary extends Component {
  state = { failed: false };
  static getDerivedStateFromError() { return { failed: true }; }
  static getDerivedStateFromProps({ view }, state) { return state.view === view ? null : { view, failed: false }; }
  render() { return this.state.failed ? null : this.props.children; }
}

const Island = memo(function Island({ island }) {
  const view = useSyncExternalStore(island.subscribe, island.read);
  const Surface = island.component;
  return (
    <IslandBoundary view={view}>
      {view ? createPortal(<Surface {...view.props} />, island.container) : null}
    </IslandBoundary>
  );
});

function Page({ page }) {
  return useSyncExternalStore(page.subscribe, page.read).map(island => <Island key={island.id} island={island} />);
}

// What the page outside the tree sets, and the tree reads.
function cell(value) {
  const readers = new Set();
  return {
    read: () => value,
    subscribe(reader) { readers.add(reader); return () => readers.delete(reader); },
    set(next) { value = next; for (const reader of [...readers]) reader(); },
  };
}

const pages = new WeakMap();
let islandCount = 0;

function pageOf(document) {
  let page = pages.get(document);
  if (!page) {
    page = cell([]);
    pages.set(document, page);
    // The root's own element stays outside the page: it holds nothing itself.
    const report = error => (globalThis.reportError || console.error)(error);
    const root = createRoot(createDetachedIslandContainer(document), { onCaughtError: report, onUncaughtError: report });
    flushSync(() => root.render(<Page page={page} />));
  }
  return page;
}

// A page that shows one project after another keeps its frame. The islands that
// stand now are the frame's; those that come later go with their project, at once.
export function markIslands(document) {
  return pageOf(document).read().at(-1)?.id ?? 0;
}
export function unmountIslandsAfter(document, mark) {
  const page = pageOf(document);
  flushSync(() => page.set(page.read().filter(island => island.id <= mark)));
}

export function mountInPage(component, container, props) {
  const page = pageOf(container.ownerDocument);
  // Whatever stood there before the island makes way for it.
  if (container.firstChild) emptyContainer(container);
  const view = cell({ props });
  const island = { id: ++islandCount, component, container, subscribe: view.subscribe, read: view.read };
  flushSync(() => page.set([...page.read(), island]));
  return {
    update: next => flushSync(() => view.set({ props: next })),
    unmount() {
      flushSync(() => view.set(null));
      flushSync(() => page.set(page.read().filter(other => other !== island)));
    },
  };
}
