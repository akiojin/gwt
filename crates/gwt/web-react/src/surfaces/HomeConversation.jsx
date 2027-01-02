import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { AttachButton, ComposerFiles } from "../components/ComposerFiles.jsx";
import { DecisionOptions } from "../components/DecisionOptions.jsx";
import { PmFigure, Town } from "../components/Site.jsx";
import { Pictures } from "../components/Pictures.jsx";
import { TaskMark } from "../components/TaskMark.jsx";
import { focusElement } from "../hosts/focus.js";
import { sendsOnEnter } from "../hosts/keys.js";
import { useFileDrop } from "../hosts/useFileDrop.js";
import { useSteadyPress } from "../hosts/useSteadyPress.js";
import { followEnd, restoreScrollAnchor, scrollIntoCenter, scrollToEnd } from "../hosts/scroll.js";
import { localTimeLabel, relativeTimeLabel } from "./time-labels.js";
import { clockTime } from "../../../web/time-format.js";
import { hasQuote } from "../../../web/pm-reply.js";
import { MarkdownTree, TaskWords } from "../hosts/MarkdownTree.jsx";
import { PixelIcon } from "../components/Pixel.jsx";

// Home: the conversation with the Project Manager (Issue #7639, SPEC #7007
// T-021). The store carries the view the host derived; this surface keeps
// only what belongs to the screen itself: the draft, the chosen project, the
// search text, the open confirmation and the message a jump highlights.
//
// One timeline, oldest at the top and newest at the bottom (design items 229,
// 230). An answered question stays where it was asked. A decision is a
// PM message with its choices inside it (item 226), and every reply goes
// through the one composer at the bottom (item 227).
const selectView = state => state;

// Every string this surface shows.
const COPY = {
  conversation: "Conversation with the Project Manager",
  you: "You",
  replyWaiting: "The Project Manager is thinking",
  replyWaitsFor: "Still at work. It reads your message next.",
  replyComes: "It read your message and is at work. The answer comes next.",
  marks: { sending: "Sending", arrived: "Arrived", read: "Read" },
  sendAgain: "Send again",
  dismiss: "Dismiss",
  edit: "Edit",
  to: project => `to ${project}`,
  asks: { decision: "Needs you", approval: "Needs your approval", changed: "Changed first" },
  putOff: "You put this off:",
  answerNow: "Answer now",
  askPm: "Ask the PM about this",
  answered: "Answered:",
  withdrawn: "Taken back:",
  decide: "Decide this myself",
  decideHint: "The question waits for you again, and whoever went on without it is told to wait.",
  takeBack: "Take back the answer",
  takeBackHint: "The question waits for you again, and whoever went on with your answer is told to wait.",
  allDecisions: "View all decisions",
  waitingFor: label => `asked ${label}`,
  nothingNew: count => `Checked ${count} times, nothing new`,
  reply: "Reply to this topic",
  replyMessage: "Reply to this message",
  quoted: "Show the message this answers",
  terminal: "Terminal",
  noTerminal: "The PM is not running",
  later: "Decide later",
  own: "Answer in your own words",
  openTask: number => `Open task #${number}`,
  replyingTo: name => `Replying to ${name}`,
  clearReply: "Stop replying",
  draft: "Message to the Project Manager",
  draftNew: "Start a new topic… (name a project with @Project name)",
  draftReply: "Write your answer…",
  draftReplyMessage: "Write your reply…",
  toWhom: "To",
  pmOf: project => `${project} PM`,
  send: "Send",
  sendReply: "Reply",
  offline: "gwt cannot be reached, so this cannot be sent yet. What you wrote stays here and can go once it is back.",
  adding: "The message can go once its files are added.",
  project: "Send to project",
  chooseProject: "Choose a project…",
  noProject: "Open a project first. Its Project Manager reads what you write here.",
  needProject: "Choose the project this is for, or name it with @Project name.",
  replyNotHere: "The chat you are replying to is not here right now. To send what you wrote as a new message instead, close the reply.",
  quoteNotHere: "The chat the quoted words are from is not here right now. Take them out to send the rest.",
  quoteElsewhere: "The quoted words are from another project. Take them out, or close the reply.",
  noPm: project => `No Project Manager is running for ${project}. Open the project to start one.`,
  guide: {
    github: { label: "Import from GitHub", hint: "Pick a repository and it becomes a project." },
    folder: { label: "Open a folder", hint: "Use a folder on this computer as a project." },
    url: { label: "Clone from a URL", hint: "Paste the address of a GitHub repository." },
  },
  projects: "Open Projects",
  passedTo: "Passed to",
  openAndPass: "Open it and pass this on",
  wrongProject: "Wrong project?",
  change: "Change project",
  chooseOne: "Which projects is this for?",
  others: "Another project",
  passOn: count => (count > 1 ? `Pass on to ${count} projects` : "Pass on"),
  cancelMessage: "Cancel message",
  cancelPassed: {
    title: "Cancel this message?",
    body: names => `${listOf(names)} already ${names.length > 1 ? "have" : "has"} it. ${names.length > 1 ? "Their PMs are" : "Its PM is"} told to stop what was started only for this message, and to say what is already done. What is done stays done.`,
    keep: "Keep it",
  },
  report: project => `Open ${project} report`,
  present: { next: "Then", ask: "Needs from you", updated: "Updated" },
};

// What the sign at the end says of the person's last message.
const replyState = ({ waits, isRead }) => waits ? COPY.replyWaitsFor : isRead ? COPY.replyComes : null;
// More projects than this are offered as one list instead of buttons.
const maxRouteButtons = 3;

function Time({ iso }) {
  const label = relativeTimeLabel(iso);
  if (!label) return null;
  return <time dateTime={iso} title={localTimeLabel(iso) ?? undefined}>{label}</time>;
}

// When something was said: by the clock of this device, so that nobody has to
// point at it, and nothing when it is not known (pm-conversation-home FR-062).
function SaidAt({ iso }) {
  const label = clockTime(iso);
  return label ? <time dateTime={iso} title={localTimeLabel(iso)}>{label}</time> : null;
}

function PmFace({ avatar, stance, told }) {
  return (
    <span className="gwt-home__face" aria-hidden="true">
      {avatar.imageUrl ? <img className="agent-avatar-image" src={avatar.imageUrl} alt="" /> : <PmFigure stance={stance} told={told} />}
    </span>
  );
}

const Lines = ({ lines, onTask }) => lines.map((line, index) => <p key={index}><TaskWords text={line} onTask={onTask} taskLabel={COPY.openTask} /></p>);

const selectParty = side => side.party;

// The PM nods once when one of its questions is answered.
function useNod(waiting) {
  const before = useRef(waiting), [nod, setNod] = useState();
  useEffect(() => {
    if (waiting < before.current) setNod("nod");
    before.current = waiting;
    const over = setTimeout(() => setNod(undefined), 700);
    return () => clearTimeout(over);
  }, [waiting]);
  return nod;
}

// The town: who is at work in all projects, and what was finished last.
function Party({ side }) {
  const party = useStoreSelector(side, selectParty);
  return party ? <Town town={party} /> : null;
}

// What the PM is on, as one line under its name; the rest opens below it.
function PmPresent({ present: { items: [first, ...others], next, ask, stale, updatedAt } }) {
  return <details className="pm-present" data-pm-present="">
    <summary>
      <span className="pm-present__line"><b>{first.label}</b> {first.text} <Time iso={first.since} /></span>
      {others.length ? <span className="pm-present__more">+{others.length}</span> : null}
      {stale ? <span className="pm-present__stale" data-pm-present-stale="">{stale}</span> : null}
      {ask ? <span className="pm-present__ask" data-pm-present-ask=""><b>{COPY.present.ask}</b> {ask}</span> : null}
    </summary>
    <dl>
      {others.map(({ label, text, since }, index) => <div key={index}><dt>{label}</dt><dd>{text} <Time iso={since} /></dd></div>)}
      <div><dt>{COPY.present.next}</dt><dd>{next}</dd></div>
      <div><dt>{COPY.present.updated}</dt><dd><Time iso={updatedAt} /></dd></div>
    </dl>
  </details>;
}

// What is wrong with gwt right now, as one small line in the chat. It asks for
// nothing the person does not have to do.
function Notice({ notice, onAction }) {
  const buttons = notice.actions ?? (notice.action ? [notice.action] : []);
  return (
    <div className="chat-notice" data-chat-notice={notice.id} data-tone={notice.tone} role="status">
      <TaskMark state={notice.tone === "error" ? "error" : "queued"} />
      <div>
        <b>{notice.title}</b>
        <span>{notice.text}</span>
        {notice.steps.length ? <ul>{notice.steps.map(step => <li key={step}>{step}</li>)}</ul> : null}
        {buttons.length ? <div className="chat-notice__actions">{buttons.map(action => (
          <button type="button" className="wizard-button" key={action.id} data-notice-action={action.id} disabled={action.busy}
            onClick={() => onAction(action.id, notice)}>{action.label}</button>
        ))}</div> : null}
      </div>
    </div>
  );
}

const TaskLink = ({ topic, actions }) => (topic.issue && topic.projectKey
  ? <button type="button" className="text-button" data-home-task={topic.issue} aria-label={COPY.openTask(topic.issue)}
    onClick={() => actions.openTask(topic.projectKey, topic.issue)}>{`#${topic.issue}`}</button> : null);

// What became of a message of the person (FR-072). One that was read says so in
// letters; the signs before that are read out.
const MARKS = { sending: "clock", arrived: "check" };
function Mark({ is }) {
  return (
    <span className="gwt-home__mark" data-home-mark={is} title={COPY.marks[is]} role={MARKS[is] ? "img" : undefined} aria-label={MARKS[is] ? COPY.marks[is] : undefined}>
      {MARKS[is] ? <PixelIcon name={MARKS[is]} /> : COPY.marks[is]}
    </span>
  );
}

// One message, in the shape a task's conversation has: who speaks and when stand
// above, the balloon holds the words alone, and someone who goes on speaking is
// not named again, while each message keeps its time. What can be done with it
// shows when it is pointed at.
function Message({ side = "pm", avatar, name, about = null, at = null, tools = null, quote = null, words = null, files = null, mark = null, continued = false, highlighted = false, stance, told, place, children, ...box }) {
  return (
    <article className={`gwt-home__msg gwt-home__msg--${side}${highlighted ? " is-highlighted" : ""}`} data-continued={continued ? "" : undefined}
      aria-label={continued ? name : undefined} tabIndex={-1} ref={place} {...box}>
      {side === "pm" ? <PmFace avatar={avatar} stance={stance} told={told} /> : null}
      <div className="gwt-home__said">
        <p className="gwt-home__meta">
          {continued ? null : <><span className="gwt-home__meta-name">{name}</span>{about}</>}
          <SaidAt iso={at} />
          {tools ? <span className="gwt-home__tools">{tools}</span> : null}
        </p>
        {quote}
        {mark ? <div className="gwt-home__own"><div>{words ? <div className="gwt-home__words">{words}</div> : null}{files}</div><Mark is={mark} /></div>
          : <>{words ? <div className="gwt-home__words">{words}</div> : null}{files}</>}
        {children}
      </div>
    </article>
  );
}

const ReplyButton = ({ id, label, onReply }) => (
  <button type="button" className="gwt-home__reply" data-home-reply={id} title={label} aria-label={label} onClick={() => onReply(id)}>↩</button>
);

// Somebody who speaks again soon, to the same project, is not named again.
const CONTINUES_MS = 10 * 60_000;
function continues(before, topic) {
  const speaks = ({ kind, author, projectKey, issue }) => (["pm-message", "message"].includes(kind) && !issue ? `${kind}:${author?.name ?? ""}:${projectKey ?? ""}` : null);
  if (!before || !speaks(topic) || speaks(before) !== speaks(topic)) return false;
  const [from, to] = [before, topic].map(({ sortAt, createdAt }) => Date.parse(sortAt ?? createdAt));
  return !(Math.abs(to - from) > CONTINUES_MS);
}

// Whose words a reply answers. Beside several projects it goes to one of them,
// and nothing else in the box says which.
function whoseWords(view, { mine, message, project, projectKey }) {
  const isOverall = view.overall && view.composer.projects[0].key === projectKey;
  const where = message && !isOverall ? project : "";
  if (mine) return where && (view.overall || view.composer.projects.length > 1) ? `you in ${where}` : "you";
  return where ? `${where} PM` : view.pm.name;
}

// What a reply answers. It leads back there while that message is loaded.
function Quote({ quote, name, onJump }) {
  const words = <><span aria-hidden="true">↩</span><span>{quote.isNamed ? <><b>{name}</b> </> : null}{quote.text}</span></>;
  return quote.id
    ? <button type="button" className="gwt-home__quote" data-home-quote={quote.id} title={COPY.quoted} onClick={() => onJump(quote.id)}>{words}</button>
    : <p className="gwt-home__quote" data-home-quote="">{words}</p>;
}

// The overall PM could not tell where a message goes: one or more projects are
// chosen here, those it thought of first.
function ChooseProjects({ candidates, others, busy, onPass }) {
  const [chosen, setChosen] = useState([]);
  const line = ({ projectKey, project, theme }) => (
    <label key={projectKey}>
      <input type="checkbox" data-home-candidate={projectKey} checked={chosen.includes(projectKey)} disabled={busy}
        onChange={() => setChosen(chosen.includes(projectKey) ? chosen.filter(key => key !== projectKey) : [...chosen, projectKey])} />
      <span>{project}{theme ? <small>{theme}</small> : null}</span>
    </label>
  );
  return (
    <div className="gwt-home__choose" role="group" aria-label={COPY.chooseOne} data-home-candidates>
      <span className="gwt-home__route-label">{COPY.chooseOne}</span>
      {candidates.map(line)}
      {others.length ? <details><summary>{COPY.others}</summary>{others.map(line)}</details> : null}
      <button type="button" className="wizard-button" data-home-pass disabled={busy || !chosen.length} onClick={() => onPass(chosen)}>{COPY.passOn(chosen.length)}</button>
    </div>
  );
}

const listOf = names => new Intl.ListFormat("en").format(names);

// Taking a message back. A PM that already has it may have begun, so what that
// does is said first; before that, one press is enough.
function ConfirmCancel({ passedTo, busy, onKeep, onCancel }) {
  return (
    <div className="gwt-home__confirm" role="group" aria-label={COPY.cancelPassed.title} data-home-cancel-ask>
      <b>{COPY.cancelPassed.title}</b>
      <p>{COPY.cancelPassed.body(passedTo)}</p>
      <div className="gwt-home__options">
        <button type="button" className="wizard-button" autoFocus onClick={onKeep}>{COPY.cancelPassed.keep}</button>
        <button type="button" className="wizard-button destructive" data-home-cancel-confirm disabled={busy} onClick={onCancel}>{COPY.cancelMessage}</button>
      </div>
    </div>
  );
}

// Where the overall PM passed a message, and the one action that puts it right.
function MessageRoute({ topic, projects, latest, busy, actions }) {
  const { messageId, sentTo, candidates, movable } = topic.route;
  const move = key => actions.moveMessage(messageId, [key]);
  const others = projects.filter(project => !sentTo.some(target => target.projectKey === project.key));
  const offer = movable && sentTo.length > 0 && others.length > 0;
  const choices = others.length <= maxRouteButtons
    ? others.map(project => (
      <button type="button" className="wizard-button" key={project.key} data-home-move={project.key} disabled={busy} onClick={() => move(project.key)}>{project.title}</button>
    ))
    : (
      <select className="gwt-home__project" aria-label={COPY.change} data-home-move-list value="" disabled={busy} onChange={event => event.target.value && move(event.target.value)}>
        <option value="">{COPY.chooseProject}</option>
        {others.map(project => <option key={project.key} value={project.key}>{project.title}</option>)}
      </select>
    );
  return <>
    {sentTo.length ? (
      <div className="gwt-home__route" data-home-route>
        <span className="gwt-home__route-label">{COPY.passedTo}</span>
        {sentTo.map(target => (
          <div className="gwt-home__route-item" key={target.projectKey}>
            <button type="button" className="gwt-home__route-target" data-state={target.state} onClick={() => actions.openPm(target.projectKey)}>
              <b>{target.project}</b>
              {target.theme ? <span>{target.theme}</span> : null}
              <span>{target.status}</span>
            </button>
            {target.held ? <span data-home-held>{target.held}</span> : null}
            {target.state === "unavailable" ? <button type="button" className="text-button" data-home-open-project={target.projectKey} onClick={() => actions.openPm(target.projectKey)}>{COPY.openAndPass}</button> : null}
          </div>
        ))}
      </div>
    ) : null}
    {candidates.length ? <ChooseProjects candidates={candidates} busy={busy} onPass={keys => actions.moveMessage(messageId, keys)}
      others={projects.filter(({ key }) => !candidates.some(target => target.projectKey === key)).map(({ key, title }) => ({ projectKey: key, project: title }))} /> : null}
    {offer && latest ? (
      <div className="gwt-home__options"><span className="gwt-home__route-label">{COPY.wrongProject}</span>{choices}</div>
    ) : offer ? (
      <details className="gwt-home__route-change"><summary>{COPY.change}</summary><div className="gwt-home__options">{choices}</div></details>
    ) : null}
  </>;
}

// The files of a sent message. A picture that is no longer there has its name.
function Attachments({ attachments }) {
  const [gone, setGone] = useState([]);
  if (!attachments?.length) return null;
  const isPicture = ({ preview }) => preview && !gone.includes(preview);
  const pictures = attachments.filter(isPicture), others = attachments.filter(file => !isPicture(file));
  return <>
    {pictures.length ? <Pictures pictures={pictures} onGone={({ preview }) => setGone(all => [...all, preview])} /> : null}
    {others.length ? <ul className="gwt-home__attachments" aria-label="Attachments">{others.map(({ name, id }) => <li key={id}>{name}</li>)}</ul> : null}
  </>;
}

// The first read: the shape of words, and what it is for a screen reader.
const Loading = ({ label }) => <span className="gwt-home__loading" role="status" aria-label={label}><i /><i /><i /></span>;

const SendArrow = () => <PixelIcon name="send" />;

// A question that waits, in sentences and not as a form (FR-008): the question
// itself stands out, and one that was put off is a line that opens again.
function Question({ topic, view, highlighted, place, actions, onReply }) {
  const [open, setOpen] = useState(false);
  const waiting = relativeTimeLabel(topic.createdAt);
  const box = { "data-home-topic": topic.id, "data-decision-waiting": "", "data-asks": topic.asks };
  if (topic.deferred && !open && !topic.sending) {
    return (
      <article className={`gwt-home__line${highlighted ? " is-highlighted" : ""}`} {...box} data-put-off="" tabIndex={-1} ref={place}>
        <TaskMark state="queued" />
        <div><p>{COPY.putOff} <b>{topic.subject}</b></p><p className="gwt-home__status" role="status">{topic.status}</p></div>
        <button type="button" className="wizard-button" data-home-answer-now disabled={view.busy} onClick={() => setOpen(true)}>{COPY.answerNow}</button>
      </article>
    );
  }
  const lines = topic.lines.includes(topic.subject) ? topic.lines : [topic.subject, ...topic.lines];
  return (
    <Message {...box} stance="question" avatar={view.pm.avatar} name={speaker(view, topic)} highlighted={highlighted} place={place}
      about={<>
        {view.overall && !topic.pm ? <span>{topic.project}</span> : null}
        <TaskLink topic={topic} actions={actions} />
        <span className="gwt-home__chip gwt-home__chip--waiting">{COPY.asks[topic.asks]}</span>
        {waiting ? <span>{COPY.waitingFor(waiting)}</span> : null}
      </>}
      at={topic.createdAt}
      tools={<ReplyButton id={topic.id} label={COPY.reply} onReply={onReply} />}
      words={<>
        {lines.map((line, index) => <p key={index} className={line === topic.subject ? "gwt-home__question" : undefined}>{line}</p>)}
        <DecisionOptions options={topic.options} busy={view.busy} onAnswer={index => actions.answer(topic.id, index)} />
        <div className="need-actions">
          <button type="button" className="text-button" data-home-own disabled={view.busy} onClick={() => onReply(topic.id)}>{COPY.own}</button>
          <button type="button" className="text-button" data-home-defer disabled={view.busy} onClick={() => { setOpen(false); actions.defer(topic.id); }}>{COPY.later}</button>
          {view.inProject || view.overall ? <button type="button" className="text-button" data-home-ask onClick={() => actions.askAbout(topic.id)}>{COPY.askPm}</button> : null}
        </div>
      </>}>
      {topic.status ? <p className="gwt-home__status" role="status">{topic.status}</p> : null}
      {topic.error ? <p className="gwt-home__status gwt-home__status--error" role="alert">{topic.error}</p> : null}
    </Message>
  );
}

// Each project has its own PM, so its name says whose words these are. On All
// the overall PM speaks for every project, and only the questions are theirs.
const speaker = (view, topic) => (view.overall && topic.kind !== "decision" ? view.pm.name : topic.pm ?? view.pm.name);

// Rounds of the PM that found nothing, as one line. What it said opens below.
function NothingNew({ topic, view, highlighted, place, actions, onReply }) {
  const names = [...new Set(topic.said.map(said => speaker(view, said)))];
  return (
    <details className={`gwt-home__quiet${highlighted ? " is-highlighted" : ""}`} data-home-nothing-new={topic.said.length} tabIndex={-1} ref={place}>
      <summary><span>{COPY.nothingNew(topic.said.length)}</span>{view.inProject ? null : <small>{names.join(", ")}</small>}<SaidAt iso={topic.createdAt} /></summary>
      {topic.said.map((said, index) => <Said key={said.id} topic={said} view={view} continued={continues(topic.said[index - 1], said)} highlighted={false} actions={actions} onReply={onReply} />)}
    </details>
  );
}

// What the person or a PM said.
function Said({ topic, view, continued, highlighted, place, actions, onReply, onJump, onEdit }) {
  const [asking, setAsking] = useState(false);
  const { route } = topic, fromPm = topic.kind === "pm-message";
  // What it said before the page was opened is not pointed at again.
  const [isNew] = useState(() => Math.abs(Date.now() - Date.parse(topic.createdAt)) < 5000);
  // Only the PM's words name a task, and only where its project is known.
  const onTask = fromPm && topic.projectKey ? number => actions.openTask(topic.projectKey, number) : undefined;
  const cancel = () => { setAsking(false); actions.cancelMessage(route.messageId); };
  const about = topic.author ? <span>{topic.author.note}</span>
    : <>{view.inProject || !topic.project || fromPm && !view.overall ? null : <span>{fromPm ? topic.project : COPY.to(topic.project)}</span>}{fromPm ? <TaskLink topic={topic} actions={actions} /> : null}</>;
  return (
    <Message side={fromPm || topic.author ? "pm" : "me"} avatar={topic.author?.avatar ?? view.pm.avatar} name={topic.author?.name ?? (fromPm ? speaker(view, topic) : COPY.you)}
      about={about} at={topic.createdAt} continued={continued} highlighted={highlighted} place={place} told={fromPm && isNew ? "instruct" : undefined} data-home-sent={topic.name || topic.status ? topic.id : undefined} mark={topic.mark} files={<Attachments attachments={topic.attachments} />}
      tools={topic.cite || route?.cancellable && !asking ? <>
        {route?.cancellable && !asking ? <button type="button" className="text-button" data-home-cancel disabled={view.busy}
          onClick={() => (route.passedTo.length ? setAsking(true) : cancel())}>{COPY.cancelMessage}</button> : null}
        {topic.cite ? <ReplyButton id={topic.id} label={COPY.replyMessage} onReply={onReply} /> : null}
      </> : null}
      quote={topic.quote ? <Quote quote={topic.quote} name={topic.quote.mine ? COPY.you : topic.author?.name ?? speaker(view, topic)} onJump={onJump} /> : null}
      words={topic.textTree?.length ? <MarkdownTree nodes={topic.textTree} fallback={topic.lines[0]} onTask={onTask} taskLabel={COPY.openTask} />
        : topic.lines.length ? <Lines lines={topic.lines} onTask={onTask} /> : null}>
      {asking && route.cancellable ? <ConfirmCancel passedTo={route.passedTo} busy={view.busy} onKeep={() => setAsking(false)} onCancel={cancel} /> : null}
      {route ? <MessageRoute topic={topic} projects={view.routes} latest={topic.id === view.latestRoute} busy={view.busy} actions={actions} /> : null}
      {topic.sourceUrl ? <a className="text-button gwt-home__source" data-home-source href={topic.sourceUrl}>{COPY.report(topic.project)}</a> : null}
      {topic.status ? <p className="gwt-home__status" role="status">{topic.status}</p> : null}
      {topic.held ? <button type="button" className="text-button" data-home-held-cancel disabled={view.busy} onClick={() => actions.cancelMessage(topic.held, true)}>{COPY.cancelMessage}</button> : null}
      {topic.error ? <p className="gwt-home__status gwt-home__status--error" role="alert">{topic.error}</p> : null}
      {topic.again ? <div className="gwt-home__again">
        <button type="button" className="text-button" data-home-send-again onClick={() => actions.sendAgain(topic.id)}>{COPY.sendAgain}</button>
        {topic.edit ? <button type="button" className="text-button" data-home-edit onClick={() => onEdit(topic.id)}>{COPY.edit}</button> : null}
        {topic.dismiss ? <button type="button" className="text-button" data-home-dismiss onClick={() => actions.dismiss(topic.id)}>{COPY.dismiss}</button> : null}
      </div> : null}
    </Message>
  );
}

// A question that ended stays in the conversation, with the answer (FR-059) or
// with why the PM took it back (FR-067).
function Ended({ topic, named, busy, highlighted, place, actions }) {
  const answered = topic.kind === "answered";
  const marker = { [answered ? "data-home-answered" : "data-home-withdrawn"]: topic.id };
  const button = answered ? { marker: { "data-home-take-back": true }, text: COPY.takeBack, hint: COPY.takeBackHint }
    : { marker: { "data-home-decide": true }, text: COPY.decide, hint: COPY.decideHint };
  return (
    <article className={`gwt-home__line${highlighted ? " is-highlighted" : ""}`} {...marker} tabIndex={-1} ref={place}>
      <TaskMark state={answered ? "done" : "stopped"} />
      <div>
        <p>{topic.question} <TaskLink topic={topic} actions={actions} />{named && topic.project ? <small> {topic.project}</small> : null}</p>
        {answered ? <p>{COPY.answered} <b>{topic.answer}</b> <SaidAt iso={topic.answeredAt} /></p>
          : <p>{COPY.withdrawn} {topic.reason} <SaidAt iso={topic.withdrawnAt} /></p>}
        {topic.status ? <p className="gwt-home__status" role="status">{topic.status}</p> : null}
        {topic.error ? <p className="gwt-home__status gwt-home__status--error" role="alert">{topic.error}</p> : null}
      </div>
      {topic.canReopen ? <button type="button" className="text-button" {...button.marker} disabled={busy} title={button.hint}
        aria-label={`${button.text}: ${topic.question}`} onClick={() => actions.reopen(topic.projectKey, topic.decisionId)}>{button.text}</button> : null}
    </article>
  );
}

const NO_QUOTES = Object.freeze({ projectKey: "", lines: [], isIn: false });

// `drafts` keeps what was typed while a project's page shows its other tab.
export function HomeConversation({ store, actions, drafts, side = null }) {
  const view = useStoreSelector(store, selectView);
  const kept = drafts?.current;
  const restored = kept?.sentCount === view.composer.sentCount ? kept : null;
  const [draft, setDraft] = useState(restored?.draft ?? "");
  const [chosenProject, setChosenProject] = useState("");
  // The quotes that came back with a message, and their project. While one is in
  // the box, also cut short or typed in front of, all goes there or nowhere.
  const [cited, setCited] = useState(NO_QUOTES);
  const isCited = cited.lines.some(line => `${draft}\n`.includes(`${line}\n`)) || (cited.isIn && hasQuote(draft));
  const [refused, setRefused] = useState("");
  const [highlight, setHighlight] = useState(null);
  const logRef = useRef(null);
  const draftRef = useRef(null);
  const messageRefs = useRef(new Map());
  const { composer } = view;
  const clearedCount = useRef(composer.sentCount);
  const initialMessage = useRef(null);

  const [windowEnd, setWindowEnd] = useState(null);
  // A message to go to that is not drawn yet.
  const [sought, setSought] = useState(null);
  const [wideHistory, setWideHistory] = useState(false);
  const scrollAnchor = useRef(null);
  const following = useRef(true);
  const requestedMessage = sought ?? (initialMessage.current !== view.initialMessage ? view.initialMessage : null);
  const targetIndex = requestedMessage ? view.topics.findIndex(topic => topic.id === requestedMessage) : -1;
  const rememberedEnd = windowEnd ? view.topics.findIndex(topic => topic.id === windowEnd) + 1 : 0;
  const end = targetIndex >= 0 ? Math.min(view.topics.length, targetIndex + 25)
    : rememberedEnd || view.topics.length;
  const start = Math.max(0, end - (wideHistory ? 100 : 50));
  const topics = view.topics.slice(start, end);
  const timelineKey = [...topics, ...view.notes].map(item => item.id).join("\n");

  useLayoutEffect(() => {
    const target = messageRefs.current.get(requestedMessage);
    const anchor = scrollAnchor.current;
    const anchorNode = anchor && messageRefs.current.get(anchor.id);
    if (!view.initialMessage) initialMessage.current = null;
    if (target) {
      if (sought) setSought(null);
      else initialMessage.current = requestedMessage;
      scrollIntoCenter(target);
      focusElement(target);
      setHighlight(requestedMessage);
      const last = topics.at(-1);
      if (end < view.topics.length) setWindowEnd(last.id);
    } else if (anchorNode) {
      if (anchor.before === undefined || anchor.before !== view.topics[0]?.id) scrollAnchor.current = null;
      restoreScrollAnchor(logRef.current, anchorNode, anchor.top);
    } else if (following.current) {
      scrollToEnd(logRef.current);
    }
  }, [timelineKey, view.initialMessage, sought]);

  useLayoutEffect(() => followEnd(logRef.current, () => following.current), [timelineKey]);

  function rememberScrollAnchor(log, loadingOlder = false) {
    const top = log.getBoundingClientRect().top;
    for (const { id } of topics) {
      const bounds = messageRefs.current.get(id)?.getBoundingClientRect();
      if (bounds && bounds.bottom > top) {
        scrollAnchor.current = { id, top: bounds.top, before: loadingOlder ? view.topics[0]?.id : undefined };
        break;
      }
    }
  }

  function scrollTimeline(event) {
    const log = event.currentTarget;
    const nearEnd = log.scrollHeight - log.clientHeight - log.scrollTop <= 16;
    following.current = !windowEnd && nearEnd;
    if (log.scrollTop <= 16 && log.scrollHeight > log.clientHeight) {
      if (!start && !view.hasOlder) return;
      if (!start && !actions.loadOlder()) return;
      rememberScrollAnchor(log, !start);
      setWideHistory(true);
      const earlierEnd = Math.max(end - 50, start + 25);
      setWindowEnd(view.topics[(start ? earlierEnd : Math.min(end, 50)) - 1]?.id ?? null);
    } else if (nearEnd && windowEnd) {
      rememberScrollAnchor(log);
      const next = end + 50;
      setWindowEnd(next >= view.topics.length ? null : view.topics[next - 1]?.id ?? null);
    }
  }

  // A confirmed send clears exactly the draft that was sent.
  useEffect(() => {
    if (composer.sentCount !== clearedCount.current) {
      clearedCount.current = composer.sentCount;
      setDraft("");
      setCited(NO_QUOTES);
    }
  }, [composer.sentCount]);

  // A question or a task asked about elsewhere starts the message, once.
  const quoted = useRef(kept?.quote);
  useEffect(() => {
    if (!view.quote || view.quote.id === quoted.current) return;
    quoted.current = view.quote.id;
    setDraft(typed => [typed, view.quote.text].filter(Boolean).join("\n\n"));
    focusElement(draftRef.current);
  }, [view.quote]);

  useEffect(() => {
    if (drafts) drafts.current = { draft, sentCount: composer.sentCount, quote: quoted.current };
  }, [drafts, view.quote, draft, composer.sentCount]);

  const jumpTo = id => {
    const node = messageRefs.current.get(id);
    if (!node) {
      if (view.topics.some(topic => topic.id === id)) setSought(id);
      return;
    }
    scrollIntoCenter(node);
    focusElement(node);
    setHighlight(id);
  };
  useEffect(() => {
    if (composer.replyTo?.id) focusElement(draftRef.current);
  }, [composer.replyTo?.id]);

  // Where each message stands, so that a jump finds it.
  const place = id => node => { if (node) messageRefs.current.set(id, node); else messageRefs.current.delete(id); };
  const reply = id => {
    actions.reply(id);
    focusElement(draftRef.current);
  };

  // One that did not go, back in the box after what stands there. Why it does
  // not fit is said until its words or its reply change.
  useLayoutEffect(() => setRefused(""), [draft, composer.replyTo?.id]);
  const edit = id => {
    const back = actions.takeBack(id, draft, target?.key);
    if (!back) return;
    setRefused(back.notice ?? "");
    if (back.notice) return;
    if (back.isQuoting && !draft.trim()) setChosenProject(back.projectKey);
    if (back.quotes.length) {
      setCited(now => ({ projectKey: back.projectKey, lines: now.projectKey === back.projectKey ? [...now.lines, ...back.quotes] : back.quotes, isIn: true }));
    }
    setDraft(typed => [typed, back.text].filter(Boolean).join("\n\n"));
    focusElement(draftRef.current);
  };

  useEffect(() => setCited(now => now.isIn === isCited ? now : { ...now, isIn: isCited }), [isCited]);

  // Where a new message goes: the project it quotes, else the one it names, else
  // the one chosen, else the only open project. Never a silent pick among several.
  const projects = composer.projects;
  const bound = isCited ? cited.projectKey : "";
  const mentioned = mentionProject(draft, projects);
  // An answer goes to a decision, a reply to the PM that wrote the message.
  const answering = Boolean(composer.replyTo && !composer.replyTo.message);
  const isSplit = Boolean(bound && composer.replyTo && composer.replyTo.projectKey !== bound);
  const target = isSplit ? null : answering ? { key: composer.replyTo.projectKey }
    : composer.replyTo ? projects.find(project => project.key === composer.replyTo.projectKey) ?? null
    : bound ? projects.find(project => project.key === bound) ?? null
    : mentioned ?? projects.find(project => project.key === chosenProject) ?? (projects.length === 1 ? projects[0] : null);
  const needsProject = !composer.replyTo && !bound && !target && projects.length > 1 && (draft.trim() !== "" || composer.files.length > 0);
  // The answer to a decision goes to the project's queue, which needs no PM.
  const pmHint = isSplit ? COPY.quoteElsewhere : answering ? "" : composer.replyTo && !target ? COPY.replyNotHere : bound && !target ? COPY.quoteNotHere : !projects.length ? ((draft.trim() || composer.files.length) && !view.overall ? COPY.noProject : "") : !target ? "" : target.hint || (target.pmAvailable ? "" : COPY.noPm(target.title));
  const reachable = answering || Boolean(target?.pmAvailable && target.sendable);
  const files = answering ? [] : composer.files;
  const written = Boolean(draft.trim() || files.length);
  const canSend = written && files.every(file => file.state === "ready") && Boolean(target) && !view.busy && reachable && !composer.offline;
  const drop = useFileDrop(actions.addFiles);
  const submit = event => {
    event?.preventDefault();
    if (!canSend) return;
    // What was just sent is seen, wherever the person was reading.
    following.current = true;
    setWindowEnd(null);
    actions.submit(draft, target.key);
  };
  const onDraftKeyDown = event => {
    if (sendsOnEnter(event)) submit(event);
  };

  const nod = useNod(view.waiting);
  const press = useSteadyPress(topics.map(topic => topic.kind === "decision" ? topic.id : "").join(""));

  return (
    <section className="gwt-home" data-home aria-label={COPY.conversation} {...drop}>
      <header className="gwt-home__head">
        <PmFace avatar={view.pm.avatar} told={nod} />
        <div className="gwt-home__who">
          <h1 className="gwt-home__name">{view.pm.name}</h1>
          <p className="gwt-home__sub">
            <span className="gwt-home__role">{view.pm.role}{" · "}</span>
            <button
              type="button"
              className="gwt-home__waitjump"
              data-home-waitjump
              disabled={!view.waiting}
              onClick={() => jumpTo(view.firstWaitingId)}
            >
              {view.waitingLabel}
            </button>
            {view.decisionsUrl ? (
              <a className="gwt-home__all-decisions" data-home-all-decisions href={view.decisionsUrl}>
                {COPY.allDecisions}
              </a>
            ) : null}
          </p>
        </div>
        {view.terminal ? <button type="button" className="text-button gwt-home__terminal" data-home-terminal disabled={!view.terminal.windowId}
          title={view.terminal.windowId ? undefined : COPY.noTerminal} onClick={actions.openTerminal}>{COPY.terminal}</button> : null}
      </header>
      {side ? <Party side={side} /> : null}
      {view.present ? <PmPresent present={view.present} /> : null}

      <div className="gwt-home__timeline" role="log" aria-label={COPY.conversation} ref={logRef} tabIndex={0} onScroll={scrollTimeline} onClickCapture={press}>
        <Message data-home-greeting avatar={view.pm.avatar} name={view.pm.name} words={view.loaded ? <p>{view.greeting}</p> : <Loading label={view.greeting} />}>
          {view.guide ? (
            <div className="gwt-home__guide">
              {["github", "folder", "url"].map(id => (
                <button type="button" className="gwt-home__entry" key={id} data-home-entry={id} onClick={() => actions.addProject(id)}>
                  <span>{COPY.guide[id].label}</span>
                  <small>{COPY.guide[id].hint}</small>
                </button>
              ))}
            </div>
          ) : null}
          {view.noneOpen ? (
            <div className="gwt-home__options">
              <button type="button" className="wizard-button" data-home-entry="projects" onClick={actions.openProjects}>{COPY.projects}</button>
            </div>
          ) : null}
        </Message>

        {view.notices.map(notice => <p className="gwt-home__note gwt-home__note--error" role="alert" key={notice}>{notice}</p>)}

        {view.pmNote ? <p className="gwt-home__note" role="status" data-home-pm-note>{view.pmNote}</p> : null}

        {topics.map((topic, index) => topic.kind === "notice" ? (
          <p className="chat-notice chat-notice--past" key={topic.id} data-chat-notice="past"><Time iso={topic.createdAt} /> {topic.text}</p>
        ) : topic.kind === "new-conversation" ? (
          <p className="chat-notice chat-notice--past" key={topic.id} data-chat-notice="new-conversation">
            <Time iso={topic.createdAt} /> <b>{topic.text}</b>{topic.why ? <span className="chat-notice__why">{topic.why}</span> : null}
          </p>
        ) : topic.kind === "reply-waiting" ? (
          <Message key={topic.id} role="status" aria-label={replyState(topic) ?? COPY.replyWaiting} avatar={view.pm.avatar} name={view.pm.name} stance="watch" continued data-home-replying=""
            words={<span className="gwt-home__thinking"><span className="gwt-home__dots" aria-hidden="true"><i /><i /><i /></span>{replyState(topic) ? <small>{replyState(topic)}</small> : null}</span>} />
        ) : topic.kind === "decision" ? (
          <Question key={topic.id} topic={topic} view={view} highlighted={highlight === topic.id} place={place(topic.id)} actions={actions} onReply={reply} />
        ) : topic.kind === "answered" || topic.kind === "withdrawn" ? (
          <Ended key={topic.id} topic={topic} named={!view.inProject} busy={view.busy} highlighted={highlight === topic.id} place={place(topic.id)} actions={actions} />
        ) : topic.kind === "nothing-new" ? (
          <NothingNew key={topic.id} topic={topic} view={view} highlighted={highlight === topic.id} place={place(topic.id)} actions={actions} onReply={reply} />
        ) : (
          <Said key={topic.id} topic={topic} view={view} continued={continues(topics[index - 1], topic)} highlighted={highlight === topic.id} place={place(topic.id)}
            actions={actions} onReply={reply} onJump={jumpTo} onEdit={edit} />
        ))}
        {view.notes.map(notice => <Notice key={notice.id} notice={notice} onAction={actions.noticeAction} />)}
      </div>

      <form className="gwt-home__composer" aria-label={COPY.draft} onSubmit={submit}>
        <div className="gwt-home__box">
          {composer.replyTo ? (
            <div className="gwt-home__replychip" data-home-replychip>
              <button type="button" className="gwt-home__replychip-target" onClick={() => jumpTo(composer.replyTo.id)}>
                <span>{COPY.replyingTo(whoseWords(view, composer.replyTo))}</span>
                <b>{composer.replyTo.subject}</b>
              </button>
              <button type="button" className="gwt-home__replychip-clear" aria-label={COPY.clearReply} title={COPY.clearReply} onClick={actions.clearReply}>×</button>
            </div>
          ) : null}
          <ComposerFiles files={files} disabled={Boolean(composer.status)} actions={actions} />
          <textarea
            className="gwt-home__draft"
            ref={draftRef}
            rows={2}
            aria-label={COPY.draft}
            placeholder={answering ? COPY.draftReply : composer.replyTo ? COPY.draftReplyMessage : view.overall ? `Message ${view.pm.name}…` : COPY.draftNew}
            value={draft}
            readOnly={Boolean(composer.status)}
            onPaste={event => {
              const pasted = Array.from(event.clipboardData?.files ?? []);
              if (!pasted.length) return;
              event.preventDefault();
              actions.addFiles(pasted);
            }}
            onChange={event => setDraft(event.target.value)}
            onKeyDown={onDraftKeyDown}
          />
          <div className="gwt-home__box-row">
            {!answering ? <AttachButton disabled={Boolean(composer.status)} onChoose={actions.addFiles} /> : null}
            {composer.replyTo || !projects.length ? null : projects.length > 1 ? (
              <label className="gwt-home__to">{COPY.toWhom}{" "}
                <select
                  className="gwt-home__project"
                  aria-label={COPY.project}
                  data-home-project
                  value={bound ? target?.key ?? "" : mentioned ? mentioned.key : chosenProject}
                  disabled={Boolean(bound || mentioned)}
                  onChange={event => setChosenProject(event.target.value)}
                >
                  <option value="">{COPY.chooseProject}</option>
                  {projects.map(project => <option key={project.key} value={project.key}>{project.title}</option>)}
                </select>
              </label>
            ) : target ? <span className="gwt-home__to" data-home-to>{COPY.toWhom} <b>{view.inProject || view.overall ? view.pm.name : COPY.pmOf(projects[0].title)}</b></span> : null}
            <button type="submit" className="wizard-button primary gwt-home__send" data-home-send disabled={!canSend}
              aria-label={composer.replyTo ? COPY.sendReply : COPY.send} title={composer.replyTo ? COPY.sendReply : COPY.send}><SendArrow /></button>
          </div>
        </div>
        <p className="gwt-home__composer-status" aria-live="polite">
          {(composer.offline && written ? COPY.offline : "") || refused || composer.filesError || composer.status || composer.error || (files.some(file => file.state === "adding") ? COPY.adding : "") || (needsProject ? COPY.needProject : pmHint)}
        </p>
      </form>
    </section>
  );
}

// `@Project name` in the draft names the project (design item 123). The
// longest title wins so "@Alpha Two" never resolves to "Alpha". One in a quote
// is only told about.
function mentionProject(text, projects) {
  const lower = String(text ?? "").replace(/^> .*$/gm, "").toLowerCase();
  return [...projects].sort((a, b) => b.title.length - a.title.length).find(project => {
    if (project.mentionable === false) return false;
    const needle = `@${project.title.toLowerCase()}`;
    const at = lower.indexOf(needle);
    if (at < 0) return false;
    const next = lower[at + needle.length];
    return next === undefined || !/[\p{L}\p{N}_-]/u.test(next);
  }) ?? null;
}
