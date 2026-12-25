import { useLayoutEffect, useRef } from "react";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { useModalDialog } from "../hosts/useModalDialog.js";
import { focusWithoutScroll } from "../hosts/focus.js";
import { LaunchAnswers, LaunchChecks, LaunchChoice, LaunchChoiceOrText, LaunchField, LaunchReasoning, LaunchSelect, LaunchText, LaunchToggle } from "../components/LaunchControls.jsx";

// Starting an agent by hand. gwt owns the wizard: it says which step this is
// and what can be chosen, and every choice goes back to it. What a person is
// writing, and what waits for an answer, comes from `launch-wizard-surface.js`.
const selectView = view => view;

const Section = ({ title, copy, children }) => (
  <section className="launch-section">
    <div className="launch-section-header"><div>
      <div className="launch-section-title">{title}</div>
      {copy ? <div className="launch-section-copy">{copy}</div> : null}
    </div></div>
    {children}
  </section>
);
const Grid = ({ children }) => <div className="launch-form-grid">{children}</div>;
const Note = ({ children, className = "" }) => <div className={`launch-note${className}`}>{children}</div>;
const Help = ({ children, className = "" }) => <div className={`launch-field-help${className}`}>{children}</div>;
const Summary = ({ items }) => (items || []).map((item, index) => (
  <div key={index} className="wizard-summary-item">
    <div className="wizard-summary-label">{item.label}</div>
    <div className="wizard-summary-value">{item.value}</div>
  </div>
));

// Only steps already reached can be opened again.
function Progress({ steps, actions }) {
  return (
    <aside className="wizard-progress-rail" aria-label="Launch progress">{steps.map(step => {
      const open = step.phase ? () => actions.goto(step.phase) : undefined;
      return (
        <div key={step.key} className="wizard-progress-step" data-state={step.state} data-clickable={open ? "true" : undefined}
          role={open ? "button" : undefined} tabIndex={open ? 0 : undefined} aria-label={open ? `Go to ${step.label} step` : undefined} onClick={open}
          onKeyDown={open ? event => { if (event.key === "Enter" || event.key === " ") { event.preventDefault(); open(); } } : undefined}>
          <span className="wizard-progress-marker" />
          <span className="wizard-progress-copy">
            <span className="wizard-progress-label">{step.label}</span>
            {step.detail ? <span className="wizard-progress-detail">{step.detail}</span> : null}
          </span>
        </div>
      );
    })}</aside>
  );
}

const Holder = ({ holder }) => (
  <Section title="Existing session" copy="Choose how to continue with the session already holding this work.">
    <Note>{holder.summary}</Note>
    {holder.reasons.map(reason => <Help key={reason}>{reason}</Help>)}
  </Section>
);

function Advisory({ advisory }) {
  if (!advisory.loading && !advisory.results.length) return null;
  return (
    <div className="launch-advisory" id="wizard-work-advisory">
      {advisory.loading ? (
        <div className="launch-advisory-loading">
          <span className="index-search-loading-dots">{[0, 1, 2].map(dot => <span key={dot} className="index-search-loading-dot" />)}</span>
          <span className="launch-advisory-loading-text">Searching related work…</span>
        </div>
      ) : <>
        <div className="launch-advisory-title">Related prior work — review before starting</div>
        {advisory.results.map((result, index) => (
          <div key={index} className="launch-advisory-item">
            <span className="launch-advisory-scope">{result.scope || "work"}</span>
            <span className="launch-advisory-item-title">{result.title || ""}</span>
            {result.subtitle ? <span className="launch-advisory-item-sub">{result.subtitle}</span> : null}
          </div>))}
      </>}
    </div>
  );
}

const Request = ({ request, actions }) => (
  <Section title="Register an Issue" copy="Optional — describe the work for the Plan Agent to turn into an Issue or SPEC. You can skip this.">
    <textarea className="launch-intake-input" rows={2} placeholder="e.g. register an issue for the login auth bug" value={request.draft}
      onChange={event => actions.writeRequest(event.target.value)} onBlur={actions.settleRequest} />
    <Advisory advisory={request.advisory} />
  </Section>
);

const StartMethod = ({ method, blocked, actions }) => (
  <button type="button" className={`start-method-button${method.pending ? " is-pending" : ""}${method.recommended ? " start-method-button--recommended" : ""}`}
    data-execution-intent={method.intent} disabled={!method.enabled || blocked} onClick={() => actions.useStartMethod(method.kind)}>
    <div className="start-method-head">
      <div className="start-method-title">{method.title}</div>
      {method.badge ? <div className="start-method-badge">{method.badge}</div> : null}
    </div>
    <div className="start-method-summary">{method.summary || ""}</div>
    {method.detail ? <div className="start-method-detail">{method.detail}</div> : null}
  </button>
);

const StartMethods = ({ groups, blocked, actions }) => (
  <Section title="Start methods" copy="Pick the safest next step for this agent on the selected branch.">
    <div className="start-method-list">{groups.map(group => (
      <div key={group.id} className={`start-method-group start-method-group--${group.id}`}>
        <div className="start-method-group-header">
          <div className="start-method-group-title">{group.title}</div>
          <div className="start-method-group-copy">{group.copy}</div>
        </div>
        {group.methods.map(method => <StartMethod key={method.kind} method={method} blocked={blocked} actions={actions} />)}
      </div>))}</div>
  </Section>
);

const Branches = ({ branches, actions }) => (
  <Section title="Open an existing branch" copy="Continue on a remote branch instead of creating a new work branch.">
    {branches.length ? <div className="start-method-list">{branches.map(branch => (
      <button key={branch.value} type="button" className="start-method-button" data-existing-branch={branch.value} onClick={() => actions.openBranch(branch.value)}>
        <div className="start-method-title">{branch.label}</div>
        <div className="start-method-summary">Continue on this branch (tracks the remote)</div>
      </button>))}</div> : <div className="start-method-summary">Fetching remote branches...</div>}
  </Section>
);

const Personality = ({ agent }) => agent.personality ? (
  <div className="assignee-traits">
    <span className="assignee-trait assignee-trait--personality">Personality <b>{agent.personality}</b></span>
  </div>
) : null;

const Assignees = ({ plan, send }) => <>
  <Section title="Issue" copy="The work this launch starts.">
    <div className="launch-static-value issue-plan-issue">#{plan.issue_number}</div>
  </Section>
  <Section title="Assignee candidates" copy="Registered agents in roster order. The first one that can take the launch is chosen; pick another to change it.">
    <div className="start-method-list assignee-list">{(plan.assignees || []).map(agent => (
      <button key={agent.agent_member_id} type="button" className={`start-method-button assignee-option${agent.selected ? " selected" : ""}`}
        data-agent-member-id={agent.agent_member_id} disabled={agent.available !== true} aria-pressed={Boolean(agent.selected)}
        onClick={() => { if (!agent.selected) send({ kind: "set_agent_member", agent_member_id: agent.agent_member_id }); }}>
        <div className="start-method-head">
          <div className="start-method-title">{agent.name}</div>
          {agent.selected ? <div className="start-method-badge">Assignee</div> : null}
        </div>
        <div className="start-method-summary">{agent.status || ""}</div>
        <Personality agent={agent} />
      </button>))}</div>
  </Section>
</>;

function Environment({ environment }) {
  return (
    <div className="launch-note launch-environment" role="note" data-priority={environment.priority ? String(environment.priority) : ""}>
      <div className="launch-environment__title">{`Execution environment · ${environment.name || ""}`}</div>
      <div className="launch-environment__detail">{environment.note || ""}</div>
      {(environment.skipped || []).map(skipped => (
        <div key={skipped.priority} className="launch-environment__skipped">{`${skipped.priority}. ${skipped.name} — ${skipped.reason}`}</div>))}
      <div className="launch-environment__detail">Execution environments are tried in the order of this project's list.</div>
    </div>
  );
}

function Plan({ plan, environment, fixedBranch, actions }) {
  const agent = (plan.assignees || []).find(candidate => candidate.selected);
  return <>
    <Section title="Assignee" copy="The agent this launch starts as.">
      <div className="launch-note issue-plan-assignee">
        <div className="launch-environment__title">{agent ? agent.name : "No agent assigned"}</div>
        {agent ? <Personality agent={agent} /> : null}
      </div>
      <button type="button" className="wizard-button issue-plan-change-assignee" onClick={() => actions.goto("settings")}>Change assignee</button>
    </Section>
    {environment ? <Section title="Execution environment" copy="Decided by the order of this project's list."><Environment environment={environment} /></Section> : null}
    <Section title="Plan" copy="What this launch sets up. Where the session runs is chosen below.">
      <Grid>
        {fixedBranch ? <LaunchField label="Branch" wide className="issue-plan-branch">
          <div className="launch-static-value">{plan.branch || ""}</div><Help>{plan.branch_detail || ""}</Help></LaunchField> : null}
        <LaunchField label="Permissions" wide className="issue-plan-permissions">
          <div className="launch-static-value">{plan.permissions || ""}</div><Help>A launch from this wizard always starts this way.</Help></LaunchField>
      </Grid>
    </Section>
  </>;
}

function Choices({ label, options, value, onChoose }) {
  return (
    <LaunchField label={label} wide>
      <div className="launch-choice-row">{(options || []).map(option => (
        <button key={option.value} type="button" className={`launch-choice-button${option.value === value ? " selected" : ""}`} data-agent-color={option.color || undefined}
          aria-pressed={option.value === value} onClick={() => onChoose(option.value)}>
          <span className="launch-choice-title">{option.color ? <span className="agent-dot" /> : null}{option.label}</span>
          {option.description ? <span className="launch-choice-detail">{option.description}</span> : null}
        </button>))}</div>
    </LaunchField>
  );
}

function Branch({ wizard: w, draft, actions }) {
  const send = actions.send, base = w.selected_branch_name;
  return (
    <Section title="Branch" copy="Choose the selected branch or create a new branch from it.">
      <Grid>
        <Choices label="Branch target" value={w.branch_mode} onChoose={value => send({ kind: "set_branch_mode", create_new: value === "create_new" })} options={[
          { value: "use_selected", label: "Use selected", description: base || "Launch on the selected branch" },
          { value: "create_new", label: "Create new", description: `Base · ${base || "selected branch"}` }]} />
        {w.branch_mode === "create_new" ? <>
          <Choices label="Branch type" options={w.branch_type_options} value={w.selected_branch_type}
            onChoose={value => { actions.settleBranch(); send({ kind: "set_branch_type", prefix: value }); }} />
          <LaunchField label="Branch name" wide>
            <input type="text" className="launch-input" aria-label="Branch name" placeholder="feature/my-task" value={draft}
              onChange={event => actions.writeBranch(event.target.value)} onBlur={actions.settleBranch} />
            <Help>{`Base branch · ${base || "selected"}`}</Help>
          </LaunchField>
        </> : <LaunchField label="Resolved target" wide><Note>{base || w.branch_name}</Note></LaunchField>}
      </Grid>
    </Section>
  );
}

const MODEL_HINTS = { grok: "Grok model id (blank = config)", muse: "Muse model id, e.g. muse-wonder-1.0 (blank = config)", qwen: "Qwen Code model id (blank = config)" };

function Model({ wizard: w, send }) {
  const change = model => send({ kind: "set_model", model });
  if (w.model_is_chosen) return (
    <LaunchField label="Model">
      <Note>{[w.selected_model || "Tool default", w.selected_reasoning].filter(Boolean).join(" · ")}</Note>
      <Help>gwt picks the model and reasoning for new work.</Help>
    </LaunchField>
  );
  if (MODEL_HINTS[w.selected_agent_id]) return <LaunchText label="Model" value={w.selected_model} placeholder={MODEL_HINTS[w.selected_agent_id]} onChange={change} />;
  if ((w.model_options || []).length || w.selected_agent_id === "codex" && w.selected_model)
    return <LaunchSelect label="Model" options={w.model_options || []} value={w.selected_model} onChange={change} />;
  return null;
}

const Agent = ({ wizard: w, speed, members, send }) => <>
  {members ? <>
    <LaunchSelect label="Agent" options={members.options} value={members.selected} onChange={value => send({ kind: "set_agent_member", agent_member_id: value })}>
      {members.explanation ? <Help>{members.explanation}</Help> : null}
    </LaunchSelect>
    <LaunchField label="Tool"><Note>{w.selected_agent_id || "Unavailable tool"}</Note></LaunchField>
  </> : <LaunchChoice label="Agent" options={w.agent_options || []} value={w.selected_agent_id} onChange={value => send({ kind: "set_agent", agent_id: value })} />}
  <Model wizard={w} send={send} />
  {w.model_fallback_notice ? <LaunchField label="Model changed" wide><Note>{w.model_fallback_notice}</Note></LaunchField> : null}
  {speed ? <LaunchChoice label="Speed" options={speed.options} value={speed.selected} onChange={value => send({ kind: "set_codex_speed", speed: value })}>
    {speed.unavailable ? <Help>{speed.unavailable}</Help> : null}
  </LaunchChoice> : null}
  {w.selected_agent_id === "claude" && w.show_fast_mode
    ? <LaunchToggle label="Fast mode" copy="Use Claude Code Fast mode" checked={w.fast_mode} onChange={enabled => send({ kind: "set_fast_mode", enabled })} /> : null}
  {w.show_reasoning ? <LaunchReasoning label={w.selected_agent_id === "grok" ? "Effort" : "Reasoning"} options={w.reasoning_options || []}
    value={w.selected_reasoning} onChange={reasoning => send({ kind: "set_reasoning", reasoning })} /> : null}
</>;

// What gwt says about the chosen tool: it has to be installed, updated or set
// up first, or gwt's safety hooks do not run in it.
const Setup = ({ setup, send }) => (
  <div className="launch-note launch-agent-setup" role="note" data-agent-id={setup.agent_id || ""} data-setup-kind={setup.kind || ""} aria-busy={Boolean(setup.pending)}>
    <div className="launch-agent-setup__title">{setup.title || ""}</div>
    <div className="launch-agent-setup__detail">{setup.detail || ""}</div>
    {setup.status ? <div className="launch-agent-setup__detail" role="status" aria-live="polite">{setup.status}</div> : null}
    {setup.action_label ? <button type="button" className="launch-choice-button launch-agent-setup__action" disabled={Boolean(setup.pending)}
      onClick={() => send({ kind: "run_agent_setup" })}>{setup.action_label}</button> : null}
  </div>
);

const SafetyHooks = ({ notice }) => (
  <div className="launch-note launch-agent-setup launch-safety-hooks" role="note">
    <div className="launch-agent-setup__title">No gwt safety hooks</div>
    <div className="launch-agent-setup__detail">{notice}</div>
  </div>
);

const PoolImpact = ({ impact }) => (
  <div className="launch-note launch-pool-impact" role="note" data-pool-action={impact.action || ""} data-agent-id={impact.agent_id || ""}>
    <div className="launch-pool-impact__title">{impact.title || ""}</div>
    <div className="launch-pool-impact__detail">{impact.detail || ""}</div>
  </div>
);

const Launch = ({ wizard: w, speed, members, send }) => (
  <Section title="Launch" copy="Choose what to launch on the selected branch.">
    <Grid>
      <LaunchChoice label="Target" options={w.launch_target_options || []} value={w.selected_launch_target}
        onChange={value => send({ kind: "set_launch_target", target: value === "shell" ? "shell" : "agent" })} />
      {w.show_agent_settings ? <Agent wizard={w} speed={speed} members={members} send={send} />
        : <LaunchField label="Shell" wide><Note>Open a plain shell in the selected branch and runtime.</Note></LaunchField>}
      {w.show_windows_shell ? <LaunchChoice label="Shell" options={w.windows_shell_options || []} value={w.selected_windows_shell}
        onChange={shell => send({ kind: "set_windows_shell", shell })} /> : null}
    </Grid>
    {w.show_agent_settings ? <>
      {w.agent_setup ? <Setup setup={w.agent_setup} send={send} /> : null}
      {w.safety_hooks_notice ? <SafetyHooks notice={w.safety_hooks_notice} /> : null}
      {w.issue_monitor_pool_impact ? <PoolImpact impact={w.issue_monitor_pool_impact} /> : null}
      {/* The settings of the scheduler are saved as shown, so they carry no such note. */}
      {w.issue_monitor_pool ? null : <Help className=" launch-override-note">Model, reasoning and speed chosen here apply to this launch only. They take priority over the execution environment's settings, and the agent's saved traits stay as they are.</Help>}
      {w.execution_environment ? <Environment environment={w.execution_environment} /> : null}
    </> : null}
  </Section>
);

function Hermes({ wizard: w, send }) {
  const set = field => value => send({ kind: "set_hermes_option", field, value });
  return (
    <Section title="Hermes options" copy="Provider, model, profile, toolsets and skills for the Hermes agent, listed from your ~/.hermes config. Blank fields use your hermes setup (config.yaml); pick Other… for values not in config.">
      <Grid>
        {w.model_is_chosen ? null : <>
          <LaunchChoiceOrText label="Provider" value={w.hermes_provider} choices={w.hermes_provider_options} onChange={set("provider")} placeholder="custom provider id" customLabel="Custom provider" />
          <LaunchChoiceOrText label="Model" value={w.selected_model} choices={w.hermes_model_options} onChange={model => send({ kind: "set_model", model })}
            placeholder="e.g. anthropic/claude-sonnet-4" customLabel="Custom model" />
        </>}
        <LaunchChoiceOrText label="Profile" value={w.hermes_profile} choices={w.hermes_profile_options} onChange={set("profile")} placeholder="custom profile name" customLabel="Custom profile" />
        <LaunchChecks label="Toolsets" value={w.hermes_toolsets} choices={w.hermes_toolset_options} onChange={set("toolsets")} placeholder="other toolsets, comma-separated (optional)" />
        <LaunchChecks label="Skills" value={w.hermes_skills} choices={w.hermes_skill_options} onChange={set("skills")} placeholder="other skills, comma-separated (optional)" />
        <LaunchText label="Max turns" type="number" value={w.hermes_max_turns} placeholder="e.g. 40 (optional)" onChange={set("max_turns")} />
        <LaunchToggle label="Safe mode" copy="Disable user config/plugins (also disables gwt hooks)" checked={w.hermes_safe_mode}
          onChange={enabled => send({ kind: "set_hermes_safe_mode", enabled })} />
      </Grid>
    </Section>
  );
}

const OpenCode = ({ wizard: w, send }) => (
  <Section title="OpenCode options" copy="Model and provider sign-in for the OpenCode agent. Blank model uses your OpenCode config.">
    <Grid><LaunchText label="Model" value={w.selected_model} placeholder="e.g. anthropic/claude-sonnet-4 (blank = config)" onChange={model => send({ kind: "set_model", model })} /></Grid>
  </Section>
);

const PoolOrder = ({ summary }) => summary ? (
  <div className="launch-note launch-agent-sets__order" role="note">{`The first member in the list fixes the launch tool. Only selected members using that tool are tried in order. If none is available, new launches wait; tools never switch automatically. After saving: ${summary}`}</div>
) : null;

// One set of settings for each candidate, in the order they are tried. gwt
// keeps one of them open for editing; the others show what they launch with.
function Sets({ pool, send, children }) {
  const last = pool.sets.length - 1;
  const button = (className, text, label, disabled, action) => (
    <button type="button" className={className} aria-label={label} disabled={Boolean(disabled)} title={typeof disabled === "string" ? disabled : undefined} onClick={() => send(action)}>{text}</button>);
  return (
    <div className="launch-agent-sets">
      {pool.sets.map((set, index) => {
        const name = `Agent Settings ${index + 1}`, open = index === pool.active_index;
        return (
          <section key={index} className={`launch-agent-set${open ? " is-open" : ""}`} data-agent-id={set.agent_id || ""} data-agent-member-id={set.agent_member_id || ""} aria-label={name}>
            <div className="launch-agent-set__header">
              <div className="launch-agent-set__heading">
                <div className="launch-section-title">{name}</div>
                {index === 0 ? <span className="launch-agent-set__badge">Launches first</span> : null}
              </div>
              <div className="launch-agent-set__actions">
                {open ? null : button("wizard-button is-compact", "Edit", `Edit ${name}`, false, { kind: "select_agent_settings_set", index })}
                {button("icon-button", "↑", `Move ${name} up`, index === 0, { kind: "move_agent_settings_set", index, to: index - 1 })}
                {button("icon-button", "↓", `Move ${name} down`, index === last, { kind: "move_agent_settings_set", index, to: index + 1 })}
                {button("icon-button", "−", `Remove ${name}`, pool.remove_disabled_reason, { kind: "remove_agent_settings_set", index })}
              </div>
            </div>
            <div className="launch-agent-set__body">{open ? children : <div className="wizard-confirm-summary"><Summary items={set.summary} /></div>}</div>
          </section>
        );
      })}
      <div className="launch-agent-sets__footer">
        {button("wizard-button is-compact", "＋ Add Agent Settings", "Add Agent Settings", pool.add_disabled_reason, { kind: "add_agent_settings_set" })}
        {[pool.add_disabled_reason, pool.remove_disabled_reason].filter(Boolean).map((reason, index) => <Help key={index}>{reason}</Help>)}
      </div>
      <PoolOrder summary={pool.resulting_summary} />
    </div>
  );
}

function Settings({ view, send }) {
  const w = view.wizard;
  const forms = <>
    <Launch wizard={w} speed={view.speed} members={view.members} send={send} />
    {w.show_hermes_options ? <Hermes wizard={w} send={send} /> : null}
    {w.show_opencode_options ? <OpenCode wizard={w} send={send} /> : null}
  </>;
  return <>
    {w.issue_monitor_pool?.sets?.length ? <Sets pool={w.issue_monitor_pool} send={send}>{forms}</Sets> : forms}
    {w.show_linked_issue ? <Section title="Linked issue" copy="Read-only: this agent will be linked to the originating issue.">
      <Grid><LaunchField label="Issue number"><div className="launch-static-value">{`#${w.linked_issue_number}`}</div></LaunchField></Grid>
    </Section> : null}
  </>;
}

const LIFECYCLES = { connect: "Connect", start: "Start", restart: "Restart", recreate: "Recreate", create_and_start: "CreateAndStart" };

const Runtime = ({ wizard: w, runtime, send }) => (
  <Section title="Runtime" copy="Choose where the session runs and how Docker services are used.">
    <Grid>
      {w.show_runtime_target ? <LaunchChoice label="Runtime target" options={w.runtime_target_options || []} value={w.selected_runtime_target}
        onChange={value => send({ kind: "set_runtime_target", target: value === "docker" ? "Docker" : "Host" })} /> : null}
      {runtime.service ? <LaunchSelect label="Docker service" options={w.docker_service_options} value={w.selected_docker_service}
        onChange={service => send({ kind: "set_docker_service", service })} /> : null}
      {runtime.lifecycle ? <LaunchSelect label="Docker lifecycle" options={w.docker_lifecycle_options} value={w.selected_docker_lifecycle}
        onChange={value => send({ kind: "set_docker_lifecycle", intent: LIFECYCLES[value] ?? "Connect" })} /> : null}
      {runtime.fixed ? <LaunchField label="Runtime target" wide><Note>{w.selected_runtime_target === "docker" ? "Docker" : "Host"}</Note></LaunchField> : null}
    </Grid>
    {w.runtime_target_note ? <Help className=" launch-runtime-note">{w.runtime_target_note}</Help> : null}
  </Section>
);

function Body({ view, actions }) {
  const { wizard: w, plan } = view, send = actions.send;
  return (
    <div className="wizard-main">
      <Progress steps={view.steps} actions={actions} />
      <div className="wizard-content-pane">
        <LaunchAnswers.Provider value={view.answered}>
          <fieldset className={`launch-panel${view.dimmed ? " wizard-disabled" : ""}`} disabled={view.locked}>
            {view.notes.map(note => <Note key={note.text} className={note.pending ? " launch-pending-note" : ""}>{note.text}</Note>)}
            {view.holder ? <Holder holder={view.holder} /> : null}
            {view.request ? <Request request={view.request} actions={actions} /> : null}
            {view.confirm ? <Section title="Confirm" copy="Review the launch configuration. Use the steps above or Back to change anything.">
              <div className="wizard-confirm-summary"><Summary items={w.launch_summary} /></div>
              <PoolOrder summary={w.issue_monitor_pool?.resulting_summary} />
            </Section> : null}
            {view.methods ? <StartMethods groups={view.methods} blocked={view.blocked} actions={actions} /> : null}
            {view.branches ? <Branches branches={view.branches} actions={actions} /> : null}
            {plan === "assignee" ? <Assignees plan={w.issue_plan} send={send} /> : null}
            {plan === "plan" ? <Plan plan={w.issue_plan} environment={w.execution_environment} fixedBranch={w.show_branch_controls === false} actions={actions} /> : null}
            {view.branch ? <Branch wizard={w} draft={view.branch.draft} actions={actions} /> : null}
            {view.settings ? <Settings view={view} send={send} /> : null}
            {view.runtime ? <Runtime wizard={w} runtime={view.runtime} send={send} /> : null}
          </fieldset>
        </LaunchAnswers.Provider>
      </div>
    </div>
  );
}

export function LaunchWizard({ store, actions, modalEl, dialogEl }) {
  const view = useStoreSelector(store, selectView);
  const cancel = useRef(null);
  useModalDialog(modalEl, dialogEl, { open: Boolean(view), stage: view?.busy ? "running" : "" });
  // A question about the session that holds this work starts on the answer that changes nothing.
  const asked = view?.holder?.fingerprint;
  useLayoutEffect(() => { if (asked && !cancel.current?.disabled) focusWithoutScroll(cancel.current); }, [asked]);
  if (!view) return null;
  return <>
    <div className="modal-header wizard-header"><div>
      <h2 className="wizard-title" id="wizard-title">{view.title}</h2>
      <div className="wizard-meta" id="wizard-meta">{view.meta}</div>
    </div></div>
    {view.error ? <div className="wizard-error" id="wizard-error" role="alert">{view.error}</div> : null}
    <div className="wizard-summary" id="wizard-summary"><Summary items={view.wizard?.launch_summary} /></div>
    <div className="modal-body" id="wizard-body">
      {view.message ? <div className="launch-panel wizard-disabled"><Note className=" launch-pending-note">{view.message}</Note></div> : null}
      {view.wizard ? <Body view={view} actions={actions} /> : null}
    </div>
    <div className="modal-footer wizard-footer"><div className="wizard-actions">
      {view.back ? <button type="button" className="wizard-button" id="wizard-back-button" disabled={view.back.disabled} onClick={actions.back}>{view.back.label}</button> : null}
      <button ref={cancel} type="button" className="wizard-button" id="wizard-cancel-button" disabled={view.cancel.disabled} onClick={actions.cancel}>{view.cancel.label}</button>
      {view.submit ? <button type="button" className={`wizard-button primary${view.submit.destructive ? " destructive" : ""}`} id="wizard-submit-button" disabled={view.submit.disabled} onClick={actions.submit}>{view.submit.label}</button> : null}
    </div></div>
  </>;
}
