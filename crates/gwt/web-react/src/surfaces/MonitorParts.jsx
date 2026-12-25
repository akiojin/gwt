// The parts the Monitor's rows, its detail and an open session share.

const KINDS = { implementation: "Implementation", bug_fix: "Bug fix", design: "Design", verification: "Verification" };
const LEVELS = { level_1: "Level 1", level_2: "Level 2", level_3: "Level 3" };
export const kindLabel = kind => KINDS[kind] || "";
export const levelLabel = level => LEVELS[level] || "";

export function AgentAvatar({ kind, presetId, glyph, imageUrl }) {
  return (
    <span className="monitor-avatar" aria-hidden="true" data-avatar-kind={kind} data-avatar-preset={presetId || undefined}>
      {imageUrl ? <img className="agent-avatar-image" alt="" src={imageUrl} /> : glyph}
    </span>
  );
}

// What one session runs as. A fact nobody recorded is left out, not guessed.
export function SessionFacts({ issue, onOpenIssue, facts = [], open = [] }) {
  return (
    <>
    {open.length > 0 && (
      <section className="monitor-open" aria-label="Why it is not finished">
        <h3>Why it is not finished</h3>
        <dl className="monitor-facts">{open.map(([label, value]) => (
          <div className="monitor-fact" key={label} data-fact={label}><dt>{label}</dt><dd>{value}</dd></div>))}</dl>
      </section>
    )}
    <dl className="monitor-facts">
      {issue && <div className="monitor-fact" data-fact="Issue"><dt>Issue</dt><dd>{onOpenIssue
        ? <button type="button" className="monitor-link" data-action="open-issue-title" onClick={onOpenIssue}>{issue}</button> : issue}</dd></div>}
      {facts.map(([label, value]) => value && value !== "—"
        ? <div className="monitor-fact" key={label} data-fact={label}><dt>{label}</dt><dd>{value}</dd></div> : null)}
    </dl>
    </>
  );
}

export function SessionActions({ ready, onOpen, onAnswer, onTalk, onOpenIssue, onBoard, terminalOpen = false }) {
  return (
    <div className="monitor-actions">
      {onAnswer && <button type="button" className="wizard-button is-compact primary" data-action="answer" onClick={onAnswer}>Answer</button>}
      {!terminalOpen && <button type="button" className={`wizard-button is-compact${onAnswer ? "" : " primary"}`} data-action="open-session"
        disabled={!ready} onClick={onOpen}>{ready ? "Open session" : "Syncing terminal…"}</button>}
      {onTalk && <button type="button" className="wizard-button is-compact" data-action="talk" onClick={onTalk}>Talk</button>}
      {onOpenIssue && <button type="button" className="wizard-button is-compact" data-action="open-issue" onClick={onOpenIssue}>Open issue</button>}
      {onBoard && <button type="button" className="wizard-button is-compact" data-action="open-board" onClick={onBoard}>Board</button>}
    </div>
  );
}

// Why nothing new starts, above everything else (GitHub or provider limits,
// a stopped project, a full machine).
export function StartHolds({ holds = [] }) {
  return holds.length ? (
    <ul className="monitor-holds" aria-label="Why nothing new starts">{holds.map(hold => (
      <li key={hold.key} data-hold={hold.key} data-limit={hold.limit || undefined}>
        <b>{hold.title}</b><span>{hold.detail}</span>{hold.resume && <span className="monitor-hold-resume">{hold.resume}</span>}
      </li>
    ))}</ul>
  ) : null;
}

function PanelIssue({ number, title, onOpenIssue, children }) {
  return (
    <button type="button" className="monitor-panel-line" onClick={() => onOpenIssue(number)}>
      <b>#{number}</b><span>{title}</span>{children}</button>
  );
}

export function IssuePanels({ failures = [], ended = [], idle = [], next = [], waiting = 0, verification, onOpenIssue, onOpenIssues, onSelectMember }) {
  return (
    <>
      {ended.length > 0 && (
        <section className="monitor-panel" data-tone="danger" aria-label="Agents that ended">
          <h3>Agents that ended<span>{ended.length}</span></h3>
          <ul>{ended.map(agent => (
            <li key={agent.id} data-window-id={agent.id}>
              <span className="monitor-panel-line"><AgentAvatar {...agent.avatar} /><b>{agent.name}</b>
                <span>{agent.number ? `#${agent.number} ` : ""}{agent.title}</span><small>{agent.state}</small></span>
              <small>{agent.reason || "The terminal ended and its work was not finished."}{agent.attempts > 1 && ` Tried ${agent.attempts} times automatically.`}</small>
              <span className="monitor-actions">
                {agent.onResume && <button type="button" className="wizard-button is-compact primary" data-action="resume-ended" onClick={agent.onResume}>Resume</button>}
                {agent.number && <button type="button" className="wizard-button is-compact" data-action="open-issue" onClick={() => onOpenIssue(agent.number)}>Open issue</button>}
              </span>
            </li>
          ))}</ul>
        </section>
      )}
      {failures.length > 0 && (
        <section className="monitor-panel" data-tone="danger" aria-label="Could not start">
          <h3>Could not start<span>{failures.length}</span></h3>
          <ul>{failures.map(item => (
            <li key={item.number} data-issue-number={item.number}>
              <PanelIssue {...item} onOpenIssue={onOpenIssue} />
              {item.reason && <small>{item.reason}</small>}
            </li>
          ))}</ul>
        </section>
      )}
      {idle.length > 0 && (
        <section className="monitor-panel" aria-label="Free agents">
          <h3>Free agents<span>{idle.length}</span></h3>
          <div className="monitor-idle">{idle.map(agent => (
            <button key={agent.id} type="button" data-member-id={agent.id} title={`View ${agent.name} in Agent history`}
              onClick={() => onSelectMember(agent.id)}><AgentAvatar {...agent.avatar} />{agent.name}</button>
          ))}</div>
        </section>
      )}
      {next.length > 0 && (
        <section className="monitor-panel" aria-label="Next to start">
          <h3>Next to start{onOpenIssues && <button type="button" className="monitor-link" data-action="open-queue" onClick={onOpenIssues}>
            {waiting > next.length ? `See all ${waiting}` : "Open Issues"}</button>}</h3>
          <ol>{next.map((item, index) => (
            <li key={item.number} data-issue-number={item.number}>
              <PanelIssue {...item} onOpenIssue={onOpenIssue}><small>{index + 1}</small></PanelIssue>
              {item.reason && <small>{item.reason}</small>}
            </li>
          ))}</ol>
        </section>
      )}
      {verification && <small className="monitor-note">Verification runs on this machine: {verification.running} of {verification.capacity}</small>}
    </>
  );
}
