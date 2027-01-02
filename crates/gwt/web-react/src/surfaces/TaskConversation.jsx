import { ThemeKind } from "../components/ThemeKind.jsx";
import { memo, useEffect, useLayoutEffect, useRef, useState } from "react";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { MarkdownTree } from "../hosts/MarkdownTree.jsx";
import { TerminalKeys } from "../components/TerminalKeys.jsx";
import { TerminalHost } from "../hosts/TerminalHost.jsx";
import { followEnd, restoreScrollAnchor, scrollToEnd, scrollToTopOf } from "../hosts/scroll.js";
import { Site } from "../components/Site.jsx";
import { TaskMark } from "../components/TaskMark.jsx";
import { SessionFacts } from "../components/SessionFacts.jsx";
import { AttachButton, ComposerFiles, SentFiles } from "../components/ComposerFiles.jsx";
import { AgentQuestion } from "../components/AgentQuestion.jsx";
import { MergedChecks } from "../components/MergedChecks.jsx";
import { NoteReply } from "../components/NoteReply.jsx";
import { QueuePlace } from "../components/QueuePlace.jsx";
import { focusAtEnd, focusElement } from "../hosts/focus.js";
import { sendsOnEnter } from "../hosts/keys.js";
import { useFileDrop } from "../hosts/useFileDrop.js";
import { useSlidingMark } from "../hosts/useSlidingMark.js";
import { useSteadyPress } from "../hosts/useSteadyPress.js";
import { Answer } from "./NeedsYou.jsx";
import { localTimeLabel, relativeTimeLabel } from "./time-labels.js";
import { PixelIcon } from "../components/Pixel.jsx";

// One task's screen: the conversation with its agents opens first, what they
// did is folded into one line between the messages, and the raw terminal is
// one tab away. A task that could not start stands on the same screen with
// its reason. The host module `task-conversation.js` derives the whole view.
const selectView = view => view;
const EMPTY_ACTIONS = Object.freeze({});

const MARKS = { starting: "running", running: "running", waiting: "waiting", error: "error", interrupted: "error", stopped: "stopped", exited: "stopped", idle: "idle", ready: "idle", done: "done", queued: "queued" };
const TABS = { conversation: "Conversation", terminal: "Terminal" };
const NOTES = { decision: "Decided", handover: "Handed over", question: "Checking", resolved: "Answered", escalated: "Passed on for a decision", withdrawn: "Withdrawn",
  disagreement: "Agents disagree", stalled: "Stuck", settled: "Settled",
  agreed: "Agreed", one_agent: "Said by one agent", disputed: "Agents disagree", replaced: "Replaced",
  finding: "Found", blocked: "Blocked", notice: "Notice" };
const STEP_KINDS = { shell: "Command", read: "Read", edit: "Change", search: "Search", web: "Web", agent: "Agent", other: "Step" };
const STEP_STATES = { open: "Running", failed: "Failed", done: "" };
const LAUNCH_STAGES = {
  queued: "Waiting to start", worktree: "Preparing the worktree", docker_check: "Checking Docker", docker_image: "Preparing the container image",
  docker_service: "Starting the Docker service", configuration: "Configuring the work", agent_start: "Starting the agent",
};
const BLOCKED = {
  loading: "Reading the conversation…",
  unread: "The conversation could not be read, so nothing can be sent yet.",
  question: "Answer the question above first.",
  running: "This agent is running. Its state is being read again.",
  project_manager: "Write to the Project Manager in its own conversation.",
  no_conversation: "This agent left no conversation to go on from. Start the task again instead.",
  place_missing: "The worktree and the branch of this agent no longer exist. Start the task again instead.",
};

const plural = (count, one) => `${count} ${one}${count === 1 ? "" : "s"}`;
function lasted(from, to) {
  const minutes = Math.round((Date.parse(to) - Date.parse(from)) / 60_000);
  return minutes >= 1 ? `${minutes} min` : "";
}

function Time({ iso }) {
  const label = relativeTimeLabel(iso);
  return label ? <time dateTime={iso} title={localTimeLabel(iso) ?? undefined}>{label}</time> : null;
}

const Status = ({ session }) => (
  <span className="task-talk__status" data-state={session.state}><TaskMark state={MARKS[session.state] ?? "idle"} />{session.stateLabel}</span>
);

function Words({ message }) {
  return message.text_tree?.length ? <MarkdownTree nodes={message.text_tree} fallback={message.text} />
    : <p className="task-talk__plain">{message.text}</p>;
}

// A line that opens. What it holds is only drawn while it is open.
function Fold({ className = "", open, onToggle, label, children, ...line }) {
  return (
    <div className={`task-talk__fold ${className}`} {...line}>
      <button type="button" className="task-talk__line" aria-expanded={open} onClick={onToggle}>
        {label}<span className="task-talk__mark" aria-hidden="true">{open ? "▴" : "▾"}</span>
      </button>
      {open ? <div className="task-talk__inside">{children}</div> : null}
    </div>
  );
}
function OwnFold({ children, ...props }) {
  const [open, setOpen] = useState(false);
  return <Fold {...props} open={open} onToggle={() => setOpen(!open)}>{children}</Fold>;
}

function Step({ step }) {
  const label = <>
    <span className="task-talk__kind">{STEP_KINDS[step.kind] ?? STEP_KINDS.other}</span>
    <code className="task-talk__title" title={step.title || step.tool}>{step.title || step.tool}</code>
    {STEP_STATES[step.state] ? <span className="task-talk__state">{STEP_STATES[step.state]}</span> : null}
  </>;
  if (!step.input && !step.output) return <li data-step-state={step.state}><div className="task-talk__line">{label}</div></li>;
  return (
    <li data-step-state={step.state}>
      <OwnFold label={label}>
        {step.input ? <pre tabIndex={0} aria-label="What was asked">{step.input}</pre> : null}
        {step.output ? <pre tabIndex={0} aria-label="What came back">{step.output}</pre> : null}
      </OwnFold>
    </li>
  );
}

// What a run of steps came to, by what a person asks of it.
const workedOn = ({ commands, changed_files: changed, read_files: read }) => [commands && plural(commands, "command"),
  changed && `${plural(changed, "file")} changed`, read && `${plural(read, "file")} read`].filter(Boolean).join(" · ");

function Work({ item, several, actions }) {
  const { row, details, live, agent, sessionId } = item;
  const label = <>
    {live ? <TaskMark state="running" /> : null}<b>{several && agent ? `${agent.name}: ` : ""}{live ? "Working" : "Work"} · {plural(row.steps, "step")}</b>
    {workedOn(row) ? <span data-worked-on="">{workedOn(row)}</span> : null}
    {row.latest ? <code className="task-talk__title" title={row.latest.title || row.latest.tool}>{row.latest.title || row.latest.tool}</code> : null}
    {row.failed ? <span className="task-talk__state">{row.failed} failed</span> : null}
    {!live && lasted(row.started_at, row.ended_at) ? <span>{lasted(row.started_at, row.ended_at)}</span> : null}
  </>;
  return (
    <Fold className="task-talk__work" data-work={row.id} data-live={live || undefined} label={label}
      open={Boolean(details)} onToggle={() => actions.toggleWork(sessionId, row.id)}>
      {details?.hasOlder ? <button type="button" className="text-button" data-action="older-steps" disabled={details.loading}
        onClick={() => actions.loadOlderSteps(sessionId, row.id)}>Show earlier steps</button> : null}
      {details?.steps.length ? <ol className="task-talk__steps">{details.steps.map(step => <Step key={step.id} step={step} />)}</ol>
        : details?.loading ? <p role="status">Reading the steps…</p> : null}
      {details?.error ? <p className="task-talk__error" role="alert">{details.error}</p> : null}
      <button type="button" className="text-button" data-action="see-terminal" onClick={() => actions.showTerminal(sessionId)}>See it in the terminal</button>
    </Fold>
  );
}

// Who speaks is the tool, so the mark only says that it is not a person.
const ToolMark = () => <span className="task-talk__mark" aria-hidden="true"><PixelIcon name="prompt" /></span>;

// What a person sent: their words, and the files that went with them by name.
function Said({ attached, children }) {
  return <>
    {!attached ? <div className="task-talk__words">{children}</div>
      : attached.text ? <div className="task-talk__words"><p className="task-talk__plain">{attached.text}</p></div> : null}
    {attached ? <SentFiles files={attached.files} /> : null}
  </>;
}

function Message({ item, several }) {
  const { message, agent, kind, continued } = item;
  const mine = kind === "person";
  return (
    <article className={`task-talk__message task-talk__message--${mine ? "me" : "agent"}`} data-message={message.id} data-continued={continued || undefined}>
      {mine ? null : <ToolMark />}
      <div className="task-talk__said">
        <p className="task-talk__who">
          <b>{mine ? "You" : agent.name}</b>
          {several && mine ? <span>to {agent.name}</span> : null}
          <Time iso={message.timestamp} />
        </p>
        <Said attached={item.attached}><Words message={message} /></Said>
      </div>
    </article>
  );
}

const NO_REPLY = Object.freeze({ text: "", sending: false, error: "" });
function Note({ note, actions }) {
  const [reply, setReply] = useState(NO_REPLY);
  const send = async text => {
    setReply(current => ({ ...current, sending: true, error: "" }));
    const error = await actions.replyTo(note.id, text);
    setReply(error ? { text, sending: false, error } : NO_REPLY);
  };
  const label = <><b>{NOTES[note.kind] ?? NOTES.notice}</b><span className="task-talk__title">{note.title || said(note.text)}</span><Time iso={note.at} /></>;
  return (
    <OwnFold className="task-talk__note" data-note={note.id} label={label}>
      {[note, ...(note.replies || [])].map((part, index) => (
        <div className="task-talk__reply" key={index}>
          <p className="task-talk__who"><b>{part.author}</b><Time iso={part.at} />{part.unsent ? <span data-unsent="">{part.unsent}</span> : null}</p>
          <Words message={part} />
          {index === 0 && note.checks?.length ? <ul className="task-talk__checks" data-checks="">{note.checks.map(line => <li key={line}>{line}</li>)}</ul> : null}
        </div>
      ))}
      {actions.replyTo ? <NoteReply state={reply} onChange={text => setReply(current => ({ ...current, text, error: "" }))} onSend={send} /> : null}
    </OwnFold>
  );
}
const said = text => String(text ?? "").replace(/\s+/g, " ").trim();

// The host keeps the object of a line that did not change, so a new message
// redraws that message alone.
const Item = memo(function Item({ item, several, actions }) {
  if (item.kind === "work") return <Work item={item} several={several} actions={actions} />;
  if (item.kind === "answer") {
    const { given } = item;
    return <div className="task-talk__answered" data-given={given.id}><p>{given.question}
      <small>{given.by === "user" ? "Your answer" : given.by === "pm" ? "The Project Manager answered" : "Answered"}: {String(given.answer).replace(/^\d+\. /, "")}</small></p><Time iso={given.at} /></div>;
  }
  if (item.kind === "note") return <Note note={item.note} actions={actions} />;
  if (item.kind === "brief") {
    return <OwnFold className="task-talk__note" data-message={item.message.id}
      label={<><b>gwt started this agent</b>{several && item.agent ? <span>{item.agent.name}</span> : null}<Time iso={item.message.timestamp} /></>}>
      <Words message={item.message} /></OwnFold>;
  }
  if (item.kind === "sent") {
    return <article className="task-talk__message task-talk__message--me" data-sent=""><div className="task-talk__said">
      <p className="task-talk__who"><b>You</b><span>Sent</span></p><Said attached={item.attached}><p className="task-talk__plain">{item.text}</p></Said></div></article>;
  }
  return <Message item={item} several={several} />;
});

function Launch({ session }) {
  const { launch } = session;
  // The container's stages stand there only for a start that has them.
  const docker = launch.stage?.startsWith("docker_");
  const stages = Object.keys(LAUNCH_STAGES).filter(stage => docker || !stage.startsWith("docker_"));
  const at = stages.indexOf(launch.stage);
  return <section className="task-talk__launch" role="status" data-launch-stage={launch.stage}>
    <p><b>{session.name} is starting</b><span>{LAUNCH_STAGES[launch.stage] ?? "Starting"}…</span></p>
    {at < 0 ? null : <ol className="task-talk__stages" aria-label="The steps of the start">{stages.map((stage, index) => (
      <li key={stage} data-stage-state={index < at ? "done" : index === at ? "now" : "next"} aria-current={index === at ? "step" : undefined}>
        {index < at ? "✓ " : ""}{LAUNCH_STAGES[stage]}</li>))}</ol>}
  </section>;
}

// Its tool runs, but nothing told gwt that it started, so gwt cannot follow it.
function Unheard({ session, actions, askToStop }) {
  return (
    <section className="task-talk__waits" role="status" aria-label={`${session.name} has not reported its start`} data-unheard={session.unheard.cause}>
      <h2>{session.name} has not reported yet</h2>
      <p>{session.tool} runs, but it has not told gwt that it started, so gwt cannot follow its work.</p>
      <p>{session.unheard.reason}</p>
      <div>
        <button type="button" className="wizard-button is-compact" data-action="unheard-terminal" onClick={() => actions.showTerminal(session.id)}>See its terminal</button>
        {session.unheard.cause === "busy" ? null : <button type="button" className="wizard-button is-compact" data-action="unheard-stop" onClick={() => askToStop(session.id)}>Stop…</button>}
      </div>
    </section>
  );
}

const Typing = ({ agent }) => (
  <article className="task-talk__message task-talk__message--agent" role="status" aria-label={`${agent.name} is answering`} data-typing="">
    <ToolMark /><div className="task-talk__said"><div className="task-talk__words"><span className="gwt-home__dots" aria-hidden="true"><i /><i /><i /></span></div></div>
  </article>
);

function Failure({ failure, actions }) {
  const facts = [["Next try", failure.nextAt ? <>{localTimeLabel(failure.nextAt)}{failure.automatic ? " (starts by itself)" : ""}</> : failure.automatic === false ? "Not by itself" : ""],
    ["Other tasks", failure.others], ["Still there", failure.kept]].filter(([, value]) => value);
  return (
    <section className="task-talk__failure" role="alert" data-task-failure="">
      <h2>{failure.held ? "It cannot go on by itself" : failure.stopped ? "Stopped part-way" : "Could not start"}</h2>
      <p>{failure.reason}</p>
      {failure.detail ? <p className="task-talk__quiet">{failure.detail}</p> : null}
      {facts.length ? <dl className="monitor-facts">{facts.map(([label, value]) => (
        <div className="monitor-fact" key={label}><dt>{label}</dt><dd>{value}</dd></div>))}</dl> : null}
      {failure.tries?.length ? <><h3 id="task-failed-tries">Each try that failed</h3>
        <ol className="task-talk__tries" aria-labelledby="task-failed-tries">{failure.tries.map(item => (
          <li key={item.number} value={item.number}><span className="task-talk__quiet">{[item.at, item.name].filter(Boolean).join(" · ")}</span><p>{item.reason}</p></li>))}</ol></> : null}
      <div className="task-talk__failure-acts">{failure.canRetry ? <button type="button" className="wizard-button primary" data-action="retry" disabled={failure.retrying} aria-busy={failure.retrying || undefined} onClick={actions.retry}>
        {failure.held ? failure.retrying ? "Putting it back…" : "Put it back in the queue" : failure.retrying ? "Starting…" : failure.stopped ? "Continue" : "Try again"}</button> : null}
        {failure.inDocker && actions.startOnHost ? <button type="button" className="wizard-button" data-action="start-on-host" title="Only this start. The project's setting stays as it is" disabled={failure.retrying} onClick={actions.startOnHost}>Start without Docker</button> : null}
        {actions.reportFailure && (failure.canRetry || !failure.held) ? <button type="button" className="text-button" data-action="report-bug" title="For a problem of gwt itself, not of this project" onClick={() => actions.reportFailure(failure)}>Report a gwt bug</button> : null}</div>
      {failure.error ? <p className="task-talk__error">{failure.error}</p> : null}
    </section>
  );
}

const HOW = [["after_save", "Stop after it saves its work", "It finishes the piece it is on, records the changes and ends."],
  ["now", "Stop now", "A command that runs is stopped too. Changes it did not record stay in its folder."]];
const NEXT = [["hold", "Keep it stopped", "It starts again only when you or the Project Manager put it back into the queue."],
  ["queue_front", "Put it at the front of the queue", "It goes on as soon as a place is free."]];

// It works, but the hooks that tell gwt what it does are broken. A new start
// sets them up again.
function Unwatched({ session, number, actions, askToStop }) {
  return (
    <section className="task-talk__waits" role="status" aria-label={`gwt cannot follow ${session.name}`} data-unwatched="">
      <h2>gwt cannot follow {session.name}</h2>
      <p>The hooks that tell gwt what it does are not working, so its progress and its questions may not show here.{number ? " Stop it and put the task in front of the queue: gwt sets them up again when it starts." : " Stop it and start it again: gwt sets them up when it starts."}</p>
      {session.unwatched.issues.map(issue => <p key={issue}>{issue}</p>)}
      <div>
        <button type="button" className="wizard-button is-compact" data-action="unwatched-terminal" onClick={() => actions.showTerminal(session.id)}>See its terminal</button>
        <button type="button" className="wizard-button is-compact" data-action="unwatched-stop" onClick={() => askToStop(session.id, "queue_front")}>Stop and start again…</button>
      </div>
    </section>
  );
}

// Its tool runs another model than the one gwt asked for.
function StandIn({ session, number, askToStop }) {
  const { asked, runs } = session.standsIn;
  return (
    <section className="task-talk__waits" role="status" aria-label={`${session.name} runs another model`} data-stands-in="">
      <h2>{session.name} runs another model</h2>
      <p>gwt asked for {asked}, and it runs {runs}. The tool changed it by itself and gave no reason.</p>
      {number ? <div><button type="button" className="wizard-button is-compact" data-action="ask-model-again" onClick={() => askToStop(session.id, "queue_front")}>Start again with {asked}…</button></div> : null}
    </section>
  );
}

function Choices({ legend, name, options, value, onChange }) {
  return (
    <fieldset>
      <legend>{legend}</legend>
      {options.map(([id, label, note]) => <label key={id}>
        <input type="radio" name={name} value={id} checked={value === id} onChange={() => onChange(id)} />
        <span>{label}<small>{note}</small></span></label>)}
    </fieldset>
  );
}

// Stopping asks once: how the agents of the task end, and what becomes of it.
function Stop({ session, number, first = "hold", actions, onClose }) {
  const [how, setHow] = useState("after_save");
  const [next, setNext] = useState(first);
  const [reason, setReason] = useState("");
  const confirm = event => {
    event.preventDefault();
    onClose();
    actions.stop({ how, next, ...(next === "hold" && reason.trim() ? { reason: reason.trim() } : {}) });
  };
  return (
    <form className="task-talk__stop" aria-label={number ? `Stop task #${number}?` : `Stop ${session.name}?`} onSubmit={confirm}
      onKeyDown={event => { if (event.key === "Escape") { event.stopPropagation(); onClose(); } }}>
      <p>{number ? `Stop task #${number}?` : `Stop ${session.name}?`} The conversation stays, so it can go on later.</p>
      {number ? <>
        <Choices legend="How" name="stop-how" options={HOW} value={how} onChange={setHow} />
        <Choices legend="After that" name="stop-next" options={NEXT} value={next} onChange={setNext} />
        {next === "hold" ? <input type="text" className="task-talk__reason" value={reason} maxLength={300} aria-label="Reason" placeholder="Reason (optional)" onInput={event => setReason(event.currentTarget.value)} /> : null}
      </> : null}
      <button type="button" className="wizard-button" data-action="stop-cancel" autoFocus onClick={onClose}>Keep running</button>
      <button type="submit" className="wizard-button destructive" data-action="stop-confirm">{number ? "Stop task" : "Stop agent"}</button>
    </form>
  );
}

// How far the agent is and what comes next, in its own words.
function Progress({ session }) {
  if (!session?.progress?.length) return null;
  return <dl className="task-talk__progress" aria-label="How far it is">{session.progress.map(([label, value]) => (
    <div key={label} data-progress={label}><dt>{label}</dt><dd title={value}>{value}</dd></div>))}</dl>;
}

// Agents that only repeat themselves need somebody who decides.
function Stalled({ notes }) {
  const stuck = notes.filter(note => note.kind === "stalled");
  return stuck.length ? <p className="task-talk__stalled" role="status">Agents disagree about “{stuck[0].title || said(stuck[0].text)}”{stuck.length > 1 ? ` and ${stuck.length - 1} more` : ""}.
    <small>Nothing new was said in two rounds, so it waits for a decision.</small></p> : null;
}

// Another agent asked it something; its own work waits for the answer.
function Paused({ asked }) {
  return <p className="task-talk__paused" role="status" data-paused="">Paused to answer {asked.asked_by || "another agent"}{asked.about ? <>: “{asked.about}”</> : "."}
    <small>It goes on with this task once it has answered.</small></p>;
}

// How far the stop is, or who stopped it, and what can be done from there.
function StopState({ stop, actions }) {
  const act = (id, label, options) => <button type="button" className="wizard-button is-compact" data-action={id} disabled={stop.busy} onClick={() => options ? actions.stop(options) : actions.putBack()}>{label}</button>;
  return (
    <div className="task-talk__stopped" data-stop={stop.state} role="status">
      <p>{stop.line || (stop.busy ? "Stopping…" : "")}{stop.detail ? <small>{stop.detail}</small> : null}</p>
      {stop.state === "saving" || stop.state === "not_saved" ? <>
        {act("stop-keep", "Keep it running", { how: "keep" })}
        {act("stop-now", "Stop now", { how: "now" })}
      </> : null}
      {stop.state === "stopped" ? act("put-back", stop.busy ? "Putting it back…" : "Put it back in the queue") : null}
      {stop.error ? <p className="task-talk__error" role="alert">{stop.error}</p> : null}
    </div>
  );
}

function Question({ question, actions }) {
  return (
    <section className="task-talk__question" data-question={question.id} aria-label="Needs your answer">
      <h2>Needs your answer</h2>
      <p className="task-talk__plain">{question.question}</p>
      <Answer key={question.id} card={question} busy={question.busy} onAsk={actions.askPmAbout ? () => actions.askPmAbout(question) : null} actions={actions} />
    </section>
  );
}

function Answered({ said, actions }) {
  return (
    <div className="task-talk__answered" data-answered={said.id}>
      <p>{said.question}<small>Your answer: {said.answer}</small></p>
      <button type="button" className="text-button" data-action="take-back" disabled={said.busy} onClick={actions.takeBack}>Take back the answer</button>
      {said.error ? <p className="task-talk__error" role="alert">{said.error}</p> : null}
    </div>
  );
}

// What the task used over everyone who worked on it.
function TaskTokens({ tokens }) {
  return (
    <section className="task-talk__used" aria-label="The whole task">
      <h2>The whole task</h2>
      {tokens.reading && !tokens.facts.length ? <p role="status">Adding up the tokens…</p> : null}
      {tokens.facts.length ? <SessionFacts facts={tokens.facts} /> : null}
      {tokens.error ? <p className="task-talk__error" role="alert">{tokens.error}</p> : null}
    </section>
  );
}

// What matters of the agent at a glance; the rest is behind "Session".
const SHOWN_FACTS = ["Level", "Kind", "Reasoning", "Model", "Context left"];
// Everyone who worked on the task before, in one line that opens (FR-091). Who
// is picked is read alone, and the task as it is now is one press away.
function WorkHistory({ view, actions }) {
  const { history, past } = view, [open, setOpen] = useState(false), line = useRef(null);
  if (!history.length) return null;
  const worked = ({ name, state, stateLabel, worked: { when, about } }) => <>
    <span className="task-talk__when">{when || "Time not recorded"}</span><b>{name}</b>
    {["error", "interrupted"].includes(state) ? <Status session={{ state, stateLabel }} /> : null}
    <span className="task-talk__about">{about || "Work not recorded"}</span></>;
  return (
    <div className="task-talk__history">
      <button type="button" className="task-talk__line" data-action="work-history" aria-expanded={open} ref={line} onClick={() => setOpen(!open)}>
        <b>Work history</b><span>{history.length}</span><span className="task-talk__mark" aria-hidden="true">{open ? "▴" : "▾"}</span></button>
      {open ? <ul aria-label="Who worked on this task before">{history.map(session => <li key={session.id}>
        <button type="button" data-past={session.id} aria-current={session.id === past?.id || undefined}
          onClick={() => { focusElement(line.current); setOpen(false); actions.readPast(session.id); }}>{worked(session)}</button></li>)}</ul> : null}
      {past ? <div className="task-talk__reading" role="status" data-reading-past={past.id}><p>{worked(past)}</p>
        <button type="button" className="wizard-button is-compact" data-action="leave-past" onClick={() => { focusElement(line.current); actions.readPast(null); }}>Back to the task</button></div> : null}
    </div>
  );
}

function Glance({ view, actions }) {
  const facts = SHOWN_FACTS.map(name => view.selected?.facts?.find(([label]) => label === name)).filter(Boolean);
  if (!facts.length && !view.theme) return null;
  return (
    <p className="task-talk__glance">
      {view.theme ? <button type="button" className="task-theme" data-action="open-theme" title="Open this theme" onClick={() => actions.openTheme?.(view.theme.number)}><ThemeKind />{view.theme.title}<span aria-hidden="true">›</span></button> : null}
      {facts.map(([label, value]) => <span key={label} data-fact={label}>{label === "Context left" ? `${value} context left` : label === "Reasoning" ? `${value} reasoning` : value}</span>)}
    </p>
  );
}

function Composer({ composer, actions }) {
  const blocked = composer.blocked ? BLOCKED[composer.blocked] ?? BLOCKED.no_conversation : "";
  const adding = composer.files.some(file => file.state === "adding");
  const note = blocked || composer.error || (composer.sending ? "Sending…" : adding ? "The message can go once its files are added." : composer.fresh
    ? "The earlier conversation cannot be opened again. A new one starts from what was recorded for this task."
    : composer.resumes ? `${composer.name} starts again and reads this first.` : "");
  return (
    <form className="task-talk__composer" onSubmit={event => { event.preventDefault(); actions.submit(); }}>
      <ComposerFiles files={composer.files} disabled={composer.sending} actions={actions} />
      <textarea rows={2} aria-label={composer.answers ? `Your own answer to ${composer.name}` : `Message to ${composer.name}`} placeholder={composer.answers ? "Or answer in your own words…" : `Message ${composer.name}…`} value={composer.draft}
        disabled={Boolean(blocked) && !["loading", "unread"].includes(composer.blocked)} readOnly={composer.sending}
        onChange={event => actions.edit(event.target.value)}
        onPaste={event => { const pasted = Array.from(event.clipboardData?.files ?? []); if (pasted.length) { event.preventDefault(); actions.addFiles(pasted); } }}
        onKeyDown={event => {
          if (!sendsOnEnter(event)) return;
          event.preventDefault();
          actions.submit();
        }} />
      <AttachButton disabled={Boolean(blocked) || composer.sending || composer.answers} onChoose={actions.addFiles} />
      <button type="submit" className="wizard-button primary" data-action="send" disabled={!composer.ready}>Send</button>
      <p className={composer.error && !blocked ? "task-talk__error" : "task-talk__quiet"} aria-live="polite">{note}</p>
    </form>
  );
}

// A finished task takes no more work: what is written here starts the next one.
function FollowUp({ followUp, actions }) {
  const { draft, busy, error, made } = followUp;
  const submit = event => { event.preventDefault(); actions.addFollowUp(); };
  return (
    <form className="task-talk__composer" data-follow-up="" onSubmit={submit}>
      {made ? <p role="status">Added <button type="button" className="text-button" data-action="open-follow-up" onClick={() => actions.openTask?.(made.number)}>#{made.number} {made.title}</button>{made.warning ? <small>{made.warning}</small> : null}</p> : null}
      <textarea rows={2} aria-label="What comes next" placeholder="What comes next…" value={draft} readOnly={busy}
        onInput={event => actions.editFollowUp(event.currentTarget.value)}
        onKeyDown={event => {
          if (sendsOnEnter(event)) submit(event);
        }} />
      <button type="submit" className="wizard-button primary" data-action="add-follow-up" disabled={busy || !draft.trim()} aria-busy={busy || undefined}>{busy ? "Adding…" : "Add task"}</button>
      <p className={error ? "task-talk__error" : "task-talk__quiet"} aria-live="polite">{error || (busy ? "Adding the task…" : "This task is finished, so this becomes a new task that follows it.")}</p>
    </form>
  );
}

// What its agents chose by themselves. Nothing waits for an answer; what is not
// right is changed in the box below.
const FIRST_DECISIONS = 3;
// About two lines; a letter of Japanese takes the room of two.
const isLong = text => text.replace(/[^ -~]/g, "xx").length > 180;
function Decided({ decided, actions }) {
  const [all, setAll] = useState(false);
  const [opened, setOpened] = useState(EMPTY_ACTIONS);
  const shown = all ? decided.items : decided.items.slice(0, FIRST_DECISIONS), more = decided.items.length - shown.length;
  if (!decided.items.length) return <p data-decided-note="">{decided.note}</p>;
  return (
    <section className="task-talk__decided" aria-labelledby="task-decided">
      <h2 id="task-decided">Decided without asking you</h2>
      <ul>{shown.map(({ id, text }) => {
        const long = isLong(text), open = opened[id];
        return (
          <li key={id} data-decision={id}>
            <p data-folded={long && !open ? "" : undefined}>{text}</p>
            <span>
              {long ? <button type="button" className="text-button" data-action="whole-decision" aria-expanded={Boolean(open)} onClick={() => setOpened({ ...opened, [id]: !open })}>{open ? "Show less" : "Show all"}</button> : null}
              <button type="button" className="text-button" data-action="change-decision" title="Say below what it should be instead" onClick={() => actions.changeDecision(text)}>Change this</button>
            </span>
          </li>
        );
      })}</ul>
      {more ? <button type="button" className="text-button" data-action="more-decisions" onClick={() => setAll(true)}>Show {more} more</button> : null}
    </section>
  );
}

// The end of the conversation. A question that does not fit is shown from its
// beginning, so that it is read before it is answered.
function showEnd(list) {
  scrollToEnd(list);
  const asked = list?.querySelector("[data-question], [data-agent-question]");
  if (asked && asked.getBoundingClientRect().top < list.getBoundingClientRect().top) scrollToTopOf(list, asked);
}

function Conversation({ view, actions, askToStop, reading, onRead }) {
  const list = useRef(null);
  // Where the screen itself put the list, and whether a person moved it since.
  const shown = useRef({ at: 0, moved: false, top: 0 });
  const show = node => { showEnd(node); shown.current = { ...shown.current, at: node?.scrollTop ?? 0, moved: false }; };
  const moves = () => { shown.current.moved = true; };
  const following = useRef(true);
  const anchor = useRef(null);
  const first = view.items[0]?.key, last = view.items.at(-1)?.key;
  useLayoutEffect(() => {
    const kept = anchor.current;
    if (kept && kept.first !== first) {
      anchor.current = null;
      if (kept.node?.isConnected) restoreScrollAnchor(list.current, kept.node, kept.top);
    } else if (following.current) show(list.current);
  }, [first, last, view.items.length, view.failure, view.waits?.length, view.place?.title, view.stuck?.reason, view.question, view.asking.map(({ id, error }) => `${id}${error}`).join(), view.answered, view.checks?.left, view.typing.length, view.finishedAt, view.result?.text, view.result?.pr?.number, view.decided?.items.length, view.decided?.note]);
  useLayoutEffect(() => followEnd(list.current, () => following.current, show), [first, last, view.items.length]);
  // What is read stays under the finger when the site above it folds.
  useLayoutEffect(() => { if (reading && list.current) restoreScrollAnchor(list.current, list.current, shown.current.top); }, [reading]);
  const press = useSteadyPress([view.question?.id, ...view.asking.map(({ id }) => id)].join());
  const older = () => {
    // What is at the top now stays where it is once older messages stand above.
    const node = list.current?.querySelector("[data-item]");
    if (actions.loadOlder()) anchor.current = { first, node, top: node?.getBoundingClientRect?.().top ?? 0 };
  };
  return (
    <div className="task-talk__list" role="log" aria-label={`Conversation about ${view.title}`} tabIndex={0} ref={list}
      onClickCapture={press} onWheel={moves} onTouchMove={moves} onPointerDown={moves} onKeyDown={moves} onScroll={event => {
        const box = event.currentTarget, { at, moved } = shown.current, far = Math.abs(box.scrollTop - at);
        following.current = box.scrollHeight - box.clientHeight - box.scrollTop <= 16 || far < 2;
        if (!moved || far <= 48 || reading) return;
        shown.current.top = box.getBoundingClientRect().top;
        onRead();
      }}>
      {view.hasOlder ? <button type="button" className="text-button" data-action="older" disabled={view.loadingOlder} onClick={older}>
        {view.loadingOlder ? "Reading earlier messages…" : "Show earlier messages"}</button> : null}
      {view.items.map(item => <div key={item.key} data-item={item.kind}><Item item={item} several={view.several} actions={actions} /></div>)}
      {view.loading ? <p role="status">Reading the conversation…</p> : null}
      {view.errors.map(error => <p className="task-talk__error" role="alert" key={error}>{error}</p>)}
      {view.details.map(detail => <p className="task-talk__quiet" key={detail}>{detail}</p>)}
      {!view.items.length && !view.loading && !view.errors.length && !view.details.length && !view.failure && !view.waits?.length && !view.place && !view.stuck
        ? <p className="task-talk__quiet">{view.selected ? "Nothing has been said yet." : "No agent has worked on this task yet."}</p> : null}
      {view.sessions.map(session => session.launch && !session.launch.failure ? <Launch key={session.id} session={session} /> : null)}
      {view.typing.map(agent => <Typing key={agent.id} agent={agent} />)}
      {view.githubStop ? <section className="task-talk__waits" role="status" aria-label={view.githubStop.title} data-github-stop="">
        <h2>{view.githubStop.title}</h2><p>{view.githubStop.text}</p>
        {view.githubStop.action ? <div><button type="button" className="wizard-button is-compact" data-action="github-retry" onClick={actions.retryGithub}>{view.githubStop.action.label}</button></div> : null}
      </section> : null}
      {view.sessions.map(session => session.unheard ? <Unheard key={session.id} session={session} actions={actions} askToStop={askToStop} /> : null)}
      {view.sessions.map(session => session.standsIn ? <StandIn key={session.id} session={session} number={view.number} askToStop={askToStop} /> : null)}
      {view.sessions.map(session => session.unwatched && !session.unheard ? <Unwatched key={session.id} session={session} number={view.number} actions={actions} askToStop={askToStop} /> : null)}
      {view.place || view.waits?.length ? <QueuePlace place={view.place} waits={view.waits} actions={actions} /> : null}
      {view.stuck ? <section className="task-talk__waits" role="status" aria-label="Why it is stuck" data-stuck={view.stuck.kind ?? ""}>
        <h2>Stuck</h2>{view.stuck.label ? <p><b>{view.stuck.label}</b></p> : null}{view.stuck.reason ? <p className="task-talk__plain">{view.stuck.reason}</p> : null}</section> : null}
      {view.failure ? <Failure failure={view.failure} actions={actions} /> : null}
      {view.finishedAt || view.result || view.decided ? <div className="task-talk__ended" data-finished-at=""><TaskMark state="done" /><div>
        <p><b>Finished</b>{view.finishedAt ? ` at ${view.finishedAt}` : ""}</p>
        {view.result?.text ? <p data-result="">{view.result.text}</p> : null}
        {!view.result?.pr ? null : view.result.pr.url ? <p><a href={view.result.pr.url} target="_blank" rel="noopener noreferrer" data-result-pr="">Pull request #{view.result.pr.number}</a></p>
          : <p>Pull request #{view.result.pr.number}</p>}
        {view.decided ? <Decided decided={view.decided} actions={actions} /> : null}
      </div></div> : null}
      {view.checks ? <MergedChecks checks={view.checks} onReport={actions.reportCheck} /> : null}
      {view.answered && !view.question ? <Answered said={view.answered} actions={actions} /> : null}
      {view.question ? <Question question={view.question} actions={actions} /> : null}
      {view.asking.map(asking => <AgentQuestion key={`${asking.sessionId} ${asking.id}`} asking={asking} actions={actions} />)}
    </div>
  );
}

// A running agent's own terminal, or what an ended one showed last.
function Terminal({ view, actions, openTerminal }) {
  const { selected, output } = view;
  const asking = view.asking.find(({ sessionId }) => sessionId === selected.id);
  const live = output.state === "live", id = selected.windowId ?? selected.id;
  // A phone's page has a terminal of its own, which knows its keyboard.
  const elsewhere = live && actions.openElsewhere;
  return (
    <div className="task-talk__terminal">
      {view.unreadable ? <p className="task-talk__quiet" data-unreadable="">gwt cannot read {selected.tool}&apos;s conversation yet, so its terminal is shown as it is.</p> : null}
      {!view.question ? null : view.tabs.length ? <section className="task-talk__asks" data-question={view.question.id} aria-label="Needs your answer">
        <p><b>Needs your answer</b>{view.question.question}</p>
        <button type="button" className="wizard-button primary is-compact" data-action="answer-in-conversation" onClick={() => actions.openTab("conversation")}>Answer in the conversation</button>
      </section> : <Question question={view.question} actions={actions} />}
      {asking && !view.question ? <section className="task-talk__asks" data-agent-question={asking.id} aria-label="Needs your answer">
        <p><b>Needs your answer</b>{asking.questions[0].question}</p>
        <button type="button" className="wizard-button primary is-compact" data-action="answer-in-conversation" onClick={() => actions.openTab("conversation")}>Answer in the conversation</button>
      </section> : null}
      {elsewhere ? <div className="task-talk__elsewhere"><button type="button" className="wizard-button" data-action="open-terminal" onClick={() => elsewhere(id)}>Open the terminal</button></div> : null}
      {!elsewhere && actions.copyOutput && (live || output.state === "ready") ? <div className="task-talk__tools" role="group" aria-label="Terminal actions">
        {live && actions.selectKey ? <span className="task-talk__hint">Hold {actions.selectKey} to select text</span> : null}
        <button type="button" className="text-button" data-action="copy-output" title="Copy the selected text, or the lines on screen" onClick={() => actions.copyOutput(id)}>Copy</button>
        {live && actions.pasteText ? <button type="button" className="text-button" data-action="paste-text" title="Paste the text or the picture you copied" onClick={() => actions.pasteText(id)}>Paste</button> : null}
        {live ? <button type="button" className="text-button" data-action="attach-files" title="Attach files to this agent" onClick={() => actions.attachFiles(id)}>Attach</button> : null}
      </div> : null}
      {elsewhere ? null : live || output.state === "ready"
        ? <TerminalHost key={live ? "live" : "output"} id={id} sessionId={selected.id} windowId={live ? id : undefined}
          open={(id, root) => openTerminal?.({ id, root, session: selected, output: live ? null : output.base64 })} />
        : <p className={output.state === "error" ? "task-talk__error" : "task-talk__quiet"} role="status">{output.state === "loading" ? "Reading the last output…"
          : output.state === "error" ? output.message : "This agent left no output."}</p>}
      {live && !elsewhere && actions.sendKey ? <div className="task-talk__keys" role="group" aria-label="Keys"><TerminalKeys onKey={data => actions.sendKey(id, data)} /></div> : null}
    </div>
  );
}

export function TaskConversation({ store, actions = EMPTY_ACTIONS, openTerminal, onBack }) {
  const view = useStoreSelector(store, selectView);
  const [facts, setFacts] = useState(false);
  // On a phone the site folds while the conversation is read, until something
  // happens on it.
  const scene = `${view?.key} ${view?.tab} ${view?.site?.turn}`, [readIn, setReadIn] = useState(null);
  const [stopping, setStopping] = useState(null);
  const [afterStop, setAfterStop] = useState(undefined);
  const root = useRef(null);
  const stopButton = useRef(null);
  const tabs = useSlidingMark('[aria-pressed="true"]');
  // A text that was begun in the terminal goes on in the box.
  useEffect(() => { if (view?.writing) focusAtEnd(root.current?.querySelector(".task-talk__composer textarea")); }, [view?.key, view?.writing]);
  useEffect(() => { if (facts && view?.number) actions.readTokens?.(); }, [facts, view?.key]);
  const takesFiles = view?.tab === "conversation" && view.composer && !view.composer.blocked && !view.composer.sending && !view.composer.answers;
  const drop = useFileDrop(takesFiles ? actions.addFiles : null);
  if (!view) return null;
  // What the task does now is told and stopped here, whoever is read below.
  const { selected, current } = view;
  // Where the screen is narrow the details lie over the conversation, so a
  // press on a tab puts them away.
  const openTab = tab => {
    const side = root.current?.querySelector(".task-talk__facts");
    if (side?.offsetWidth >= side?.parentElement.offsetWidth) setFacts(false);
    actions.openTab(tab);
  };
  return (
    <section className="task-talk" ref={root} {...drop} data-task={view.key} data-tab={view.tab} data-reading={readIn === scene || undefined} data-asks={Boolean(view.question || view.asking.length) || undefined} aria-label={view.title}>
      <header className="task-talk__head">
        {onBack ? <button type="button" className="text-button" data-action="back" onClick={onBack}>‹<span> Tasks</span></button> : null}
        <h1>{view.number && view.title !== `Issue #${view.number}` ? <span className="task-talk__number">#{view.number}</span> : null}{view.title}</h1>
        {view.status ? <Status session={view.status} /> : !view.working.length && current?.stateLabel ? <Status session={current} /> : null}
        {view.tabs.length || (view.number && actions.openIssue) ? <div className="settings-segment task-talk__tabs" role="group" aria-label="View" ref={tabs}>
          {view.tabs.map(tab => <button type="button" key={tab} data-view={tab} aria-pressed={view.tab === tab} onClick={() => openTab(tab)}>{TABS[tab]}</button>)}
          {view.number && actions.openIssue ? <button type="button" data-action="open-issue" aria-pressed={false} title={`Description, progress and comments of #${view.number}`} onClick={actions.openIssue}>Details</button> : null}
        </div> : null}
        {selected?.facts?.length ? <button type="button" className="text-button" data-action="facts" aria-expanded={facts} onClick={() => setFacts(!facts)}>Session</button> : null}
        {current?.running && current.windowId && !["saving", "not_saved"].includes(view.stop?.state) ? <button type="button" className="wizard-button is-compact" data-action="stop" ref={stopButton} aria-expanded={stopping === current.id}
          onClick={() => { setStopping(current.id); setAfterStop(undefined); }}>Stop…</button> : null}
      </header>
      {view.site && view.tab === "conversation" ? <Site site={view.site} /> : null}
      <Glance view={view} actions={actions} />
      {view.followUp ? null : <Progress session={selected} />}
      {view.stop && (view.stop.line || view.stop.busy || view.stop.error) ? <StopState stop={view.stop} actions={actions} /> : null}
      {current?.running && stopping === current.id ? <Stop key={current.id} first={afterStop} session={current} number={view.number} actions={actions} onClose={() => { focusElement(stopButton.current); setStopping(null); }} /> : null}
      {view.working.length ? <div className="task-talk__agents" role="group" aria-label="Agents on this task">{view.working.map(session => (
        <button type="button" key={session.id} data-session={session.id} aria-pressed={session.id === selected.id} onClick={() => actions.select(session.id)}>
          <b>{session.name}</b>
          <Status session={session} /></button>))}</div> : null}
      <WorkHistory key={view.key} view={view} actions={actions} />
      {selected?.paused ? <Paused asked={selected.paused} /> : null}
      {view.together?.length ? <p className="task-talk__quiet" data-together="">One agent does this task together with {view.together.map((other, index) => <span key={other}>{index ? ", " : ""}
        <button type="button" className="text-button" onClick={() => actions.openTask(other)}>#{other}</button></span>)}.</p> : null}
      <Stalled notes={view.notes} />
      {selected?.reason && !view.asking.some(({ sessionId }) => sessionId === selected.id) ? <p className="task-talk__quiet" data-reason="">{selected.reason}</p> : null}
      <div className="task-talk__body">
        {view.tab === "terminal" ? <Terminal view={view} actions={actions} openTerminal={openTerminal} /> : <Conversation key={`${view.key} ${view.past?.id ?? ""}`} view={view} actions={actions} reading={readIn === scene} onRead={() => setReadIn(scene)} askToStop={(id, next) => { actions.select(id); setStopping(id); setAfterStop(next); }} />}
        {facts && selected?.facts?.length ? <aside className="task-talk__facts" aria-label="Session details"><Glance view={view} actions={actions} /><SessionFacts facts={selected.facts} open={selected.open} openFact={actions.openFact} />
          {view.number && view.tokens ? <TaskTokens tokens={view.tokens} /> : null}</aside> : null}
      </div>
      {view.followUp && view.tab === "conversation" ? <FollowUp followUp={view.followUp} actions={actions} /> : null}
      {view.composer && view.tab === "conversation" ? <Composer composer={view.composer} actions={actions} /> : null}
    </section>
  );
}
// The Issue of a task shows these as they are here.
export { Answered, Item, Question, Stop, StopState };
