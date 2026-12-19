import { createUiStateStore } from "./ui-state-store.js";
import { createIslandContainer, mountIsland } from "./react/islands.js";

export function createRenderDegradationBanner({
  document: documentRef,
  reload = () => {
    if (typeof location !== "undefined" && typeof location.reload === "function") {
      location.reload();
    }
  },
} = {}) {
  const store = createUiStateStore({ count: 0, visible: false });
  let mounted = false;

  function report() {
    if (!mounted && documentRef?.body) {
      const container = createIslandContainer(documentRef.body);
      mountIsland("render-degradation-banner", container, { store, reload });
      mounted = true;
    }
    store.update(state => ({ count: state.count + 1, visible: true }));
  }

  return { report };
}
