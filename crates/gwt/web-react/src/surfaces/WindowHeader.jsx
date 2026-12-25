import { useStoreSelector } from "../store/useStoreSelector.js";

const selectState = state => state;

// The name, the state and the controls above what a window shows.
export function WindowHeader({ store, onHome, onAgents, onRestart, onOpenIssue, onPress }) {
  const { title, tooltip, worktree, role, status, home, restart, openIssue } = useStoreSelector(store, selectState);
  const pressed = run => event => { event.stopPropagation(); run(); };
  return (
    <div className="titlebar" onPointerDown={event => { if (!event.target.closest("button")) onPress(); }}>
      <button type="button" className="icon-button" data-action="pm-home" aria-label="Back to Home" title="Back to Home" hidden={!home} onClick={onHome}>⌂</button>
      <button type="button" className="icon-button" data-action="pm-agents" aria-label="Back to Agent roster" title="Back to Agent roster" hidden={!home} onClick={onAgents}>←</button>
      <div className="title">
        <span className="title-text" title={tooltip}>{title}</span>
        {worktree ? (
          <span className="window-worktree-badge" role="img" aria-label={worktree.ariaLabel} title={worktree.title} data-worktree-form={worktree.form}
            data-worktree-label={worktree.label} data-worktree-symbol={worktree.symbol}>{worktree.shortLabel}</span>
        ) : <span className="window-worktree-badge" hidden />}
        <span className="window-role-badge" hidden={!role}>{role}</span>
        <span className={`status-chip ${status.state}`} hidden={!status.shown} title={status.title} aria-label={status.name}>
          <span className="status-dot" />
          <span className="status-label" title={status.title}>{status.label}</span>
        </span>
      </div>
      <div className="window-actions">
        <button type="button" className="icon-button" data-action="restart" aria-label="Restart agent" title="Restart agent" hidden={!restart} onClick={pressed(onRestart)}>↻</button>
        <button type="button" className="icon-button" data-action="open-issue" aria-label="Open Issue" title="Open Issue" hidden={!openIssue} onClick={pressed(onOpenIssue)}>⧉</button>
      </div>
    </div>
  );
}
