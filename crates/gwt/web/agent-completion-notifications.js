import { projectDisplayName } from "./project-page-metadata.js";
import { focusPage } from "./react/islands.js";
import { say, said } from "./say.js";

// Issue #3922: a notice names its project so pages stay distinguishable. The
// name stands beside the issue number (notification-toast-center FR-025), not
// in the title. Empty without a name; long names are shortened.
const PROJECT_NOTICE_NAME_MAX = 24;
export function projectNoticeName(projectTab) {
  const root = String(projectTab?.project_root || "").replace(/[\\/]+$/, "");
  const name = projectDisplayName(projectTab, "") || root.split(/[\\/]/).pop() || "";
  return name.length > PROJECT_NOTICE_NAME_MAX ? `${name.slice(0, PROJECT_NOTICE_NAME_MAX - 1)}…` : name;
}

function defaultDesktopPermission(windowRef) {
  return windowRef?.Notification?.permission || "unsupported";
}

function defaultDesktopNotification(windowRef, notice, onActivate) {
  const notification = new windowRef.Notification(said(notice.title), {
    body: said(notice.body),
    tag: `gwt-notification-${notice.transition_id}`,
    // notification-toast-center FR-031: only a waiting question makes a sound.
    silent: notice.silent === true,
  });
  notification.onclick = () => {
    try {
      focusPage(windowRef);
      onActivate(notice);
    } finally {
      notification.close();
    }
  };
}

// Issue #6932: presentation identity only; the raw diagnostic ledger is unchanged.
// Timestamps and durations vary between occurrences of one cause, so they are
// not part of an Issues notice's identity at any level.
function normalizeMonitorText(raw) {
  return raw
    .replace(/\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})/g, "<time>")
    .replace(/\b\d+(?:\.\d+)?(?:ms|s)\b/g, "<duration>")
    .replace(/\s+/g, " ");
}

// The text itself where it is one short sentence a person can read, by the
// rules of `plain_reason` in notices.rs.
function plainReason(raw) {
  const words = raw.split(" ");
  const plain = [...raw].length <= 160 && words.length >= 4 && /^[A-Z]/.test(raw)
    && !/[{}[\]<>|=_\\`\n]|::|:\/\//.test(raw)
    && raw.split(": ").length <= 2 && !words.some(word => word.startsWith("/") || word.startsWith("~/"));
  return plain ? `${raw}${/[.!?]$/.test(raw) ? "" : "."}` : "";
}

// What a closed window left behind, without the cause, by the rules of
// `closed_window` in notices.rs.
function closedWindow(raw) {
  return raw.match(/^.*? was closed(?:, but gwt could not confirm that its program ended\. It may still be running on this computer\.| and its program ended, but the clean-up after it failed\.)/)?.[0] ?? "";
}

// The text names inner values and a command for agents. The same words, and the
// same one cause, as in notices.rs.
const RECORD_CONFLICT = say`gwt found that its record of this project was changed outside of gwt, so nothing starts in it. Open the project to put it right.`;

function isRecordConflict(raw) {
  return ["Agent mirror conflict", "Agent recovery floor conflict"].some(conflict => raw.includes(conflict));
}

export function monitorDiagnostic({ message, kind, stage, issue_number } = {}) {
  const raw = typeof message === "string" ? message.trim() : "";
  if (!raw) return null;
  const continuations = [...raw.matchAll(/\(continued_with_([\w]+)\)/g)];
  if (raw.startsWith("scan continued:") && !raw.includes("launch_suppressed") && continuations.length
    && continuations.every(([, value]) => ["stale_readback", "previous_candidates"].includes(value))) return null;
  if (isRecordConflict(raw)) {
    return { key: `issue-monitor:${JSON.stringify(["record_conflict", issue_number || null])}`,
      message: RECORD_CONFLICT, details: "", stalled: false };
  }
  const stalled = raw.startsWith("Issues scan stalled");
  const normalized = normalizeMonitorText(raw);
  const identity = stalled
    ? normalized.replace(/ for <duration> \(poll interval <duration>\)/, "").replace(/; last scan at <time>/, "")
    : normalized;
  const phase = (!stalled && stage) || raw.match(/scan failed at ([\w-]+) stage:/)?.[1] || "monitor";
  const source = stalled ? "scan_stall" : kind || (phase === "monitor" ? "monitor" : "scan_failure");
  const reason = plainReason(raw);
  let problem = reason ? say`Something gwt did for the tasks failed: ${said(reason)}`
    : say`Something gwt did for the tasks failed. Open the details to see what went wrong.`;
  const closed = closedWindow(raw);
  if (closed) problem = said(closed);
  else if (stalled) problem = say`gwt has not checked the tasks for a while. The task list may be out of date.`;
  else if (source === "scan_failure" || /\bscan failed\b/i.test(raw)) problem = say`gwt could not check the tasks. The task list may be out of date. gwt tries again by itself.`;
  return { key: `issue-monitor:${JSON.stringify([source, phase, identity, issue_number || null])}`,
    message: source === "needs_human"
      ? say`gwt stopped work on it and does not start it again by itself. The Project Manager looks at it. Open the task to see why.`
      : problem,
    details: raw, stalled };
}

// Issue #8522: the server names a desktop intent's category in `notice_category`.
// `category` is the older transition field and keeps its four values, so a
// server that sends only that one still maps to the same three categories.
function intentNoticeCategory(notice) {
  if (notice.notice_category) return notice.notice_category;
  return { needs_human: "decision", stopped: "report" }[notice.category] || "info";
}

// The server owns runtime timing, attention suppression, and recipient election.
// This desktop-only sink never derives notifications from runtime snapshots.
export function createAgentCompletionNotifier({
  window: windowRef = typeof window !== "undefined" ? window : null,
  getDesktopNotificationPermission = () => defaultDesktopPermission(windowRef),
  onActivate = () => {},
  showDesktopNotification = (notice) => defaultDesktopNotification(windowRef, notice, onActivate),
} = {}) {
  // Page-lifetime dedupe survives socket reconnects and window removal.
  const seenTransitions = new Set();

  function handleIntent(notice) {
    if (!notice || typeof notice.transition_id !== "string" || !notice.transition_id.trim()
      || !["stopped", "interrupted", "error", "needs_human"].includes(notice.category)
      || seenTransitions.has(notice.transition_id)) return null;
    seenTransitions.add(notice.transition_id);
    if (getDesktopNotificationPermission() !== "granted") return null;
    const categorized = { ...notice, notice_category: intentNoticeCategory(notice) };
    try {
      showDesktopNotification(categorized);
      return categorized;
    } catch {
      // A browser can expose granted permission while its OS API is unavailable.
      windowRef?.console?.warn?.("gwt: desktop notification delivery failed");
      return null;
    }
  }

  return { handleIntent };
}
