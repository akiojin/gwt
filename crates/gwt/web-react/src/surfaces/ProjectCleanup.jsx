import { AskAutomaticCleanup, CLEANUPS } from "./SettingsMachine.jsx";
import { Help, SettingsRow } from "../components/SettingsRow.jsx";
import { SettingsSelect } from "../components/SettingsControls.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";

const selectState = state => state;
const nameOf = mode => CLEANUPS.find(([value]) => value === mode)?.[1].toLowerCase();

// The choice of this project for the folders of finished tasks. Until one is
// made, the project does what this computer does.
export function ProjectCleanup({ store, actions }) {
  const { cleanup, pending, asking, error } = useStoreSelector(store, selectState);
  const known = cleanup?.repository_known === true;
  const choices = [["", cleanup ? `Same as this computer (${nameOf(cleanup.device)})` : "Loading…"], ...CLEANUPS];
  return <SettingsRow title="Folders of finished tasks" help="What gwt does with the folder of a task once its issue is closed. It keeps whatever it cannot prove safe to delete."
    details={<>
      {cleanup && !known ? <Help>This project has no repository on origin, so it does the same as this computer.</Help> : null}
      {asking ? <AskAutomaticCleanup onCancel={actions.cancel} onConfirm={actions.confirm} /> : null}
      {error ? <p className="settings-help settings-row-reason" role="alert">{error}</p> : null}
    </>}>
    <SettingsSelect data-project-cleanup="" aria-label="Folders of finished tasks" disabled={!known || pending} choices={choices}
      value={asking ? "auto" : cleanup?.project ?? ""} onChoose={mode => actions.choose(mode || null)} />
  </SettingsRow>;
}
