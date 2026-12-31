import { useStoreSelector } from "../store/useStoreSelector.js";

const selectState = state => state;

export function RenderDegradationBanner({ store, reload }) {
  const { count, visible } = useStoreSelector(store, selectState);
  if (!visible) return null;
  return (
    <div className="render-degradation-banner" role="alert" title={`${count} ${count === 1 ? "update" : "updates"} did not show`}>
      <span className="render-degradation-banner__title">Part of this page did not update.</span>
      <span className="render-degradation-banner__detail">Reload to see the latest.</span>
      <button type="button" className="render-degradation-banner__reload" onClick={reload}>Reload</button>
      <button type="button" className="render-degradation-banner__dismiss" aria-label="Dismiss" onClick={() => store.update(state => ({ ...state, visible: false }))}>×</button>
    </div>
  );
}
