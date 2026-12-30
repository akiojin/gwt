// Settings > PM: every Project Manager of this computer (settings-and-profiles FR-039).
import { Help, SettingsRow } from "../components/SettingsRow.jsx";
import { SettingsButton } from "../components/SettingsControls.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { say, said } from "../../../web/say.js";

const selectState = state => state;

function Condition({ row }) {
  return <p className="settings-status" data-kind={row.state === "blocked" ? "error" : undefined} data-pm-state={row.state}>{row.text}</p>;
}

function Project({ row, own, actions }) {
  const fix = row.state === "blocked" && !own;
  return <SettingsRow title={row.name} data-pm-row={row.project_key} details={<Condition row={row} />}>
    {fix ? <SettingsButton onClick={() => actions.fix(row.project_key)} aria-label={say`Fix the PM of ${row.name}`}>{say`Fix`}</SettingsButton> : null}
    <SettingsButton onClick={() => actions.chat(row.project_key)} aria-label={say`Open the chat with the PM of ${row.name}`}>{say`Open chat`}</SettingsButton>
  </SettingsRow>;
}

function Overall({ row, start, startOverall, open }) {
  const { asked, error } = useStoreSelector(start, selectState);
  return <SettingsRow title={say`Overall PM`} data-pm-row="overall"
    help={say`You talk to it on Home. It passes your words on to the PM of each project and sums up what comes back.`}
    details={!row ? <p className="settings-status" data-pm-state="off">{say`Not in use on this computer. Each project has a PM of its own.`}</p>
      : <><Condition row={row} />{error ? <Help role="alert">{said(error)}</Help> : null}</>}>
    {(row?.starts ?? []).map(({ id, label }) => <SettingsButton key={id} data-pm-start={id} disabled={Boolean(asked)} onClick={() => startOverall(id)}>{asked === id ? say`Starting…` : label}</SettingsButton>)}
    {row ? <SettingsButton onClick={() => open.home()}>{say`Open Home`}</SettingsButton> : null}
  </SettingsRow>;
}

export function PmOverview({ store, projectKey, open, start, startOverall }) {
  const { view, error } = useStoreSelector(store, selectState);
  return <div data-pm-overview="">
    <h3 className="settings-card-title">{say`Project Managers`}</h3>
    <div className="settings-card">
      {error ? <Help role="alert">{said(error)}</Help> : null}
      {!view && !error ? <Help role="status">{say`Reading how they are…`}</Help> : null}
      {view ? <>
        <Overall row={view.overall} start={start} startOverall={startOverall} open={open} />
        {view.projects.map(row => <Project key={row.project_key} row={row} own={row.project_key === projectKey} actions={open} />)}
      </> : null}
    </div>
  </div>;
}
