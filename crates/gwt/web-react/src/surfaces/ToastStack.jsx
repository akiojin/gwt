import { memo } from "react";
import { StateIcon } from "../components/StateIcon.jsx";
import { say } from "../../../web/say.js";

// The transient cards in the corner (notification-toast-center FR-027). The
// last line says which project and task it is about.
const ToastRow = memo(function ToastRow({ row, className, activate, dismiss, finish, bindRow }) {
  const jump = row.activatable ? () => activate(row.id) : undefined;
  return (
    <div ref={node => bindRow(row.id, node)} className={className + "__item"}
      data-level={row.level} data-toast-id={row.toastId} data-leaving={row.leaving || undefined}
      role={jump && "button"} tabIndex={jump && 0} onClick={jump}
      onKeyDown={jump && (event => {
        if (event.target === event.currentTarget && (event.key === "Enter" || event.key === " ")) {
          event.preventDefault();
          jump();
        }
      })}
      onTransitionEnd={row.leaving ? () => finish(row.id) : undefined}>
      <div className={className + "__title"}>{row.title}</div>
      {row.dismissible !== false && (
        <button type="button" className={className + "__dismiss"} aria-label={say`Dismiss notification`}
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
