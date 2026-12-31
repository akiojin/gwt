import { useLayoutEffect, useRef } from "react";
import { createFocusTrap } from "./createFocusTrap.js";
import { keepKeyboardOnScreen } from "./page.js";

// `focusDialog` starts on the dialog itself instead of its first button,
// which is not the × in its head.
export function useFocusTrap(active, container = null, { focusDialog = Boolean(container) } = {}) {
  const ref = useRef(null);
  const previous = useRef(null);
  const giveBack = () => {
    const opener = previous.current;
    previous.current = null;
    if (!opener) return;
    opener.focus?.();
    // What opened it may be gone, or was held back while it worked.
    keepKeyboardOnScreen(opener.ownerDocument, true)();
  };
  useLayoutEffect(() => {
    const dialog = container ?? ref.current;
    if (!active || !dialog) {
      // Not in a cleanup: while React changes the page it puts the focus back
      // where it was, which is the dialog that is closing.
      giveBack();
      return undefined;
    }
    const doc = dialog.ownerDocument;
    previous.current ??= doc.activeElement;
    const release = createFocusTrap(dialog, { document: doc });
    if (focusDialog) dialog.focus({ preventScroll: true });
    else (dialog.querySelector("button:not([data-sheet-close])") ?? dialog).focus();
    return release;
  }, [active, container, focusDialog]);
  useLayoutEffect(() => giveBack, []);
  return ref;
}
