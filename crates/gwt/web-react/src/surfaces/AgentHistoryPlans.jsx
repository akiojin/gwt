import { memo, useState } from "react";
import { createPortal } from "react-dom";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { MemberEnvironments } from "./MemberEnvironments.jsx";
import { MemberPlans } from "./MemberPlans.jsx";

// Issue #7649 (SPEC #7007 T-031, design items 25 and 169): the project's
// agent history and planned assignments. History lists every member's
// sessions in this project, the Project Manager's included. Planned
// assignments are the assignment plan itself, so the Project Manager, who
// holds no issue, never appears there. The agent ledger shows neither.
const selectModel = state => state;

const RESULT_LABELS = { WaitingInput: "Waiting for input" };
const REASON_LABELS = {
  same_spec_continuation: "Same SPEC continuation",
  queue_order: "Queue order",
  assigned_by_you: "Assigned by you",
};
const TOOL_DEFAULT = "Tool default";

const pad = value => String(value).padStart(2, "0");
// A session is remembered by the reader's own clock; the exact value stays in the title.
export function localMinute(value) {
  const time = value ? Date.parse(value) : NaN;
  if (!Number.isFinite(time)) return "Unknown";
  const at = new Date(time);
  return `${at.getFullYear()}-${pad(at.getMonth() + 1)}-${pad(at.getDate())} ${pad(at.getHours())}:${pad(at.getMinutes())}`;
}

// An issue number opens its issue where the page can do so.
function IssueLink({ number, label, onOpenIssue }) {
  if (!number || !onOpenIssue) return label;
  return <button type="button" className="agent-history__issue" data-open-issue={number} onClick={() => onOpenIssue(number)}>{label}</button>;
}

// A folder whose remote changed keeps its earlier sessions. Their numbers
// belong to the repository they were recorded in (Issue #4777).
const issueNumberLabel = (number, otherRepository) => `#${number}${otherRepository ? " (another repository)" : ""}`;

function HistoryScope({ projectName, repository }) {
  if (!projectName) return null;
  return <p className="roster-description" data-history-scope="">{`Project ${projectName}${repository ? ` · ${repository}` : ""}`}</p>;
}

function issueLabel(item) {
  const title = item.title ? ` ${item.title}` : "";
  if (item.issue_number) return `${issueNumberLabel(item.issue_number, item.other_repository)}${title}`;
  if (item.role === "pm") return `Project Manager${item.title ? ` — ${item.title}` : ""}`;
  return item.title || "No linked issue";
}

// One row per recorded session, newest first. A fact the session did not
// record is named instead of left blank. A launch records the model it chose,
// so a session without one started on the tool's default (Issue #4777).
export function historyRows(members = []) {
  return members.flatMap(member => (member.history || []).map(item => ({
    key: item.session_id,
    agent: member.name || item.name || "Unknown agent",
    pm: item.role === "pm",
    issue: issueLabel(item),
    issueNumber: item.other_repository ? null : item.issue_number || null,
    environment: item.environment
      || (item.provider ? `${item.provider} (not registered as an execution environment)` : "Unknown"),
    model: item.model || TOOL_DEFAULT,
    reasoning: item.reasoning || TOOL_DEFAULT,
    result: RESULT_LABELS[item.result] || item.result || "Unknown",
    startedAt: item.started_at,
  }))).sort((left, right) => (Date.parse(right.startedAt) || 0) - (Date.parse(left.startedAt) || 0));
}

// The assignment plan as it was read: members in ledger order, each one's
// issues in plan order. `status` says why no plan is shown.
export function plannedAssignments({ members = [], pmMemberIds = [], rosterRevision = null, schedule = {} } = {}) {
  const snapshot = schedule?.snapshot;
  if (schedule?.error) return { status: schedule.error, rows: [] };
  if (!snapshot) return { status: "Plans unavailable. Refresh plans to try again.", rows: [] };
  if (snapshot.roster_revision !== rosterRevision) {
    return { status: "Members changed. Refresh plans to see the current plan.", rows: [] };
  }
  const rows = members.filter(member => !pmMemberIds.includes(member.member_id)).flatMap(member =>
    (snapshot.members.find(plan => plan.agent_member_id === member.member_id)?.issues || []).map(issue => ({
      key: `${member.member_id}:${issue.issue_number}`,
      memberId: member.member_id,
      agent: member.name,
      issueNumber: issue.issue_number,
      reason: REASON_LABELS[issue.reason] || "Reason unavailable",
    })));
  return { status: "", rows };
}

const WAIT_LABELS = {
  undecided: "Nobody is assigned yet",
  work_failed: "The last attempt failed",
  member_gone: "The assigned member was removed",
};

// Issue #8526: queued issues that wait for a decision. The Project Manager
// makes it; a person can make it here when no Project Manager is running.
export function unassignedIssues({ members = [], pmMemberIds = [], schedule = {} } = {}) {
  return (schedule?.snapshot?.unassigned || []).map(wait => ({
    issueNumber: wait.issue_number,
    cause: WAIT_LABELS[wait.cause] || "Waiting for an assignment",
    failure: wait.failure || "",
    since: wait.since,
    suggested: members.find(member => member.member_id === wait.recommended_member_id
      && !pmMemberIds.includes(member.member_id))?.name || "",
  }));
}

function UnassignedIssue({ row, targets, snapshot, blockedReason, onAssign }) {
  const [chosen, setTarget] = useState("");
  // A member that was removed after it was chosen is no choice any more.
  const target = targets.some(member => member.member_id === chosen) ? chosen : "";
  const reason = blockedReason || (!targets.length ? "Register a member to assign this issue."
    : !target ? "Choose a member to assign this issue." : undefined);
  return (
    <li data-issue-number={row.issueNumber}>
      <strong>{`#${row.issueNumber}`}</strong>
      <span className="roster-plan-reason">
        {`${row.cause} · waiting since ${localMinute(row.since)}`}
        {row.failure ? ` · ${row.failure}` : ""}
        {row.suggested ? ` · Suggested: ${row.suggested}` : ""}
      </span>
      <div className="roster-plan-controls">
        <select value={target} aria-label={`Assign issue #${row.issueNumber} to member`} disabled={!!blockedReason || !targets.length}
          onChange={event => setTarget(event.currentTarget.value)}>
          <option value="">Choose member</option>
          {targets.map(member => <option key={member.member_id} value={member.member_id}>{member.name}</option>)}
        </select>
        <button type="button" disabled={!!reason} aria-description={reason} title={reason}
          aria-label={`Assign issue #${row.issueNumber}`}
          onClick={() => onAssign(row.issueNumber, target, snapshot)}>Assign</button>
      </div>
    </li>
  );
}

function HistoryPlans({ store, onAssign, onOpenIssue }) {
  const model = useStoreSelector(store, selectModel) || {};
  const waiting = unassignedIssues(model);
  const targets = (model.members || []).filter(member => !(model.pmMemberIds || []).includes(member.member_id));
  const history = historyRows(model.members);
  const plan = plannedAssignments(model);
  return (
    <section className="agent-history-plans" aria-label="Agent history and plans">
      <section className="agent-history">
        <h3>Agent history</h3>
        <HistoryScope projectName={model.projectName} repository={model.repository} />
        <p className="roster-description">
          Every session in this project, newest first, with the model and reasoning recorded when it started.
          {" "}Execution environment is the one this project uses for the session's tool now.
        </p>
        {history.length === 0 ? (
          <p className="agent-history__empty">No sessions are recorded for this project yet.</p>
        ) : (
          <div className="agent-history__scroll">
            <table aria-label="Agent history">
              <thead>
                <tr>
                  <th scope="col">Agent</th>
                  <th scope="col">Issue</th>
                  <th scope="col">Execution environment</th>
                  <th scope="col">Model</th>
                  <th scope="col">Reasoning</th>
                  <th scope="col">Result</th>
                  <th scope="col">Started</th>
                </tr>
              </thead>
              <tbody>
                {history.map(row => (
                  <tr key={row.key} data-session-id={row.key} data-role={row.pm ? "pm" : undefined}>
                    <td>
                      {row.agent}
                      {row.pm ? <span className="window-role-badge">PM</span> : null}
                    </td>
                    <td><IssueLink number={row.issueNumber} label={row.issue} onOpenIssue={onOpenIssue} /></td>
                    <td>{row.environment}</td>
                    <td>{row.model}</td>
                    <td>{row.reasoning}</td>
                    <td>{row.result}</td>
                    <td title={row.startedAt || undefined}>{localMinute(row.startedAt)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>
      <section className="agent-plans">
        <h3>Planned assignments</h3>
        <p className="roster-description">The issue each agent starts next, in the order of the assignment plan.</p>
        <p className="roster-plan-status" role="status" hidden={!plan.status}>{plan.status}</p>
        {plan.status ? null : plan.rows.length === 0 ? (
          <p className="agent-plans__empty">No planned assignments.</p>
        ) : (
          <ol aria-label="Planned assignments">
            {plan.rows.map(row => (
              <li key={row.key} data-member-id={row.memberId} data-issue-number={row.issueNumber}>
                <strong>{`${row.agent} → `}<IssueLink number={row.issueNumber} label={`#${row.issueNumber}`} onOpenIssue={onOpenIssue} /></strong>
                <span className="roster-plan-reason">{row.reason}</span>
                <span className="agent-plans__badge">Planned</span>
              </li>
            ))}
          </ol>
        )}
        {!plan.status && waiting.length > 0 && (
          <>
            <h3>{`Waiting for an assignment (${waiting.length})`}</h3>
            <p className="roster-description">The Project Manager decides who takes these. When no Project Manager is running, assign them here.</p>
            <ol aria-label="Waiting for an assignment">
              {waiting.map(row => (
                <UnassignedIssue key={`${row.issueNumber}:${row.since}`} row={row} targets={targets}
                  snapshot={model.schedule?.snapshot} blockedReason={model.assignBlockedReason} onAssign={onAssign} />
              ))}
            </ol>
          </>
        )}
      </section>
    </section>
  );
}

const MemoHistoryPlans = memo(HistoryPlans);

function ReviewRow({ target, glyph, implementers, disabled, onOpen }) {
  const name = target.agent_name || "Reviewer";
  const purpose = target.issue_number ? `Review · Issue #${target.issue_number}` : "Review";
  return (
    <article className="roster-row roster-review" role="listitem" data-review-session-id={target.session_id}
      data-window-id={target.window_id} data-runtime-incarnation={target.runtime_incarnation}>
      <span className="roster-avatar" aria-hidden="true">{glyph}</span>
      <div className="roster-who">
        <h3>{name}</h3>
        <button type="button" className="roster-purpose" title={purpose} aria-label={`Open ${name} review terminal`}
          disabled={disabled} onClick={() => onOpen(target)}>{purpose}</button>
        <small className="roster-implementers">{implementers.length ? `Implemented by ${implementers.join(", ")}` : "Implementer unknown"}</small>
      </div>
      <span className="roster-state">{target.issue_number ? `Reviewing #${target.issue_number}` : "Reviewing"}</span>
    </article>
  );
}

function TeamCapacity({ summaryHost, scaleHost, memberCount, available, recommended, registered, busy, format }) {
  const scale = Math.max(memberCount, recommended || 0, available || 0, 1) * 1.25;
  const hasLimit = Number.isFinite(recommended);
  return (
    <>
      {createPortal(<>
        <b className="roster-count">{memberCount}</b>
        <span> registered members<br />Members available for implementation <b className="roster-capacity-value">{format(available)}</b></span>
        <small className="settings-help roster-capacity-help">Registered members enabled for implementation work. It is not a limit on how many run at once.</small>
      </>, summaryHost)}
      {createPortal(<>
        <div className="roster-capacity-bar" role="meter" aria-label="Registered members"
          aria-valuemin={0} aria-valuemax={scale} aria-valuenow={memberCount}>
          <span className="roster-capacity-fill" style={{ width: `${memberCount / scale * 100}%` }} />
          <span className="roster-capacity-limit" hidden={!hasLimit} style={{ left: `${(recommended || 0) / scale * 100}%` }} />
        </div>
        <small className="roster-capacity-note">
          Registered {format(registered)} · Busy {format(busy)} / Team {memberCount} · Recommended capacity {format(recommended)}
          {hasLimit && memberCount > recommended ? " · Above recommended capacity" : ""}
        </small>
      </>, scaleHost)}
    </>
  );
}

const hours = value => `${Math.round(value / 3600 * 10) / 10}h`;
// Issue #8513: a statistic that was never measured is not a zero.
const measured = (value, format) => Number.isFinite(value) ? format(value) : "Not measured";

function MemberStats({ member, number }) {
  const stats = [
    ["Assigned issues", measured(member.issue_count, number)],
    ["Landed", measured(member.landed_count, number)],
    ["Active time", measured(member.active_seconds, hours)],
    ["Tokens", measured(member.tokens, number)],
  ];
  return stats.map(([label, value]) => (
    <div key={label} className="roster-stat"><b>{value}</b><span>{label}</span></div>
  ));
}

const PAST_COLUMNS = ["Agent", "Kind", "Issues", "Period", "Posts"];

function PastContributors({ contributors, complete, projectName, repository, date, number }) {
  const stats = [
    ["Contributors", contributors.length],
    ["Implementation", contributors.filter(item => item.kind === "implementation").length],
    ["Review", contributors.filter(item => item.kind === "review").length],
    ["Posts", contributors.every(item => Number.isFinite(item.post_count))
      ? contributors.reduce((total, item) => total + item.post_count, 0) : null],
  ];
  return (
    <>
      <div className="roster-past-kpis">
        {stats.map(([label, value]) => (
          <div key={label} className="roster-stat"><b>{number(complete === false ? null : value)}</b><span>{label}</span></div>
        ))}
      </div>
      <HistoryScope projectName={projectName} repository={repository} />
      <p className="roster-description">Previous contributors recorded in sessions and messages. Times are in your local time.</p>
      <table>
        <thead><tr>{PAST_COLUMNS.map(label => <th key={label}>{label}</th>)}</tr></thead>
        <tbody>
          {contributors.map((item, index) => {
            const kind = { implementation: "Implementation", review: "Review" }[item.kind] || item.kind || "—";
            const issues = [
              ...(item.issue_numbers || []).map(n => issueNumberLabel(n)),
              ...(item.other_repository_issue_numbers || []).map(n => issueNumberLabel(n, true)),
            ];
            const values = [
              item.name || "—", kind,
              issues.length ? issues.join(", ") : "—",
              `${date(item.first_posted_at)} – ${date(item.last_posted_at)}`, number(item.post_count),
            ];
            return (
              <tr key={item.session_id ?? index}>
                {PAST_COLUMNS.map((label, i) => <td key={label} data-label={label}>{values[i]}</td>)}
              </tr>
            );
          })}
        </tbody>
      </table>
      <p className="roster-past-empty" hidden={contributors.length > 0}>
        {complete === false ? "Previous contributor data is unavailable." : "No previous contributors are recorded."}
      </p>
    </>
  );
}

function CurrentWork({ member, current, title, onOpen, date, recordedConfig, recordedRole }) {
  const record = member.history?.find(item => item.session_id === current.session_id);
  const started = date(record?.started_at);
  return (
    <>
      <h4>Current work</h4>
      <ol>
        <li className="roster-now">
          <small>Now</small>
          <button type="button" onClick={onOpen}>{current.issue_number ? `#${current.issue_number}` : "—"} {title}</button>
          <small className="roster-current-start">{started === "—" ? "Started: —" : `Started: ${started}`}</small>
          <small className="roster-current-config">{recordedConfig(record)}</small>
          <small className="roster-current-role">{recordedRole(record)}</small>
          <span>Current work</span>
        </li>
      </ol>
    </>
  );
}

function AssignmentHistory({ member, current, date, recordedConfig, recordedRole }) {
  const timestamp = item => Date.parse(item.ended_at || item.started_at) || 0;
  const entries = (member.history || [])
    .filter(item => !current || item.session_id !== current.session_id)
    .sort((a, b) => timestamp(b) - timestamp(a));
  return (
    <>
      <h4>Assignment history</h4>
      <ol>
        {entries.length === 0 && <li>No assignment history yet.</li>}
        {entries.map(item => (
          <li key={item.session_id}>
            <small>{date(item.started_at)} – {date(item.ended_at)}</small>
            <span>{item.issue_number ? issueNumberLabel(item.issue_number, item.other_repository) : "—"} {item.title || "—"}</span>
            <small className="roster-history-config">{recordedConfig(item)}</small>
            <small className="roster-history-role">{recordedRole(item)}</small>
            <small>{item.result || "—"}</small>
          </li>
        ))}
      </ol>
    </>
  );
}

function MemberRowContent({ name, avatar, purpose, traits, ledger, priorityNotice, state, onWork,
  index, count, fixed, removalReason, pendingReason, onAction, ...assignments }) {
  const Work = onWork ? "button" : "span";
  const workProps = onWork ? { type: "button", onClick: event => { event.stopPropagation(); onWork(); } } : {};
  const controls = [
    ["move-up", "▲", `Move ${name} up`, index === 0 && `${name} is already first.`],
    ["move-down", "▼", `Move ${name} down`, index === count - 1 && `${name} is already last.`],
    ["remove", "Delete", `Delete ${name}`, removalReason],
  ];
  return (
    <>
      <span className="roster-avatar" aria-hidden="true" data-avatar-kind={avatar.kind} data-avatar-preset={avatar.presetId || undefined}>
        {avatar.imageUrl ? <img className="agent-avatar-image" alt="" src={avatar.imageUrl} /> : avatar.glyph}
      </span>
      <div className="roster-who">
        <h3>{name}</h3>
        <Work className="roster-purpose" title={purpose} {...workProps}>{purpose}</Work>
        <span className="roster-row-traits" title={traits} hidden={!ledger || !traits}>{traits}</span>
        <span className="settings-help" data-environment-priority-notice="" hidden={!priorityNotice}>{priorityNotice}</span>
        <div className="roster-assignments" role="group" aria-label="Project assignments" hidden={!assignments.summaries.length}>
          <ProjectAssignments {...assignments} />
        </div>
      </div>
      <Work className={onWork ? "roster-state roster-current" : "roster-state"} hidden={!state}
        title={onWork ? "Open current work in Monitor" : undefined} {...workProps}>{state}</Work>
      <div className="roster-order" role="group" aria-label={`Order and deletion for ${name}`} hidden={!ledger || fixed}>
        <span className="roster-order-position" title="Assignment priority">{index + 1}</span>
        {controls.map(([action, glyph, label, edge]) => {
          const reason = pendingReason || edge || (fixed ? "The Project Manager is fixed." : undefined);
          return (
            <button key={action} type="button" data-action={action} aria-label={label}
              disabled={!!reason} aria-description={reason} title={reason ? `${label} — ${reason}` : label}
              onClick={event => onAction(action, event.currentTarget)}>{glyph}</button>
          );
        })}
      </div>
    </>
  );
}

function ProjectAssignments({ summaries, projectKey, currentSession, onOpen }) {
  return summaries.map(summary => {
    const project = summary.project_name || "Unknown project";
    const title = summary.project_key === projectKey
      ? currentSession === summary.session_id ? "Open current work in Monitor" : "Select this member"
      : `Open project ${project}`;
    return (
      <button key={JSON.stringify([summary.project_key, summary.session_id])} type="button"
        className="roster-assignment" data-assignment-project={summary.project_key}
        title={title} onClick={() => onOpen(summary)}>
        {project} · {summary.issue_number ? `#${summary.issue_number}` : "No issue"} · {summary.state || "Unknown"}
      </button>
    );
  });
}

function PmIdentity({ name, reason, onOpenWork, onOpenTerminal }) {
  return (
    <>
      <button type="button" className="roster-pm-name" disabled={!onOpenWork}
        aria-label={onOpenWork ? `View ${name} in Monitor` : undefined} onClick={onOpenWork}>{name}</button>
      <span className="roster-pm-wait" hidden={!reason}>{reason ? `Waiting for input · ${reason}` : ""}</span>
      <span className="window-role-badge">PM</span>
      <button type="button" className="wizard-button" data-action="pm-terminal" onClick={onOpenTerminal}>Open PM terminal</button>
    </>
  );
}

export function AgentHistoryPlans({ store, onAssign, onOpenIssue, pmIdentity, rowContents = [], capacity, assignment, past, reviewHost, reviews, disabled, onOpenReview }) {
  return (
    <>
      <MemoHistoryPlans store={store} onAssign={onAssign} onOpenIssue={onOpenIssue} />
      {pmIdentity && createPortal(<PmIdentity {...pmIdentity} />, pmIdentity.host)}
      {rowContents.map(({ host, memberId, ...props }) =>
        createPortal(<MemberRowContent {...props} />, host, `member:${memberId}`))}
      {assignment?.environmentHost && createPortal(<MemberEnvironments {...assignment.environments} />, assignment.environmentHost)}
      {assignment && createPortal(<MemberPlans {...assignment.plans} />, assignment.plansHost, assignment.plans.resetKey)}
      {assignment && createPortal(
        <>
          <h3>{assignment.member.name}</h3>
          <p>Member since {assignment.date(assignment.member.created_at)}</p>
          <p className="roster-member-id" title={assignment.shortId.title}>Member ID: {assignment.shortId.text}</p>
        </>, assignment.identityHost)}
      {assignment && createPortal(
        <p className="settings-help" data-effective-reasoning="" hidden={!assignment.isConfiguredPm}>
          {assignment.isConfiguredPm && (assignment.member.traits?.reasoning_level
            ? `Reasoning at launch: ${assignment.reasoningLabel}, from Traits.`
            : "Reasoning at launch: tool default.")}
        </p>, assignment.reasoningHost)}
      {assignment && createPortal(<MemberStats {...assignment} />, assignment.statsHost)}
      {assignment?.current && createPortal(<CurrentWork {...assignment} />, assignment.currentHost, assignment.detailKey)}
      {assignment?.current && createPortal(
        <button type="button" className="roster-open" onClick={assignment.onOpen}>Open terminal in Monitor</button>,
        assignment.actionsHost, `terminal:${assignment.detailKey}`)}
      {assignment?.activityUnavailable && createPortal(
        <p className="roster-description">Activity unavailable</p>, assignment.activityHost)}
      {assignment && createPortal(<AssignmentHistory {...assignment} />, assignment.host, assignment.member.member_id)}
      {past && createPortal(<PastContributors {...past} />, past.host)}
      {capacity && <TeamCapacity {...capacity} />}
      {reviewHost && createPortal(reviews.map(({ target, glyph, implementers }) => (
        <ReviewRow key={JSON.stringify([target.hostId, target.projectKey, target.window_id, target.session_id, target.runtime_incarnation])}
          target={target} glyph={glyph} implementers={implementers} disabled={disabled} onOpen={onOpenReview} />
      )), reviewHost)}
    </>
  );
}
