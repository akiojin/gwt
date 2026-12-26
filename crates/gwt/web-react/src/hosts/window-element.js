import { useLayoutEffect } from "react";

// The element of a window moves between the pane and the place where windows
// wait, so it is made once and outlives where it stands.
export function createWindowElement(document, id) {
  const element = document.createElement("div");
  element.className = "workspace-window";
  element.dataset.id = id;
  return element;
}

const MARKS = ["preset", "pm", "agentState", "agentColor", "worktreeForm", "worktreeLabel", "worktreeSymbol"];

// The window's own element says what it shows: the styles follow its marks.
export function useWindowElement(element, view) {
  useLayoutEffect(() => {
    element.className = ["workspace-window", view.surface && `surface-${view.surface}`, view.issue && "has-issue-header", view.focused && "focused"].filter(Boolean).join(" ");
    for (const mark of MARKS) {
      if (view[mark]) element.dataset[mark] = view[mark];
      else delete element.dataset[mark];
    }
  }, [element, view]);
}
