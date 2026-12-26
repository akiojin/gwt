import { expect, type Page } from "@playwright/test";

/** The parts of a `Notice` of `notices.rs` that a test names. The project is the page's own unless given. */
export type ToldNotice = {
  id: string;
  message: string;
  project_key?: string | null;
  category?: "decision" | "report" | "info";
  level?: string;
  title?: string;
  details?: string;
  issue_number?: number;
  window_id?: string;
  state?: "issues_failure" | "no_agent";
  count?: number;
  unread?: boolean;
  resolved?: boolean;
};

/**
 * Stands in for the list gwt keeps (notification-toast-center FR-033 to
 * FR-036): each notice is the newest one, a known id is the same row again,
 * and reading or dismissing in the page is answered here. How events become
 * rows is tested in Rust.
 */
export async function tellNotices(page: Page, ...notices: ToldNotice[]): Promise<void> {
  await page.evaluate(notices => {
    const state = window as any;
    state.__toldNotices ??= (() => {
      const rows = new Map<string, any>();
      let clock = Date.now() - 60_000;
      const emit = () => window.dispatchEvent(new CustomEvent("__gwt_test_inject", {
        detail: { kind: "notice_list", full: true, dropped: 0, removed: [], notices: [...rows.values()] },
      }));
      const send = WebSocket.prototype.send;
      WebSocket.prototype.send = function (data: any) {
        const message = typeof data === "string" ? JSON.parse(data) : null;
        if (message?.kind !== "mark_notices") { send.call(this, data); return; }
        for (const id of message.ids) {
          if (message.action === "dismiss") rows.delete(id);
          else if (rows.has(id)) rows.set(id, { ...rows.get(id), unread: false });
        }
        queueMicrotask(emit);
      };
      // The page had its list before anything happened.
      emit();
      return (notices: any[]) => {
        for (const notice of notices) {
          const at = new Date(clock += 1_000).toISOString();
          rows.set(notice.id, {
            project_key: location.pathname.split("/").filter(Boolean).at(-1), category: "info", level: "info", title: null,
            details: null, had_details: Boolean(notice.details), issue_number: null, window_id: null, state: null,
            latest_at: at, times: Array(notice.count ?? 1).fill(at), count: 1, unread: true, resolved: false, ...notice,
          });
        }
        emit();
      };
    })();
    state.__toldNotices(notices);
  }, notices);
}

/**
 * Waits for the notice of a `ui_trace_error` that was sent last. The page takes
 * messages in order, so everything sent before it has been taken in by then.
 */
export async function expectTraceNotice(page: Page, message: string): Promise<void> {
  const notice = page.locator(".toast-alerts__item").filter({ hasText: `UI trace error: ${message}` });
  await expect(notice).toBeVisible();
  await notice.locator(".toast-alerts__dismiss").click();
  await expect(notice).toHaveCount(0);
}
