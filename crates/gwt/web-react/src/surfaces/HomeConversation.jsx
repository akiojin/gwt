import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { DecisionOptions } from "../components/DecisionOptions.jsx";
import { TaskMark } from "../components/TaskMark.jsx";
import { focusElement } from "../hosts/focus.js";
import { sendsOnEnter } from "../hosts/keys.js";
import { useFileDrop } from "../hosts/useFileDrop.js";
import { restoreScrollAnchor, scrollIntoCenter, scrollToEnd } from "../hosts/scroll.js";
import { localTimeLabel, relativeTimeLabel } from "./time-labels.js";
import { MarkdownTree } from "../hosts/MarkdownTree.jsx";

// Home: the conversation with the Project Manager (Issue #7639, SPEC #7007
// T-021). The store carries the view the host derived; this surface keeps
// only what belongs to the screen itself: the draft, the chosen project, the
// search text, the open confirmation and the message a jump highlights.
//
// One timeline, oldest at the top and newest at the bottom (design items 229,
// 230, 250): settled topics first, then what is still open. A decision is a
// PM message with its choices inside it (item 226), and every reply goes
// through the one composer at the bottom (item 227).
const selectView = state => state;

// Every string this surface shows.
const COPY = {
  conversation: "Conversation with the Project Manager",
  you: "You",
  replyWaiting: "Project Manager is replying",
  to: project => `to ${project}`,
  decisionWaiting: "Decision waiting",
  allDecisions: "View all decisions",
  waitingFor: label => `waiting since ${label}`,
  reply: "Reply to this topic",
  replyMessage: "Reply to this message",
  quoted: "Show the message this answers",
  terminal: "Terminal",
  noTerminal: "The PM is not running",
  later: "Decide later",
  own: "Answer in your own words",
  openTask: number => `Open task #${number}`,
  resolvedSearch: "Search resolved topics",
  resolvedSearchPlaceholder: "Search resolved topics…",
  resolved: "Resolved",
  resolvedNone: "No resolved topic matches.",
  yourAnswer: "Your answer",
  remove: "Delete this topic",
  removeTitle: "Delete this topic?",
  removeBody: subject => `"${subject}" is removed from this conversation. The answer you sent stays with the project.`,
  removeConfirm: "Delete topic",
  cancel: "Cancel",
  replyingTo: "Replying to",
  clearReply: "Stop replying",
  draft: "Message to the Project Manager",
  draftNew: "Start a new topic… (name a project with @Project name)",
  draftReply: "Write your answer…",
  draftReplyMessage: "Write your reply…",
  send: "Send",
  sendReply: "Reply",
  project: "Send to project",
  chooseProject: "Choose a project…",
  noProject: "Open a project first. Its Project Manager reads what you write here.",
  needProject: "Choose the project this is for, or name it with @Project name.",
  noPm: project => `No Project Manager is running for ${project}. Open the project to start one.`,
  guide: {
    github: { label: "Import from GitHub", hint: "Pick a repository and it becomes a project." },
    folder: { label: "Open a folder", hint: "Use a folder on this computer as a project." },
    url: { label: "Clone from a URL", hint: "Paste the address of a GitHub repository." },
  },
  projects: "Open Projects",
  passedTo: "Passed to",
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
// More projects than this are offered as one list instead of buttons.
const maxRouteButtons = 3;

function Time({ iso }) {
  const label = relativeTimeLabel(iso);
  if (!label) return null;
  return <time dateTime={iso} title={localTimeLabel(iso) ?? undefined}>{label}</time>;
}

function PmFace({ avatar }) {
  return (
    <span className="gwt-home__face" aria-hidden="true">
      {avatar.imageUrl ? <img className="agent-avatar-image" src={avatar.imageUrl} alt="" /> : avatar.glyph}
    </span>
  );
}

function Lines({ lines }) {
  return lines.map((line, index) => <p key={index}>{line}</p>);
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

// What a reply answers. It leads back there while that message is loaded.
function Quote({ quote, onJump }) {
  const words = <><span aria-hidden="true">↩</span><span>{quote.text}</span></>;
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
function CancelMessage({ passedTo, busy, onCancel }) {
  const [asking, setAsking] = useState(false);
  if (!asking || !passedTo.length) {
    return <button type="button" className="text-button" data-home-cancel disabled={busy} aria-expanded={passedTo.length ? false : undefined}
      onClick={() => (passedTo.length ? setAsking(true) : onCancel())}>{COPY.cancelMessage}</button>;
  }
  return (
    <div className="gwt-home__confirm" role="group" aria-label={COPY.cancelPassed.title} data-home-cancel-ask>
      <b>{COPY.cancelPassed.title}</b>
      <p>{COPY.cancelPassed.body(passedTo)}</p>
      <div className="gwt-home__options">
        <button type="button" className="wizard-button" autoFocus onClick={() => setAsking(false)}>{COPY.cancelPassed.keep}</button>
        <button type="button" className="wizard-button destructive" data-home-cancel-confirm disabled={busy} onClick={() => { setAsking(false); onCancel(); }}>{COPY.cancelMessage}</button>
      </div>
    </div>
  );
}

// Where the overall PM passed a message, and the one action that puts it right.
function MessageRoute({ topic, projects, latest, busy, actions }) {
  const { messageId, sentTo, candidates, movable, cancellable, passedTo } = topic.route;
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
            {target.state === "unavailable" ? <button type="button" className="text-button" onClick={actions.openProjects}>{COPY.projects}</button> : null}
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
    {cancellable ? <CancelMessage passedTo={passedTo} busy={busy} onCancel={() => actions.cancelMessage(messageId)} /> : null}
  </>;
}

const clipboardImageTypes = new Set(["image/png", "image/jpeg", "image/webp"]);
const maxAttachments = 16;

function Attachments({ attachments, onRemove, disabled }) {
  if (!attachments?.length) return null;
  return <ul className="gwt-home__attachments" aria-label={onRemove ? "Draft attachments" : "Attachments"}>
    {attachments.map(({ name, preview, id }) => (
      <li key={id}>
        {preview ? <img src={preview} alt={name} /> : <span>{name}</span>}
        {onRemove ? <button type="button" className="wizard-button" disabled={disabled}
          aria-label={`Remove ${name}`} onClick={() => onRemove(id)}>×</button> : null}
      </li>
    ))}
  </ul>;
}

// `drafts` keeps what was typed while a project's page shows its other tab.
export function HomeConversation({ store, actions, drafts }) {
  const view = useStoreSelector(store, selectView);
  const kept = drafts?.current;
  const restored = kept?.sentCount === view.composer.sentCount ? kept : null;
  const [draft, setDraft] = useState(restored?.draft ?? "");
  const [attachments, setAttachments] = useState(restored?.attachments ?? []);
  const [attachmentError, setAttachmentError] = useState("");
  const [uploading, setUploading] = useState(false);
  const uploadsInFlight = useRef(false);
  const uploadedFiles = useRef(new Map());
  const attachmentSendCount = useRef(null);
  const nextAttachmentId = useRef(0);
  const fileInputRef = useRef(null);
  const [fileSelection, setFileSelection] = useState(0);
  const [chosenProject, setChosenProject] = useState("");
  const [query, setQuery] = useState("");
  const [removing, setRemoving] = useState(null);
  const [highlight, setHighlight] = useState(null);
  const logRef = useRef(null);
  const draftRef = useRef(null);
  const dialogRef = useRef(null);
  const removeTriggerRef = useRef(null);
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
      if (composer.sentCount === attachmentSendCount.current) {
        setAttachments([]);
        attachmentSendCount.current = null;
      }
    }
  }, [composer.sentCount]);

  // A question or a task asked about elsewhere starts the message, once.
  const quoted = useRef(kept?.quote);
  useEffect(() => {
    if (!view.quote || view.quote.id === quoted.current) return;
    quoted.current = view.quote.id;
    setDraft(typed => [typed, view.quote.text].filter(Boolean).join("\n\n"));
  }, [view.quote]);

  useEffect(() => {
    if (drafts) drafts.current = { draft, attachments, sentCount: composer.sentCount, quote: quoted.current };
  }, [drafts, view.quote, draft, attachments, composer.sentCount]);

  useEffect(() => {
    if (!removing) return undefined;
    focusElement(dialogRef.current?.querySelector("[data-home-remove-cancel]"));
    const onKeyDown = event => {
      if (event.key === "Escape") closeRemove();
    };
    const document = dialogRef.current.ownerDocument;
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [removing]);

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

  const reply = id => {
    actions.reply(id);
    focusElement(draftRef.current);
  };
  const closeRemove = () => {
    setRemoving(null);
    focusElement(removeTriggerRef.current);
  };

  // Where a new message goes: the project it names, else the one chosen, else
  // the only open project. Never a silent pick among several.
  const projects = composer.projects;
  const mentioned = mentionProject(draft, projects);
  // An answer goes to a decision, a reply to the PM that wrote the message.
  const answering = Boolean(composer.replyTo && !composer.replyTo.message);
  const target = answering ? { key: composer.replyTo.projectKey }
    : composer.replyTo ? projects.find(project => project.key === composer.replyTo.projectKey) ?? null
    : mentioned ?? projects.find(project => project.key === chosenProject) ?? (projects.length === 1 ? projects[0] : null);
  const needsProject = !composer.replyTo && !target && projects.length > 1 && draft.trim() !== "";
  // The answer to a decision goes to the project's queue, which needs no PM.
  const pmHint = answering ? "" : !projects.length ? (draft.trim() && !view.overall ? COPY.noProject : "") : !target ? "" : target.hint || (target.pmAvailable ? "" : COPY.noPm(target.title));
  const reachable = answering || Boolean(target?.pmAvailable && target.sendable);
  const canSend = Boolean(draft.trim()) && Boolean(target) && !view.busy && reachable && !uploading;
  const canAttach = !answering && !view.busy && !uploading;
  const addAttachments = files => {
    if (!canAttach || !files.length) return;
    if (attachments.length + files.length > maxAttachments) {
      setAttachmentError(`Choose up to ${maxAttachments} attachments.`);
      return;
    }
    setAttachmentError("");
    const added = files.map(file => ({
      file,
      name: file.name,
      id: ++nextAttachmentId.current,
      preview: clipboardImageTypes.has(file.type) ? URL.createObjectURL(file) : null,
    }));
    setAttachments(current => [...current, ...added]);
  };
  const removeAttachment = id => {
    const removed = attachments.find(attachment => attachment.id === id);
    if (removed?.preview) URL.revokeObjectURL(removed.preview);
    uploadedFiles.current.delete(id);
    setAttachments(current => current.filter(attachment => attachment.id !== id));
    setAttachmentError("");
  };
  const drop = useFileDrop(canAttach ? addAttachments : null);
  const submit = async event => {
    event?.preventDefault();
    if (!canSend || uploadsInFlight.current) return;
    attachmentSendCount.current = null;
    if (answering || !attachments.length) {
      actions.submit(draft, target.key);
      return;
    }
    uploadsInFlight.current = true;
    setUploading(true);
    setAttachmentError("");
    try {
      const uploads = [];
      for (const { id, file } of attachments) {
        // A retry sends only what has not arrived yet.
        if (!uploadedFiles.current.has(id)) uploadedFiles.current.set(id, await actions.uploadAttachment(file));
        uploads.push({ ...uploadedFiles.current.get(id), source: "uploaded" });
      }
      if (actions.submit(draft, target.key, attachments, uploads)) {
        attachmentSendCount.current = composer.sentCount + 1;
        // gwt takes each upload once, so a later attempt uploads again.
        uploadedFiles.current.clear();
      } else {
        setAttachmentError("The message could not be sent. Your attachments are kept.");
      }
    } catch (error) {
      setAttachmentError(`Attachment upload failed: ${error.message}`);
    } finally {
      uploadsInFlight.current = false;
      setUploading(false);
    }
  };
  const onDraftKeyDown = event => {
    if (sendsOnEnter(event)) submit(event);
  };

  const needle = query.trim().toLowerCase();
  const resolved = view.resolved.filter(entry => !needle
    || [entry.subject, entry.project, entry.answer].some(text => String(text ?? "").toLowerCase().includes(needle)));

  return (
    <section className="gwt-home" data-home aria-label={COPY.conversation} {...drop}>
      <header className="gwt-home__head">
        <PmFace avatar={view.pm.avatar} />
        <div className="gwt-home__who">
          <h1 className="gwt-home__name">{view.pm.name}</h1>
          <p className="gwt-home__sub">
            {view.pm.role}
            {" · "}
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
        {!view.inProject ? <button type="button" className="text-button" data-home-tasks disabled={!view.composer.projects.length} onClick={actions.openTasks}>Themes</button> : null}
        {view.terminal ? <button type="button" className="text-button gwt-home__terminal" data-home-terminal disabled={!view.terminal.windowId}
          title={view.terminal.windowId ? undefined : COPY.noTerminal} onClick={actions.openTerminal}>{COPY.terminal}</button> : null}
      </header>
      {view.present ? <PmPresent present={view.present} /> : null}

      <div className="gwt-home__timeline" role="log" aria-label={COPY.conversation} ref={logRef} tabIndex={0} onScroll={scrollTimeline}>
        {view.resolved.length ? (
          <div className="gwt-home__resolved" data-home-resolved>
            <input
              type="search"
              className="gwt-home__search"
              aria-label={COPY.resolvedSearch}
              placeholder={COPY.resolvedSearchPlaceholder}
              value={query}
              onChange={event => setQuery(event.target.value)}
            />
            {resolved.length ? resolved.map(entry => (
              <details className="gwt-home__settled" key={entry.id} data-home-topic={entry.id}>
                <summary>
                  <span className="gwt-home__chip gwt-home__chip--done">{COPY.resolved}</span>
                  <span className="gwt-home__settled-subject">{entry.subject}</span>
                  <span className="gwt-home__settled-answer">{entry.answer}</span>
                </summary>
                <div className="gwt-home__settled-body">
                  <article className="gwt-home__msg gwt-home__msg--pm">
                    <p className="gwt-home__meta"><PmFace avatar={view.pm.avatar} /><span className="gwt-home__meta-name">{view.pm.name}</span><span>{entry.project}</span></p>
                    <Lines lines={entry.lines} />
                  </article>
                  <article className="gwt-home__msg gwt-home__msg--me" aria-label={COPY.yourAnswer}>
                    <p className="gwt-home__meta"><span className="gwt-home__meta-name">{COPY.you}</span><Time iso={entry.answeredAt} /></p>
                    <p>{entry.answer}</p>
                  </article>
                  <button
                    type="button"
                    className="text-button"
                    data-home-remove={entry.id}
                    onClick={event => { removeTriggerRef.current = event.currentTarget; setRemoving(entry); }}
                  >
                    {COPY.remove}
                  </button>
                </div>
              </details>
            )) : <p className="gwt-home__note">{COPY.resolvedNone}</p>}
          </div>
        ) : null}

        <article className="gwt-home__msg gwt-home__msg--pm" data-home-greeting>
          <p className="gwt-home__meta"><PmFace avatar={view.pm.avatar} /><span className="gwt-home__meta-name">{view.pm.name}</span></p>
          <p>{view.greeting}</p>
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
        </article>

        {view.notices.map(notice => <p className="gwt-home__note gwt-home__note--error" role="alert" key={notice}>{notice}</p>)}

        {view.pmNote ? <p className="gwt-home__note" role="status" data-home-pm-note>{view.pmNote}</p> : null}

        {topics.map(topic => topic.kind === "notice" ? (
          <p className="chat-notice chat-notice--past" key={topic.id} data-chat-notice="past"><Time iso={topic.createdAt} /> {topic.text}</p>
        ) : topic.kind === "new-conversation" ? (
          <p className="chat-notice chat-notice--past" key={topic.id} data-chat-notice="new-conversation">
            <Time iso={topic.createdAt} /> <b>{topic.text}</b>{topic.why ? <span className="chat-notice__why">{topic.why}</span> : null}
          </p>
        ) : topic.kind === "reply-waiting" ? (
          <article className="gwt-home__msg gwt-home__msg--pm" key={topic.id} role="status" aria-label={COPY.replyWaiting}>
            …
          </article>
        ) : topic.kind === "decision" ? (
          <article
            className={`gwt-home__msg gwt-home__msg--pm${highlight === topic.id ? " is-highlighted" : ""}`}
            key={topic.id}
            data-home-topic={topic.id}
            data-decision-waiting=""
            tabIndex={-1}
            ref={node => { if (node) messageRefs.current.set(topic.id, node); else messageRefs.current.delete(topic.id); }}
          >
            <p className="gwt-home__meta">
              <PmFace avatar={view.pm.avatar} />
              <span className="gwt-home__meta-name">{view.pm.name}</span>
              <span>{topic.project}</span>
              <TaskLink topic={topic} actions={actions} />
              <span className="gwt-home__chip gwt-home__chip--waiting">{COPY.decisionWaiting}</span>
              <button type="button" className="gwt-home__reply" data-home-reply={topic.id} title={COPY.reply} aria-label={COPY.reply} onClick={() => reply(topic.id)}>↩</button>
              <span className="gwt-home__subject">
                {topic.subject}
                {relativeTimeLabel(topic.createdAt) ? <>{" · "}<span title={localTimeLabel(topic.createdAt) ?? undefined}>{COPY.waitingFor(relativeTimeLabel(topic.createdAt))}</span></> : null}
              </span>
            </p>
            <Lines lines={topic.lines} />
            <DecisionOptions options={topic.options} busy={view.busy} onAnswer={index => actions.answer(topic.id, index)} />
            <div className="need-actions">
              <button type="button" className="text-button" data-home-own disabled={view.busy} onClick={() => reply(topic.id)}>{COPY.own}</button>
              <button type="button" className="text-button" data-home-defer disabled={view.busy} onClick={() => actions.defer(topic.id)}>{COPY.later}</button>
            </div>
            <Attachments attachments={topic.attachments} />
            {topic.status ? <p className="gwt-home__status" role="status">{topic.status}</p> : null}
            {topic.error ? <p className="gwt-home__status gwt-home__status--error" role="alert">{topic.error}</p> : null}
          </article>
        ) : (
          <article
            className={`gwt-home__msg gwt-home__msg--${topic.kind === "pm-message" || topic.author ? "pm" : "me"}${highlight === topic.id ? " is-highlighted" : ""}`}
            key={topic.id}
            data-home-sent={topic.status ? topic.id : undefined}
            tabIndex={-1}
            ref={node => { if (node) messageRefs.current.set(topic.id, node); else messageRefs.current.delete(topic.id); }}
          >
            <p className="gwt-home__meta">
              <span className="gwt-home__meta-name">{topic.author?.name ?? (topic.kind === "pm-message" ? view.pm.name : COPY.you)}</span>
              {topic.author ? <span>{topic.author.note}</span> : topic.kind === "pm-message" ? <><span>{topic.project}</span><TaskLink topic={topic} actions={actions} /></> : topic.project ? <span>{COPY.to(topic.project)}</span> : null}
              <Time iso={topic.createdAt} />
              {topic.kind === "pm-message" ? <button type="button" className="gwt-home__reply" data-home-reply={topic.id} title={COPY.replyMessage}
                aria-label={COPY.replyMessage} onClick={() => reply(topic.id)}>↩</button> : null}
            </p>
            {topic.quote ? <Quote quote={topic.quote} onJump={jumpTo} /> : null}
            {topic.textTree?.length
              ? <MarkdownTree nodes={topic.textTree} fallback={topic.lines[0]} />
              : <Lines lines={topic.lines} />}
            <Attachments attachments={topic.attachments} />
            {topic.route ? <MessageRoute topic={topic} projects={view.routes} latest={topic.id === view.latestRoute} busy={view.busy} actions={actions} /> : null}
            {topic.sourceUrl ? <a className="text-button gwt-home__source" data-home-source href={topic.sourceUrl}>{COPY.report(topic.project)}</a> : null}
            {topic.status ? <p className="gwt-home__status" role="status">{topic.status}</p> : null}
            {topic.held ? <button type="button" className="text-button" data-home-held-cancel disabled={view.busy} onClick={() => actions.cancelMessage(topic.held, true)}>{COPY.cancelMessage}</button> : null}
            {topic.error ? <p className="gwt-home__status gwt-home__status--error" role="alert">{topic.error}</p> : null}
          </article>
        ))}
        {view.notes.map(notice => <Notice key={notice.id} notice={notice} onAction={actions.noticeAction} />)}
      </div>

      <form className="gwt-home__composer" aria-label={COPY.draft} onSubmit={submit}>
        {composer.replyTo ? (
          <div className="gwt-home__replychip" data-home-replychip>
            <button type="button" className="gwt-home__replychip-target" onClick={() => jumpTo(composer.replyTo.id)}>
              <span>{COPY.replyingTo}</span>
              <b>{composer.replyTo.subject}</b>
            </button>
            <button type="button" className="gwt-home__replychip-clear" aria-label={COPY.clearReply} title={COPY.clearReply} onClick={actions.clearReply}>×</button>
          </div>
        ) : null}
        {!answering ? <Attachments attachments={attachments} onRemove={removeAttachment} disabled={!canAttach} /> : null}
        <div className="gwt-home__compose-row">
          {!answering ? <>
            <input key={fileSelection} type="file" ref={fileInputRef} multiple hidden onChange={event => {
              addAttachments(Array.from(event.target.files));
              setFileSelection(selection => selection + 1);
            }} />
            <button type="button" className="wizard-button" disabled={!canAttach}
              onClick={() => fileInputRef.current.click()}>Attach files</button>
          </> : null}
          <textarea
            className="gwt-home__draft"
            ref={draftRef}
            rows={2}
            aria-label={COPY.draft}
            placeholder={answering ? COPY.draftReply : composer.replyTo ? COPY.draftReplyMessage : view.overall ? `Message ${view.pm.name}…` : COPY.draftNew}
            value={draft}
            readOnly={uploading || (view.busy && Boolean(composer.status))}
            onPaste={event => {
              if (!canAttach) return;
              const images = Array.from(event.clipboardData.files).filter(file => clipboardImageTypes.has(file.type));
              if (!images.length) return;
              event.preventDefault();
              addAttachments(images);
            }}
            onChange={event => setDraft(event.target.value)}
            onKeyDown={onDraftKeyDown}
          />
          {!composer.replyTo && projects.length > 1 ? (
            <select
              className="gwt-home__project"
              aria-label={COPY.project}
              data-home-project
              value={mentioned ? mentioned.key : chosenProject}
              disabled={Boolean(mentioned)}
              onChange={event => setChosenProject(event.target.value)}
            >
              <option value="">{COPY.chooseProject}</option>
              {projects.map(project => <option key={project.key} value={project.key}>{project.title}</option>)}
            </select>
          ) : null}
          <button type="submit" className="wizard-button primary" data-home-send disabled={!canSend}>
            {composer.replyTo ? COPY.sendReply : COPY.send}
          </button>
        </div>
        <p className="gwt-home__composer-status" aria-live="polite">
          {(uploading ? "Uploading attachments…" : attachmentError) || composer.status || composer.error || (needsProject ? COPY.needProject : pmHint)}
        </p>
      </form>

      {removing ? createPortal(
        <div className="modal-backdrop open" data-home-remove-dialog>
          <div className="modal-shell" role="dialog" aria-modal="true" aria-labelledby="gwt-home-remove-title" ref={dialogRef}>
            <div className="modal-header"><h2 id="gwt-home-remove-title">{COPY.removeTitle}</h2></div>
            <div className="modal-body"><p>{COPY.removeBody(removing.subject)}</p></div>
            <div className="modal-footer">
              <button type="button" className="wizard-button" data-home-remove-cancel onClick={closeRemove}>{COPY.cancel}</button>
              <button
                type="button"
                className="wizard-button primary"
                data-home-remove-confirm
                onClick={() => { actions.deleteTopic(removing.id); setRemoving(null); focusElement(logRef.current); }}
              >
                {COPY.removeConfirm}
              </button>
            </div>
          </div>
        </div>,
        logRef.current.ownerDocument.body,
      ) : null}
    </section>
  );
}

// `@Project name` in the draft names the project (design item 123). The
// longest title wins so "@Alpha Two" never resolves to "Alpha".
function mentionProject(text, projects) {
  const lower = String(text ?? "").toLowerCase();
  return [...projects].sort((a, b) => b.title.length - a.title.length).find(project => {
    if (project.mentionable === false) return false;
    const needle = `@${project.title.toLowerCase()}`;
    const at = lower.indexOf(needle);
    if (at < 0) return false;
    const next = lower[at + needle.length];
    return next === undefined || !/[\p{L}\p{N}_-]/u.test(next);
  }) ?? null;
}
