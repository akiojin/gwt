import { AskAutomaticCleanup, CLEANUPS } from "./SettingsMachine.jsx";
import { Help, SettingsRow } from "../components/SettingsRow.jsx";
import { SettingsSelect } from "../components/SettingsControls.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { say, said } from "../../../web/say.js";

const selectState = state => state;
const SAME = { off: say`Same as this computer (keep them)`, propose: say`Same as this computer (only tell me)`, auto: say`Same as this computer (clean up automatically)` };

// The choice of this project for the folders of finished tasks. Until one is
// made, the project does what this computer does.
export function ProjectCleanup({ store, actions }) {
  const { cleanup, pending, asking, error } = useStoreSelector(store, selectState);
  const known = cleanup?.repository_known === true;
  const choices = [["", cleanup ? SAME[cleanup.device] : say`Loading…`], ...CLEANUPS];
  return <SettingsRow title={say`Folders of finished tasks`} help={say`What gwt does with the folder of a task once its issue is closed. It keeps whatever it cannot prove safe to delete.`}
    details={<>
      {cleanup && !known ? <Help>{say`This project has no repository on origin, so it does the same as this computer.`}</Help> : null}
      {asking ? <AskAutomaticCleanup onCancel={actions.cancel} onConfirm={actions.confirm} /> : null}
      {error ? <p className="settings-help settings-row-reason" role="alert">{said(error)}</p> : null}
    </>}>
    <SettingsSelect data-project-cleanup="" aria-label={say`Folders of finished tasks`} disabled={!known || pending} choices={choices}
      value={asking ? "auto" : cleanup?.project ?? ""} onChoose={mode => actions.choose(mode || null)} />
  </SettingsRow>;
}
