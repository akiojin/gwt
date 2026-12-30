import { SheetClose } from "../components/SheetClose.jsx";
import { memo, useCallback, useEffect, useRef, useState } from "react";
import { createPortal, flushSync } from "react-dom";
import { useFocusTrap } from "../hosts/useFocusTrap.js";
import { MarkdownTree } from "../hosts/MarkdownTree.jsx";
import { revealBlock } from "../hosts/focus.js";
import { TaskMark } from "../components/TaskMark.jsx";
import { interruption, listed, runningNow } from "../components/update-impact.js";
import { say, said } from "../../../web/say.js";

// The "gwt updates" screen (SPEC release-notes-window FR-026..FR-034): the
// running version and its update on top, every release below. The host passes
// data and handlers; nothing here decides whether an update is applied.
const CHANGELOG_URL = "https://github.com/akiojin/gwt/blob/main/CHANGELOG.md";

// Every string this surface shows.
const COPY = {
  title: say`gwt updates`,
  lead: say`The version of gwt on this computer, its updates and what changed.`,
  phase: {
    checking: say`Checking…`,
    unchecked: say`Not checked yet`,
    upToDate: say`Up to date`,
    checkFailed: say`Check failed`,
    available: version => say`Update available (${version})`,
    noAsset: version => say`${version} is out`,
    ready: version => say`${version} is downloaded`,
    draining: version => say`${version} waits for agents to finish`,
    scheduled: version => say`${version} is about to be installed`,
    applying: version => (version ? say`Updating to ${version}…` : say`Updating…`),
    error: say`Update failed`,
    osRestart: version => say`${version} is installed`,
  },
  osRestart: version => say`Restart Windows to start using ${version}. gwt does not restart Windows by itself.`,
  nextStart: say`Updates when gwt next opens`,
  checked: time => say`Last checked: ${time}`,
  auto: say`Update automatically`,
  autoHelp: say`While a project runs automatically, gwt updates by itself after its agents finish.`,
  nightHelp: say`While a project runs automatically, gwt updates by itself between 23:00 and 6:00, after its agents finish.`,
  check: say`Check for updates`,
  update: version => say`Update to ${version}`,
  updateNow: say`Update now`,
  tryAgain: say`Try again`,
  updateNextStart: say`Update when gwt next opens`,
  cancelNextStart: say`Cancel`,
  countdown: seconds => say`gwt updates automatically in ${seconds} s.`,
  skip: say`Skip this time`,
  skipping: say`Cancelling…`,
  waitingFor: (count, allTasks) => (count
    ? `${allTasks ? count === 1 ? say`Waiting for 1 task to finish.` : say`Waiting for ${count} tasks to finish.`
      : count === 1 ? say`Waiting for 1 step to finish.` : say`Waiting for ${count} steps to finish.`} ${say`gwt starts no new tasks until then, and updates by itself after that.`}`
    : say`Everything has finished. gwt updates shortly.`),
  waitingList: say`What the update waits for`,
  stopWaiting: say`Stop waiting`,
  noAssetWhy: say`This release has no download for this computer.`,
  releasePage: say`Open the release page`,
  restart: say`gwt restarts to finish an update, and running agents stop. Before it restarts, it lists them and lets you wait until all of them finish.`,
  nothingStops: say`Nothing is running now, so updating stops no work.`,
  running: list => say`Running now: ${list}.`,
  toolUpdate: say`gwt cannot restart until the update of the AI tool is done.`,
  allContinue: say`The agents keep working while gwt restarts.`,
  stops: say`If you update now, they stop. Before gwt restarts, it asks you and can wait until all of them finish.`,
  someStop: (stopping, agents) => say`If you update now, ${stopping} of ${agents} agents stop and the others keep working. Before gwt restarts, it asks you and can wait until all of them finish.`,
  onlyOthersStop: say`If you update now, the agents keep working. Tasks about to start and checks are interrupted, and begin again.`,
  failedAt: (stage, reason) => (stage ? say`${said(stage)}: ${said(reason)}` : said(reason)),
  stillRuns: version => (version ? say`gwt ${version} is still running, and no agent was stopped.` : say`The version in use is still running, and no agent was stopped.`),
  openLog: say`Open log`,
  retry: say`Retry update`,
  install: say`Manual install`,
  history: say`Update history`,
  historyLead: say`The updates of this gwt, newest first.`,
  updated: version => say`Updated to ${version}`,
  wentBack: version => say`Went back to ${version}`,
  notUpdated: version => say`Could not update to ${version}`,
  attempts: count => say`tried ${count} times`,
  stopsAutomatic: say`Automatic updates turn off, so that gwt does not update again by itself. You can turn them on again on this screen.`,
  goBack: version => say`Go back to ${version}`,
  changes: say`What changed`,
  builders: say`Changes for the people who build gwt`,
  changesLead: say`Open a version to read the details.`,
  loading: say`Loading release notes…`,
  changelog: say`Open the full changelog`,
  current: say`In use`,
  newer: say`New`,
};

// `major.minor.patch-rc.N` comparison (FR-015): a candidate comes before the
// release it leads to. Returns -1 / 0 / 1, or null when either value is
// unparseable so the action stays disabled.
function compareVersions(a, b) {
  const parse = value => {
    const [core, ...rest] = String(value ?? "").trim().replace(/^v/, "").split("-");
    const parts = core.split(".").slice(0, 3).map(part => Number.parseInt(part, 10));
    if (parts.length < 3) return null;
    const candidate = rest.length ? Number.parseInt(rest.join("-").replace(/^\D*/, ""), 10) : Infinity;
    return [...parts, candidate].some(Number.isNaN) ? null : [...parts, candidate];
  };
  const left = parse(a);
  const right = parse(b);
  if (!left || !right) return null;
  for (let i = 0; i < left.length; i++) {
    if (left[i] !== right[i]) return left[i] < right[i] ? -1 : 1;
  }
  return 0;
}

const ICONS = {
  refresh: "M13 8a5 5 0 1 1-1.6-3.7M13 2.5v3h-3",
  up: "M8 13V3.5M4 7l4-4 4 4",
  clock: "M8 14A6 6 0 1 0 8 2a6 6 0 0 0 0 12ZM8 4.8V8l2.2 1.4",
  alert: "M8 14A6 6 0 1 0 8 2a6 6 0 0 0 0 12ZM8 5v3.6M8 10.9v.1",
  done: "M8 14A6 6 0 1 0 8 2a6 6 0 0 0 0 12ZM5.4 8.2l1.8 1.8 3.4-3.8",
  right: "M6 3.5 10.5 8 6 12.5",
};

function Icon({ name }) {
  return (
    <svg className="gwt-updates__icon" data-icon={name} viewBox="0 0 16 16" aria-hidden="true">
      <path d={ICONS[name]} />
    </svg>
  );
}

// The one line that says where the update stands: words, a shape and a tone.
function statusOf(overview) {
  const { phase, version, check, checking, noAsset, checkedAt } = overview;
  if (checking) return { icon: "refresh", text: COPY.phase.checking };
  if (overview.awaitingOsRestart) return { icon: "clock", tone: "accent", text: COPY.phase.osRestart(overview.awaitingOsRestart) };
  if (phase === "error") return { icon: "alert", tone: "error", text: COPY.phase.error };
  if (phase !== "idle" && typeof COPY.phase[phase] === "function") {
    return { icon: phase === "draining" || phase === "scheduled" ? "clock" : "up", tone: "accent", text: COPY.phase[phase](version) };
  }
  if (noAsset) return { icon: "up", tone: "accent", text: COPY.phase.noAsset(noAsset.version) };
  if (check?.state === "failed") return { icon: "alert", tone: "error", text: COPY.phase.checkFailed };
  if (check?.state === "up_to_date" || checkedAt) return { icon: "done", text: COPY.phase.upToDate };
  return { icon: "clock", text: COPY.phase.unchecked };
}

function Actions({ overview, nextStart, actions }) {
  const { phase, version, checking } = overview;
  // Nothing else can be installed before Windows restarts.
  if (phase === "scheduled" || overview.awaitingOsRestart) return null;
  if (phase === "idle" || !version) {
    return (
      <button type="button" className="gwt-updates__button" data-updates-check disabled={checking} onClick={actions.check}>
        <Icon name="refresh" />{COPY.check}
      </button>
    );
  }
  const applying = phase === "applying";
  return (
    <>
      <button type="button" className="gwt-updates__button is-primary" data-updates-apply disabled={applying} onClick={actions.update}>
        {phase === "error" ? COPY.tryAgain : nextStart || phase === "ready" || phase === "draining" ? COPY.updateNow : COPY.update(version)}
      </button>
      {phase === "draining" ? null : nextStart ? (
        <button type="button" className="gwt-updates__button" data-updates-discard disabled={applying} onClick={actions.discardStaged}>{COPY.cancelNextStart}</button>
      ) : (
        <button type="button" className="gwt-updates__button" data-updates-next-start disabled={applying} onClick={actions.updateOnNextStart}>{COPY.updateNextStart}</button>
      )}
    </>
  );
}

function Notice({ icon, tone, children }) {
  return <div className="gwt-updates__notice" data-tone={tone}><Icon name={icon} />{children}</div>;
}

// What an update waits for, one row each. A row with a task opens it.
function WaitingFor({ rows, open }) {
  return (
    <ul className="gwt-updates__waiting" aria-label={COPY.waitingList}>
      {rows.map(({ key, project, title, state, task }) => {
        const line = <>
          <TaskMark state="running" />
          {project ? <span className="gwt-updates__waiting-project">{project}</span> : null}
          <span className="gwt-updates__waiting-title">{title}</span>
          {state ? <span className="gwt-updates__waiting-state">{state}</span> : null}
        </>;
        return (
          <li key={key}>
            {task ? <button type="button" className="gwt-updates__waiting-row" data-updates-waiting-task onClick={() => open(task)}>{line}<Icon name="right" /></button>
              : <div className="gwt-updates__waiting-row">{line}</div>}
          </li>
        );
      })}
    </ul>
  );
}

// What an update would stop, before it is asked for (FR-040). Until gwt has
// answered, the general words stand here.
function restartNotice(impact) {
  if (!impact) return COPY.restart;
  const running = runningNow(impact);
  if (!running.length) return COPY.nothingStops;
  const { agents, continuing, stopsWork, toolUpdate } = interruption(impact);
  const effect = toolUpdate ? COPY.toolUpdate
    : !stopsWork ? COPY.allContinue
    : !continuing ? COPY.stops
      : continuing === agents ? COPY.onlyOthersStop : COPY.someStop(agents - continuing, agents);
  return `${COPY.running(listed(running))} ${effect}`;
}

function Notices({ overview, currentVersion, actions }) {
  const { phase, check, error, failure, noAsset, readyReason, waitingFor = [], remainingSeconds, cancelling, checking, awaitingOsRestart } = overview;
  if (awaitingOsRestart) return <Notice icon="refresh"><span data-updates-os-restart>{COPY.osRestart(awaitingOsRestart)}</span></Notice>;
  return (
    <>
      {phase === "scheduled" ? (
        <Notice icon="clock">
          <span data-updates-countdown>{cancelling || remainingSeconds == null ? COPY.skipping : COPY.countdown(remainingSeconds)}</span>
          <button type="button" className="gwt-updates__button" data-updates-skip disabled={cancelling} onClick={actions.skipScheduled}>{COPY.skip}</button>
        </Notice>
      ) : null}
      {phase === "draining" ? (
        <>
          <Notice icon="clock">
            <span data-updates-waiting>{COPY.waitingFor(waitingFor.length, waitingFor.every(row => row.state))}</span>
            <button type="button" className="gwt-updates__button" data-updates-stop-waiting onClick={actions.stopWaiting}>{COPY.stopWaiting}</button>
          </Notice>
          {waitingFor.length ? <WaitingFor rows={waitingFor} open={actions.openWaiting} /> : null}
        </>
      ) : null}
      {check?.state === "failed" ? <Notice icon="alert" tone="error"><span role="alert">{check.reason}</span></Notice> : null}
      {error ? (
        <Notice icon="alert" tone="error">
          <span role="alert" data-updates-error>{COPY.failedAt(error.stage, error.reason)}</span>
          <span data-updates-still-runs>{COPY.stillRuns(currentVersion)}</span>
          <button type="button" className="gwt-updates__button" data-updates-open-log onClick={actions.openLog}>{COPY.openLog}</button>
        </Notice>
      ) : null}
      {readyReason ? <Notice icon="alert"><span>{readyReason}</span></Notice> : null}
      {noAsset && phase === "idle" ? (
        <Notice icon="alert">
          <span>{COPY.noAssetWhy}</span>
          <a href={noAsset.url} target="_blank" rel="noreferrer noopener">{COPY.releasePage}</a>
        </Notice>
      ) : null}
      {failure?.text ? (
        <Notice icon="alert" tone="error">
          <span data-updates-last-failure>{failure.text}</span>
          {failure.canRetry ? <button type="button" className="gwt-updates__button" data-updates-retry disabled={checking} onClick={actions.update}>{COPY.retry}</button> : null}
          <a href={failure.installUrl} target="_blank" rel="noreferrer noopener">{COPY.install}</a>
        </Notice>
      ) : null}
      {!error && ["available", "ready", "draining"].includes(phase) ? (
        <Notice icon="refresh"><span data-updates-impact>{restartNotice(phase === "draining" ? null : overview.impact)}</span></Notice>
      ) : null}
    </>
  );
}

function VersionCard({ overview, currentVersion, checkedAt, actions }) {
  const status = statusOf(overview);
  const nextStart = Boolean(overview.staged?.applies_on_next_start)
    && overview.staged.version === overview.version
    && ["available", "ready"].includes(overview.phase);
  return (
    <section className="gwt-updates__card" aria-label={say`Version`}>
      <div className="gwt-updates__summary">
        <span className="gwt-updates__logo" aria-hidden="true">g</span>
        <div className="gwt-updates__facts">
          <p className="gwt-updates__line">
            <strong>gwt</strong>
            <span className="gwt-updates__version" data-updates-version>{currentVersion || "—"}</span>
            <span className="gwt-updates__status" role="status" data-tone={status.tone} data-updates-status><Icon name={status.icon} />{status.text}</span>
            {nextStart ? <span className="gwt-updates__tag" data-tone="accent" data-updates-reserved>{COPY.nextStart}</span> : null}
          </p>
          {checkedAt ? <p className="gwt-updates__meta" title={checkedAt.title}>{COPY.checked(checkedAt.text)}</p> : null}
          <div className="gwt-updates__auto">
            <button type="button" role="switch" className="gwt-updates__switch" aria-label={COPY.auto}
              aria-checked={overview.autoUpdate === true} disabled={overview.autoUpdate == null}
              onClick={() => actions.setAutoUpdate(!overview.autoUpdate)} />
            <span>{COPY.auto}</span>
          </div>
          <p className="gwt-updates__meta">{overview.autoUpdate && overview.nightOnly ? COPY.nightHelp : COPY.autoHelp}</p>
        </div>
        <div className="gwt-updates__actions">
          <Actions overview={overview} nextStart={nextStart} actions={actions} />
        </div>
      </div>
      <Notices overview={overview} currentVersion={currentVersion} actions={actions} />
    </section>
  );
}

function DowngradeConfirm({ version, stopsAutomatic, cancel, apply }) {
  const ref = useFocusTrap(true);
  return (
    <div className="modal-backdrop open update-modal release-notes-downgrade-confirm">
      <div ref={ref} className="update-modal__panel modal-shell" role="dialog" aria-modal="true"
        aria-labelledby="release-notes-downgrade-title" tabIndex={-1}
        onKeyDown={event => { if (event.key === "Escape") cancel(); }}>
        <div className="modal-header"><h2 id="release-notes-downgrade-title">{say`Downgrade to v${version}?`}</h2><SheetClose onClose={cancel} /></div>
        <div className="modal-body">
          <p className="update-modal__hint">{say`Downgrading installs an older build. Data formats are not guaranteed to be backward-compatible across versions.`}</p>
          {stopsAutomatic ? <p className="update-modal__hint" data-downgrade-stops-automatic>{COPY.stopsAutomatic}</p> : null}
        </div>
        <div className="update-modal__actions modal-footer">
          <button type="button" className="update-modal__btn update-modal__btn--secondary release-notes-downgrade-confirm__cancel" onClick={cancel}>{say`Cancel`}</button>
          <button type="button" className="update-modal__btn update-modal__btn--primary release-notes-downgrade-confirm__confirm" onClick={() => apply(version)}>{say`Confirm downgrade`}</button>
        </div>
      </div>
    </div>
  );
}

function ReleaseAction({ version, currentVersion, blocked, apply, confirm }) {
  if (!currentVersion) return null;
  const comparison = compareVersions(version, currentVersion);
  const disabled = comparison === null || comparison === 0;
  return (
    <button type="button" className={`release-notes-update-action is-${disabled ? "current" : comparison === -1 ? "downgrade" : "update"}`}
      disabled={disabled || blocked} onClick={() => (comparison === -1 ? confirm(version) : apply(version))}>
      {comparison === 0 ? say`Current version` : disabled ? say`Unavailable` : comparison === -1 ? say`Downgrade to v${version}` : say`Update to v${version}`}
    </button>
  );
}

// What a person who uses gwt can notice comes first, in this order. The kinds
// of work on gwt itself are folded. A kind that is on neither list may matter
// to anyone, so it stays in view.
const FOR_USERS = ["security", "upgrade notes", "features", "bug fixes", "performance", "revert"];
const FOR_BUILDERS = new Set(["documentation", "refactor", "styling", "testing", "ci", "build", "miscellaneous tasks", "merge", "version"]);
function byReader({ sections }) {
  const kind = section => String(section.heading || "").trim().toLowerCase();
  // Text without a heading is a note written for everyone, and stands on top.
  const rank = section => !section.heading ? -1 : FOR_USERS.includes(kind(section)) ? FOR_USERS.indexOf(kind(section)) : FOR_USERS.length;
  const users = sections.filter(section => !FOR_BUILDERS.has(kind(section))).sort((left, right) => rank(left) - rank(right));
  return { users, builders: sections.filter(section => !users.includes(section)) };
}

function Section({ section }) {
  return (
    <section>
      {section.heading ? <h3>{section.heading}</h3> : null}
      {section.content ? <MarkdownTree nodes={section.content.nodes} />
        : section.items?.length ? <ul>{section.items.map((item, i) => <li key={i}>{item}</li>)}</ul> : null}
    </section>
  );
}

// What a closed row can say truthfully: how many changes of each kind it has.
// The work on gwt itself counts only where a version has nothing else.
function countsOf(entry) {
  const { users, builders } = byReader(entry);
  const told = users.some(section => section.items?.length) ? users : builders;
  return told.filter(section => section.items?.length)
    .map(section => `${section.heading || say`Changes`} ${section.items.length}`).join(" · ");
}

const Release = memo(function Release({ entry, open, focus, currentVersion, blocked, toggle, apply, confirm }) {
  const row = useRef(null);
  const comparison = compareVersions(entry.version, currentVersion);
  const detailId = `release-${entry.version}`;
  const { users, builders } = byReader(entry);
  useEffect(() => { if (focus) revealBlock(row.current); }, [focus]);
  return (
    <li ref={row} className="gwt-updates__release" data-version={entry.version}>
      <button type="button" className="gwt-updates__release-head" aria-expanded={open}
        aria-controls={open ? detailId : undefined} onClick={() => toggle(entry.version)}>
        <Icon name="right" />
        <span className="gwt-updates__release-version">{entry.version}</span>
        {comparison === 0 ? <span className="gwt-updates__tag" data-tone="accent">{COPY.current}</span> : null}
        {comparison === 1 ? <span className="gwt-updates__tag">{COPY.newer}</span> : null}
        <span className="gwt-updates__release-counts">{countsOf(entry)}</span>
        {entry.date ? <span className="gwt-updates__release-date">{entry.date}</span> : null}
      </button>
      {open ? (
        <div className="gwt-updates__detail" id={detailId}>
          {users.map((section, index) => <Section key={index} section={section} />)}
          {builders.length ? (
            <details className="gwt-updates__builders" open={!users.length}>
              <summary>{COPY.builders}</summary>
              {builders.map((section, index) => <Section key={index} section={section} />)}
            </details>
          ) : null}
          <ReleaseAction version={entry.version} currentVersion={currentVersion} blocked={blocked} apply={apply} confirm={confirm} />
        </div>
      ) : null}
    </li>
  );
});

// FR-036: every update, and the way back from the one in use. The version
// before it is downloaded again, with the same confirmation as in the list.
function History({ rows, currentVersion, busy, apply, confirm }) {
  if (!rows.length) return null;
  const [newest] = rows;
  const back = newest.outcome === "success" && compareVersions(newest.to_version, currentVersion) === 0
    ? { version: newest.from_version, comparison: compareVersions(newest.from_version, currentVersion) } : null;
  return (
    <section className="gwt-updates__changes" aria-labelledby="gwt-updates-history">
      <h2 id="gwt-updates-history">{COPY.history}</h2>
      <p className="gwt-updates__meta">{COPY.historyLead}</p>
      <ul className="gwt-updates__history">
        {rows.map((row, index) => {
          const updated = row.outcome === "success";
          return (
            <li key={`${row.recorded_at}-${row.to_version}`} className="gwt-updates__history-row" data-update-outcome={row.outcome}>
              <span className="gwt-updates__history-mark" data-tone={updated ? undefined : "error"}><Icon name={updated ? "done" : "alert"} /></span>
              <span className="gwt-updates__history-text">
                <strong>{updated ? (compareVersions(row.to_version, row.from_version) === -1 ? COPY.wentBack : COPY.updated)(row.to_version) : COPY.notUpdated(row.to_version)}</strong>
                <span className="gwt-updates__meta" title={row.at.title}>
                  {[row.at.text, row.attempt > 1 ? COPY.attempts(row.attempt) : "", updated ? "" : said(row.message)].filter(Boolean).join(" · ")}
                </span>
              </span>
              {index === 0 && back?.comparison ? (
                <button type="button" className="gwt-updates__button" data-updates-go-back={back.version} disabled={busy}
                  onClick={() => (back.comparison === -1 ? confirm : apply)(back.version)}>{COPY.goBack(back.version)}</button>
              ) : null}
            </li>
          );
        })}
      </ul>
    </section>
  );
}

// Releases do not change while the countdown ticks, so they are not redrawn.
const Changes = memo(function Changes({ notes, currentVersion, blocked, toggle, apply, confirm }) {
  return (
    <section className="gwt-updates__changes" aria-labelledby="gwt-updates-changes">
      <h2 id="gwt-updates-changes">{COPY.changes}</h2>
      <p className="gwt-updates__meta">{COPY.changesLead}</p>
      {notes.error ? (
        <p className="gwt-updates__error" role="alert">
          {notes.error} <a href={CHANGELOG_URL} target="_blank" rel="noreferrer noopener">{COPY.changelog}</a>
        </p>
      ) : null}
      {notes.loading && !notes.entries.length ? <p className="gwt-updates__meta" role="status">{COPY.loading}</p> : null}
      {notes.entries.length ? (
        <ul className="gwt-updates__releases">
          {notes.entries.map(entry => (
            <Release key={entry.version} entry={entry} open={notes.open.includes(entry.version)}
              focus={notes.focus?.version === entry.version ? notes.focus.serial : null}
              currentVersion={currentVersion} blocked={blocked} toggle={toggle} apply={apply} confirm={confirm} />
          ))}
        </ul>
      ) : null}
    </section>
  );
});

export function ReleaseNotesWindow({ notes, overview, currentVersion, checkedAt, history = [], actions }) {
  const [downgrade, setDowngradeState] = useState(null);
  // The confirmation must be visible before another action can be dispatched.
  const setDowngrade = useCallback(version => flushSync(() => setDowngradeState(version)), []);
  const root = useRef(null);
  return (
    <div className="gwt-updates" id="release-notes-window" data-surface="updates" ref={root}>
      <div className="gwt-updates__page">
        <header>
          <h1 tabIndex={-1}>{COPY.title}</h1>
          <p className="gwt-updates__meta">{COPY.lead}</p>
        </header>
        <VersionCard overview={overview} currentVersion={currentVersion} checkedAt={checkedAt} actions={actions} />
        <History rows={history} currentVersion={currentVersion} busy={overview.phase === "applying" || Boolean(overview.awaitingOsRestart)} apply={actions.apply} confirm={setDowngrade} />
        <Changes notes={notes} currentVersion={currentVersion} blocked={Boolean(overview.awaitingOsRestart)} toggle={actions.toggle} apply={actions.apply} confirm={setDowngrade} />
      </div>
      {downgrade ? createPortal(
        <DowngradeConfirm version={downgrade} stopsAutomatic={overview.autoUpdate === true} cancel={() => setDowngrade(null)}
          apply={version => {
            setDowngrade(null);
            if (overview.autoUpdate) actions.setAutoUpdate(false);
            actions.apply(version);
          }} />,
        root.current.ownerDocument.body,
      ) : null}
    </div>
  );
}
