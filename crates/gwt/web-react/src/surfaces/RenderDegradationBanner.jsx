import { useStoreSelector } from "../store/useStoreSelector.js";
import { say } from "../../../web/say.js";

const selectState = state => state;

export function RenderDegradationBanner({ store, reload }) {
  const { count, visible } = useStoreSelector(store, selectState);
  if (!visible) return null;
  return (
    <div className="render-degradation-banner" role="alert" title={count === 1 ? say`1 update did not show` : say`${count} updates did not show`}>
      <span className="render-degradation-banner__title">{say`Part of this page did not update.`}</span>
      <span className="render-degradation-banner__detail">{say`Reload to see the latest.`}</span>
      <button type="button" className="render-degradation-banner__reload" onClick={reload}>{say`Reload`}</button>
      <button type="button" className="render-degradation-banner__dismiss" aria-label={say`Dismiss`} onClick={() => store.update(state => ({ ...state, visible: false }))}>×</button>
    </div>
  );
}
