import React, { useState } from "react";
import { createPortal } from "react-dom";
import { useStoreSelector } from "../store/useStoreSelector.js";

const summaryCells = [["running", "Running"], ["block", "Blocked"], ["idle", "Idle"], ["error", "Agent errors"]];
const selectSummary = state => state;

// #5016 AC-HS1: share the server summary with the tab and strip, even
// when the local agent list is unavailable.
function Counts({ summary }) {
  return (
    <div className="works-counts" role="group" aria-label="Agent status">
      {summaryCells.map(([key, label]) => (
        <span className="work-count-card" key={key} title={key === "block" ? summary?.stuck : undefined}>
          <span className="work-count-label">{label}</span>{" "}
          <b data-count={key}>{summary ? String(summary[key]) : "—"}</b>
          {key === "block" && summary && (summary.waiting > 0 || summary.stopped > 0) ? (
            <small data-block-parts>{[
              summary.waiting > 0 && `${summary.waiting} waiting for you`,
              summary.stopped > 0 && `${summary.stopped} stopped`,
            ].filter(Boolean).join(" · ")}</small>
          ) : null}
        </span>
      ))}
    </div>
  );
}

function OverviewHeading({ summary, previewHost }) {
  const heading = <><h2>Monitor</h2><Counts summary={summary} /></>;
  return <>{heading}{previewHost && createPortal(heading, previewHost)}</>;
}

function LiveHeading({ store, previewHost }) {
  const summary = useStoreSelector(store, selectSummary, { frame: true });
  return <OverviewHeading summary={summary} previewHost={previewHost} />;
}

function WorkName({ name, memberId, identity, memberLink, pm, onSelect, buttonProps }) {
  if (name == null) return null;
  const props = {
    className: memberLink ? "work-member work-name" : "work-name",
    "data-member-id": memberId,
    "data-identity": identity,
  };
  return (
    <>
      {onSelect ? (
        <button key={identity || memberId} {...props} type="button" {...buttonProps} aria-label={`View ${name} in Agents`}
          onClick={event => { event.stopPropagation(); onSelect(); }}>{name}</button>
      ) : <span {...props}>{name}</span>}
      {pm && <span className="window-role-badge">PM</span>}
    </>
  );
}

export function WorkTerminalHeader({ previewHost, ...props }) {
  return (
    <>
      <TerminalControls {...props} />
      {previewHost && createPortal(<TerminalControls {...props} readOnly />, previewHost)}
    </>
  );
}

function TerminalControls({ readOnly, onBack, onStep, nameProps, issue, purpose, state, elapsed,
  provider, model, available, input, cache, output, context, reason, session }) {
  const buttonProps = readOnly ? { disabled: true, tabIndex: -1 } : {};
  return (
    <>
      <button {...buttonProps} type="button" data-action="back" onClick={onBack}>← <span className="works-full-wide">Back to Monitor</span></button>
      <span className="works-full-name"><WorkName {...nameProps} buttonProps={buttonProps} /></span>
      <span className="works-full-meta">
        {nameProps && `${issue} · ${purpose} · ${state} · ${elapsed} · ${provider} / ${model} · ${available ? "Interactive" : "Input unavailable"}`}
      </span>
      <span className="works-full-usage">
        {nameProps && `${input} input / ${cache} cache / ${output} output · Context ${context}`}
      </span>
      {session && <SessionControl key={session.key} {...session} buttonProps={buttonProps} />}
      {reason && <span className="works-full-reason">{reason}</span>}
      <button {...buttonProps} type="button" data-action="previous" aria-label="Previous work" onClick={() => onStep(-1)}>↑</button>
      <button {...buttonProps} type="button" data-action="next" aria-label="Next work" onClick={() => onStep(1)}>↓</button>
    </>
  );
}

// Stops or resumes the agent whose terminal is open. A stop asks once, so a
// stray click cannot halt a run (#3885 FR-015); a control that cannot be used
// stays in place and says why.
function SessionControl({ kind, name, disabledReason, onRun, buttonProps }) {
  const [confirming, setConfirming] = useState(false);
  if (kind === "resume") {
    return <button {...buttonProps} type="button" data-action="resume" title={`Continue ${name}'s saved conversation in this window`}
      onClick={onRun}>Resume</button>;
  }
  if (!confirming) {
    return <button {...buttonProps} type="button" data-action="stop" disabled={buttonProps.disabled || Boolean(disabledReason)}
      title={disabledReason || "The output stays, and the work can be resumed later"} onClick={() => setConfirming(true)}>Stop<span className="works-full-wide"> agent…</span></button>;
  }
  return (
    <span className="works-full-confirm" role="group" aria-label={`Stop ${name}?`}>
      <span>Stop {name}? The output stays, and the work can be resumed.</span>
      <button {...buttonProps} type="button" data-action="stop-cancel" autoFocus onClick={() => setConfirming(false)}>Keep running</button>
      <button {...buttonProps} type="button" className="wizard-button destructive" data-action="stop-confirm"
        onClick={() => { setConfirming(false); onRun(); }}>Stop agent</button>
    </span>
  );
}

function WorkIdentity({ row, readOnly }) {
  const buttonProps = readOnly ? { disabled: true, tabIndex: -1 } : {};
  return (
    <>
      <div className="work-name-host"><WorkName {...row.nameProps} buttonProps={buttonProps} /></div>
      <span className="work-purpose" title={row.title}>{row.purpose}</span>
      <span className="work-identity">{row.identity}</span>
      {row.reason && <span className="work-reason" title={row.reason}>{row.reason}</span>}
      <button type="button" className="work-open" disabled={!row.ready} {...buttonProps} onClick={row.onOpen}>
        {row.ready ? "Open terminal" : "Syncing terminal…"}
      </button>
      <button type="button" className="work-board" hidden={!row.hasBoard} {...buttonProps} onClick={row.onBoard}>Board</button>
    </>
  );
}

const WorkSpark = React.memo(function WorkSpark({ data }) {
  return (
    <svg className="work-spark" viewBox="0 0 300 56" preserveAspectRatio="none"
      role="img" aria-label={data.label} data-known-count={data.knownCount}>
      {data.marks.map(mark => mark.points
        ? <polyline key={`line-${mark.end}`} points={mark.points} className="works-spark-line" />
        : <circle key={mark.index} cx={mark.x} cy={mark.y} r="1.5" />)}
    </svg>
  );
});

function WorkStatus({ row }) {
  return (
    <>
      <WorkSpark data={row.spark} />
      <small>Tokens/min · Last 30 minutes</small>
      <span className="work-state">{row.state}</span>
      <span className="work-elapsed">{row.elapsed}</span>
      <span className="work-model">{row.model}</span>
      <span className="work-warnings">Warnings {row.warnings}</span>
    </>
  );
}

function WorkStats({ row }) {
  return (
    <>
      <span>Input <b data-stat="input">{row.input}</b> · Cache <b data-stat="cache">{row.cache}</b> · Output <b data-stat="output">{row.output}</b></span>
      <span>Context remaining <b data-stat="context">{row.context}</b></span>
      <span>Branch <b data-stat="branch">{row.branch}</b> · Ahead of develop <b data-stat="ahead">{row.ahead}</b></span>
      <span>Verification <b data-stat="verification">{row.verification}</b></span>
      <span>Last action <b data-stat="last">{row.last}</b></span>
      {row.pm && (
        <>
          <span>Next <b data-stat="next">{row.next}</b></span>
          <span>User action <b data-stat="action">{row.action}</b></span>
        </>
      )}
    </>
  );
}

function WorkRow({ row, readOnly = false }) {
  const actions = readOnly ? {} : {
    ref: row.rowRef,
    onClick(event) {
      if (!event.target.closest("button, a, .work-tail")) row.onOpen();
    },
    onKeyDown(event) {
      if (event.target !== event.currentTarget || !["Enter", " "].includes(event.key)) return;
      event.preventDefault();
      row.onOpen();
    },
  };
  return (
    <article {...actions} className="work-row" role="listitem" tabIndex={readOnly ? -1 : 0} data-window-id={row.id}
      data-state={row.status} aria-disabled={!row.ready} aria-label={row.label}>
      <div className="work-stripe" aria-hidden="true" />
      <div className="work-body">
        <div className="work-who"><WorkIdentity row={row} readOnly={readOnly} /></div>
        <div className="work-tail" />
        <div className="work-side"><WorkStatus row={row} /></div>
        <div className="work-stats"><WorkStats row={row} /></div>
      </div>
    </article>
  );
}

export function WorksOverview({ summaryModel, rows = [], list, emptyHost, unavailable, previewList, previewHost, previewKey, onOpenIssues }) {
  const emptyNote = (interactive) => (
    <p className="works-empty" hidden={rows.length > 0}>
      {unavailable ? "Local agent activity is unavailable." : "No local agents are active."}
      {!unavailable && interactive && onOpenIssues ? (
        <> Agents start on queued issues while the project runs. <button type="button" className="text-button" data-action="open-issues" onClick={onOpenIssues}>Open Issues</button></>
      ) : null}
    </p>
  );
  return (
    <>
      {summaryModel
        ? <LiveHeading store={summaryModel} previewHost={previewList?.heading} />
        : <OverviewHeading previewHost={previewList?.heading} />}
      {emptyHost && createPortal(emptyNote(true), emptyHost)}
      {previewHost && createPortal(
        <>
          <p className="surface-readonly-note">Read-only preview · Select this pane to interact</p>
          {previewKey && (
            <>
              <header className="works-full-header" />
              <div key={previewKey} className="works-preview-output" />
            </>
          )}
        </>,
        previewHost
      )}
      {previewList && createPortal(
        <>
          <div className="works-list" role="list" aria-label="Current agent works">
            {rows.map(row => <WorkRow key={row.previewKey} row={row} readOnly />)}
          </div>
          <div className="works-empty-host">{emptyNote(false)}</div>
        </>,
        previewList.overview
      )}
      {list && createPortal(rows.map(row => <WorkRow key={row.rowKey} row={row} />), list)}
    </>
  );
}
