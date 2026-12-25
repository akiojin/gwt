import { Component, memo, useLayoutEffect, useRef } from "react";
import { MarkdownTree } from "../hosts/MarkdownTree.jsx";
import { closeDisclosure } from "../hosts/disclosure.js";
import { goToSection } from "../hosts/focus.js";
import { useDraft } from "../hosts/useDraft.js";

// The pane beside the issue list: one issue, and what can be done with it. The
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

// The shared popover explains a control; it reads the text from the element.
function useExplanation(actions, explained) {
  const ref = useRef(null);
  const { text, key } = explained || {};
  useLayoutEffect(() => { if (text) actions.explain(ref.current, text, key); }, [actions, text, key]);
  return ref;
}

function Badge({ actions, badge, className = "knowledge-row-badge", ...rest }) {
  const ref = useExplanation(actions, badge.explained);
  return <span ref={ref} className={className} data-tone={badge.tone} data-state-key={badge.key} {...rest}>{badge.label}</span>;
}

function RowAction({ action, onRun, menuItem = false }) {
  return <button type="button" className={menuItem ? "knowledge-row-menu-item" : "wizard-button is-compact knowledge-row-action"}
    role={menuItem ? "menuitem" : undefined} data-action={action.id} aria-label={action.aria} disabled={action.disabled}
    title={action.title} data-blocked-reason={action.blockedReason}
    onClick={event => {
      event.stopPropagation();
      if (menuItem) closeDisclosure(event.currentTarget);
      onRun(action.run);
    }}>{action.label}</button>;
}

function ActionBand({ view, onRun }) {
  const more = `More actions for Issue #${view.number}`;
  return <div className="knowledge-detail-actions issue-detail-actions" role="group" aria-label={`Issue #${view.number} actions`} data-phase={view.band.phase}>
    {view.band.actions.map(action => action.href
      ? <ExternalLink key={action.id} className="wizard-button is-compact primary" data-action={action.id} href={action.href}>{action.label}</ExternalLink>
      : <RowAction key={action.id} action={action} onRun={onRun} />)}
    {view.band.overflow.length > 0 && <details className="knowledge-row-menu">
      <summary className="icon-button knowledge-row-menu-trigger" aria-label={more} title={more}>⋯</summary>
      <div className="knowledge-row-menu-list" role="menu">
        {view.band.overflow.map(action => <RowAction key={action.id} action={action} onRun={onRun} menuItem />)}
      </div>
    </details>}
  </div>;
}

function Facts({ facts }) {
  return <dl>{facts.map(([term, text]) => [<dt key={`${term}:term`}>{term}</dt>, <dd key={`${term}:text`}>{text}</dd>])}</dl>;
}

function Notice({ notice, actions }) {
  return <button type="button" className="knowledge-row-badge knowledge-notification-badge" data-tone="blocked" aria-haspopup="dialog"
    onClick={() => actions.openNotice(notice)}>{`${notice.label} · Details`}</button>;
}

function Tiers({ tiers, actions }) {
  const raise = useExplanation(actions, { text: tiers.reason, key: `raise-issue-tier-${tiers.number}` });
  return <section className="issue-detail-tier knowledge-section" aria-label={`Tier for Issue #${tiers.number}`}>
    {tiers.running && <div className="knowledge-detail-subtitle">{tiers.running}</div>}
    <div className="knowledge-detail-subtitle">{tiers.next}</div>
    {tiers.hint && <p className="knowledge-detail-subtitle">{tiers.hint}</p>}
    {tiers.chips.map(chip => <Badge key={chip.key} actions={actions} badge={chip} className="knowledge-monitor-chip" />)}
    <button ref={raise} type="button" className="wizard-button is-compact" data-action="raise-issue-tier"
      aria-label={`Raise one tier for Issue #${tiers.number}`} disabled={tiers.disabled} onClick={actions.raiseTier}>Raise one tier</button>
    <p className="knowledge-detail-subtitle">{tiers.reason}</p>
  </section>;
}

function Tabs({ tab, actions }) {
  const close = useExplanation(actions, { text: "Close the selected issue preview and return to the list.", key: "close-preview" });
  return <div className="knowledge-state-filter modal-header issue-detail-tabs" role="group" aria-label="Issue preview content">
    {[["issue", "Issue"], ["output", "Output"]].map(([id, label]) => <button key={id} type="button" className={tab === id ? "is-active" : ""}
      data-issue-detail-view={id} aria-pressed={tab === id} onClick={() => actions.showTab(id)}>{label}</button>)}
    <button ref={close} type="button" className="wizard-button is-compact issue-preview-close" data-action="close-issue-preview"
      aria-label="Close preview" onClick={actions.closePreview}>×</button>
  </div>;
}

// The terminal belongs to its runtime, which moves it into the empty root, and
// moves it here again once the Monitor, which borrows it, is closed.
function AgentPreview({ preview, actions }) {
  const root = useRef(null);
  useLayoutEffect(() => {
    if (!preview.elsewhere) actions.mountTerminal(preview.windowId, root.current);
  }, [actions, preview.windowId, preview.elsewhere]);
  return <section className="issue-preview" data-window-id={preview.windowId} data-issue-number={preview.number}>
    <div className="issue-preview-header">
      <span className="issue-preview-mode">Read-only preview</span>
      <div className="issue-preview-title-wrap">
        <div className="issue-preview-title">{preview.title}</div>
        <div className="issue-preview-meta">{preview.meta}</div>
      </div>
      <Badge actions={actions} badge={preview.badge} className="knowledge-monitor-chip" data-status={preview.status} />
      <button type="button" className="wizard-button" data-action={preview.action.id} aria-label={preview.action.aria}
        onClick={event => { event.stopPropagation(); actions.run(preview.action.id); }}>{preview.action.label}</button>
    </div>
    {/* A stray press must not start a window drag on the host Issue window. */}
    <div className="issue-preview-terminal"><div ref={root} className="terminal-root" onMouseDown={event => event.stopPropagation()} /></div>
  </section>;
}

function Output({ output, actions }) {
  if (output.preview) return <AgentPreview key={output.preview.windowId} preview={output.preview} actions={actions} />;
  return <>
    <div className="knowledge-detail-empty issue-preview-empty">{output.reason}</div>
    {output.focus && <RowAction action={output.focus} onRun={actions.run} />}
  </>;
}

function EditError({ error }) {
  return error ? <p className="issue-edit-error" role="alert">{error}</p> : null;
}

function TitleForm({ title, number, actions }) {
  const [draft, setDraft] = useDraft(title.draft, value => actions.draft("title", value));
  return <form className="issue-title-form" onSubmit={event => { event.preventDefault(); actions.saveTitle(); }}>
    <input type="text" required maxLength={256} value={draft} data-issue-draft={`title:${number}`} aria-label={`Title of Issue #${number}`}
      disabled={title.busy} onChange={event => setDraft(event.target.value)}
      onKeyDown={event => {
        if (event.key !== "Escape") return;
        event.preventDefault();
        event.stopPropagation();
        actions.cancel("title");
      }} />
    <CompactButton type="submit" action="save-issue-title" primary disabled={title.busy}>{title.busy ? "Saving…" : "Save"}</CompactButton>
    <CompactButton action="cancel-issue-title" disabled={title.busy} onClick={() => actions.cancel("title")}>Cancel</CompactButton>
    <EditError error={title.error} />
  </form>;
}

function Title({ title, number, actions }) {
  if (title.draft !== undefined) return <TitleForm title={title} number={number} actions={actions} />;
  return <div className="issue-detail-title-row">
    <h3 className="knowledge-detail-title issue-detail-title">{title.text}</h3>
    {title.editable && <CompactButton action="rename-issue" aria-label={`Rename Issue #${number}`} onClick={() => actions.edit("title")}>Rename</CompactButton>}
  </div>;
}

function Provenance({ queuedBy, actions }) {
  const ref = useExplanation(actions, queuedBy.explained);
  return <div ref={ref} className="issue-detail-provenance">{queuedBy.label}</div>;
}

function Header({ view, actions }) {
  const { status, home } = view;
  return <div className="knowledge-detail-header issue-detail-header">
    <div className="issue-detail-id">
      <span className="knowledge-detail-subtitle issue-detail-number">{`#${view.number}`}</span>
      {view.branch && <span className="issue-detail-branch">{view.branch}</span>}
    </div>
    <Title title={view.title} number={view.number} actions={actions} />
    <div className="issue-detail-status">
      {status.group && <span className="issue-detail-state" data-group={status.group.key}>{status.group.label}</span>}
      <Badge actions={actions} badge={status.badge} />
      {status.reason && <span className="knowledge-row-secondary-item" data-key="reason">{status.reason}</span>}
      {status.pr && <span className="knowledge-row-secondary-item" data-key="pr">{status.pr}</span>}
      {status.labels.map(label => <span key={label} className="knowledge-chip">{label}</span>)}
    </div>
    {view.tiers && <Tiers tiers={view.tiers} actions={actions} />}
    {view.queuedBy && <Provenance queuedBy={view.queuedBy} actions={actions} />}
    {view.priority && <>
      <div className="issue-detail-priority">{view.priority.label}</div>
      <div className="issue-detail-priority-assignment">{view.priority.assignment}</div>
    </>}
    <ActionBand view={view} onRun={actions.run} />
    <div className="issue-detail-home">
      {home.answer && <CompactButton action="answer-on-home" primary onClick={actions.answerOnHome}>Answer on Home</CompactButton>}
      <CompactButton action="ask-pm" onClick={actions.askPm}>Ask the PM about this</CompactButton>
      {home.close && <CompactButton action="close-issue" onClick={() => actions.edit("close")}>Close issue</CompactButton>}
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
    <div className="issue-detail-ac-gauge" role="progressbar" aria-label={`${label} done`} aria-valuemin={0} aria-valuemax={total} aria-valuenow={done}>
      <span className="issue-detail-ac-fill" style={{ width: `${Math.round((done / total) * 100)}%` }} />
    </div>
    {items.length > 0 && <ul className="issue-detail-ac-list">{items.map((item, index) =>
      <li key={index} className={`issue-detail-ac-item${item.id ? "" : " issue-detail-subtask-item"}`} data-done={String(Boolean(item.done))}>
        <span className="issue-detail-ac-mark">{item.done ? "✓" : "○"}</span>
        {item.id && <span className="issue-detail-ac-id">{item.id}</span>}
        {item.nodes ? <MarkdownTree nodes={item.nodes} className="issue-detail-ac-text" fallback={item.text} />
          : <span className="issue-detail-ac-text">{item.text}</span>}
        {onRemove && item.remove_at != null
          && <button type="button" aria-label={`Remove subtask ${item.text}`} onClick={() => onRemove(item)}>Remove</button>}
      </li>)}</ul>}
  </section>;
}

function CloseConfirm({ view, actions }) {
  const { number, closing } = view;
  return <section className="issue-close-confirm" role="group" aria-label={`Close Issue #${number}`}>
    <b>{`Close #${number}?`}</b>
    <ul>
      {closing.agents && <li>{`${closing.agents} stops working on it.`}</li>}
      <li>The GitHub issue is closed too.</li>
      <li>It leaves this list. It still opens from its theme, Search or a link.</li>
    </ul>
    <div className="issue-detail-home">
      <CompactButton action="close-issue-done" primary disabled={closing.busy} onClick={() => actions.closeIssue("completed")}>Close as done</CompactButton>
      <CompactButton action="close-issue-not-needed" disabled={closing.busy} onClick={() => actions.closeIssue("not_needed")}>Close as not needed</CompactButton>
      <CompactButton action="cancel-close-issue" disabled={closing.busy} onClick={() => actions.cancel("close")}>Cancel</CompactButton>
    </div>
    {closing.busy && <p className="issue-comments-empty">Closing…</p>}
    <EditError error={closing.error} />
  </section>;
}

function Avatar({ agent }) {
  return <span className="issue-agent-avatar" role="img" aria-label={agent.avatarName} title={agent.avatarName}>
    {agent.imageUrl ? <img alt="" src={agent.imageUrl} /> : agent.glyph}
  </span>;
}

function Agents({ view, actions }) {
  return <section className="knowledge-section issue-detail-agents" aria-label={`Agents on Issue #${view.number}`}>
    <div className="knowledge-section-title">{`Agents · ${view.agents.length}`}</div>
    <ul className="issue-detail-agent-list">{view.agents.map(agent =>
      <li key={agent.windowId} className="issue-detail-agent" data-window-id={agent.windowId}>
        <Avatar agent={agent} />
        <div className="issue-detail-agent-copy">
          <span className="issue-detail-agent-name">{agent.name}</span>
          <span className="issue-detail-agent-tool">{agent.tool}</span>
          {agent.activity && <span className="issue-detail-agent-activity">{agent.activity}</span>}
        </div>
        <span className="knowledge-row-badge" data-tone={agent.status.tone}>{agent.status.label}</span>
        <CompactButton action="open-agent-terminal" aria-label={`Open the terminal of ${agent.name}`}
          onClick={() => actions.openAgent(agent.windowId)}>Open terminal</CompactButton>
      </li>)}</ul>
  </section>;
}

function PullRequest({ view }) {
  const { number, url, facts } = view.pullRequest;
  return <section className="knowledge-section issue-pull-request" aria-label={`Pull request of Issue #${view.number}`}>
    <div className="knowledge-section-title">{"Pull request "}{url
      ? <ExternalLink href={url}>{`#${number}`}</ExternalLink> : <span>{`#${number}`}</span>}</div>
    <Facts facts={facts} />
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
  return <section className="knowledge-section issue-detail-operations" aria-label={`Issue #${view.number} operations`}>
    <div className="knowledge-section-title">Operations</div>
    <Operation id="priority" title="Priority" status={priority.status}>
      {priority.actions.map(action => <RowAction key={action.id} action={action} onRun={actions.run} />)}
    </Operation>
    <Operation id="sessions" title="Sessions" status={sessions.status}>
      {sessions.open && <RowAction action={sessions.open} onRun={actions.run} />}
      {sessions.past && <CompactButton action="show-past-sessions" aria-label={`Show past sessions for Issue #${view.number}`}
        onClick={onPastSessions}>Past sessions</CompactButton>}
    </Operation>
  </section>;
}

function ThemeProgress({ theme, actions }) {
  return <Progress label="Theme progress" items={[]} done={theme.done} total={theme.total}>
    <div className="issue-detail-theme">
      <CompactButton action="open-theme" aria-label={`Open the theme ${theme.title}`} onClick={() => actions.openTheme(theme.number)}>{theme.title}</CompactButton>
      <ExternalLink href={theme.url}>{`#${theme.number} on GitHub`}</ExternalLink>
    </div>
  </Progress>;
}

function Specs({ specs, actions }) {
  return <section className="knowledge-section issue-detail-specs">
    <div className="knowledge-section-title">Specs</div>
    {specs.map(spec => <button key={spec.id} type="button" className="issue-detail-spec" data-open-spec={spec.id} onClick={() => actions.openSpec(spec.id)}>
      <span>{spec.title}</span>
      <span className="issue-detail-spec-meta">{`${spec.id} · v${spec.version}${spec.retired ? " · Retired" : ""}`}</span>
    </button>)}
  </section>;
}

function SubtaskForm({ draft: kept, number, actions }) {
  const [draft, setDraft] = useDraft(kept, actions.draftSubtask);
  return <form className="knowledge-section knowledge-subtask-form" onSubmit={event => {
    event.preventDefault();
    if (draft.trim()) actions.changeSubtask({ kind: "add", title: draft.trim() });
  }}>
    <label>Subtask title<input className="issue-new-title" type="text" required maxLength={200} value={draft}
      data-subtask-title={number} onChange={event => setDraft(event.target.value)} /></label>
    <button type="submit" className="wizard-button is-compact">Add subtask</button>
  </form>;
}

function DescriptionForm({ description, number, actions }) {
  const [draft, setDraft] = useDraft(description.draft, value => actions.draft("body", value));
  return <form className="issue-body-form" onSubmit={event => { event.preventDefault(); actions.saveDescription(); }}>
    <textarea rows={12} value={draft} data-issue-draft={`body:${number}`} aria-label={`Description of Issue #${number}`}
      disabled={description.busy} onChange={event => setDraft(event.target.value)} />
    <p className="issue-body-form__note">Saving rewrites the description on GitHub.</p>
    <div className="issue-body-form__buttons">
      <CompactButton type="submit" action="save-issue-body" primary disabled={description.busy}>{description.saving ? "Saving…" : "Save"}</CompactButton>
      <CompactButton action="cancel-issue-body" disabled={description.busy} onClick={() => actions.cancel("body")}>Cancel</CompactButton>
    </div>
    <EditError error={description.error} />
  </form>;
}

function Description({ description, number, actions }) {
  const { content, editable, draft } = description;
  return <details className="knowledge-section" open>
    <summary className="knowledge-section-title">Description</summary>
    {draft !== undefined ? <DescriptionForm description={description} number={number} actions={actions} /> : <>
      {editable && <button type="button" className="wizard-button is-compact issue-body-edit" data-action="edit-issue-body"
        aria-label={content ? `Edit the description of Issue #${number}` : undefined} onClick={() => actions.edit("body")}>{content ? "Edit" : "Add a description"}</button>}
      {content && <Content content={content} className="knowledge-section-body" />}
    </>}
  </details>;
}

function CommentForm({ comments, number, actions }) {
  const [draft, setDraft] = useDraft(comments.draft, value => actions.draft("comment", value));
  return <form className="issue-comment-form" onSubmit={event => { event.preventDefault(); actions.postComment(); }}>
    <textarea rows={2} value={draft} placeholder="Write a comment. It is posted on the GitHub issue." data-issue-draft={`comment:${number}`}
      aria-label={`Comment on Issue #${number}`} disabled={comments.busy} onChange={event => setDraft(event.target.value)} />
    <CompactButton type="submit" action="post-issue-comment" primary disabled={comments.busy || !draft.trim()}>{comments.posting ? "Posting…" : "Comment"}</CompactButton>
    <EditError error={comments.error} />
  </form>;
}

function Comments({ comments, number, actions }) {
  return <section className="knowledge-section issue-comments" aria-label={`Comments on Issue #${number}`}>
    <div className="knowledge-section-title">Comments<span className="issue-comments-count">{comments.items.length}</span></div>
    {comments.items.length === 0 && <p className="issue-comments-empty">No comments yet.</p>}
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
  const which = session.conversationId ? `conversation ${session.conversationId}` : "related session";
  return <button type="button" className={`wizard-button is-compact${busy ? " is-pending" : ""}`} data-action={`${kind}-related-session`}
    data-session-id={session.sessionId} data-agent-session-id={session.conversationId} disabled={busy}
    aria-label={`${kind === "focus" ? "Focus" : "Resume"} ${which}`}
    onClick={() => actions.openRelated(session)}>{kind === "focus" ? "Focus" : busy ? "Resuming..." : "Resume"}</button>;
}

function RelatedWork({ work, actions }) {
  const place = [work.branch, work.path].filter(Boolean);
  return <article className="knowledge-related-work" data-work-id={work.id}>
    <div className="knowledge-related-work-head">
      <div className="knowledge-related-work-title">{work.title}</div>
      {work.status && <span className={`knowledge-related-status knowledge-related-status--${work.status}`}>{work.status}</span>}
    </div>
    {work.close && <div className="workspace-detail-work-actions">
      {[["close-work-done", "Done", "done"], ["close-work-discard", "Discard", "discarded"]].map(([action, label, kind]) =>
        <button key={action} type="button" className={`wizard-button is-compact${kind === "discarded" ? " destructive" : ""}`} data-action={action} data-work-id={work.id}
          disabled={Boolean(work.close.blocked)} title={work.close.blocked} aria-label={work.close.blocked ? `${label} unavailable: ${work.close.blocked}` : undefined}
          onClick={() => actions.closeWork(work.id, kind)}>{label}</button>)}
    </div>}
    {place.length > 0 && <div className="knowledge-related-work-meta">{place.map(text => <span key={text} className="knowledge-meta-copy">{text}</span>)}</div>}
    {work.agents.map((agent, index) => <div key={index} className="knowledge-related-agent">
      <div className="knowledge-related-agent-name">{agent.name}</div>
      {agent.sessions.map((session, at) => <div key={at} className={`knowledge-related-session${session.active ? " is-active" : ""}`}>
        <span className="knowledge-related-session-label">{session.label}</span>
        <span className="knowledge-related-session-state">{session.active ? "Current" : "Past"}</span>
        <SessionAction session={session} actions={actions} />
      </div>)}
      {agent.sessions.length === 0 && <div className="knowledge-related-session-empty">No session yet</div>}
    </div>)}
  </article>;
}

function Body({ view, actions }) {
  const related = useRef(null);
  return <div className="knowledge-detail-scroll workspace-scroll modal-body issue-detail-body">
    {view.closing && <CloseConfirm view={view} actions={actions} />}
    {view.closed && <p className="issue-closed-note">This issue is closed. It is shown because you opened it.</p>}
    {view.agents.length > 0 && <Agents view={view} actions={actions} />}
    {view.pullRequest && <PullRequest view={view} />}
    <Operations view={view} actions={actions} onPastSessions={() => goToSection(related.current)} />
    {view.loading && <div className="knowledge-detail-empty">Loading detail</div>}
    {view.theme && <ThemeProgress theme={view.theme} actions={actions} />}
    {view.specs.length > 0 && <Specs specs={view.specs} actions={actions} />}
    <Progress label="Subtasks" {...view.subtasks} onRemove={view.subtasks.editable
      ? item => actions.changeSubtask({ kind: "remove", start: item.remove_at, text: item.text }) : null} />
    {view.subtasks.editable && <SubtaskForm draft={view.subtasks.draft} number={view.number} actions={actions} />}
    {view.description && <Description description={view.description} number={view.number} actions={actions} />}
    {view.sections.map((section, index) => <details key={`${index}:${section.title}`} className="knowledge-section" open={section.open}>
      <summary className="knowledge-section-title">{section.title}</summary>
      <Content content={section.content} className="knowledge-section-body" />
    </details>)}
    {view.comments && <Comments comments={view.comments} number={view.number} actions={actions} />}
    {view.related.length > 0 && <section ref={related} className="knowledge-section knowledge-related-works">
      <div className="knowledge-section-title">Related Work</div>
      <div className="knowledge-related-work-list">{view.related.map(work => <RelatedWork key={work.id} work={work} actions={actions} />)}</div>
    </section>}
    {view.empty && <div className="knowledge-detail-empty">No cached detail available</div>}
  </div>;
}

function Issue({ view, actions }) {
  return <>
    <Header view={view} actions={actions} />
    {view.wait && <p className="issue-detail-wait" role="status">{view.wait}</p>}
    {view.failure && <section className="issue-detail-failure" aria-label={`Issue #${view.number} failure`}><Facts facts={view.failure} /></section>}
    <Progress label="Acceptance criteria" {...view.acceptance} />
    <Body view={view} actions={actions} />
  </>;
}

// A body that cannot be drawn says so in its place, until the next view.
class RenderGuard extends Component {
  state = { view: this.props.view, notice: null };

  static getDerivedStateFromProps({ view }, state) {
    return view === state.view ? null : { view, notice: null };
  }

  static getDerivedStateFromError(error) {
    return { failure: String(error?.message || error) };
  }

  componentDidCatch(error) {
    this.setState({ failure: null, notice: this.props.actions.renderFailed(String(error?.message || error)) });
  }

  render() {
    if (this.state.failure) return null;
    return this.state.notice ? <Notice notice={this.state.notice} actions={this.props.actions} /> : this.props.children;
  }
}

export function IssueDetail({ view, actions }) {
  return <RenderGuard view={view} actions={actions}><Pane view={view} actions={actions} /></RenderGuard>;
}

function Pane({ view, actions }) {
  if (view.hidden) return null;
  return <>
    {view.notice && <Notice notice={view.notice} actions={actions} />}
    {view.tab && <Tabs tab={view.tab} actions={actions} />}
    {view.output && <>
      {view.output.tiers && <Tiers tiers={view.output.tiers} actions={actions} />}
      <Output output={view.output} actions={actions} />
    </>}
    {view.waiting && <div className="knowledge-detail-empty">{view.waiting}{view.waiting === "Select an Issue"
      && <div className="issue-detail-hint">Select a card to see its acceptance criteria and next action.</div>}</div>}
    {/* Another issue starts at its top, with nothing opened or typed. */}
    {view.issue && <Issue key={view.issue.number} view={view.issue} actions={actions} />}
  </>;
}
