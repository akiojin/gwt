import { SheetClose } from "../components/SheetClose.jsx";
import { createPortal } from "react-dom";
import { useClock } from "../hosts/useClock.js";
import { useFocusTrap } from "../hosts/useFocusTrap.js";
import { useHoverDetail } from "../hosts/useHoverDetail.js";
import { Connection, FootCount, ServerUrl } from "../components/FootParts.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { say } from "../../../web/say.js";

const selectConnected = state => state.connected;
const selectCounts = state => state.counts;
const selectStuck = state => state.stuck;
const selectMonitor = state => state.monitor;
const selectHealth = state => state.health;
const selectOwner = state => state.owner;
const DETAIL = "op-runtime-health-detail";

function Cell({ kinds = [], alert, className = "", children, ...rest }) {
  const names = [...kinds, ...(alert ? ["alert"] : [])].map(name => `op-status-strip__cell--${name}`);
  return <div className={["op-status-strip__cell", ...names, className].filter(Boolean).join(" ")} {...rest}>{children}</div>;
}

// The agents of this project by what they do now. Pressing the numbers opens
// the tasks they belong to.
function Counts({ store, onOpen }) {
  const counts = useStoreSelector(store, selectCounts), stuck = useStoreSelector(store, selectStuck);
  return (
    <button type="button" className="op-status-strip__tasks" id="op-strip-tasks" aria-label={counts.label} title={counts.label} onClick={onOpen}>
      <FootCount kind="running" mark="running" label={say`Running`} count={counts.running} title={counts.runningNote}
        valueProps={{ id: "op-strip-running", "aria-label": say`Running tasks` }} />
      <FootCount kind="waiting" mark="waiting" label={say`Needs you`} count={counts.waiting} alert={counts.waiting > 0} title={stuck}
        valueProps={{ id: "op-strip-waiting", "aria-label": say`Tasks that need you` }} />
      <FootCount kind="error" mark="error" label={say`Error`} count={counts.error} alert={counts.error > 0}
        title={say`Tasks with an error. Error notifications are counted on the notification bell.`}
        valueProps={{ id: "op-strip-error", "aria-label": say`Tasks with an error` }} />
      <FootCount kind="idle" mark="idle" label={say`Idle`} count={counts.idle} className=" op-status-strip__cell--secondary" title={say`Idle tasks`}
        valueProps={{ id: "op-strip-idle", "aria-label": say`Idle tasks` }} />
    </button>
  );
}

// How many tasks wait for the PM's decision, and how long the first one has.
// The label and the title of the button say it in a sentence.
function DecisionWaits({ waits, view, formatElapsed }) {
  useClock(view, 60_000);
  const lasted = formatElapsed(waits.since, new view.Date());
  return (
    <span className="op-status-strip__sub" id="op-strip-decision-waits" aria-hidden="true">
      {[waits.count === 1 ? say`1 waits for the PM` : say`${waits.count} wait for the PM`, lasted].filter(Boolean).join(" · ")}
    </span>
  );
}

function AutoRun({ store, view, formatElapsed, onOpen }) {
  const monitor = useStoreSelector(store, selectMonitor);
  return (
    <button type="button" id="op-strip-issue-monitor" data-state={monitor.state} aria-label={monitor.label} title={monitor.title} onClick={onOpen}
      className={`op-status-strip__cell op-status-strip__cell--issue-monitor${monitor.alert ? " op-status-strip__cell--alert" : ""}`}>
      <span className="op-status-strip__label">{say`Run automatically`}</span>
      <span className="op-status-strip__value" id="op-strip-issue-monitor-value" aria-label={say`Run automatically`}>{monitor.value}</span>
      <span className="op-status-strip__sub" id="op-strip-needs-human" hidden={!monitor.needsHuman}>{monitor.needsHuman}</span>
      {monitor.waits ? <DecisionWaits waits={monitor.waits} view={view} formatElapsed={formatElapsed} /> : null}
    </button>
  );
}

const Named = ({ part, label, value }) => (
  <span className={`${DETAIL}__${part === "chip" ? "chip" : "queue-item"}`}>
    <span className={`${DETAIL}__${part}-label`}>{label}</span>
    <span className={`${DETAIL}__${part}-value`}>{value}</span>
  </span>
);

function Process({ process, onFocus }) {
  const cells = (
    <>
      <span className={`${DETAIL}__process-role`}>{process.role}</span>
      <span className={`${DETAIL}__process-name`}>{process.name}</span>
      <span className={`${DETAIL}__process-pid`}>{process.pid}</span>
      <span className={`${DETAIL}__process-metric`}>{process.cpu}</span>
      <span className={`${DETAIL}__process-metric`}>{process.memory}</span>
    </>
  );
  const shared = { "data-heat": process.heat, "data-agent": process.agent ? "true" : undefined,
    style: process.share === null ? undefined : { "--runtime-health-cpu": `${process.share}%` } };
  return process.windowId && onFocus ? (
    <button type="button" className={`${DETAIL}__process ${DETAIL}__process--focusable`} {...shared}
      aria-label={say`Focus ${process.name} process ${process.pid}`} onClick={() => onFocus(process.windowId)}>{cells}</button>
  ) : <div className={`${DETAIL}__process`} {...shared}>{cells}</div>;
}

function LoadDetail({ health, onSort, onFocus }) {
  return (
    <>
      <div className={`${DETAIL}__summary`}>
        {health.summary.map(([label, value]) => <Named key={label} part="chip" label={label} value={value} />)}
      </div>
      <p className={`${DETAIL}__units`}>{health.units}</p>
      <div className={`${DETAIL}__queue`}>
        {health.queue.map(([label, value]) => <Named key={label} part="queue" label={label} value={value} />)}
      </div>
      <div className={`${DETAIL}__sort`} aria-label={say`Runtime process sort`}>
        {health.sorts.map(({ mode, label }) => (
          <button key={mode} type="button" className={`${DETAIL}__sort-button`} data-sort={mode} aria-pressed={mode === health.sort}
            onClick={() => onSort(mode)}>{label}</button>
        ))}
      </div>
      <div className={`${DETAIL}__process-list`} aria-label={say`Runtime processes`} data-scroll={health.scroll ? "true" : undefined}>
        {health.processes.length ? (
          <>
            <div className={`${DETAIL}__process-header`}>{[say`Role`, say`Process`, "PID", "CPU", say`Mem`].map(name => <span key={name}>{name}</span>)}</div>
            {health.processes.map(process => <Process key={process.key} process={process} onFocus={onFocus} />)}
            <div className={`${DETAIL}__process-more`}>{health.note}</div>
          </>
        ) : <div className={`${DETAIL}__empty`}>{say`No process detail`}</div>}
      </div>
    </>
  );
}

function Load({ store, body, onSort, onFocus }) {
  const health = useStoreSelector(store, selectHealth);
  const { place, anchorProps, detailProps } = useHoverDetail();
  return (
    <>
      <button type="button" className="op-status-strip__cell op-status-strip__cell--runtime-health" id="op-strip-runtime-health" data-state={health.state}
        aria-label={health.label} title={health.title} aria-expanded={Boolean(place)} aria-controls={DETAIL} {...anchorProps}>
        <span className="op-status-strip__label">{say`Load`}</span>
        <span className="op-status-strip__value" id="op-strip-runtime-health-value" aria-label={health.label}>
          <span>{health.level}</span>{health.usage ? <span className="op-status-strip__usage">{` · ${health.usage}`}</span> : null}
        </span>
      </button>
      {createPortal(
        <div className={DETAIL} id={DETAIL} role="tooltip" hidden={!place} style={place ?? undefined} {...detailProps}>
          {place && health.summary ? <LoadDetail health={health} onSort={onSort} onFocus={onFocus} /> : null}
        </div>, body)}
    </>
  );
}

// Restarting stops agents, so it is asked for once and says what it does.
function RestartDialog({ open, onCancel, onConfirm }) {
  const dialog = useFocusTrap(open);
  return (
    <div id="owner-restart-modal" className={`modal-backdrop${open ? " open" : ""}`} aria-hidden={!open}
      onClick={event => { if (event.target === event.currentTarget) onCancel(); }}
      onKeyDown={event => { if (open && event.key === "Escape") { event.preventDefault(); event.stopPropagation(); onCancel(); } }}>
      <div className="modal-shell" role="dialog" aria-modal="true" aria-labelledby="owner-restart-title" aria-describedby="owner-restart-description" tabIndex={-1} ref={dialog}>
        <div className="modal-header"><h2 id="owner-restart-title">{say`Restart unresponsive daemon?`}</h2><SheetClose onClose={onCancel} /></div>
        <div className="modal-body" id="owner-restart-description">{say`Restarting stops all agents hosted by this daemon, including agents in other open projects. Diagnostics are saved first. GWT then sends SIGTERM and, if the daemon does not exit during the grace period, SIGKILL. Unsaved terminal work may be lost.`}</div>
        <div className="modal-footer">
          <button type="button" className="text-button" data-owner-restart-cancel="" onClick={onCancel}>{say`Cancel`}</button>
          <button type="button" className="wizard-button primary destructive" data-owner-restart-confirm="" onClick={onConfirm}>{say`Save diagnostics and restart`}</button>
        </div>
      </div>
    </div>
  );
}

// The project execution owner is independent of the browser's GUI connection.
function Owner({ store, body, onAsk, onCancel, onConfirm }) {
  const owner = useStoreSelector(store, selectOwner);
  return (
    <>
      <Cell data-project-owner-health="" data-state={owner.state} title={owner.detail} hidden={!owner.known} kinds={owner.state === "healthy" ? ["secondary"] : []} className="project-owner-health">
        <span className="op-status-strip__label">{say`Project`}</span>
        <span className="op-status-strip__value" data-project-owner-health-value="">{owner.label}</span>
        <button type="button" className="text-button" data-owner-restart="" hidden={!owner.canRestart} disabled={owner.restarting} onClick={onAsk}>{say`Restart daemon…`}</button>
      </Cell>
      {createPortal(<RestartDialog open={owner.asking} onCancel={onCancel} onConfirm={onConfirm} />, body)}
    </>
  );
}

// The strip at the foot of a project's page: one line in the form of mock v4's
// bar. What cannot fit gives way from the least pressing; the numbers stay.
export function StatusStrip({ store, view, url, formatElapsed, onOpenTasks, onOpenAutoRun, onSort, onFocusWindow, onAskRestart, onCancelRestart, onConfirmRestart }) {
  const connected = useStoreSelector(store, selectConnected);
  const { body } = view.document;
  return (
    <div className={`op-status-strip${connected ? "" : " op-status-strip--offline"}`} id="op-status-strip" role="status" aria-live="polite" aria-label={say`Operator status strip`}>
      <ServerUrl url={url} />
      <span className="op-status-strip__space" />
      <Owner store={store} body={body} onAsk={onAskRestart} onCancel={onCancelRestart} onConfirm={onConfirmRestart} />
      <Counts store={store} onOpen={onOpenTasks} />
      <AutoRun store={store} view={view} formatElapsed={formatElapsed} onOpen={onOpenAutoRun} />
      <Load store={store} body={body} onSort={onSort} onFocus={onFocusWindow} />
      <Connection connected={connected} label={connected ? say`Connected` : say`Disconnected`} />
    </div>
  );
}
