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

  const { store, onSelect, dispose } = createThemeToggleModel(themeManager);
  const island = mountIsland("theme-toggle", container, { store, onSelect });
  return () => {
    island.unmount();
    dispose();
  };
}

// Settings > General: the same preference as the navigation's toggle, which
// owns the page-wide ids, so this one carries none.
export function mountThemeChoice(container, themeManager) {
  const group = container.ownerDocument.createElement("div");
  group.className = "settings-segment";
  group.setAttribute("role", "group");
  group.setAttribute("aria-label", "Theme");
  const buttons = [["auto", "Auto"], ["light", "Light"], ["dark", "Dark"]].map(([value, label]) => {
    const button = container.ownerDocument.createElement("button");
    button.type = "button";
    button.dataset.themeChoice = value;
    button.textContent = label;
    button.addEventListener("click", () => themeManager.setTheme(value));
    return button;
  });
  const paint = () => {
    for (const button of buttons) {
      button.setAttribute("aria-pressed", String(button.dataset.themeChoice === themeManager.getPreference()));
    }
  };
  paint();
  group.append(...buttons);
  container.append(group);
  return themeManager.subscribe(paint);
}
