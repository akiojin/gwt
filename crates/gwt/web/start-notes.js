import { say, said } from "./say.js";

// The one short note a person leaves for the agent that starts on a task
// (issue-window-sole-work-surface FR-072). It is read when that task is on the
// screen, and only the task on the screen is followed.
export function createStartNotes({ send, repliesModel, onChange = () => {} }) {
  let shown = null, next = 1;

  function ask(message) {
    const requestId = next++;
    return send({ ...message, request_id: requestId, issue_number: shown.number }) === "unavailable" ? null : requestId;
  }

  // What is known of this task's note. The first look asks for it.
  function view(number) {
    if (shown?.number !== number) shown = { number, read: false, text: "", at: "", saving: false, error: "", requestId: null };
    if (!shown.read && !shown.error && shown.requestId === null) shown.requestId = ask({ kind: "load_start_note" });
    const { read, text, at, saving, error } = shown;
    return { read, text, at, saving, error };
  }

  function save(number, text) {
    if (shown?.number !== number || !shown.read || shown.saving) return;
    shown.requestId = ask({ kind: "save_start_note", text });
    shown.saving = shown.requestId !== null;
    shown.error = shown.saving ? "" : say`Not connected to gwt. Try again once the connection is back.`;
    onChange({ number, saved: false });
  }

  repliesModel?.subscribe(event => event, event => {
    if (!event || !shown || event.request_id !== shown.requestId || event.issue_number !== shown.number) return;
    const saved = shown.saving && !event.error;
    shown = { ...shown, requestId: null, saving: false, error: said(event.error) || "",
      ...(event.error ? {} : { read: true, text: event.note?.text ?? "", at: event.note?.written_at ?? "" }) };
    onChange({ number: shown.number, saved });
  });

  // An answer that was on its way is not coming any more.
  function disconnected() {
    if (!shown || shown.requestId === null) return;
    shown = { ...shown, requestId: null, saving: false, error: shown.saving ? say`The connection was lost before the note was saved. Save it again.` : "" };
  }

  return { view, save, disconnected };
}
