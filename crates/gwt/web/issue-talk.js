// What a person does about a task on its Issue and beside its terminal, besides
// changing the Issue: stopping it, with the same choice as on its conversation
// (task-conversation-screen FR-017).
const DISCONNECTED = "Not connected to gwt. Try again when the connection is back.";

export function createIssueTalk({ send, repliesModel, onChange = () => {} }) {
  let next = 3_000_000_000;
  // A stop is asked for once and then followed in the scheduler's status.
  let stopping = { number: null, requestId: null, error: "" };

  function stop(number, options) {
    const requestId = ++next, sent = send({ kind: "stop_task", request_id: requestId, issue_number: number, ...options }) !== "unavailable";
    stopping = { number, requestId: sent ? requestId : null, error: sent ? "" : DISCONNECTED };
    onChange(number);
  }

  // What to say while it stops. `recorded` is what the scheduler holds of it; a
  // task that did stop says so in its own state.
  function stopOf(number, recorded) {
    const own = stopping.number === number && (stopping.requestId || stopping.error) ? stopping : null;
    const under = ["saving", "not_saved"].includes(recorded?.state) ? recorded : null;
    return own || under ? { state: "asked", line: "", detail: "", ...under, busy: Boolean(own?.requestId), error: own?.error ?? "" } : null;
  }

  function receive(event) {
    if (event?.kind !== "stop_task_result" || !stopping.requestId || event.request_id !== stopping.requestId) return;
    stopping = { ...stopping, requestId: null, error: event.error || "" };
    onChange(stopping.number);
  }
  repliesModel?.subscribe(event => event, receive);

  // A reply that was on its way does not come any more.
  function disconnected() { stopping = { number: null, requestId: null, error: "" }; }

  return { stop, stopOf, disconnected };
}
