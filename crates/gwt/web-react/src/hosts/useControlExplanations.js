import { useLayoutEffect, useRef } from "react";
import { bindControlExplanations } from "./controlExplanations.js";

// One explanation popover for every control under `root`. It follows a redraw,
// and `returnFocus` moves the focus without opening it again.
export function useControlExplanations(root, id) {
  const binding = useRef(null);
  useLayoutEffect(() => {
    const bound = bindControlExplanations({ document: root.current.ownerDocument, root: root.current, id });
    binding.current = bound;
    return () => { binding.current = null; bound.dispose(); };
  }, [root, id]);
  useLayoutEffect(() => { binding.current?.refresh(); });
  return { returnFocus: element => binding.current?.restoreFocus(element, false) };
}
