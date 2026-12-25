import React, { Fragment, useState } from "react";
import { createPortal } from "react-dom";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { AgentAvatar, IssuePanels, SessionActions, SessionFacts, StartHolds } from "./MonitorParts.jsx";

const summaryCells = [["running", "Running"], ["block", "Blocked"], ["idle", "Idle"], ["error", "Agent errors"]];
const selectSummary = state => state;

// #5016 AC-HS1: share the server summary with the tab and strip, even
// when the local agent list is unavailable.
function Counts({ summary }) {
  return (
    <div className="works-counts" role="group" aria-label="Agent status">
      {summaryCells.map(([key, label]) => (
        <span className="work-count-card" key={key} data-kind={key} data-nonzero={summary?.[key] > 0 || undefined}
          title={key === "block" ? summary?.stuck : undefined}>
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

const VIEWS = [["now", "Now"], ["split", "Side by side"], ["history", "Agent history"], ["results", "Results"]];

// Results stay out of the switch until the host can read them (AC-127).
function ViewSwitch({ view, onView, hasResults, readOnly }) {
  return (
    <div className="works-views" role="group" aria-label="Monitor view">
      {VIEWS.filter(([id]) => id !== "results" || hasResults).map(([id, label]) => (
        <button key={id} type="button" data-view={id} aria-pressed={view === id} disabled={readOnly}
          tabIndex={readOnly ? -1 : undefined} onClick={() => onView(id)}>{label}</button>
      ))}
    </div>
  );
}

function OverviewHeading({ summary, previewHost, view = "now", onView = () => {}, hasResults = false, onOpenShell }) {
  const heading = readOnly => (
    <>
      <h2>Monitor</h2>
      <ViewSwitch view={view} onView={onView} hasResults={hasResults} readOnly={readOnly} />
      {onOpenShell && !readOnly && <button type="button" className="wizard-button is-compact works-shell" data-action="open-shell"
        title="Open a terminal in this project without an agent" onClick={onOpenShell}>Open a shell</button>}
      <Counts summary={summary} />
    </>
  );
  return <>{heading(false)}{previewHost && createPortal(heading(true), previewHost)}</>;
}

function LiveHeading({ store, ...props }) {
  const summary = useStoreSelector(store, selectSummary, { frame: true });
  return <OverviewHeading {...props} summary={summary} />;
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

// Keys a phone's keyboard does not have. They keep the terminal focused, so
// the keyboard stays up.
const TOUCH_KEYS = [["Esc", "\u001b"], ["Tab", "\t"], ["↑", "\u001b[A"], ["↓", "\u001b[B"], ["Ctrl+C", "\u0003"]];
const KEY_NAMES = { "↑": "Up", "↓": "Down" };

export function WorkTerminalHeader({ previewHost, detailsHost, keysHost, questionHost, ...props }) {
  const { details, question, onAnswer, onKey, available } = props;
  return (
    <>
      <TerminalControls {...props} />
      {previewHost && createPortal(<TerminalControls {...props} readOnly />, previewHost)}
      {questionHost && createPortal(question ? (
        <>
          <span className="works-full-question-text">{question}</span>
          <button type="button" className="wizard-button is-compact primary" data-action="answer" onClick={onAnswer}>Answer</button>
        </>
      ) : null, questionHost)}
      {detailsHost && createPortal(details ? (
        <>
          <div className="monitor-phone-actions">
            {props.siblings?.length > 1 && props.siblings.map(sibling => (
              <button key={sibling.id} type="button" aria-current={sibling.current || undefined} onClick={sibling.onOpen}>{sibling.name}</button>
            ))}
            {props.onCopy && <button type="button" onClick={props.onCopy}>Copy</button>}
            {props.onAttach && <button type="button" disabled={!available} onClick={props.onAttach}>Attach</button>}
            {props.session && <SessionControl key={props.session.key} {...props.session} buttonProps={{}} />}
          </div>
          <SessionFacts {...details} />
          <SessionActions {...details} terminalOpen />
          <p className="monitor-note">Copy takes the selected text. Paste, or drop files on the terminal, to send them to the agent. Ctrl+click (⌘+click on a Mac) opens an address.</p>
        </>
      ) : null, detailsHost)}
      {keysHost && createPortal(available && onKey ? TOUCH_KEYS.map(([label, data]) => (
        <button key={label} type="button" aria-label={KEY_NAMES[label] || label}
          onPointerDown={event => event.preventDefault()} onMouseDown={event => event.preventDefault()}
          onClick={() => onKey(data)}>{label}</button>
      )) : null, keysHost)}
    </>
  );
}

function TerminalControls({ readOnly, onBack, onStep, nameProps, avatar, issue, purpose, state, status, elapsed,
  provider, model, available, input, cache, output, context, reason, session, facts = [], position, siblings = [],
  detailsOpen, onDetails, onCopy, onAttach }) {
  const buttonProps = readOnly ? { disabled: true, tabIndex: -1 } : {};
  return (
    <>
      <button {...buttonProps} type="button" data-action="back" aria-label="← Back to Monitor" onClick={onBack}>←<span className="works-full-back-label"> Back to Monitor</span></button>
      {nameProps && <AgentAvatar {...avatar} />}
      <span className="works-full-meta">
        {nameProps && <b className="works-full-title" title={purpose}>{`${issue} · ${purpose}`}</b>}
        {nameProps && <span className="works-full-state-line"><span className="works-full-separator">{" · "}</span>{`${state} · ${elapsed} · ${provider} / ${model} · ${available ? "Interactive" : "Input unavailable"}`}</span>}
      </span>
      <span className="works-full-name"><WorkName {...nameProps} buttonProps={buttonProps} /></span>
      <span className="works-full-usage">
        {nameProps && [...facts, `Context ${context}`, `${input} input / ${cache} cache / ${output} output`].join(" · ")}
      </span>
      {nameProps && <span className="works-full-state work-state" data-state={status} aria-hidden="true">{state}</span>}
      {siblings.length > 0 && (
        <span className="works-full-siblings" role="group" aria-label={`Agents on ${issue}`}>
          {siblings.map(sibling => (
            <button {...buttonProps} key={sibling.id} type="button" data-sibling={sibling.id} aria-current={sibling.current || undefined}
              onClick={sibling.onOpen}><AgentAvatar {...sibling.avatar} />{sibling.name}</button>
          ))}
        </span>
      )}
      {onCopy && <button {...buttonProps} type="button" data-action="copy-output" title="Copy the selected text, or the lines on screen" onClick={onCopy}>Copy</button>}
      {onAttach && <button {...buttonProps} type="button" data-action="attach-files" disabled={buttonProps.disabled || !available}
        title={available ? "Attach files to this agent" : "Files can be attached while the terminal takes input"} onClick={onAttach}>Attach</button>}
      {onDetails && <button {...buttonProps} type="button" data-action="details" aria-expanded={Boolean(detailsOpen)} onClick={onDetails}>Details</button>}
      {session && <SessionControl key={session.key} {...session} buttonProps={buttonProps} />}
      {reason && <span className="works-full-reason">{reason}</span>}
      <span className="works-full-step">
        <button {...buttonProps} type="button" data-action="previous" aria-label="Previous work" onClick={() => onStep(-1)}>↑</button>
        {position && <span className="works-full-position">{position}</span>}
        <button {...buttonProps} type="button" data-action="next" aria-label="Next work" onClick={() => onStep(1)}>↓</button>
      </span>
    </>
  );
}

// Stops or resumes the agent whose terminal is open. A stop asks once, so a
// stray click cannot halt a run (#3885 FR-015); a control that cannot be used
// stays in place and says why.
function SessionControl({ kind, name, issue, disabledReason, onRun, buttonProps }) {
  const [hold, setHold] = useState(true);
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
      {issue && <label className="works-full-hold"><input type="checkbox" checked={hold} disabled={Boolean(buttonProps.disabled)}
        onChange={event => setHold(event.target.checked)} />Take #{issue} out of the queue, so it does not start again by itself</label>}
      <button {...buttonProps} type="button" data-action="stop-cancel" autoFocus onClick={() => setConfirming(false)}>Keep running</button>
      <button {...buttonProps} type="button" className="wizard-button destructive" data-action="stop-confirm"
        onClick={() => { setConfirming(false); onRun(Boolean(issue && hold)); }}>Stop agent</button>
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
      {row.context !== "—" && <span className="work-context">{row.context} context left</span>}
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
          <span data-pm-fact>Next <b data-stat="next">{row.next}</b></span>
          <span data-pm-fact>User action <b data-stat="action">{row.action}</b></span>
        </>
      )}
    </>
  );
}

function WorkRow({ row, readOnly = false }) {
  const actions = readOnly ? {} : {
    ref: row.rowRef,
    onClick(event) {
      if (!event.target.closest("button, a, .work-tail")) row.onSelect();
    },
    onDoubleClick(event) {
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
      data-state={row.status} data-pm={row.pm || undefined} data-selected={(!readOnly && row.selected) || undefined}
      aria-disabled={!row.ready} aria-label={row.label}>
      <div className="work-stripe" aria-hidden="true" />
      <div className="work-body">
        <AgentAvatar {...row.avatar} />
        <div className="work-who"><WorkIdentity row={row} readOnly={readOnly} /></div>
        <div className="work-tail" />
        <div className="work-side"><WorkStatus row={row} /></div>
        <div className="work-stats"><WorkStats row={row} /></div>
      </div>
    </article>
  );
}

// Agents that share an issue stand together under its number and title.
function Rows({ rows, readOnly = false }) {
  return rows.map(row => (
    <Fragment key={readOnly ? row.previewKey : row.rowKey}>
      {row.group ? (
        <div className="works-group" role="none">
          <b>#{row.group.number}</b><span>{row.group.title}</span><span className="works-group-count">{row.group.count} agents</span>
        </div>
      ) : null}
      <WorkRow row={row} readOnly={readOnly} />
    </Fragment>
  ));
}

export function WorksOverview({ summaryModel, rows = [], list, emptyHost, unavailable, previewList, previewHost, previewKey, onOpenIssues,
  view, onView, hasResults, onOpenShell, holdsHost, detail, detailHost, panels, panelsHost }) {
  const emptyNote = (interactive) => (
    <p className="works-empty" hidden={rows.length > 0}>
      {unavailable ? "Local agent activity is unavailable." : "No local agents are active."}
      {!unavailable && interactive && onOpenIssues ? (
        <> Agents start on queued issues while the project runs. <button type="button" className="text-button" data-action="open-issues" onClick={onOpenIssues}>Open Issues</button></>
      ) : null}
    </p>
  );
  const heading = { previewHost: previewList?.heading, view, onView, hasResults, onOpenShell };
  return (
    <>
      {summaryModel
        ? <LiveHeading store={summaryModel} {...heading} />
        : <OverviewHeading {...heading} />}
      {emptyHost && createPortal(emptyNote(true), emptyHost)}
      {detailHost && createPortal(detail ? (
        <>
          <header className="works-detail-heading">
            <AgentAvatar {...detail.avatar} />
            <b>{detail.name}</b>
            <span className="work-state" data-state={detail.status}>{detail.state}</span>
          </header>
          {detail.reason && <p className="monitor-reason">{detail.reason}</p>}
          <SessionActions {...detail} />
          <SessionFacts {...detail} />
        </>
      ) : null, detailHost)}
      {holdsHost && createPortal(<StartHolds holds={panels?.holds} />, holdsHost)}
      {panelsHost && panels && createPortal(<IssuePanels {...panels} />, panelsHost)}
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
          <div className="works-list" role="list" aria-label="Current agent works"><Rows rows={rows} readOnly /></div>
          <div className="works-empty-host">{emptyNote(false)}</div>
        </>,
        previewList.overview
      )}
      {list && createPortal(<Rows rows={rows} />, list)}
    </>
  );
}
