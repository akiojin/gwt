import { PmRegistrationRepair } from "./PmRegistrationRepair.jsx";
import { useDrainControl, usePmSettingsFields } from "../hosts/usePmSettingsFields.js";

function explanation(key, text) {
  return text ? {
    "data-issue-explanation": text, "data-issue-explanation-key": key, "aria-description": text,
  } : {};
}

export function PmSettingsPanel({
  state, pmState, running, heading, member, avatar, editable, repairEnabled, repair, drain,
  error, errorId, help, onInterval, onAutoStart, onRestart, onRepair, onNavigate, onOpenMember,
}) {
  const fields = usePmSettingsFields(state, onInterval, onAutoStart);
  const drainHost = useDrainControl(drain);
  const loading = pmState.kind === "loading" ? help.loading : null;
  const blocked = pmState.kind === "blocked";
  const foreign = state.foreignProjectKey;
  const differentMember = state.memberId && state.runningMemberId && state.memberId !== state.runningMemberId;
  const pending = state.isRunning && state.runningAgentId && state.configuredAgentId && (
    differentMember || state.configuredAgentId !== state.runningAgentId ||
    (state.configuredModel && state.configuredModel !== state.runningModel) ||
    (state.configuredReasoning && state.configuredReasoning !== state.runningReasoning)
  );
  const profileKnown = Boolean(state.available && state.profileRevision && state.configuredAgentId);
  return <div className="settings-section">
    <h3 className="settings-section-heading">{heading}</h3>
    <div className="settings-field pm-watching" data-role="pm-watching">
      <span className="roster-avatar" aria-hidden="true" hidden={!member.name}>
        {avatar.imageUrl ? <img className="agent-avatar-image" alt="" src={avatar.imageUrl} /> : avatar.glyph}
      </span>
      <div>
        <span className="settings-label">Project Manager for this project</span>
        <p className="settings-help">{member.name ? `${member.name} is this device's Project Manager.`
          : member.known ? "To create a Project Manager, open First-run setup in Settings." : ""}</p>
      </div>
    </div>
    <p className="settings-status" data-role="pm-running-as" data-pm-state={pmState.kind}
      tabIndex={0} {...explanation("pm-running-as", "The agent, model and effort of the current Project Manager session. Saved profile changes apply after restart.")}>{running}</p>
    <p className="settings-status" data-role="pm-autonomy-status" role="status" aria-live="polite"
      hidden={!pmState.patrol} tabIndex={0} {...explanation("pm-autonomy-status", `${pmState.patrol}. ${help.patrol}`)}>{pmState.patrol}</p>
    <p className="settings-help">{help.patrol}</p>
    <button className="wizard-button" type="button" data-role="pm-restart" disabled={!editable || blocked}
      {...explanation("pm-restart", loading || help.restart)} onClick={() => onRestart(false)}>Restart Project Manager</button>
    <button className="wizard-button" type="button" data-role="pm-restart-new"
      disabled={!editable || (blocked && state.startBlock.kind !== "registration_review")}
      {...explanation("pm-restart-new", loading || help.restartNew)} onClick={() => onRestart(true)}>Restart with New Conversation</button>
    <button className="wizard-button" type="button" data-role="pm-repair" disabled={!repairEnabled}
      {...explanation("pm-repair", loading)} onClick={onRepair}>Repair PM registration</button>
    {state.restartError && <p className="settings-status" data-kind="error" role="alert"
      data-role="pm-restart-error">{state.restartError}</p>}
    <div className="pm-repair-options" hidden={!repair}>
      {repair && <PmRegistrationRepair {...repair.props} key={repair.receipt} />}
    </div>
    <div hidden={!drain} ref={drainHost} />
    <p className="settings-status" data-role="pm-pending-chip" hidden={!pending} tabIndex={0}
      {...explanation("pm-pending-chip", help.profile)}>{differentMember
        ? "This conversation stays with its original agent. Use Restart with New Conversation to switch to the dedicated Project Manager."
        : "Pending profile change — restart to apply."}</p>
    <button className="wizard-button" type="button" hidden={!foreign} disabled={!foreign}
      onClick={() => onNavigate(foreign)}>{foreign ? `Open project ${foreign}` : ""}</button>
    <p className="settings-status" data-role="pm-configured-profile" role="status" hidden={profileKnown}>
      {profileKnown ? "" : "Saved profile unavailable. Use Reload profile in the Project Manager's member details; any Agents draft is retained."}
    </p>
    <button className="wizard-button" type="button" data-role="pm-open-member" disabled={!editable || !state.memberId}
      {...explanation("pm-open-member", loading)} onClick={onOpenMember}>Edit member in Agents</button>
    <p className="settings-help">{help.profile}</p>
    <label className="settings-field">
      <span className="settings-label">Loop interval (seconds)</span>
      <input className="settings-input" type="number" min={help.minimum} step="1" data-role="pm-loop-interval"
        ref={fields.interval} disabled={!editable} aria-invalid={Boolean(error)} aria-describedby={errorId}
        {...explanation("pm-loop-interval", help.interval)} />
    </label>
    <p className="settings-help">{help.interval}</p>
    <p id={errorId} className="settings-status" data-role="pm-loop-interval-error" data-kind="error"
      role="alert" aria-live="polite" hidden={!error}>{error}</p>
    <span className="settings-label">When a project opens</span>
    <label className="settings-checkbox-label">
      <input type="checkbox" className="settings-checkbox" data-role="pm-auto-start" ref={fields.autoStart}
        disabled={!editable} {...explanation("pm-auto-start", help.autoStart)} />
      <span>Auto start when a project opens</span>
    </label>
    <p className="settings-help">{help.autoStart}</p>
  </div>;
}
