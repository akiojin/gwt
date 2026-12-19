import { useLayoutEffect } from "react";
import { useFocusTrap } from "./useFocusTrap.js";

// The backdrop and dialog belong to index.html, outside the React root.
export function useMigrationDialog(backdrop, dialog, model, createTrap) {
  const open = !!model?.open;
  const busy = model?.stage === "running";
  useLayoutEffect(() => {
    backdrop.classList.toggle("open", open);
    if (open) backdrop.removeAttribute("aria-hidden");
    else backdrop.setAttribute("aria-hidden", "true");
    dialog.setAttribute("aria-busy", String(busy));
  }, [backdrop, dialog, open, busy]);
  useFocusTrap(open, createTrap, dialog);
}
