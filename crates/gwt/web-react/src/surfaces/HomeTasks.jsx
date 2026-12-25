import { localTimeLabel } from "./time-labels.js";
import { useEffect, useRef, useState } from 'react';
import { projectDisplayName } from '../../../web/project-page-metadata.js';
import { useStoreSelector } from '../store/useStoreSelector.js';

const selectState = state => state;
const TASK_STATUS_LABELS = {
  pending: 'Queued',
  in_progress: 'In progress',
  waiting: 'Waiting',
  completed: 'Completed',
  cancelled: 'Cancelled',
};

export function HomeTasks({ store, projects, actions, epoch }) {
  const state = useStoreSelector(store, selectState);
  const current = state.window;
  const overview = current?.requestTasks;
  const [selected, setSelected] = useState(null);
  const [reason, setReason] = useState('');
  const [evidence, setEvidence] = useState('');
  const [draft, setDraft] = useState(null);
  const editKey = useRef(null);
  const detailVersion = useRef(null);
  const appliedEditReceipt = useRef(null);
  const task = current?.taskDetail?.key === selected ? current.taskDetail : null;
  const data = task?.data;
  // Only the selected theme owns the receipt. Pending writes still block all themes.
  const mutation = current?.taskMutation?.key === selected ? current.taskMutation : null;
  const instructions = current?.current?.standing_instructions || [];

  useEffect(() => {
    if (!data) return;
    const version = `${data.condition_revision}:${data.review_generation}`;
    if (detailVersion.current !== null && detailVersion.current !== version) setEvidence('');
    detailVersion.current = version;
    if (mutation?.action === 'update' && mutation.status === 'recorded' && !task.stale
      && task.revision > mutation.revision && appliedEditReceipt.current !== mutation.requestId) {
      editKey.current = null;
      appliedEditReceipt.current = mutation.requestId;
    }
    if (editKey.current !== selected && data.editable_draft) {
      editKey.current = selected;
      setDraft({ ...data.editable_draft, completion_conditions: [...data.editable_draft.completion_conditions] });
    }
  }, [data, selected, task, mutation]);

  const resetSelection = () => { setSelected(null); setReason(''); setEvidence(''); setDraft(null); editKey.current = null; detailVersion.current = null; };
  useEffect(() => { resetSelection(); }, [epoch]);
  const chooseProject = key => { resetSelection(); actions.openProject(key); };
  const chooseTask = key => {
    if (selected !== key) { setReason(''); setEvidence(''); setDraft(null); editKey.current = null; detailVersion.current = null; }
    setSelected(key); actions.detail(key);
  };
  const fresh = !state.error && task?.status === 'ready' && !task.stale && current.taskMutation?.status !== 'pending' && Boolean(reason.trim());
  const canComplete = fresh && ['pending', 'in_progress', 'waiting'].includes(data?.status)
    && data?.review_required === false && Number.isSafeInteger(data?.condition_revision)
    && Number.isSafeInteger(data?.review_generation) && Boolean(evidence.trim());
  const canEdit = fresh && data?.editable_draft && draft && Boolean(draft.title.trim()) && Boolean(draft.purpose.trim())
    && draft.completion_conditions.length > 0 && draft.completion_conditions.every(value => value.trim());
  const parents = new Map((overview?.tasks || []).map(item => [item.key, item.title]));
  const status = !projects.length ? 'Open a project to view its themes.' : state.error || current?.requestTasksError || (!current?.loaded ? 'Loading themes…' : '');

  return <section className="task-progress home-tasks" aria-label="Themes">
    <header>
      <button type="button" className="wizard-button" onClick={actions.back}>Back to Home</button>
      <h1>Themes</h1>
    </header>
    <label>Project <select aria-label="Project" value={state.projectKey || ''} onChange={event => chooseProject(event.target.value)}>
      {projects.map((project, index) => <option key={project.project_key} value={project.project_key}>{projectDisplayName(project, `Untitled project ${index + 1}`)}</option>)}
    </select></label>
    <button type="button" className="wizard-button" onClick={() => actions.refresh(true)}>Reload themes</button>
    <p role="status">{status}{status && current?.tasksUpdatedAt && ` Showing previous themes. Last updated: ${localTimeLabel(current.tasksUpdatedAt)}`}</p>
    {overview?.state === 'absent' ? <p>No themes have been recorded yet.</p> : null}
    {overview?.state === 'ready' ? <p>{`${overview.total} ${overview.total === 1 ? 'theme' : 'themes'} · ${overview.pending_intake || 0} awaiting classification${overview.total > (overview.tasks?.length || 0) ? ` · showing ${overview.tasks?.length || 0}` : ''}`}</p> : null}
    {instructions.length ? <section className="home-tasks__policies" aria-label="Standing instructions">
      <h2>Standing instructions</h2><ul>{instructions.map((instruction, index) => <li key={index}>{instruction}</li>)}</ul>
      {current.current.standing_instruction_count > instructions.length ? <p>{`Showing ${instructions.length} of ${current.current.standing_instruction_count} standing instructions.`}</p> : null}
    </section> : null}
    <div>{(overview?.tasks || []).map(item => <article className="task-card" key={item.key}>
      {item.parent_key ? <p>{`Part of: ${parents.get(item.parent_key) || 'a theme outside this preview'}`}</p> : null}
      <input type="checkbox" disabled checked={item.status === 'completed'} aria-label={`Completed: ${item.title || 'Untitled theme'}`} />
      <h2>{item.title || 'Untitled theme'}</h2>
      <p>{[TASK_STATUS_LABELS[item.status], item.assignee || 'Unassigned', item.wait_reason || item.next_action].filter(Boolean).join(' · ')}</p>
      {item.child_progress ? <p>{`Subtasks: ${item.child_progress.completed} of ${item.child_progress.total} completed${item.child_progress.cancelled ? ` · ${item.child_progress.cancelled} cancelled` : ''}`}</p> : null}
      {item.review_required ? <p>PM reassessment required</p> : null}
      <button type="button" className="wizard-button"
        aria-label={`View theme details: ${item.title || 'Untitled theme'}`}
        onClick={() => chooseTask(item.key)}>View theme details</button>
    </article>)}
    {overview?.state === 'ready' && !overview.tasks?.length ? <p>No themes yet.</p> : null}</div>
    {selected ? <section className="home-tasks__detail" aria-label="Theme details">
      {data ? <div>
        {data.original?.text ? <><h2>Original request</h2><p>{data.original.text}</p></> : null}
        {data.purpose?.text ? <><h2>Purpose</h2><p>{data.purpose.text}</p></> : null}
        {data.completion_conditions?.length ? <><h3>Completion criteria</h3><ul>{data.completion_conditions.map((item, index) => <li key={index}>{item.text}</li>)}</ul>
          {data.completion_condition_total > data.completion_conditions.length ? <p>{`Showing ${data.completion_conditions.length} of ${data.completion_condition_total} criteria.`}</p> : null}</> : null}
        {data.evidence?.length ? <><h3>Evidence</h3><ul>{data.evidence.map((item, index) => <li key={index}>{item.text}</li>)}</ul>
          {data.evidence_total > data.evidence.length ? <p>{`Showing ${data.evidence.length} of ${data.evidence_total} evidence items.`}</p> : null}</> : null}
        {data.history?.length ? <><h3>History</h3><ul>{data.history.map((item, index) => <li key={index}>{`${item.action} · ${item.actor_kind} · ${item.actor_id?.text || ''} · ${item.at || ''} · ${item.reason?.text || ''}`}</li>)}</ul>
          {data.history_total > data.history.length ? <p>{`Showing ${data.history.length} of ${data.history_total} history entries.`}</p> : null}</> : null}
        {task.stale ? <p>Details may be stale.{task.updatedAt && ` Last updated: ${localTimeLabel(task.updatedAt)}.`} Reload before changing this theme.</p> : null}
        {data.review_required ? <p>PM reassessment is required before completion.</p> : null}
        {!data.editable_draft ? <p>Full theme data is not available for editing here.</p> : null}
      </div> : <p>{task?.error || 'Loading details…'}</p>}
      {mutation?.status === 'recorded' ? <p>Theme change recorded. Reload details to see the current state.</p> : null}
      {mutation?.error ? <p role="alert">{mutation.error}</p> : null}
      <p>These actions change theme tracking only; they do not stop agents or modify Issues or pull requests.</p>
      <label>Reason <textarea value={reason} onInput={event => setReason(event.currentTarget.value)} /></label>
      <label>Evidence <textarea value={evidence} onInput={event => setEvidence(event.currentTarget.value)} /></label>
      <button type="button" className="wizard-button primary" disabled={!canComplete} onClick={() => actions.complete(reason, evidence)}>Mark complete</button>
      {['pending', 'in_progress', 'waiting', 'completed'].includes(data?.status) ? <button type="button" className="wizard-button" disabled={!fresh} onClick={() => actions.cancel(reason)}>Cancel theme</button> : null}
      {data?.status === 'completed' ? <button type="button" className="wizard-button" disabled={!fresh} onClick={() => actions.reopen(reason)}>Reopen theme</button> : null}
      {data?.editable_draft && draft ? <section aria-label="Correct theme">
        <label>Theme title <input aria-label="Theme title" value={draft.title} onInput={event => setDraft({ ...draft, title: event.currentTarget.value })} /></label>
        <label>Theme purpose <input aria-label="Theme purpose" value={draft.purpose} onInput={event => setDraft({ ...draft, purpose: event.currentTarget.value })} /></label>
        {draft.completion_conditions.map((value, index) => <label key={index}>{`Completion criterion ${index + 1} `}<textarea aria-label={`Completion criterion ${index + 1}`} value={value}
          onInput={event => setDraft({ ...draft, completion_conditions: draft.completion_conditions.map((item, i) => i === index ? event.currentTarget.value : item) })} /></label>)}
        <button type="button" className="wizard-button" disabled={!canEdit} onClick={() => actions.update(reason, draft)}>Save correction</button>
      </section> : null}
      <button type="button" className="wizard-button" onClick={() => actions.detail(selected)}>Reload details</button>
    </section> : null}
  </section>;
}
