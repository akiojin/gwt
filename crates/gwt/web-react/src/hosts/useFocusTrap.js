import { useLayoutEffect, useRef } from "react";

// Keep the existing trap shared with dialogs that have not migrated yet.
export function useFocusTrap(active, createTrap) {
  const ref = useRef(null);
  useLayoutEffect(() => {
    if (!active || !ref.current || !createTrap) return undefined;
    const dialog = ref.current;
    const doc = dialog.ownerDocument;
    const previous = doc.activeElement;
    const release = createTrap(dialog, { document: doc });
    dialog.querySelector("button")?.focus();
    return () => { release(); previous?.focus?.(); };
  }, [active, createTrap]);
  return ref;
}
