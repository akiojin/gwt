import { createUiStateStore } from "./ui-state-store.js";
import { createTaskConversation } from "./task-conversation.js";
import { createSite, siteOf } from "./site-work.js";
import { createTaskAnswers, waitsForChecks } from "./task-answers.js";
import { uploadAttachmentFile } from "./attachment-upload.js";
import { OUT_OF_QUEUE, decidedOf, notesOf, questionFrom, taskOf, withTokens } from "./task-sessions.js";
import { TASK_GROUPS } from "./tasks-view.js";
import { createDetachedIslandContainer, mountIsland, placeIslandContainer, removeIslandContainer } from "./react/islands.js";

// What the task itself is doing, in the words of the Tasks list. One agent at
// work says it better, so its own state stands there until the task needs a
// person (FR-067). Nothing for an agent without an issue, which is its own task.
const inWords = (state, group) => ({ state, stateLabel: TASK_GROUPS[group].label });
function stateOf(task) {
  const { sessions, failure } = task, working = sessions.filter(session => session.running);
  if (task.number === null) return null;
  // The window of an agent stays open after the merge, and holds no work.
  if (task.finished && working.every(session => session.state === "idle")) return task.ownChecks ? inWords("waiting", "needs") : inWords("done", "done");
  if (task.question || task.ownChecks || task.asked === "waiting") return inWords("waiting", "needs");
  // Only what the person answers needs them: at a usage limit gwt goes on by itself.
  if (working.some(session => session.state === "waiting")) {
    if (task.asked === null) return inWords("waiting", "needs");
    if (task.asked === "paused") return inWords("stopped", "stopped");
    if (task.asked === "error" && !working.some(session => ["running", "starting"].includes(session.state))) return inWords("error", "error");
  }
  // Nothing goes on with it any more, whatever it once ended with.
  if (failure && !working.length && task.asked === "stopped") return { state: "stopped", stateLabel: "Stopped" };
  // gwt gave it up. Until a question is there, the Project Manager looks at it.
  if (failure?.held && !working.some(session => ["running", "starting"].includes(session.state))) return inWords("stopped", "stopped");
  if (working.length) return sessions.length > 1 ? inWords("running", "active") : null;
  if (failure) return inWords("error", "error");
  if (task.stop?.state === "stopped") return { state: "stopped", stateLabel: "Stopped" };
  if (task.position) return { state: "queued", stateLabel: `${TASK_GROUPS.queued.label} · ${task.position}` };
  return task.stuck ? inWords("stopped", "stopped") : null;
}

// The screen of one task on a project's page (task-conversation-screen). It
// draws what the page already holds and follows `sources`, so nothing is asked
// on a timer, and nothing at all while it is not on the screen.
//
// `read` gives the page's own state as `taskOf` needs it. `openTerminal` puts an
// agent's terminal into an element and returns how to give it back, and
// `terminalActions` copies from it, attaches files to it and sends it keys.
// `onAskPm` opens the PM's conversation with a text to go on with, not sent yet.
// `onGo` opens one of the screens a waiting reason names (`startWaitHelp`).
// `onReport` opens the report about gwt with the reason of a task's failure.
// `onStartOnHost` starts a task once without the project's container.
// `onFinished` reads the record of finished tasks, once for each task shown.
// `project` is the page's own key: a decision is answered in its queue.
export function createTaskScreen({ document, read, project, sources = [], send, openTerminal, terminalActions, onStop, onOpen, onOpenIssue, onOpenTask = onOpenIssue, onOpenTheme, onOpenFact, onAskPm, onGo, onGithubRetry, onReport, onStartOnHost, onBack, onFinished = () => {}, upload = uploadAttachmentFile }) {
  const element = createDetachedIslandContainer(document);
  const place = createUiStateStore({ number: null, loneWindow: null, title: "", shown: false });
  const talk = createTaskConversation({
    // The PM's window counts its own requests on this connection.
    send, onStop: stopTask, onPutBack: putBack, upload, requestsAfter: 1_000_000_000,
    onRetry: task => send({ kind: "issue_monitor_requeue", issue_number: task.number }),
    onAnswer: answerQuestion, onTakeBack: takeBackAnswer,
    onFollowUp: () => send({ kind: "list_issue_monitor" }),
  });
  const answers = createTaskAnswers({ send, onChange: () => draw(), requestsAfter: 2_000_000_000 });
  const props = { store: talk.store, actions: { ...talk.actions, ...terminalActions,
    replyTo: (noteId, text) => answers.reply(place.read().number, noteId, text),
    reportCheck: (check, works, note) => answers.reportCheck(place.read().number, check, works, note),
    reportFailure: onReport && (({ held, stopped, reason }) => {
      const { number } = place.read();
      onReport({ message: `${number ? `Task #${number}` : "An agent"} ${held ? "was given up" : stopped ? "stopped part-way" : "could not start"}: ${reason}` });
    }),
    startOnHost: onStartOnHost && (() => onStartOnHost(place.read().number)),
    askPmAbout: onAskPm && (question => onAskPm(`About “${question.question}”${place.read().number ? ` (#${place.read().number})` : ""}: `)),
    readTokens, openIssue: () => onOpenIssue(place.read().number), openTask: onOpenTask, openTheme: onOpenTheme, openFact: onOpenFact,
    moveInQueue, goTo: onGo, retryGithub: onGithubRetry, askPm: onAskPm && (request => onAskPm(`About issue #${place.read().number} “${talk.store.read()?.title ?? ""}”:\n${request}`)) }, openTerminal, onBack };
  let island = null, drawn = null, wanted = null, onTerminal = false;
  let drafted = null, recordsRead = null;
  // What was put on record about the task on the screen, read when it is shown
  // and again after the project's messages changed, one read at a time.
  // An agent that runs answers whoever called it first, then goes on.
  const pausedOf = (session, paused) => session.running && paused.find(item => item.session_id === session.id) || null;
  const nothing = number => ({ number, list: [], paused: [], answers: [], decided: null, question: null, said: null });
  let notes = nothing(null), answered = null, reading = null, changed = false, reads = 0;
  // The row of the queue whose checks were read, while the task waits for them.
  let checked = null;
  const rowOf = number => read().inbox?.[number];
  function followChecks(number, row) {
    if (!waitsForChecks(row)) { checked = null; return null; }
    if (checked !== row) { checked = row; answers.readChecks(number); }
    return answers.checksOf(number);
  }
  // What the whole task used, read when its details are opened.
  const unread = { number: null, requestId: null, tokens: null, error: "" };
  let used = unread;
  function readTokens() {
    const { number } = place.read();
    if (number === null || (used.number === number && used.requestId)) return;
    const requestId = ++reads, went = send({ kind: "load_task_tokens", request_id: requestId, issue_number: number });
    used = { ...(used.number === number ? used : unread), number, requestId: went === "unavailable" ? null : requestId, error: went === "unavailable" ? DISCONNECTED : "" };
    draw();
  }
  function receiveTokens(event) {
    if (!used.requestId || used.requestId !== event.request_id) return false;
    used = { ...used, requestId: null, tokens: event.tokens ?? used.tokens, error: event.error || "" };
    draw();
    return true;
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
    const { id: readId, number } = reading;
    reading = null;
    // A read that failed takes nothing away from what stands there.
    const before = notes.number === number ? notes : nothing(number), asked = event.question, entries = event.entries || [];
    const question = asked ? { ...questionFrom(asked), ...(before.question?.id === asked.id && answering(before.question)) } : event.error ? before.question : null;
    // Only a read from before the answer can still bring that question; a later
    // one brings it because the answer was taken back, here or elsewhere.
    const old = question && question.id === answered?.id && readId <= answered.reads;
    notes = { number, list: event.error && !entries.length ? before.list : notesOf(number, entries, event), paused: event.paused || (event.error ? before.paused : []), answers: event.answers || (event.error ? before.answers : []), decided: event.own_decisions ?? (event.error ? before.decided : null), question: old ? null : question, said: question && !old ? null : before.said };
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
    mark(went === "sent" ? { reply: answer?.replace(/^\d+\. /, ""), busy: true, status: answer ? "Sending your answer…" : null, error: null, requestId }
      : { busy: false, status: null, error: "Not connected to gwt. Answer again when the connection is back." });
  }
  const DISCONNECTED = "Not connected to gwt. Try again when the connection is back.";
  // The last answer given here can be taken back; the question then waits again.
  function takeBackAnswer(said) {
    const requestId = ++reads;
    const went = send({ kind: "reopen_decision", id: project, request_id: requestId, decision_id: said.id });
    notes = { ...notes, said: { ...said, busy: went === "sent", requestId, error: went === "sent" ? "" : DISCONNECTED } };
    draw();
  }
  function receiveAnswer(event) {
    const { said } = notes;
    if (event.action === "reopen" && event.id === project && said?.busy && event.request_id === said.requestId) {
      if (event.ok) answered = null;
      notes = { ...notes, said: event.ok ? null : { ...said, busy: false, error: event.error || "The answer could not be taken back." } };
      draw();
      readNotes();
      return true;
    }
    const mine = event.id === project && notes.question?.busy && event.request_id === notes.question.requestId;
    if (mine && event.ok && event.action === "defer") mark({ busy: false, status: null, error: null, deferred: true });
    else if (mine && event.ok) {
      const { id, question, kind, reply } = notes.question;
      answered = { id: event.decision_id, reads };
      // An approval has let its one step go ahead.
      notes = { ...notes, question: null, said: kind === "Approval" ? null : { id, question, answer: reply, busy: false, error: "" } };
      draw();
    } else if (mine) mark({ busy: false, status: null, error: event.error || "The answer was not recorded." });
    // Answered somewhere else, it is not asked here any more either.
    readNotes();
    return mine;
  }
  // A stop is asked for once and then followed in the scheduler's status.
  let stopping = { number: null, requestId: null, error: "" };
  const askStop = (number, options) => {
    const requestId = ++reads;
    const went = send({ kind: "stop_task", request_id: requestId, issue_number: number, ...options });
    stopping = went === "sent" ? { number, requestId, error: "" } : { number, requestId: null, error: DISCONNECTED };
    draw();
  };
  function stopTask(task, session, options) {
    if (task.number) askStop(task.number, options);
    else onStop(session.windowId);
  }
  function putBack(task) { askQueue(task.number, "push", { issue_numbers: [task.number] }); }
  // One change of the queue at a time. What became of it is the scheduler's own
  // status; only a refusal is told here.
  let queueing = { number: null, operation: "", asked: false, error: "" };
  function askQueue(number, operation, change) {
    const went = send({ kind: `issue_monitor_queue_${operation}`, ...change });
    queueing = { number, operation, asked: went !== "unavailable", error: went === "unavailable" ? DISCONNECTED : "" };
    draw();
  }
  function moveInQueue(action) {
    const { number, place: at } = talk.store.read() ?? {};
    if (!number || !at) return;
    if (action === "add") return askQueue(number, "push", { issue_numbers: [number] });
    if (action === "remove") return askQueue(number, "remove", { issue_numbers: [number] });
    const position = { top: 0, up: at.position - 2, down: at.position }[action];
    if (position >= 0 && position < at.length) askQueue(number, "move", { issue_number: number, position });
  }
  function receiveQueue(event) {
    if (!queueing.asked || event.operation !== queueing.operation || !event.issue_numbers?.includes(queueing.number)) return false;
    const [held] = event.held || [];
    queueing = { ...queueing, asked: false, error: event.error || (held ? held.working ? `Not added. ${held.machine} is working on it.` : `Not added. It is in the queue of ${held.machine}.` : "") };
    draw();
    return true;
  }
  // What the person did here about the queue, over what the page holds.
  function withQueue(task) {
    if (queueing.number !== task.number || task.number === null) return task;
    const { error, operation } = queueing;
    // Once it started again, what was done before says nothing any more.
    if (task.sessions.some(session => session.running)) { queueing = { number: null, operation: "", asked: false, error: "" }; return task; }
    if (task.place) return { ...task, place: { ...task.place, error } };
    const out = operation !== "move" && !task.position && !task.finished && !task.failure && !task.stop;
    return out && (operation === "remove" ? !error : error) ? { ...task, waits: OUT_OF_QUEUE.waits, place: { ...OUT_OF_QUEUE.place, error } } : task;
  }
  function receiveStop(event) {
    if (stopping.requestId !== event.request_id) return false;
    stopping = { number: event.issue_number, requestId: null, error: event.error || "" };
    draw();
    return true;
  }
  const stopFor = task => stopping.number !== task.number || task.stop?.state === "stopped" ? task.stop
    : { state: "asked", line: "", detail: "", ...task.stop, busy: stopping.requestId !== null, error: stopping.error };
  // Putting a stopped task back can be refused as well.
  const withRefusal = (stop, number) => stop?.state === "stopped" && queueing.number === number && queueing.error ? { ...stop, error: queueing.error } : stop;
  const taskFor = (number, { title, loneWindow } = {}) => taskOf(number, { ...read(), title, loneWindow });
  const follows = createSite();
  // The lights are on in what was finished today, or a moment ago.
  const wasToday = at => !at || new Date(at).toDateString() === new Date().toDateString();
  function siteNow(task) {
    const { status, statusObserved = true, showsSite = true } = read(), state = (stateOf(task) ?? task.sessions[0])?.state;
    return showsSite && follows.follow(siteOf(task, { state, record: status?.autonomous_issues?.find(item => item?.issue_number === task.number),
      issue: { labels: rowOf(task.number)?.issue?.labels ?? [] }, town: read().town ?? null, lit: wasToday(read().finishedTaskOf?.(task.number)?.landed_at) }), statusObserved);
  }
  const draw = () => {
    const { number, loneWindow, title, shown } = place.read();
    // What happens while nobody looks is not told afterwards.
    if (!shown || (number ?? loneWindow) === null) { follows.follow(null); return; }
    const found = withTokens(taskFor(number, { title, loneWindow }), number !== null && used.number === number ? used : null);
    // What an agent without an issue said stays when its window is closed.
    if (loneWindow && !found.sessions.length && !found.failure) return;
    // When it finished, and with which pull request, is on record.
    if (found.finished && !found.finishedAt && recordsRead !== number) { recordsRead = number; onFinished(); }
    drawn = number ?? loneWindow;
    const task = { ...withQueue(found), githubStop: read().githubStop ?? null, checks: followChecks(number, rowOf(number)), ...(notes.number === number ? { notes: notes.list, decided: found.over ? decidedOf(notes.decided) : null,
      // The one just given stands at the end, where it can be taken back.
      answers: notes.answers.filter(({ id }) => id !== notes.said?.id), sessions: found.sessions.map(session => ({ ...session, paused: pausedOf(session, notes.paused) })), question: notes.question, answered: notes.said } : {}),
      // The question stands in the conversation itself; answering it is what helps.
      ...(found.failure?.held && notes.number === number && notes.question ? { failure: null } : {}), ...(number ? { stop: withRefusal(stopFor(found), number) } : {}) };
    talk.show({ ...task, status: stateOf(task), site: siteNow(task) });
    const session = task.sessions.find(({ windowId }) => windowId && windowId === wanted);
    wanted = null;
    if (session) talk.actions.select(session.id, onTerminal ? "terminal" : "conversation");
    else if (onTerminal) talk.actions.openTab("terminal");
    onTerminal = false;
    if (drafted !== null) talk.actions.continueDraft(drafted);
    drafted = null;
  };
  const stops = [place.subscribe(state => state, draw), place.subscribe(({ number, shown }) => shown ? number : null, readNotes), ...sources.map(source => source.subscribeFrame(state => state, draw))];
  return {
    // Whether the task has something to show: an agent, or why none started.
    // With `windowId`, whether that window's agent is one of the task's.
    has(number, windowId = null) {
      const task = taskFor(number, { loneWindow: number === null ? windowId : null });
      // An agent without an issue can fail before it has a conversation.
      if (number === null && task.failure) return true;
      return windowId ? task.sessions.some(session => session.windowId === windowId) : task.sessions.length > 0 || task.failure !== null || waitsForChecks(rowOf(number));
    },
    // `title` is what the caller knows, for a task the queue does not hold.
    // `windowId` names the agent to begin with, when the task has several, and
    // `terminal` starts on that agent's terminal instead of the conversation.
    // `draft` is a text that was begun elsewhere and goes on here.
    // Without a number, that agent works on no issue and is a task by itself.
    open(number, { title = "", windowId = null, terminal = false, draft = null } = {}) {
      drafted = draft;
      wanted = windowId;
      onTerminal = terminal;
      const loneWindow = number === null ? windowId : null;
      place.update(state => ({ ...state, number, loneWindow,
        title: title || (number === state.number && loneWindow === state.loneWindow ? state.title : "") }));
    },
    // The task in view, as `open` takes it.
    shown() {
      const { number, loneWindow, title } = place.read();
      return { issue: number, lone: loneWindow, title };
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
    receive: event => event?.kind === "task_tokens" ? receiveTokens(event) : ["task_notes", "task_notes_changed"].includes(event?.kind) ? receiveNotes(event)
      : event?.kind === "stop_task_result" ? receiveStop(event)
      : event?.kind === "issue_monitor_queue_result" ? receiveQueue(event)
      : event?.kind === "decision_result" ? receiveAnswer(event) : answers.receive(event) || talk.receive(event),
    // What was said while the connection was away is read again.
    connected() {
      // What was asked on the connection that went gets no reply any more, also
      // while another screen stands here.
      reading = null;
      checked = null;
      used = { ...used, requestId: null };
      answers.lost();
      talk.lost();
      // Whether an answer arrived before the connection went is read again.
      if (notes.question?.busy) mark({ busy: false, status: null, error: null });
      if (notes.said?.busy) notes = { ...notes, said: { ...notes.said, busy: false } };
      stopping = { number: null, requestId: null, error: "" };
      queueing = { ...queueing, asked: false };
      if (!island) return;
      talk.refresh();
      readNotes();
    },
    dispose() { for (const stop of stops) stop(); talk.dispose(); island?.unmount(); },
  };
}
