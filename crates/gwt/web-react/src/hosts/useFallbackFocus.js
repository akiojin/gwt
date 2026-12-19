import { useCallback, useRef } from "react";

// Restore focus before React removes an optional focused control.
export function useFallbackFocus() {
  const fallback = useRef(null);
  const optional = useRef(null);
  const optionalRef = useCallback(node => {
    const previous = optional.current;
    if (!node && previous && previous.ownerDocument.activeElement === previous) {
      fallback.current?.focus();
    }
    optional.current = node;
  }, []);
  return { fallback, optionalRef };
}
