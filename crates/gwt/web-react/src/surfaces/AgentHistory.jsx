import { useId, useState } from "react";
import { PmFace } from "../components/PmFace.jsx";
import { knownToolName, reasoningName } from "../../../web/agent-avatar.js";

// Issue #7649 (SPEC #7007): what the tools did in this project, one row for
// each time one worked on a task. A task is told by its number, title, tool
// and model; agents have no names and no faces (work-slots FR-003, FR-020).
// Only the Project Manager shows the ones a person gave it (FR-002).

const TOOL_DEFAULT = "Tool default";
const KINDS = { pm: "Project Manager", review: "Review", implementation: "Implementation" };
const REASONS = {
  same_spec_continuation: "Same SPEC continuation",
  queue_order: "Queue order",
  assigned_by_you: "Assigned by you",
};
// How many rows are drawn before the person asks for more.
const PAGE = 50;

const pad = value => String(value).padStart(2, "0");
// A session is remembered by the reader's own clock.
export function localMinute(value) {
  const time = value ? Date.parse(value) : NaN;
  if (!Number.isFinite(time)) return "";
  const at = new Date(time);
  return `${at.getFullYear()}-${pad(at.getMonth() + 1)}-${pad(at.getDate())} ${pad(at.getHours())}:${pad(at.getMinutes())}`;
}

// A time the session did not record is named, or left out where the other one tells enough.
function periodOf({ startedAt, endedAt, live }) {
  const [start, end] = [localMinute(startedAt), localMinute(endedAt)];
  if (!start) return end ? `Ended ${end}` : "Time not recorded";
  if (live) return `Since ${start}`;
  return end ? `${start} – ${end}` : `Started ${start}`;
}

const toolOf = row => (row.provider ? knownToolName(row.provider) || row.provider : "");
const RESULTS = { WaitingInput: "Waiting for input", Unknown: "Not recorded" };
// What was recorded last says "Running" also after gwt was closed in between.
const STILL = ["Running", "Idle", "WaitingInput"];
function resultOf({ live, waiting, result, known }) {
  if (live) return waiting ? "Waiting for input" : "Working";
  if (known && STILL.includes(result)) return "Not running now";
  return RESULTS[result] || result || "Not recorded";
}

function Tasks({ row, pm, onOpenIssue }) {
  if (row.role === "pm" && !row.issues.length) return <span className="agent-history__pm"><PmFace face={pm.face} />{pm.text}</span>;
  if (!row.issues.length) return row.title || "No linked issue";
  return row.issues.map(({ number, otherRepository }, index) => {
    const label = `#${number}${otherRepository ? " (another repository)" : ""}${row.issues.length === 1 && row.title ? ` ${row.title}` : ""}`;
    return <span key={`${number}:${!!otherRepository}`}>{index ? ", " : ""}{otherRepository || !onOpenIssue ? label
      : <button type="button" className="agent-history__issue" data-open-issue={number} onClick={() => onOpenIssue(number)}>{label}</button>}</span>;
  });
}

function NextTasks({ next }) {
  return <div className="agent-history__next">
    <h4>Next for this work</h4>
    <ol>{next.issues.map((issue, index) => <li key={issue.issue_number} data-issue-number={issue.issue_number}>
      <strong>{`#${issue.issue_number}`}</strong> <span>{REASONS[issue.reason] || "Reason unavailable"}</span>
      {index === 0 && next.onSwitch ? <>
        <button type="button" className="plank" data-action="switch-next" disabled={!!next.blocked} title={next.blocked || undefined}
          onClick={() => next.onSwitch(issue)}>Switch to this task</button>
        {next.blocked ? <small>{next.blocked}</small> : null}
      </> : null}
    </li>)}</ol>
  </div>;
}

function Row({ row, pm, onOpenIssue }) {
  const [open, setOpen] = useState(false);
  const id = useId(), tool = toolOf(row);
  const facts = [
    ["Tool and account", row.environment || (tool ? `${tool} (not one of this project's tools)` : "Not recorded")],
    ["Thinking", reasoningName(row.reasoning) || TOOL_DEFAULT],
    ["Messages", Number.isFinite(row.posts) ? String(row.posts) : ""],
    // An old record keeps what it was written with (work-slots FR-019).
    ["Name in the old record", row.recordedName],
  ].filter(([, value]) => value);
  return <li className="agent-history__row" data-session-id={row.key} data-role={row.role || undefined} data-live={row.live ? "" : undefined}>
    <div className="agent-history__task"><Tasks row={row} pm={pm} onOpenIssue={onOpenIssue} /></div>
    <div className="agent-history__tool">{[row.role === "pm" && !row.issues.length ? "" : KINDS[row.role], tool, row.many ? "" : row.model || (tool && TOOL_DEFAULT)].filter(Boolean).join(" · ") || "Tool not recorded"}</div>
    <div className="agent-history__period">{periodOf(row)}</div>
    <div className="agent-history__result">{resultOf(row)}</div>
    <div className="agent-history__actions">
      {row.onOpen ? <button type="button" className="plank" data-action="open-session" onClick={row.onOpen}>Open its session</button> : null}
      <button type="button" className="plank" data-action="details" aria-expanded={open} aria-controls={id} onClick={() => setOpen(!open)}>{open ? "Hide details" : "Details"}</button>
    </div>
    <div className="agent-history__details" id={id} hidden={!open}>
      <dl>{facts.map(([label, value]) => <div key={label}><dt>{label}</dt><dd>{value}</dd></div>)}</dl>
      {row.next ? <NextTasks next={row.next} /> : null}
    </div>
  </li>;
}

// A task that is being put aside for the next one, until that is over.
function Switches({ switches }) {
  if (!switches.length) return null;
  return <ul className="agent-history__switches" aria-label="Task switches">{switches.map(item => <li key={item.key}>
    <span role="status">{item.progress}</span>
    {item.onCancel ? <button type="button" className="plank" data-action="cancel-switch" disabled={item.pending} onClick={item.onCancel}>Cancel switch</button> : null}
    {item.onRecover ? <button type="button" className="plank" data-action="open-saved-work" onClick={item.onRecover}>Open Tasks</button> : null}
    {item.onContinue ? <button type="button" className="plank" data-action="continue-saved-work" disabled={item.disconnected || item.continuing}
      onClick={item.onContinue}>{item.continuing ? "Continuing saved work…" : "Continue saved work"}</button> : null}
  </li>)}</ul>;
}

export function AgentHistory({ error, pm, projectName, repository, rows, older = 0, complete, switches, notice, onOpenIssue }) {
  const [shown, setShown] = useState(PAGE);
  return <section className="agents-surface" aria-label="Agent history">
    <header className="agent-history__heading">
      <h2>Agent history</h2>
      {projectName ? <span data-history-scope="">{`Project ${projectName}${repository ? ` · ${repository}` : ""}`}</span> : null}
    </header>
    <p className="agent-history__about">Each time a tool worked on a task in this project, newest first.</p>
    <p className="agent-history__error" role="status" hidden={!(error || notice)}>{error || notice}</p>
    <Switches switches={switches} />
    {rows.length ? <ul className="agent-history__rows" aria-label="Agent history">
      {rows.slice(0, shown).map(row => <Row key={row.key} row={row} pm={pm} onOpenIssue={onOpenIssue} />)}
    </ul> : <p className="agent-history__empty">{complete === false ? "The history could not be read in full." : "Nothing has run in this project yet."}</p>}
    {rows.length > shown ? <button type="button" className="plank agent-history__more" onClick={() => setShown(shown + PAGE)}>{`Show ${Math.min(PAGE, rows.length - shown)} more`}</button> : null}
    {rows.length <= shown && older > 0 ? <p className="agent-history__empty">{`${older} older ${older === 1 ? "record is" : "records are"} kept on this computer and not listed here.`}</p> : null}
  </section>;
}
