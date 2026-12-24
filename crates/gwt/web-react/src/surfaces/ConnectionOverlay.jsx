import { useStoreSelector } from "../store/useStoreSelector.js";

const selectVisible = state => state.visible;

export function ConnectionOverlay({ store }) {
  if (!useStoreSelector(store, selectVisible)) return null;
  return (
    <div className="connection-overlay" role="alert">
      <div className="connection-overlay__panel">
        <div className="connection-overlay__spinner" />
        <div className="connection-overlay__title">Reconnecting...</div>
        <div className="connection-overlay__detail">
          Connection to the gwt server was lost. Retrying automatically. What you type or press now does not reach gwt.
        </div>
      </div>
    </div>
  );
}
