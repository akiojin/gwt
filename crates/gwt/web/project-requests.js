import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";
import { say } from "./say.js";

// What the person asked the project's PM (issue-window-sole-work-surface
// FR-083 to FR-085). The PM keeps a record of each request with its purpose,
// its conditions and what shows that it is done. The Tasks screen lists them
// from `view()`, and one press opens one. The records arrive with the PM's
// reports, which this page reads anyway; only an open request is read by itself.

const NO_ANSWER_MS = 15_000;
const NOT_RUNNING = say`This project's PM is not running, so its records cannot be read now.`;
const CHANGED = say`This request changed meanwhile, so nothing was sent. It is shown as it is now. What you wrote is still here.`;
const CLOSED = Object.freeze({ key: null, form: null, problem: null });
const BEFORE_IT_ENDS = ["pending", "in_progress", "waiting"];

export function createProjectRequests({ document, window, pm, getPmWindowId, send, onOpenIssue = () => {}, onOpenMessage = null, onChange = () => {}, onClose = () => {}, scheduleFrame }) {
  const model = createUiStateStore({ ...CLOSED, view: null }, { scheduleFrame });
  const waiting = new Map();
  let shown = false, listed = "", sentChange = null, reviewed = null;

  const pmState = () => pm.readPmWindowState().windows[getPmWindowId()] ?? null;
  const listOf = state => ({ overview: state?.requestTasks ?? null, problem: state?.requestTasksError ?? null });

  function forget(id) {
    window.clearTimeout(waiting.get(id));
    waiting.delete(id);
  }
  // Sends once, or says at once that it could not.
  function ask(message, unavailable) {
    if (!message) return false;
    const { id, request_id: requestId } = message;
    if (send(message) === "unavailable") {
      unavailable(id, requestId);
      return false;
    }
    waiting.set(requestId, window.setTimeout(() => { waiting.delete(requestId); unavailable(id, requestId); }, NO_ANSWER_MS));
    return true;
  }
  const read = key => ask(pm.requestPmTaskDetail(getPmWindowId(), key), pm.markPmTaskDetailUnavailable);

  function pageView(key, state) {
    const { overview } = listOf(state), rows = overview?.tasks ?? [];
    const row = rows.find(item => item.key === key) ?? null;
    const detail = state?.taskDetail?.key === key ? state.taskDetail : null;
    const mutation = state?.taskMutation?.key === key ? state.taskMutation : null;
    const data = detail?.data ?? null, status = data?.status ?? row?.status ?? null;
    return {
      title: data?.editable_draft?.title ?? row?.title ?? detail?.title ?? "", status, row, data,
      parent: row?.parent_key ? { title: rows.find(item => item.key === row.parent_key)?.title ?? null, key: row.parent_key } : null,
      parts: rows.filter(item => item.parent_key === key).map(({ key: part, title, status: at }) => ({ key: part, title, status: at })),
      reading: detail?.status === "loading", error: state ? detail?.error ?? null : NOT_RUNNING,
      sending: mutation?.status === "pending", sendError: mutation?.status === "error" ? mutation.error : null,
      canComplete: BEFORE_IT_ENDS.includes(status) && data?.review_required === false,
      canCorrect: status !== "cancelled", canCancel: BEFORE_IT_ENDS.includes(status) || status === "completed", canReopen: status === "completed" || status === "cancelled",
      // What was carried over from an earlier conversation is in no talk that gwt keeps.
      message: onOpenMessage && data && !data.unverified && data.original ? row?.source_key ?? null : null,
    };
  }

  // Which end of the request the person answers when they open it again.
  const ending = () => {
    const { key } = model.read(), detail = pmState()?.taskDetail;
    return detail?.key === key && detail.data ? `${detail.data.status}|${detail.data.history_total}` : null;
  };

  function syncList() {
    // Each report brings a new copy, mostly with the same records.
    const list = JSON.stringify(listOf(pmState()));
    if (list === listed) return;
    listed = list;
    onChange();
    syncPage();
  }

  function syncPage() {
    const { key } = model.read(), state = pmState();
    const detail = state?.taskDetail, mutation = state?.taskMutation;
    if (detail && detail.status !== "loading") forget(detail.requestId);
    if (mutation && mutation.status !== "pending") forget(mutation.requestId);
    if (!key || !shown) return;
    // The form closes when its own change was recorded, not on another answer.
    const recorded = mutation?.status === "recorded" && mutation.requestId === sentChange && mutation.key === key;
    if (recorded) sentChange = null;
    model.update(current => ({ ...current, ...(recorded ? { form: null, problem: null } : {}), view: pageView(key, state) }));
    // A newer record is read by itself; a failed read waits for the person.
    const other = detail?.key !== key && listOf(state).overview?.tasks?.some(item => item.key === key);
    if (mutation?.status !== "pending" && (other || (detail?.key === key && detail.status === "ready" && detail.stale))) read(key);
  }

  const actions = {
    open: key => {
      model.update(() => ({ ...CLOSED, key, view: pageView(key, pmState()) }));
      syncPage();
    },
    // The request stays, so going forward in the browser shows it again.
    close: () => { model.update(state => ({ ...state, form: null, problem: null })); onClose(); },
    openIssue: number => onOpenIssue(number),
    openMessage: () => onOpenMessage?.(model.read().view.message),
    readAgain: () => read(model.read().key),
    startChange: form => { reviewed = ending(); model.update(state => ({ ...state, form, problem: null })); },
    cancelChange: () => model.update(state => (state.view?.sending ? state : { ...state, form: null, problem: null })),
    // `complete`, `cancel`, `reopen` and `update` change the record alone: no
    // agent, task or pull request.
    confirmChange: (change, words) => {
      const id = getPmWindowId(), before = reviewed;
      reviewed = ending();
      // It was opened and ended again while the person wrote: they read it first.
      if (change === "reopen" && before !== reviewed) { model.update(state => ({ ...state, problem: CHANGED })); return; }
      const message = change === "complete" ? pm.requestPmTaskComplete(id, words.text, words.text)
        : change === "update" ? pm.requestPmTaskUpdate(id, words.reason, words.draft)
          : change === "cancel" ? pm.requestPmTaskCancel(id, words.text) : pm.requestPmTaskReopen(id, words.text);
      model.update(state => ({ ...state, problem: message ? null : CHANGED }));
      if (!message) { read(model.read().key); return; }
      sentChange = message.request_id;
      ask(message, pm.markPmTaskMutationUnavailable);
    },
  };
  const own = part => state => state.windows[getPmWindowId()]?.[part];
  const releases = [["requestTasks", syncList], ["requestTasksError", syncList], ["taskDetail", syncPage], ["taskMutation", syncPage]]
    .map(([part, changed]) => pm.subscribePmWindowState(own(part), changed));
  const element = createDetachedIslandContainer(document);
  const island = mountIsland("project-request", element, { store: model, actions });

  return {
    element, open: actions.open,
    view: () => listOf(pmState()),
    setShown: value => { shown = value; if (value) syncPage(); },
    updateConnection: connected => {
      if (connected) return;
      const state = pmState();
      if (state?.taskDetail?.status === "loading") pm.markPmTaskDetailUnavailable(getPmWindowId(), state.taskDetail.requestId);
      if (state?.taskMutation?.status === "pending") pm.markPmTaskMutationUnavailable(getPmWindowId(), state.taskMutation.requestId);
    },
    dispose: () => { for (const release of releases) release(); for (const id of [...waiting.keys()]) forget(id); island.unmount(); },
  };
}
