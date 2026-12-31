import { useRef, useState } from "react";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { focusElement } from "../hosts/focus.js";
import { scrollToNearest } from "../hosts/scroll.js";
import { say } from "../../../web/say.js";

// Work that belongs to no Issue, folded under the Issue list: the list on top,
// the selected work below it. What is shown comes ready from
// `issue-other-surface.js`; the disclosure keeps its own open state.
const selectView = view => view;

const Empty = ({ children, className = "" }) => <div className={`workspace-overview-empty${className}`}>{children}</div>;
const Meta = ({ values }) => values.map((value, index) => <span key={index}>{value}</span>);

// "work/" stands back and the last part is read first, so long lists scan by it.
function BranchName({ name }) {
  const cut = name.lastIndexOf("/") + 1;
  return cut > 1 && cut < name.length ? <>
    <span className="workspace-branch-prefix">{name.slice(0, cut)}</span>
    <span className="workspace-branch-leaf">{name.slice(cut)}</span>
  </> : <span className="workspace-branch-leaf">{name}</span>;
}

const Lifecycle = ({ lifecycle }) => lifecycle ? (
  <span className="workspace-overview-lifecycle" data-lifecycle={lifecycle.state} data-derived={lifecycle.derived ? "true" : undefined}
    title={lifecycle.derived ? say`Merged with no updates since — derived Done (no close recorded)` : undefined}>{lifecycle.label}</span>
) : null;

const PullRequest = ({ pr }) => (
  <span className="workspace-pr-meta">
    {pr.url ? <a className="workspace-pr-link" href={pr.url} target="_blank" rel="noopener noreferrer">{`PR #${pr.number}`}</a> : <span>{`PR #${pr.number}`}</span>}
    {pr.state ? <span>{pr.state}</span> : null}
  </span>
);

function Row({ row, actions }) {
  const open = () => actions.select(row.id);
  return (
    <div className="workspace-overview-row" role="option" tabIndex={0} aria-selected={row.selected} data-workspace-id={row.id} data-attention={row.lane}
      data-status={row.status.key} onClick={open} onKeyDown={event => {
        if (event.target !== event.currentTarget || event.key !== "Enter" && event.key !== " ") return;
        event.preventDefault();
        open();
      }}>
      <span className="workspace-overview-status">{row.status.label}</span>
      <span className="workspace-overview-row-copy">
        <span className="workspace-overview-row-title-row">
          <span className="workspace-overview-row-title">{row.purpose || <BranchName name={row.place} />}</span>
          <Lifecycle lifecycle={row.lifecycle} />
          {row.merged ? <span className="workspace-overview-merged">{say`Merged`}</span> : null}
          {row.remote ? <span className="workspace-overview-remote">{say`Remote`}</span> : null}
          {row.hookError ? <span className="workspace-overview-hook-health" data-status={row.hookError.status} title={row.hookError.title}>{say`Hook error`}</span> : null}
          {row.age ? <span className="workspace-overview-row-time" title={row.age.title}>{row.age.text}</span> : null}
        </span>
        <span className="workspace-overview-row-meta"><Meta values={row.meta} />{row.pr ? <PullRequest pr={row.pr} /> : null}</span>
        {row.reason ? <span className="workspace-attention-reason">{row.reason}</span> : null}
        {row.next ? <span className="workspace-attention-next">{row.next}</span> : null}
      </span>
      <span className="workspace-overview-row-actions">{row.branch ? (
        <button type="button" className="icon-button workspace-overview-row-action" data-action="launch-workspace-row" title={say`Start an agent`}
          aria-label={say`Start an agent on ${row.branch}`} onClick={event => { event.stopPropagation(); actions.launch(row.branch); }}>▶</button>
      ) : null}</span>
    </div>
  );
}

function List({ view, actions }) {
  if (!view.total) return <Empty>{say`No work without a task`}</Empty>;
  const none = view.ready ? undefined : say`Nothing here can be cleaned up now`;
  return <>
    <div className="workspace-overview-bulk-cleanup">
      <button type="button" className="wizard-button is-compact" data-action="cleanup-merged-workspaces" disabled={!view.ready} title={none} aria-label={none}
        onClick={actions.cleanUpReady}>{say`Clean up what is finished (${view.ready})`}</button>
    </div>
    <div className="workspace-overview-list" role="listbox" aria-label={say`Work without a task`}>
      {view.rows.length ? view.rows.map(row => <Row key={row.id} row={row} actions={actions} />) : <Empty>{say`Nothing in this filter`}</Empty>}
    </div>
  </>;
}

const UnassignedAgents = ({ agents }) => (
  <section className="workspace-agent-queue" data-role="unassigned-agents">
    <div className="workspace-overview-section-label">{say`Agents without a task or branch`}</div>
    {agents.length ? (
      <div className="workspace-overview-agent-list">{agents.map((agent, index) => (
        <article key={index} className="workspace-overview-agent-row" data-status={agent.status}>
          <div className="workspace-overview-agent-name">{agent.name}</div>
          <div className="workspace-overview-agent-meta"><Meta values={agent.meta} /></div>
        </article>
      ))}</div>
    ) : <Empty>{say`None`}</Empty>}
  </section>
);

const Section = ({ title, name, className = "", children, ...section }) => (
  <section className={`workspace-detail-section${className}`} data-section={name} {...section}>
    <h3 className="workspace-detail-section-title">{title}</h3>
    <div className="workspace-detail-section-body">{children}</div>
  </section>
);
const Text = ({ children, className = "" }) => children ? <p className={`workspace-detail-text${className}`}>{children}</p> : null;
const Facts = ({ rows, children }) => rows.length || children ? (
  <dl className="workspace-detail-meta-grid">
    {rows.map(({ label, value }) => [<dt key={`${label}:name`}>{label}</dt>, <dd key={label}>{value}</dd>])}
    {children}
  </dl>
) : null;

const Hooks = ({ hooks }) => (
  <Section title={say`Managed Hooks`} name="managed-hooks" data-status={hooks.status}>
    <Facts rows={hooks.rows} />
    <Text>{hooks.question}</Text>
    {hooks.slow.length ? <div className="workspace-hook-slow-list">{hooks.slow.map((handler, index) => (
      <div key={index} className="workspace-hook-slow-row"><span className="workspace-hook-slow-name">{handler.name}</span><Meta values={handler.meta} /></div>
    ))}</div> : null}
    {hooks.issues.length ? <div className="workspace-hook-issue-list">
      {hooks.issues.map((issue, index) => <div key={index} className="workspace-hook-issue">{issue}</div>)}
      {hooks.moreIssues ? <Empty>{say`+${hooks.moreIssues} more issues`}</Empty> : null}
    </div> : null}
  </Section>
);

const SEVERITY = { clear: say`clear##severity`, warning: say`warning##severity`, blocked: say`blocked##severity`, unknown: say`unknown##severity` };

const Execution = ({ execution }) => (
  <Section title={say`Execution`} name="execution-diagnosis" className={` workspace-execution-diagnosis is-${execution.severity}`} data-severity={execution.severity}
    aria-label={say`Execution diagnosis`}>
    <span className="workspace-execution-severity" aria-label={say`Settlement severity: ${SEVERITY[execution.severity] ?? execution.severity}`}>{execution.label}</span>
    <Facts rows={execution.rows} />
    <Text className=" workspace-execution-alert is-blocked">{execution.blocked}</Text>
    {execution.warnings.map((warning, index) => <Text key={index} className=" workspace-execution-alert is-warning">{warning}</Text>)}
    {execution.lists.map(({ kind, title, values }) => (
      <div key={kind} className="workspace-execution-list-group">
        <div className="workspace-execution-list-label">{title}</div>
        <ul className={`workspace-execution-${kind}-list`}>{values.map((value, index) => <li key={index}><code>{value}</code></li>)}</ul>
      </div>
    ))}
  </Section>
);

function Session({ session, actions }) {
  const { conversation, current, resume } = session, state = current ? say`Current` : say`Past`;
  return (
    <article className="workspace-detail-session" data-active={current}
      aria-label={[conversation ? say`Session ${conversation}` : say`Session`, state, resume ? say`resumable` : say`not resumable`, session.age && say`started ${session.age}`].filter(Boolean).join(", ")}>
      <div className="workspace-detail-session-main">
        <div className="workspace-detail-session-name">
          <span className="workspace-detail-session-badge" data-session-state={current ? "current" : "past"}>{state}</span>
          <span className="workspace-detail-session-id" title={conversation || undefined}>{conversation ? say`Session ${session.short}` : say`Session`}</span>
        </div>
        <div className="workspace-detail-session-meta">{session.age ? <span title={session.startedAt}>{session.age}</span> : null}</div>
      </div>
      {resume ? (
        <button type="button" className={`wizard-button is-compact${resume.pending ? " is-pending" : ""}`} data-action="resume-session" data-session-id={resume.sessionId}
          data-agent-session-id={conversation || undefined} aria-label={conversation ? say`Open conversation ${conversation}` : say`Open this conversation`} disabled={resume.pending}
          onClick={() => actions.resume(resume.sessionId, conversation)}>{resume.pending ? say`Opening...` : say`Open session`}</button>
      ) : null}
    </article>
  );
}

function Work({ work, actions }) {
  const sessions = work.agents.some(agent => agent.session);
  return (
    <div className="workspace-detail-work-group" data-work-id={work.id || undefined} data-agent-color={work.color}>
      <div className="workspace-detail-work-head">
        <div className="workspace-detail-work-heading">{work.title}</div>
        <Lifecycle lifecycle={work.lifecycle} />
      </div>
      {work.proceed || work.close ? (
        <div className="workspace-detail-work-action-rail">
          {/* While it starts, the button keeps the keyboard focus, so it is not disabled natively. */}
          {work.proceed ? (
            <button type="button" className={`wizard-button primary is-compact workspace-detail-work-primary-action${work.proceed.pending ? " is-pending" : ""}`}
              data-action="continue-work" data-work-id={work.id} aria-disabled={work.proceed.pending || undefined} aria-busy={work.proceed.pending || undefined}
              onClick={() => actions.proceed(work.id)}>{work.proceed.pending ? say`Continuing...` : say`Continue work`}</button>
          ) : null}
          {work.close ? (
            <div className="workspace-detail-work-actions">{[["done", say`Done`, "close-work-done", ""], ["discarded", say`Discard`, "close-work-discard", " destructive"]].map(([kind, label, action, tone]) => (
              <button key={kind} type="button" className={`wizard-button is-compact${tone}${work.close.pending ? " is-pending" : ""}`} data-action={action} disabled={Boolean(work.close.blocked)}
                aria-disabled={work.close.pending || undefined} aria-busy={work.close.pending || undefined}
                title={work.close.blocked || undefined} aria-label={!work.close.blocked ? undefined : kind === "done" ? say`Done unavailable: ${work.close.blocked}` : say`Discard unavailable: ${work.close.blocked}`}
                onClick={() => actions.close(work.id, kind)}>{label}</button>
            ))}</div>
          ) : null}
        </div>
      ) : null}
      {work.agents.map((agent, index) => [
        agent.name ? <div key={`${index}:name`} className="workspace-detail-work-heading">{agent.name}</div> : null,
        agent.session ? <Session key={index} session={agent.session} actions={actions} /> : null,
      ])}
      {sessions ? null : <Empty className=" workspace-detail-session-guidance">{say`No previous session to open. "Continue work" starts a new one.`}</Empty>}
    </div>
  );
}

function Works({ works, more, actions }) {
  if (!works.length) return <Empty>{say`No agent has worked here yet`}</Empty>;
  return <>
    <div className="workspace-detail-work-list">{works.map((work, index) => <Work key={work.id || index} work={work} actions={actions} />)}</div>
    {more ? <div className="workspace-detail-more-sessions workspace-overview-empty">{say`+${more} more sessions`}</div> : null}
  </>;
}

const BoardRefs = ({ refs, focus }) => (
  <details className="workspace-linked-diagnostics" data-section="board-diagnostics">
    <summary className="workspace-linked-diagnostics-summary">{say`Diagnostics (${refs.length})`}</summary>
    <div className="workspace-board-ref-list">{refs.map(ref => focus
      ? <button key={ref} type="button" className="workspace-board-ref" data-action="focus-board-entry" data-board-entry-id={ref} onClick={() => focus(ref)}>{ref}</button>
      : <span key={ref} className="workspace-board-ref">{ref}</span>)}</div>
  </details>
);

function Events({ events, limit }) {
  const [all, setAll] = useState(false);
  if (!events.length) return <Empty>{say`No lifecycle events`}</Empty>;
  return <>
    <ol className="workspace-detail-event-list">{(all ? events : events.slice(0, limit)).map((event, index) => (
      <li key={index} className="workspace-detail-event">
        <div className="workspace-detail-event-title">{event.title}</div>
        {event.summary ? <p className="workspace-detail-event-summary">{event.summary}</p> : null}
        <div className="workspace-detail-event-meta"><Meta values={event.meta} /></div>
      </li>
    ))}</ol>
    {all || events.length <= limit ? null
      : <button type="button" className="workspace-detail-more" onClick={() => setAll(true)}>{say`${events.length - limit} more events`}</button>}
  </>;
}

function Detail({ detail, actions }) {
  const { state, worktree, linked } = detail;
  return <>
    <header className="workspace-detail-header">
      <div className="workspace-detail-heading has-brackets">
        <h2 className="workspace-detail-title">{detail.purpose || <BranchName name={detail.place} />}</h2>
        <div className="workspace-detail-subtitle"><Meta values={detail.subtitle} /></div>
      </div>
    </header>
    <Section title={say`Work`}><Works works={detail.works} more={detail.moreSessions} actions={actions} /></Section>
    <Section title={say`Where it stands`}>
      <Facts rows={state.rows} />
      <Text>{detail.progress}</Text>
      <Text>{state.latest}</Text>
      <Text className=" is-warning">{state.blocked}</Text>
      {state.rows.length || detail.progress || state.latest || state.blocked ? null : <Empty>{say`Nothing is told about it yet`}</Empty>}
    </Section>
    <Section title={say`Branch`} name="branch-context">
      {detail.branch ? <>
        <Facts rows={[{ label: say`Branch`, value: detail.branch }]} />
        <button type="button" className="wizard-button" data-action="launch-workspace" onClick={() => actions.launch(detail.branch)}>{say`Start an agent`}</button>
      </> : null}
    </Section>
    {worktree ? (
      <Section title={say`Folder`} name="worktree-context">
        <Facts rows={worktree.path ? [{ label: say`Path`, value: worktree.path }] : []} />
        {worktree.cleanup ? (
          <button type="button" className="wizard-button" data-action={worktree.cleanup.blocked ? "cleanup-blocked-workspace" : "cleanup-merged-workspace"}
            disabled={Boolean(worktree.cleanup.blocked)} title={worktree.cleanup.blocked || undefined} aria-label={worktree.cleanup.blocked || undefined}
            onClick={() => actions.cleanUp(detail.id)}>{say`Clean up`}</button>
        ) : null}
      </Section>
    ) : null}
    {linked.owner || linked.pr || linked.prState ? (
      <Section title={say`Linked to`}>
        <Facts rows={linked.owner ? [{ label: say`Owner`, value: linked.owner }] : []}>
          {linked.pr ? <><dt>PR</dt><dd><PullRequest pr={linked.pr} /></dd></> : null}
          {linked.prState ? <><dt>{say`PR state`}</dt><dd>{linked.prState}</dd></> : null}
        </Facts>
      </Section>
    ) : null}
    {/* gwt's own records: for finding a fault, never needed to go on, finish or discard. */}
    <details className="workspace-linked-diagnostics" data-section="records">
      <summary className="workspace-linked-diagnostics-summary">{detail.recordsNeedLook ? say`gwt's records of this work · something needs a look` : say`gwt's records of this work`}</summary>
      {detail.execution ? <Execution execution={detail.execution} /> : null}
      {detail.hooks ? <Hooks hooks={detail.hooks} /> : null}
      <Section title={say`History`}><Facts rows={detail.lifecycle} /><Events events={detail.events} limit={detail.eventsShown} /></Section>
      {linked.refs.length ? <BoardRefs refs={linked.refs} focus={actions.focusLogMessage} /> : null}
    </details>
  </>;
}

export function IssueOther({ store, actions }) {
  const view = useStoreSelector(store, selectView);
  const list = useRef(null);
  // The arrow keys move the selection from anywhere in the group but its controls.
  const onKeyDown = event => {
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (!step || event.target.closest("button, input, select, textarea, summary, a") || !view.rows.length) return;
    event.preventDefault();
    const at = view.rows.findIndex(row => row.selected), next = Math.min(view.rows.length - 1, Math.max(0, at === -1 ? 0 : at + step));
    if (next === at) return;
    actions.select(view.rows[next].id);
    const row = list.current.querySelectorAll('[role="option"]')[next];
    focusElement(row);
    scrollToNearest(row);
  };
  return (
    <details className="issue-other-group workspace-overview-root" onKeyDown={onKeyDown}>
      <summary className="issue-other-summary">{say`Work without a task (${view.rows.length})`}</summary>
      <div className="workspace-overview-shell">
        <section ref={list} className="workspace-overview-list-pane" aria-label={say`List of work without a task`}>
          <List view={view} actions={actions} />
          <UnassignedAgents agents={view.agents} />
        </section>
        <section className="workspace-overview-detail-pane" aria-label={say`The selected work`}>
          {view.detail ? <Detail key={view.detail.id} detail={view.detail} actions={actions} /> : <Empty>{view.rows.length ? say`Select a piece of work` : say`Nothing is worked on without a task`}</Empty>}
        </section>
      </div>
    </details>
  );
}
