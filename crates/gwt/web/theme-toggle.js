// SPEC-2356 FR-024 — themeManager owns persistence and OS scheme changes.
import { createUiStateStore } from "./ui-state-store.js";
import { mountIsland } from "./react/islands.js";

export function wireThemeToggle({ doc, themeManager }) {
  const container = doc.getElementById("theme-toggle-island");
  if (!container) return;

  const readTheme = () => ({
    preference: themeManager.getPreference(),
    effective: themeManager.getEffective(),
  });
  const store = createUiStateStore(readTheme());
  const island = mountIsland("theme-toggle", container, {
    store,
    onSelect: value => themeManager.setTheme(value),
  });
  const unsubscribe = themeManager.subscribe(() => store.update(readTheme));
  return () => {
    unsubscribe();
    island.unmount();
    store.dispose();
  };
}
