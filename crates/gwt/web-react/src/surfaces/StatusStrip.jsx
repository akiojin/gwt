import { createPortal } from "react-dom";
import { useClock } from "../hosts/useClock.js";
import { useFocusTrap } from "../hosts/useFocusTrap.js";
import { useHoverDetail } from "../hosts/useHoverDetail.js";
import { useStoreSelector } from "../store/useStoreSelector.js";

const selectConnected = state => state.connected;
const selectCounts = state => state.counts;
const selectStuck = state => state.stuck;
const selectMonitor = state => state.monitor;
const selectHealth = state => state.health;
const selectOwner = state => state.owner;
const two = number => String(number).padStart(2, "0");
const DETAIL = "op-runtime-health-detail";

function Cell({ kinds = [], alert, className = "", children, ...rest }) {
  const names = [...kinds, ...(alert ? ["alert"] : [])].map(name => `op-status-strip__cell--${name}`);
  return <div className={["op-status-strip__cell", ...names, className].filter(Boolean).join(" ")} {...rest}>{children}</div>;
}

function Counts({ store }) {
  const counts = useStoreSelector(store, selectCounts), stuck = useStoreSelector(store, selectStuck);
  return (
    <>
      <Cell kinds={["running"]} title={counts.runningNote}>
        <span className="op-status-strip__label">Running</span>
        <span className="op-status-strip__value" id="op-strip-running" aria-label="Running agents">{counts.running}</span>
        {/* Issue #3884 AC-3: how many of the running agents live as inline
            terminals in the Issue window. */}
        <span className="op-status-strip__sub" id="op-strip-running-inline" hidden={!counts.inline}
          aria-label="Running agents shown as inline terminals in the Issue window">{`${counts.inline} in Issues`}</span>
      </Cell>
      <Cell kinds={["idle", "secondary"]}>
        <span className="op-status-strip__label">Idle</span>
        <span className="op-status-strip__value" id="op-strip-idle" aria-label="Idle agents">{counts.idle}</span>
      </Cell>
      <Cell kinds={["waiting"]} alert={counts.waiting > 0} title={stuck}>
        <span className="op-status-strip__label">Blocked</span>
        <span className="op-status-strip__value" id="op-strip-waiting" aria-label="Agents that need you, including stopped and errored agents">{counts.waiting}</span>
      </Cell>
      <Cell kinds={["error"]} alert={counts.error > 0}>
        <span className="op-status-strip__label" title="Agents with runtime errors. Error notifications are counted on the notification bell.">Agent errors</span>
        <span className="op-status-strip__value" id="op-strip-error" aria-label="Agents with runtime errors">{counts.error}</span>
      </Cell>
      <Cell kinds={["secondary"]}>
        <span className="op-status-strip__label">Work</span>
        <span className="op-status-strip__value" id="op-strip-branches" aria-label="Work">{counts.branches}</span>
      </Cell>
    </>
  );
}

// How many tasks wait for the PM's decision, and how long the first one has.
// The label and the title of the button say it in a sentence.
function DecisionWaits({ waits, view, formatElapsed }) {
  useClock(view, 60_000);
  const lasted = formatElapsed(waits.since, new view.Date());
  return (
    <span className="op-status-strip__sub" id="op-strip-decision-waits" aria-hidden="true">
      {[`${waits.count} ${waits.count === 1 ? "waits" : "wait"} for the PM`, lasted].filter(Boolean).join(" · ")}
    </span>
  );
}

function AutoRun({ store, view, formatElapsed, onOpen }) {
  const monitor = useStoreSelector(store, selectMonitor);
  return (
    <button type="button" id="op-strip-issue-monitor" data-state={monitor.state} aria-label={monitor.label} title={monitor.title} onClick={onOpen}
      className={`op-status-strip__cell op-status-strip__cell--issue-monitor${monitor.alert ? " op-status-strip__cell--alert" : ""}`}>
      <span className="op-status-strip__label">Run automatically</span>
      <span className="op-status-strip__value" id="op-strip-issue-monitor-value" aria-label="Run automatically">{monitor.value}</span>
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
      aria-label={`Focus ${process.name} process ${process.pid}`} onClick={() => onFocus(process.windowId)}>{cells}</button>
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
      <div className={`${DETAIL}__sort`} aria-label="Runtime process sort">
        {health.sorts.map(({ mode, label }) => (
          <button key={mode} type="button" className={`${DETAIL}__sort-button`} data-sort={mode} aria-pressed={mode === health.sort}
            onClick={() => onSort(mode)}>{label}</button>
        ))}
      </div>
      <div className={`${DETAIL}__process-list`} aria-label="Runtime processes" data-scroll={health.scroll ? "true" : undefined}>
        {health.processes.length ? (
          <>
            <div className={`${DETAIL}__process-header`}>{["Role", "Process", "PID", "CPU", "Mem"].map(name => <span key={name}>{name}</span>)}</div>
            {health.processes.map(process => <Process key={process.key} process={process} onFocus={onFocus} />)}
            <div className={`${DETAIL}__process-more`}>{health.note}</div>
          </>
        ) : <div className={`${DETAIL}__empty`}>No process detail</div>}
      </div>
    </>
  );
}

function Load({ store, body, onSort, onFocus }) {
  const health = useStoreSelector(store, selectHealth);
  const { place, anchorProps, detailProps } = useHoverDetail();
  return (
    <>
      <Cell kinds={["runtime-health"]} id="op-strip-runtime-health" tabIndex={0} data-state={health.state} aria-label={health.label} title={health.title} {...anchorProps}>
        <span className="op-status-strip__label">Load</span>
        <span className="op-status-strip__value" id="op-strip-runtime-health-value" aria-label={health.label}>{health.reading}</span>
      </Cell>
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
        <div className="modal-header"><h2 id="owner-restart-title">Restart unresponsive daemon?</h2></div>
        <div className="modal-body" id="owner-restart-description">
          Restarting stops all agents hosted by this daemon, including agents in other open projects. Diagnostics are saved first. GWT then sends SIGTERM and, if the daemon does not exit during the grace period, SIGKILL. Unsaved terminal work may be lost.
        </div>
        <div className="modal-footer">
          <button type="button" className="text-button" data-owner-restart-cancel="" onClick={onCancel}>Cancel</button>
          <button type="button" className="wizard-button primary destructive" data-owner-restart-confirm="" onClick={onConfirm}>Save diagnostics and restart</button>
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
      <Cell data-project-owner-health="" data-state={owner.state} title={owner.detail} hidden={!owner.known} className="project-owner-health">
        <span className="op-status-strip__label">Project</span>
        <span className="op-status-strip__value" data-project-owner-health-value="">{owner.label}</span>
        <button type="button" className="text-button" data-owner-restart="" hidden={!owner.canRestart} disabled={owner.restarting} onClick={onAsk}>Restart daemon…</button>
      </Cell>
      {createPortal(<RestartDialog open={owner.asking} onCancel={onCancel} onConfirm={onConfirm} />, body)}
    </>
  );
}

function Clock({ view }) {
  const time = useClock(view);
  if (!time) return <span className="op-status-strip__value" id="op-strip-clock">--:--:--</span>;
  const [hours, minutes, seconds] = time.map(two);
  const colon = <span className="op-strip-clock__colon">:</span>;
  return (
    <span className="op-status-strip__value" id="op-strip-clock">
      <span>{hours}</span>{colon}<span>{minutes}</span>{colon}<span>{seconds}</span>
    </span>
  );
}

// The strip at the foot of a project's page.
export function StatusStrip({ store, view, formatElapsed, onOpenAutoRun, onSort, onFocusWindow, onAskRestart, onCancelRestart, onConfirmRestart }) {
  const connected = useStoreSelector(store, selectConnected);
  const { body } = view.document;
  return (
    <div className={`op-status-strip${connected ? "" : " op-status-strip--offline"}`} id="op-status-strip" role="status" aria-live="polite" aria-label="Operator status strip">
      <Cell>
        <span className="op-status-strip__live-dot" aria-hidden="true" />
        <span className="op-status-strip__label" data-role="connection-label">{connected ? "Connected" : "Disconnected"}</span>
      </Cell>
      <Owner store={store} body={body} onAsk={onAskRestart} onCancel={onCancelRestart} onConfirm={onConfirmRestart} />
      <Counts store={store} />
      <AutoRun store={store} view={view} formatElapsed={formatElapsed} onOpen={onOpenAutoRun} />
      <Load store={store} body={body} onSort={onSort} onFocus={onFocusWindow} />
      <Cell kinds={["secondary"]} aria-hidden="true"><Clock view={view} /></Cell>
    </div>
  );
}
