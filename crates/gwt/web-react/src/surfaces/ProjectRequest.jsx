import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { focusElement } from "../hosts/focus.js";
import { Action, Dialog } from "./ProjectThemes.jsx";
import { localTimeLabel } from "./time-labels.js";
import { say, said } from "../../../web/say.js";

// One thing the person asked the project's PM (issue-window-sole-work-surface
// FR-084 and FR-085), opened from the Tasks screen. It has the form of a theme.
const selectState = state => state;

export const REQUEST_STATES = { pending: say`Not started`, in_progress: say`In progress`, waiting: say`Waiting`, completed: say`Done`, cancelled: say`Cancelled` };
const BADGES = { in_progress: "in_progress", completed: "completed" };
const ACTIONS = {
  capture: say`Received`, decompose: say`Recorded`, import_history: say`Recorded from an earlier conversation`, add_child: say`A part was added`, update: say`Corrected`,
  progress: say`Progress`, complete: say`Marked as done`, reopen: say`Opened again`, reassess: say`Checked again`, cancel: say`Cancelled`,
};
const BY = { user: say`You`, pm: "PM", intake: "gwt" };

const COPY = {
  back: say`Tasks`,
  kind: say`What you asked the PM`,
  loading: say`Reading the request…`,
  gone: say`This request cannot be read now.`,
  retry: say`Try again`,
  asked: say`What you wrote`,
  inConversation: say`Show in the conversation`,
  earlier: say`This is from an earlier conversation. gwt did not see it being written, so check the words before you rely on them.`,
  noWords: say`This was recorded from an earlier conversation, and the words you wrote were not kept.`,
  tasks: say`Its tasks`,
  taskNumber: number => `#${number}`,
  about: say`How the PM understood it`,
  doneWhen: say`Done when`,
  edit: say`Correct this`,
  notEditable: say`This record is too long to be corrected here. Tell the PM what to change.`,
  now: say`Now`,
  assignee: name => say`With ${name}`,
  part: title => (title ? say`Part of “${title}”` : say`Part of another request`),
  parts: say`Parts of this request`,
  checkAgain: say`The PM checks this again before it can be marked as done.`,
  shown: say`What shows that it is done`,
  history: count => say`History (${count})`,
  partial: (shown, total) => say`Showing ${shown} of ${total}.`,
  actions: say`Change this request`,
  only: say`These change the PM's record. No agent, task or pull request is stopped or changed.`,
  title: say`Title`,
  purpose: say`What it is for`,
  condition: index => say`Condition ${index + 1}`,
  addCondition: say`Add a condition`,
  emptyCondition: say`An empty condition is left out.`,
  why: say`Why you correct it`,
  otherWords: say`The PM changed these words while you were writing. Saving puts yours in their place.`,
  save: say`Save`,
  saving: say`Saving…`,
  cancel: say`Cancel`,
  sending: say`Recording…`,
};

const CHANGES = {
  complete: { title: say`Mark as done`, lead: say`When the work is there but the PM has not closed the request.`, button: say`Mark as done…`,
    question: say`Mark this request as done?`, body: say`The PM stops following it. You can open it again.`, field: say`What shows that it is done`, confirm: say`Mark as done` },
  reopen: { title: say`Open it again`, lead: say`When something is still missing. The PM follows it again.`, button: say`Open again…`,
    question: say`What is still missing?`, body: say`The PM reads this and takes the request up again.`, field: say`What is missing`, confirm: say`Open again` },
  cancel: { title: say`Cancel this request`, lead: say`When you no longer want it. The record stays.`, button: say`Cancel request…`, danger: true,
    question: say`Cancel this request?`, body: say`The PM stops following it. Work that already runs for it goes on until it is stopped by itself.`, field: say`Why`, confirm: say`Cancel request` },
};

// A cancelled request has nothing missing: it is wanted again.
const WANTED_AGAIN = { lead: say`When you want it after all. The PM follows it again.`, question: say`Open this request again?`, field: say`Why you want it after all` };
const changeCopy = (change, status) => (change === "reopen" && status === "cancelled" ? { ...CHANGES.reopen, ...WANTED_AGAIN } : CHANGES[change]);

const Texts = ({ items, total }) => (
  <>
    <ul className="project-themes__conditions">{items.map((item, index) => <li key={index}><span>{item.text}</span></li>)}</ul>
    {total > items.length ? <p className="project-themes__hint">{COPY.partial(items.length, total)}</p> : null}
  </>
);

const Failure = ({ children }) => (children ? <p className="project-themes__error" role="alert">{children}</p> : null);

function Correct({ view, problem, actions }) {
  const [base] = useState(view.data.editable_draft);
  const [draft, setDraft] = useState(base);
  const [reason, setReason] = useState("");
  const first = useRef(null);
  useEffect(() => { focusElement(first.current); }, []);
  const words = ({ title, purpose, completion_conditions: conditions }) => JSON.stringify([title, purpose, conditions]);
  const conditions = draft.completion_conditions.map(text => text.trim()).filter(Boolean);
  const change = part => setDraft({ ...draft, ...part });
  const save = event => {
    event.preventDefault();
    actions.confirmChange("update", { reason: reason.trim(), draft: { ...draft, completion_conditions: conditions } });
  };
  return (
    <form className="project-themes__form" data-request-edit onSubmit={save}>
      <label><span>{COPY.title}</span><input ref={first} value={draft.title} onInput={event => change({ title: event.currentTarget.value })} /></label>
      <label><span>{COPY.purpose}</span><textarea rows={3} value={draft.purpose} onInput={event => change({ purpose: event.currentTarget.value })} /></label>
      {draft.completion_conditions.map((text, index) => (
        <label key={index}><span>{COPY.condition(index)}</span>
          <textarea rows={2} value={text} onInput={event => { const { value } = event.currentTarget;
            change({ completion_conditions: draft.completion_conditions.map((item, at) => (at === index ? value : item)) }); }} /></label>
      ))}
      <div className="project-themes__actions">
        <button type="button" className="wizard-button" onClick={() => change({ completion_conditions: [...draft.completion_conditions, ""] })}>{COPY.addCondition}</button>
        <span className="project-themes__hint">{COPY.emptyCondition}</span>
      </div>
      <label><span>{COPY.why}</span><textarea rows={2} value={reason} onInput={event => setReason(event.currentTarget.value)} /></label>
      {view.data.editable_draft && words(view.data.editable_draft) !== words(base) ? <p className="project-themes__meta" role="status">{COPY.otherWords}</p> : null}
      <Failure>{problem || view.sendError}</Failure>
      <div className="project-themes__actions">
        <button type="button" className="wizard-button" disabled={view.sending} onClick={actions.cancelChange}>{COPY.cancel}</button>
        <button type="submit" className="wizard-button primary" disabled={view.sending || view.reading || !draft.title.trim() || !draft.purpose.trim() || !conditions.length || !reason.trim()}>
          {view.sending ? COPY.saving : COPY.save}</button>
      </div>
    </form>
  );
}

function ChangeDialog({ change, view, problem, actions }) {
  const copy = changeCopy(change, view.status);
  const [text, setText] = useState("");
  return (
    <Dialog id="project-request-change" title={copy.question} error={problem || view.sendError} busy={view.sending} disabled={view.reading || !text.trim()} danger={copy.danger}
      focusFirst="textarea" data-request-dialog={change} confirm={view.sending ? COPY.sending : copy.confirm}
      onCancel={actions.cancelChange} onConfirm={() => actions.confirmChange(change, { text: text.trim() })}>
      <p>{copy.body}</p>
      <label className="project-themes__field"><span>{copy.field}</span>
        <textarea rows={3} value={text} onInput={event => setText(event.currentTarget.value)} /></label>
    </Dialog>
  );
}

function History({ entries, total }) {
  return (
    <details className="project-themes__group" data-request-history>
      <summary>{COPY.history(total)}</summary>
      <ul className="project-themes__list">
        {entries.map(entry => (
          <li key={entry.revision} className="project-themes__row">
            <span className="project-themes__row-text">
              <span className="project-themes__row-title">{`${ACTIONS[entry.action] ?? entry.action} · ${BY[entry.actor_kind] ?? entry.actor_kind}`}</span>
              {entry.reason?.text ? <span className="project-themes__meta">{said(entry.reason.text)}</span> : null}
            </span>
            <span className="project-themes__meta" title={entry.actor_id?.text || undefined}>{localTimeLabel(entry.at)}</span>
          </li>
        ))}
      </ul>
      {total > entries.length ? <p className="project-themes__hint">{COPY.partial(entries.length, total)}</p> : null}
    </details>
  );
}

function Body({ view, form, problem, actions }) {
  const { data, row } = view;
  const now = [row?.assignee && COPY.assignee(row.assignee), row?.wait_reason || row?.next_action, view.parent && COPY.part(view.parent.title)].filter(Boolean);
  const possible = { complete: view.canComplete, reopen: view.canReopen, cancel: view.canCancel };
  return (
    <>
      {view.error ? <Failure>{view.error}{" "}<button type="button" className="wizard-button" data-request-again onClick={actions.readAgain}>{COPY.retry}</button></Failure> : null}
      {data.original?.text || data.unverified ? (
        <section className="project-themes__group" data-request-original>
          <h2>{COPY.asked}</h2>
          {data.original?.text ? <p className="project-themes__purpose">{data.original.text}</p> : null}
          {data.unverified ? <p className="project-themes__hint" data-request-unverified>{data.original?.text ? COPY.earlier : COPY.noWords}</p> : null}
          {view.message ? <div className="project-themes__actions">
            <button type="button" className="wizard-button" data-request-message onClick={actions.openMessage}>{COPY.inConversation}</button>
          </div> : null}
        </section>
      ) : null}
      <section className="project-themes__group">
        <h2>{COPY.about}</h2>
        {form === "update" && data.editable_draft ? <Correct view={view} problem={problem} actions={actions} /> : (
          <>
            <p className="project-themes__purpose">{data.purpose?.text}</p>
            {data.completion_conditions?.length ? <><h2>{COPY.doneWhen}</h2><Texts items={data.completion_conditions} total={data.completion_condition_total} /></> : null}
            <div className="project-themes__actions">
              {!view.canCorrect ? null
                : data.editable_draft ? <button type="button" className="wizard-button" data-request-correct onClick={() => actions.startChange("update")}>{COPY.edit}</button>
                  : <span className="project-themes__hint">{COPY.notEditable}</span>}
            </div>
          </>
        )}
      </section>
      {data.issue_numbers?.length ? (
        <section className="project-themes__group" data-request-tasks>
          <h2>{COPY.tasks}</h2>
          <div className="project-themes__actions">{data.issue_numbers.map(number => (
            <button type="button" key={number} data-request-task={number} aria-label={say`Open task #${number}`} onClick={() => actions.openIssue(number)}>{COPY.taskNumber(number)}</button>
          ))}</div>
        </section>
      ) : null}
      {now.length || view.parts.length ? (
        <section className="project-themes__group">
          <h2>{COPY.now}</h2>
          {now.map(text => <p key={text}>{text}</p>)}
          {view.parts.length ? <ul className="project-themes__list" aria-label={COPY.parts} data-request-parts>
            {view.parts.map(part => (
              <li key={part.key}><button type="button" className="project-themes__row" data-request={part.key} onClick={() => actions.open(part.key)}>
                <span className="project-themes__row-text"><span className="project-themes__row-title">{part.title}</span></span>
                <span className="project-themes__badge" data-status={BADGES[part.status]}>{REQUEST_STATES[part.status]}</span>
                <span className="project-themes__chevron" aria-hidden="true">›</span>
              </button></li>
            ))}
          </ul> : null}
        </section>
      ) : null}
      {data.evidence?.length ? <section className="project-themes__group"><h2>{COPY.shown}</h2><Texts items={data.evidence} total={data.evidence_total} /></section> : null}
      <section className="project-themes__group">
        <h2>{COPY.actions}</h2>
        {data.review_required && view.status !== "cancelled" ? <p>{COPY.checkAgain}</p> : null}
        {Object.keys(CHANGES).filter(change => possible[change]).map(change => (
          <Action key={change} title={CHANGES[change].title} lead={changeCopy(change, view.status).lead}>
            <button type="button" className={CHANGES[change].danger ? "wizard-button is-compact destructive" : "wizard-button"} data-request-change={change}
              disabled={view.sending || form !== null} onClick={() => actions.startChange(change)}>{CHANGES[change].button}</button>
          </Action>
        ))}
        <p className="project-themes__hint">{COPY.only}</p>
      </section>
      {data.history?.length ? <History entries={data.history} total={data.history_total} /> : null}
    </>
  );
}

export function ProjectRequest({ store, actions }) {
  const { key, view, form, problem } = useStoreSelector(store, selectState);
  const heading = useRef(null), root = useRef(null);
  // The question is drawn on the page body, which is known once this is mounted.
  const [body, setBody] = useState(null);
  useEffect(() => { if (root.current) setBody(root.current.ownerDocument.body); }, [key]);
  useEffect(() => { if (key) focusElement(heading.current); }, [key]);
  return (
    <section className="project-themes" aria-label={COPY.kind} ref={root} data-request-page={key ?? "none"}>
      <header className="project-themes__header">
        <button type="button" className="project-themes__back" data-request-back onClick={actions.close}>{`← ${COPY.back}`}</button>
        <h1 tabIndex={-1} ref={heading}>{view?.title || COPY.kind}</h1>
        <p className="project-themes__lead">{[COPY.kind, REQUEST_STATES[view?.status]].filter(Boolean).join(" · ")}</p>
      </header>
      {view?.data ? <Body key={key} view={view} form={form} problem={problem} actions={actions} />
        : !view ? <p className="project-themes__status">{COPY.gone}</p>
        : view.error || !view.reading ? <Failure>{view.error || COPY.gone}{" "}<button type="button" className="wizard-button" data-request-again onClick={actions.readAgain}>{COPY.retry}</button></Failure>
          : <p className="project-themes__status" role="status">{COPY.loading}</p>}
      {body && view?.data && CHANGES[form] ? createPortal(<ChangeDialog change={form} view={view} problem={problem} actions={actions} />, body) : null}
    </section>
  );
}
