import { createDetachedIslandContainer, mountIsland, placeIslandContainer } from "./react/islands.js";
import { createUiStateStore } from "./ui-state-store.js";

// One question before something that cannot be taken back, asked in gwt's own
// sheet. `ask` answers true only for the button that names the act; Cancel,
// Escape, a press beside the sheet and a newer question all answer false.
export function createConfirmSheet({ document }) {
  const model = createUiStateStore(null);
  let answer = null;
  const settle = value => {
    const waiting = answer;
    answer = null;
    model.update(() => null);
    waiting?.(value);
  };
  const element = createDetachedIslandContainer(document);
  placeIslandContainer(element, document.body);
  mountIsland("confirm-sheet", element, { store: model, onAnswer: settle });
  return {
    // The question does not hold any more: a no, without a press.
    dismiss: () => { if (answer) settle(false); },
    ask: (text, { title, action, danger = true } = {}) => {
      if (answer) settle(false);
      return new Promise(resolve => {
        answer = resolve;
        const [question, ...details] = String(text).split("\n").filter(Boolean);
        model.update(() => ({ title, question, details, action, danger }));
      });
    },
  };
}
