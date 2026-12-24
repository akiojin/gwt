// FR-050 (SPEC issue-window-sole-work-surface): a question about an issue
// starts on Home with the issue quoted in the message box. The quote crosses
// from the project's page to Home in this browser tab only and is used once.
const KEY = "gwt:home:quote";

// A Board post brings its own `text` (board-window FR-044).
export function keepHomeQuote(win, { project, number, title, text }) {
  try {
    win.sessionStorage.setItem(KEY, JSON.stringify({ project, text: text ?? `About issue #${number} “${String(title || "").trim()}”:\n` }));
  } catch { /* Without storage Home still opens, with an empty message box. */ }
}

export function takeHomeQuote(win) {
  try {
    const quote = JSON.parse(win.sessionStorage.getItem(KEY));
    win.sessionStorage.removeItem(KEY);
    return typeof quote?.project === "string" && typeof quote.text === "string" ? quote : null;
  } catch { return null; }
}
