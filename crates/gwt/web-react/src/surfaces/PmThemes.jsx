import { useLayoutEffect, useRef, useState } from "react";
import { flushSync } from "react-dom";

const labels = { pending: "Pending", in_progress: "In progress", waiting: "Waiting", completed: "Completed", cancelled: "Cancelled" };

function Theme({ task, parent, source, actions }) {
  const progress = task.child_progress;
  const preview = task.criteria_preview;
  return <article className={task.parent_key ? "pm-chat__task pm-chat__task--child" : "pm-chat__task"} data-task-key={task.key}>
    <h3>{task.title}</h3>
    <p className="pm-chat__task-meta">{[labels[task.status], task.assignee || "Unassigned"].filter(Boolean).join(" · ")}</p>
    <button type="button" className="pm-chat__task-detail-button" onClick={() => actions.onTaskDetail(task.key)}>View theme details</button>
    {progress && <p className="pm-chat__task-meta">Direct subtasks: {progress.completed} completed · {progress.cancelled} cancelled · {progress.total - progress.completed - progress.cancelled} unfinished ({progress.total} total)</p>}
    {task.parent_key && <p className="pm-chat__task-meta">Part of: {parent || "Parent outside this preview"}</p>}
    {task.review_required && <p className="pm-chat__task-review">PM reassessment required</p>}
    {task.wait_reason && <p>Waiting: {task.wait_reason}</p>}
    {task.next_action && <p>Next: {task.next_action}</p>}
    {preview && <details className="pm-chat__task-criteria">
      <summary>Purpose and completion criteria</summary>
      <p>Purpose: {preview.purpose}</p>
      <p className="pm-chat__task-meta">Preview. Showing {preview.completion_conditions.length} of {preview.completion_condition_total} completion criteria. Text is limited to 240 characters per item.</p>
      <ol>{preview.completion_conditions.map((condition, i) => <li key={i}>{condition}</li>)}</ol>
    </details>}
    <button type="button" disabled={!source} onClick={() => source && actions.showMessage(source.id)}>Show in conversation</button>
    {!source && <p className="pm-chat__task-meta">The original message is not in the current conversation preview.</p>}
  </article>;
}

function text(value) {
  if (!value) return "";
  const length = [...value.text].length;
  return value.text + (length < value.total_chars ? `\n[Showing ${length} of ${value.total_chars} characters]` : "");
}

function Paragraph({ value }) {
  return <p className="pm-chat__task-detail-text">{text(value)}</p>;
}

function List({ title, values, total, label }) {
  return <>
    <h4>{title}</h4>
    <p className="pm-chat__task-meta">Showing {values.length} of {total} {label}.</p>
    <ol>{values.map((value, i) => <li key={i}><Paragraph value={value} /></li>)}</ol>
  </>;
}

function DetailContent({ data }) {
  return <div>
    <h4>Original request</h4>
    {data.original ? <Paragraph value={data.original} /> : <p>The original request is missing from saved theme data.</p>}
    <h4>Purpose</h4><Paragraph value={data.purpose} />
    <List title="Completion criteria" values={data.completion_conditions} total={data.completion_condition_total} label="completion criteria" />
    <List title="Completion evidence" values={data.evidence} total={data.evidence_total} label="evidence references" />
    <h4>Recent recorded changes</h4>
    <p className="pm-chat__task-meta">Showing {data.history.length} of {data.history_total} recorded changes, newest first. Only changes with a saved theme delta are included.</p>
    {data.history.map(change => <div key={change.revision}>
      <p className="pm-chat__task-meta">Revision {change.revision} · {change.action} · {change.actor_kind} · {text(change.actor_id)} · {change.at}</p>
      <Paragraph value={change.reason} />
    </div>)}
  </div>;
}

function Mutation({ selected, mutation, actions }) {
  const [reason, setReason] = useState("");
  const current = mutation?.key === selected?.key ? mutation : null;
  const actionable = ["pending", "in_progress", "waiting", "completed"].includes(selected?.data?.status);
  const reopenable = selected?.data?.status === "completed";
  const disabled = selected?.status !== "ready" || selected.stale || mutation?.status === "pending" || !reason.trim();
  const status = mutation?.status === "pending"
    ? (current ? (mutation.action === "reopen" ? "Reopening theme…" : "Saving cancellation…")
      : "Another theme change is awaiting confirmation. Reconnect and reload its details if confirmation does not arrive.")
    : current?.status === "recorded" ? (current.action === "reopen" ? "Reopen recorded. This action requests a fresh PM review."
      : `Cancellation recorded.${selected?.data?.status === "cancelled" && !selected.stale ? " This theme is cancelled." : " Reload details to see the current state."}`)
    : current?.error || (selected?.data?.status === "cancelled" ? "This theme is cancelled." : "");
  return <>
    <p className="pm-chat__task-cancel-status" aria-live="polite">{status}</p>
    <div className="pm-chat__task-cancel" hidden={!actionable}>
      <p className="pm-chat__task-meta">Changes tracking only. Reopen requests a fresh PM review. These actions do not stop agents or change Issues or pull requests.</p>
      <label>Reason for this theme change<textarea className="pm-chat__task-cancel-reason" maxLength={1000} rows={2}
        readOnly={mutation?.status === "pending"} aria-label="Reason for this theme change"
        onInput={event => flushSync(() => setReason(event.target.value))} /></label>
      <button type="button" aria-disabled={!actionable || disabled} onClick={() => actionable && !disabled && actions.onTaskCancel(reason)}>Cancel theme</button>
      <button type="button" hidden={!reopenable} aria-disabled={!reopenable || disabled} onClick={() => reopenable && !disabled && actions.onTaskReopen(reason)}>Reopen theme</button>
    </div>
  </>;
}

function Detail({ selected, mutation, actions, host }) {
  const ref = useRef(null);
  const key = selected?.key;
  useLayoutEffect(() => {
    if (key != null) host.focusDetail(ref.current);
  }, [key, host]);
  const loading = selected?.status === "loading";
  const notice = [loading ? "Loading theme details…" : "",
    selected?.stale ? `Showing the last confirmed detail (stale). Last updated: ${new Date(selected.updatedAt).toLocaleString()}. Reload details after recovering the theme store.` : "",
    selected?.error, selected?.data ? `Selected snapshot revision ${selected.revision}. Text below is a bounded preview.` : ""].filter(Boolean).join(" ");
  return <section ref={ref} className="pm-chat__task-detail" aria-label="Selected theme details" hidden={!selected}>
    <h3 tabIndex={-1}>{selected?.title || "Selected theme details"}</h3>
    <div className="pm-chat__toolbar">
      <button type="button" aria-disabled={loading} onClick={() => selected && !loading && actions.onTaskDetail(key)}>Reload details</button>
      <button type="button" onClick={() => { actions.onTaskDetail(null); host.returnToTask(key); }}>Close details</button>
    </div>
    <p className="pm-chat__notice" aria-live="polite">{notice}</p>
    <Mutation key={key} selected={selected} mutation={mutation} actions={actions} />
    {selected?.data && <DetailContent data={selected.data} />}
  </section>;
}

export function PmThemes({ state, include, hidden, actions, host }) {
  const { requestTasks: overview, requestTasksError: error, conversation } = state;
  const rows = overview?.state === "ready" ? overview.tasks : [];
  const visible = rows.filter(task => include || !["completed", "cancelled"].includes(task.status));
  const parents = new Map(rows.map(task => [task.key, task.title]));
  const sources = conversation?.availability === "ready"
    ? conversation.messages.filter(message => message.role === "user" && message.sourceKey) : [];
  const pending = overview?.pending_intake || 0;
  const summary = overview?.state === "ready"
    ? `${visible.length} of ${overview.total} recorded themes shown${overview.total > rows.length ? " (preview limited to 50; unfinished first)" : ""}. ${pending} request${pending === 1 ? "" : "s"} await classification.${!visible.length ? " No unfinished themes in this preview." : ""}`
    : overview?.state === "absent" ? "No themes have been recorded yet." : "Loading themes…";
  const notice = error
    ? `Theme data could not be refreshed.${overview ? ` Showing the last confirmed list. Last updated: ${new Date(state.tasksUpdatedAt).toLocaleString()}. Last confirmed summary (stale): ${summary}` : ""} ${error} Reopen Themes after the store is recovered.`
    : summary;
  return <section className="pm-chat__tasks" aria-label="Themes" hidden={hidden}>
    <div className="pm-chat__history-header">
      <h2>Themes</h2>
      <button type="button" aria-pressed={include} onClick={actions.toggleCompleted}>Include completed</button>
    </div>
    <p className="pm-chat__notice" role="status">{notice}</p>
    <Detail selected={state.taskDetail} mutation={state.taskMutation} actions={actions} host={host} />
    <div className="pm-chat__task-list">
      {visible.map(task => <Theme key={task.key} task={task} parent={parents.get(task.parent_key)}
        source={sources.find(message => message.sourceKey === task.source_key)} actions={actions} />)}
    </div>
  </section>;
}
