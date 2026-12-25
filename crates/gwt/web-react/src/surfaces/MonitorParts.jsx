// The parts an agent's session is drawn with.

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
