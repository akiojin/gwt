import { useLayoutEffect, useRef } from "react";

// Keep the existing trap shared with dialogs that have not migrated yet.
export function useFocusTrap(active, createTrap, container = null) {
  const ref = useRef(null);
  useLayoutEffect(() => {
    const dialog = container ?? ref.current;
    if (!active || !dialog || !createTrap) return undefined;
    const doc = dialog.ownerDocument;
    const previous = doc.activeElement;
    const release = createTrap(dialog, { document: doc });
    if (container) dialog.focus({ preventScroll: true });
    else dialog.querySelector("button")?.focus();
    return () => { release(); previous?.focus?.(); };
  }, [active, createTrap, container]);
  return ref;
}
