import React from "react";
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
        </span>
      ))}
    </div>
  );
}

function OverviewHeading({ summary, previewHost }) {
  const heading = <><h2>Works</h2><Counts summary={summary} /></>;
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
  provider, model, available, input, cache, output, context }) {
  const buttonProps = readOnly ? { disabled: true, tabIndex: -1 } : {};
  return (
    <>
      <button {...buttonProps} type="button" data-action="back" onClick={onBack}>← Back to Works</button>
      <span className="works-full-name"><WorkName {...nameProps} buttonProps={buttonProps} /></span>
      <span className="works-full-meta">
        {nameProps && `${issue} · ${purpose} · ${state} · ${elapsed} · ${provider} / ${model} · ${available ? "Interactive" : "Input unavailable"}`}
      </span>
      <span className="works-full-usage">
        {nameProps && `${input} input / ${cache} cache / ${output} output · Context ${context}`}
      </span>
      <button {...buttonProps} type="button" data-action="previous" aria-label="Previous work" onClick={() => onStep(-1)}>↑</button>
      <button {...buttonProps} type="button" data-action="next" aria-label="Next work" onClick={() => onStep(1)}>↓</button>
    </>
  );
}

function WorkIdentity({ row }) {
  return (
    <>
      <div className="work-name-host"><WorkName {...row.nameProps} /></div>
      <span className="work-purpose" title={row.title}>{row.purpose}</span>
      <span className="work-identity">{row.identity}</span>
      <button type="button" className="work-open" disabled={!row.ready} onClick={row.onOpen}>
        {row.ready ? "Open terminal" : "Syncing terminal…"}
      </button>
      <button type="button" className="work-board" hidden={!row.hasBoard} onClick={row.onBoard}>Board</button>
    </>
  );
}

function WorkStatus({ row }) {
  return (
    <>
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

// Keep terminal and preview hosts outside React while the list migrates.
export function WorksOverview({ summaryModel, rows = [], emptyHost, unavailable, previewHost }) {
  return (
    <>
      {summaryModel
        ? <LiveHeading store={summaryModel} previewHost={previewHost} />
        : <OverviewHeading previewHost={previewHost} />}
      {emptyHost && createPortal(
        <p className="works-empty" hidden={rows.length > 0}>
          {unavailable ? "Local agent activity is unavailable." : "No local agents are active."}
        </p>,
        emptyHost,
      )}
      {rows.map(row => (
        <React.Fragment key={row.id}>
          {createPortal(<WorkIdentity row={row} />, row.whoHost)}
          {createPortal(<WorkStatus row={row} />, row.sideHost)}
          {createPortal(<WorkStats row={row} />, row.statsHost)}
        </React.Fragment>
      ))}
    </>
  );
}
