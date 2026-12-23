import { useLayoutEffect } from "react";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { TaskHome } from "./TaskHome.jsx";
import { TaskDecisions } from "./TaskDecisions.jsx";
import { TaskProgress } from "./TaskProgress.jsx";
import { PmThemes } from "./PmThemes.jsx";
import { PmReports } from "./PmReports.jsx";
import { PmContent } from "./PmContent.jsx";

const select = value => value;
const labels = { home: "Home", decide: "Decide", progress: "Progress", chat: "Chat", tasks: "Themes", reports: "Reports", log: "Execution log" };

export function PmChat({ store, home, decide, progress, actions, host }) {
  const model = useStoreSelector(store, select);
  const view = model?.activeView;
  const state = model?.state;
  useLayoutEffect(() => {
    if (state) host.sync(view, state.revision);
  }, [host, view, state]);
  if (!state) return null;
  const { showView, createTask, answerDecision, replyToDecision, deferDecision } = actions;
  const review = () => showView("decide");
  const workspace = view === "chat" || view === "tasks";
  return <>
    <div className="pm-chat__toolbar" role="group" aria-label="PM view">
      {Object.entries(labels).map(([key, label]) =>
        <button key={key} type="button" aria-pressed={key === view} onClick={() => showView(key)}>{label}</button>)}
    </div>
    <p className="pm-chat__notice pm-chat__terminal-status" role="status" hidden={!model.terminalUnavailable}>
      {model.terminalUnavailable && "Terminal unavailable in Works. Wait for the current PM session to connect."}
    </p>
    <div className="react-island" hidden={view !== "home"}>
      <TaskHome store={home} onCreateTask={createTask} onReviewDecisions={review} onViewProgress={() => showView("progress")} />
    </div>
    <div className="react-island" hidden={view !== "decide"}>
      <TaskDecisions store={decide} onAnswerDecision={answerDecision} onReplyInChat={replyToDecision} onDeferDecision={item => deferDecision(item)} />
    </div>
    <div className="react-island" hidden={view !== "progress"}>
      <TaskProgress store={progress} onCreateTask={createTask} onReviewDecision={review}
        onViewTaskDetails={key => { actions.onTaskDetail(key); showView("tasks"); }} onViewAllTasks={() => showView("tasks")} />
    </div>
    <PmReports state={state} hidden={view !== "reports"} attention={model.humanAttention} host={host} copyText={actions.copyText} />
    <div className="pm-chat__workspace" hidden={!workspace}>
      <Conversation model={model} actions={actions} host={host} />
      <PmThemes include={model.includeCompleted} state={state} hidden={!workspace} actions={actions} host={host} />
    </div>
  </>;
}

function Bubble({ message }) {
  const user = message.role === "user";
  const role = user ? "user" : "assistant";
  return <article className={`pm-chat__bubble pm-chat__bubble--${role}`} data-role={role}
    data-message-id={message.id} aria-label={user ? "You" : "PM"} tabIndex={user ? -1 : undefined}>
    <PmContent content={message.content} />
  </article>;
}

// A turn's first id keeps its disclosure open as later replies arrive.
function Messages({ messages }) {
  const rows = [];
  for (let start = 0; start < messages.length;) {
    let end = start + 1;
    if (messages[start].role !== "user") while (end < messages.length && messages[end].role !== "user") end++;
    const earlier = messages.slice(start, end - 1);
    if (earlier.length) {
      const key = earlier[0].id;
      rows.push(<details key={`group-${key}`} className="pm-chat__collapsed" data-group-key={key}>
        <summary className="pm-chat__collapsed-summary">{`${earlier.length} earlier message${earlier.length === 1 ? "" : "s"}`}</summary>
        {earlier.map(message => <Bubble key={message.id} message={message} />)}
      </details>);
    }
    const last = messages[end - 1];
    rows.push(<Bubble key={`message-${last.id}`} message={last} />);
    start = end;
  }
  return rows;
}

function Decision({ item, model, actions }) {
  const { pendingDecision, decisionSendError, deferNotice } = model;
  const busy = pendingDecision != null;
  const error = decisionSendError?.id === item.id ? decisionSendError.message : null;
  const status = pendingDecision?.id === item.id && pendingDecision.action === "answer" ? "Sending answer…"
    : deferNotice?.id === item.id ? deferNotice.message : "";
  return <article className="pm-chat__bubble pm-chat__bubble--assistant pm-chat__decision"
    data-decision-id={item.id} data-decision-waiting="" aria-label="PM decision">
    <p className="pm-chat__decision-meta">{item.deferred ? "Decision waiting · Deferred" : "Decision waiting"}</p>
    <div className="pm-chat__decision-text">{actions.decisionMessageLines(item).map((line, i) => <p key={i}>{line}</p>)}</div>
    <div className="pm-chat__decision-controls">
      <p role="status" tabIndex={-1}>{status}</p>
      <p className="pm-chat__decision-error" role="alert" hidden={!error}>{error}</p>
      <p hidden={!error}>Choose an option to try again.</p>
      <div className="pm-chat__decision-options">
        {item.options?.map((option, i) => <button type="button" className="pm-chat__decision-option" key={i}
          disabled={busy} onClick={() => actions.answerDecision(item, i)}>{`${i + 1}. ${option}`}</button>)}
        <button type="button" disabled={busy} onClick={() => actions.replyToDecision(item)}>Other: write a reply</button>
        <button type="button" disabled={busy} onClick={() => actions.deferDecision(item, true)}>Decide later</button>
      </div>
    </div>
  </article>;
}

function Conversation({ model, actions, host }) {
  const { state: { conversation, chatSend, sessionId }, missingMessage, pending, reply, decisionSendError } = model;
  const messages = conversation?.availability === "ready" ? conversation.messages : [];
  const notice = !conversation ? "Loading PM conversation…"
    : conversation.availability !== "ready" ? conversation.detail || "The PM conversation is unavailable."
    : messages.length ? "" : "No conversation yet. Send a message to PM below.";
  const error = reply && decisionSendError?.id === reply.id ? decisionSendError.message
    : chatSend?.status === "failed" ? chatSend.error : null;
  return <section className="pm-chat__chat" aria-label="PM conversation" hidden={model.activeView !== "chat"}>
    <div className="pm-chat__toolbar"><button type="button" onClick={actions.openTerminal}>Open terminal in Works</button></div>
    <p className="pm-chat__notice" role="status" hidden={!notice}>{notice}</p>
    <p className="pm-chat__notice" role="status" data-pm-message-target-notice="" hidden={!missingMessage}>
      {missingMessage && "The message this theme came from is no longer in the conversation shown here. The theme's GitHub Issue keeps what was recorded."}
    </p>
    <div ref={host.log} className="pm-chat__conversation" role="log" aria-label="PM conversation messages">
      <Messages key={sessionId} messages={messages} />
      {model.items.map(item => <Decision key={item.id} item={item} model={model} actions={actions} />)}
    </div>
    <form className="pm-chat__composer" aria-label="Message PM" onSubmit={actions.submitDraft}>
      <div className="pm-chat__reply-target" hidden={!reply}>
        <span className="pm-chat__reply-target-label">{reply && `Replying to: ${reply.question}`}</span>
        <button type="button" onClick={actions.clearReplyTarget}>Cancel reply</button>
      </div>
      <textarea className="pm-chat__draft" ref={host.input} aria-label="Message to PM" rows={2}
        placeholder="Message PM (Enter to send, Shift+Enter for a new line)"
        readOnly={pending} onInput={actions.draftChanged} onKeyDown={actions.draftKeydown} />
      <button type="submit" disabled={pending || !model.hasDraft}>Send</button>
      <p className="pm-chat__composer-status" aria-live="polite">
        {pending ? "Sending…" : error ? `Not sent: ${String(error).replace(/[.\s]+$/, "")}. Your message is kept.` : ""}
      </p>
    </form>
  </section>;
}
