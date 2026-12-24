// SPEC-2356 FR-024 — themeManager owns persistence and OS scheme changes.
import { createUiStateStore } from "./ui-state-store.js";
import { mountIsland } from "./react/islands.js";

// What the toggle draws and calls, for a page that mounts it in its own tree.
export function createThemeToggleModel(themeManager) {
  const readTheme = () => ({
    preference: themeManager.getPreference(),
    effective: themeManager.getEffective(),
  });
  const store = createUiStateStore(readTheme());
  const unsubscribe = themeManager.subscribe(() => store.update(readTheme));
  return {
    store,
    onSelect: value => themeManager.setTheme(value),
    dispose: () => {
      unsubscribe();
      store.dispose();
    },
  };
}

export function wireThemeToggle({ doc, themeManager }) {
  const container = doc.getElementById("theme-toggle-island");
  if (!container) return;
  return mountThemeToggle(container, themeManager);
}

// The header and Settings > General show the same control over one manager.
export function mountThemeToggle(container, themeManager) {
  const { store, onSelect, dispose } = createThemeToggleModel(themeManager);
  const island = mountIsland("theme-toggle", container, { store, onSelect });
  return () => {
    island.unmount();
    dispose();
  };
}
