import { useState } from "react";

function PlannedIssue({ issue, targets, blocked, onReassign, switchFrom, switchDisabled, onSwitch }) {
  const [target, setTarget] = useState("");
  const number = issue.issue_number;
  const reason = {
    same_spec_continuation: "Same SPEC continuation",
    queue_order: "Queue order",
    assigned_by_you: "Assigned by you",
  }[issue.reason] || "Reason unavailable";
  return (
    <li className="roster-plan" data-issue-number={number}>
      <strong>#{number}</strong>
      <span className="roster-plan-reason">{reason}</span>
      <div className="roster-plan-controls">
        <select aria-label={`Assign issue #${number} to member`} disabled={blocked || !targets.length}
          onChange={event => setTarget(event.currentTarget.value)}>
          <option value="">Choose member</option>
          {targets.map(member => <option key={member.member_id} value={member.member_id}>{member.name}</option>)}
        </select>
        <button type="button" aria-label={`Reassign issue #${number}`} disabled={blocked || !target}
          onClick={() => onReassign(issue, target)}>Reassign</button>
        {switchFrom && <button type="button" data-action="switch-next" disabled={switchDisabled}
          aria-label={`Switch from issue #${switchFrom} to next issue #${number}`}
          onClick={() => onSwitch(issue)}>Switch to next issue</button>}
      </div>
    </li>
  );
}

function SwitchProgress({ progress, operationId, cancellable, pending, onCancel, failed, onRecover,
  savedWorkId, disconnected, continuing, onContinue }) {
  return (
    <div className="roster-switch">
      {progress && <p className="roster-plan-status roster-switch-status" role="status" aria-live="polite">{progress}</p>}
      {cancellable && <button key={operationId} type="button" data-action="cancel-switch" data-operation-id={operationId}
        disabled={pending} onClick={onCancel}>Cancel switch</button>}
      {failed && <button key={operationId} type="button" data-action="open-saved-work" data-operation-id={operationId}
        onClick={onRecover}>Open saved work in Works</button>}
      {savedWorkId && <button key={JSON.stringify([operationId, savedWorkId])} type="button" data-action="continue-saved-work"
        data-operation-id={operationId} data-work-id={savedWorkId} disabled={disconnected || continuing}
        onClick={onContinue}>{continuing ? "Continuing saved work…" : "Continue saved work"}</button>}
    </div>
  );
}

export function MemberPlans({ status, onRefresh, plan, switching, switchFrom, targets, blocked, onReassign, onSwitch }) {
  return (
    <>
      <header>
        <h4>Next planned issues</h4>
        <button type="button" data-action="refresh-plans" onClick={onRefresh}>Refresh plans</button>
      </header>
      <p className="roster-plan-status" role="status" hidden={!status}>{status}</p>
      <SwitchProgress {...switching} />
      {plan?.issues.length ? (
        <ol>{plan.issues.map((issue, index) => (
          <PlannedIssue key={issue.issue_number} issue={issue} targets={targets} blocked={blocked}
            onReassign={onReassign} onSwitch={onSwitch}
            switchFrom={index === 0 ? switchFrom : null} switchDisabled={switching.disabled} />
        ))}</ol>
      ) : <p className="roster-plan-empty">{plan ? "No queued issue" : "Plans unavailable. Refresh plans to try again."}</p>}
    </>
  );
}
