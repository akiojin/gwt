import { useLayoutEffect, useRef } from "react";
import { useModalDialog } from "./useModalDialog.js";

export function useResumePickerDialog({
  modalEl, dialogEl, createTrap, open, focusedSessionId, pendingSessionId, agents,
}) {
  const cancel = useRef(null);
  useLayoutEffect(() => {
    dialogEl.setAttribute("role", "dialog");
    dialogEl.setAttribute("aria-modal", "true");
    dialogEl.setAttribute("aria-labelledby", "workspace-resume-picker-title");
    dialogEl.removeAttribute("aria-label");
  }, [dialogEl]);
  useModalDialog(modalEl, dialogEl, { open }, createTrap);
  useLayoutEffect(() => {
    if (focusedSessionId && (pendingSessionId || !agents.some(agent => agent.session_id === focusedSessionId))) {
      cancel.current?.focus({ preventScroll: true });
    }
  }, [focusedSessionId, pendingSessionId, agents]);
  return cancel;
}
