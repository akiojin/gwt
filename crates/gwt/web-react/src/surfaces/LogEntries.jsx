import { memo, useEffect, useState } from "react";
import { CopyMark } from "../components/CopyMark.jsx";
import { useSlidingMark } from "../hosts/useSlidingMark.js";
import { locale, say } from "../../../web/say.js";

const LEVELS = [["debug", say`All`], ["info", say`Info and up`], ["warn", say`Warnings and up`], ["error", say`Errors only`]];
const SCOPES = [["project", say`Project logs##scope`], ["global", say`gwt logs##scope`], ["commands", say`Commands`]];
const KINDS = [["messages", say`Messages between agents`], ["gh", "GitHub"], ["git", "Git"], ["docker", "Docker"], ["agent", say`Tasks and PM`], ["runner", say`Search index`]];

const clock = new Intl.DateTimeFormat("en-GB", { hour: "2-digit", minute: "2-digit", second: "2-digit" });
const day = new Intl.DateTimeFormat(locale, { month: "short", day: "numeric" });
const full = new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "long" });

function logTimeLabel(value, now = new Date()) {
  const date = new Date(value || NaN);
  if (Number.isNaN(date.getTime())) return value || "";
  const time = clock.format(date);
  return date.toDateString() === now.toDateString() ? time : `${day.format(date)} ${time}`;
}

const severityLabel = entry => String(entry.severity || "info").toUpperCase();
// A message between agents carries its kind and nothing else of a record.
const isMessage = entry => entry.fields?.kind === "messages";
const hasFields = entry => !isMessage(entry) && Object.keys(entry.fields || {}).length > 0;
const exitCode = entry => Number(entry.fields?.exit_code) || null;

// FR-029.
const PARTIAL = say`Only part of this output is left: gwt keeps at most the last 5,000 lines of each process, such as Git or Docker, and only the newest 1 MB of them reaches this list.`;

// FR-018: only what this screen already shows.
function logRecordText(entry) {
  return [`${entry.timestamp || ""} ${severityLabel(entry)} ${entry.source || "gwt"}`.trim(), entry.message,
    entry.partial && PARTIAL, entry.detail,
    hasFields(entry) && JSON.stringify(entry.fields, null, 2)].filter(Boolean).join("\n");
}

// FR-017: what a finished external command was, and how long it took.
function commandLabel({ fields }) {
  const seconds = Number(fields?.duration_ms) / 1000;
  return [fields?.label, seconds >= 0 && `${seconds < 10 ? seconds.toFixed(1) : Math.round(seconds)} s`].filter(Boolean).join(" · ");
}

function CopyButton({ entry, copied, onCopy }) {
  return <button type="button" className="text-button logs-copy-button" data-said={copied ? "copied" : undefined} onClick={() => onCopy(entry, logRecordText(entry))}>
    <CopyMark copied={copied === true} /><span aria-live="polite">{copied === undefined ? say`Copy diagnostics` : copied ? say`Copied` : say`Could not copy`}</span>
  </button>;
}

function LogDetail({ entry }) {
  const date = new Date(entry.timestamp || NaN);
  return <div className="logs-entry-more">
    {!Number.isNaN(date.getTime()) && <time className="logs-detail-meta" dateTime={entry.timestamp}>{full.format(date)}</time>}
    <span className="logs-detail-meta">{entry.place ? say`${entry.source} in ${entry.place}` : entry.source || "gwt"}</span>
    {entry.partial && <p className="logs-partial">{PARTIAL}</p>}
    {entry.command && !entry.note && !entry.partial && !entry.detail && <p className="logs-partial">{entry.running ? say`It has printed nothing yet.` : say`It printed nothing.`}</p>}
    {entry.detail && <pre className={`logs-detail-block${entry.command ? " logs-output" : ""}`} tabIndex={entry.command ? 0 : undefined}>{entry.detail}</pre>}
    {hasFields(entry) && !entry.command && <pre className="logs-detail-block">{JSON.stringify(entry.fields, null, 2)}</pre>}
  </div>;
}

const LogRow = memo(function LogRow({ entry, open, severity, copied, onSelect, onCopy, onOpenIssue }) {
  const code = exitCode(entry);
  const command = commandLabel(entry);
  const exit = code !== null && <span className="logs-exit-code">{say`Exit code ${code}`}</span>;
  return (
    <div className={`logs-entry ${severity}${open ? " selected" : ""}`} data-log-id={entry.id}>
      <button type="button" className="logs-entry-main" aria-expanded={open} onClick={() => onSelect(entry)}>
        <span className="logs-entry-time">{logTimeLabel(entry.timestamp)}</span>
        <span className="logs-severity">{severityLabel(entry)}</span>
        <span className="logs-entry-source" title={entry.source || "gwt"}>{entry.source || "gwt"}</span>
        <span className="logs-entry-text">
          <span className="logs-entry-message">{entry.message || say`(empty log event)`}</span>
          {command && <span className="logs-entry-command">{command}</span>}
          {entry.running && <span className="logs-entry-command">{say`Running`}</span>}
          {severity !== "error" && exit}
          {entry.partial && <span className="logs-entry-command">{say`Partial output`}</span>}
        </span>
      </button>
      {open && <LogDetail entry={entry} />}
      {(open || severity === "error" || entry.issue) && <div className="logs-entry-actions">
        {severity === "error" && exit}
        {entry.issue && onOpenIssue && <button type="button" className="text-button logs-open-task" onClick={() => onOpenIssue(entry.issue)}>{say`Open task #${entry.issue}`}</button>}
        {(open || severity === "error") && onCopy && <CopyButton entry={entry} copied={copied} onCopy={onCopy} />}
      </div>}
    </div>
  );
});

function Choice({ name, label, options, value, counts, onChange }) {
  const choices = useSlidingMark('[aria-pressed="true"]');
  return <div className={`logs-choice logs-${name}`} role="group" aria-label={label} ref={choices}>
    {options.map(([id, text]) => <button type="button" key={id} {...{ [`data-log-${name}`]: id }}
      aria-pressed={value === id} onClick={() => onChange(id)}>
      {text}{counts && <> <span className="logs-count">{counts[id]}</span></>}
    </button>)}
  </div>;
}

// FR-023. The browser saves exactly the text that is shown.
function Exported({ exported: { busy, error, fileName, text, records }, onClose }) {
  const [href, setHref] = useState(null);
  useEffect(() => {
    if (!text) return undefined;
    const url = URL.createObjectURL(new Blob([text], { type: "application/x-ndjson" }));
    setHref(url);
    return () => URL.revokeObjectURL(url);
  }, [text]);
  return <div className="logs-export">
    <p role={error ? "alert" : "status"} className={error ? "logs-status error" : undefined}>
      {busy ? say`Making the file...` : error ? say`The file was not made: ${error}`
        : records === 1
          ? say`The file holds 1 record of this list. Keys, tokens, sign-in values, mail addresses and personal folder names are taken out. The messages between agents are not in it.`
          : say`The file holds ${records} records of this list. Keys, tokens, sign-in values, mail addresses and personal folder names are taken out. The messages between agents are not in it.`}
    </p>
    {!busy && <div className="logs-export__actions">
      {text && href ? <a className="wizard-button is-compact" href={href} download={fileName}>{say`Save file`}</a> : null}
      <button type="button" className="text-button" onClick={onClose}>{say`Close`}</button>
    </div>}
    {text ? <details className="logs-export__contents"><summary>{say`See what is in the file`}</summary>
      <pre className="logs-detail-block" tabIndex={0}>{text}</pre></details> : null}
  </div>;
}

function Empty({ filtered, commands, machineOnly, onClearFilters }) {
  return <div className="logs-empty">
    <h3>{filtered ? say`No matching records` : commands ? say`No commands yet` : say`No records yet`}</h3>
    <p>{filtered ? say`No record fits the chosen level, process and text.` : commands ? say`Each command that gwt runs appears here with what it printed.` : machineOnly ? say`What gwt does appears here.` : say`What gwt and the agents do appears here.`}</p>
    {filtered && <button type="button" className="wizard-button" onClick={onClearFilters}>{say`Clear filters`}</button>}
  </div>;
}

const errorsText = count => (count === 1 ? say`1 error` : say`${count} errors`);
const warningsText = count => (count === 1 ? say`1 warning` : say`${count} warnings`);
const unreadText = ({ errors, warnings }) => {
  const counts = [errors && errorsText(errors), warnings && warningsText(warnings)].filter(Boolean);
  return say`Next unread: ${counts.length ? counts.reduce((list, item) => say`${list}, ${item}`) : ""}`;
};

export function LogsWindow({
  entries, total, loading, error, unread, scope, projects = [], otherProject = "", exported, severity, levelCounts, processKind, query, selectedEntryId, copyResult, normalizeSeverity,
  onRefresh, onUnread, onScope, onProject, onExport, onCloseExport, onSeverity, onProcessKind, onQuery, onClearFilters, onFocusWindow, onSelect, onCopy, onOpenIssue, onReportBug, messagesError, machineOnly = false,
}) {
  const [more, setMore] = useState(false);
  // On a phone the rest of the controls is folded away, but never a filter that hides records.
  const filtering = Boolean(processKind || query || otherProject);
  const commands = scope === "commands";
  const moreOpen = more || filtering;
  return (
    <div className={machineOnly ? "logs-root logs-root--page" : "logs-root"} onMouseDown={onFocusWindow}>
      {machineOnly ? <header className="logs-heading">
        <h1 tabIndex={-1}>{say`gwt logs`}</h1>
        <p>{say`What gwt itself did, with its updates. The log of a project is on the project's page.`}</p>
      </header> : null}
      <div className="logs-filter-bar" data-more={moreOpen}>
        {machineOnly ? null : <Choice name="scope" label={say`Log source`} options={SCOPES} value={scope} onChange={onScope} />}
        {scope === "project" && projects.length > 1 ? (
          <select className="logs-project-select logs-extra settings-select" aria-label={say`Project`} value={otherProject}
            onChange={event => onProject(event.target.value)}>
            {projects.map(project => <option key={project.key} value={project.current ? "" : project.key}>{project.name}</option>)}
          </select>
        ) : null}
        <button className="text-button logs-more-toggle" type="button" aria-expanded={moreOpen} disabled={filtering}
          aria-label={moreOpen ? say`Less log controls` : say`More log controls`}
          onClick={() => setMore(open => !open)}>{moreOpen ? say`Less` : say`More`}</button>
        <Choice name="level" label={say`Level`} options={LEVELS} value={severity} counts={levelCounts} onChange={onSeverity} />
        <select className="logs-process-kind-select logs-extra settings-select" aria-label={say`Process`} value={processKind}
          onChange={event => onProcessKind(event.target.value)}>
          <option value="">{say`All processes`}</option>
          {KINDS.map(([kind, label]) => scope !== "project" && kind === "messages" ? null : <option key={kind} value={kind}>{label}</option>)}
        </select>
        <input className="logs-search-input logs-extra" type="search" value={query} aria-label={say`Filter by text`}
          onInput={event => onQuery(event.target.value)} placeholder={say`Filter message, source, or fields`} />
        <div className="logs-tools">
          <button className="text-button logs-unread-button" type="button"
            hidden={!unread.errors && !unread.warnings} onClick={onUnread} title={say`Opens them one by one, the oldest first`}>
            {unreadText(unread)}
          </button>
          <button className="icon-button logs-extra" data-action="refresh-logs" aria-label={say`Refresh logs`} onClick={onRefresh}>↻</button>
          {commands ? null : <button type="button" className="wizard-button is-compact logs-extra" data-action="export-logs" disabled={loading || exported?.busy} onClick={onExport}>{say`Export diagnostics`}</button>}
          {onReportBug ? <button type="button" className="wizard-button is-compact logs-extra" data-action="report-bug" onClick={onReportBug}>{say`Report a gwt bug`}</button> : null}
        </div>
      </div>
      {exported ? <Exported exported={exported} onClose={onCloseExport} /> : null}
      {error && <div className="logs-status error" role="alert">{error}</div>}
      {messagesError && <div className="logs-status error" role="alert">{say`The messages between agents could not be read: ${messagesError}`}</div>}
      <section className="logs-timeline" aria-label={say`Log records`}>
        {!loading && !error && entries.length === 0 && <Empty machineOnly={machineOnly} filtered={total > 0} commands={commands} onClearFilters={onClearFilters} />}
        {entries.map(entry => (
          <LogRow key={entry.id} entry={entry} open={selectedEntryId === entry.id}
            severity={normalizeSeverity(entry.severity)}
            copied={copyResult?.id === entry.id ? copyResult.done : undefined} onSelect={onSelect} onCopy={onCopy} onOpenIssue={onOpenIssue} />
        ))}
      </section>
      <footer className="logs-foot">
        {!error && <span className={loading ? "logs-status info" : "logs-status"} role="status">
          {loading ? say`Loading logs...` : say`${entries.length} visible / ${total} total`}
        </span>}
        <span>{commands
          ? say`The newest 1,000 commands that gwt itself ran since it started, for all projects. Commands that agents ran are in their terminals.`
          : otherProject ? say`Newest 1,000 of today (UTC). Records are deleted after 30 days. Press ↻ to read newer records of this project.`
            : machineOnly ? say`Newest 1,000 of today (UTC). Records are deleted after 30 days. Press ↻ to read newer records.`
              : say`Newest 1,000 of today (UTC). Records are deleted after 30 days.`}</span>
      </footer>
    </div>
  );
}
