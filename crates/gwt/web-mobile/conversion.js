// Words that a person converts, as from kana to kanji, belong to their keyboard
// until they are done. WebKit takes no such words any more, in any field, after
// a page emptied or removed the field in the middle of it. So the page ends the
// conversion itself first.

let field = null;
const heard = (kind, take) => globalThis.addEventListener?.(kind, take, true);
// The words after a conversion that the page ended come without a start.
for (const kind of ["compositionstart", "compositionupdate"]) heard(kind, event => (field = event.target));
heard("compositionend", () => (field = null));

/// Before a field is emptied, locked or removed. What is written in it stays.
export function endConversion() {
  const converting = field;
  field = null;
  if (!converting?.isConnected) return;
  const { value } = converting;
  const left = document.activeElement !== converting;
  // Nothing changes for the page.
  const unheard = event => event.stopImmediatePropagation();
  addEventListener("input", unheard, true);
  converting.select();
  // Only a change by the editor ends it, and one that leaves other words.
  document.execCommand("delete");
  document.execCommand("insertText", false, value);
  removeEventListener("input", unheard, true);
  if (converting.value !== value) converting.value = value;
  if (left) converting.blur();
}
