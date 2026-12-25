import { memo } from "react";
import { StateIcon } from "../components/StateIcon.jsx";

// The transient cards in the corner (notification-toast-center FR-027). An
// agent's card leads with its avatar and name; the last line says which
// project and issue it is about.
const ToastRow = memo(function ToastRow({ row, className, activate, dismiss, finish, bindRow }) {
  const jump = row.activatable ? () => activate(row.id) : undefined;
  return (
    <div ref={node => bindRow(row.id, node)} className={className + "__item"}
      data-level={row.level} data-toast-id={row.toastId} data-leaving={row.leaving || undefined}
      data-agent={row.agent ? "true" : undefined}
      role={jump && "button"} tabIndex={jump && 0} onClick={jump}
      onKeyDown={jump && (event => {
        if (event.target === event.currentTarget && (event.key === "Enter" || event.key === " ")) {
          event.preventDefault();
          jump();
        }
      })}
      onTransitionEnd={row.leaving ? () => finish(row.id) : undefined}>
      {row.agent && (
        <span className={className + "__avatar"} aria-hidden="true">
          {row.agent.imageUrl ? <img className="agent-avatar-image" src={row.agent.imageUrl} alt="" /> : row.agent.glyph}
        </span>
      )}
      <div className={className + "__title"}>{row.agent ? `${row.agent.name} · ${row.title}` : row.title}</div>
      {row.dismissible !== false && (
        <button type="button" className={className + "__dismiss"} aria-label="Dismiss notification"
          onClick={event => { event.stopPropagation(); dismiss(row.id); }}><StateIcon name="close" /></button>
      )}
      {row.message != null && <div className={className + "__message"}>{row.message}</div>}
      {row.source && <div className={className + "__source"}>{row.source}</div>}
    </div>
  );
});

export function ToastStack({ rows, ...props }) {
  return (
    <div className={props.className + "__list"}>
      {rows.map(row => <ToastRow key={row.id} row={row} {...props} />)}
    </div>
  );
}
