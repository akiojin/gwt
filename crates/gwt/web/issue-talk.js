// What a person does about a task on its Issue and beside its terminal, besides
// changing the Issue: stopping it, with the same choice as on its conversation
// (task-conversation-screen FR-017), and, while nobody worked on it yet, what
// is on record about it and the question that waits (FR-076).
import { createTaskAnswers } from "./task-answers.js";
import { notesOf, questionFrom } from "./task-sessions.js";
import { say, said } from "./say.js";

const DISCONNECTED = say`Not connected to gwt. Try again when the connection is back.`;
const NOBODY = Object.freeze({ number: null, notes: [], question: null, answered: null });

// `project` is the page's own key: a question is answered in its queue.
export function createIssueTalk({ send, project, repliesModel, isShown = () => true, onChange = () => {} }) {
  let next = 3_000_000_000;
  // A stop is asked for once and then followed in the scheduler's status.
  let stopping = { number: null, requestId: null, error: "" };
  // The record of the one task on the screen. `settled` is the question that was
  // answered here, until the queue does not name it any more.
  let record = NOBODY, reading = null, stale = false, settled = null;
  const answers = createTaskAnswers({ send, requestsAfter: 4_000_000_000 });
  const ask = message => {
    const requestId = ++next;
    return send({ ...message, request_id: requestId }) === "unavailable" ? null : requestId;
  };

  function stop(number, options) {
    const requestId = ask({ kind: "stop_task", issue_number: number, ...options });
    stopping = { number, requestId, error: requestId ? "" : DISCONNECTED };
    onChange(number);
  }

  // What to say while it stops. `recorded` is what the scheduler holds of it; a
  // task that did stop says so in its own state.
  function stopOf(number, recorded) {
    const own = stopping.number === number && (stopping.requestId || stopping.error) ? stopping : null;
    const under = ["saving", "not_saved"].includes(recorded?.state) ? recorded : null;
    return own || under ? { state: "asked", line: "", detail: "", ...under, busy: Boolean(own?.requestId), error: own?.error ?? "" } : null;
  }

  // It is read when the task comes on the screen, and again after the project's
  // messages changed, one read at a time.
  function read() {
    if (record.number === null) return;
    stale = Boolean(reading) || !isShown();
    if (!stale) reading = ask({ kind: "load_task_notes", issue_number: record.number });
  }
  function follow(number) {
    if (record.number === number) return;
    record = { ...NOBODY, number };
    reading = null;
    settled = null;
    read();
  }
  const change = part => { record = { ...record, ...part }; onChange(record.number); };
  const mark = part => change({ question: { ...record.question, ...part } });

  function takeNotes(event) {
    reading = null;
    const asked = event.question, entries = event.entries || [];
    if (!event.error && asked?.id !== settled) settled = null;
    const same = asked && record.question?.id === asked.id;
    // A read that failed takes nothing away from what stands there.
    const question = asked ? { ...questionFrom(asked), ...(same && { busy: record.question.busy, status: record.question.status, error: record.question.error, requestId: record.question.requestId }) }
      : event.error ? record.question : null;
    const waits = question && question.id !== settled ? question : null;
    change({ notes: event.error && !entries.length ? record.notes : notesOf(record.number, entries, event), question: waits, answered: waits ? null : record.answered });
    if (stale) read();
  }

  // Without an answer the question waits for later.
  function answer(value) {
    const { question } = record;
    if (!question || question.busy) return;
    const requestId = ask({ ...(value ? { kind: "answer_decision", answer: value } : { kind: "defer_decision" }), id: project, decision_id: question.id });
    mark(requestId ? { reply: value?.replace(/^\d+\. /, ""), busy: true, status: value ? say`Sending your answer…` : null, error: null, requestId }
      : { busy: false, status: null, error: DISCONNECTED });
  }
  function takeBack() {
    const { answered } = record;
    if (!answered || answered.busy) return;
    const requestId = ask({ kind: "reopen_decision", id: project, decision_id: answered.id });
    change({ answered: { ...answered, busy: Boolean(requestId), requestId, error: requestId ? "" : DISCONNECTED } });
  }
  function takeDecision(event) {
    const { question, answered } = record, mine = event.id === project;
    if (mine && question?.busy && event.request_id === question.requestId) {
      if (!event.ok) mark({ busy: false, status: null, error: said(event.error) || say`The answer was not recorded.` });
      else if (event.action === "defer") mark({ busy: false, status: null, error: null, deferred: true });
      else {
        settled = question.id;
        // An approval has let its one step go ahead.
        change({ question: null, answered: question.kind === "Approval" ? null : { id: question.id, question: question.question, answer: question.reply, busy: false, error: "" } });
      }
    } else if (mine && answered?.busy && event.request_id === answered.requestId) {
      if (event.ok) settled = null;
      change({ answered: event.ok ? null : { ...answered, busy: false, error: said(event.error) || say`The answer could not be taken back.` } });
    }
    // Answered somewhere else, it is not asked here any more either.
    read();
  }

  // The page has committed the reply to `repliesModel`; this view takes its own.
  function follows(event) {
    if (!event) return;
    if (event.kind === "stop_task_result" && stopping.requestId && event.request_id === stopping.requestId) {
      stopping = { ...stopping, requestId: null, error: said(event.error) || "" };
      onChange(stopping.number);
    } else if (event.kind === "task_notes" && reading && event.request_id === reading) takeNotes(event);
    else if (event.kind === "task_notes_changed") read();
    else if (event.kind === "decision_result") takeDecision(event);
    else answers.receive(event);
  }
  repliesModel?.subscribe(event => event, follows);

  // A reply that was on its way does not come any more.
  function disconnected() {
    stopping = { number: null, requestId: null, error: "" };
    reading = null;
    stale = true;
    answers.lost();
    if (record.question?.busy) mark({ busy: false, status: null, error: null });
    if (record.answered?.busy) change({ answered: { ...record.answered, busy: false } });
  }

  return {
    stop, stopOf, follow, disconnected, changed: read,
    // It is on the screen again, or the connection is back.
    shown() { if (stale) read(); },
    recordOf: number => record.number === number && (record.notes.length || record.question || record.answered)
      ? { notes: record.notes, question: record.question, answered: record.answered } : null,
    // As the parts of the conversation name them.
    actions: {
      answer: (_id, index) => answer(`${index + 1}. ${record.question?.options[index]?.value}`),
      answerText: (_id, text) => { if (text.trim()) answer(text.trim()); },
      defer: () => answer(null),
      takeBack,
      replyTo: (noteId, text) => answers.reply(record.number, noteId, text),
    },
  };
}
