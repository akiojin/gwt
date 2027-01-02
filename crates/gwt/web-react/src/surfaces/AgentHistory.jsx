import { memo, useLayoutEffect, useRef, useState } from "react";
import { focusElement, focusWithoutScroll, revealBlock } from "../hosts/focus.js";
import { useSlidingMark } from "../hosts/useSlidingMark.js";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { MemberPlans } from "./MemberPlans.jsx";
import { knownToolName, reasoningName } from "../../../web/agent-avatar.js";
import { say, said } from "../../../web/say.js";

// Issue #7649 (SPEC #7007 T-031, design items 25 and 169): the project's
// agent history and planned assignments. History lists every member's
// sessions in this project, the Project Manager's included. Planned
// assignments are the assignment plan itself, so the Project Manager, who
// holds no issue, never appears there.
const selectModel = state => state;

const RESULT_LABELS = { WaitingInput: say`Waiting for input` };
const REASON_LABELS = {
  same_spec_continuation: say`Same SPEC continuation`,
  queue_order: say`Queue order`,
  assigned_by_you: say`Assigned by you`,
};
const TOOL_DEFAULT = say`Tool default`;

const pad = value => String(value).padStart(2, "0");
// A session is remembered by the reader's own clock; the exact value stays in the title.
export function localMinute(value) {
  const time = value ? Date.parse(value) : NaN;
  if (!Number.isFinite(time)) return say`Unknown`;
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
const issueNumberLabel = (number, otherRepository) => (otherRepository ? say`#${number} (another repository)` : `#${number}`);

function HistoryScope({ projectName, repository }) {
  if (!projectName) return null;
  return <p className="roster-description" data-history-scope="">{say`Project ${projectName}`}{repository ? ` · ${repository}` : ""}</p>;
}

function issueLabel(item) {
  const title = item.title ? ` ${item.title}` : "";
  if (item.issue_number) return `${issueNumberLabel(item.issue_number, item.other_repository)}${title}`;
  if (item.role === "pm") return `${say`Project Manager`}${item.title ? ` — ${item.title}` : ""}`;
  return item.title || say`No linked issue`;
}

// One row per recorded session, newest first. A fact the session did not
// record is named instead of left blank. A launch records the model it chose,
// so a session without one started on the tool's default (Issue #4777).
export function historyRows(members = []) {
  return members.flatMap(member => (member.history || []).map(item => ({
    key: item.session_id,
    agent: member.name || item.name || say`Unknown agent`,
    pm: item.role === "pm",
    issue: issueLabel(item),
    issueNumber: item.other_repository ? null : item.issue_number || null,
    environment: item.environment
      || (item.provider ? say`${knownToolName(item.provider) || item.provider} (not one of this project's tools)` : say`Unknown`),
    model: item.model || TOOL_DEFAULT,
    reasoning: reasoningName(item.reasoning) || TOOL_DEFAULT,
    result: RESULT_LABELS[item.result] || said(item.result) || say`Unknown`,
    startedAt: item.started_at,
  }))).sort((left, right) => (Date.parse(right.startedAt) || 0) - (Date.parse(left.startedAt) || 0));
}

// The assignment plan as it was read: members in ledger order, each one's
// issues in plan order. `status` says why no plan is shown.
export function plannedAssignments({ members = [], pmMemberIds = [], rosterRevision = null, schedule = {} } = {}) {
  const snapshot = schedule?.snapshot;
  if (schedule?.error) return { status: said(schedule.error), rows: [] };
  if (!snapshot) return { status: say`Plans unavailable. Refresh plans to try again.`, rows: [] };
  if (snapshot.roster_revision !== rosterRevision) {
    return { status: say`Members changed. Refresh plans to see the current plan.`, rows: [] };
  }
  const rows = members.filter(member => !pmMemberIds.includes(member.member_id)).flatMap(member =>
    (snapshot.members.find(plan => plan.agent_member_id === member.member_id)?.issues || []).map(issue => ({
      key: `${member.member_id}:${issue.issue_number}`,
      memberId: member.member_id,
      agent: member.name,
      issueNumber: issue.issue_number,
      reason: REASON_LABELS[issue.reason] || say`Reason unavailable`,
    })));
  return { status: "", rows };
}

const WAIT_LABELS = {
  undecided: say`Nobody is assigned yet`,
  work_failed: say`The last attempt failed`,
  member_gone: say`The assigned member was removed`,
};

// Issue #8526: queued issues that wait for a decision. The Project Manager
// makes it; a person can make it here when no Project Manager is running.
export function unassignedIssues({ members = [], pmMemberIds = [], schedule = {} } = {}) {
  return (schedule?.snapshot?.unassigned || []).map(wait => ({
    issueNumber: wait.issue_number,
    cause: WAIT_LABELS[wait.cause] || say`Waiting for an assignment`,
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
  const reason = blockedReason || (!targets.length ? say`Nobody can take this issue yet.`
    : !target ? say`Choose a member to assign this issue.` : undefined);
  return (
    <li data-issue-number={row.issueNumber}>
      <strong>{`#${row.issueNumber}`}</strong>
      <span className="roster-plan-reason">
        {say`${row.cause} · waiting since ${localMinute(row.since)}`}
        {row.failure ? ` · ${said(row.failure)}` : ""}
        {row.suggested ? ` · ${say`Suggested: ${row.suggested}`}` : ""}
      </span>
      <div className="roster-plan-controls">
        <select value={target} aria-label={say`Assign issue #${row.issueNumber} to member`} disabled={!!blockedReason || !targets.length}
          onChange={event => setTarget(event.currentTarget.value)}>
          <option value="">{say`Choose member`}</option>
          {targets.map(member => <option key={member.member_id} value={member.member_id}>{member.name}</option>)}
        </select>
        <button type="button" className="plank" disabled={!!reason} aria-description={reason} title={reason}
          aria-label={say`Assign issue #${row.issueNumber}`}
          onClick={() => onAssign(row.issueNumber, target, snapshot)}>{say`Assign`}</button>
      </div>
    </li>
  );
}

export function HistoryPlans({ store, onAssign, onOpenIssue }) {
  const model = useStoreSelector(store, selectModel) || {};
  const waiting = unassignedIssues(model);
  const targets = (model.members || []).filter(member => !(model.pmMemberIds || []).includes(member.member_id));
  const history = historyRows(model.members);
  const plan = plannedAssignments(model);
  return (
    <section className="agent-history-plans" aria-label={say`Agent history and plans`}>
      <section className="agent-history">
        <h3>{say`Agent history`}</h3>
        <HistoryScope projectName={model.projectName} repository={model.repository} />
        <p className="roster-description">
          {say`Every session in this project, newest first, with the model and reasoning recorded when it started.`}
          {" "}{say`Tool and account is the one this project uses now for the session's tool.`}
        </p>
        {history.length === 0 ? (
          <p className="agent-history__empty">{say`No sessions are recorded for this project yet.`}</p>
        ) : (
          <div className="agent-history__scroll">
            <table aria-label={say`Agent history`}>
              <thead>
                <tr>
                  <th scope="col">{say`Agent`}</th>
                  <th scope="col">{say`Task`}</th>
                  <th scope="col">{say`Tool and account`}</th>
                  <th scope="col">{say`Model`}</th>
                  <th scope="col">{say`Reasoning`}</th>
                  <th scope="col">{say`Result`}</th>
                  <th scope="col">{say`Started`}</th>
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
        <h3>{say`Planned assignments`}</h3>
        <p className="roster-description">{say`The issue each agent starts next, in the order of the assignment plan.`}</p>
        <p className="roster-plan-status" role="status" hidden={!plan.status}>{plan.status}</p>
        {plan.status ? null : plan.rows.length === 0 ? (
          <p className="agent-plans__empty">{say`No planned assignments.`}</p>
        ) : (
          <ol aria-label={say`Planned assignments`}>
            {plan.rows.map(row => (
              <li key={row.key} data-member-id={row.memberId} data-issue-number={row.issueNumber}>
                <strong>{`${row.agent} → `}<IssueLink number={row.issueNumber} label={`#${row.issueNumber}`} onOpenIssue={onOpenIssue} /></strong>
                <span className="roster-plan-reason">{row.reason}</span>
                <span className="agent-plans__badge">{say`Planned`}</span>
              </li>
            ))}
          </ol>
        )}
        {!plan.status && waiting.length > 0 && (
          <>
            <h3>{say`Waiting for an assignment (${waiting.length})`}</h3>
            <p className="roster-description">{say`The Project Manager decides who takes these. When no Project Manager is running, assign them here.`}</p>
            <ol aria-label={say`Waiting for an assignment`}>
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

// The screen asks for one move of the keyboard focus at a time; the same
// request is answered once, however often the screen is drawn again.
function useFocusRequest(request, scroll = false) {
  const ref = useRef(null);
  useLayoutEffect(() => {
    if (!request) return;
    focusWithoutScroll(ref.current);
    if (scroll) revealBlock(ref.current);
  }, [request, scroll]);
  return ref;
}

function ReviewRow({ target, glyph, implementers, disabled, onOpen, focus }) {
  const button = useFocusRequest(focus, true);
  const name = target.agent_name || say`Reviewer`;
  const purpose = target.issue_number ? say`Review · Issue #${target.issue_number}` : say`Review`;
  return (
    <article className="roster-row roster-review" role="listitem" data-review-session-id={target.session_id}
      data-window-id={target.window_id} data-runtime-incarnation={target.runtime_incarnation}>
      <span className="roster-avatar" aria-hidden="true">{glyph}</span>
      <div className="roster-who">
        <h3>{name}</h3>
        <button ref={button} type="button" className="roster-purpose" title={purpose} aria-label={say`Open ${name} review terminal`}
          disabled={disabled} onClick={() => onOpen(target)}>{purpose}</button>
        <small className="roster-implementers">{implementers.length ? say`Implemented by ${implementers.join(", ")}` : say`Implementer unknown`}</small>
      </div>
      <span className="roster-state">{target.issue_number ? say`Reviewing #${target.issue_number}` : say`Reviewing`}</span>
    </article>
  );
}

const hours = value => say`${Math.round(value / 3600 * 10) / 10}h`;
// Issue #8513: a statistic that was never measured is not a zero.
const measured = (value, format) => Number.isFinite(value) ? format(value) : null;

function MemberStats({ member, number }) {
  const stats = [
    [say`Assigned tasks`, measured(member.issue_count, number)],
    [say`Merged`, measured(member.landed_count, number)],
    [say`Active time`, measured(member.active_seconds, hours)],
    [say`Tokens`, measured(member.tokens, number)],
  ];
  return stats.map(([label, value]) => (
    <div key={label} className={`roster-stat${value === null ? " roster-stat--unmeasured" : ""}`}><b>{value ?? say`Not measured`}</b><span>{label}</span></div>
  ));
}

const PAST_COLUMNS = [say`Agent`, say`Kind`, say`Tasks`, say`Period`, say`Posts`];

function PastContributors({ contributors, complete, projectName, repository, date, number }) {
  const stats = [
    [say`Contributors`, contributors.length],
    [say`Implementation`, contributors.filter(item => item.kind === "implementation").length],
    [say`Review`, contributors.filter(item => item.kind === "review").length],
    [say`Posts`, contributors.every(item => Number.isFinite(item.post_count))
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
      <p className="roster-description">{say`Previous contributors recorded in sessions and messages. Times are in your local time.`}</p>
      <table>
        <thead><tr>{PAST_COLUMNS.map(label => <th key={label}>{label}</th>)}</tr></thead>
        <tbody>
          {contributors.map((item, index) => {
            const kind = { implementation: say`Implementation`, review: say`Review` }[item.kind] || item.kind || "—";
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
        {complete === false ? say`Previous contributor data is unavailable.` : say`No previous contributors are recorded.`}
      </p>
    </>
  );
}

function CurrentWork({ member, current, title, onOpen, date, recordedConfig, recordedRole }) {
  const record = member.history?.find(item => item.session_id === current.session_id);
  const started = date(record?.started_at);
  return (
    <>
      <h4>{say`Current work`}</h4>
      <ol>
        <li className="roster-now">
          <small>{say`Now`}</small>
          <button type="button" onClick={onOpen}>{current.issue_number ? `#${current.issue_number} ` : ""}{title}</button>
          <small className="roster-current-start">{started === "—" ? say`Started: not recorded` : say`Started: ${started}`}</small>
          <small className="roster-current-config">{recordedConfig(record)}</small>
          <small className="roster-current-role">{recordedRole(record)}</small>
          <span>{say`Current work`}</span>
        </li>
      </ol>
    </>
  );
}

// A time the session did not record is named, or left out where the other one tells enough.
function historyPeriod(start, end) {
  if (start === "—" && end === "—") return say`Time not recorded`;
  if (end === "—") return say`Started ${start}`;
  return start === "—" ? say`Ended ${end}` : `${start} – ${end}`;
}

function AssignmentHistory({ member, current, date, recordedConfig, recordedRole }) {
  const timestamp = item => Date.parse(item.ended_at || item.started_at) || 0;
  const entries = (member.history || [])
    .filter(item => !current || item.session_id !== current.session_id)
    .sort((a, b) => timestamp(b) - timestamp(a));
  return (
    <>
      <h4>{say`Assignment history`}</h4>
      <ol>
        {entries.length === 0 && <li>{say`No assignment history yet.`}</li>}
        {entries.map(item => (
          <li key={item.session_id}>
            <small>{historyPeriod(date(item.started_at), date(item.ended_at))}</small>
            <span>{issueLabel(item)}</span>
            <small className="roster-history-config">{recordedConfig(item)}</small>
            <small className="roster-history-role">{recordedRole(item)}</small>
            <small>{said(item.result) || "—"}</small>
          </li>
        ))}
      </ol>
    </>
  );
}

function MemberRow({ memberId, name, avatar, purpose, state, selected, focus, onSelect, onWork, ...assignments }) {
  const row = useFocusRequest(focus);
  const Work = onWork ? "button" : "span";
  const workProps = onWork ? { type: "button", onClick: onWork } : {};
  return (
    <article ref={row} className="roster-row" role="listitem" tabIndex={0} data-member-id={memberId} aria-selected={selected}
      onClick={event => { if (!event.target.closest("button")) onSelect(memberId); }}
      onKeyDown={event => {
        if (event.target !== event.currentTarget || !["Enter", " "].includes(event.key)) return;
        event.preventDefault();
        onSelect(memberId);
      }}>
      <span className="roster-avatar" aria-hidden="true" data-avatar-kind={avatar.kind} data-avatar-preset={avatar.presetId || undefined}>
        {avatar.imageUrl ? <img className="agent-avatar-image" alt="" src={avatar.imageUrl} /> : avatar.glyph}
      </span>
      <div className="roster-who">
        <h3>{name}</h3>
        <Work className="roster-purpose" title={purpose} {...workProps}>{purpose}</Work>
        <div className="roster-assignments" role="group" aria-label={say`Project assignments`} hidden={!assignments.summaries.length}>
          <ProjectAssignments {...assignments} />
        </div>
      </div>
      <Work className={onWork ? "roster-state roster-current" : "roster-state"} hidden={!state}
        title={onWork ? say`Open its task` : undefined} {...workProps}>{state}</Work>
    </article>
  );
}

function ProjectAssignments({ summaries, currentSession, onOpen }) {
  return summaries.map(summary => {
    const project = summary.project_name || say`Unknown project`;
    const title = currentSession === summary.session_id ? say`Open its task` : say`Select this member`;
    return (
      <button key={JSON.stringify([summary.project_key, summary.session_id])} type="button"
        className="roster-assignment" data-assignment-project={summary.project_key}
        title={title} onClick={() => onOpen(summary)}>
        {project} · {summary.issue_number ? `#${summary.issue_number}` : say`No issue`} · {said(summary.state) || say`Unknown`}
      </button>
    );
  });
}

function SelectedMember({ plans, activityUnavailable, member, number, current, currentKey, title, onOpen, ...record }) {
  return (
    <>
      <div className="roster-stats"><MemberStats member={member} number={number} /></div>
      {current && (
        <section key={currentKey} className="roster-history roster-current-work">
          <CurrentWork member={member} current={current} title={title} onOpen={onOpen} {...record} />
        </section>
      )}
      <section className="roster-plans"><MemberPlans key={plans.resetKey} {...plans} /></section>
      {activityUnavailable && <div><p className="roster-description">{say`Activity unavailable`}</p></div>}
      <section className="roster-history">
        <AssignmentHistory key={member.member_id} member={member} current={current} {...record} />
      </section>
      {current && (
        <div className="roster-actions">
          <button key={currentKey} type="button" className="plank roster-open" onClick={onOpen}>{say`Open its session`}</button>
        </div>
      )}
    </>
  );
}

const TABS = [["team", say`Team`], ["past", say`Past`]];

function HistoryTabs({ tab, onTab }) {
  const buttons = useRef({}), row = useSlidingMark('[aria-selected="true"]');
  const pick = event => {
    const next = { ArrowLeft: tab === "team" ? "past" : "team", ArrowRight: tab === "team" ? "past" : "team", Home: "team", End: "past" }[event.key];
    if (!next) return;
    event.preventDefault();
    onTab(next);
    focusElement(buttons.current[next]);
  };
  return (
    <div className="settings-segment roster-tabs" role="tablist" aria-label={say`Agent history views`} ref={row}>
      {TABS.map(([id, label]) => (
        <button key={id} ref={node => { buttons.current[id] = node; }} type="button" id={`roster-tab-${id}`} data-tab={id} role="tab"
          aria-controls={`roster-${id}`} aria-selected={tab === id} tabIndex={tab === id ? 0 : -1}
          onClick={() => onTab(id)} onKeyDown={pick}>{label}</button>
      ))}
    </div>
  );
}

function MemberList({ className, label, rows, selectedId, focus, onSelect }) {
  return (
    <div className={`roster-list ${className}`} role="list" aria-label={label} hidden={!rows.length}>
      {rows.map(({ key, ...row }) => (
        <MemberRow key={key} {...row} selected={row.memberId === selectedId} onSelect={onSelect}
          focus={focus?.memberId === row.memberId ? focus : null} />
      ))}
    </div>
  );
}

// The "Agent history" screen: the project's members, the selected one's work,
// and everyone who worked here before.
export function AgentHistory({ tab, error, focus, pm, workers, selectedId, selected, reviews, reviewsDisabled, past,
  plansStore, catalogVersion, onTab, onSelect, onAssign, onOpenIssue, onOpenReview }) {
  const list = { selectedId, focus, onSelect };
  return (
    <section className="agents-surface" aria-label={say`Agent history`} data-catalog-version={catalogVersion}>
      <header className="roster-heading"><h2>{say`Agent history`}</h2><HistoryTabs tab={tab} onTab={onTab} /></header>
      <p className="roster-error" role="status" hidden={!error}>{error}</p>
      <section className="roster-team" id="roster-team" role="tabpanel" aria-labelledby="roster-tab-team" hidden={tab !== "team"}>
        <div className="roster-split">
          <div>
            <MemberList className="roster-fixed-pm" label={say`Project Manager`} rows={pm} {...list} />
            <MemberList className="roster-workers" label={say`Team members`} rows={workers} {...list} />
            <div className="roster-list roster-reviews" role="list" aria-label={say`Review windows`} hidden={!reviews.length}>
              {reviews.map(({ key, ...review }) => (
                <ReviewRow key={key} {...review} disabled={reviewsDisabled} onOpen={onOpenReview}
                  focus={focus?.reviewKey === key ? focus : null} />
              ))}
            </div>
          </div>
          <aside className="roster-detail" aria-label={say`Selected member`}>
            {selected ? <SelectedMember {...selected} /> : say`Nobody has worked here yet.`}
          </aside>
        </div>
        <MemoHistoryPlans store={plansStore} onAssign={onAssign} onOpenIssue={onOpenIssue} />
      </section>
      <section className="roster-past" id="roster-past" role="tabpanel" aria-labelledby="roster-tab-past" hidden={tab !== "past"}>
        <PastContributors {...past} />
      </section>
    </section>
  );
}
