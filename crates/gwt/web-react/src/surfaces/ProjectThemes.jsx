import { SheetClose } from "../components/SheetClose.jsx";
import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { createFocusTrap } from "../hosts/createFocusTrap.js";
import { focusElement } from "../hosts/focus.js";
import { TaskMark } from "../components/TaskMark.jsx";

// One theme of a project (Issue #7643, SPEC #7007 T-025), opened from the
// Tasks screen, which lists the themes. The store carries the view the host
// derived; every row is one click target that opens that task.
const selectView = state => state;

const plural = (count, word) => `${count} ${word}${count === 1 ? "" : "s"}`;

// Every string this surface shows.
const COPY = {
  title: "Theme",
  status: { in_progress: "In progress", almost_done: "Almost done", stopped: "Stopped", finished: "Finished" },
  loading: "Loading the theme…",
  gone: "This theme is not open any more.",
  retry: "Try again",
  truncated: "This repository has more open issues than one read covers. Only themes among the most recently updated issues are listed.",
  progress: ({ total, completed, completedToday }) => `${plural(total, "task")} under it · ${completed} completed${completedToday ? `, ${completedToday} of them today` : ""} · ${Math.max(0, total - completed)} left`,
  back: "Tasks",
  kind: total => `Theme · ${plural(total, "task")} under it`,
  github: number => `This theme is a GitHub Issue: #${number}`,
  openGithub: "Open on GitHub",
  about: "About this theme",
  edit: "Edit description and conditions",
  doneWhen: "Done when",
  doneWhenDefault: "Every task under it is completed.",
  evidence: text => `Shown by: ${text}`,
  purposeField: "What this theme is for",
  doneWhenField: "Done when (one condition per line)",
  save: "Save",
  saving: "Saving…",
  stopped: at => `Stopped${at ? ` on ${formatDate(at)}` : ""}. Its waiting tasks left the queue.`,
  restart: "Start again",
  restarting: "Starting…",
  finished: at => `The Project Manager found every condition met${at ? ` on ${formatDate(at)}` : ""}.`,
  unfinished: "Not finished yet",
  reopened: at => `Put back to “not finished”${at ? ` on ${formatDate(at)}` : ""}:`,
  reopenedNext: "The Project Manager adds the work that is missing.",
  origin: "Source of this theme",
  recorded: at => `Recorded automatically from the conversation on Home${at ? ` on ${formatDate(at)}` : ""}. What was asked or decided later is added to the GitHub Issue.`,
  openConversation: "Show in conversation",
  noSummary: "This theme has no description.",
  progressTitle: "Progress",
  issues: "Tasks under this theme",
  issuesPartial: (shown, total) => `Showing the first ${shown} of ${total} tasks. Open the theme on GitHub to see the rest.`,
  noIssues: "No tasks sit under this theme yet. The PM adds them as the work is planned.",
  issueOpen: "Open",
  issueCompleted: "Completed",
  otherRepository: "In another repository — opens on GitHub",
  actions: "Theme actions",
  askTitle: "Talk about this theme",
  askLead: "Opens the conversation with this theme named in your message. Nothing is sent yet.",
  askButton: "Ask the Project Manager",
  stopTitle: "Stop this theme",
  stopAgainLead: "The last stop was not finished, so tasks of this theme may still wait in the queue. Stop it again to take them out.",
  stopLead: "Its waiting tasks leave the queue, and the Project Manager brings the running ones to a clean end. Everything stays, and you can start it again.",
  stopButton: "Stop theme…",
  stopDialogTitle: "Stop this theme?",
  stopDialogBody: title => `The tasks of "${title}" that are waiting leave this computer's queue. Tasks that are running go on until the Project Manager brings them to a clean end.`,
  stopDialogUndo: "The tasks and their records stay. Start the theme again to put the waiting tasks back.",
  stopConfirm: "Stop theme",
  stopping: "Stopping…",
  unfinishedDialogTitle: "What is still missing?",
  unfinishedDialogBody: "Write what is not done yet. The theme opens again, and the Project Manager adds the work that is missing.",
  unfinishedField: "What is missing",
  unfinishedConfirm: "Put it back",
  unfinishedSending: "Putting it back…",
  deleteTitle: "Delete this theme",
  deleteLead: "Deleting is the only way to correct a theme that was recorded by mistake. It closes the theme's GitHub Issue and keeps the tasks under it. Themes cannot be merged. To move a task to another theme, tell the Project Manager.",
  deleteButton: "Delete theme",
  dialogTitle: "Delete this theme?",
  dialogBody: (title, number) => `"${title}" leaves the Tasks screen: GitHub Issue #${number} is closed on GitHub as not planned.`,
  dialogImpact: total => `${total === 1 ? "The 1 task" : `The ${total} tasks`} under it ${total === 1 ? "stays as it is" : "stay as they are"}.`,
  dialogUndo: "Nothing is erased. Reopen the Issue on GitHub to bring the theme back.",
  deleting: "Deleting…",
  cancel: "Cancel",
};

// The day a theme was recorded, in the viewer's locale; an unreadable time
// shows as it was given.
function formatDate(value) {
  const at = new Date(value);
  return Number.isNaN(at.getTime()) ? value : at.toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });
}

function Progress({ theme }) {
  return (
    <div
      className="project-themes__bar"
      role="progressbar"
      aria-label={COPY.progress(theme)}
      aria-valuemin={0}
      aria-valuemax={theme.total}
      aria-valuenow={theme.completed}
    >
      <i style={{ width: `${theme.percent}%` }} />
    </div>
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
        <button type="button" disabled={view.changing} onClick={actions.cancelChange}>{COPY.cancel}</button>
        <button type="submit" className="project-themes__primary" disabled={view.changing || !purpose.trim()}>{view.changing ? COPY.saving : COPY.save}</button>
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
      {status === "stopped" ? <button type="button" data-theme-restart disabled={view.changing} onClick={() => actions.confirmChange("restart")}>
        {view.changing ? COPY.restarting : COPY.restart}</button> : null}
      {status === "finished" ? <button type="button" data-theme-unfinished onClick={() => actions.startChange("unfinished")}>{COPY.unfinished}</button> : null}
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
        <h1 tabIndex={-1} ref={headingRef}>{`${theme.title} (#${theme.number})`}</h1>
        <p className="project-themes__lead">{COPY.kind(theme.total)}</p>
        <p className="project-themes__meta">
          {COPY.github(theme.number)}{" "}
          <a href={theme.url} target="_blank" rel="noopener noreferrer">{COPY.openGithub}</a>
        </p>
      </header>
      {view.error ? <p className="project-themes__error" role="alert">{view.error}</p> : null}
      <section className="project-themes__group">
        <h2>{COPY.about}</h2>
        {view.change === "describe" ? <EditWords view={view} theme={theme} actions={actions} /> : (
          <>
            <p className="project-themes__purpose">{theme.purpose || COPY.noSummary}</p>
            <DoneWhen theme={theme} />
            {ended ? null : <div className="project-themes__actions"><button type="button" data-theme-edit-open onClick={() => actions.startChange("describe")}>{COPY.edit}</button></div>}
          </>
        )}
        <Ending view={view} theme={theme} actions={actions} />
        <div className="project-themes__progress">
          <div className="project-themes__row-text">
            <span className="project-themes__row-title">{COPY.progressTitle}</span>
            <span className="project-themes__meta">{COPY.progress(theme)}</span>
            <Progress theme={theme} />
          </div>
          <Badge status={theme.status} />
        </div>
      </section>
      {theme.recordedFrom ? (
        <section className="project-themes__group" data-theme-origin>
          <h2>{COPY.origin}</h2>
          <div className="project-themes__progress">
            <div className="project-themes__row-text">
              <span className="project-themes__meta">{COPY.recorded(theme.recordedFrom.recordedAt)}</span>
            </div>
            <button type="button" data-theme-conversation onClick={() => actions.openConversation(theme.recordedFrom)}>
              {COPY.openConversation}
            </button>
          </div>
        </section>
      ) : null}
      <section className="project-themes__group">
        <h2>{COPY.issues}</h2>
        <ul className="project-themes__list" data-theme-issues>
          {theme.issues.map(issue => {
            const now = issue.completed ? null : view.states[issue.number];
            const text = (
              <>
                {now ? <TaskMark state={now.mark} /> : null}
                <span className="project-themes__row-text">
                  <span className="project-themes__row-title">{`${issue.title} (#${issue.number})`}</span>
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
        </ul>
        {theme.issues.length ? null : <p className="project-themes__hint" data-theme-no-issues>{COPY.noIssues}</p>}
        {theme.total > theme.issues.length ? <p className="project-themes__hint">{COPY.issuesPartial(theme.issues.length, theme.total)}</p> : null}
      </section>
      <section className="project-themes__group">
        <h2>{COPY.actions}</h2>
        {actions.askProjectManager ? (
          <Action title={COPY.askTitle} lead={COPY.askLead}>
            <button type="button" data-theme-ask onClick={() => actions.askProjectManager(theme)}>{COPY.askButton}</button>
          </Action>
        ) : null}
        {ended && !stopHalfDone ? null : (
          <>
            <Action title={COPY.stopTitle} lead={stopHalfDone ? COPY.stopAgainLead : COPY.stopLead}>
              <button type="button" data-theme-stop disabled={view.changing} onClick={() => actions.startChange("stop")}>{COPY.stopButton}</button>
            </Action>
            {ended ? null : (
              <Action title={COPY.deleteTitle} lead={COPY.deleteLead}>
                <button type="button" className="project-themes__danger" data-theme-delete disabled={view.changing} onClick={() => actions.askDelete(theme.number)}>{COPY.deleteButton}</button>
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
            {view.error ? <div className="project-themes__actions"><button type="button" data-themes-refresh disabled={view.loading} onClick={actions.reload}>{COPY.retry}</button></div> : null}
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
