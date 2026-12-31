import { say } from "../../../web/say.js";

// The name, the state and the controls above what a window shows.
export function WindowHeader({ view, onHome, onRestart, onOpenIssue, onPress }) {
  const { title, tooltip, worktree, role, status, home, restart, issue, reason } = view;
  const pressed = run => event => { event.stopPropagation(); run(); };
  return <>
    <div className="titlebar" onPointerDown={event => { if (!event.target.closest("button")) onPress(); }}>
      <button type="button" className="icon-button" data-action="pm-home" aria-label={say`Back to Home`} title={say`Back to Home`} hidden={!home} onClick={onHome}>⌂</button>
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
        <button type="button" className="icon-button" data-action="restart" aria-label={say`Restart agent`} title={say`Restart agent`} hidden={!restart} onClick={pressed(onRestart)}>↻</button>
        <button type="button" className="icon-button" data-action="open-issue" aria-label={say`Open the task`} title={say`Open the task`} hidden={!issue} onClick={pressed(onOpenIssue)}>⧉</button>
      </div>
    </div>
    {reason ? <p className="window-reason">{reason}</p> : null}
  </>;
}
