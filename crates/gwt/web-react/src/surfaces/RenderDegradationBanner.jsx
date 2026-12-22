import { useStoreSelector } from "../store/useStoreSelector.js";

const selectState = state => state;

export function RenderDegradationBanner({ store, reload }) {
  const { count, visible } = useStoreSelector(store, selectState);
  if (!visible) return null;
  const plural = count === 1 ? "update" : "updates";
  return (
    <div className="render-degradation-banner" role="alert">
      <span className="render-degradation-banner__title">Live view degraded</span>
      <span className="render-degradation-banner__detail">{`${count} ${plural} failed to render — displays may be stale. Reload to recover.`}</span>
      <button type="button" className="render-degradation-banner__reload" onClick={reload}>Reload</button>
      <button type="button" className="render-degradation-banner__dismiss" aria-label="Dismiss" onClick={() => store.update(state => ({ ...state, visible: false }))}>×</button>
    </div>
  );
}
