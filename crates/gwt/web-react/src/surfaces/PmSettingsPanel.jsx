import { SettingsRow } from "../components/SettingsRow.jsx";
import { PmRegistrationRepair } from "./PmRegistrationRepair.jsx";
import { useDrainControl, usePmSettingsFields } from "../hosts/usePmSettingsFields.js";
import { say, said } from "../../../web/say.js";

// Settings > PM (settings-and-profiles FR-037): what the Project Manager of
// this project does now, how to start it again, and how it works everywhere.
function explanation(key, text) {
  return text ? {
    "data-issue-explanation": text, "data-issue-explanation-key": key, "aria-description": text,
  } : {};
}

function State({ state, pmState, running, waiting, help, foreign, onNavigate }) {
  const pending = state.isRunning && state.runningAgentId && state.configuredAgentId && (
    (state.memberId && state.runningMemberId && state.memberId !== state.runningMemberId)
    || state.configuredAgentId !== state.runningAgentId
    || (state.configuredModel && state.configuredModel !== state.runningModel)
    || (state.configuredReasoning && state.configuredReasoning !== state.runningReasoning)
  );
  return <>
    <p className="settings-status" data-role="pm-running-as" data-pm-state={pmState.kind} tabIndex={0}
      {...explanation("pm-running-as", help.running)}>{running}</p>
    <p className="settings-status" data-role="pm-autonomy-status" role="status" aria-live="polite" hidden={!pmState.patrol}
      tabIndex={0} {...explanation("pm-autonomy-status", `${pmState.patrol}. ${help.patrol}`)}>{pmState.patrol}</p>
    <p className="settings-status" data-role="pm-pending-chip" hidden={!pending} tabIndex={0}
      {...explanation("pm-pending-chip", help.pending)}>{say`Pending change. Restart to use it.`}</p>
    {waiting ? <p className="settings-status" data-role="pm-waiting">{said(waiting)}</p> : null}
    {state.restartError ? <p className="settings-status" data-kind="error" role="alert" data-role="pm-restart-error">{state.restartError}</p> : null}
    {foreign ? <button className="wizard-button" type="button" onClick={() => onNavigate(foreign)}>{say`Open project ${foreign}`}</button> : null}
  </>;
}

export function PmSettingsPanel({
  state, pmState, running, terminal, heading, editable, repairEnabled, repair, drain,
  error, errorId, help, onInterval, onAutoStart, onRestart, onRepair, onNavigate, onOpenAccounts, onOpenTerminal,
}) {
  const fields = usePmSettingsFields(state, onInterval, onAutoStart);
  const drainHost = useDrainControl(drain);
  const loading = pmState.kind === "loading" ? help.loading : null;
  const blocked = pmState.kind === "blocked";
  return <div className="settings-section pm-settings">
    <h3 className="settings-card-title">{heading}</h3>
    <div className="settings-card">
      <SettingsRow title={say`Now`} details={<State {...{ state, pmState, running, help, onNavigate }} waiting={terminal.waiting} foreign={state.foreignProjectKey} />}>
        <button className="wizard-button" type="button" data-role="pm-terminal" hidden={!terminal.windowId}
          onClick={onOpenTerminal}>{say`Open PM terminal`}</button>
        <button className="wizard-button" type="button" data-role="pm-restart" disabled={!editable || blocked}
          {...explanation("pm-restart", loading || help.restart)} onClick={() => onRestart(false)}>{say`Restart Project Manager`}</button>
      </SettingsRow>
      <div hidden={!drain} ref={drainHost} />
      <SettingsRow title={say`Start over`} help={say`For when the conversation has gone wrong. The one so far stays in the history.`}>
        <button className="wizard-button" type="button" data-role="pm-restart-new"
          disabled={!editable || (blocked && state.startBlock.kind !== "registration_review")}
          {...explanation("pm-restart-new", loading || help.restartNew)} onClick={() => onRestart(true)}>{say`Restart with New Conversation`}</button>
      </SettingsRow>
      <SettingsRow title={say`Conversation it continues`} help={say`Choose another one if gwt holds the wrong conversation for this project.`}
        details={<div className="pm-repair-options" hidden={!repair}>
          {repair ? <PmRegistrationRepair {...repair.props} key={repair.receipt} /> : null}
        </div>}>
        <button className="wizard-button" type="button" data-role="pm-repair" disabled={!repairEnabled}
          {...explanation("pm-repair", loading)} onClick={onRepair}>{say`Choose again`}</button>
      </SettingsRow>
    </div>
    <h3 className="settings-card-title">{say`In every project`}</h3>
    <div className="settings-card">
      <SettingsRow title={say`Account and model`} help={say`gwt takes the first account in your order that has room, and always its strongest model.`}>
        <button className="wizard-button" type="button" data-role="pm-accounts" onClick={onOpenAccounts}>{say`Open accounts`}</button>
      </SettingsRow>
      <SettingsRow title={say`Check on tasks every (seconds)`} help={help.interval}
        details={<p id={errorId} className="settings-status" data-role="pm-loop-interval-error" data-kind="error"
          role="alert" aria-live="polite" hidden={!error}>{error}</p>}>
        <input className="settings-input" type="number" min={help.minimum} step="1" data-role="pm-loop-interval" aria-label={say`Check on tasks every, in seconds`}
          ref={fields.interval} disabled={!editable} aria-invalid={Boolean(error)} aria-describedby={errorId}
          {...explanation("pm-loop-interval", help.interval)} />
      </SettingsRow>
      <SettingsRow title={say`Start when a project opens`} help={help.autoStart}>
        <input type="checkbox" role="switch" className="settings-checkbox settings-switch" data-role="pm-auto-start" aria-label={say`Auto start when a project opens`}
          ref={fields.autoStart} disabled={!editable} {...explanation("pm-auto-start", help.autoStart)} />
      </SettingsRow>
    </div>
  </div>;
}
