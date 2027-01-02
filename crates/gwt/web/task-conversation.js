import { conversationHistory } from "./home-conversation.js";
import { createLaunchOperationId } from "./launch-pending-controller.js";
import { createUiStateStore } from "./ui-state-store.js";
import { createComposerFiles, withoutFiles } from "./composer-files.js";
import { notResumed } from "./task-sessions.js";

// The screen of one task: its conversation first, the raw terminal beside it.
// The host names the task and its agents with `show`, passes every message
// from gwt to `receive`, and calls `refresh` when an agent's state changed.
// Nothing here asks on a timer.
//
// What was said and what was done come from each agent's own record
// (`load_session_history`). Only Claude Code and Codex leave one that gwt can
// read; any other tool shows its terminal alone.
//
// A task, as the host gives it:
//   { key, number, title,
//     sessions: [{ id, name, tool, windowId, running, state, stateLabel, reason, facts, launch }],
//     earlier: the same for those who worked on it before, the last one first,
//     past: everyone who is not at work on it now, the last one first, also those
//     in `sessions`, each with `worked`: { at, when, about },
//     theme: { number, title } | null,
//     tokens: what the whole task used, { reading, error, facts } | null,
//     stop: { state, line, detail, busy, error } | null,
//     site: how the building site shows the task (site-work.js) | null,
//     status: what the task is doing, { state, stateLabel }, or null while its
//     one agent says it better,
//     waits: why it does not start yet, [{ text, help }],
//     place: its turn in the queue, { title, position, length, near, error } | null,
//     finished: whether its issue is closed or its change is in,
//     finishedAt: when that was, in words, as far as the page knows,
//     result: what came of it once it is finished, { text, pr: { number, url } | null } | null,
//     decided: what its agents decided without asking, { items: [{ id, text }], note } | null,
//     answered: { id, question, answer, busy, error } | null, the last answer
//     failure: { stopped, reason, detail, nextAt, automatic, others, kept, canRetry, inDocker } | null,
//     stuck: what it waits for before it can go on, { kind, label, reason } | null,
//     question: a card of `needs-you.js` with `busy` | null,
//     checks: what the merged change waits for, from `task-answers.js` | null,
//     notes: [{ id, kind, title, text, at, author, replies }] }

const EMPTY_SESSION = Object.freeze({
  stale: true, loaded: false, loading: false, loadingOlder: false, error: "", record: null, conversation: null, history: [],
  historyLimit: 0, hasOlder: false, work: [], opened: {}, output: null, sent: [], draft: "", files: [], staged: null, sending: null, sendError: "", chosen: null,
});
// What is written in a finished task becomes a new task that follows it.
const NO_FOLLOW_UP = Object.freeze({ draft: "", asked: null, error: "", made: null });
// `reached` names the earlier agents whose conversation was asked for. `past`
// is the one picked in the work history: it is read alone, and who is selected
// among the agents of now stays as it was (FR-091). `picked` says that a person
// chose the selected one, and not the order of the agents.
// `sessions` and `followUps` (by task) also hold what a person wrote for tasks
// that are not on the screen. `added` is the last task that was made.
const EMPTY = Object.freeze({ task: null, writing: 0, reached: [], past: null, selected: null, picked: false, tab: null, sessions: {}, retrying: false, retryError: "", followUps: {}, added: null });

const LOST = "Not connected to gwt. Your text is kept; send it again when the connection is back.";
const FOLLOW_UP_LOST = "The connection to gwt was lost. Your text is kept; sending it again does not make a second task.";
const NOT_READ = "Not connected to gwt. The conversation is read again when the connection is back.";

const timeOf = value => { const at = Date.parse(value ?? ""); return Number.isNaN(at) ? null : at; };
// The object already shown stands for an equal one that arrives again, so the
// screen redraws only the lines that changed.
const kept = (previous, next) => previous !== undefined && JSON.stringify(previous) === JSON.stringify(next) ? previous : next;
const said = text => String(text ?? "").replace(/\s+/g, " ").trim();
const unsupported = session => session?.conversation?.availability === "unsupported";

// The rows of work in the order they happened. A page brings only its own, so
// earlier ones stay until their conversation is replaced.
function workRows(previous, added, sameSource) {
  const rows = new Map((sameSource ? previous : []).map(row => [row.id, row]));
  for (const row of added || []) rows.set(row.id, kept(rows.get(row.id), row));
  return [...rows].map(([, row]) => row);
}

function withHistory(session, view) {
  // Messages and work are kept merged below, not once more as they came.
  const { messages, older_messages, work, ...conversation } = view.conversation;
  const sameSource = session.conversation?.conversation_id === conversation?.conversation_id;
  const { history: read, historyLimit, hasOlder } = conversationHistory(session, view.conversation);
  const heard = new Map(session.history.map(message => [message.id, message]));
  const history = read.map(message => kept(heard.get(message.id), message));
  // A sent text leaves the end of the list once the agent's record has it.
  const arrived = history.filter(message => message.role === "user" && !heard.has(message.id)).map(message => said(message.text));
  const sent = session.sent.filter(item => {
    const at = arrived.indexOf(said(item.text));
    if (at < 0) return true;
    arrived.splice(at, 1);
    return false;
  });
  const rows = workRows(session.work, work, sameSource);
  // A line left open is read again when it grew or was still going on.
  const opened = Object.fromEntries(Object.entries(sameSource ? session.opened : {}).map(([id, details]) => {
    const row = rows.find(item => item.id === id);
    return [id, row && (row.open || row.steps !== details.count) ? { ...details, stale: true } : details];
  }));
  return { ...session, loaded: true, error: "", record: view.record, conversation, history, historyLimit, hasOlder, work: rows, opened, sent };
}

// The last output of an ended agent. One that started again shows its live
// terminal, and leaves a new last output behind.
function outputOf(session, event) {
  if (session.record?.running) return null;
  if (session.output?.state !== "loading") return session.output;
  if (event.error) return { state: "error", message: event.error };
  return event.history?.output_base64 ? { state: "ready", base64: event.history.output_base64 } : { state: "none" };
}

function withHistoryReply(session, event, { older, output }) {
  const next = event.history ? withHistory(session, event.history)
    : { ...session, error: event.error || "This conversation could not be read." };
  return { ...next, ...(older ? { loadingOlder: false } : { loading: false }), output: output ? outputOf(next, event) : next.record?.running ? null : next.output };
}

function withWorkReply(session, workId, event) {
  const details = session.opened[workId];
  if (!details) return session;
  const count = session.work.find(row => row.id === workId)?.steps;
  return { ...session, opened: { ...session.opened, [workId]: event.work ? { ...withSteps(details, event.work), count }
    : { ...details, loading: false, error: event.error || "This work could not be read." } } };
}

const CONTINUED = ["started", "continued_conversation", "started_with_handoff"];
function withSent(session, ok, message) {
  if (!session.sending) return session;
  return ok ? { ...session, sending: null, sendError: "", draft: session.draft === session.sending.draft ? "" : session.draft, files: [], staged: null,
    sent: [...session.sent, session.sending], stale: true }
    : { ...session, sending: null, sendError: message || "The text did not reach the agent. It is kept here." };
}

// ---- The question an agent asks with the tool of its own ----

// It stands in the agent's record until it has its answer, and only an agent
// that waits still takes one.
const askingOf = (session, identity) => identity?.running && identity.state === "waiting" ? session?.conversation?.asking ?? null : null;
const NOTHING_CHOSEN = Object.freeze({ options: [], words: null });
const chosenOf = (session, asking) => session.chosen?.id === asking.id ? session.chosen : { id: asking.id, picks: asking.questions.map(() => NOTHING_CHOSEN), busy: false, error: "" };
// One question with one answer is settled by a press.
const isOnePress = ({ questions }) => questions.length === 1 && !questions[0].multiple;
const isAnswered = ({ options, words }) => words === null ? options.length > 0 : words.trim() !== "";
const RECOMMENDED = /\s*[(（](?:recommended|推奨|おすすめ)[)）]\s*$/i;

function askingView(session, identity, several) {
  const asking = askingOf(session, identity);
  if (!asking) return null;
  const { picks, busy, error } = chosenOf(session, asking), onePress = isOnePress(asking);
  return { sessionId: identity.id, id: asking.id, name: several ? identity.name : "", onePress, busy, error, ready: !busy && picks.every(isAnswered),
    questions: asking.questions.map(({ question, multiple, options }, at) => ({ question, multiple, words: picks[at].words,
      options: options.map(({ label, description }, index) => ({ label: label.replace(RECOMMENDED, "") || label, recommended: RECOMMENDED.test(label), effect: description ?? "", chosen: picks[at].options.includes(index) })) })) };
}

function withAnswerReply(session, event, { answer }) {
  if (session.chosen?.id !== answer) return session;
  // The record says when the question is over; until then it stays closed.
  if (event.ok) return { ...session, stale: true, chosen: { ...session.chosen, error: "" }, draft: session.chosen.own && session.draft.trim() === session.chosen.own ? "" : session.draft };
  return { ...session, stale: true, chosen: { ...session.chosen, busy: false, error: event.error || "The answer did not reach the agent." } };
}

const followUpOf = ({ task, followUps }) => followUps[task?.key] ?? NO_FOLLOW_UP;
const withFollowUp = (current, key, change) => ({ ...current, followUps: { ...current.followUps, [key]: { ...(current.followUps[key] ?? NO_FOLLOW_UP), ...change } } });
function withFollowUpReply(current, key, event) {
  if (!event.created) return withFollowUp(current, key, { asked: null, error: event.message || "No new task was made." });
  return withFollowUp({ ...current, added: event.created }, key, { ...NO_FOLLOW_UP, made: { number: event.created, title: event.title || "", warning: event.message || "" } });
}

// Of an agent that left the screen only what the person wrote stays; its
// conversation is read again. A message on its way still needs the record.
function writtenFor(sessions) {
  return Object.fromEntries(Object.entries(sessions).filter(([, { draft, files, sending }]) => draft || files.length || sending)
    .map(([id, { draft, files, staged, sending, sendError, record }]) => [id, { ...EMPTY_SESSION, draft, files, staged, sending, sendError, record: sending ? record : null }]));
}
function leaveTask({ task, sessions, followUps }) {
  const { [task?.key]: left, ...others } = followUps;
  return { ...EMPTY, sessions: writtenFor(sessions), followUps: left?.draft || left?.asked ? { ...others, [task.key]: left } : others };
}

// Where the files of this very message were put, for sending it once more.
const stagedFor = ({ staged, files }) => staged && staged.ids.length === files.length && files.every(({ id }, index) => staged.ids[index] === id) ? staged.prompt : null;

// A message as the person wrote it, once per message: the same one keeps its
// object, so its line is not drawn again.
const written = new WeakMap();
function writtenOf(message) {
  if (!written.has(message)) written.set(message, withoutFiles(message.text));
  return written.get(message);
}

function withSession(current, id, session) {
  return { ...current, sessions: { ...current.sessions, [id]: session } };
}

// An earlier page goes in front of the steps shown. A newer read takes the
// place of the ones it brings again, or of all when it no longer reaches them.
function withSteps(details, work) {
  const older = details.asked === "older";
  const brought = new Set(work.steps.map(step => step.id));
  const joined = older || details.steps.some(step => brought.has(step.id));
  const rest = joined ? details.steps.filter(step => !brought.has(step.id)) : [];
  return { ...details, loading: false, error: "", steps: older ? [...work.steps, ...rest] : [...rest, ...work.steps],
    hasOlder: older || !rest.length ? Boolean(work.has_older) : details.hasOlder };
}

// ---- What the screen shows, from the state alone ----

// Items of one agent in its own order. An item without a readable time stands
// with the one before it.
const LIMIT_SAID = /^You've (?:hit|reached) your [^\n]{0,40}\blimit\b[^\n]{0,60}$/i;
function sessionFeed(session, identity, selected) {
  const work = new Map();
  for (const row of session.work) {
    const after = row.after ?? null;
    if (work.has(after)) work.get(after).push(row); else work.set(after, [row]);
  }
  const items = [];
  let at = null;
  const add = (item, time) => { at = Math.max(at ?? 0, timeOf(time) ?? at ?? 0); items.push({ ...item, sessionId: identity.id, order: at }); };
  const addWork = after => {
    for (const row of work.get(after) || []) add({ kind: "work", key: `${identity.id}:work:${row.id}`, row }, row.started_at);
  };
  addWork(null);
  const asked = askingOf(session, identity)?.message_id;
  for (const message of session.history) {
    // It stands below everything, with its choices.
    if (message.id === asked) { addWork(message.id); continue; }
    // The tool's own words for the limit that gwt already tells above, which it
    // does for the selected agent.
    if (selected && identity.limitTold && message === session.history.at(-1) && message.role !== "user" && LIMIT_SAID.test(String(message.text).trim())) {
      addWork(message.id);
      continue;
    }
    const kind = message.author === "gwt" ? "brief" : message.role === "user" ? "person" : "agent";
    add({ kind, key: `${identity.id}:${message.id}`, message, ...(kind === "person" ? { attached: writtenOf(message) } : {}) }, message.timestamp);
    addWork(message.id);
  }
  return items;
}

const withPlaces = (draft, prompt) => [draft.replace(/\s+$/, ""), prompt].filter(Boolean).join("\n\n");

function withFilesReply(session, event) {
  const { sending } = session;
  if (!sending) return session;
  if (event.prompt) return { ...session, staged: { ids: session.files.map(file => file.id), prompt: event.prompt },
    sending: { ...sending, placed: true, text: withPlaces(sending.draft, event.prompt) } };
  // What was added is used up by the try, so each has to be added again.
  return { ...withSent(session, false, event.error || "The files could not be added. Nothing was sent."),
    files: session.files.map(file => ({ ...file, state: "failed", error: "Not sent.", uploaded: null })) };
}

// Whose conversations stand on the screen.
const joinedSessions = ({ task, reached = [] }) => task ? [...task.sessions, ...(task.earlier || []).filter(({ id }) => reached.includes(id))] : [];
function pastOf({ task, past }) {
  const own = past ? task?.past?.find(({ id }) => id === past) : null;
  return own ? joinedSessions({ task }).find(({ id }) => id === past) ?? own : null;
}
const shownSessions = state => { const past = pastOf(state); return past ? [past] : joinedSessions(state); };
// Whose conversations are read and kept: also those a past one stands in front of.
function keptSessions(state) {
  const joined = joinedSessions(state), past = pastOf(state);
  return past && !joined.some(({ id }) => id === past.id) ? [...joined, past] : joined;
}

function feedOf(task, shown, sessions, selected) {
  const several = shown.length > 1;
  let items = shown.flatMap(identity => {
    const session = sessions[identity.id];
    return session?.loaded && !unsupported(session) ? sessionFeed(session, identity, selected?.id === identity.id) : [];
  });
  // Two agents page on their own. Nothing older than the shortest loaded
  // record is shown, or the other agent would seem to have been silent.
  const from = Math.max(0, ...shown.map(({ id }) => sessions[id]?.hasOlder ? timeOf(sessions[id].history[0]?.timestamp) ?? 0 : 0));
  if (several && from) items = items.filter(item => item.order >= from);
  for (const note of task.notes || []) {
    const order = timeOf(note.at) ?? 0;
    if (order >= from) items.push({ kind: "note", key: `note:${note.id}`, note, order });
  }
  for (const given of task.answers || []) {
    const order = timeOf(given.at) ?? 0;
    if (order >= from) items.push({ kind: "answer", key: `answer:${given.id}`, given, order });
  }
  items = items.map((item, index) => [item, index]).sort((left, right) => left[0].order - right[0].order || left[1] - right[1]).map(([item]) => item);
  return items;
}

// What stands at the end of a task's conversation now. It says nothing about an
// agent of before, so it is left out while one of those is read.
const NOTHING_NOW = Object.freeze({ notes: [], answers: [], failure: null, waits: [], place: null, stuck: null, githubStop: null, question: null, checks: null, answered: null,
  finishedAt: "", result: null, decided: null });

function taskConversationView(state) {
  const { task: now } = state;
  if (!now) return null;
  const past = pastOf(state), task = past ? { ...now, ...NOTHING_NOW, sessions: [past], earlier: [] } : now;
  const working = now.sessions.filter(session => session.running);
  const chosen = now.sessions.find(session => session.id === state.selected) ?? now.sessions[0] ?? null, selected = past ?? chosen;
  // Once nobody works, the task stands as the last one left it.
  const current = working.length ? chosen : now.sessions[0] ?? null;
  const own = selected && (state.sessions[selected.id] ?? EMPTY_SESSION);
  const shown = shownSessions(state), several = shown.length > 1;
  const running = Boolean(own?.record ? own.record.running : selected?.running);
  // What a person writes to an agent that ended has its box in the conversation,
  // also when there is no conversation to read.
  const written = !running && Boolean(state.writing || own?.draft || own?.files.length || own?.sending || followUpOf(state).draft);
  const readable = !task.sessions.length || written || task.sessions.some(({ id }) => !unsupported(state.sessions[id]));
  // The conversation opens first, unless there is none to read.
  const tab = !selected ? "conversation" : !readable ? "terminal" : state.tab ?? "conversation";
  const names = new Map(shown.map(session => [session.id, session]));
  const items = [];
  let previous = null;
  for (const item of feedOf(task, shown, state.sessions, selected)) {
    const agent = item.sessionId ? names.get(item.sessionId) : null;
    const speaker = `${item.kind}:${item.sessionId ?? ""}`;
    const session = item.sessionId ? state.sessions[item.sessionId] : null;
    items.push({ ...item, agent, continued: ["agent", "person"].includes(item.kind) && previous === speaker,
      ...(item.kind === "work" ? { details: session.opened[item.row.id] ?? null,
        // An agent that is not running has nothing in progress.
        live: item.row.open && session.record?.running === true } : {}) });
    previous = speaker;
  }
  for (const { id } of task.sessions) for (const text of state.sessions[id]?.sent || []) {
    items.push({ kind: "sent", key: `sent:${text.id}`, sessionId: id, agent: names.get(id), text: text.text, attached: writtenOf(text) });
  }
  // From what a person sent until the agent says or does something
  // (pm-conversation-home FR-020). One that stopped answers nothing any more.
  const typing = task.sessions.filter(session => {
    const last = items.findLast(item => item.sessionId === session.id);
    return last?.kind === "sent" ? session.running : last?.kind === "person" && ["starting", "running"].includes(session.state);
  }).map(({ id, name }) => ({ id, name }));
  const reads = shown.map(({ id }) => state.sessions[id] ?? EMPTY_SESSION);
  const unread = read => !read.loaded && !read.error;
  const continuation = own?.record?.continuation;
  // An agent still at work takes the text itself.
  const asking = task.sessions.map(session => state.sessions[session.id] && askingView(state.sessions[session.id], session, several)).filter(Boolean);
  const question = asking.find(({ sessionId }) => sessionId === selected?.id);
  const followUp = task.finished && !running && !now.sessions.some(session => session.running) ? followUpOf(state) : null;
  const refused = !running && own?.loaded && continuation && !continuation.available;
  return {
    key: task.key, number: task.number ?? null, title: task.title, tab, several,
    tabs: readable && selected ? ["conversation", "terminal"] : [],
    // An agent without a window says why it did not go on in its record.
    sessions: task.sessions, current, working: working.length > 1 ? working : [], history: now.past ?? [], past, selected: selected && !selected.reason && !running ? { ...selected, reason: notResumed(own?.record?.not_resumed) || "" } : selected,
    unreadable: Boolean(selected && unsupported(own)),
    writing: state.writing, items, typing, notes: now.notes || [],
    loading: reads.slice(0, task.sessions.length).some(unread), theme: task.theme ?? null, tokens: task.tokens ?? null, stop: task.stop ?? null, site: task.site ?? null, status: task.status ?? null, finishedAt: task.finishedAt || "", result: task.result ?? null, decided: task.decided ?? null, answered: task.answered ?? null,
    errors: [...new Set(reads.map(read => read.error).filter(Boolean))],
    details: [...new Set([...reads.filter(read => read.loaded && !["ready", "unsupported"].includes(read.conversation?.availability))
      .map(read => read.conversation?.detail).filter(Boolean), ...(written && unsupported(own) ? [`gwt cannot read ${selected.tool}'s conversation yet.`] : [])])],
    hasOlder: reads.some(read => read.hasOlder) || shown.length < task.sessions.length + (task.earlier?.length ?? 0),
    loadingOlder: reads.some(read => read.loadingOlder) || reads.slice(task.sessions.length).some(unread),
    failure: task.failure ? { ...task.failure, retrying: state.retrying, error: state.retryError } : null,
    waits: task.waits ?? [], together: task.together ?? [], githubStop: task.githubStop ?? null, place: task.place ?? null, stuck: task.question ? null : task.stuck ?? null, question: task.question ?? null, checks: task.checks ?? null,
    output: running ? { state: "live" } : own?.output ?? { state: "loading" },
    asking,
    followUp: followUp && { draft: followUp.draft, busy: followUp.asked !== null, error: followUp.error, made: followUp.made },
    // Only who is there now takes a text (FR-025).
    composer: !selected || followUp || !now.sessions.includes(selected) ? null : {
      sessionId: selected.id, name: selected.name, draft: own.draft, sending: own.sending !== null, error: own.sendError,
      // What is written while it asks one thing is the answer to that.
      answers: Boolean(question?.onePress),
      blocked: question && !question.onePress ? "question" : refused ? continuation.unavailable : own.loaded || selected.running ? null : own.error ? "unread" : "loading",
      // Without its earlier conversation the agent starts from the record.
      fresh: !running && Boolean(continuation?.available) && !continuation.keeps_conversation,
      resumes: !running, files: own.files,
      ready: !refused && !(question && (!question.onePress || question.busy || own.files.length)) && (own.loaded || selected.running) && own.sending === null && Boolean(own.draft.trim() || own.files.length) && own.files.every(file => file.state === "ready"),
    },
  };
}

export function createTaskConversation({ send, onRetry = () => "unavailable", onStop = () => {}, onPutBack = () => {}, onAnswer = () => {}, onTakeBack = () => {}, onFollowUp = () => {}, upload = async () => { throw new Error("no upload"); }, makeId = () => createLaunchOperationId("message"), requestsAfter = 0, scheduleFrame } = {}) {
  const state = createUiStateStore(EMPTY, { scheduleFrame });
  const store = createUiStateStore(null, { scheduleFrame });
  // Requests this screen is still waiting for. A reply nobody waits for, such
  // as one for the task shown before, changes nothing.
  const waiting = new Map();
  let sequence = requestsAfter;

  const sessionOf = id => state.read().sessions[id] ?? EMPTY_SESSION;
  const change = (id, update) => state.update(current => withSession(current, id, update(current.sessions[id] ?? EMPTY_SESSION)));
  const ask = (message, expected) => {
    const id = ++sequence;
    if (send({ ...message, request_id: id }) === "unavailable") return false;
    waiting.set(id, expected);
    return true;
  };

  const files = createComposerFiles({ upload, read: id => sessionOf(id).files,
    write(id, update) { if (state.read().sessions[id]) change(id, session => ({ ...session, files: update(session.files) })); } });

  // The words go into the terminal of a running agent, and start an ended one.
  function deliver(sessionId) {
    const { sending, record } = sessionOf(sessionId), identity = state.read().task?.sessions.find(({ id }) => id === sessionId);
    let asked;
    // Without a record, only a running agent could be written to.
    if (record ? record.running : identity?.running ?? true) asked = ask({ kind: "pane_send_input", session_id: sessionId, text: `${sending.text}\r` }, { kind: "pane_send_result", sessionId });
    else {
      asked = send({ kind: "continue_session", operation_id: sending.id, session_id: sessionId, text: sending.text }) !== "unavailable";
      if (asked) waiting.set(sending.id, { kind: "session_continue_result", sessionId });
    }
    if (!asked) change(sessionId, session => withSent(session, false, LOST));
  }

  // `words` are the person's own, in place of the choices.
  function answerQuestion(sessionId, words = null) {
    const { task } = state.read(), session = sessionOf(sessionId), asking = askingOf(session, task?.sessions.find(({ id }) => id === sessionId));
    if (!asking) return;
    const chosen = chosenOf(session, asking), picks = words === null ? chosen.picks : [{ options: [], words }];
    if (chosen.busy || !picks.every(isAnswered)) return;
    const asked = ask({ kind: "answer_agent_question", session_id: sessionId, asking: asking.id, answers: asking.questions.map(({ question, multiple, options }, at) => ({
      question, multiple, options: options.map(({ label }) => label), chosen: picks[at].words === null ? picks[at].options : [], ...(picks[at].words === null ? {} : { words: picks[at].words.trim() }) })) },
      { kind: "pane_send_result", sessionId, answer: asking.id });
    change(sessionId, own => ({ ...own, sendError: "", chosen: { ...chosen, picks, own: words?.trim(), busy: asked, error: asked ? "" : LOST } }));
  }
  function choose(sessionId, at, update) {
    const { task } = state.read(), asking = askingOf(sessionOf(sessionId), task?.sessions.find(({ id }) => id === sessionId));
    if (!asking) return;
    change(sessionId, session => {
      const chosen = chosenOf(session, asking);
      return chosen.busy ? session : { ...session, chosen: { ...chosen, error: "", picks: chosen.picks.map((pick, index) => index === at ? update(pick, asking.questions[at]) : pick) } };
    });
    if (isOnePress(asking)) answerQuestion(sessionId);
  }

  function readHistory(sessionId, output) {
    const asked = ask({ kind: "load_session_history", session_id: sessionId, ...(output ? { include_output: true } : {}) }, { kind: "session_history", sessionId, output });
    change(sessionId, session => ({ ...session, stale: false, loading: asked, error: asked || session.loaded ? session.error : NOT_READ,
      ...(output ? { output: asked ? { state: "loading" } : { state: "error", message: NOT_READ } } : {}) }));
  }
  function readWork(sessionId, workId, older) {
    const details = sessionOf(sessionId).opened[workId];
    const asked = ask({ kind: "load_session_work", session_id: sessionId, work_id: workId, ...(older ? { before: details.steps[0].id } : {}) },
      { kind: "session_work", sessionId, workId });
    change(sessionId, session => ({ ...session, opened: { ...session.opened,
      [workId]: { ...details, stale: older && details.stale, loading: asked, asked: older ? "older" : "newest", error: asked ? "" : NOT_READ } } }));
  }
  // What the state still lacks is asked for here, one read at a time each. A
  // change that arrives during a read is read once more after it.
  function followUp(current) {
    const { tab, sessions } = current, selected = pastOf(current)?.id ?? current.selected;
    // Its files have their places, so the message goes now, once, also when
    // the person looks at another task meanwhile.
    const placed = Object.keys(sessions).find(id => sessions[id].sending?.placed);
    if (placed) {
      change(placed, own => ({ ...own, sending: { ...own.sending, placed: false } }));
      deliver(placed);
      return;
    }
    for (const identity of keptSessions(current)) {
      const session = sessions[identity.id] ?? EMPTY_SESSION;
      // The last output is large, so it is read when its terminal is looked at.
      const looked = (tab === "terminal" || unsupported(session)) && selected === identity.id;
      const output = looked && !session.output && !(session.record?.running ?? identity.running);
      if ((session.stale || output) && !session.loading) readHistory(identity.id, output);
      for (const [workId, details] of Object.entries(session.opened)) if (details.stale && !details.loading) readWork(identity.id, workId, false);
    }
  }
  function present(current) {
    store.update(previous => {
      const view = taskConversationView(current);
      if (!view || previous?.key !== view.key) return view;
      const items = new Map(previous.items.map(item => [item.key, item]));
      return { ...view, items: view.items.map(item => {
        const before = items.get(item.key);
        return before && Object.keys(item).every(name => Object.is(item[name], before[name])) ? before : item;
      }) };
    });
  }
  const unsubscribe = [state.subscribe(current => current, present), state.subscribe(current => current, followUp),
    state.subscribe(current => current.added, number => { if (number) onFollowUp(number); }),
    state.subscribe(current => current.sessions, sessions => files.sweep(Object.values(sessions).flatMap(session => session.files)))];

  function show(task) {
    const previous = state.read().task;
    const same = Boolean(task) && previous?.key === task.key;
    // What was sent still gets its answer; what was read is read again.
    if (!same) for (const [id, { kind }] of waiting) if (kind === "session_history" || kind === "session_work") waiting.delete(id);
    state.update(current => {
      const base = same ? current : leaveTask(current);
      if (!task) return base;
      const shown = new Map(joinedSessions(base).map(session => [session.id, session])), known = new Map(keptSessions(base).map(session => [session.id, session]));
      // Who left keeps the place in the conversation when another agent starts.
      const reached = (task.earlier || []).map(({ id }) => id).filter(id => shown.has(id));
      const past = pastOf({ task, past: base.past })?.id ?? null;
      // One of the past that works again is the one to write to.
      const selected = task.sessions.some(({ id, running }) => running && id === base.past) ? base.past : base.selected;
      // Once its agent ended, a selection is over, unless a person picked that
      // one afterwards or has something written for it.
      const own = base.sessions[selected], stays = task.sessions.some(({ id, running }) => id === selected
        && (running || (base.picked && !shown.get(id)?.running) || own?.draft || own?.files.length || own?.sending));
      const sessions = Object.fromEntries(keptSessions({ task, reached, past }).map(session => {
        const own = base.sessions[session.id] ?? EMPTY_SESSION, before = known.get(session.id);
        return [session.id, before && (before.running !== session.running || before.state !== session.state) ? { ...own, stale: true } : own];
      }));
      // A retry is over when the reason to retry changed.
      const retried = JSON.stringify(base.task?.failure ?? null) !== JSON.stringify(task.failure ?? null);
      return { ...base, sessions: { ...writtenFor(base.sessions), ...sessions }, reached, past, task: { ...task, sessions: task.sessions.map(session => kept(shown.get(session.id), session)),
        notes: (task.notes || []).map((note, index) => kept(base.task?.notes[index], note)) },
        selected: stays ? selected : task.sessions[0]?.id ?? null, picked: stays && base.picked,
        retrying: base.retrying && !retried, retryError: retried ? "" : base.retryError };
    });
  }

  // Read again what is on screen: after a reconnect, or when an agent changed.
  function refresh(sessionId) {
    state.update(current => ({ ...current, sessions: Object.fromEntries(Object.entries(current.sessions)
      .map(([id, session]) => [id, !sessionId || id === sessionId ? { ...session, stale: true } : session])) }));
  }

  function look(change) {
    state.update(current => {
      const next = { ...current, ...change }, id = pastOf(next)?.id ?? next.selected, session = next.sessions[id];
      return session?.output?.state === "error" ? withSession(next, id, { ...session, output: null }) : next;
    });
  }
  const actions = {
    openTab(tab) { look({ tab }); },
    select(id, tab) { look({ selected: id, picked: true, past: null, ...(tab ? { tab } : {}) }); },
    showTerminal(sessionId) { look({ selected: sessionId, picked: true, past: null, tab: "terminal" }); },
    // One of the work history, or null to go back to the task as it is now.
    readPast(id) { look({ past: id, tab: null }); },
    // A text that was begun elsewhere goes on in the box, after what stands there.
    continueDraft(text) {
      const { followUp, composer } = store.read() ?? {}, joined = before => [before, text].filter(Boolean).join(before && !/\s$/.test(before) ? "\n" : "");
      state.update(current => ({ ...current, ...(followUp ? withFollowUp(current, current.task.key, { draft: joined(followUpOf(current).draft), error: "" }) : {}), writing: current.writing + 1 }));
      if (composer) change(composer.sessionId, session => ({ ...session, draft: joined(session.draft), sendError: "" }));
    },
    // What an agent decided goes into the box, for the person to say what
    // it should be instead (FR-086).
    changeDecision(decision) {
      const about = said(decision);
      actions.continueDraft(`Change this: ${about.length > 300 ? `${about.slice(0, 299).trimEnd()}…` : about}\nInstead: `);
    },
    edit(text) { const id = store.read()?.composer?.sessionId; if (id) change(id, session => ({ ...session, draft: text, sendError: "" })); },
    addFiles(chosen) {
      const id = store.read()?.composer?.sessionId;
      if (!id || sessionOf(id).sending || !chosen.length) return;
      const refused = files.choose(id, chosen);
      change(id, session => ({ ...session, sendError: refused }));
    },
    retryFile(fileId) { const id = store.read()?.composer?.sessionId; if (id) files.retry(id, fileId); },
    removeFile(fileId) {
      const id = store.read()?.composer?.sessionId;
      if (!id) return;
      files.drop(id, fileId);
      change(id, session => ({ ...session, sendError: "" }));
    },
    chooseOption(sessionId, at, option) {
      choose(sessionId, at, ({ options }, { multiple }) => ({ words: null,
        options: !multiple ? [option] : options.includes(option) ? options.filter(index => index !== option) : [...options, option].sort((left, right) => left - right) }));
    },
    // Null goes back to the choices.
    writeAnswer(sessionId, at, words) { choose(sessionId, at, pick => ({ ...pick, words })); },
    sendAnswers(sessionId) { answerQuestion(sessionId); },
    submit() {
      const { composer } = store.read() ?? {};
      if (!composer?.ready) return;
      if (composer.answers) { answerQuestion(composer.sessionId, composer.draft); return; }
      const { sessionId, draft } = composer, session = sessionOf(sessionId), prompt = stagedFor(session);
      const placed = !session.files.length || prompt !== null;
      change(sessionId, session => ({ ...session, sendError: "", sending: { id: makeId(), draft, text: prompt === null ? draft : withPlaces(draft, prompt) } }));
      if (placed) { deliver(sessionId); return; }
      // The files go first: the message names the place each of them has.
      const asked = ask({ kind: "stage_session_files", session_id: sessionId, files: session.files.map(({ uploaded }) => ({ ...uploaded, source: "uploaded" })) },
        { kind: "session_files", sessionId });
      if (!asked) change(sessionId, session => withSent(session, false, LOST));
    },
    editFollowUp(draft) { state.update(current => current.task ? withFollowUp(current, current.task.key, { draft, error: "" }) : current); },
    addFollowUp() {
      const { task } = state.read(), followUp = followUpOf(state.read()), text = followUp.draft.trim();
      if (!text || followUp.asked !== null || !store.read()?.followUp) return;
      const asked = ask({ kind: "add_follow_up_task", issue_number: task.number, text }, { kind: "follow_up_task_result", key: task.key });
      state.update(current => withFollowUp(current, task.key, { asked: asked ? sequence : null, error: asked ? "" : LOST }));
    },
    loadOlder() {
      const { task, reached, sessions } = state.read(), shown = shownSessions(state.read()), past = pastOf(state.read());
      let any = false;
      for (const { id } of shown) {
        const session = sessions[id];
        if (!session?.hasOlder || session.loadingOlder || !session.history.length) continue;
        const asked = ask({ kind: "load_session_history", session_id: id, before: session.history[0].id }, { kind: "session_history", sessionId: id, older: true });
        if (asked) change(id, current => ({ ...current, loadingOlder: true }));
        any ||= asked;
      }
      // Nothing older is left of these, so the one who worked before follows.
      const next = task?.earlier?.find(({ id }) => !reached.includes(id));
      if (!past && next && !shown.some(({ id }) => sessions[id]?.hasOlder)) {
        state.update(current => ({ ...current, reached: [...reached, next.id] }));
        any = true;
      }
      return any;
    },
    toggleWork(sessionId, workId) {
      change(sessionId, session => {
        const { [workId]: shown, ...opened } = session.opened;
        return { ...session, opened: shown ? opened : { ...opened, [workId]: { stale: true, loading: false, steps: [], hasOlder: false, error: "" } } };
      });
    },
    loadOlderSteps(sessionId, workId) {
      const details = sessionOf(sessionId).opened[workId];
      if (details?.steps.length && !details.loading) readWork(sessionId, workId, true);
    },
    // A task is stopped as a whole; an agent without an issue, by its window.
    stop(options) {
      const { task, selected } = state.read(), session = task?.sessions.find(({ id }) => id === selected);
      if (task?.number || session?.windowId) onStop(task, session, options);
    },
    putBack() { const { task } = state.read(); if (task?.stop?.state === "stopped") onPutBack(task); },
    takeBack() { const { task } = state.read(); if (task?.answered) onTakeBack(task.answered); },
    retry() {
      const { task, retrying } = state.read();
      if (!task?.failure || retrying) return;
      const sent = onRetry(task) !== "unavailable";
      state.update(current => ({ ...current, retrying: sent, retryError: sent ? "" : "Not connected to gwt. Try again when the connection is back." }));
    },
    // An option goes with its number, as the queue keeps it.
    answer(_id, index) { const { question } = state.read().task ?? {}; if (question) onAnswer(question, `${index + 1}. ${question.options[index].value}`); },
    answerText(_id, text) { const { question } = state.read().task ?? {}; if (question && text.trim()) onAnswer(question, text.trim()); },
    defer() { const { question } = state.read().task ?? {}; if (question) onAnswer(question, null); },
  };

  // A reply that was under way when the connection went never comes.
  function lost() {
    waiting.clear();
    state.update(current => ({ ...current, followUps: Object.fromEntries(Object.entries(current.followUps).map(([key, own]) => [key, own.asked === null ? own : { ...own, asked: null, error: FOLLOW_UP_LOST }])),
      sessions: Object.fromEntries(Object.entries(current.sessions).map(([id, session]) => [id, {
      ...withSent(session, false, "The connection was lost while this was sent. Look whether it arrived before you send it again."), loading: false, loadingOlder: false,
      chosen: session.chosen?.busy ? { ...session.chosen, busy: false, error: "The connection was lost while this was sent." } : session.chosen,
      opened: Object.fromEntries(Object.entries(session.opened).map(([work, details]) => [work, { ...details, loading: false, stale: details.stale || details.loading }])),
    }])) }));
  }

  // A receive only commits state; what follows from it is asked for above.
  function receive(event) {
    const continued = event?.kind === "continue_work_outcome";
    const id = continued || event?.kind === "session_continue_result" ? event.operation_id : event?.request_id;
    const expected = waiting.get(id);
    if (!expected || expected.kind !== (continued ? "session_continue_result" : event.kind)) return false;
    // How this one ended comes with the work's own outcome.
    if (event.outcome === "continuing") return true;
    waiting.delete(id);
    if (event.kind === "follow_up_task_result") {
      state.update(current => withFollowUpReply(current, expected.key, event));
      return true;
    }
    state.update(current => {
      const session = current.sessions[expected.sessionId], started = CONTINUED.includes(event.outcome);
      if (!session) return current;
      // One of the past that goes on does so as an agent of its own, so the
      // reader is back in the task, where that agent comes.
      const back = started && current.past === expected.sessionId;
      return withSession(back ? { ...current, past: null, picked: true, selected: current.task.sessions.some(({ id }) => id === current.past) ? current.past : current.selected } : current, expected.sessionId,
        event.kind === "session_history" ? withHistoryReply(session, event, expected)
          : event.kind === "session_work" ? withWorkReply(session, expected.workId, event)
          : event.kind === "session_files" ? withFilesReply(session, event)
          : expected.answer ? withAnswerReply(session, event, expected)
            : withSent(session, event.kind === "pane_send_result" ? Boolean(event.ok)
              : started, event.error ?? event.message));
    });
    return true;
  }

  return { store, actions, show, receive, refresh, lost, dispose() { for (const stop of unsubscribe) stop(); waiting.clear(); state.dispose(); store.dispose(); } };
}
