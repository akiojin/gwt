import { useStoreSelector } from "../store/useStoreSelector.js";
import { say } from "../../../web/say.js";

const selectState = state => state;
const LOST = {
  title: say`Reconnecting...`,
  text: say`Connection to the gwt server was lost. Retrying automatically. What you type or press now does not reach gwt.`,
  steps: [],
};

// After a while it says since when, and what to look at (`long`).
export function ConnectionOverlay({ store }) {
  const { visible, long } = useStoreSelector(store, selectState);
  if (!visible) return null;
  const { title, text, steps } = long ?? LOST;
  return (
    <div className="connection-overlay" role="alert">
      <div className="connection-overlay__panel">
        <div className="connection-overlay__spinner" />
        <div className="connection-overlay__title">{title}</div>
        <div className="connection-overlay__detail">{text}</div>
        {steps.length ? <ul className="connection-overlay__steps">{steps.map(step => <li key={step}>{step}</li>)}</ul> : null}
      </div>
    </div>
  );
}
