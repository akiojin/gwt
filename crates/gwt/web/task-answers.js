import { say, said } from "./say.js";

// What a person answers on a task's screen besides the conversation itself:
// replies to what agents put on record (task-conversation-screen FR-029), and
// the checks of a merged change that only a person makes
// (issue-completion-settlement FR-031, FR-032).
const OFFLINE = say`Not connected to gwt. Your text is kept; send it again when the connection is back.`;
const LOST = say`The connection was lost while this was sent. Look whether it arrived before you send it again.`;
const WAITING = new Set(["awaiting_measurement", "awaiting_verification"]);
const keyOf = (number, check) => `${number}:${check.id}:${check.text}`;

export const waitsForChecks = item => WAITING.has(item?.state) && item.issue?.state !== "closed";

export function createTaskAnswers({ send, onChange, requestsAfter = 0 }) {
  // One result ends each of these. A result nobody waits for changes nothing.
  const waiting = new Map();
  let sequence = requestsAfter;
  // The checks last read, and what the person said since about one of them.
  let checks = { number: null, list: [], error: "" }, reading = null, again = false;
  const told = new Map();
  // Once the PM wrote a new result, the person may look again.
  const toldOf = (number, check) => { const last = told.get(keyOf(number, check)); return last && last.evidence === check.evidence ? last.how : null; };

  const ask = (message, kind) => new Promise(resolve => {
    const id = ++sequence;
    if (send({ ...message, request_id: id }) === "unavailable") resolve(OFFLINE);
    else waiting.set(id, { kind, resolve });
  });
  function readChecks(number) {
    if (reading?.number === number) { again = true; return; }
    again = false;
    const id = ++sequence;
    reading = send({ kind: "load_merged_checks", request_id: id, issue_number: number }) === "unavailable" ? null : { id, number };
  }
  function receiveChecks(event) {
    if (reading?.id !== event.request_id) return false;
    const { number } = reading;
    reading = null;
    const found = event.tasks?.find(task => task.issue_number === number)?.checks ?? [];
    // A read that failed takes nothing away from what stands there.
    checks = event.error ? { number, list: checks.number === number ? checks.list : [], error: said(event.error) } : { number, list: found, error: "" };
    onChange();
    if (again) readChecks(number);
    return true;
  }
  return {
    readChecks,
    // What is left to check about this task, or null while nothing is known.
    checksOf(number) {
      if (checks.number !== number || (!checks.list.length && !checks.error)) return null;
      return { left: checks.list.filter(check => !check.done).length, error: checks.error,
        rows: checks.list.map(check => ({ ...check, told: check.done ? null : toldOf(number, check) })) };
    },
    // Both answer why it was not sent, or "".
    reply: (number, noteId, text) => ask({ kind: "reply_to_task_note", issue_number: number, note_id: noteId, text }, "task_note_reply"),
    async reportCheck(number, check, works, note) {
      const error = await ask({ kind: "report_merged_check", issue_number: number, criterion_id: check.id, text: check.text, works, note }, "pane_send_result");
      if (!error) { told.set(keyOf(number, check), { how: works ? "works" : "fails", evidence: check.evidence }); onChange(); }
      return error;
    },
    receive(event) {
      if (event?.kind === "merged_checks") return receiveChecks(event);
      const expected = waiting.get(event?.request_id);
      if (!expected || expected.kind !== event.kind) return false;
      waiting.delete(event.request_id);
      expected.resolve(said(event.error) || (event.ok === false ? say`It was not sent.` : ""));
      return true;
    },
    // What was asked on a connection that went gets no reply any more.
    lost() {
      reading = null;
      for (const { resolve } of waiting.values()) resolve(LOST);
      waiting.clear();
    },
  };
}
