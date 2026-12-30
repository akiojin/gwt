import { useStoreSelector } from "../store/useStoreSelector.js";
import { say } from "../../../web/say.js";

const selectState = state => state;
const PM_STATES = { starting: say`Starting`, running: say`Running`, limit: say`At its limit`, stopped: say`Stopped`, absent: say`Not running` };

// The version of gwt and the state of the Project Manager, in the bar at the
// bottom. The check for updates stands between the two (update-cta.js).
export function FooterInfo({ store, onVersion }) {
  const { version, pm } = useStoreSelector(store, selectState);
  return (
    <>
      <span className="app-version" id="app-version" role="button" tabIndex={0} hidden={!version} title={version || undefined} onClick={onVersion}
        onKeyDown={event => {
          if (event.key !== "Enter" && event.key !== " ") return;
          event.preventDefault();
          onVersion();
        }}>{version}</span>
      <span className="update-check" id="update-check" />
      <span className="app-foot__pm" id="app-foot-pm" data-pm-state={pm.state} data-pm-paused={pm.paused} title={pm.title}>{say`PM: ${PM_STATES[pm.state]}`}</span>
    </>
  );
}
