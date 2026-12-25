// Monitor's other views: terminals side by side and each agent's record. Only the open view is rendered.
import { AgentAvatar } from "./MonitorParts.jsx";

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

export function MonitorView({ view, split, history, onOpenIssue, onOpenAgents }) {
  if (view === "split") return <SideBySide {...split} />;
  if (view === "history") return <History agents={history} onOpenIssue={onOpenIssue} onOpenAgents={onOpenAgents} />;
  return null;
}
