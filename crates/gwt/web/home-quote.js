// FR-050 (SPEC issue-window-sole-work-surface) and FR-013 (SPEC specs-screen):
// a question about an issue, or a change to a spec, starts on Home with it
// quoted in the message box. The quote crosses
// from the project's page to Home in this browser tab only and is used once.
const KEY = "gwt:home:quote";

// A Board post brings its own `text` (board-window FR-044).
export function keepHomeQuote(win, { project, number, spec, title, text }) {
  const subject = spec ? `the spec ${spec}` : `issue #${number}`;
  try {
    win.sessionStorage.setItem(KEY, JSON.stringify({ project, text: text ?? `About ${subject} “${String(title || "").trim()}”:\n` }));
  } catch { /* Without storage Home still opens, with an empty message box. */ }
}

export function takeHomeQuote(win) {
  try {
    const quote = JSON.parse(win.sessionStorage.getItem(KEY));
    win.sessionStorage.removeItem(KEY);
    return typeof quote?.project === "string" && typeof quote.text === "string" ? quote : null;
  } catch { return null; }
}
