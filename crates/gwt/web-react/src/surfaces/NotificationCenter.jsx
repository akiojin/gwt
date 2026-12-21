import { createPortal } from "react-dom";
import { ToastStack } from "./ToastStack.jsx";

export function NotificationCenter({
  parent, drawerRef, open, categories, categoryCounts, categoryLabels, close, clearAll, rows, ...stack
}) {
  // Keep the backdrop and drawer siblings in the shell without taking ownership of the shell.
  return createPortal(
    <>
      <div className="op-drawer-backdrop notification-center-backdrop" id="notification-center-backdrop"
        data-open={open} hidden={!open} onClick={close} />
      <aside ref={drawerRef} className="op-drawer notification-center-drawer" id="notification-center"
        role="dialog" aria-modal="true" aria-labelledby="notification-center-title" tabIndex={-1}
        data-open={open} hidden={!open}>
        <header className="op-drawer__header">
          <h2 className="op-drawer__title" id="notification-center-title">Notifications</h2>
          <div className="notification-center__actions">
            <button type="button" className="notification-center__clear" onClick={clearAll}>Clear all</button>
            <button type="button" className="op-drawer__close" aria-label="Close notifications" onClick={close}>×</button>
          </div>
        </header>
        <div className="op-drawer__body notification-center__body">
          <p className="notification-center__categories" aria-label="Notices by category">
            {categories.map(category => (
              <span key={category} className="notification-center__category notification-center__category-count"
                data-category={category}>{categoryLabels[category]} {categoryCounts[category]}</span>
            ))}
          </p>
          <p className="notification-center__empty" hidden={rows.length > 0}>No notifications yet</p>
          <aside className="notification-center" role="log" aria-live="polite" aria-label="Notification history">
            <ToastStack rows={rows} className="notification-center" categoryLabels={categoryLabels} {...stack} />
          </aside>
        </div>
      </aside>
    </>,
    parent,
  );
}
