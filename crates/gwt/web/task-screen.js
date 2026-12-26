import { createUiStateStore } from "./ui-state-store.js";
import { createTaskConversation } from "./task-conversation.js";
import { createTaskAnswers, waitsForChecks } from "./task-answers.js";
import { uploadAttachmentFile } from "./attachment-upload.js";
import { notesOf, questionFrom, taskOf } from "./task-sessions.js";
import { createDetachedIslandContainer, mountIsland, placeIslandContainer, removeIslandContainer } from "./react/islands.js";

// The screen of one task on a project's page (task-conversation-screen). It
// draws what the page already holds and follows `sources`, so nothing is asked
// on a timer, and nothing at all while it is not on the screen.
//
// `read` gives the page's own state as `taskOf` needs it. `openTerminal` puts an
// agent's terminal into an element and returns how to give it back, and
// `terminalActions` copies from it, attaches files to it and sends it keys.
// `project` is the page's own key: a decision is answered in its queue.
export function createTaskScreen({ document, read, project, sources = [], send, openTerminal, terminalActions, onStop, onOpen, onOpenIssue, onOpenTheme, onBack, upload = uploadAttachmentFile }) {
  const element = createDetachedIslandContainer(document);
  const place = createUiStateStore({ number: null, loneWindow: null, title: "", shown: false });
  const talk = createTaskConversation({
    // The PM's window counts its own requests on this connection.
    send, onStop, upload, requestsAfter: 1_000_000_000,
    onRetry: task => send({ kind: "issue_monitor_requeue", issue_number: task.number }),
    onAnswer: answerQuestion,
  });
  const answers = createTaskAnswers({ send, onChange: () => draw(), requestsAfter: 2_000_000_000 });
  const props = { store: talk.store, actions: { ...talk.actions, ...terminalActions,
    replyTo: (noteId, text) => answers.reply(place.read().number, noteId, text),
    reportCheck: (check, works, note) => answers.reportCheck(place.read().number, check, works, note),
    openIssue: () => onOpenIssue(place.read().number), openTheme: onOpenTheme }, openTerminal, onBack };
  let island = null, drawn = null, wanted = null, onTerminal = false;
  // What was put on record about the task on the screen, read when it is shown
  // and again after the project's messages changed, one read at a time.
  const nothing = number => ({ number, list: [], question: null });
  let notes = nothing(null), answered = null, reading = null, changed = false, reads = 0;
  // The row of the queue whose checks were read, while the task waits for them.
  let checked = null;
  const rowOf = number => read().inbox?.[number];
  function followChecks(number, row) {
    if (!waitsForChecks(row)) { checked = null; return null; }
    if (checked !== row) { checked = row; answers.readChecks(number); }
    return answers.checksOf(number);
  }
  function readNotes() {
    const { number, shown } = place.read();
    if (!shown || number === null) return;
    if (reading?.number === number) { changed = true; return; }
    changed = false;
    const id = ++reads;
    reading = send({ kind: "load_task_notes", request_id: id, issue_number: number }) === "unavailable" ? null : { id, number };
  }
  function receiveNotes(event) {
    if (event.kind === "task_notes_changed") {
      readNotes();
      // The PM reports there what it certified.
      if (checked && place.read().shown) answers.readChecks(place.read().number);
      return true;
    }
    if (reading?.id !== event.request_id) return false;
    const { number } = reading;
    reading = null;
    // A read that failed takes nothing away from what stands there.
    const before = notes.number === number ? notes : nothing(number), asked = event.question, entries = event.entries || [];
    const question = asked ? { ...questionFrom(asked), ...(before.question?.id === asked.id && answering(before.question)) } : event.error ? before.question : null;
    notes = { number, list: event.error && !entries.length ? before.list : notesOf(number, entries), question: question?.id === answered ? null : question };
    draw();
    if (changed) readNotes();
    return true;
  }
  // One answer is on its way at a time; what came of it stands at the question.
  const answering = question => ({ busy: question.busy, status: question.status, error: question.error, requestId: question.requestId });
  const mark = state => { notes = { ...notes, question: { ...notes.question, ...state } }; draw(); };
  // `answer` is what is recorded; without one the question waits for later.
  function answerQuestion(question, answer) {
    if (notes.question?.id !== question.id || notes.question.busy) return;
    const requestId = ++reads;
    const went = send({ ...(answer ? { kind: "answer_decision", answer } : { kind: "defer_decision" }), id: project, request_id: requestId, decision_id: question.id });
    mark(went === "sent" ? { busy: true, status: answer ? "Sending your answer…" : null, error: null, requestId }
      : { busy: false, status: null, error: "Not connected to gwt. Answer again when the connection is back." });
  }
  function receiveAnswer(event) {
    const mine = event.id === project && notes.question?.busy && event.request_id === notes.question.requestId;
    if (mine && event.ok && event.action === "defer") mark({ busy: false, status: null, error: null, deferred: true });
    else if (mine && event.ok) {
      answered = event.decision_id;
      notes = { ...notes, question: null };
      draw();
    } else if (mine) mark({ busy: false, status: null, error: event.error || "The answer was not recorded." });
    // Answered somewhere else, it is not asked here any more either.
    readNotes();
    return mine;
  }
  const taskFor = (number, { title, loneWindow } = {}) => taskOf(number, { ...read(), title, loneWindow });
  const draw = () => {
    const { number, loneWindow, title, shown } = place.read();
    if (!shown || (number ?? loneWindow) === null) return;
    const found = taskFor(number, { title, loneWindow });
    // What an agent without an issue said stays when its window is closed.
    if (loneWindow && !found.sessions.length) return;
    drawn = number ?? loneWindow;
    const task = { ...found, checks: followChecks(number, rowOf(number)), ...(notes.number === number ? { notes: notes.list, question: notes.question } : {}) };
    talk.show(task);
    const session = task.sessions.find(({ windowId }) => windowId && windowId === wanted);
    wanted = null;
    if (session) talk.actions.select(session.id, onTerminal ? "terminal" : "conversation");
    else if (onTerminal) talk.actions.openTab("terminal");
    onTerminal = false;
  };
  const stops = [place.subscribe(state => state, draw), place.subscribe(({ number, shown }) => shown ? number : null, readNotes), ...sources.map(source => source.subscribeFrame(state => state, draw))];
  return {
    // Whether the task has something to show: an agent, or why none started.
    // With `windowId`, whether that window's agent is one of the task's.
    has(number, windowId = null) {
      const task = taskFor(number, { loneWindow: number === null ? windowId : null });
      return windowId ? task.sessions.some(session => session.windowId === windowId) : task.sessions.length > 0 || task.failure !== null || waitsForChecks(rowOf(number));
    },
    // `title` is what the caller knows, for a task the queue does not hold.
    // `windowId` names the agent to begin with, when the task has several, and
    // `terminal` starts on that agent's terminal instead of the conversation.
    // Without a number, that agent works on no issue and is a task by itself.
    open(number, { title = "", windowId = null, terminal = false } = {}) {
      wanted = windowId;
      onTerminal = terminal;
      const loneWindow = number === null ? windowId : null;
      place.update(state => ({ ...state, number, loneWindow,
        title: title || (number === state.number && loneWindow === state.loneWindow ? state.title : "") }));
    },
    // `host` is where the screen stands, or null once another one takes its
    // place. A screen that left holds no terminal; what was written is kept.
    setHost(host) {
      if (Boolean(island) === Boolean(host)) return;
      if (host) {
        checked = null;
        placeIslandContainer(element, host);
        // Nobody followed the conversation in the meantime.
        const { number, loneWindow } = place.read();
        if (drawn === (number ?? loneWindow)) talk.refresh();
        place.update(state => ({ ...state, shown: true }));
        island = mountIsland("task-conversation", element, props);
        onOpen();
        return;
      }
      place.update(state => ({ ...state, shown: false }));
      island.unmount();
      island = null;
      removeIslandContainer(element);
    },
    // The page read what `read` gives anew, without a source of its own.
    redraw: draw,
    receive: event => ["task_notes", "task_notes_changed"].includes(event?.kind) ? receiveNotes(event)
      : event?.kind === "decision_result" ? receiveAnswer(event) : answers.receive(event) || talk.receive(event),
    // What was said while the connection was away is read again.
    connected() {
      // What was asked on the connection that went gets no reply any more, also
      // while another screen stands here.
      reading = null;
      checked = null;
      answers.lost();
      talk.lost();
      // Whether an answer arrived before the connection went is read again.
      if (notes.question?.busy) mark({ busy: false, status: null, error: null });
      if (!island) return;
      talk.refresh();
      readNotes();
    },
    dispose() { for (const stop of stops) stop(); talk.dispose(); island?.unmount(); },
  };
}
