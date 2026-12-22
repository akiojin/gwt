import { useLayoutEffect, useRef } from "react";
import { createFocusTrap } from "./createFocusTrap.js";

export function useFocusTrap(active, container = null) {
  const ref = useRef(null);
  useLayoutEffect(() => {
    const dialog = container ?? ref.current;
    if (!active || !dialog) return undefined;
    const doc = dialog.ownerDocument;
    const previous = doc.activeElement;
    const release = createFocusTrap(dialog, { document: doc });
    if (container) dialog.focus({ preventScroll: true });
    else dialog.querySelector("button")?.focus();
    return () => { release(); previous?.focus?.(); };
  }, [active, container]);
  return ref;
}
