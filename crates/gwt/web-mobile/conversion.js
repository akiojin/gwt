// Words that a person converts, as from kana to kanji, belong to their keyboard
// until they are done. WebKit takes no such words any more, in any field, after
// a page emptied or removed the field in the middle of it. So the page ends the
// conversion itself first.

const ENDED = "conversion-ended";
let field = null;
const heard = (kind, take) => globalThis.addEventListener?.(kind, take, true);
heard("compositionstart", event => (field = event.target));
// The words after a conversion that the page ended come without a start. The
// terminal and the questions wait for one, so they get it first.
heard("compositionupdate", event => {
  if (field !== event.target) event.target.dispatchEvent(new CompositionEvent("compositionstart", { bubbles: true }));
  field = event.target;
});
heard("compositionend", () => (field = null));

/// Whether the person is in the middle of one in here.
export const isConverting = within => Boolean(field) && within.contains(field);

/// Hear when one in here is over: its words are written, or the page ended it,
/// of which WebKit tells nobody.
export function afterConversion(within, done) {
  for (const kind of ["compositionend", ENDED]) within.addEventListener(kind, () => setTimeout(done));
}

/// Before a field is emptied, locked, hidden or removed. What is written in it
/// stays. One that goes on outside of `within` is spared.
export function endConversion(within) {
  const converting = field;
  if (!converting || !within.contains(converting)) return;
  field = null;
  const { value } = converting, before = document.activeElement;
  // Nothing changes for the page.
  const unheard = event => event.stopImmediatePropagation();
  addEventListener("input", unheard, true);
  try {
    converting.select();
    // The editor writes where the keyboard is. A field that is out of sight does
    // not get it, and its words must not go into another one.
    if (document.activeElement === converting) {
      // Only a change by the editor ends it, and one that leaves other words.
      document.execCommand("delete");
      document.execCommand("insertText", false, value);
    }
  } finally {
    removeEventListener("input", unheard, true);
  }
  if (converting.value !== value) converting.value = value;
  converting.dispatchEvent(new CustomEvent(ENDED, { bubbles: true }));
  if (document.activeElement === before) return;
  converting.blur();
  before?.focus({ preventScroll: true });
}
