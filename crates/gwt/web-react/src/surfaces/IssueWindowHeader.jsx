// The issue an agent's own window belongs to, above its terminal.
export function IssueWindowHeader({ view, onAction }) {
  const { issueNumber, title, primary, secondary, actions } = view;
  return (
    <header className="issue-window-header" data-issue-number={issueNumber}>
      <div className="issue-window-header-main">
        <span className="issue-window-header-number">{`#${issueNumber}`}</span>
        <span className="issue-window-header-title">{title}</span>
        <span className="issue-window-header-badge knowledge-row-badge" data-tone={primary.tone} data-state-key={primary.key}>{primary.label}</span>
      </div>
      {secondary.length > 0 ? (
        <div className="issue-window-header-secondary">
          {secondary.map(item => <span key={item.key} className="issue-window-header-secondary-item knowledge-row-secondary-item" data-kind={item.kind} data-key={item.key}
            title={item.title || undefined}>{item.label}</span>)}
        </div>
      ) : null}
      <div className="issue-window-header-actions" role="group">
        {actions.map(action => (
          <button key={action.action} type="button" className="wizard-button" data-action={action.action} aria-label={action.aria}
            onClick={event => { event.stopPropagation(); onAction(action.action); }}>{action.label}</button>
        ))}
      </div>
    </header>
  );
}
