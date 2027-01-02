import { SheetClose } from "../components/SheetClose.jsx";
import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { createFocusTrap } from "../hosts/createFocusTrap.js";
import { focusElement } from "../hosts/focus.js";
import { MovingRows } from "../components/MovingRows.jsx";
import { Cells } from "../components/Pixel.jsx";
import { ThemeKind } from "../components/ThemeKind.jsx";
import { TaskMark } from "../components/TaskMark.jsx";
import { dateOf } from "../../../web/time-format.js";
import { say } from "../../../web/say.js";

// One theme of a project (Issue #7643, SPEC #7007 T-025), opened from the
// Tasks screen, which lists the themes. The store carries the view the host
// derived; every row is one click target that opens that task.
const selectView = state => state;

// How many of the tasks are finished, and how many of them today.
function progressOf({ total, completed, completedToday }) {
  const left = Math.max(0, total - completed);
  if (!total) return say`No tasks yet`;
  if (total === 1) return completedToday ? say`${completed} of 1 task finished, ${completedToday} of them today · ${left} left` : say`${completed} of 1 task finished · ${left} left`;
  return completedToday ? say`${completed} of ${total} tasks finished, ${completedToday} of them today · ${left} left` : say`${completed} of ${total} tasks finished · ${left} left`;
}

// Every string this surface shows.
const COPY = {
  title: say`Theme`,
  status: { in_progress: say`In progress`, almost_done: say`Almost done`, stopped: say`Stopped`, finished: say`Finished` },
  loading: say`Loading the theme…`,
  gone: say`This theme is not open any more.`,
  retry: say`Try again`,
  truncated: say`This repository has more open issues than one read covers. Only themes among the most recently updated issues are listed.`,
  progress: progressOf,
  back: say`Tasks`,
  github: number => say`On GitHub: Issue #${number}`,
  about: say`Why`,
  edit: say`Edit`,
  doneWhen: say`Done when`,
  doneWhenDefault: say`Every task under it is finished.`,
  evidence: text => say`Shown by: ${text}`,
  purposeField: say`What this theme is for`,
  doneWhenField: say`Done when (one condition per line)`,
  save: say`Save`,
  saving: say`Saving…`,
  stopped: at => at ? say`Stopped on ${formatDate(at)}. Its waiting tasks left the queue.` : say`Stopped. Its waiting tasks left the queue.`,
  restart: say`Start again`,
  restarting: say`Starting…`,
  finished: at => at ? say`The Project Manager found every condition met on ${formatDate(at)}.` : say`The Project Manager found every condition met.`,
  unfinished: say`Not finished yet`,
  reopened: at => at ? say`Put back to “not finished” on ${formatDate(at)}:` : say`Put back to “not finished”:`,
  reopenedNext: say`The Project Manager adds the work that is missing.`,
  recorded: at => at ? say`The PM made this theme from your conversation on ${formatDate(at)}.` : say`The PM made this theme from your conversation.`,
  openConversation: say`Show it`,
  noSummary: say`This theme has no description.`,
  issues: say`Tasks`,
  issuesPartial: (shown, total) => say`Showing the first ${shown} of ${total} tasks. Open the theme on GitHub to see the rest.`,
  noIssues: say`No tasks sit under this theme yet. The PM adds them as the work is planned.`,
  issueOpen: say`Open##state`,
  issueCompleted: say`Finished`,
  otherRepository: say`In another repository — opens on GitHub`,
  actions: say`Theme actions`,
  askTitle: say`Talk about this theme`,
  askLead: say`Opens the conversation with this theme named in your message. Nothing is sent yet.`,
  askButton: say`Ask the Project Manager`,
  stopTitle: say`Stop this theme`,
  stopAgainLead: say`The last stop was not finished, so tasks of this theme may still wait in the queue. Stop it again to take them out.`,
  stopLead: say`Its waiting tasks leave the queue, and the Project Manager brings the running ones to a clean end. Everything stays, and you can start it again.`,
  stopButton: say`Stop theme…`,
  stopDialogTitle: say`Stop this theme?`,
  stopDialogBody: title => say`The tasks of "${title}" that are waiting leave this computer's queue. Tasks that are running go on until the Project Manager brings them to a clean end.`,
  stopDialogUndo: say`The tasks and their records stay. Start the theme again to put the waiting tasks back.`,
  stopConfirm: say`Stop theme`,
  stopping: say`Stopping…`,
  unfinishedDialogTitle: say`What is still missing?`,
  unfinishedDialogBody: say`Write what is not done yet. The theme opens again, and the Project Manager adds the work that is missing.`,
  unfinishedField: say`What is missing`,
  unfinishedConfirm: say`Put it back`,
  unfinishedSending: say`Putting it back…`,
  deleteTitle: say`Delete this theme`,
  deleteLead: say`Deleting is the only way to correct a theme that was recorded by mistake. It closes the theme's GitHub Issue and keeps the tasks under it. Themes cannot be merged. To move a task to another theme, tell the Project Manager.`,
  deleteButton: say`Delete theme`,
  dialogTitle: say`Delete this theme?`,
  dialogBody: (title, number) => say`"${title}" leaves the Tasks screen: GitHub Issue #${number} is closed on GitHub as not planned.`,
  dialogImpact: total => total === 1 ? say`The 1 task under it stays as it is.` : say`The ${total} tasks under it stay as they are.`,
  dialogUndo: say`Nothing is erased. Reopen the Issue on GitHub to bring the theme back.`,
  deleting: say`Deleting…`,
  cancel: say`Cancel`,
};

// The day a theme was recorded; an unreadable time shows as it was given.
const formatDate = value => dateOf(value) || value;

function Progress({ theme }) {
  return (
    <span className="project-themes__gauge" role="progressbar" aria-label={COPY.progress(theme)}
      aria-valuemin={0} aria-valuemax={theme.total} aria-valuenow={theme.completed}>
      <Cells full={theme.completed} of={theme.total} />
    </span>
  );
}

function Badge({ status }) {
  return <span className="project-themes__badge" data-status={status}>{COPY.status[status]}</span>;
}

// The description and the conditions as text. What was shown goes with them, so
// words changed elsewhere meanwhile are not overwritten.
function EditWords({ view, theme, actions }) {
  const [previous] = useState({ purpose: theme.purpose, done_when: theme.doneWhen });
  const [purpose, setPurpose] = useState(theme.purpose);
  const [conditions, setConditions] = useState(theme.doneWhen.join("\n"));
  const first = useRef(null);
  useEffect(() => { focusElement(first.current); }, []);
  const save = event => {
    event.preventDefault();
    const doneWhen = conditions.split("\n").map(line => line.trim()).filter(Boolean);
    actions.confirmChange("describe", { words: { purpose: purpose.trim(), done_when: doneWhen }, previous });
  };
  return (
    <form className="project-themes__form" data-theme-edit onSubmit={save}>
      <label><span>{COPY.purposeField}</span>
        <textarea ref={first} rows={3} value={purpose} onChange={event => setPurpose(event.target.value)} /></label>
      <label><span>{COPY.doneWhenField}</span>
        <textarea rows={4} value={conditions} onChange={event => setConditions(event.target.value)} /></label>
      {view.changeError ? <p className="project-themes__error" role="alert">{view.changeError}</p> : null}
      <div className="project-themes__actions">
        <button type="button" className="wizard-button" disabled={view.changing} onClick={actions.cancelChange}>{COPY.cancel}</button>
        <button type="submit" className="wizard-button primary" disabled={view.changing || !purpose.trim()}>{view.changing ? COPY.saving : COPY.save}</button>
      </div>
    </form>
  );
}

function DoneWhen({ theme }) {
  const met = new Map((theme.state?.met || []).map(item => [item.condition, item.evidence]));
  return (
    <>
      <h2>{COPY.doneWhen}</h2>
      <ul className="project-themes__conditions" data-theme-conditions>
        {(theme.doneWhen.length ? theme.doneWhen : [COPY.doneWhenDefault]).map(condition => (
          <li key={condition} data-met={theme.status === "finished" || undefined}>
            <span>{condition}</span>
            {met.has(condition) ? <small className="project-themes__meta">{COPY.evidence(met.get(condition))}</small> : null}
          </li>
        ))}
      </ul>
    </>
  );
}

// How the theme ended, or why it is open again.
function Ending({ view, theme, actions }) {
  const { state, status } = theme;
  if (!state) return null;
  const failed = view.changeError && view.change === "restart";
  return (
    <div className="project-themes__progress" data-theme-state={state.kind}>
      <div className="project-themes__row-text">
        {status === "stopped" ? <span>{COPY.stopped(state.at)}</span>
          : status === "finished" ? <span>{COPY.finished(state.at)}</span>
            : <><span>{COPY.reopened(state.at)}</span><q>{state.why}</q><span className="project-themes__meta">{COPY.reopenedNext}</span></>}
        {failed ? <span className="project-themes__error" role="alert">{view.changeError}</span> : null}
      </div>
      {status === "stopped" ? <button type="button" className="wizard-button" data-theme-restart disabled={view.changing} onClick={() => actions.confirmChange("restart")}>
        {view.changing ? COPY.restarting : COPY.restart}</button> : null}
      {status === "finished" ? <button type="button" className="wizard-button" data-theme-unfinished onClick={() => actions.startChange("unfinished")}>{COPY.unfinished}</button> : null}
    </div>
  );
}

export function Action({ title, lead, children }) {
  return (
    <div className="project-themes__progress">
      <div className="project-themes__row-text">
        <span className="project-themes__row-title">{title}</span>
        <span className="project-themes__meta">{lead}</span>
      </div>
      {children}
    </div>
  );
}

function ThemeDetail({ view, theme, actions, headingRef }) {
  const ended = theme.status === "stopped" || theme.status === "finished";
  const stopHalfDone = theme.status === "stopped" && view.stopRefused === theme.number;
  return (
    <>
      <header className="project-themes__header">
        <button type="button" className="project-themes__back" data-themes-back onClick={actions.closeTheme}>{`← ${COPY.back}`}</button>
        <div><ThemeKind /></div>
        <h1 tabIndex={-1} ref={headingRef}>{theme.title}</h1>
        <p className="project-themes__made">
          {theme.recordedFrom ? <span data-theme-origin>{COPY.recorded(theme.recordedFrom.recordedAt)}{" "}
            <button type="button" className="text-button" data-theme-conversation onClick={() => actions.openConversation(theme.recordedFrom)}>{COPY.openConversation}</button></span> : null}
          <a href={theme.url} target="_blank" rel="noopener noreferrer">{COPY.github(theme.number)}</a>
        </p>
      </header>
      {view.error ? <p className="project-themes__error" role="alert">{view.error}</p> : null}
      <section className="project-themes__group">
        <h2>{COPY.about}</h2>
        {view.change === "describe" ? <EditWords view={view} theme={theme} actions={actions} /> : (
          <>
            <p className="project-themes__purpose">{theme.purpose || COPY.noSummary}</p>
            <DoneWhen theme={theme} />
            {ended ? null : <div className="project-themes__actions"><button type="button" className="wizard-button" data-theme-edit-open onClick={() => actions.startChange("describe")}>{COPY.edit}</button></div>}
          </>
        )}
        <Ending view={view} theme={theme} actions={actions} />
      </section>
      <section className="project-themes__group">
        <div className="project-themes__tasks"><h2>{COPY.issues}</h2>
          <div data-theme-progress>{theme.total ? <Progress theme={theme} /> : null}<span className="project-themes__meta">{COPY.progress(theme)}</span>{theme.total || theme.state ? <Badge status={theme.status} /> : null}</div></div>
        <MovingRows as="ul" order={theme.issues.map(issue => issue.number).join()} className="project-themes__list" data-theme-issues>
          {theme.issues.map(issue => {
            const now = issue.completed ? null : view.states[issue.number];
            const text = (
              <>
                {now ? <TaskMark state={now.mark} /> : null}
                <span className="project-themes__row-text">
                  <span className="project-themes__row-title"><span className="knowledge-row-number">{`#${issue.number}`}</span>{issue.title}</span>
                  {issue.inRepository ? null : <span className="project-themes__meta">{COPY.otherRepository}</span>}
                  {now?.reason ? <span className="project-themes__meta" data-theme-issue-reason data-failed={now.failed || undefined}>{now.reason}</span> : null}
                </span>
                {/* The same words as the task's row on the Tasks screen. */}
                {now ? <span className="task-row__state" title={now.help}>{now.state}</span> : (
                  <span className="project-themes__badge" data-status={issue.completed ? "completed" : "open"}>
                    {issue.completed ? COPY.issueCompleted : COPY.issueOpen}
                  </span>
                )}
                <span className="project-themes__chevron" aria-hidden="true">›</span>
              </>
            );
            return (
              <li key={issue.url || issue.number}>
                {issue.inRepository ? (
                  <button type="button" className="project-themes__row" data-theme-issue={issue.number} onClick={() => actions.openIssue(issue.number)}>{text}</button>
                ) : (
                  <a className="project-themes__row" data-theme-issue={issue.number} href={issue.url} target="_blank" rel="noopener noreferrer">{text}</a>
                )}
              </li>
            );
          })}
        </MovingRows>
        {theme.issues.length ? null : <p className="project-themes__hint" data-theme-no-issues>{COPY.noIssues}</p>}
        {theme.total > theme.issues.length ? <p className="project-themes__hint">{COPY.issuesPartial(theme.issues.length, theme.total)}</p> : null}
      </section>
      <section className="project-themes__group">
        <h2>{COPY.actions}</h2>
        {actions.askProjectManager ? (
          <Action title={COPY.askTitle} lead={COPY.askLead}>
            <button type="button" className="wizard-button" data-theme-ask onClick={() => actions.askProjectManager(theme)}>{COPY.askButton}</button>
          </Action>
        ) : null}
        {ended && !stopHalfDone ? null : (
          <>
            <Action title={COPY.stopTitle} lead={stopHalfDone ? COPY.stopAgainLead : COPY.stopLead}>
              <button type="button" className="wizard-button" data-theme-stop disabled={view.changing} onClick={() => actions.startChange("stop")}>{COPY.stopButton}</button>
            </Action>
            {ended ? null : (
              <Action title={COPY.deleteTitle} lead={COPY.deleteLead}>
                <button type="button" className="wizard-button is-compact destructive" data-theme-delete disabled={view.changing} onClick={() => actions.askDelete(theme.number)}>{COPY.deleteButton}</button>
              </Action>
            )}
          </>
        )}
      </section>
      {view.truncated ? <p className="project-themes__hint">{COPY.truncated}</p> : null}
    </>
  );
}

// A question over the page. Escape and the first button leave everything as it
// is, and the focus goes back to the button that opened it.
export function Dialog({ id, title, error, busy, confirm, disabled, danger, focusFirst = "[data-dialog-cancel]", onCancel, onConfirm, children, ...marks }) {
  const ref = useRef(null);
  const cancel = useRef(onCancel);
  cancel.current = onCancel;
  useEffect(() => {
    const { ownerDocument: document } = ref.current;
    const opener = document.activeElement;
    focusElement(ref.current.querySelector(focusFirst));
    const onKeyDown = event => { if (event.key === "Escape") cancel.current(); };
    document.addEventListener("keydown", onKeyDown);
    const release = createFocusTrap(ref.current, { document });
    return () => {
      release();
      document.removeEventListener("keydown", onKeyDown);
      focusElement(opener);
    };
  }, []);
  return (
    <div className="modal-backdrop open" {...marks}>
      <div className="modal-shell" role="dialog" aria-modal="true" aria-labelledby={id} ref={ref}>
        <div className="modal-header"><h2 id={id}>{title}</h2><SheetClose disabled={busy} onClose={onCancel} /></div>
        <div className="modal-body">
          {children}
          {error ? <p className="project-themes__error" role="alert">{error}</p> : null}
        </div>
        <div className="modal-footer">
          <button type="button" className="wizard-button" data-dialog-cancel disabled={busy} onClick={onCancel}>{COPY.cancel}</button>
          <button type="button" className={`wizard-button ${danger ? "destructive" : "primary"}`} data-dialog-confirm disabled={busy || disabled} onClick={onConfirm}>{confirm}</button>
        </div>
      </div>
    </div>
  );
}

function StopDialog({ view, theme, actions }) {
  return (
    <Dialog id="project-themes-stop-title" title={COPY.stopDialogTitle} error={view.changeError} busy={view.changing} danger data-theme-stop-dialog
      confirm={view.changing ? COPY.stopping : COPY.stopConfirm} onCancel={actions.cancelChange} onConfirm={() => actions.confirmChange("stop")}>
      <p>{COPY.stopDialogBody(theme.title)}</p>
      <p>{COPY.stopDialogUndo}</p>
    </Dialog>
  );
}

function UnfinishedDialog({ view, actions }) {
  const [why, setWhy] = useState("");
  return (
    <Dialog id="project-themes-unfinished-title" title={COPY.unfinishedDialogTitle} error={view.changeError} busy={view.changing} disabled={!why.trim()}
      focusFirst="textarea" data-theme-unfinished-dialog confirm={view.changing ? COPY.unfinishedSending : COPY.unfinishedConfirm}
      onCancel={actions.cancelChange} onConfirm={() => actions.confirmChange("unfinished", { why: why.trim() })}>
      <p>{COPY.unfinishedDialogBody}</p>
      <label className="project-themes__field"><span>{COPY.unfinishedField}</span>
        <textarea rows={3} value={why} onChange={event => setWhy(event.target.value)} /></label>
    </Dialog>
  );
}

export function ProjectThemes({ store, actions }) {
  const view = useStoreSelector(store, selectView);
  const rootRef = useRef(null);
  const headingRef = useRef(null);
  const theme = view.themes.find(candidate => candidate.number === view.selected) ?? null;
  const dialogTheme = view.dialog ? view.themes.find(candidate => candidate.number === view.dialog.number) ?? null : null;
  // The dialogs are drawn on the page body, which is known once this is mounted.
  const [body, setBody] = useState(null);
  useEffect(() => setBody(rootRef.current.ownerDocument.body), []);

  // Moving between the list and a theme puts the reader at the new heading.
  const moved = useRef(false);
  useEffect(() => {
    if (moved.current) focusElement(headingRef.current);
    moved.current = true;
  }, [view.selected]);

  return (
    <section className="project-themes" aria-label={COPY.title} ref={rootRef} data-themes-view={theme ? "theme" : "none"}>
      {theme
        ? <ThemeDetail key={theme.number} view={view} theme={theme} actions={actions} headingRef={headingRef} />
        : (
          <>
            <button type="button" className="project-themes__back" data-themes-back onClick={actions.closeTheme}>{`← ${COPY.back}`}</button>
            {view.error ? <p className="project-themes__error" role="alert">{view.error}</p>
              : <p className="project-themes__status" aria-live="polite">{view.loading || !view.loaded ? COPY.loading : COPY.gone}</p>}
            {view.error ? <div className="project-themes__actions"><button type="button" className="wizard-button" data-themes-refresh disabled={view.loading} onClick={actions.reload}>{COPY.retry}</button></div> : null}
          </>
        )}
      {body && dialogTheme ? createPortal(
        <Dialog id="project-themes-delete-title" title={COPY.dialogTitle} error={view.deleteError} busy={view.deleting} danger data-theme-delete-dialog
          confirm={view.deleting ? COPY.deleting : COPY.deleteButton} onCancel={actions.cancelDelete} onConfirm={actions.confirmDelete}>
          <p>{COPY.dialogBody(dialogTheme.title, dialogTheme.number)}</p>
          <p data-theme-delete-impact>{COPY.dialogImpact(dialogTheme.total)}</p>
          <p data-theme-delete-undo>{COPY.dialogUndo}</p>
        </Dialog>, body) : null}
      {body && theme && view.change === "stop" ? createPortal(<StopDialog view={view} theme={theme} actions={actions} />, body) : null}
      {body && theme && view.change === "unfinished" ? createPortal(<UnfinishedDialog view={view} actions={actions} />, body) : null}
    </section>
  );
}
