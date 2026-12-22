import { useLayoutEffect } from "react";

export function useHookAuditStatus(panel, status) {
  useLayoutEffect(() => {
    panel.dataset.hookAuditStatus = status;
  }, [panel, status]);
}
