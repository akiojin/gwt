import { uploadAttachmentFile } from "./attachment-upload.js";
import { createComposerFiles } from "./composer-files.js";
import { projectDisplayName } from "./project-page-metadata.js";
import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";
import { needsYouView, optionOf } from "./needs-you.js";
import { decisionItemFromQueue, decisionMessageLines } from "./pm-chat.js";
import { HUB_DECISIONS_URL_PATH, projectPmMessageUrlPath, projectSessionUrlPath, projectUrlPath } from "./frontend-route.js";
import { agentAvatar } from "./agent-avatar.js";
import { formatClockTime } from "./time-format.js";
import { RECENT_MS, isPast } from "./recent.js";
import { overallNotice, pmState } from "./pm-notices.js";
import { Outbox, isHeldBack, isUnsure, reasonOf } from "./outbox.js";
import { BOX_IS_TAKEN, hasQuote, putBack, readReplies, withQuote } from "./pm-reply.js";

// Home is the conversation with the Project Manager (Issue #7639, SPEC #7007
// T-021). Rendered by the React surface `HomeConversation`
// (crates/gwt/web-react); this host owns the conversation state.
//
// A PM runs per project, so Home gathers the decisions waiting in every open
// project into one timeline. Home shows no project work status and no project
// counts (design item 5): only what the PM says and what you answer.
//
// The decisions are each project's gwtd decision queue (Issue #7742). An
// answer and "decide later" are queue operations of the project the decision
// belongs to (`sendDecision`); gwtd delivers the answer to the sessions that
// wait for it, so no PM has to be running. A new message goes to the PM of
// the chosen project through the outbox, which keeps it until gwt's own list of
// what was said holds it (FR-072); one to the overall PM goes by `sendToOverall`. The waiting count is the sum of the
// queues' own counts, the same number the header and the Decide screen show.
//
// With the overall PM on, the reply also carries `all` and Home is the one chat
// with the overall PM (SPEC pm-conversation-home FR-023). Without it, Home
// stays the one conversation described above. The projects and the tasks are in
// the navigation on the left, and a project's own PM is on its page.
//
// A question is settled here once the queue confirmed its answer; it stays where
// it was asked, with the answer (FR-059). Nothing about it is stored: after a
// reload a project's own page draws the answers its queue has.

// Every string Home shows that depends on its state.
const COPY = {
  pmName: "Project Manager",
  pmRole: "Your PM",
  waiting: count => count === 1 ? "1 decision needs you" : `${count} decisions need you`,
  noneWaiting: "No decision needs you",
  toCheck: count => `${count} merged task${count === 1 ? "" : "s"} to check`,
  asking: count => `${count} agent${count === 1 ? "" : "s"} waiting in ${count === 1 ? "its" : "their"} terminal`,
  loading: "Checking what needs you…",
  greeting: {
    noProjects: "Hello. There are no projects yet. Open your first project and I will tell you here when something needs you.",
    noneOpen: "No project is open right now. Open one from Projects and I will tell you here when something needs you.",
    waiting: count => `${count === 1 ? "One decision needs" : `${count} decisions need`} you. `
      + "Answer with the buttons in each message, or reply from the box below. "
      + "Project details stay on each project's page.",
    clear: "Nothing needs a decision right now. Send me a message from the box below whenever you want something done.",
  },
  sending: "Sending…",
  answerTakesNoFiles: "An answer to a question carries no files. Stop replying first, then add them to a message.",
  deferring: "Moving to the end of the queue…",
  deferred: "Kept waiting. Nothing was decided.",
  notSent: why => `Not sent.${why ? ` ${why}` : ""}`,
  unsure: "Not confirmed. If the PM does not answer, send it again.",
  unknown: "Not confirmed.",
  lost: "The PM ended before it read this.",
  refusedOf: error => /^No Project Manager is running for this project\./.test(error) ? COPY.noManagerWhy : isHeldBack(error) ? reasonOf(error) : COPY.refusedWhy,
  notConfirmed: "Delivery was not confirmed. The request may have reached the project. Check the project before trying again.",
  disconnected: "gwt cannot be reached right now, so this was not sent. It connects again by itself. Then try again.",
  offlineWhy: "gwt cannot be reached right now. It connects again by itself.",
  refusedWhy: "The Project Manager did not accept it.",
  noManagerWhy: "No Project Manager is running for this project.",
  refused: "Not sent: The Project Manager did not accept the message. Open the project and check the conversation before trying again.",
  noManager: "Not sent: No Project Manager is running for this project. Open the project, then try again.",
  closed: "This decision is no longer open. Your answer was not recorded. Check the outcome in the project.",
  replyClosed: "This question is no longer open. To send what you wrote as a message instead, close the reply.",
  replyUnknown: "This question cannot be checked right now. What you wrote is kept.",
  answerRefused: "The project rejected the answer. The decision may still be waiting. Check it in the project before trying again.",
  reopening: "Putting the question back…",
  reopenRefused: "The question was not put back. Check it in the project before trying again.",
  deferRefused: "The decision was not deferred. The queue order may be out of date. Check the decision in the project.",
  soughtLooking: "Looking for that message in the conversation…",
  soughtMissing: "That message can no longer be opened. Its conversation is gone, or its tool keeps no copy that gwt can read.",
  soughtNotHere: "That message is not in the present conversation with this PM. It was probably written in an earlier one.",
  soughtEarlier: "This part is from an earlier conversation with the PM",
  soughtEarlierWhy: "What was said after it, up to the present conversation, is not shown.",
  newConversation: project => `The PM${project ? ` of ${project}` : ""} started a new conversation`,
  present: { working: "Working on", waiting: "Waiting for", stale: age => `No update for ${age}` },
  loadFailed: project => `Decisions for ${project} could not be read. This list may be incomplete. Open the project to check for waiting decisions.`,
};

const OVERALL_COPY = {
  newConversation: "The overall Project Manager started a new conversation",
  allRole: "Overall Project Manager",
  channelRole: "Project Manager",
  channelPm: project => `${project} PM`,
  greeting: {
    waiting: count => `${count === 1 ? "One decision needs" : `${count} decisions need`} you in this chat. `
      + "Answer with the buttons, or send me instructions for any project.",
    clear: "Send me instructions for any project from the box below. I pass them on and report the results here.",
  },
  recorded: "Received. The overall Project Manager reads it next.",
  // A PM that began on it is told to stop and to say what it did (the overall
  // PM's record does not say who that was once a message is cancelled).
  cancelled: passed => passed ? "Cancelled. A PM that already had it is told to stop what it started only for this, and to say what is already done."
    : "Cancelled. It was not passed on.",
  closed: "This decision is no longer open.",
  states: {
    starting: "The overall Project Manager is starting. Messages wait until it is ready.",
    stopped: "The overall Project Manager is not running. Messages wait until it starts.",
  },
  delivery: { queued: "Waiting", delivered: "Passed on", unavailable: "Not passed on yet" },
  // Why a message still waits where it was passed to.
  held: {
    closed: "The project is closed. It is passed on once the project is open.",
    limit: until => `Its PM is at the usage limit. It reads this when the limit resets${until ? ` (${until})` : ""}.`,
    stopped: "Its PM is not running. It reads this once it runs.",
    busy: "Its PM finishes what it is on, then reads this.",
    accessEnded: "Not sent. You ended the access of the phone it came from.",
  },
  passedOn: "passed on your message",
  unreadable: "The conversation with the overall Project Manager could not be read. It may be incomplete. Reload Home to try again.",
  notMoved: "The change was not made. Check the message, then try again.",
};
// The composer target of the overall PM; a project key is always 16 hex digits.
const OVERALL_PM = "all";

const SEND_TIMEOUT_MS = 15_000;
const REFRESH_MS = 5_000;

const PICTURE = /\.(?:png|jpe?g|webp|gif)$/i;

// What a person wrote and the files that came with it. gwt hands a PM the files
// as a last line of paths (FR-027). Those of `projectKey` can still be shown.
function splitAttachments(text, projectKey) {
  const body = String(text ?? "");
  const [line, written, listed] = /(?:^|\n\n)(?:File: (".*")|Files: (\[".*"\]))\s*$/.exec(body) ?? [];
  if (!line) return { text: body };
  try {
    const attachments = JSON.parse(written ? `[${written}]` : listed)
      .map((path, id) => {
        const [, upload, name] = /(?:^|[\\/])\.gwt[\\/]drop-files[\\/]([0-9a-f]{32}|\d+-\d+)-([^\\/]+)$/.exec(path) ?? [];
        const isPicture = projectKey && upload?.length === 32 && PICTURE.test(name);
        return { id, name, ...(isPicture && { preview: `/pm-pictures/${projectKey}/${encodeURIComponent(`${upload}-${name}`)}` }) };
      });
    return attachments.every(({ name }) => name) ? { text: body.slice(0, -line.length), attachments } : { text: body };
  } catch {
    return { text: body };
  }
}

const topicId = (projectKey, decisionId) => `${projectKey}:${decisionId}`;
const isoTime = ms => new Date(ms).toISOString();

const SHOWN_ANSWERS = 20;
const NEWEST_ANSWERS = Object.freeze({ words: "", limit: SHOWN_ANSWERS });
const isNewest = ({ words, limit }) => !words && limit === SHOWN_ANSWERS;
const FIND_DELAY_MS = 250;

const EMPTY_STATE = Object.freeze({
  pm: null,
  catalogLoaded: false, hasProjects: false, loaded: false, appliedRequest: 0, projects: [],
  // `sent` are the messages to the overall PM that its chat does not hold yet;
  // `outbox` those to the PMs of the projects.
  settled: [], sent: [], outbox: [], sentTimes: {}, sentCount: 0,
  // What gwt answered to messages, newest last, and the answer that last said
  // what it has of them: the outbox hears of both.
  outcomes: [], heardIn: null,
  // The decision being answered, or the message being replied to, with what
  // the composer needs of it (`question` or `message`).
  pending: null, failure: null, replyTo: null,
  // The overall PM's chat, once it answers.
  all: null,
  // The queue of the overall PM's own questions. It is no project: nothing is
  // sent to it, and it has no page.
  own: null,
  // The PM was asked to start from this chat, or why that was refused.
  pmStart: null,
  overallStart: null,
  // The connection was lost. Before the first one, the chat only loads.
  offline: false,
  // The files of the message being written, and why the last one was refused.
  files: [], filesError: "",
  // Which earlier answers a project's page shows. The queue finds them.
  answers: NEWEST_ANSWERS,
  // The message this page was opened on, while it is not among those read:
  // "looking", "missing", or "earlier" with the messages around it, when it is
  // in a conversation that the PM no longer goes on with.
  sought: null,
});

const sameOverallHold = (before, now) => JSON.stringify(before?.pm_hold ?? null) === JSON.stringify(now?.pm_hold ?? null);
// Merged tasks to check and agents that ask in their terminal wait for the
// person beside the decisions (decision-queue FR-019).
const besides = projects => projects.reduce((sum, project) => sum + (project.checks?.length ?? 0) + (project.asking?.length ?? 0), 0);

const sameHold = (before, now) => JSON.stringify(before?.pmHold ?? null) === JSON.stringify(now.pmHold);

// Every queue whose decisions wait here: those of the open projects, and the
// overall PM's own (decision-queue FR-026).
const queuesOf = ({ projects, own }) => (own ? [...projects, own] : projects);

// What a decisions snapshot changes. It keeps each queue as delivered; the
// view below reads them.
function withDecisions(state, event, olderPage = false) {
  if (!Number.isSafeInteger(event.request_id) || event.request_id <= state.appliedRequest) return state;
  const priorProjects = new Map(state.projects.map(project => [project.key, project]));
  const queueOf = (project, index) => {
    const name = projectDisplayName(project, "");
    return {
      key: project.project_key, title: name || `Untitled project ${index + 1}`, mentionable: Boolean(name),
      pmAvailable: Boolean(project.pm_available), pmLimit: project.pm_limit ?? null, pmHold: project.pm_hold ?? null, pmPresent: project.pm_present ?? null,
      windowId: project.pm_window_id ?? null, pmWorking: Boolean(project.pm_working), said: project.sent || [], run: project.run, names: project.names || {}, held: project.held || [], newConversations: project.new_conversations || [], pmInterrupted: Boolean(project.pm_interrupted), error: project.error || null,
      decisions: project.decisions || [], checks: project.checks || [], asking: project.asking || [], waitingCount: project.waiting_count,
      answered: project.answered || [], answeredCount: project.answered_count ?? project.answered?.length ?? 0, unrecorded: project.unrecorded_count ?? 0, withdrawn: project.withdrawn || [],
      conversation: project.conversation,
      ...conversationHistory(priorProjects.get(project.project_key), project.conversation),
    };
  };
  const projects = (event.projects || []).map(queueOf);
  // A rejected worker reply has queues with errors but no fresh PM view.
  const pm = event.pm === undefined ? state.pm : event.pm;
  // The same rejected reply says nothing about the overall PM either.
  const all = event.all === undefined && event.pm === undefined ? state.all : withOverallMessages(state.all, event.all, olderPage);
  const own = all === state.all ? state.own : event.all?.own ? queueOf(event.all.own, 0) : null;
  return withProjects({
    ...state, pm, all, own, loaded: true, appliedRequest: event.request_id,
    pmStart: projects.every(project => sameHold(priorProjects.get(project.key), project)) ? state.pmStart : null,
    overallStart: sameOverallHold(state.all, all) ? state.overallStart : null,
  }, projects);
}

// The overall PM's chat keeps the pages the user loaded in front of the latest
// one. A chat that only grew is cut back to the latest page at the limit.
function withOverallMessages(previous, all, olderPage) {
  if (!all) return null;
  const messages = all.messages || [];
  if (!previous) return { ...all, messages, paged: false };
  if (olderPage) {
    const known = new Set(previous.messages.map(message => message.id));
    return { ...previous, before: all.before ?? null, paged: true,
      messages: [...messages.filter(message => !known.has(message.id)), ...previous.messages] };
  }
  // A waiting decision comes with the latest page however old it is, so it says
  // nothing about where that page starts.
  const placed = ({ decision }) => !decision || Boolean(decision.decision.answer || decision.decision.withdrawal);
  const latest = new Set(messages.map(message => message.id));
  const page = new Set(messages.filter(placed).map(message => message.id));
  const start = previous.messages.findIndex(message => placed(message) && page.has(message.id));
  const kept = previous.messages.slice(0, Math.max(0, start)).filter(message => !latest.has(message.id));
  if (!kept.length || (!previous.paged && kept.length + messages.length > HOME_HISTORY_LIMIT)) return { ...all, messages, paged: false };
  return { ...all, messages: [...kept, ...messages], before: previous.before, paged: previous.paged };
}

// Issue #5016 AC-15: the most PM messages Home keeps per project as the live
// conversation grows. Older ones are evicted from the front and come back
// through "load older". Pages the user loads explicitly raise that project's
// ceiling (`historyLimit`) so the next eviction does not drop them again; the
// ceiling resets when the conversation source changes.
export const HOME_HISTORY_LIMIT = 1000;

export function conversationHistory(previous, conversation) {
  const latest = conversation?.messages || [];
  const sameSource = previous?.conversation?.conversation_id === conversation?.conversation_id;
  const prior = sameSource ? previous?.history || [] : [];
  const older = conversation?.older_messages || [];
  const latestIds = new Set(latest.map(message => message.id));
  const overlap = prior.findIndex(message => latestIds.has(message.id));
  // Keep loaded pages as the latest page advances. Drop them if the source
  // was replaced or the two latest snapshots no longer overlap.
  const messages = new Map();
  for (const message of [...older, ...prior.slice(0, Math.max(0, overlap)), ...latest]) {
    messages.set(message.id, message);
  }
  const all = [...messages].map(([, message]) => message);
  const priorLimit = (sameSource && previous?.historyLimit) || HOME_HISTORY_LIMIT;
  const historyLimit = older.length ? Math.max(priorLimit, all.length) : priorLimit;
  // The latest page is never evicted, whatever its size.
  const evicted = Math.max(0, Math.min(all.length - historyLimit, all.length - latest.length));
  return {
    history: all.slice(evicted),
    historyLimit,
    hasOlder: evicted > 0
      || (Boolean(conversation?.has_older) && (older.length > 0 || overlap < 0 || previous?.hasOlder)),
  };
}

// One line per project for the project list: who waits, and what was said last.
function projectNotes(projects) {
  const wordsOf = last => {
    const { text, attachments = [] } = splitAttachments(last?.text);
    return readReplies([{ mine: last?.role === "user", text, files: attachments.map(({ name }) => name) }])[0].text;
  };
  return projects.map(project => ({
    key: project.key,
    waiting: project.error || project.waitingCount == null ? null : project.waitingCount + besides([project]),
    said: wordsOf((project.history || []).at(-1)).replace(/\s+/g, " ").trim().slice(0, 200),
    at: (project.history || []).at(-1)?.at ?? null,
  }));
}

function withProjects(state, projects) {
  const queues = queuesOf({ ...state, projects });
  const live = new Map(queues.flatMap(project => project.decisions.map(item => [topicId(project.key, item.id), item.earlier?.length ?? 0])));
  const takenBack = new Set(queues.flatMap(project => project.withdrawn.map(item => topicId(project.key, item.id))));
  // An answer that was taken back, here or on another screen, settles nothing.
  const settled = state.settled.filter(entry => !(live.get(entry.id) > entry.earlier) && !takenBack.has(entry.id));
  const { replyTo } = state;
  // A question that ended keeps the reply: without it, the words meant for the
  // question would go to the PM.
  const stands = !replyTo?.message || replyTo.message.projectKey === OVERALL_PM || projects.some(project => project.key === replyTo.message.projectKey);
  return { ...state, projects, settled, replyTo: stands ? replyTo : null };
}

// What the queue's reply to an answer or a deferral changes. The reply
// carries that project's queue as it stands after the operation.
function withDecisionResult(state, event) {
  const pending = state.pending;
  if (!pending?.decisionId || pending.requestId !== event.request_id) return state;
  const queue = event.decisions;
  const after = project => project?.key !== pending.projectKey ? project
    : { ...project, decisions: queue.items || [], waitingCount: queue.waiting_count,
      // This has the newest answers. A search is read again right after.
      ...(isNewest(state.answers) ? { answered: queue.answered || [], answeredCount: queue.answered_count ?? queue.answered?.length ?? 0 }
        : { answered: project.answered.filter(({ id }) => !(queue.items || []).some(item => item.id === id)) }),
      unrecorded: queue.unrecorded_count ?? 0, withdrawn: queue.withdrawn || [] };
  const next = queue ? withProjects({ ...state, own: after(state.own) }, state.projects.map(after)) : state;
  if (!event.ok) {
    return { ...next, pending: null, failure: { topicId: pending.topicId,
      message: pending.reopen ? event.error || COPY.reopenRefused : pending.defer ? COPY.deferRefused : /no longer open/i.test(event.error) ? COPY.closed : COPY.answerRefused } };
  }
  // A read that was asked for before this may still come with the older queue.
  if (pending.defer || pending.reopen) return { ...next, pending: null, failure: null, appliedRequest: Math.max(next.appliedRequest, event.request_id) };
  return {
    ...next, pending: null, failure: null,
    sentCount: state.sentCount + (pending.fromComposer ? 1 : 0),
    replyTo: next.replyTo?.id === pending.topicId ? null : next.replyTo,
    settled: [...next.settled, {
      id: pending.topicId, projectKey: pending.projectKey, project: pending.project, question: pending.subject, issue: pending.issue,
      createdAt: pending.createdAt, answer: pending.answer, answeredAt: Date.now(), canReopen: pending.canReopen, earlier: pending.earlier,
    }],
  };
}

// What the outcome of the message to the overall PM changes: a refusal says why.
function withSendResult(state, requestId, ok, error, messageId) {
  const pending = state.pending;
  if (!pending || pending.decisionId || pending.requestId !== requestId) return state;
  if (!ok) {
    const message = /^No Project Manager is running for this project\./.test(error) ? COPY.noManager : COPY.refused;
    return { ...state, pending: null, failure: { topicId: null, message } };
  }
  const receipt = {
    id: `sent-${requestId}`, messageId: messageId ?? null, projectKey: pending.projectKey, project: pending.project,
    text: pending.answer, attachments: pending.attachments, at: Date.now(),
  };
  return {
    ...state, pending: null, failure: null, sentCount: state.sentCount + (pending.fromComposer ? 1 : 0),
    files: state.files.filter(({ id }) => !pending.attachments?.some(sent => sent.id === id)), filesError: "",
    replyTo: state.replyTo?.id === pending.replyId ? null : state.replyTo,
    sent: [...state.sent, receipt],
  };
}

// What moving or cancelling a message to the overall PM changes. The next read
// brings the stored result; this shows it without waiting for that read.
function withMessageResult(state, event) {
  const pending = state.pending;
  if (!pending?.messageAction || pending.requestId !== event.request_id) return state;
  if (!event.ok) return { ...state, pending: null, failure: { topicId: pending.topicId, message: OVERALL_COPY.notMoved } };
  if (pending.held) {
    return { ...state, pending: null, failure: null, sent: state.sent.filter(sent => sent.messageId !== pending.messageId),
      projects: state.projects.map(project => ({ ...project, held: project.held.filter(held => held.id !== pending.messageId) })) };
  }
  const change = pending.messageAction === "cancel" ? { cancelled: true } : {
    candidates: [],
    sent_to: pending.projectKeys.map(key => ({ project_key: key, theme: null, state: "queued",
      name: state.projects.find(project => project.key === key)?.title ?? "" })),
  };
  return { ...state, pending: null, failure: null, all: state.all && { ...state.all,
    messages: state.all.messages.map(message => message.id === pending.messageId ? { ...message, ...change } : message) } };
}

// A request in flight that was never confirmed, whichever kind it is.
function withUnconfirmed(state, requestId) {
  const pending = state.pending;
  if (!pending || pending.requestId !== requestId) return state;
  return { ...state, pending: null, failure: { topicId: pending.topicId, message: COPY.notConfirmed } };
}

// An old question stands behind every newer one, whichever project asks it.
function decisionsOf(state) {
  const waiting = queuesOf(state).flatMap(project => project.decisions.map(queued => {
    const item = decisionItemFromQueue(queued);
    return { id: topicId(project.key, item.id), project, item, queued };
  }));
  return waiting.sort((a, b) => (a.item.askedDaysAgo !== null) - (b.item.askedDaysAgo !== null));
}

// Whether gwtd still takes an answer back: not once it allowed one exact step
// or sent a report in public (decision-queue, `answer_can_be_taken_back`).
const canTakeBack = item => item.confirms == null && !String(item.target ?? "").startsWith("feedback:") && item.answer?.by !== "pm";

// A question that was answered, where it was asked. An option was sent with its
// number in front; the number means nothing here.
function answeredTopic(state, { id, projectKey, project, question, issue = null, answer, answeredAt, canReopen, createdAt }) {
  const pending = state.pending?.reopen && state.pending.topicId === id;
  return { id, kind: "answered", projectKey, project, issue, question, lines: [question], answer: answer.replace(/^\d+\. /, ""), answeredAt, canReopen,
    createdAt, decisionId: id.slice(projectKey.length + 1),
    status: pending ? COPY.reopening : "", error: state.failure?.topicId === id ? state.failure.message : "" };
}

// A question the PM took back, with why. It is told where it ended, so that it
// does not leave the conversation without a word.
function withdrawnTopic(state, { id, projectKey, project, item }) {
  const { gone, reason, withdrawn_at: at } = item.withdrawal;
  const pending = state.pending?.reopen && state.pending.topicId === id;
  return { id, kind: "withdrawn", projectKey, project, issue: item.issue ?? null, question: item.question, lines: [item.question], reason, withdrawnAt: at, createdAt: at,
    // Only a question whose queue is read here can wait here again.
    decisionId: item.id, canReopen: gone !== "replaced" && item.confirms == null && queuesOf(state).some(({ key }) => key === projectKey),
    status: pending ? COPY.reopening : "", error: state.failure?.topicId === id ? state.failure.message : "" };
}

// Where the lines begin that gwt puts between the messages of a chat: at the
// first message (`first`), so that one from before it waits for its page. In a
// chat that has just begun, or has no messages here, it is what a screen tells
// by itself (project-per-browser-tab FR-052).
function linesFrom(first, hasOlder) {
  const recent = isoTime(Date.now() - RECENT_MS);
  return first && (hasOlder || first < recent) ? first : recent;
}
// Home reads every open project, and tells no more of them than that, however
// old the first message is. A page that is not loaded still keeps its lines.
function ownLinesFrom(project, inProject) {
  const first = project.history[0]?.timestamp;
  if (inProject) return linesFrom(first, project.hasOlder);
  const recent = linesFrom(null);
  return project.hasOlder && first > recent ? first : recent;
}

// A question that was old already goes without a word: it is in Needs you.
const wasOld = ({ withdrawal, created_at: asked }) => isPast(asked, Date.parse(withdrawal.withdrawn_at));
function takenBackHere(state, project, shown, from) {
  return project.withdrawn.filter(item => item.withdrawal && !shown.has(topicId(project.key, item.id)) && item.withdrawal.withdrawn_at >= from && !wasOld(item))
    .map(item => withdrawnTopic(state, { id: topicId(project.key, item.id), projectKey: project.key, project: project.title, item }));
}

// The answers a project's own page reads with its queue. An answer the PM gave
// is in Needs you.
function earlierAnswers(state, project, shown, from) {
  if (state.answers.words) return [];
  return project.answered.filter(({ id, answer }) => answer?.by !== "pm" && !shown.has(topicId(project.key, id)) && answer.answered_at >= from)
    .map(({ id, issue, question, answer, can_take_back: canReopen }) => answeredTopic(state, { id: topicId(project.key, id), projectKey: project.key,
      project: project.title, question, issue, answer: answer.text, answeredAt: answer.answered_at, canReopen: Boolean(canReopen), createdAt: answer.answered_at }));
}

// What waits in each project, for the list beside the chat (FR-036): the queue's
// own order and count. A project whose queue could not be read is named in the
// chat instead.
function waitingIn(state, waiting) {
  return queuesOf(state).filter(project => !project.error).map(project => ({
    key: project.key, title: project.title, url: project === state.own ? HUB_DECISIONS_URL_PATH : `${projectUrlPath(project.key)}?view=needs`,
    items: waiting.filter(topic => topic.projectKey === project.key).map(({ id, item, issue, subject, createdAt }) => ({
      id, issue, question: subject, createdAt,
      url: project === state.own ? HUB_DECISIONS_URL_PATH : `${projectUrlPath(project.key)}?${new URLSearchParams({ view: "needs", decision: item.id })}`,
    })).concat((project.checks || []).map(({ issue_number: issue, title }) => ({
      id: `check:${project.key}:${issue}`, issue, question: `Check “${title}”`, createdAt: null, url: projectSessionUrlPath(project.key, { issue }),
    }))).concat((project.asking || []).map(({ window_id: windowId, issue_number: issue, title }) => ({
      id: `asking:${windowId}`, issue: issue ?? null, question: `“${title}” asks in its terminal`, createdAt: null, url: projectSessionUrlPath(project.key, { issue: issue ?? null, window: windowId }),
    }))),
  })).filter(project => project.items.length);
}

// Where a PM went on without its earlier conversation (FR-003 of
// resident-pm-session-restore). One from before the loaded messages waits for
// its page.
function newConversations(began, key, text, from) {
  return (began ?? []).filter(({ at }) => at >= from)
    .map(({ at, reason }) => ({ id: `new:${key}:${at}`, kind: "new-conversation", createdAt: at, text, why: reason ?? "" }));
}

// A PM that began anew several times without a word between says so once.
// Home holds the chats of several projects, and each one counts for itself.
function newestBeginning(topics, chatOf = topic => topic.projectKey) {
  const next = new Map();
  return [...topics].reverse().filter(topic => {
    const begins = topic.kind === "new-conversation" && topic.id.startsWith("new:");
    const chat = begins ? topic.id.split(":")[1] : chatOf(topic), again = begins && next.get(chat) === true;
    next.set(chat, begins);
    return !again;
  }).reverse();
}

// The part of an earlier conversation that holds the message asked for, and
// where it ends: what was said between is not shown.
function soughtTopics({ messages }, project) {
  const here = new Set(project.history.map(({ id }) => id));
  const shown = messages.filter(({ id }) => !here.has(id)).map(message => {
    const { text, attachments } = message.role === "assistant" ? { text: message.text } : splitAttachments(message.text, project.key);
    return { id: topicId(project.key, message.id), kind: message.role === "assistant" ? "pm-message" : "message", textTree: message.role === "assistant" ? message.text_tree : undefined,
      project: project.title, projectKey: project.key, lines: [text].filter(Boolean), attachments, author: null, createdAt: message.timestamp, sortAt: message.timestamp ?? "" };
  });
  const at = shown.at(-1).sortAt;
  return [...shown, { id: `sought:${project.key}`, kind: "new-conversation", createdAt: at || null, sortAt: at && `${at}~`, text: COPY.soughtEarlier, why: COPY.soughtEarlierWhy }];
}

// The model the React surface renders, derived from the conversation state.
function homeConversationView(state, route) {
  const settled = new Set(state.settled.map(entry => entry.id));
  const pmStates = new Map(state.projects.map(project => [project.key, pmState(project, { inProject: Boolean(route.inProject), start: state.pmStart })]));
  const projects = state.projects.map(project => {
    const { hint, sendable } = pmStates.get(project.key);
    return { key: project.key, title: project.title, mentionable: project.mentionable, pmAvailable: project.pmAvailable, hint, sendable };
  });
  const pending = state.pending;
  const waiting = decisionsOf(state)
    .filter(({ id }) => !settled.has(id))
    .map(({ id, project, item, queued }) => {
      const deferred = item.deferred;
      return {
        id, item, issue: project === state.own ? null : queued.issue ?? null, kind: "decision", asks: item.target.startsWith("pm-operation:") ? "changed" : item.confirms ? "approval" : "decision", projectKey: project.key, project: project.title,
        subject: item.question, createdAt: item.createdAt, lines: decisionMessageLines(item),
        options: (item.options || []).map((option, index) => optionOf(option, index, item)),
        deferred, sending: pending?.topicId === id,
        status: pending?.topicId === id ? (pending.defer ? COPY.deferring : COPY.sending) : deferred ? COPY.deferred : "",
        error: state.failure?.topicId === id ? state.failure.message : "",
      };
    });
  // What gwt keeps for a PM that cannot read now.
  const kept = state.projects.flatMap(project => project.held.map(held => {
    const { text, attachments } = splitAttachments(held.text, project.key);
    const id = heldTopicId(held.id);
    return { id, kind: "message", projectKey: project.key, project: project.title, createdAt: held.at, lines: [text].filter(Boolean), attachments,
      mark: held.access_ended ? null : "arrived", name: project.names[held.id],
      status: held.access_ended ? OVERALL_COPY.held.accessEnded : pmStates.get(project.key).held, held: held.id, error: state.failure?.topicId === id ? state.failure.message : "" };
  }));
  // What its terminal has, or lost, and its conversation does not hold yet.
  const unread = state.projects.flatMap(project => project.said.map(({ id, text: said, at, state: mark, why }) => {
    const { text, attachments } = splitAttachments(said, project.key);
    const error = mark === "refused" ? COPY.notSent(COPY.refusedOf(why)) : mark === "lost" || mark === "unsure" ? COPY[mark] : "";
    return { id: `sent-${id}`, kind: "message", projectKey: project.key, project: project.title, createdAt: at, lines: [text].filter(Boolean), attachments,
      name: id, mark: error ? null : mark, ...(error && { error, dismiss: true, again: { said, old: id } }) };
  }));
  const messages = [...unread, ...kept];
  // What this page still has to say of its own is newer than gwt's list.
  const outbox = state.outbox.map(item => {
    // The quote is for the PM of its project, which the box cannot reach then.
    const isClosed = !state.projects.some(({ key }) => key === item.projectKey);
    return { id: `sent-${item.name}`, kind: "message", projectKey: item.projectKey, project: item.project, createdAt: item.at, name: item.name, lines: [item.text].filter(Boolean),
      attachments: item.files.map(({ id, name, preview }) => ({ id, name, preview })),
      mark: item.state === "not" ? null : item.state === "given" ? "arrived" : "sending",
      ...(item.state === "not" && { error: item.sure ? COPY.notSent(item.why) : COPY.unknown, again: { name: item.name }, edit: item.sure && !(isClosed && hasQuote(item.text)), dismiss: true }) };
  });
  const ownNames = new Set(outbox.map(({ name }) => name));
  const answered = state.settled.map(entry => answeredTopic(state, { ...entry, answeredAt: isoTime(entry.answeredAt),
    canReopen: queuesOf(state).find(project => project.key === entry.projectKey)?.answered.find(({ id }) => topicId(entry.projectKey, id) === entry.id)?.can_take_back ?? entry.canReopen }));
  const shown = new Set([...waiting, ...answered].map(({ id }) => id));
  const history = [], recent = [...waiting, ...answered, ...state.projects.flatMap(project => { const from = ownLinesFrom(project, route.inProject); return [...earlierAnswers(state, project, shown, from), ...takenBackHere(state, project, shown, from)]; }), ...messages.filter(({ name }) => !ownNames.has(name)), ...outbox];
  for (const project of state.projects) {
    let sentAt;
    for (const message of project.history) {
      const id = topicId(project.key, message.id), name = project.names[message.id];
      if (ownNames.has(name)) continue;
      if (message.role === "user") sentAt = state.sentTimes[name];
      const own = message.role === "assistant" ? null : splitAttachments(message.text, project.key);
      // The overall PM's hand-over is told apart from what was written here.
      const passedOn = message.role === "user" && message.author === "overall_pm";
      // When it was said, as far as that is known (pm-conversation-home FR-062).
      // `sortAt` is only its place: a reply without a time stands after what it
      // answers.
      const createdAt = message.timestamp ?? (message.role === "user" ? sentAt : undefined);
      const topic = { id, kind: message.role === "assistant" ? "pm-message" : "message", createdAt,
        textTree: message.role === "assistant" ? message.text_tree : undefined,
        project: project.title, projectKey: project.key, lines: [own?.text ?? message.text].filter(Boolean), attachments: own?.attachments,
        mark: own && !passedOn ? "read" : null,
        author: passedOn ? { name: OVERALL_COPY.allRole, note: OVERALL_COPY.passedOn, avatar: agentAvatar({ name: OVERALL_COPY.allRole }) } : null };
      // Keep a submitted turn at its delivery position when native history
      // replaces the optimistic user message and the reply starts.
      if (message.timestamp) recent.push({ ...topic, sortAt: message.timestamp });
      else if (sentAt !== undefined) recent.push({ ...topic, sortAt: sentAt });
      else history.push(topic);
    }
    if (state.sought?.messages) recent.push(...soughtTopics(state.sought, project));
    recent.push(...newConversations(project.newConversations, project.key, COPY.newConversation(route.inProject ? "" : project.title), ownLinesFrom(project, route.inProject)));
  }
  // One sign, however many messages wait, and only while a PM is in the middle
  // of a turn that can still answer (FR-020).
  const working = state.projects.filter(project => project.pmWorking && project.pmAvailable && !project.pmHold && !project.pmLimit);
  const waits = [...messages, ...outbox].some(({ mark, projectKey }) => mark === "arrived" && working.some(({ key }) => key === projectKey));
  // One that was read and has no answer yet looks forgotten.
  const last = recent.filter(({ kind, projectKey }) => ["message", "pm-message"].includes(kind) && working.some(({ key }) => key === projectKey))
    .sort((a, b) => (a.sortAt ?? a.createdAt ?? "").localeCompare(b.sortAt ?? b.createdAt ?? "")).at(-1);
  const replyWaiting = working.length ? [{ id: "reply-waiting", kind: "reply-waiting", waits, isRead: last?.mark === "read" }] : [];
  const initialMessage = route.project && route.message ? topicId(route.project, route.message) : null;
  const topics = route.decisions ? waiting : foldNothingNew(withReplies([...history, ...newestBeginning(recent
    .sort((a, b) => (a.sortAt ?? a.createdAt ?? "").localeCompare(b.sortAt ?? b.createdAt ?? ""))), ...replyWaiting])
    .map(topic => topic.project && topic.projectKey !== state.own?.key ? { ...topic, pm: OVERALL_COPY.channelPm(topic.project) } : topic), [initialMessage, state.replyTo?.id]);
  // Issue #7742 AC-4: the queues' own waiting counts, never a recount of the
  // topics drawn here.
  const queues = queuesOf(state);
  const complete = state.loaded && queues.every(project =>
    !project.error && Number.isSafeInteger(project.waitingCount) && project.waitingCount >= 0);
  const toCheck = state.projects.reduce((sum, project) => sum + (project.checks?.length ?? 0), 0);
  const asking = state.projects.reduce((sum, project) => sum + (project.asking?.length ?? 0), 0);
  const count = complete ? queues.reduce((sum, project) => sum + project.waitingCount, 0) : null;
  const notices = queues.filter(project => project.error)
    .map(project => COPY.loadFailed(project.title === project.key ? "this project" : project.title));
  if (state.sought?.is === "missing") notices.push(state.sought.bySource ? COPY.soughtNotHere : COPY.soughtMissing);
  // A refreshed queue can remove the card that would otherwise carry this error.
  if (state.failure?.topicId && !topics.some(topic => topic.id === state.failure.topicId)) {
    notices.push(state.failure.message);
  }
  // The readable part of an incomplete count, shown as a minimum.
  const atLeast = queues.reduce((sum, project) => sum
    + (!project.error && Number.isSafeInteger(project.waitingCount) && project.waitingCount > 0 ? project.waitingCount : 0), 0);
  const greeting = !state.catalogLoaded || !state.loaded ? COPY.loading
    : !state.hasProjects ? COPY.greeting.noProjects
      : !projects.length ? COPY.greeting.noneOpen
        : count == null ? "Some decisions could not be checked."
          : count ? COPY.greeting.waiting(count) : COPY.greeting.clear;
  const replyTo = state.replyTo?.message ? { id: state.replyTo.id, ...state.replyTo.message, message: true }
    : state.replyTo && { id: state.replyTo.id, ...state.replyTo.question };
  const replyProblem = !replyTo || replyTo.message || waiting.some(topic => topic.id === replyTo.id) ? ""
    : queues.some(project => project.key === replyTo.projectKey && project.error) ? COPY.replyUnknown : COPY.replyClosed;
  return {
    pm: { name: COPY.pmName, role: COPY.pmRole, avatar: agentAvatar({ name: COPY.pmName }) },
    // The entries that add a project are offered while there is none.
    guide: state.catalogLoaded && !state.hasProjects,
    noneOpen: state.catalogLoaded && state.loaded && state.hasProjects && !projects.length,
    waiting: count,
    waitingAtLeast: atLeast,
    waitingLabel: !state.loaded ? "Loading decisions…" : count == null ? "Decision count unavailable"
      : [count ? COPY.waiting(count) : toCheck || asking ? "" : COPY.noneWaiting, asking ? COPY.asking(asking) : "", toCheck ? COPY.toCheck(toCheck) : ""].filter(Boolean).join(" · "),
    // The first decision down the timeline that has not been put off.
    firstWaitingId: (topics.find(topic => topic.kind === "decision" && !topic.deferred)
      ?? topics.find(topic => topic.kind === "decision"))?.id ?? null,
    greeting,
    notices,
    topics,
    hasOlder: state.projects.some(project => project.hasOlder),
    loaded: state.loaded,
    decisionsOnly: route.decisions,
    waitingIn: waitingIn(state, waiting),
    // Told where the chat is with one PM. With several, the box tells it.
    pmNotice: !route.decisions && state.projects.length === 1 ? pmStates.get(state.projects[0].key).notice : null,
    needs: route.decisions ? needsYouView(waiting.map(topic => ({ ...topic, project: route.only ? null : topic.project })), queues, {
      status: pending?.reopen ? { [pending.topicId]: COPY.reopening } : {},
      errors: state.failure?.topicId ? { [state.failure.topicId]: state.failure.message } : {},
    }, state.answers.words) : null,
    decisionsUrl: !route.decisions && (count > 0 || toCheck > 0 || asking > 0) ? HUB_DECISIONS_URL_PATH : null,
    pmNote: state.sought?.is === "looking" ? COPY.soughtLooking : null,
    initialMessage,
    busy: Boolean(pending),
    composer: {
      replyTo: replyTo && { id: replyTo.id, subject: replyTo.subject, mine: Boolean(replyTo.mine), projectKey: replyTo.projectKey, project: replyTo.project, message: Boolean(replyTo.message) },
      projects,
      offline: state.offline, files: state.files, filesError: state.filesError,
      status: pending?.fromComposer ? COPY.sending : "",
      error: replyProblem || (state.failure && !state.failure.topicId ? state.failure.message : ""),
      // Counts the composer messages confirmed delivered, so the surface
      // clears exactly the draft that was sent.
      sentCount: state.sentCount,
    },
  };
}

const NO_NOTICES = Object.freeze({ live: [], past: [] });

// What was wrong stays in the chat where it happened; what is wrong now stands
// at its end (FR-035).
function withNotices(view, { live, past }) {
  // The accounts chosen for a project say what its PM waits for, once.
  const { pmNotice } = view;
  const told = live.some(({ id }) => id === "accounts") && pmNotice?.account;
  const notes = pmNotice && !told ? [...live, pmNotice] : live;
  if (view.decisionsOnly || !past.length) return { ...view, notes };
  const topics = [...view.topics];
  for (const { id, at, text } of past) {
    const before = topics.findLastIndex(topic => (Date.parse(topic.sortAt ?? topic.createdAt) || 0) <= at);
    topics.splice(before + 1, 0, { id, kind: "notice", text, createdAt: isoTime(at) });
  }
  return { ...view, topics, notes };
}

// A PM that looked and found nothing says so in a word or two. Rounds of that in
// a row stand as one line, so what it really said stays in view (FR-068). A
// text with anything else in it is never folded.
const NOTHING_NEW = new RegExp(`^(?:${[
  "(?:there (?:is|are|was|were) |still )?no(?: (?:material|new|significant|notable|relevant|further|other))* (?:changes?|updates?|news|activity)(?: (?:since|from) (?:the |my )?last (?:check|time|round))?(?: to report)?",
  "(?:there (?:is|was) |still )?nothing(?: (?:new|else|material|has changed|changed|to report))+",
  "(?:all |everything (?:is )?|still )?(?:unchanged|quiet)", "noted", "acknowledged",
  // The same in Japanese: no change, still as it was.
  "(?:\\u7279\\u306b)?(?:\\u5927\\u304d\\u306a|\\u65b0\\u3057\\u3044)?(?:\\u5909\\u308f\\u308a|\\u5909\\u5316|\\u5909\\u66f4|\\u52d5\\u304d)\\u306f?(?:\\u306a\\u3057|\\u7121\\u3057|\\u3042\\u308a\\u307e\\u305b\\u3093(?:\\u3067\\u3057\\u305f)?|\\u306a\\u3044\\u3067\\u3059)", "\\u5909\\u308f\\u3089\\u305a",
].join("|")})$`, "i");
const nothingNew = ({ kind, lines, quote, status, attachments, error }) => {
  if (kind !== "pm-message" || quote || status || error || attachments?.length) return false;
  const said = lines.join(" ").split(/[.!;。！\n]+/).map(part => part.trim()).filter(Boolean);
  return said.length > 0 && said.length <= 3 && said.every(part => NOTHING_NEW.test(part));
};

// `keep` are messages that something leads to; each stands by itself. The first
// such word of a PM after the person wrote to it or answered it may be its answer,
// and does too. `pmOf` says whose PM a topic belongs to.
function foldNothingNew(topics, keep = [], pmOf = topic => topic.projectKey) {
  const wanted = new Set([...keep, ...topics.map(topic => topic.quote?.id)].filter(Boolean)), shown = [];
  const owed = new Set();
  let run = [];
  const close = () => {
    if (run.length > 1) shown.push({ id: `nothing-new:${run[0].id}`, kind: "nothing-new", said: run, sortAt: run.at(-1).sortAt, createdAt: run.at(-1).createdAt });
    else shown.push(...run);
    run = [];
  };
  for (const topic of topics) {
    if (topic.kind === "message" || topic.kind === "answered") owed.add(pmOf(topic));
    if (nothingNew(topic) && !wanted.has(topic.id) && !owed.delete(pmOf(topic))) { run.push(topic); continue; }
    close();
    shown.push(topic);
  }
  close();
  return shown;
}

// What can be replied to: the PM's words, and those of the person that the PM
// has for sure. What waits, failed, was cancelled or came from the overall PM
// is not among them (FR-046).
const canReplyTo = ({ kind, author, mark, route }) => kind === "pm-message"
  || (kind === "message" && !author && (mark === "read" || Boolean(route?.cancellable) && route.sentTo.every(({ state }) => state === "delivered")));

// Set each reply apart from what it quotes, and say how each message is quoted.
// A quote means a message of its own chat; `chatOf` says which one that is. What
// the overall PM passed on was said in another one.
function withReplies(topics, chatOf = topic => topic.projectKey) {
  const chats = new Map();
  for (const topic of topics) {
    if (topic.kind !== "pm-message" && topic.kind !== "message") continue;
    const key = `${chatOf(topic)}:${topic.author?.name ?? ""}`, chat = chats.get(key);
    if (chat) chat.push(topic);
    else chats.set(key, [topic]);
  }
  const read = new Map([...chats.values()].flatMap(chat => {
    const replies = readReplies(chat.map(({ id, kind, lines, attachments, createdAt }) =>
      ({ id, mine: kind === "message", text: kind === "message" ? lines[0] ?? "" : lines.join(" "), files: attachments?.map(({ name }) => name), at: createdAt })));
    return chat.map((topic, index) => [topic, replies[index]]);
  }));
  return topics.map(topic => {
    const reply = read.get(topic);
    if (!reply) return topic;
    const { text, quote, cite } = reply;
    return { ...topic, ...(quote && { lines: [text].filter(Boolean), quote }), cite: cite && canReplyTo(topic) ? cite : null };
  });
}

const overallTopicId = id => `${OVERALL_PM}:${id}`;
const heldTopicId = id => `held:${id}`;
// Why a passed message was not read yet, in the reader's own words.
function heldReason(state, target) {
  if (target.state === "unavailable") return OVERALL_COPY.held.closed;
  if (target.state !== "queued") return "";
  const limit = state.projects.find(project => project.key === target.project_key)?.pmLimit;
  if (limit) return OVERALL_COPY.held.limit(limit.returns_at && formatClockTime(limit.returns_at).text);
  return target.reason ? OVERALL_COPY.held.stopped : OVERALL_COPY.held.busy;
}
const byTime = (a, b) => (Date.parse(a.at) || 0) - (Date.parse(b.at) || 0);

// All: one chat with the overall PM. The decisions keep the topics of the
// project conversation, so answering here and in a channel is one path.
function overallView(state) {
  const base = homeConversationView(state, { decisions: false });
  const open = new Map(base.topics.filter(topic => topic.kind === "decision").map(topic => [topic.id, topic]));
  const settled = new Map(base.topics.filter(topic => topic.kind === "answered").map(topic => [topic.id, topic]));
  const title = key => state.projects.find(project => project.key === key)?.title;
  const targets = list => (list || []).map(item => ({ projectKey: item.project_key, project: title(item.project_key) ?? item.name,
    theme: item.theme || "", state: item.state, status: OVERALL_COPY.delivery[item.state] ?? "", held: heldReason(state, item) }));
  const shown = new Set(), entries = [];
  for (const message of state.all.messages) {
    const id = overallTopicId(message.id);
    if (message.decision) {
      const { project_key: key, name, decision } = message.decision;
      const decisionId = topicId(key, decision.id);
      if (shown.has(decisionId)) continue;
      shown.add(decisionId);
      if (decision.withdrawal && wasOld(decision) && !open.has(decisionId)) continue;
      const item = decisionItemFromQueue(decision);
      const about = { id: decisionId, project: title(key) ?? name, projectKey: key, createdAt: message.at, issue: key === state.own?.key ? null : decision.issue ?? null };
      entries.push({ at: message.at, topic: open.get(decisionId)
        ?? (decision.withdrawal ? withdrawnTopic(state, { ...about, item: decision }) : null) ?? settled.get(decisionId)
        ?? (decision.answer ? answeredTopic(state, { ...about, question: item.question, answer: decision.answer.text, answeredAt: decision.answer.answered_at, canReopen: canTakeBack(decision) })
          : { ...about, kind: "pm-message", lines: decisionMessageLines(item), status: OVERALL_COPY.closed }) });
    } else if (message.author === "owner") {
      const sentTo = message.cancelled ? [] : targets(message.sent_to);
      entries.push({ at: message.at, topic: {
        id, kind: "message", createdAt: message.at, lines: [message.text].filter(Boolean),
        // This page's own send still has the pictures; the record keeps the names.
        attachments: state.sent.find(sent => sent.messageId === message.id)?.attachments
          ?? message.attachments?.map(({ name }, id) => ({ id, name })),
        route: { messageId: message.id, sentTo, candidates: message.cancelled ? [] : targets(message.candidates),
          movable: !message.cancelled, cancellable: !message.cancelled,
          // Those a cancel has to reach: they may have begun.
          passedTo: sentTo.filter(target => target.state === "delivered").map(target => target.project) },
        status: message.cancelled ? OVERALL_COPY.cancelled(Boolean(message.sent_to?.length)) : "",
        error: state.failure?.topicId === id ? state.failure.message : "",
      } });
    } else {
      const source = message.source;
      entries.push({ at: message.at, topic: {
        id, kind: "pm-message", createdAt: message.at, lines: [message.text], textTree: message.text_tree,
        project: source ? title(source.project_key) ?? "" : "", projectKey: source?.project_key,
        sourceUrl: source ? projectPmMessageUrlPath(source.project_key, source.message_id) : null,
      } });
    }
  }
  // A decision waits in this chat even before its message is on a loaded page.
  for (const [id, topic] of [...open, ...settled]) if (!shown.has(id)) entries.push({ at: topic.createdAt, topic });
  const stored = new Set(state.all.messages.map(message => message.id));
  for (const sent of state.sent) {
    if (sent.projectKey !== OVERALL_PM || stored.has(sent.messageId)) continue;
    entries.push({ at: isoTime(sent.at), topic: { id: sent.id, kind: "message", createdAt: isoTime(sent.at),
      lines: [sent.text].filter(Boolean), attachments: sent.attachments, status: OVERALL_COPY.recorded } });
  }
  for (const topic of newConversations(state.all.new_conversations, OVERALL_PM, OVERALL_COPY.newConversation,
    linesFrom(state.all.messages[0]?.at, state.all.before != null))) entries.push({ at: topic.createdAt, topic });
  const topics = foldNothingNew(withReplies(newestBeginning(entries.sort(byTime).map(entry => entry.topic), () => OVERALL_PM), () => OVERALL_PM), [state.replyTo?.id], () => OVERALL_PM);
  const newest = topics.findLast(topic => topic.route?.sentTo.length || topic.route?.candidates.length);
  const held = overallNotice(state.all, state.overallStart);
  const replying = !held && (state.all.replying || (state.pending?.fromComposer && !state.pending.decisionId));
  const failed = [...new Set([...state.all.unreadable || [], ...state.projects.filter(project => project.error)
    .map(project => ({ project_key: project.key, name: project.title }))].map(item => title(item.project_key) ?? item.name))];
  return {
    ...base,
    overall: true,
    pm: { ...base.pm, role: OVERALL_COPY.allRole },
    greeting: base.guide || base.noneOpen || base.waiting == null ? base.greeting
      : base.waiting ? OVERALL_COPY.greeting.waiting(base.waiting) : OVERALL_COPY.greeting.clear,
    notices: [...failed.map(COPY.loadFailed), ...(state.all.error ? [OVERALL_COPY.unreadable] : [])],
    pmNote: held ? "" : OVERALL_COPY.states[state.all.pm_state] ?? "",
    pmNotice: held?.notice ?? null,
    topics: replying ? [...topics, { id: "reply-overall", kind: "reply-waiting" }] : topics,
    latestRoute: newest?.id ?? null,
    routes: state.projects.map(project => ({ key: project.key, title: project.title })),
    firstWaitingId: (topics.find(topic => topic.kind === "decision" && !topic.deferred)
      ?? topics.find(topic => topic.kind === "decision"))?.id ?? null,
    hasOlder: state.all.before != null,
    initialMessage: null,
    composer: { ...base.composer, projects: [{ key: OVERALL_PM, title: base.pm.name, mentionable: false, pmAvailable: true, sendable: true, hint: held?.hint ?? "" }] },
  };
}

// What the PM says it is on (pm-agent FR-3431-R3). Only the PM writes it, and
// only when it changes, so the page says how old it is once that is long.
function presentView(present) {
  // What it was on days ago says nothing about now, unless it still asks the
  // person for something (project-per-browser-tab FR-052).
  if (!present?.items?.length || (isPast(present.updated_at) && !present.user_action)) return null;
  const { stale_minutes: minutes } = present;
  const age = minutes == null ? "" : minutes < 60 ? `${minutes} min` : minutes < 48 * 60 ? `${Math.floor(minutes / 60)} h` : `${Math.floor(minutes / 1440)} days`;
  return {
    items: present.items.map(({ kind, text, started_at: since }) => ({ label: COPY.present[kind] ?? COPY.present.working, text, since })),
    next: present.next_trigger, ask: present.user_action ?? "", updatedAt: present.updated_at,
    stale: age && COPY.present.stale(age),
  };
}

// A project's own page: the conversation narrowed to that project.
function projectView(state, route) {
  const key = route.only;
  const project = state.projects.find(candidate => candidate.key === key);
  if (!project) return homeConversationView(state, { decisions: false });
  const view = homeConversationView({
    ...state, projects: [project], outbox: state.outbox.filter(item => item.projectKey === key),
    settled: state.settled.filter(entry => entry.id.startsWith(`${key}:`)),
  }, { decisions: false, project: key, message: route.message, inProject: true });
  return { ...view, pm: { name: OVERALL_COPY.channelPm(project.title), role: OVERALL_COPY.channelRole, avatar: agentAvatar({ name: project.title }) },
    terminal: { windowId: project.windowId }, present: presentView(project.pmPresent) };
}

// A project's own page shows its PM's chat, or the decisions waiting in it.
function projectPageView(state, route) {
  const shown = !route.decisions ? { ...projectView(state, route), quote: route.quote }
    : { ...homeConversationView({ ...state, projects: state.projects.filter(project => project.key === route.only) }, { decisions: true, only: route.only }),
      openDecision: route.decision && topicId(route.only, route.decision) };
  return { ...shown, decisionsUrl: null, inProject: true };
}

// What Home shows: the chat with the overall PM where there is one.
function homeView(state, route) {
  const view = viewOf(state, route), said = view.composer.replyTo?.message && topicIn(view, view.composer.replyTo.id);
  // One that was cancelled since it was chosen is not quoted any more. One that
  // is being passed on meanwhile still is what the words answer.
  return said?.route && !said.route.cancellable ? { ...view, composer: { ...view.composer, replyTo: null } } : view;
}

// One message of the chat as it is shown, also in a folded line.
const topicIn = ({ topics }, id) => topics.flatMap(topic => topic.said ?? [topic]).find(topic => topic.id === id);

function viewOf(state, route) {
  if (route.only) return projectPageView(state, route);
  return state.all && !route.decisions ? { ...overallView(state), quote: route.quote } : homeConversationView(state, route);
}

export function createHomeConversation({
  document, window: win, send, onPmChange = () => {}, onProjectsChange = () => {}, onAddProject = () => {},
  onOpenProjects = () => {}, onAskPm = () => {}, scheduleFrame, notices = null, onNoticeAction = () => {},
  onOpenTask = (key, issue, windowId = null) => win.location.assign(projectSessionUrlPath(key, { issue, window: windowId })), projectKey = null,
  // Reads one page of a saved Session of this project.
  sendToProject = () => "unavailable",
  // The tasks of every project, for who is at work now.
  side = null,
}) {
  const query = new URL(win.location.href).searchParams;
  // `projectKey` is the project whose own page this is: it shows that project
  // alone, and `showDecisions` switches between the chat and its decisions.
  const route = projectKey ? { only: projectKey, decisions: false, message: null, session: null, decision: null, quote: null }
    : { decisions: query.get("view") === "decisions", quote: null };
  const state = createUiStateStore(EMPTY_STATE);
  // A project's own chat tells of its connection, its accounts and what the
  // person has to do on GitHub; the rest is Home's.
  const shownNotices = () => {
    const { live, past } = notices?.store.read() ?? NO_NOTICES;
    const own = ({ id }) => !projectKey || /^(connection|accounts|github-sign-in|github-app-)/.test(id);
    return { live: live.filter(own), past: past.filter(own) };
  };
  const shownView = current => withNotices(homeView(current, route), shownNotices());
  const model = createUiStateStore(shownView(EMPTY_STATE), { scheduleFrame });
  let requestSequence = 0;
  let sendTimer = null;
  let refreshTimer = null;
  let lastTotal = { waiting: model.read().waiting, atLeast: model.read().waitingAtLeast };
  let historyRequest = null;
  let olderPageRequest = null;

  const ownProject = projectKey ? { project_key: projectKey } : {};

  // The one read of the decisions Home shows.
  function requestDecisions() {
    if (!historyRequest) send({ kind: "load_home_conversation", request_id: ++requestSequence, ...ownProject, ...wantedAnswers() });
  }

  const wantedAnswers = () => {
    const { answers } = state.read();
    return isNewest(answers) ? {} : { answers };
  };

  // One read for what was typed, not one for every letter.
  let findTimer = null;
  function findAnswers(answers, delay) {
    if (findTimer) win.clearTimeout(findTimer);
    findTimer = null;
    state.update(current => ({ ...current, answers }));
    if (!delay) return requestDecisions();
    findTimer = win.setTimeout(() => { findTimer = null; requestDecisions(); }, delay);
  }

  // A message to the overall PM, which has a chat of its own.
  function sendToOverall(pending) {
    return issue(pending, requestId => ({ kind: "home_pm_send", text: pending.answer, request_id: requestId,
      ...(pending.uploads?.length ? { attachments: pending.uploads } : {}) }));
  }

  // The outbox sends one after the other and hears of each outcome here. The
  // pane input path pastes the words and submits them on their carriage return.
  const outbox = new Outbox(), asked = new Map();
  outbox.once = true;
  outbox.follows(true);
  function settleAsked(requestId, end) {
    const waiting = asked.get(requestId);
    if (!waiting) return false;
    asked.delete(requestId);
    win.clearTimeout(waiting.timer);
    end(waiting);
    return true;
  }
  const isGone = () => new Error("gwt did not answer");
  outbox.serves({
    ask: ({ text, files: sent, name }, item) => new Promise((resolve, reject) => {
      const requestId = ++requestSequence;
      const timer = win.setTimeout(() => settleAsked(requestId, () => reject(isGone())), SEND_TIMEOUT_MS);
      asked.set(requestId, { resolve, reject, timer });
      const delivery = send({ kind: "home_pm_send", project_key: item.projectKey, text: `${text}\r`, request_id: requestId, name,
        ...(sent?.length ? { attachments: sent.map(file => ({ ...file, source: "uploaded" })) } : {}) });
      if (delivery !== "sent") settleAsked(requestId, () => reject(Object.assign(new Error(COPY.offlineWhy), { refused: true })));
    }),
    again: (name, ids) => files.again(name, ids),
    changed: () => showOutbox(),
  });
  function showOutbox() {
    state.update(current => ({ ...current, outbox: outbox.items.map(({ name, projectKey, project, text, files, at, state, why, sure }) =>
      ({ name, projectKey, project, text, files, at, state, why: why ?? "", sure: Boolean(sure) })) }));
  }
  function sendToPm(project, text, box = [], name) {
    outbox.add(text, box, [], name, { projectKey: project.key, project: project.title });
    const { name: sent, at } = outbox.items.at(-1) ?? {};
    state.update(current => ({ ...current, failure: null, sentTimes: sent ? { ...current.sentTimes, [sent]: at } : current.sentTimes }));
    showOutbox();
  }

  // The one queue operation of a decision: an answer, or "decide later".
  function sendDecision(pending) {
    return issue(pending, requestId => (pending.defer
      ? { kind: "home_defer_decision", project_key: pending.projectKey, decision_id: pending.decisionId, request_id: requestId }
      : pending.reopen ? { kind: "home_reopen_decision", project_key: pending.projectKey, decision_id: pending.decisionId, request_id: requestId }
      : { kind: "home_answer_decision", project_key: pending.projectKey, decision_id: pending.decisionId,
        answer: pending.answer, request_id: requestId }));
  }

  // One request is in flight at a time, whichever kind it is.
  function issue(pending, message) {
    if (state.read().pending) return false;
    const requestId = ++requestSequence;
    const delivery = send(message(requestId));
    if (delivery !== "sent") {
      state.update(current => ({ ...current, failure: { topicId: pending.topicId, message: COPY.disconnected } }));
      return false;
    }
    state.update(current => ({ ...current, pending: { ...pending, requestId }, failure: null }));
    return true;
  }

  // The files of the box. They are added as soon as they are chosen, so what is
  // wrong with one is known before the message goes (FR-055).
  // One that is sent has its own, by its name.
  const files = createComposerFiles({ upload: file => uploadAttachmentFile(file), read: name => (name === "box" ? state.read().files : outbox.find(name)?.files ?? []),
    write(name, update) {
      if (name === "box") return state.update(current => ({ ...current, files: update(current.files) }));
      const item = outbox.find(name);
      if (!item) return;
      item.files = update(item.files);
      outbox.sees(item);
      showOutbox();
    } });
  // A picture is let go once neither the box nor a sent message shows it.
  state.subscribe(current => [current.files, current.sent, current.pending, current.outbox], ([box, sent, pending, out]) =>
    files.sweep([...box, ...[...sent, ...(pending ? [pending] : [])].flatMap(message => message.attachments ?? []), ...out.flatMap(item => item.files)]));

  function decision(id) {
    return decisionsOf(state.read()).find(candidate => candidate.id === id) ?? null;
  }

  function answer(id, text, optionIndex, fromComposer) {
    const found = decision(id);
    if (!found || state.read().settled.some(entry => entry.id === id)) return false;
    return sendDecision({
      topicId: id, decisionId: found.item.id, projectKey: found.project.key, project: found.project.title,
      subject: found.item.question, issue: found.queued.issue ?? null, createdAt: found.item.createdAt, canReopen: canTakeBack(found.queued), fromComposer, earlier: found.item.earlier.length,
      answer: optionIndex == null ? text : `${optionIndex + 1}. ${text}`,
    });
  }

  // The start that was asked for here ends as the next reads say, or with the
  // reason it was refused.
  function pmStartRefused(message) {
    state.update(current => (current.pmStart?.asked ? { ...current, pmStart: { error: message } } : current));
  }

  // The same for the overall PM, whose refusal comes as the answer itself.
  function startOverall(id) {
    const requestId = ++requestSequence;
    const sent = send({ kind: "start_overall_pm", request_id: requestId, ...(id === "overall-start-over" ? { new_conversation: true } : {}) }) === "sent";
    state.update(current => ({ ...current, overallStart: sent ? { asked: id, requestId } : { error: COPY.disconnected } }));
    if (sent) win.setTimeout(() => state.update(current => (current.overallStart?.requestId === requestId ? { ...current, overallStart: null } : current)), SEND_TIMEOUT_MS);
  }

  const shownTopic = id => topicIn(model.read(), id);
  const messageReply = ({ projectKey: key, project }, id, { mine, words, line }) =>
    ({ id, message: { projectKey: model.read().overall ? OVERALL_PM : key, project, subject: words, mine, line } });

  const actions = {
    noticeAction(id, notice) {
      if (id === "overall-start" || id === "overall-start-over") return startOverall(id);
      if (id === "open-project") return win.location.assign(projectUrlPath(notice.projectKey));
      if (id === "pm-start") {
        state.update(current => ({ ...current, pmStart: { asked: true } }));
        win.setTimeout(() => state.update(current => (current.pmStart?.asked ? { ...current, pmStart: null } : current)), SEND_TIMEOUT_MS);
      }
      return onNoticeAction(id, notice, { refused: pmStartRefused });
    },
    loadOlder() {
      if (historyRequest) return false;
      const { all, projects } = state.read();
      const overall = all && !projectKey;
      const history = Object.fromEntries(overall ? [] : projects
        .filter(project => project.hasOlder && project.history.length)
        .map(project => [project.key, project.history[0].id]));
      const older = overall ? all.before != null && { all_before: all.before } : Object.keys(history).length && { history };
      if (!older) return false;
      const requestId = ++requestSequence;
      if (send({ kind: "load_home_conversation", request_id: requestId, ...older, ...ownProject, ...wantedAnswers() }) !== "sent") return false;
      historyRequest = requestId;
      olderPageRequest = overall ? requestId : null;
      win.setTimeout(() => { if (historyRequest === requestId) historyRequest = null; }, SEND_TIMEOUT_MS);
      return true;
    },

    // Put a message right: the projects it should have gone to, or none.
    moveMessage(messageId, projectKeys) {
      return issue({ topicId: overallTopicId(messageId), messageAction: "move", messageId, projectKeys },
        requestId => ({ kind: "home_message_move", request_id: requestId, message_id: messageId, project_keys: projectKeys }));
    },
    cancelMessage(messageId, held = false) {
      return issue({ topicId: held ? heldTopicId(messageId) : overallTopicId(messageId), messageAction: "cancel", messageId, held },
        requestId => ({ kind: "home_message_cancel", request_id: requestId, message_id: messageId }));
    },

    answer(id, optionIndex) {
      const option = decision(id)?.item.options?.[optionIndex];
      if (option != null) answer(id, option, optionIndex, false);
    },
    answerText(id, text) {
      const body = String(text ?? "").trim();
      return Boolean(body) && answer(id, body, null, false);
    },
    openTask: onOpenTask,
    openPm: key => win.location.assign(`${projectUrlPath(key)}?view=chat`),
    // The PM tab opens with the question named in the draft; nothing is sent.
    // The PM's own terminal, beside its conversation (FR-014).
    openTerminal() {
      const { terminal } = model.read();
      if (terminal?.windowId) onNoticeAction("pm-terminal", terminal, {});
    },
    askAbout(id) {
      const found = decision(id);
      // The overall PM has to be told whose question it is.
      const where = [projectKey || found?.project === state.read().own ? "" : found?.project.title, found?.queued.issue ? `#${found.queued.issue}` : ""].filter(Boolean).join(" ");
      if (found) ask(`About “${found.item.question}”${where ? ` (${where})` : ""}: `);
    },
    // Deferring is not an answer: the queue moves the decision to its tail,
    // where it keeps waiting and keeps counting.
    defer(id) {
      const found = decision(id);
      if (found) sendDecision({ topicId: id, decisionId: found.item.id, projectKey: found.project.key, defer: true });
    },
    // Take back an own answer, or decide what the PM took back: the question
    // waits again, and whoever went on without it is told.
    reopen(projectKey, decisionId) {
      sendDecision({ topicId: topicId(projectKey, decisionId), decisionId, projectKey, reopen: true });
    },
    findAnswers(words) {
      findAnswers(words.trim() ? { words, limit: SHOWN_ANSWERS } : NEWEST_ANSWERS, FIND_DELAY_MS);
    },
    moreAnswers() {
      const { answers } = state.read();
      findAnswers({ ...answers, limit: answers.limit + SHOWN_ANSWERS });
    },
    reply(id) {
      const found = decision(id);
      if (found) return state.update(current => ({ ...current, replyTo: { id, question: { projectKey: found.project.key, project: found.project.title, subject: found.item.question } } }));
      const said = shownTopic(id);
      if (said?.cite) state.update(current => ({ ...current, replyTo: messageReply(said, id, said.cite) }));
    },
    clearReply() {
      state.update(current => ({ ...current, replyTo: null }));
    },
    addFiles(chosen) {
      const { replyTo } = state.read();
      const filesError = replyTo && !replyTo.message ? COPY.answerTakesNoFiles : files.choose("box", chosen);
      state.update(current => ({ ...current, filesError }));
    },
    retryFile: id => files.retry("box", id),
    removeFile(id) {
      files.drop("box", id);
      state.update(current => ({ ...current, filesError: "" }));
    },
    // From the composer: an answer to the reply target, or a new message to
    // the PM of the chosen project.
    submit(text, projectKey) {
      const body = String(text ?? "").trim();
      const current = state.read(), attachments = current.files;
      if (current.pending) return false;
      const replyTo = model.read().composer.replyTo && current.replyTo;
      if (replyTo && !replyTo.message) return Boolean(body) && answer(replyTo.id, body, null, true);
      if ((!body && !attachments.length) || !attachments.every(file => file.state === "ready")) return false;
      // A quote goes to the PM it is from. The same words can have been said
      // again since they were chosen, and then the quote has to say which.
      if (replyTo && replyTo.message.projectKey !== projectKey) return false;
      const words = withQuote(replyTo && (shownTopic(replyTo.id)?.cite?.line ?? replyTo.message.line), body);
      const project = projectKey === OVERALL_PM && current.all ? { key: OVERALL_PM, title: COPY.pmName }
        : current.projects.find(candidate => candidate.key === projectKey);
      if (!project) return false;
      if (project.key !== OVERALL_PM) {
        sendToPm(project, words, attachments);
        state.update(now => ({ ...now, sentCount: now.sentCount + 1, files: [], filesError: "", replyTo: now.replyTo?.id === current.replyTo?.id ? null : now.replyTo }));
        return true;
      }
      return sendToOverall({
        topicId: null, projectKey: project.key, project: project.title, answer: words, replyId: current.replyTo?.id, fromComposer: true,
        attachments: attachments.map(({ name, id, preview }) => ({ name, id, preview })), uploads: attachments.map(({ uploaded }) => ({ ...uploaded, source: "uploaded" })),
      });
    },
    // One that did not go, or that the PM did not read. It keeps its name, so
    // the PM gets it once.
    sendAgain(id) {
      const topic = model.read().topics.find(topic => topic.id === id);
      if (!topic?.again) return;
      const { said, name, old } = topic.again;
      if (said === undefined) return outbox.resend(name);
      forget(topic.projectKey, old);
      sendToPm({ key: topic.projectKey, title: topic.project }, said);
    },
    // The person is done with one that did not get there.
    dismiss(id) {
      const topic = model.read().topics.find(topic => topic.id === id);
      if (!topic?.dismiss) return;
      outbox.drop(topic.name);
      forget(topic.projectKey, topic.name);
      showOutbox();
    },
    // Back in the box, to be changed: its files here, its words by the page.
    // `projectKey` is where the box goes now. A box that cannot take it says so.
    takeBack(id, draft, projectKey) {
      const topic = model.read().topics.find(topic => topic.id === id);
      const item = topic?.edit && outbox.find(topic.name);
      if (!item) return null;
      const { quote } = topic, { replyTo: chosen } = state.read();
      const reply = quote?.isNamed ? { text: topic.lines[0] ?? "", replyTo: messageReply(topic, quote.id, { mine: quote.mine, words: quote.text, line: quote.line }) } : null;
      const back = putBack({ text: item.text, reply, draft, isAnswer: Boolean(chosen?.question), isElsewhere: projectKey !== item.projectKey, replyTo: chosen });
      if (!back) return { notice: BOX_IS_TAKEN };
      outbox.take(topic.name);
      state.update(current => ({ ...current, files: [...current.files, ...item.files], replyTo: back.replyTo }));
      files.again("box", item.files.map(({ id }) => id));
      forget(item.projectKey, item.name);
      showOutbox();
      return { text: back.text, projectKey: item.projectKey };
    },
    addProject: source => onAddProject(source),
    openProjects: () => onOpenProjects(),
  };

  // A receive only commits state; everything that follows from it is below.
  function receive(event) {
    if (event?.kind === "home_conversation") {
      const olderPage = event.request_id === olderPageRequest;
      if (olderPage) olderPageRequest = null;
      if (event.request_id === historyRequest) historyRequest = null;
      // A rejected read says nothing about what was sent.
      const isRejected = event.pm === undefined && (event.projects || []).some(project => project.error);
      state.update(current => {
        const next = withDecisions(current, event, olderPage);
        return next.appliedRequest === event.request_id && !isRejected ? { ...next, heardIn: event.request_id } : next;
      });
      return true;
    }
    if (event?.kind === "overall_pm_start") {
      state.update(current => (event.error && current.overallStart?.requestId === event.request_id ? { ...current, overallStart: { error: event.error } } : current));
      return true;
    }
    if (event?.kind === "home_message_result") {
      state.update(current => withMessageResult(current, event));
      return true;
    }
    if (event?.kind === "pane_send_result") {
      const outcome = { request: event.request_id, ok: Boolean(event.ok), error: event.error ?? "" };
      state.update(current => ({ ...withSendResult(current, event.request_id, outcome.ok, event.error, event.message_id),
        outcomes: [...current.outcomes.slice(-19), outcome] }));
      return true;
    }
    if (event?.kind === "decision_result") {
      state.update(current => withDecisionResult(current, event));
      return true;
    }
    return false;
  }

  // What gwt's list says of the messages this page sent.
  function heard() {
    const { projects } = state.read();
    outbox.receive(projects.flatMap(({ said, held, names }) => [
      ...said.map(({ id, state, why }) => ({ id: `said:${id}`, name: id, sent: state, why: why && COPY.refusedOf(why) })),
      ...held.map(({ id }) => ({ id, name: names[id] ?? id, sent: "arrived" })),
      ...Object.entries(names).map(([id, name]) => ({ id, name, sent: "read" })),
    ]), projects[0]?.run);
    showOutbox();
  }

  state.subscribe(current => current.heardIn, request => { if (request !== null) heard(); });
  const known = new WeakSet();
  state.subscribe(current => current.outcomes, outcomes => {
    for (const outcome of outcomes) {
      if (known.has(outcome)) continue;
      known.add(outcome);
      const refused = () => Object.assign(new Error(isUnsure(outcome.error) ? outcome.error : COPY.refusedOf(outcome.error)), { refused: true });
      if (settleAsked(outcome.request, ({ resolve, reject }) => (outcome.ok ? resolve() : reject(refused())))) requestDecisions();
    }
  });

  // gwt shows it no more either, here or on a phone.
  function forget(key, name) {
    send({ kind: "home_message_cancel", request_id: ++requestSequence, message_id: name });
    state.update(current => ({ ...current, projects: current.projects.map(project => project.key === key
      ? { ...project, said: project.said.filter(({ id }) => id !== name) } : project) }));
  }

  state.subscribe(current => current, current => {
    const view = shownView(current);
    const more = besides(current.projects);
    const total = { waiting: view.waiting == null ? null : view.waiting + more, atLeast: view.waitingAtLeast + more };
    const waitingChanged = total.waiting !== lastTotal.waiting || total.atLeast !== lastTotal.atLeast;
    model.update(() => view);
    if (waitingChanged) {
      lastTotal = total;
      onPmChange({ decisions: total.waiting, decisionsAtLeast: total.atLeast });
    }
  });
  // The message this page was opened on is looked for until it is found: in the
  // Session it was written in, or page by page in the present conversation.
  let seeking = null;
  let seekSequence = 3_000_000_000;
  const endSeek = sought => {
    if (seeking?.timer) win.clearTimeout(seeking.timer);
    seeking = null;
    state.update(current => ({ ...current, sought: sought && { ...sought, bySource: route.bySource } }));
  };
  function seek() {
    const { message, session } = route, { loaded, projects: [project], sought } = state.read();
    if (!projectKey || !message) {
      if (seeking || sought) endSeek(null);
      return;
    }
    if (!loaded || !project?.conversation || sought?.message === message && sought.is !== "looking") return;
    // A request to the PM knows its message by the source it was recorded from.
    const found = project.history.find(({ id, source_key: source }) => id === message || source === message);
    if (found) {
      route.message = found.id;
      return endSeek({ message: found.id, is: "here" });
    }
    if (seeking?.message !== message) {
      if (seeking?.timer) win.clearTimeout(seeking.timer);
      seeking = { message, session, pages: [], requestId: null, timer: null, present: !session };
      if (session && !askForSession()) return endSeek({ message, is: "missing" });
      return state.update(current => ({ ...current, sought: { message, is: "looking" } }));
    }
    if (!seeking.present || historyRequest) return;
    // Each page that arrives comes back here.
    if (project.hasOlder) actions.loadOlder();
    else endSeek({ message, is: "missing" });
  }
  function askForSession() {
    const requestId = ++seekSequence, { session, message, pages } = seeking;
    if (sendToProject({ kind: "load_session_history", request_id: requestId, session_id: session, ...(pages.length ? { before: pages[0].id } : {}) }) !== "sent") return false;
    seeking.requestId = requestId;
    if (seeking.timer) win.clearTimeout(seeking.timer);
    seeking.timer = win.setTimeout(() => { if (seeking?.requestId === requestId) endSeek({ message, is: "missing" }); }, SEND_TIMEOUT_MS);
    return true;
  }
  function receiveSession(event) {
    if (!seeking || event?.kind !== "session_history" || event.request_id !== seeking.requestId) return;
    const { message, pages } = seeking, page = event.history?.conversation;
    seeking.requestId = null;
    if (!page?.conversation_id) return endSeek({ message, is: "missing" });
    if (page.conversation_id === state.read().projects[0]?.conversation?.conversation_id) {
      seeking.present = true;
      return seek();
    }
    const read = [...(pages.length ? page.older_messages ?? [] : page.messages ?? []), ...pages];
    const at = read.findIndex(({ id }) => id === message);
    if (at >= 0) return endSeek({ message, is: "earlier", messages: read.slice(Math.max(0, at - 3), at + 7) });
    const further = read.length > pages.length && page.has_older;
    seeking.pages = read;
    if (!further || !askForSession()) endSeek({ message, is: "missing" });
  }
  state.subscribe(current => current, seek);
  // The project list shows what this read already carries, and only when it
  // changed. The overall PM's own queue counts with those of the projects.
  state.subscribe(current => JSON.stringify(current.loaded ? projectNotes(queuesOf(current)) : []), notes => onProjectsChange(JSON.parse(notes)));
  // gwt takes each upload once, so what did not go is added again by itself.
  let sending = null;
  state.subscribe(current => current.pending, pending => {
    const before = sending;
    sending = pending;
    if (pending || !before?.fromComposer || !before.uploads?.length || !state.read().files.length) return;
    files.again("box", before.attachments.map(({ id }) => id));
  });
  // A message in flight is given a bounded time to be confirmed; once it is
  // settled either way, the decisions are read again.
  state.subscribe(current => current.pending?.requestId ?? null, requestId => {
    if (sendTimer) win.clearTimeout(sendTimer);
    sendTimer = null;
    if (requestId === null) {
      if (state.read().loaded) requestDecisions();
      return;
    }
    sendTimer = win.setTimeout(() => {
      sendTimer = null;
      state.update(current => withUnconfirmed(current, requestId));
    }, SEND_TIMEOUT_MS);
  });

  // The catalog says whether there is any project at all; a change to the
  // open projects is a reason to read their decisions again.
  function receiveCatalog({ open, recent }) {
    state.update(current => ({ ...current, catalogLoaded: true, hasProjects: open + recent > 0 }));
    requestDecisions();
  }

  // The catalog that follows a connection starts the first read.
  function connected() {
    state.update(current => (current.offline ? { ...current, offline: false } : current));
    if (!refreshTimer) {
      outbox.follows(true);
      refreshTimer = win.setInterval(requestDecisions, REFRESH_MS);
    }
  }

  function connectionLost() {
    if (refreshTimer) win.clearInterval(refreshTimer);
    refreshTimer = null;
    outbox.follows(false);
    for (const requestId of [...asked.keys()]) settleAsked(requestId, ({ reject }) => reject(isGone()));
    state.update(current => ({ ...(current.pending ? withUnconfirmed(current, current.pending.requestId) : current), offline: true }));
  }

  notices?.store.subscribe(current => current, () => model.update(() => shownView(state.read())));
  const container = createDetachedIslandContainer(document);
  const island = mountIsland("home-conversation", container, { store: model, actions, side });

  function dispose() {
    connectionLost();
    island.unmount();
  }

  // What a project's own page opens on: the decisions or the chat, one of its
  // messages, or one decision.
  function show(what) {
    Object.assign(route, what);
    if ("message" in what) {
      route.session = what.session ?? null;
      route.bySource = Boolean(what.bySource);
      seek();
    }
    model.update(() => shownView(state.read()));
  }

  // The draft starts with what is asked about. Nothing is sent.
  function ask(text) {
    show({ quote: { id: (route.quote?.id ?? 0) + 1, text } });
    onAskPm();
  }

  // Sent at once, without opening the chat. The talk may not be read yet.
  function tell(text) {
    const { projects, offline } = state.read();
    if (offline) return ask(text);
    sendToPm(projects.find(({ key }) => key === projectKey) ?? { key: projectKey, title: "" }, text);
  }

  return { element: container, receive, receiveSession, receiveCatalog, show, ask, tell, connected, connectionLost, pmStartRefused, dispose, actions };
}
