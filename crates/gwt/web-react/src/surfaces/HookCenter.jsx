const healthLabels = {
  ready: "Ready", needs_attention: "Needs attention", self_healed: "Self healed",
  degraded: "Degraded", inactive: "Inactive", waiting_for_first_hook_event: "Waiting for first hook event",
};
const repairLabels = {
  materialize_managed_git_hooks: "Materialize managed Git hooks",
  regenerate_managed_provider_configs: "Regenerate managed provider configs",
  verify_codex_hook_trust: "Verify Codex hook trust",
  start_new_agent_session: "Start a new agent session",
};

const userHookTimings = [["session_start", "Session start"], ["stop", "Stop"]];
const userHookStates = { ready: "Registered", missing: "Script missing", not_a_file: "Not a file", not_executable: "Not executable" };

import { useHookAuditStatus } from "../hosts/useHookAuditStatus.js";

function Section({ title, children, role }) {
  return <section className="settings-section" data-role={role}>
    <h3 className="settings-section-heading">{title}</h3>
    {children}
  </section>;
}

function Help({ children }) {
  return <p className="settings-help">{children}</p>;
}

function Field({ label, value, fallback = "Unknown" }) {
  return <Help>{label}: {String(value ?? fallback)}</Help>;
}

function List({ label, items, empty = "None reported", format = String }) {
  return <>
    <h4 className="settings-label">{label}</h4>
    {Array.isArray(items) && items.length
      ? <ul className="settings-help">{items.map((item, i) => <li key={i}>{format(item)}</li>)}</ul>
      : <Help>{empty}</Help>}
  </>;
}

function Health({ health = {} }) {
  return <>
    <p className="settings-help" data-role="hook-health" data-status={healthLabels[health.status] ? health.status : "unknown"}>
      Hook health: {healthLabels[health.status] || "Unknown"}
    </p>
    <Field label="Last event" value={health.last_event} />
    <Field label="Last event at" value={health.last_event_at} />
    {health.pending_discussion && <Field label="Pending discussion" value={health.pending_discussion.proposal_title || health.pending_discussion.proposal_label} />}
    {health.pending_goal && <Field label="Pending goal" value={health.pending_goal.condition || health.pending_goal.proposal_title} />}
    <List label="Issues" items={health.issues} />
    <List label="Slow handlers" items={health.slow_handlers} empty="None reported (profiling is opt-in)"
      format={h => `${h.event} · ${h.handler} · ${h.duration_ms} ms`} />
  </>;
}

const readStates = { present: "Readable JSON", missing: "Missing", unreadable: "Unreadable", invalid_json: "Invalid JSON" };
const providerNames = { claude: "Claude", codex: "Codex" };

function Configuration({ report }) {
  const config = report.configuration_audit;
  return <>
    <Section title="Configuration and binaries">
      <Field label="Asset root" value={config?.asset_root} />
      <Field label="Managed generator binary" value={report.managed_hook_bin} />
      <Field label="GWT_BIN_PATH" value={config?.gwt_bin_path} fallback="Not set" />
      <Field label="GWT_HOOK_BIN" value={config?.gwt_hook_bin} fallback="Not set" />
      <Help>Environment values describe the current GUI caller, not each running agent session. Generated fallback observations are separate; existing sessions are not upgraded by this audit.</Help>
      <Field label="Opt-in profile path" value={config?.profile_path} fallback="Not configured" />
      <Help>Displaying a profile path does not enable profiling.</Help>
      {!config && <Help>Configuration audit unavailable.</Help>}
      <Help>Readable JSON does not imply managed or trusted content. Unknown fallback means the command was not recognized, including unsupported PowerShell brace paths or legacy quoted invocations.</Help>
    </Section>
    {config?.configs?.map(entry => (
      <Section key={JSON.stringify([entry.provider, entry.path])} role="hook-config"
        title={`${providerNames[entry.provider] || entry.provider} configuration`}>
        <Field label="Path" value={entry.path} />
        <Field label="Read state" value={readStates[entry.state]} />
        {entry.error && <Help>{entry.error}</Help>}
        <List label="Observed generated fallbacks" items={entry.event_binaries} empty="None recognized"
          format={item => `${item.event} · ${item.fallback_binary ?? "Unknown"}`} />
      </Section>
    ))}
  </>;
}

function Discovery({ audit }) {
  const trust = audit?.trust;
  return <Section title="Codex discovery and trust">
    {!audit ? <Help>Codex audit unavailable or no Codex assets materialized.</Help> : <>
      <Field label="Discovery mode" value={audit.discovery_mode} />
      <List label="Expected hook paths" items={audit.expected_hook_paths} />
      {audit.error && <Help>{audit.error}</Help>}
      {!trust ? <Help>Trust inspection unavailable.</Help> : <>
        <Field label="Trust config" value={trust.config_path} />
        <List label="Trusted entries (exact stored hashes)" items={trust.trusted_entries} format={entry => `${entry.key} · ${entry.trusted_hash}`} />
        <List label="Missing managed events" items={trust.missing_managed_events} />
        <List label="Modified managed hooks" items={trust.modified_gwt_hooks} />
        <List label="Untrusted managed identities" items={trust.untrusted_gwt_hooks} />
      </>}
    </>}
  </Section>;
}

const outcomes = { unknown: "Outcome unknown", regenerated: "Managed configuration regenerated",
  no_changes: "No managed configuration changes reported" };

function Repair({ report, outcome }) {
  const plan = report.repair_plan;
  const action = name => repairLabels[name] || name;
  return <Section title="Managed configuration repair">
    <Help>Trust registration and a new agent session require separate verification. Regeneration does not confirm trust, launch success, or adoption by running sessions.</Help>
    <Field label="Latest audit" value={report.repair == null ? "Read-only" : "Included regeneration request"} />
    <Field label="Last repair" value={outcomes[outcome] || "No repair requested in this view"} />
    {!plan ? <Help>Repair plan unavailable.</Help> : <>
      <Help>Planned steps below are not evidence that they ran.</Help>
      <List label="Configuration regeneration steps" items={plan.automatic} format={action} />
      <List label="Separate user actions" items={plan.user_actions} format={action} />
      <List label="New session actions" items={plan.new_session_actions} format={action} />
    </>}
  </Section>;
}

function YourHooks({ data, draft, change }) {
  const hooks = Array.isArray(data.hooks) ? data.hooks : [];
  const timingLabel = timing => userHookTimings.find(([value]) => value === timing)?.[1] || timing;
  function register() {
    draft.submitted = true;
    change?.({ action: "register", timing: draft.timing, script: draft.script });
  }
  return <Section title="Your hooks">
    <Help>Register a script to run at a timing. Registered hooks are included in this audit. Registrations are saved on this computer, not in the repository.</Help>
    {data.error && <p className="settings-status" role="alert">{data.error}</p>}
    {!hooks.length && !data.error && <Help>No hooks are registered.</Help>}
    {hooks.map(({ timing, script, state }) => (
      <div key={JSON.stringify([timing, script])} className="settings-section" data-role="user-hook" data-state={state}>
        <h4 className="settings-label">{String(script).split(/[\\/]/).pop()}</h4>
        <Help>Timing: {timingLabel(timing)} · Location: {script}</Help>
        <Help>Audit: {userHookStates[state] || "Unknown"}</Help>
        <button type="button" className="wizard-button" data-action="remove-user-hook"
          aria-label={`Remove ${script} at ${timingLabel(timing)}`}
          onClick={() => change?.({ action: "remove", timing, script })}>Remove</button>
      </div>
    ))}
    <h4 className="settings-label">Register a hook</h4>
    {data.change_error && <p className="settings-status" data-role="user-hook-change-error" role="alert">{data.change_error}</p>}
    <label className="settings-field">
      <span>Timing</span>
      <select className="settings-select" data-role="user-hook-timing" aria-label="Timing"
        defaultValue={draft.timing} onChange={event => { draft.timing = event.target.value; }}>
        {userHookTimings.map(([value, label]) => <option key={value} value={value}>{label}</option>)}
      </select>
    </label>
    <label className="settings-field">
      <span>Script location</span>
      <input type="text" className="settings-input" data-role="user-hook-script" aria-label="Script location"
        placeholder=".gwt/hooks/notify.sh" defaultValue={draft.script} key={draft.revision}
        onInput={event => { draft.script = event.target.value; }} />
    </label>
    <button type="button" className="wizard-button" data-action="register-user-hook" onClick={register}>Register</button>
  </Section>;
}

export function HookCenter({ panel, projectRoot, available, state, repairReason, draft, onRefresh, onRepair, onChangeUserHook }) {
  const status = !available ? "unavailable" : state.pending
    ? state.repairRequested ? "repairing" : "loading" : state.error ? "error" : state.report ? "loaded" : "idle";
  useHookAuditStatus(panel, status);
  const loaded = status === "loaded";
  const pending = status === "loading" || status === "repairing";
  const report = state.report;
  return <>
    <Section title="Hook Center">
      <Field label="Project" value={projectRoot} fallback="No project" />
      <Help>Audit managed hook configuration without changing it. Regeneration changes managed entries only; user hooks and unrelated settings are preserved.</Help>
      <div className="settings-section">
        <button type="button" className="wizard-button" data-action="refresh-hook-audit"
          disabled={!available || pending} onClick={() => onRefresh?.()}>{state.error ? "Retry" : "Refresh audit"}</button>
        <button type="button" className="wizard-button" data-action="repair-managed-hooks"
          disabled={!available || pending || !!repairReason} onClick={() => onRepair?.()}>Regenerate managed hooks</button>
      </div>
      {!available && <Help>{projectRoot ? "Switch to this project to audit managed hooks." : "Open a project to audit managed hooks."}</Help>}
      {available && state.lastRepairOutcome === "unknown" && status !== "repairing" &&
        <Help>Repair outcome unknown. The previous request may still be running; this audit does not confirm completion. Refresh the audit before deciding whether to try regeneration again.</Help>}
      {pending && <p className="settings-status" role="status">{state.repairRequested ? "Regenerating managed hook configuration…" : "Loading hook audit…"}</p>}
      {available && !pending && repairReason && <Help>{repairReason}</Help>}
      {status === "error" && <p className="settings-status" role="alert">{state.error}</p>}
      {status === "idle" && <Help>Select Hook Center or refresh to read the current audit.</Help>}
      {loaded && <Health health={report.health || {}} />}
    </Section>
    {loaded && <>
      <Configuration report={report} />
      <Discovery audit={report.codex_hook_audit} />
      <Repair report={report} outcome={state.lastRepairOutcome} />
      <YourHooks data={report.user_hooks || {}} draft={draft} change={onChangeUserHook} />
    </>}
  </>;
}
