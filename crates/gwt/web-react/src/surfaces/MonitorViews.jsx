// Monitor's other views: terminals side by side, each agent's record, and how
// the project's work ended. Only the open view is rendered.
import { AgentAvatar, kindLabel, levelLabel } from "./MonitorParts.jsx";

const resultLabel = value => value === "WaitingInput" ? "Waiting for input" : value ? value.charAt(0).toUpperCase() + value.slice(1) : "";

function SideBySide({ choices, note, onToggle }) {
  if (choices.length === 0) {
    return <p className="works-empty">No terminals to show. They appear here when agents start work.</p>;
  }
  const shown = choices.filter(choice => choice.shown);
  return (
    <>
      <div className="works-split-choices" role="group" aria-label="Terminals to show">
        {choices.map(choice => (
          <button key={choice.id} type="button" data-split-choice={choice.id} aria-pressed={choice.shown}
            onClick={() => onToggle(choice.id)}><AgentAvatar {...choice.avatar} />{choice.name}{choice.issue ? ` ${choice.issue}` : ""}</button>
        ))}
      </div>
      <p className="works-split-note" role="status" hidden={!note}>{note}</p>
      <div className="works-split-grid">
        {shown.map(choice => (
          <section key={choice.id} className="works-split-pane" aria-label={`${choice.name} terminal`} data-window-id={choice.id}>
            <header>
              <AgentAvatar {...choice.avatar} />
              <b title={choice.title}>{choice.title}</b>
              <span className="work-state" data-state={choice.status}>{choice.state}</span>
              <button type="button" data-action="open-session" aria-label={`Open ${choice.name}'s session`} onClick={choice.onOpen}>Open</button>
            </header>
            <div className="works-split-host" />
          </section>
        ))}
      </div>
    </>
  );
}

function IssueLine({ number, title, onOpenIssue, children }) {
  const body = <><b>{number ? `#${number}` : "—"}</b><span>{title}</span>{children}</>;
  return number && onOpenIssue
    ? <button type="button" className="monitor-panel-line" data-open-issue={number} onClick={() => onOpenIssue(number)}>{body}</button>
    : <span className="monitor-panel-line">{body}</span>;
}

function HistoryCard({ agent, onOpenIssue }) {
  return (
    <section className="monitor-panel monitor-history-card" aria-label={agent.name} data-member-id={agent.id}>
      <h3><AgentAvatar {...agent.avatar} />{agent.name}{agent.pm && <span className="window-role-badge">PM</span>}</h3>
      <h4>Now</h4>
      {agent.now.length ? <ul>{agent.now.map(item => (
        <li key={item.id}><button type="button" className="monitor-panel-line" data-open-session={item.id} onClick={item.onOpen}>
          <b>{item.issue}</b><span>{item.title}</span><small>{item.state}</small></button></li>
      ))}</ul> : <p>Nothing right now</p>}
      <h4>Before</h4>
      {agent.past.length ? <ul>{agent.past.map(item => (
        <li key={item.id}><IssueLine number={item.number} title={item.title} onOpenIssue={onOpenIssue}>
          <small>{[resultLabel(item.result), item.at].filter(Boolean).join(" · ")}</small></IssueLine></li>
      ))}</ul> : <p>No recorded work yet</p>}
      {agent.more > 0 && <p>{agent.more} earlier</p>}
      {!agent.pm && <>
        <h4>Next</h4>
        {agent.next === null ? <p>The plan is not available.</p>
          : agent.next.length ? <ul>{agent.next.map(item => (
            <li key={item.number}><IssueLine {...item} onOpenIssue={onOpenIssue} /></li>
          ))}</ul> : <p>Not decided</p>}
      </>}
    </section>
  );
}

function History({ agents, onOpenIssue, onOpenAgents }) {
  return (
    <>
      <p className="roster-description">What each agent works on, has done, and starts next in this project.{" "}
        {onOpenAgents && <button type="button" className="monitor-link" data-action="open-agents" onClick={onOpenAgents}>Open the full table</button>}</p>
      {agents.length === 0 ? <p className="works-empty">No agents are registered yet.</p>
        : <div className="monitor-history">{agents.map(agent => <HistoryCard key={agent.id} agent={agent} onOpenIssue={onOpenIssue} />)}</div>}
    </>
  );
}

const minutesLabel = value => value == null ? "—" : value < 60 ? `${value}m` : `${Math.floor(value / 60)}h ${value % 60}m`;
const RESULT_COLUMNS = [["done", "Finished"], ["first_try", "First try"], ["sent_back", "Returned"], ["raised", "Raised"], ["gave_up", "Gave up"]];
const KIND_ORDER = ["design", "implementation", "bug_fix", "verification"];
const place = kind => { const index = KIND_ORDER.indexOf(kind); return index < 0 ? KIND_ORDER.length : index; };

export function sortedResults(rows = []) {
  return [...rows].sort((left, right) => place(left.kind) - place(right.kind)
    || String(right.level || "").localeCompare(String(left.level || "")) || right.done - left.done
    || String(left.model || left.tool).localeCompare(String(right.model || right.tool)));
}

function Results({ results, onReload }) {
  const { rows, error, loading } = results;
  return (
    <section className="monitor-results" aria-label="Results">
      <h3>Results by kind of work and level
        <button type="button" className="wizard-button is-compact" data-action="reload-results" disabled={loading} onClick={onReload}>{loading ? "Reading…" : "Read again"}</button></h3>
      <p className="roster-description">The Project Manager uses these to choose the level the next work starts at. Work starts low and goes up one level when it is returned. Design starts at Level 3.</p>
      {error ? <p className="monitor-results-error" role="alert">{error}</p>
        : !rows ? <p className="works-empty">Reading results…</p>
        : rows.length === 0 ? <p className="works-empty">No results yet. Each finished issue is counted here by its kind, level and model.</p>
        : (
          <table aria-label="Results">
            <thead><tr><th scope="col">Kind and level</th><th scope="col">Model</th>
              {RESULT_COLUMNS.map(([key, label]) => <th key={key} scope="col">{label}</th>)}<th scope="col">Median time</th></tr></thead>
            <tbody>{sortedResults(rows).map(row => (
              <tr key={[row.kind, row.level, row.tool, row.model].join(":")}>
                <td><b>{kindLabel(row.kind) || "Kind not set"}</b><small>{levelLabel(row.level) || "No level"}</small></td>
                <td>{row.model || "Tool default"}<small>{row.tool}</small></td>
                {RESULT_COLUMNS.map(([key, label]) => <td key={key} data-label={label}>{row[key]}</td>)}
                <td data-label="Median time">{minutesLabel(row.median_minutes)}</td>
              </tr>
            ))}</tbody>
          </table>
        )}
    </section>
  );
}

export function MonitorView({ view, split, history, results, onOpenIssue, onOpenAgents, onReload }) {
  if (view === "split") return <SideBySide {...split} />;
  if (view === "history") return <History agents={history} onOpenIssue={onOpenIssue} onOpenAgents={onOpenAgents} />;
  if (view === "results") return <Results results={results} onReload={onReload} />;
  return null;
}
