import { createIslandContainer, mountIsland } from "./react/islands.js";
import { AUTOMATIC_REPORTS_NOTE } from "./control-explanations.js";
import { createUiStateStore } from "./ui-state-store.js";
import { formatObservedTime } from "./time-format.js";
import { say, said } from "./say.js";

// SPEC bug-report-sheet: the sheet where a person writes a report about gwt,
// reads every character of what will be public, and follows up what was sent.
// React draws it (`BugReport` in crates/gwt/web-react). The backend builds the
// public text and refuses to publish one that differs from the text shown.

const PREVIEW_DELAY_MS = 350;
const DISCONNECTED = say`gwt is not connected. Nothing was sent.`;

const NEW_REPORT = {
  reportId: null, text: "", context: null, includeError: true,
  preview: null, previewKey: null, changed: false, problem: null,
};

// What the public text depends on. A preview answers only for the same key.
function keyOf(state) {
  return JSON.stringify([state.text.trim(), state.context?.message ?? null, recordIdOf(state)]);
}
const recordIdOf = state => (!state.context && state.includeError && state.lastError?.record_id) || null;
const draftOf = state => ({
  report_id: state.reportId, text: state.text,
  error_message: state.context?.message ?? null, error_record_id: recordIdOf(state),
});

export function createBugReport({
  document, send, schedule = (callback, ms) => { const timer = setTimeout(callback, ms); return () => clearTimeout(timer); },
}) {
  const model = createUiStateStore({
    ...NEW_REPORT, open: false, view: "new", lastError: null, automatic: null, reports: null,
    detail: null, busy: null, notice: null, requests: {},
  });
  let sequence = 0;
  let cancelPreview = null;
  const container = createIslandContainer(document.body);

  // One request, one answer. `purpose` says what the answer is for.
  function request(message, purpose) {
    const id = ++sequence;
    model.update(current => ({ ...current, requests: { ...current.requests, [id]: purpose } }));
    if (send({ kind: "bug_report", request_id: id, ...message }) !== "unavailable") return true;
    model.update(current => forget(current, id));
    return false;
  }
  const forget = (state, id) => {
    const { [id]: _done, ...requests } = state.requests;
    return { ...state, requests };
  };

  // Set while the sheet is open and what it needs was asked of no one.
  let unread = false;
  function readHistory() {
    unread = !request({ action: "open" }, { action: "open" });
    if (unread) {
      model.update(current => ({ ...current, notice: { tone: "error", text: say`gwt is not connected. The history cannot be read now.` } }));
    }
  }

  function preview() {
    const state = model.read();
    const key = keyOf(state);
    if (!state.open || !state.text.trim() || state.previewKey === key) return;
    if (!request({ action: "preview", draft: draftOf(state) }, { action: "preview", key })) {
      model.update(current => ({ ...current, problem: say`gwt is not connected. The text to send cannot be prepared now.` }));
    }
  }
  function schedulePreview() {
    cancelPreview?.();
    cancelPreview = schedule(preview, PREVIEW_DELAY_MS);
  }
  function edit(patch) {
    model.update(current => ({ ...current, ...patch, changed: false, problem: null }));
  }

  // Sending happens only here and in `resend`, each on its own press.
  function sendReport() {
    const state = model.read();
    if (!state.preview || state.previewKey !== keyOf(state) || state.busy) return;
    const { report_id, digest } = state.preview;
    model.update(current => ({ ...current, busy: report_id, changed: false, problem: null, notice: null }));
    if (!request({ action: "send", draft: { ...draftOf(state), report_id }, digest }, { action: "send", key: state.previewKey, id: report_id })) {
      model.update(current => ({ ...current, busy: null, problem: DISCONNECTED }));
    }
  }
  function act(action, id, extra = {}) {
    if (model.read().busy) return;
    model.update(current => ({ ...current, busy: id, notice: null }));
    if (!request({ action, report_id: id, ...extra }, { action, id })) {
      model.update(current => ({ ...current, busy: null, notice: { tone: "error", text: DISCONNECTED } }));
    }
  }
  function toggle(id) {
    if (model.read().detail?.id === id) {
      model.update(current => ({ ...current, detail: null }));
      return;
    }
    model.update(current => ({ ...current, detail: { id, text: null }, notice: null }));
    if (!request({ action: "show", report_id: id }, { action: "show", id })) {
      model.update(current => ({ ...current, detail: null, notice: { tone: "error", text: say`gwt is not connected. The report cannot be read now.` } }));
    }
  }

  function applyBugReportEvent(event) {
    model.update(current => {
      const purpose = current.requests[event.request_id];
      return purpose ? answered(forget(current, event.request_id), purpose, event) : current;
    });
  }

  const actions = {
    setText: text => edit({ text }),
    setIncludeError: includeError => edit({ includeError }),
    send: sendReport,
    showNew: () => model.update(current => ({ ...current, view: "new", notice: null })),
    showHistory: () => { model.update(current => ({ ...current, view: "history", notice: null })); readHistory(); },
    toggle,
    check: id => act("check", id),
    follow: id => act("follow", id),
    resend: () => {
      const { detail } = model.read();
      if (detail?.text && detail.canSend) act("resend", detail.id, { digest: detail.text.digest });
    },
    close,
  };

  // `context` is the error of the screen that opens the sheet.
  function open(context = null) {
    const message = String(context?.message ?? "").trim();
    model.update(current => ({
      ...current, open: true, view: "new", notice: null,
      context: message ? { title: String(context.title ?? ""), message } : null,
    }));
    readHistory();
  }
  function close() {
    cancelPreview?.();
    model.update(current => ({ ...current, open: false, detail: null, notice: null }));
  }

  // The answers of a closed connection never arrive. Reads are asked again;
  // a send is not repeated, because GitHub may already have it.
  function reconnect() {
    const state = model.read();
    const lost = Object.values(state.requests);
    if (unread && state.open) {
      model.update(current => ({ ...current, notice: null, problem: null }));
      readHistory();
      preview();
    }
    if (!lost.length) return;
    const sending = lost.some(({ action }) => action === "send" || action === "resend");
    model.update(current => ({
      ...current, requests: {}, busy: null, detail: current.detail?.text ? current.detail : null,
      ...(sending ? { view: "history", notice: { tone: "error", text: say`The connection closed while the report was being sent. Its row below says whether it arrived.` } } : {}),
    }));
    if (!state.open) return;
    readHistory();
    schedulePreview();
  }

  // Typing, the error switch and the arrival of the last error all change the
  // public text; it is made again once they settle.
  model.subscribe(state => (state.open && state.text.trim() ? keyOf(state) : null), key => {
    if (key) schedulePreview();
  });

  const view = createUiStateStore(project(model.read()));
  model.subscribe(state => state, state => view.update(() => project(state)));
  mountIsland("bug-report", container, { store: view, actions });
  return { open, close, reconnect, applyBugReportEvent };
}

// The state after an answer. Data only: the views follow the model.
function answered(state, purpose, event) {
  const failed = event.result === "failed" ? said(event.reason) || say`gwt could not do this.` : null;
  if (purpose.action === "open") {
    return failed ? { ...state, reports: state.reports ?? [], notice: { tone: "error", text: failed } }
      : { ...state, reports: event.reports, lastError: event.last_error, automatic: event.automatic };
  }
  if (purpose.action === "preview") {
    if (purpose.key !== keyOf(state)) return state;
    return failed ? { ...state, preview: null, previewKey: null, problem: failed } : withPreview(state, event);
  }
  if (purpose.action === "show") {
    if (state.detail?.id !== purpose.id) return state;
    return failed ? { ...state, detail: null, notice: { tone: "error", text: failed } }
      : { ...state, detail: { id: purpose.id, text: event.text, canSend: event.can_send, changed: false } };
  }
  const settled = { ...state, busy: null };
  if (failed) return purpose.action === "send" ? { ...settled, problem: failed } : { ...settled, notice: { tone: "error", text: failed } };
  if (event.result === "preview") return withPreview(settled, event);
  if (event.result === "report") return { ...settled, detail: { id: purpose.id, text: event.text, canSend: event.can_send, changed: true } };
  // The row itself says what became of the report.
  if (purpose.action === "follow") return { ...settled, reports: event.reports };
  const report = event.reports.find(({ id }) => id === event.report_id);
  const written = purpose.action === "send" ? NEW_REPORT : {};
  return { ...settled, ...written, view: "history", detail: null, reports: event.reports, notice: outcome(report, purpose.action) };
}

function withPreview(state, event) {
  return { ...state, reportId: event.text.report_id, preview: event.text, previewKey: keyOf(state), changed: event.changed, problem: null };
}

function outcome(report, action) {
  switch (report?.state) {
    case "sent": return { tone: "ok", text: action === "check" ? say`The report arrived as #${report.issue_number}.` : say`Sent as #${report.issue_number}. Thank you.` };
    case "sending": return { tone: "info", text: say`gwt is still sending the report.` };
    case "uncertain": return { tone: "error", text: say`gwt could not confirm that the report arrived. Check it before you send it again.` };
    default: return action === "check"
      ? { tone: "info", text: say`The report did not arrive. Open it below to send it again.` }
      : { tone: "error", text: say`The report was not sent. It is kept on this computer; open it below to try again.` };
  }
}

// What the sheet draws.
function project(state) {
  const written = Boolean(state.text.trim());
  const current = written && state.previewKey === keyOf(state);
  return {
    open: state.open, view: state.view, text: state.text, context: state.context, busy: state.busy,
    lastError: state.context ? null : state.lastError, includeError: state.includeError,
    preview: written ? state.preview : null, current, changed: state.changed, problem: state.problem, notice: state.notice,
    sendable: current && !state.busy,
    blocked: !written ? say`Write what happened to send it.` : state.busy ? say`Sending…` : current ? "" : state.problem ? "" : say`Preparing the text to send…`,
    automatic: state.automatic, note: AUTOMATIC_REPORTS_NOTE, detail: state.detail,
    reports: state.reports?.map(report => ({ ...report, time: formatObservedTime(report.created_at),
      outcome: report.outcome ? { ...report.outcome, time: formatObservedTime(report.outcome.checked_at) } : null })) ?? null,
  };
}
