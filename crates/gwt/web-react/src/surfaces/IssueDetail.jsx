import { memo, useRef } from "react";
import { IssueAction, IssueMenu, QueueAnyway, withTaskLinks } from "../components/IssueActions.jsx";
import { IssueNotice, RenderGuard } from "../components/IssueNotice.jsx";
import { explainedProps } from "../components/explained.js";
import { ThemeKind } from "../components/ThemeKind.jsx";
import { MarkdownTree } from "../hosts/MarkdownTree.jsx";
import { goToSection } from "../hosts/focus.js";
import { useDraft } from "../hosts/useDraft.js";
import { ProjectAutonomy } from "./ProjectAutonomy.jsx";
import { Answered, Item, Question, Stop, StopState } from "./TaskConversation.jsx";
import { say, said } from "../../../web/say.js";

// The Issue of one task, in the place of the list: one issue, and what can be done with it. The
// model decides what is shown (`view`); this draws it and names the choice.

function CompactButton({ action, primary = false, children, ...rest }) {
  return <button type="button" className={`wizard-button is-compact${primary ? " primary" : ""}`} data-action={action} {...rest}>{children}</button>;
}

function ExternalLink({ href, children, ...rest }) {
  return <a href={href} target="_blank" rel="noopener noreferrer" {...rest}>{children}</a>;
}

// `content` is what the host already parsed; nothing here reads HTML.
const Content = memo(function Content({ content, className }) {
  return content.type === "markdown_tree"
    ? <MarkdownTree nodes={content.nodes} className={className} fallback={content.body || ""} />
    : <div className={`${className}${content.type === "text" ? "" : " knowledge-markdown-body"} is-plaintext`}>{content.body || ""}</div>;
});

function Badge({ badge, className = "knowledge-row-badge", ...rest }) {
  return <span className={className} data-tone={badge.tone} data-state-key={badge.key} {...explainedProps(badge.explained, { focusable: true })} {...rest}>{badge.label}</span>;
}

function ActionBand({ view, onRun }) {
  return <div className="knowledge-detail-actions issue-detail-actions" role="group" aria-label={say`Task #${view.number} actions`} data-phase={view.band.phase}>
    {view.band.actions.map(action => action.href
      ? <ExternalLink key={action.id} className="wizard-button is-compact primary" data-action={action.id} href={action.href}>{action.label}</ExternalLink>
      : <IssueAction key={action.id} action={action} onRun={onRun} />)}
    <IssueMenu number={view.number} actions={view.band.overflow} onRun={onRun} />
  </div>;
}

function Facts({ facts }) {
  return <dl>{facts.map(([term, text, pages = []]) => [<dt key={`${term}:term`}>{term}</dt>, <dd key={`${term}:text`}>{text}
    {pages.map(page => <span key={page.name} className="issue-check-result"><ExternalLink href={page.url}>{say`See the result of ${page.name}`}</ExternalLink></span>)}</dd>])}</dl>;
}

// Stopping a task asks and answers as on its conversation (FR-074).
export function StopTask({ stop, number, onStop, onClose }) {
  return <>
    {stop.asking && <Stop number={number} actions={{ stop: onStop }} onClose={onClose} />}
    {stop.state && !stop.asking && <StopState stop={stop.state} actions={{ stop: onStop }} />}
  </>;
}

const CLOSE_PREVIEW = { text: say`Return to the list of tasks.`, key: "close-preview" };

// The head of a task's Issue, the same as on the task's conversation, which is
// one press away once somebody worked on it.
function Tabs({ begun, actions }) {
  return <header className="task-talk__head issue-detail-tabs">
    <button type="button" className="text-button" data-action="close-issue-preview" {...explainedProps(CLOSE_PREVIEW)} onClick={actions.closePreview}>{say`‹ Tasks`}</button>
    {begun && <div className="settings-segment task-talk__tabs" role="group" aria-label={say`View`}>
      {[["conversation", say`Conversation`], ["terminal", say`Terminal`]].map(([id, label]) =>
        <button key={id} type="button" data-task-view={id} aria-pressed={false} onClick={() => actions.openTask(id)}>{label}</button>)}
      <button type="button" data-task-view="issue" aria-pressed={true}>{say`Details`}</button>
    </div>}
  </header>;
}

function EditError({ error }) {
  return error ? <p className="issue-edit-error" role="alert">{said(error)}</p> : null;
}

function TitleForm({ title, number, actions }) {
  const [draft, setDraft] = useDraft(title.draft, value => actions.draft("title", value));
  return <form className="issue-title-form" onSubmit={event => { event.preventDefault(); actions.saveTitle(); }}>
    <input type="text" required maxLength={256} value={draft} data-issue-draft={`title:${number}`} aria-label={say`Title of task #${number}`}
      disabled={title.busy} onChange={event => setDraft(event.target.value)}
      onKeyDown={event => {
        if (event.key !== "Escape") return;
        event.preventDefault();
        event.stopPropagation();
        actions.cancel("title");
      }} />
    <CompactButton type="submit" action="save-issue-title" primary disabled={title.busy}>{title.busy ? say`Saving…` : say`Save`}</CompactButton>
    <CompactButton action="cancel-issue-title" disabled={title.busy} onClick={() => actions.cancel("title")}>{say`Cancel`}</CompactButton>
    <EditError error={title.error} />
  </form>;
}

function Title({ title, number, actions }) {
  if (title.draft !== undefined) return <TitleForm title={title} number={number} actions={actions} />;
  return <div className="issue-detail-title-row">
    <h3 className="knowledge-detail-title issue-detail-title">{title.text}</h3>
    {title.editable && <CompactButton action="rename-issue" aria-label={say`Rename task #${number}`} onClick={() => actions.edit("title")}>{say`Rename`}</CompactButton>}
  </div>;
}

function Provenance({ queuedBy }) {
  return <div className="issue-detail-provenance" {...explainedProps(queuedBy.explained, { focusable: true })}>{queuedBy.label}</div>;
}

function Header({ view, actions }) {
  const { status, home } = view;
  return <div className="knowledge-detail-header issue-detail-header">
    {view.theme && <button type="button" className="task-theme" data-action="open-theme" onClick={() => actions.openTheme(view.theme.number)}><ThemeKind />{view.theme.title}<span aria-hidden="true">›</span></button>}
    <div className="issue-detail-id">
      <span className="knowledge-detail-subtitle issue-detail-number">{`#${view.number}`}</span>
      {view.branch && <span className="issue-detail-branch">{view.branch}</span>}
    </div>
    <Title title={view.title} number={view.number} actions={actions} />
    <div className="issue-detail-status">
      {status.group && <span className="issue-detail-state" data-group={status.group.key}>{status.group.label}</span>}
      {status.plain ? null : <Badge badge={status.badge} />}
      {status.reason && <span className="knowledge-row-secondary-item" data-key="reason">{status.reason}</span>}
      {status.pr && <span className="knowledge-row-secondary-item" data-key="pr">{status.pr}</span>}
      {status.labels.map(label => <span key={label} className="knowledge-chip">{label}</span>)}
    </div>
    {view.queuedBy && <Provenance queuedBy={view.queuedBy} />}
    {view.priority && <>
      <div className="issue-detail-priority">{view.priority.label}</div>
      {view.priority.assignment && <div className="issue-detail-priority-assignment">
        {say`Set by ${view.priority.assignment.by}`}
        {view.priority.assignment.time && <> · <time dateTime={view.priority.assignment.time.at} title={view.priority.assignment.time.title}>{view.priority.assignment.time.text}</time></>}
      </div>}
    </>}
    <ActionBand view={view} onRun={actions.run} />
    {/* It stands empty before, so that what is written into it is read out. */}
    <p className="issue-queue-feedback" role="status">{view.queueAnswer?.text}</p>
    {view.queueAnswer?.held && <QueueAnyway onAdd={() => actions.changeQueue(view.queueAnswer.held)} />}
    <div className="issue-detail-home">
      {home.answer && <CompactButton action="answer-on-home" primary onClick={actions.answerOnHome}>{say`Answer in Needs you`}</CompactButton>}
      <CompactButton action="ask-pm" onClick={actions.askPm}>{say`Ask the PM about this`}</CompactButton>
      {view.github && <ExternalLink className="wizard-button is-compact" data-action="open-on-github" href={view.github}>{say`Open on GitHub`}</ExternalLink>}
      {home.close && <CompactButton action="close-issue" onClick={() => actions.edit("close")}>{say`Close task`}</CompactButton>}
    </div>
  </div>;
}

function Progress({ label, items, done, total, onRemove, children }) {
  if (total === 0) return null;
  return <section className="issue-detail-ac" aria-label={label}>
    {children}
    <div className="issue-detail-ac-head">
      <span className="issue-detail-ac-title">{label}</span>
      <span className="issue-detail-ac-count">{`${done} / ${total}`}</span>
    </div>
    <div className="issue-detail-ac-gauge" role="progressbar" aria-label={say`${label} done##progress`} aria-valuemin={0} aria-valuemax={total} aria-valuenow={done}>
      <span className="issue-detail-ac-fill" style={{ width: `${Math.round((done / total) * 100)}%` }} />
    </div>
    {items.length > 0 && <ul className="issue-detail-ac-list">{items.map((item, index) =>
      <li key={index} className={`issue-detail-ac-item${item.id ? "" : " issue-detail-subtask-item"}`} data-done={String(Boolean(item.done))}>
        <span className="issue-detail-ac-mark">{item.done ? "✓" : "○"}</span>
        {item.id && <span className="issue-detail-ac-id">{item.id}</span>}
        {item.nodes ? <MarkdownTree nodes={item.nodes} className="issue-detail-ac-text" fallback={item.text} />
          : <span className="issue-detail-ac-text">{item.text}</span>}
        {onRemove && item.remove_at != null
          && <button type="button" aria-label={say`Remove subtask ${item.text}`} onClick={() => onRemove(item)}>{say`Remove`}</button>}
      </li>)}</ul>}
  </section>;
}

function CloseConfirm({ view, actions }) {
  const { number, closing } = view;
  return <section className="issue-close-confirm" role="group" aria-label={say`Close task #${number}`}>
    <b>{say`Close #${number}?`}</b>
    <ul>
      {closing.agents && <li>{say`${closing.agents} stops working on it.`}</li>}
      <li>{say`The GitHub issue is closed too.`}</li>
      <li>{say`It leaves this list. It still opens from its theme, Search or a link.`}</li>
    </ul>
    <div className="issue-detail-home">
      <CompactButton action="close-issue-done" primary disabled={closing.busy} onClick={() => actions.closeIssue("completed")}>{say`Close as finished`}</CompactButton>
      <CompactButton action="close-issue-not-needed" disabled={closing.busy} onClick={() => actions.closeIssue("not_needed")}>{say`Close as not needed`}</CompactButton>
      <CompactButton action="cancel-close-issue" disabled={closing.busy} onClick={() => actions.cancel("close")}>{say`Cancel`}</CompactButton>
    </div>
    {closing.busy && <p className="issue-comments-empty">{say`Closing…`}</p>}
    <EditError error={closing.error} />
  </section>;
}

function Agents({ view, actions }) {
  return <section className="knowledge-section issue-detail-agents" aria-label={say`Agents on task #${view.number}`}>
    <div className="knowledge-section-title">{say`Agents · ${view.agents.length}`}</div>
    <ul className="issue-detail-agent-list">{view.agents.map(agent =>
      <li key={agent.windowId} className="issue-detail-agent" data-window-id={agent.windowId}>
        <div className="issue-detail-agent-copy">
          <span className="issue-detail-agent-name">{agent.name}</span>
          <span className="issue-detail-agent-tool">{agent.tool}</span>
          {agent.activity && <span className="issue-detail-agent-activity">{agent.activity}</span>}
        </div>
        <span className="knowledge-row-badge" data-tone={agent.status.tone}>{agent.status.label}</span>
        <CompactButton action="open-agent-terminal" aria-label={say`Open the terminal of ${agent.name}`}
          onClick={() => actions.openAgent(agent.windowId)}>{say`Open terminal`}</CompactButton>
      </li>)}</ul>
  </section>;
}

function PullRequest({ view }) {
  const { number, url, facts } = view.pullRequest;
  return <section className="knowledge-section issue-pull-request" aria-label={say`Pull request of task #${view.number}`}>
    <div className="knowledge-section-title">{say`Pull request`}{" "}{url
      ? <ExternalLink href={url}>{`#${number}`}</ExternalLink> : <span>{`#${number}`}</span>}</div>
    <Facts facts={facts} />
  </section>;
}

// One agent does this task and the others in one piece of work.
function Together({ view, actions }) {
  return <section className="knowledge-section issue-together" aria-label={say`Tasks done together with #${view.number}`}>
    <div className="knowledge-section-title">{say`Works together with`}</div>
    <p>{view.together.map(other => <CompactButton key={other} action="open-together" onClick={() => actions.openIssue(other)}>{`#${other}`}</CompactButton>)}</p>
    <p>{say`One agent does these tasks in one piece of work. The Project Manager put them together, and can separate them.`}</p>
    <CompactButton action="ask-to-separate" onClick={() => actions.askToSeparate(view.together)}>{say`Ask the PM to separate them`}</CompactButton>
  </section>;
}

function Operation({ id, title, status, children }) {
  return <div className="issue-detail-operation" data-operation={id}>
    <div className="issue-detail-operation-copy">
      <span className="issue-detail-operation-title">{title}</span>
      <span className="issue-detail-operation-status">{status}</span>
    </div>
    <div className="issue-detail-operation-actions">{children}</div>
  </div>;
}

function Operations({ view, actions, onPastSessions }) {
  const { priority, sessions } = view.operations;
  return <section className="knowledge-section issue-detail-operations" aria-label={say`Task #${view.number} operations`}>
    <div className="knowledge-section-title">{say`Operations`}</div>
    <Operation id="priority" title={say`Priority`} status={priority.status}>
      {priority.actions.map(action => <IssueAction key={action.id} action={action} onRun={actions.run} />)}
    </Operation>
    <Operation id="sessions" title={say`Sessions`} status={sessions.status}>
      {sessions.open && <IssueAction action={sessions.open} onRun={actions.run} />}
      {sessions.past && <CompactButton action="show-past-sessions" aria-label={say`Show past sessions for task #${view.number}`}
        onClick={onPastSessions}>{say`Past sessions`}</CompactButton>}
    </Operation>
  </section>;
}

// How the task runs. Its values are the PM's to change.
const HowItRuns = ({ rows, number, actions }) => (
  <section className="knowledge-section issue-detail-operations" aria-label={say`How task #${number} runs`} data-how-it-runs="">
    <div className="knowledge-section-title">{say`How it runs`}</div>
    <div className="issue-detail-run">{rows.map(row => <div key={row.id} className="issue-detail-operation" data-run-fact={row.id}>
      <div className="issue-detail-operation-copy">
        <span className="issue-detail-operation-title">{row.title}</span>
        {row.note && <span className="issue-detail-operation-status">{row.note}</span>}
      </div>
      {row.value && <span className="issue-detail-operation-value">{row.opens === "accounts"
        ? <button type="button" className="text-button" data-action="open-accounts" onClick={actions.openAccounts}>{row.value}</button> : row.value}</span>}
    </div>)}</div>
    <p className="issue-detail-run-note">{say`To change this, ${<button key="tell" type="button" className="text-button" data-action="ask-for-change" onClick={actions.askForChange}>{say`tell the PM`}</button>}.`}{" "}
      <button type="button" className="text-button" data-action="show-results" onClick={actions.showResults}>{say`See the results so far`}</button></p>
  </section>
);

// A long rule is cut after a few lines, and many are folded: the spec is one press away.
const RULES_SHOWN = 4;
const Rules = ({ rules }) => <ul className="task-spec__rules">
  {rules.map((rule, index) => <li key={index}><span className="issue-detail-ac-id">{rule.id}</span><MarkdownTree nodes={rule.nodes} /></li>)}
</ul>;

// The rules this task keeps to, read where the task is.
function Specs({ specs, actions }) {
  return <section className="task-spec" aria-label={say`Spec`}>
    {specs.map(({ rules = [], ...spec }) => <div key={spec.id}>
      <div className="task-spec__head">
        <span className="issue-detail-ac-title">{spec.retired ? say`Spec: ${spec.title} · Retired` : say`Spec: ${spec.title}`}</span>
        <button type="button" className="text-button" data-open-spec={spec.id} aria-label={say`Read the whole spec: ${spec.title}`} onClick={() => actions.openSpec(spec.id)}>{say`Read the whole spec ›`}</button>
      </div>
      {rules.length > 0 && <>
        <p>{rules.length === 1 ? say`This task takes care of this rule.` : say`This task takes care of these ${rules.length} rules.`}</p>
        <Rules rules={rules.slice(0, RULES_SHOWN)} />
        {rules.length > RULES_SHOWN && <details><summary>{say`${rules.length - RULES_SHOWN} more`}</summary><Rules rules={rules.slice(RULES_SHOWN)} /></details>}
      </>}
    </div>)}
  </section>;
}

function SubtaskForm({ draft: kept, number, actions }) {
  const [draft, setDraft] = useDraft(kept, actions.draftSubtask);
  return <form className="knowledge-section knowledge-subtask-form" onSubmit={event => {
    event.preventDefault();
    if (draft.trim()) actions.changeSubtask({ kind: "add", title: draft.trim() });
  }}>
    <label>{say`Subtask title`}<input className="issue-new-title" type="text" required maxLength={200} value={draft}
      data-subtask-title={number} onChange={event => setDraft(event.target.value)} /></label>
    <button type="submit" className="wizard-button is-compact">{say`Add subtask`}</button>
  </form>;
}

function DescriptionForm({ description, number, actions }) {
  const [draft, setDraft] = useDraft(description.draft, value => actions.draft("body", value));
  return <form className="issue-body-form" onSubmit={event => { event.preventDefault(); actions.saveDescription(); }}>
    <textarea rows={12} value={draft} data-issue-draft={`body:${number}`} aria-label={say`Description of task #${number}`}
      disabled={description.busy} onChange={event => setDraft(event.target.value)} />
    <p className="issue-body-form__note">{say`Saving rewrites the description on GitHub.`}</p>
    <div className="issue-body-form__buttons">
      <CompactButton type="submit" action="save-issue-body" primary disabled={description.busy}>{description.saving ? say`Saving…` : say`Save`}</CompactButton>
      <CompactButton action="cancel-issue-body" disabled={description.busy} onClick={() => actions.cancel("body")}>{say`Cancel`}</CompactButton>
    </div>
    <EditError error={description.error} />
  </form>;
}

function Description({ description, number, actions }) {
  const { content, editable, draft } = description;
  return <details className="knowledge-section" open>
    <summary className="knowledge-section-title">{say`Description`}</summary>
    {draft !== undefined ? <DescriptionForm description={description} number={number} actions={actions} /> : <>
      {editable && <button type="button" className="wizard-button is-compact issue-body-edit" data-action="edit-issue-body"
        aria-label={content ? say`Edit the description of task #${number}` : undefined} onClick={() => actions.edit("body")}>{content ? say`Edit` : say`Add a description`}</button>}
      {content && <Content content={content} className="knowledge-section-body" />}
    </>}
  </details>;
}

function CommentForm({ comments, number, actions }) {
  const [draft, setDraft] = useDraft(comments.draft, value => actions.draft("comment", value));
  return <form className="issue-comment-form" onSubmit={event => { event.preventDefault(); actions.postComment(); }}>
    <textarea rows={2} value={draft} placeholder={say`Write a comment. It is posted on the GitHub issue.`} data-issue-draft={`comment:${number}`}
      aria-label={say`Comment on task #${number}`} disabled={comments.busy} onChange={event => setDraft(event.target.value)} />
    <CompactButton type="submit" action="post-issue-comment" primary disabled={comments.busy || !draft.trim()}>{comments.posting ? say`Posting…` : say`Comment`}</CompactButton>
    <EditError error={comments.error} />
  </form>;
}

function Comments({ comments, number, actions }) {
  return <section className="knowledge-section issue-comments" aria-label={say`Comments on task #${number}`}>
    <div className="knowledge-section-title">{say`Comments`}<span className="issue-comments-count">{comments.items.length}</span></div>
    {comments.items.length === 0 && <p className="issue-comments-empty">{say`No comments yet.`}</p>}
    {/* A long report stays folded, so the conversation stays readable. */}
    {comments.items.map((comment, index) => <details key={index} className="issue-comment" open={!comment.long}>
      <summary><b>{comment.author}</b>{comment.time
        && <time dateTime={comment.time.at} title={comment.time.title}>{comment.time.text}</time>}</summary>
      <Content content={comment.content} className="knowledge-section-body" />
    </details>)}
    {comments.editable && <CommentForm comments={comments} number={number} actions={actions} />}
  </section>;
}

function SessionAction({ session, actions }) {
  if (!session.action) return null;
  const { kind, busy } = session.action;
  const id = session.conversationId;
  const label = kind === "focus" ? id ? say`Focus conversation ${id}` : say`Focus related session`
    : id ? say`Resume conversation ${id}` : say`Resume related session`;
  return <button type="button" className={`wizard-button is-compact${busy ? " is-pending" : ""}`} data-action={`${kind}-related-session`}
    data-session-id={session.sessionId} data-agent-session-id={id} disabled={busy}
    aria-label={label}
    onClick={() => actions.openRelated(session)}>{kind === "focus" ? say`Focus` : busy ? say`Resuming...` : say`Resume`}</button>;
}

// The states of a piece of work, by gwt's code for them.
const WORK_STATUS = { active: say`active##work`, idle: say`idle##work`, blocked: say`blocked##work`, done: say`done##work`, unknown: say`unknown##work` };

function RelatedWork({ work, actions }) {
  const place = [work.branch, work.path].filter(Boolean);
  return <article className="knowledge-related-work" data-work-id={work.id}>
    <div className="knowledge-related-work-head">
      <div className="knowledge-related-work-title">{work.title}</div>
      {work.status && <span className={`knowledge-related-status knowledge-related-status--${work.status}`}>{WORK_STATUS[work.status] ?? work.status}</span>}
    </div>
    {work.close && <div className="workspace-detail-work-actions">
      {[["close-work-done", say`Done`, "done"], ["close-work-discard", say`Discard`, "discarded"]].map(([action, label, kind]) =>
        <button key={action} type="button" className={`wizard-button is-compact${kind === "discarded" ? " destructive" : ""}${work.close.pending ? " is-pending" : ""}`} data-action={action} data-work-id={work.id}
          aria-disabled={work.close.pending || undefined} aria-busy={work.close.pending || undefined}
          disabled={Boolean(work.close.blocked)} title={work.close.blocked} aria-label={!work.close.blocked ? undefined : kind === "done" ? say`Done unavailable: ${work.close.blocked}` : say`Discard unavailable: ${work.close.blocked}`}
          onClick={() => actions.closeWork(work.id, kind)}>{label}</button>)}
    </div>}
    {place.length > 0 && <div className="knowledge-related-work-meta">{place.map(text => <span key={text} className="knowledge-meta-copy">{text}</span>)}</div>}
    {work.agents.map((agent, index) => <div key={index} className="knowledge-related-agent">
      <div className="knowledge-related-agent-name">{agent.name}</div>
      {agent.sessions.map((session, at) => <div key={at} className={`knowledge-related-session${session.active ? " is-active" : ""}`}>
        <span className="knowledge-related-session-label">{session.label}</span>
        <span className="knowledge-related-session-state">{session.active ? say`Current` : say`Past`}</span>
        <SessionAction session={session} actions={actions} />
      </div>)}
      {agent.sessions.length === 0 && <div className="knowledge-related-session-empty">{say`No session yet`}</div>}
    </div>)}
  </article>;
}

function Body({ view, actions }) {
  const related = useRef(null);
  return <div className="knowledge-detail-scroll workspace-scroll modal-body issue-detail-body">
    {view.closing && <CloseConfirm view={view} actions={actions} />}
    {view.closed && <p className="issue-closed-note">{say`This issue is closed. It is shown because you opened it.`}</p>}
    {view.agents.length > 0 && <Agents view={view} actions={actions} />}
    {view.pullRequest && <PullRequest view={view} />}
    {view.run && <HowItRuns rows={view.run} number={view.number} actions={actions} />}
    {view.together.length > 0 && <Together view={view} actions={actions} />}
    <Operations view={view} actions={actions} onPastSessions={() => goToSection(related.current)} />
    {view.loading && <div className="knowledge-detail-empty">{say`Loading detail`}</div>}
    <Progress label={say`Subtasks`} {...view.subtasks} onRemove={view.subtasks.editable
      ? item => actions.changeSubtask({ kind: "remove", start: item.remove_at, text: item.text }) : null} />
    {view.subtasks.editable && <SubtaskForm draft={view.subtasks.draft} number={view.number} actions={actions} />}
    {view.description && <Description description={view.description} number={view.number} actions={actions} />}
    {view.sections.map((section, index) => <details key={`${index}:${section.title}`} className="knowledge-section" open={section.open}>
      <summary className="knowledge-section-title">{said(section.title)}</summary>
      <Content content={section.content} className="knowledge-section-body" />
    </details>)}
    {view.comments && <Comments comments={view.comments} number={view.number} actions={actions} />}
    {view.related.length > 0 && <section ref={related} className="knowledge-section knowledge-related-works">
      <div className="knowledge-section-title">{say`Related Work`}</div>
      <div className="knowledge-related-work-list">{view.related.map(work => <RelatedWork key={work.id} work={work} actions={actions} />)}</div>
    </section>}
    {view.empty && <div className="knowledge-detail-empty">{say`No cached detail available`}</div>}
  </div>;
}

// The switch of the Tasks list, with the same question before it starts.
function WayOut({ help, autonomy, actions }) {
  const { kind, to, label, here } = help;
  if (here?.run) return <span className="issue-place__run"><ProjectAutonomy {...autonomy} switchLabel={say`Run automatically`} />{say`Run automatically`}</span>;
  if (kind === "link") return <a className="wizard-button is-compact" data-action="open-branch-settings" href={help.href} target="_blank" rel="noopener noreferrer">{label}</a>;
  if (kind === "ask") return <CompactButton action="ask-for-help" onClick={() => actions.askForHelp(help.request)}>{label}</CompactButton>;
  if (kind === "task") return <CompactButton action="way-out-task" onClick={() => actions.openIssue(help.number)}>{label}</CompactButton>;
  return here?.message || to !== "tasks" ? <CompactButton action={`way-out-${here?.message ? "queue" : to}`} onClick={() => actions.helpWith(help)}>{here?.label ?? label}</CompactButton> : null;
}

function Place({ place, actions }) {
  // Two reasons can lead to the same place.
  const helps = place.waits.map(wait => wait.help).filter((help, index, all) => help && all.findIndex(item => item?.label === help.label) === index);
  return <section className="issue-place" aria-label={say`Where this task stands`}>
    <h4>{place.title}</h4>
    <div className="issue-detail-wait" role="status">{place.waits.map(wait => <p key={wait.text}>{withTaskLinks(wait.text, actions.openIssue)}</p>)}</div>
    {helps.length > 0 && <div className="issue-place__help">{helps.map(help => <WayOut key={help.label} help={help} autonomy={place.autonomy} actions={actions} />)}</div>}
    {place.near.length > 0 && <ol>{place.near.map(({ number, title, position, current }) => <li key={number}>
      <button type="button" data-near-task={number} aria-current={current ? "true" : undefined} disabled={current} onClick={() => actions.openIssue(number)}>
        <span>{position}</span>{`#${number} ${title}`}</button></li>)}</ol>}
  </section>;
}

// What the agent that starts on this task gets besides the task itself.
function StartNote({ note, number, actions }) {
  const [draft, setDraft] = useDraft(note.draft, value => actions.draft("start-note", value));
  const text = draft ?? note.text, changed = text.trim() !== note.text;
  return <details className="issue-start-note" data-start-note="" open={Boolean(note.text || note.error || note.draft)}>
    <summary>{note.text ? say`Note for the agent` : say`Leave a note for the agent`}</summary>
    <form className="issue-start-note__form" onSubmit={event => { event.preventDefault(); actions.saveStartNote(); }}>
      <textarea rows={2} maxLength={2000} value={text} data-issue-draft={`start-note:${number}`} aria-label={say`Note for the agent that starts on task #${number}`}
        placeholder={say`For example: keep the keyboard shortcut as it is.`} disabled={!note.read || note.saving} onChange={event => setDraft(event.target.value)} />
      <p className="issue-body-form__note">{say`The agent gets it when it starts on this task from this computer. It is not posted on GitHub.`}</p>
      <CompactButton type="submit" action="save-start-note" primary disabled={!note.read || note.saving || !changed}>
        {note.saving ? say`Saving…` : changed || !note.text ? say`Save note` : say`Saved`}</CompactButton>
      <EditError error={note.error} />
    </form>
  </details>;
}

// What is on record about a task that nobody worked on yet (FR-076): the
// question that waits, answered here, then what was decided, asked and passed on.
function OnRecord({ record, actions }) {
  return <section className="issue-record" aria-label={say`On record about this task`}>
    {record.question && <Question question={record.question} actions={actions} />}
    {record.answered && !record.question && <Answered said={record.answered} actions={actions} />}
    {record.notes.length > 0 && <>
      <h4>{say`On record`}</h4>
      {record.notes.map(note => <Item key={note.id} item={{ kind: "note", note }} actions={actions} />)}
    </>}
  </section>;
}

function Issue({ view, actions }) {
  return <>
    <Header view={view} actions={actions} />
    <StopTask stop={view.stop} number={view.number} onStop={actions.stop} onClose={actions.closeStop} />
    {view.place && <Place place={view.place} actions={actions} />}
    {view.record && <OnRecord record={view.record} actions={actions.talk} />}
    {view.startNote && <StartNote note={view.startNote} number={view.number} actions={actions} />}
    {view.failure && <section className="issue-detail-failure" aria-label={say`Task #${view.number} failure`}><Facts facts={view.failure} /></section>}
    <Progress label={say`Done when`} {...view.acceptance} />
    {view.specs.length > 0 && <Specs specs={view.specs} actions={actions} />}
    <Body view={view} actions={actions} />
  </>;
}

export function IssueDetail({ view, actions }) {
  return <RenderGuard view={view} onFailed={actions.renderFailed} onOpen={actions.openNotice}><Pane view={view} actions={actions} /></RenderGuard>;
}

function Pane({ view, actions }) {
  if (view.hidden) return null;
  return <>
    {view.head && <Tabs begun={view.begun} actions={actions} />}
    {view.aside && <header className="task-talk__head issue-detail-tabs">
      <button type="button" className="text-button" data-action="close-issue-preview" {...explainedProps({ text: say`Give the terminals the whole width again.`, key: "close-aside" })} onClick={actions.closePreview}>{say`Close`}</button>
    </header>}
    {view.notice && <IssueNotice notice={view.notice} onOpen={actions.openNotice} />}
    {view.waiting && <div className="knowledge-detail-empty">{view.waiting}{view.choose
      && <div className="issue-detail-hint">{say`Select a card to see its acceptance criteria and next action.`}</div>}</div>}
    {/* Another issue starts at its top, with nothing opened or typed. */}
    {view.issue && <Issue key={view.issue.number} view={view.issue} actions={actions} />}
  </>;
}
