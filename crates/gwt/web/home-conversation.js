import { uploadAttachmentFile } from "./attachment-upload.js";
import { projectDisplayName } from "./project-page-metadata.js";
import { createUiStateStore } from "./ui-state-store.js";
import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";
import { decisionItemFromQueue, decisionMessageLines } from "./pm-chat.js";
import { HUB_DECISIONS_URL_PATH } from "./frontend-route.js";
import { agentAvatar } from "./agent-avatar.js";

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
// the chosen project (`sendToPm`). The waiting count is the sum of the
// queues' own counts, the same number the header and the Decide screen show.
//
// A topic is settled here once the queue confirmed its answer. Nothing about
// a settled topic is stored: after a reload the queue is the only source.

// Every string Home shows that depends on its state.
const COPY = {
  pmName: "Project Manager",
  pmRole: "Your PM",
  waiting: count => `${count} decision${count === 1 ? "" : "s"} waiting`,
  noneWaiting: "No decisions waiting",
  loading: "Checking what needs you…",
  greeting: {
    noProjects: "Hello. There are no projects yet. Open your first project and I will tell you here when something needs you.",
    noneOpen: "No project is open right now. Open one from Projects and I will tell you here when something needs you.",
    waiting: count => `${count === 1 ? "One decision is" : `${count} decisions are`} waiting for you. `
      + "Answer with the buttons in each message, or reply from the box below. "
      + "Project details stay on each project's page.",
    clear: "Nothing needs a decision right now. Send me a message from the box below whenever you want something done.",
  },
  sending: "Sending…",
  deferring: "Moving to the end of the queue…",
  deferred: "Kept waiting. Nothing was decided.",
  delivered: project => `Delivered to the Project Manager of ${project}.`,
  notConfirmed: "Delivery was not confirmed. The request may have reached the project. Check the project before trying again.",
  disconnected: "Home is not connected. The request was not sent. Reconnect, then try again.",
  refused: "Not sent: The Project Manager did not accept the message. Open the project and check the conversation before trying again.",
  noManager: "Not sent: No Project Manager is running for this project. Open the project, then try again.",
  closed: "This decision is no longer open. Your answer was not recorded. Check the outcome in the project.",
  answerRefused: "The project rejected the answer. The decision may still be waiting. Check it in the project before trying again.",
  deferRefused: "The decision was not deferred. The queue order may be out of date. Check the decision in the project.",
  loadFailed: project => `Decisions for ${project} could not be read. This list may be incomplete. Open the project to check for waiting decisions.`,
};

const SEND_TIMEOUT_MS = 15_000;
// A provider can fail without leaving a native message or a session status.
const REPLY_WAIT_MS = 120_000;
const REFRESH_MS = 5_000;

const topicId = (projectKey, decisionId) => `${projectKey}:${decisionId}`;
const isoTime = ms => new Date(ms).toISOString();

const EMPTY_STATE = Object.freeze({
  pm: null,
  catalogLoaded: false, hasProjects: false, loaded: false, appliedRequest: 0, projects: [],
  settled: [], hidden: [], sent: [], sentCount: 0,
  pending: null, failure: null, replyTo: null,
});

// What a decisions snapshot changes. It keeps each queue as delivered; the
// view below reads them.
function withDecisions(state, event) {
  if (!Number.isSafeInteger(event.request_id) || event.request_id <= state.appliedRequest) return state;
  const priorProjects = new Map(state.projects.map(project => [project.key, project]));
  const projects = (event.projects || []).map((project, index) => {
    const name = projectDisplayName(project, "");
    return {
      key: project.project_key, title: name || `Untitled project ${index + 1}`, mentionable: Boolean(name),
      pmAvailable: Boolean(project.pm_available), pmInterrupted: Boolean(project.pm_interrupted), error: project.error || null,
      decisions: project.decisions || [], waitingCount: project.waiting_count,
      conversation: project.conversation,
      ...conversationHistory(priorProjects.get(project.project_key), project.conversation),
    };
  });
  // A rejected worker reply has queues with errors but no fresh PM view.
  const pm = event.pm === undefined ? state.pm : event.pm;
  return withProjects({
    ...state, pm, loaded: true, appliedRequest: event.request_id,
    sent: reconcileSent(state.sent, projects),
  }, projects);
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

function withProjects(state, projects) {
  const live = new Set(projects.flatMap(project => project.decisions.map(item => topicId(project.key, item.id))));
  return { ...state, projects, replyTo: live.has(state.replyTo) ? state.replyTo : null };
}

// What the queue's reply to an answer or a deferral changes. The reply
// carries that project's queue as it stands after the operation.
function withDecisionResult(state, event) {
  const pending = state.pending;
  if (!pending?.decisionId || pending.requestId !== event.request_id) return state;
  const queue = event.decisions;
  const next = queue ? withProjects(state, state.projects.map(project => project.key !== pending.projectKey ? project
    : { ...project, decisions: queue.items || [], waitingCount: queue.waiting_count })) : state;
  if (!event.ok) {
    return { ...next, pending: null, failure: { topicId: pending.topicId,
      message: pending.defer ? COPY.deferRefused : /no longer open/i.test(event.error) ? COPY.closed : COPY.answerRefused } };
  }
  if (pending.defer) return { ...next, pending: null, failure: null };
  return {
    ...next, pending: null, failure: null,
    sentCount: state.sentCount + (pending.fromComposer ? 1 : 0),
    replyTo: next.replyTo === pending.topicId ? null : next.replyTo,
    settled: [...state.settled, {
      id: pending.topicId, project: pending.project, subject: pending.subject,
      lines: pending.lines, answer: pending.answer, answeredAt: Date.now(),
    }],
  };
}

function reconcileSent(sent, projects) {
  const claimed = sent.filter(receipt => receipt.nativeId)
    .map(receipt => topicId(receipt.projectKey, receipt.nativeId));
  return sent.map(receipt => {
    const project = projects.find(candidate => candidate.key === receipt.projectKey);
    const messages = project?.conversation?.messages || [];
    const native = receipt.nativeId ? null : messages.find(item =>
      item.role === "user" && matchesSentText(item.text, receipt.text, receipt.attachments)
      && !receipt.previousIds.includes(item.id) && !claimed.includes(topicId(receipt.projectKey, item.id)));
    if (native) claimed.push(topicId(receipt.projectKey, native.id));
    const nativeId = receipt.nativeId ?? native?.id;
    const index = messages.findIndex(item => item.id === nativeId);
    const next = index === -1 ? null : messages.slice(index + 1).find(item =>
      item.role === "user" || (item.role === "assistant" && String(item.text ?? "").trim()));
    const availability = project?.conversation?.availability;
    const waitingForReply = receipt.waitingForReply && project?.pmAvailable && !project.pmInterrupted
      && availability !== "unsupported" && availability !== "unavailable" && !next;
    return { ...receipt, nativeId, waitingForReply };
  });
}

function matchesSentText(nativeText, text, attachments) {
  if (!attachments?.length) return nativeText === text;
  if (!nativeText.startsWith(`${text}\n\n`)) return false;
  const suffix = nativeText.slice(text.length + 2);
  if (!/^Files?: (?:\[)?"/.test(suffix)) return false;
  return attachments.every(({ uploadPathPrefix }) => suffix.includes(uploadPathPrefix));
}

// What the outcome of the message to a PM changes: a refusal says why.
function withSendResult(state, requestId, ok, error) {
  const pending = state.pending;
  if (!pending || pending.decisionId || pending.requestId !== requestId) return state;
  if (!ok) {
    const message = /^No Project Manager is running for this project\./.test(error) ? COPY.noManager : COPY.refused;
    return { ...state, pending: null, failure: { topicId: null, message } };
  }
  const receipt = {
    id: `sent-${requestId}`, projectKey: pending.projectKey, project: pending.project,
    text: pending.answer, attachments: pending.attachments, at: Date.now(), previousIds: pending.previousIds, waitingForReply: true,
  };
  return {
    ...state, pending: null, failure: null, sentCount: state.sentCount + 1,
    sent: reconcileSent([...state.sent, receipt], state.projects),
  };
}

// A request in flight that was never confirmed, whichever kind it is.
function withUnconfirmed(state, requestId) {
  const pending = state.pending;
  if (!pending || pending.requestId !== requestId) return state;
  return { ...state, pending: null, failure: { topicId: pending.topicId, message: COPY.notConfirmed } };
}

function decisionsOf(state) {
  return state.projects.flatMap(project => project.decisions.map(queued => {
    const item = decisionItemFromQueue(queued);
    return { id: topicId(project.key, item.id), project, item };
  }));
}

// The model the React surface renders, derived from the conversation state.
function homeConversationView(state, route) {
  const settled = new Set(state.settled.map(entry => entry.id));
  const projects = state.projects.map(project => ({
    key: project.key, title: project.title, mentionable: project.mentionable, pmAvailable: project.pmAvailable,
  }));
  const pending = state.pending;
  const waiting = decisionsOf(state)
    .filter(({ id }) => !settled.has(id) && !state.hidden.includes(id))
    .map(({ id, project, item }) => {
      const deferred = item.deferred;
      return {
        id, kind: "decision", projectKey: project.key, project: project.title,
        subject: item.question, createdAt: item.createdAt, lines: decisionMessageLines(item),
        options: item.options || [], recommended: item.options ? item.options.indexOf(item.recommendation) : -1,
        deferred,
        status: pending?.topicId === id ? (pending.defer ? COPY.deferring : COPY.sending) : deferred ? COPY.deferred : "",
        error: state.failure?.topicId === id ? state.failure.message : "",
      };
    });
  const messages = state.sent.filter(message => !message.nativeId).map(message => ({
    id: message.id, kind: "message", projectKey: message.projectKey, project: message.project,
    createdAt: isoTime(message.at), lines: [message.text], attachments: message.attachments, status: COPY.delivered(message.project),
  }));
  const replyWaiting = [
    ...state.sent.filter(message => message.waitingForReply).map(message => `reply-${message.id}`),
    ...(pending && !pending.decisionId ? [`reply-sent-${pending.requestId}`] : []),
  ].map(id => ({ id, kind: "reply-waiting" }));
  // Oldest at the top, newest at the bottom (design item 230).
  const sentByNativeId = new Map(state.sent.filter(message => message.nativeId)
    .map(message => [topicId(message.projectKey, message.nativeId), message]));
  const history = [], recent = [...waiting, ...messages];
  for (const project of state.projects) {
    let sentAt;
    for (const message of project.history) {
      const id = topicId(project.key, message.id);
      if (message.role === "user") sentAt = sentByNativeId.get(id)?.at;
      const receipt = sentByNativeId.get(id);
      const topic = { id, kind: message.role === "assistant" ? "pm-message" : "message",
        textTree: message.role === "assistant" ? message.text_tree : undefined,
        project: project.title, lines: [receipt?.text ?? message.text], attachments: receipt?.attachments };
      // Keep a submitted turn at its delivery position when native history
      // replaces the optimistic user message and the reply starts.
      if (message.timestamp) recent.push({ ...topic, sortAt: message.timestamp });
      else if (sentAt !== undefined) recent.push({ ...topic, sortAt: isoTime(sentAt) });
      else history.push(topic);
    }
  }
  const topics = route.decisions ? waiting : [...history, ...recent
    .sort((a, b) => (a.sortAt ?? a.createdAt ?? "").localeCompare(b.sortAt ?? b.createdAt ?? "")), ...replyWaiting];
  // Issue #7742 AC-4: the queues' own waiting counts, never a recount of the
  // topics drawn here.
  const complete = state.loaded && state.projects.every(project =>
    !project.error && Number.isSafeInteger(project.waitingCount) && project.waitingCount >= 0);
  const count = complete ? state.projects.reduce((sum, project) => sum + project.waitingCount, 0) : null;
  const notices = state.projects.filter(project => project.error)
    .map(project => COPY.loadFailed(project.title === project.key ? "this project" : project.title));
  // A refreshed queue can remove the card that would otherwise carry this error.
  if (state.failure?.topicId && !topics.some(topic => topic.id === state.failure.topicId)) {
    notices.push(state.failure.message);
  }
  // The readable part of an incomplete count, shown as a minimum.
  const atLeast = state.projects.reduce((sum, project) => sum
    + (!project.error && Number.isSafeInteger(project.waitingCount) && project.waitingCount > 0 ? project.waitingCount : 0), 0);
  const greeting = !state.catalogLoaded || !state.loaded ? COPY.loading
    : !state.hasProjects ? COPY.greeting.noProjects
      : !projects.length ? COPY.greeting.noneOpen
        : count == null ? "Some decisions could not be checked."
          : count ? COPY.greeting.waiting(count) : COPY.greeting.clear;
  const replyTo = waiting.find(topic => topic.id === state.replyTo) ?? null;
  return {
    pm: { name: state.pm?.name || COPY.pmName, role: COPY.pmRole,
      avatar: agentAvatar(state.pm || { name: COPY.pmName }) },
    // The entries that add a project are offered while there is none.
    guide: state.catalogLoaded && !state.hasProjects,
    noneOpen: state.catalogLoaded && state.loaded && state.hasProjects && !projects.length,
    waiting: count,
    waitingAtLeast: atLeast,
    waitingLabel: !state.loaded ? "Loading decisions…" : count == null ? "Decision count unavailable"
      : count ? COPY.waiting(count) : COPY.noneWaiting,
    // The first decision down the timeline that has not been put off.
    firstWaitingId: (topics.find(topic => topic.kind === "decision" && !topic.deferred)
      ?? topics.find(topic => topic.kind === "decision"))?.id ?? null,
    greeting,
    notices,
    resolved: state.settled.filter(entry => !state.hidden.includes(entry.id))
      .map(entry => ({ ...entry, answeredAt: isoTime(entry.answeredAt) })),
    topics,
    hasOlder: state.projects.some(project => project.hasOlder),
    decisionsOnly: route.decisions,
    decisionsUrl: !route.decisions && count > 0 ? HUB_DECISIONS_URL_PATH : null,
    initialMessage: route.project && route.message ? topicId(route.project, route.message) : null,
    busy: Boolean(pending),
    composer: {
      replyTo: replyTo && { id: replyTo.id, subject: replyTo.subject, projectKey: replyTo.projectKey, project: replyTo.project },
      projects,
      status: pending?.fromComposer ? COPY.sending : "",
      error: state.failure && !state.failure.topicId ? state.failure.message : "",
      // Counts the composer messages confirmed delivered, so the surface
      // clears exactly the draft that was sent.
      sentCount: state.sentCount,
    },
  };
}

export function createHomeConversation({
  document, window: win, send, onPmChange = () => {}, onOpenFolder = () => {}, onClone = () => {},
  onOpenProjects = () => {}, onOpenTasks = () => {}, scheduleFrame,
}) {
  const state = createUiStateStore(EMPTY_STATE);
  const query = new URL(win.location.href).searchParams;
  const route = { decisions: query.get("view") === "decisions", project: query.get("project"), message: query.get("message") };
  const model = createUiStateStore(homeConversationView(EMPTY_STATE, route), { scheduleFrame });
  let requestSequence = 0;
  let sendTimer = null;
  let refreshTimer = null;
  let lastPm = null;
  let historyRequest = null;

  // The one read of the decisions Home shows.
  function requestDecisions() {
    if (!historyRequest) send({ kind: "load_home_conversation", request_id: ++requestSequence });
  }

  // The one send of a message to the PM of a project. The pane input path
  // pastes the body and submits it on its own carriage return.
  function sendToPm(pending) {
    return issue(pending, requestId => ({ kind: "home_pm_send", project_key: pending.projectKey,
      text: `${pending.answer}\r`, request_id: requestId,
      ...(pending.uploads?.length ? { attachments: pending.uploads } : {}) }));
  }

  // The one queue operation of a decision: an answer, or "decide later".
  function sendDecision(pending) {
    return issue(pending, requestId => (pending.defer
      ? { kind: "home_defer_decision", project_key: pending.projectKey, decision_id: pending.decisionId, request_id: requestId }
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

  function decision(id) {
    return decisionsOf(state.read()).find(candidate => candidate.id === id) ?? null;
  }

  function answer(id, text, optionIndex, fromComposer) {
    const found = decision(id);
    if (!found || state.read().settled.some(entry => entry.id === id)) return false;
    return sendDecision({
      topicId: id, decisionId: found.item.id, projectKey: found.project.key, project: found.project.title,
      subject: found.item.question, lines: decisionMessageLines(found.item), fromComposer,
      answer: optionIndex == null ? text : `${optionIndex + 1}. ${text}`,
    });
  }

  const actions = {
    loadOlder() {
      if (historyRequest) return false;
      const history = Object.fromEntries(state.read().projects
        .filter(project => project.hasOlder && project.history.length)
        .map(project => [project.key, project.history[0].id]));
      if (!Object.keys(history).length) return false;
      const requestId = ++requestSequence;
      if (send({ kind: "load_home_conversation", request_id: requestId, history }) !== "sent") return false;
      historyRequest = requestId;
      win.setTimeout(() => { if (historyRequest === requestId) historyRequest = null; }, SEND_TIMEOUT_MS);
      return true;
    },

    answer(id, optionIndex) {
      const option = decision(id)?.item.options?.[optionIndex];
      if (option != null) answer(id, option, optionIndex, false);
    },
    // Deferring is not an answer: the queue moves the decision to its tail,
    // where it keeps waiting and keeps counting.
    defer(id) {
      const found = decision(id);
      if (found) sendDecision({ topicId: id, decisionId: found.item.id, projectKey: found.project.key, defer: true });
    },
    reply(id) {
      if (decision(id)) state.update(current => ({ ...current, replyTo: id }));
    },
    clearReply() {
      state.update(current => ({ ...current, replyTo: null }));
    },
    // From the composer: an answer to the reply target, or a new message to
    // the PM of the chosen project.
    uploadAttachment: uploadAttachmentFile,
    submit(text, projectKey, attachments = [], uploads = []) {
      const body = String(text ?? "").trim();
      const current = state.read();
      if (!body || current.pending) return false;
      if (current.replyTo && decision(current.replyTo)) {
        if (attachments.length) return false;
        return answer(current.replyTo, body, null, true);
      }
      const project = current.projects.find(candidate => candidate.key === projectKey);
      if (!project) return false;
      const sentAttachments = attachments.map(({ file, id, preview }, index) => ({
        name: file.name, id, preview,
        uploadPathPrefix: `".gwt/drop-files/${uploads[index].upload_id.replaceAll("-", "")}-`,
      }));
      const previousIds = (project.conversation?.messages || [])
        .filter(message => message.role === "user" && matchesSentText(message.text, body, sentAttachments)).map(message => message.id);
      return sendToPm({
        topicId: null, projectKey: project.key, project: project.title,
        answer: body, fromComposer: true, previousIds, attachments: sentAttachments, uploads,
      });
    },
    deleteTopic(id) {
      state.update(current => ({ ...current, hidden: [...current.hidden.filter(other => other !== id), id] }));
    },
    openFolder: () => onOpenFolder(),
    importFromGitHub: () => onClone("search"),
    clone: () => onClone("url"),
    openProjects: () => onOpenProjects(),
    openTasks: () => onOpenTasks(),
  };

  // A receive only commits state; everything that follows from it is below.
  function receive(event) {
    if (event?.kind === "home_conversation") {
      if (event.request_id === historyRequest) historyRequest = null;
      state.update(current => withDecisions(current, event));
      return true;
    }
    if (event?.kind === "pane_send_result") {
      state.update(current => withSendResult(current, event.request_id, Boolean(event.ok), event.error));
      return true;
    }
    if (event?.kind === "decision_result") {
      state.update(current => withDecisionResult(current, event));
      return true;
    }
    return false;
  }

  state.subscribe(current => current, current => {
    const view = homeConversationView(current, route);
    const shown = model.read();
    const waitingChanged = view.waiting !== shown.waiting || view.waitingAtLeast !== shown.waitingAtLeast;
    model.update(() => view);
    if (waitingChanged || current.pm !== lastPm) {
      lastPm = current.pm;
      onPmChange({ name: current.pm?.name, avatar: current.pm?.avatar,
        decisions: view.waiting, decisionsAtLeast: view.waitingAtLeast });
    }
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
    if (!refreshTimer) refreshTimer = win.setInterval(() => {
      state.update(current => {
        const now = Date.now();
        if (!current.sent.some(receipt => receipt.waitingForReply && now - receipt.at >= REPLY_WAIT_MS)) return current;
        return { ...current, sent: current.sent.map(receipt => now - receipt.at >= REPLY_WAIT_MS
          ? { ...receipt, waitingForReply: false } : receipt) };
      });
      requestDecisions();
    }, REFRESH_MS);
  }

  function connectionLost() {
    if (refreshTimer) win.clearInterval(refreshTimer);
    refreshTimer = null;
    state.update(current => {
      const next = current.pending ? withUnconfirmed(current, current.pending.requestId) : current;
      if (!next.sent.some(receipt => receipt.waitingForReply)) return next;
      return { ...next, sent: next.sent.map(receipt => ({ ...receipt, waitingForReply: false })) };
    });
  }

  const container = createDetachedIslandContainer(document);
  const island = mountIsland("home-conversation", container, { store: model, actions });

  function dispose() {
    connectionLost();
    island.unmount();
  }

  return { element: container, receive, receiveCatalog, connected, connectionLost, dispose, actions };
}
