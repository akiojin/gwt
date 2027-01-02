import { SheetClose } from "../components/SheetClose.jsx";
import { useEffect, useId, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { createFocusTrap } from "../hosts/createFocusTrap.js";
import { focusElement } from "../hosts/focus.js";
import { useAwaitedAnswer } from "../hosts/useAwaitedAnswer.js";
import { SwitchWait, waitingProps } from "../components/SwitchWait.jsx";
import { ProjectExecutionStatus } from "./ProjectExecutionStatus.jsx";
import { say } from "../../../web/say.js";

// Issue #7728: the one project stop/start (design items 56, 179 and 191).
// Stopping halts Issues assignment and the Project Manager patrol together;
// agents already working finish their current work (Stop pending) and the
// project then settles as Stopped. Until then Keep running takes the stop back
// (owner decision of 2026-12-26). The Hub project list and Settings mount this
// same surface, so both show the same confirmation and send the same operation.

const COPY = {
  unknown: say`Unknown`,
  running: say`Running`,
  pmOnly: say`Only the PM runs`,
  tasksOnly: say`Running without the PM`,
  stopped: say`Stopped`,
  stopPending: agents => agents === 1 ? say`Stop pending · 1 agent finishing` : say`Stop pending · ${agents} agents finishing`,
  stop: say`Stop…`,
  start: say`Start`,
  resume: say`Keep running`,
  dialogTitle: say`Stop this project?`,
  dialogBody: say`New assignments and the Project Manager patrol stop now.`,
  cancel: say`Cancel`,
  confirm: say`Stop project`,
  ways: {
    label: say`What becomes of the work`,
    finish: [say`Let the agents finish first`, say`Each one ends the task it is on. Until then, Keep running takes the stop back.`],
    now: [say`Stop everything now`, say`Commands that run are stopped too, and changes not recorded stay in their folders. Each task goes back to the front of the queue.`],
  },
  noticeTitle: say`Run automatically?`,
  noticeBody: say`From this start on, agents in this project work through the queued issues without asking you first. A task starts only while GitHub protects the base branch with at least one required check, and a pull request merges only when those checks allow it. When gwt itself has a problem, it files a short report in gwt's public GitHub repository without asking, and leaves out any text that you or an agent wrote. To have them ask you again, turn off "Work without asking" in Project settings. gwt tells you this once per project.`,
  noticeConfirm: say`Start`,
};

// `autonomy` carries the runtime inputs: { monitor_enabled, pm_paused, active_agents },
// `snapshot`, the message of gwt they were read from where it is not this object,
// and `start_notice` while the next Start also turns automatic work on. Start then
// says so once before it sends anything.
export function projectAutonomyState(autonomy) {
  if (!autonomy || typeof autonomy.monitor_enabled !== "boolean" || typeof autonomy.pm_paused !== "boolean") {
    return { state: "unknown", label: COPY.unknown };
  }
  if (autonomy.monitor_enabled && !autonomy.pm_paused) return { state: "running", label: COPY.running };
  // Only one half runs (an older saved state). Start brings both up, Stop both down.
  if (autonomy.monitor_enabled || !autonomy.pm_paused) return { state: "partial", label: autonomy.monitor_enabled ? COPY.tasksOnly : COPY.pmOnly };
  const agents = Number.isSafeInteger(autonomy.active_agents) ? autonomy.active_agents : 0;
  if (agents > 0) return { state: "stop_pending", label: COPY.stopPending(agents) };
  return { state: "stopped", label: COPY.stopped };
}

const SWITCHES = { running: "stop", stop_pending: "resume" };

// One stop/start and its wait, for the controls that stand together: what to
// draw, whether a press waits for gwt, and the operation itself. The Project
// Manager answers first and the tasks after it; a half is not the answer.
export function useProjectRun({ autonomy, onSetRunning }) {
  const [shown, waiting, press] = useAwaitedAnswer(autonomy, autonomy?.snapshot ?? autonomy);
  return { autonomy: shown, waiting, setRunning(running, ...how) {
    const pmMoves = autonomy?.pm_paused === running;
    press(onSetRunning?.(running, ...how), pmMoves ? next => next?.pm_paused === !running && next.monitor_enabled === !running : undefined);
  } };
}

// The way back beside the words that say what still finishes.
export function KeepRunning({ run: { autonomy, waiting, setRunning } }) {
  if (projectAutonomyState(autonomy).state !== "stop_pending") return null;
  return <button type="button" className="task-link" data-action="keep-running" {...waitingProps(waiting)}
    onClick={() => { if (!waiting) setRunning(true); }}>{COPY.resume}</button>;
}

// `switchLabel` draws the one operation that fits the state as a switch; the
// forced stops stay buttons, because each names the work it ends. `showState`
// puts the state in words beside the switch, and the way back from a stop.
// `run` is the `useProjectRun` of a screen that has more than one control.
export function ProjectAutonomy({ run, projectTitle = "", switchLabel = "", showState = false, execution = null, ...inputs }) {
  const own = useProjectRun(inputs);
  const shared = run ?? own, { autonomy, waiting, setRunning } = shared;
  const view = projectAutonomyState(autonomy);
  const rootRef = useRef(null);
  const actionRef = useRef(null);
  const dialogRef = useRef(null);
  const titleId = useId();
  const bodyId = useId();
  const [confirming, setConfirming] = useState(false);
  const [noticing, setNoticing] = useState(false);
  const [way, setWay] = useState("finish");
  const drain = view.state === "stop_pending" ? autonomy.drain : null;
  const deadline = drain?.deadline_ms;
  const [elapsed, setElapsed] = useState(null);
  useEffect(() => {
    if (!Number.isSafeInteger(deadline) || deadline <= Date.now()) return undefined;
    const timer = setTimeout(() => setElapsed(deadline), deadline - Date.now());
    return () => clearTimeout(timer);
  }, [deadline]);
  const overdue = drain && (elapsed === deadline || Date.now() >= deadline);
  const targets = overdue ? drain.targets : [];
  const work = target => `#${target.issue_number} · ${target.window_id || say`Launching`}`;
  const details = targets.map(work);
  if (overdue) {
    for (const issue of drain.unbound_issues ?? []) details.push(say`#${issue} · Agent identity unverified`);
  }
  const force = confirming?.target;
  const current = force && deadline === confirming.deadline_ms &&
    targets.some(target => JSON.stringify(target) === JSON.stringify(force));
  // The dialog is drawn on the page body, which is known once this is mounted.
  const [body, setBody] = useState(null);
  useEffect(() => setBody(rootRef.current.ownerDocument.body), []);
  const stoppable = view.state === "running" || view.state === "partial";
  const startable = view.state === "stopped" || view.state === "partial";
  const notice = noticing && startable && autonomy.start_notice === true;
  const dialogOpen = Boolean(body && (notice || (force ? current : confirming && stoppable)));
  useEffect(() => {
    if (confirming && !(force ? current : stoppable)) setConfirming(false);
  }, [confirming, force, current, stoppable]);
  useEffect(() => {
    if (noticing && !notice) setNoticing(false);
  }, [noticing, notice]);
  const close = () => { setConfirming(false); setNoticing(false); };

  useEffect(() => {
    if (!dialogOpen) return undefined;
    focusElement(dialogRef.current?.querySelector("[data-project-stop-cancel]"));
    const onKeyDown = event => {
      if (event.key === "Escape") close();
    };
    const document = dialogRef.current.ownerDocument;
    document.addEventListener("keydown", onKeyDown);
    const release = createFocusTrap(dialogRef.current, { document });
    return () => {
      release();
      document.removeEventListener("keydown", onKeyDown);
      focusElement(actionRef.current);
    };
  }, [dialogOpen]);

  // The deadline only exposes the choice. A drain never restarts or kills a seat on its own.
  const actions = [];
  if (startable) {
    actions.push({ kind: "start", label: COPY.start, run: event => {
      if (autonomy.start_notice !== true) { setRunning(true); return; }
      actionRef.current = event.currentTarget;
      setNoticing(true);
    } });
  }
  if (view.state === "stop_pending") {
    // It goes on as it ran, so there is nothing new to say first.
    actions.push({ kind: "resume", label: COPY.resume, run: () => setRunning(true) });
  }
  if (stoppable) {
    actions.push({ kind: "stop", label: COPY.stop, run: event => { actionRef.current = event.currentTarget; setWay("finish"); setConfirming(true); } });
  }

  for (const target of targets) {
    actions.push({ kind: `force-stop-${target.issue_number}`, label: say`Force stop #${target.issue_number}…`,
      run: event => { actionRef.current = event.currentTarget; setConfirming({ deadline_ms: deadline, target }); } });
  }

  const main = switchLabel ? actions.find(action => action.kind === (SWITCHES[view.state] ?? "start")) : null;
  const buttons = switchLabel ? actions.filter(action => action.kind.startsWith("force-stop")) : actions;
  const overdueWork = details.length > 0 && say`Overdue · ${details.join(", ")}`;

  const control = (
    <span className="project-autonomy" ref={rootRef} data-state={view.state}>
      {switchLabel ? (
        <>
          {showState && <>
            <span className="project-autonomy__state" role="status" data-project-autonomy-state data-state={view.state}>{view.label}</span>
            <KeepRunning run={shared} />
          </>}
          <SwitchWait waiting={waiting} quiet={!showState} />
          <button type="button" role="switch" className="task-switch" aria-label={switchLabel} aria-checked={view.state === "running"}
            disabled={!main} title={view.label} data-project-autonomy-action={main?.kind} data-state={view.state} {...waitingProps(waiting)}
            onClick={event => { if (!waiting) main?.run(event); }} />
          {overdueWork && <span className="project-autonomy__state" role="status">{overdueWork}</span>}
        </>
      ) : (
        <>
          <span className="project-autonomy__state" role="status" data-project-autonomy-state data-state={view.state}>{view.label}{overdueWork && ` · ${overdueWork}`}</span>
          <SwitchWait waiting={waiting} />
        </>
      )}
      {buttons.map(action => (
        <button type="button" className="text-button plank" key={action.kind}
          data-project-autonomy-action={action.kind} {...waitingProps(waiting)} onClick={event => { if (!waiting) action.run(event); }}>
          {action.label}
        </button>
      ))}
      {dialogOpen ? createPortal(
        <div className="modal-backdrop open" {...{ [notice ? "data-project-start-dialog" : "data-project-stop-dialog"]: "" }}
          onClick={event => { if (event.target === event.currentTarget) close(); }}>
          <div className="modal-shell" role="dialog" aria-modal="true" aria-labelledby={titleId} aria-describedby={bodyId} ref={dialogRef}>
            <div className="modal-header"><h2 id={titleId}>{notice ? COPY.noticeTitle : force ? say`Force stop this agent?` : COPY.dialogTitle}</h2><SheetClose onClose={close} /></div>
            <div className="modal-body">
              {projectTitle ? <p className="project-stop-subject">{projectTitle}</p> : null}
              <p id={bodyId}>{notice ? COPY.noticeBody : force ? say`Stop ${work(force)} immediately? Unfinished work may be lost. Other agents will continue finishing their work.` : COPY.dialogBody}</p>
              {notice || force || !(autonomy.active_agents > 0) ? null : (
                <div className="account-choice account-choice__modes" role="radiogroup" aria-label={COPY.ways.label}>
                  {["finish", "now"].map(id => (
                    <label key={id} className="account-choice__mode">
                      <input type="radio" name={`${titleId}-way`} data-project-stop-way={id} value={id} checked={way === id} onChange={() => setWay(id)} />
                      <span><b>{COPY.ways[id][0]}</b> <span>{COPY.ways[id][1]}</span></span>
                    </label>
                  ))}
                </div>
              )}
            </div>
            <div className="modal-footer">
              <button type="button" className="text-button" data-project-stop-cancel onClick={close}>{COPY.cancel}</button>
              {notice ? (
                <button type="button" className="wizard-button primary" data-project-start-confirm
                  onClick={() => { close(); setRunning(true, undefined, true); }}>
                  {COPY.noticeConfirm}
                </button>
              ) : (
                <button type="button" className="wizard-button destructive" data-project-stop-confirm
                  onClick={() => { close(); setRunning(false, force ? confirming : undefined, undefined, !force && way === "now"); }}>
                  {force ? say`Force stop` : COPY.confirm}
                </button>
              )}
            </div>
          </div>
        </div>,
        body,
      ) : null}
    </span>
  );
  return execution ? <>{control}<ProjectExecutionStatus {...execution} /></> : control;
}
