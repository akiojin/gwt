import { createUiStateStore } from "./ui-state-store.js";
import { ultrafastUnavailableReason } from "./launch-controls.js";
import { mountIsland } from "./react/islands.js";
import { say, said } from "./say.js";

// Starting an agent by hand (launch-wizard). gwt owns the wizard and sends it
// whole after every change; this keeps it with what only the page knows: what
// is being written, what waits for an answer, and whether the connection was
// lost meanwhile. `LaunchWizard.jsx` draws `launchWizardView` of it.
const CLOSED = Object.freeze({
  wizard: null, openError: null, opening: null,
  // The step that was asked for and locks the wizard until gwt answers.
  pending: null,
  // How many changes gwt has answered, and how many it will have once all that
  // were sent are. A wizard that reports for another reason counts none of them.
  answered: 0, awaiting: 0,
  // After a new connection the next wizard is the truth, whatever was sent.
  resync: false,
  // `sent` is what gwt has, `draft` what the field shows.
  branch: { draft: "", sent: "" }, request: { draft: "", sent: "" },
  advisory: { loading: false, results: [] },
});
// What was found, in the words of the screens that open it.
const SIMILAR_KINDS = { works: say`Earlier work`, issues: say`Task`, specs: say`Specification`, board: say`Message` };
const HOLDER_ACTIONS = ["stop_and_start_successor", "move_existing_pane"];
const ADVISORY_DELAY_MS = 280;

// The rail names the steps, gwt the phases it can go back to.
const STEP_PHASES = { path: "path", setup: "settings", runtime: "runtime", start: "confirm",
  // The three stages of a launch on an Issue.
  tool: "settings", plan: "runtime", confirm: "confirm" };

const METHOD_GROUPS = [
  { id: "recommended", title: say`Recommended`, copy: say`Best next step for the current state.` },
  { id: "available", title: say`Available`, copy: say`Other ways to start, resume, or focus this agent.` },
  { id: "unavailable", title: say`Unavailable`, copy: say`Requires saved settings, saved sessions, or a running agent.` },
];
// The resume methods open an earlier conversation again with its input on.
// Going on with a work as a new generation is the work's own action.
const METHOD_INTENTS = { continue_last_session: "resume", open_session_picker: "resume", focus_running_session: "focus" };
const PENDING_METHOD = { resume: say`Opening...`, focus: say`Focusing...`, launch: say`Preparing...` };

// Remote and local branches are one thing here: only the name is shown. The
// action keeps the name as gwt sent it.
const branchLabel = name => typeof name === "string" ? name.replace(/^origin\//, "") : name;
const holderOf = wizard => wizard?.holder_decision && typeof wizard.holder_decision === "object" ? wizard.holder_decision : null;
const canTarget = holder => Boolean(holder?.fingerprint && holder.holder_window_id);
const isHolderAction = action => HOLDER_ACTIONS.includes(action?.kind);
const isOpen = state => Boolean(state.wizard || state.openError || state.opening);
// A launch in progress cannot be called off from here.
const isLocked = state => Boolean(state.pending || state.wizard?.launch_materialization_pending);
// With no branch to choose, the Plan Agent makes one and can take a request.
const takesRequest = state => state.wizard?.show_branch_controls === false;

// Whether the next wizard answers the step that was asked for.
function answersPending({ pending }, next) {
  if (!isHolderAction(pending?.action)) return !next?.launch_materialization_pending;
  if (!next) return true;
  if (next.launch_materialization_pending) return false;
  if (next.error || next.hydration_error || pending.disconnected) return true;
  const holder = holderOf(next);
  return !holder || holder.fingerprint !== pending.action.fingerprint || holder.holder_window_id !== pending.action.window_id;
}

function withWizard(state, wizard) {
  const pending = state.pending && !answersPending(state, wizard) ? state.pending : null;
  if (!wizard) return { ...CLOSED, openError: state.openError, pending: state.openError ? pending : null };
  const name = wizard.branch_name || "";
  // A wizard that opens starts without the text written in the last one: that
  // text would be shown here but never reach the new launch.
  const base = state.wizard ? state : CLOSED;
  const answered = wizard.answered_actions ?? base.awaiting;
  const anew = !state.wizard || base.resync || answered < base.answered;
  return { ...base, wizard, pending, answered, awaiting: anew ? answered : base.awaiting, resync: false,
    branch: !state.wizard || name !== base.branch.sent ? { draft: name, sent: name } : base.branch };
}

function methodsOf(state) {
  const groups = new Map(METHOD_GROUPS.map(group => [group.id, []]));
  for (const method of state.wizard.start_methods || []) {
    const enabled = method.enabled !== false, intent = METHOD_INTENTS[method.kind] ?? "launch";
    const pending = state.pending?.action.kind === "use_start_method" && state.pending.action.method === method.kind;
    const group = groups.get(method.group) ?? groups.get(enabled ? "available" : "unavailable");
    group.push({ kind: method.kind, intent, enabled, pending, recommended: method.recommended === true, badge: said(method.badge), summary: said(method.summary),
      title: pending ? PENDING_METHOD[intent] : said(method.label), detail: said(enabled ? method.detail : method.disabled_reason) });
  }
  return METHOD_GROUPS.map(group => ({ ...group, methods: groups.get(group.id) })).filter(group => group.methods.length);
}

function speedOf(wizard) {
  if (wizard.selected_agent_id !== "codex" || !wizard.show_codex_speed) return null;
  const unavailable = ultrafastUnavailableReason(wizard.codex_ultrafast_unavailable_reason);
  const options = [{ value: "off", label: say`Off` }, { value: "fast", label: say`Fast` }];
  // A saved speed stays visible; the reason below says that it is unavailable.
  if (!unavailable || wizard.codex_speed === "ultrafast") options.push({ value: "ultrafast", label: say`Ultrafast`, disabled: Boolean(unavailable) });
  return { options, selected: wizard.codex_speed || "off", unavailable };
}

function runtimeOf(wizard, confirmation, confirm, setup) {
  const service = Boolean(wizard.show_docker_service && wizard.docker_service_options?.length);
  const lifecycle = Boolean(wizard.show_docker_lifecycle && wizard.docker_lifecycle_options?.length);
  const controls = Boolean(wizard.show_runtime_target || service || lifecycle);
  if (!wizard.show_runtime_confirmation || confirm || !(controls || confirmation || !setup)) return null;
  return { service, lifecycle, fixed: !controls };
}

function holderView(holder) {
  const target = canTarget(holder);
  return { fingerprint: holder.fingerprint || "", summary: holder.holder_summary || (holder.holder_session_id
    ? say`Session ${holder.holder_session_id} is holding this work.` : say`An existing session is holding this work.`),
  reasons: [
    !(target && holder.stop_available === true) && (said(holder.stop_unavailable_reason) || say`Stop and start successor is unavailable for this session.`),
    !(target && holder.move_available === true) && (said(holder.move_unavailable_reason) || say`Move existing pane is unavailable for this session.`),
  ].filter(Boolean) };
}

const submitLabel = wizard => said(wizard.primary_action_label) || (wizard.is_hydrating ? say`Loading...` : wizard.runtime_context_resolved === false ? say`Continue`
  : wizard.branch_mode === "create_new" ? say`Create and launch` : say`Launch`);

function launchWizardView(state) {
  const { wizard, opening, openError, pending } = state;
  if (!isOpen(state)) return null;
  if (opening) return { busy: true, title: opening.title, meta: opening.meta, message: opening.message, cancel: { label: say`Cancel`, disabled: true } };
  if (openError) return { title: said(openError.title), meta: openError.title === "Start Work" ? say`Plan Agent launch` : say`Launch Agent`, error: said(openError.message),
    cancel: { label: say`Close`, disabled: false } };
  const locked = isLocked(state), holder = holderOf(wizard), target = canTarget(holder);
  const launching = pending?.action.kind === "submit" || Boolean(wizard.launch_materialization_pending);
  const waits = Boolean(wizard.is_hydrating || wizard.runtime_resolution_pending);
  // One phase at a time, whatever the flags say.
  const confirm = Boolean(wizard.show_confirm);
  const confirmation = Boolean(wizard.runtime_context_resolved && wizard.show_runtime_confirmation && !confirm);
  const setup = wizard.show_manual_setup !== false && !confirmation && !confirm;
  const starts = Boolean(wizard.show_start_methods && !confirmation && !confirm && !wizard.runtime_resolution_pending && wizard.start_methods?.length);
  // A stage of a launch on an Issue stands where the settings would.
  const plan = wizard.issue_plan?.stage || null, settings = setup && !plan;
  const candidates = Array.isArray(wizard.open_branch_candidates) ? wizard.open_branch_candidates : [];
  const picker = wizard.mode === "existing_branch";
  return {
    wizard, plan, confirm, settings, blocked: locked, busy: locked, answered: state.answered >= state.awaiting,
    title: said(wizard.title) || say`Launch Agent`,
    meta: takesRequest(state) ? say`Plan Agent launch` : say`Selected branch · ${branchLabel(wizard.selected_branch_name || wizard.branch_name || say`Work`)}`,
    error: said(wizard.error || wizard.hydration_error || ""),
    dimmed: Boolean(wizard.runtime_resolution_pending) || locked,
    locked: Boolean(wizard.runtime_resolution_pending || locked || wizard.agent_setup?.pending),
    back: holder ? { label: pending?.action.kind === "move_existing_pane" ? say`Moving...` : say`Move existing pane`, disabled: locked || !target || holder.move_available !== true }
      : wizard.show_back_button ? { label: say`Back`, disabled: locked || waits } : null,
    cancel: { label: say`Cancel`, disabled: locked },
    submit: holder ? { destructive: true, label: pending?.action.kind === "stop_and_start_successor" ? say`Stopping...` : say`Stop and start successor`,
      disabled: locked || !target || holder.stop_available !== true }
      : { label: launching ? say`Launching...` : submitLabel(wizard), disabled: locked || waits || wizard.primary_action_enabled === false },
    steps: (wizard.progress_steps || []).map(step => ({ key: step.key, label: said(step.label), detail: said(step.detail), state: step.state || "pending",
      phase: ["active", "done"].includes(step.state) ? STEP_PHASES[step.key] ?? null : null })),
    notes: [
      wizard.is_hydrating && { text: say`Loading the branch, recent sessions, and Docker options...` },
      wizard.runtime_resolution_pending && { text: said(wizard.runtime_resolution_message) || say`Preparing runtime...` },
      launching && { text: said(wizard.launch_materialization_message) || say`Preparing worktree...`, pending: true },
    ].filter(Boolean),
    holder: holder && holderView(holder),
    request: takesRequest(state) && !plan ? { draft: state.request.draft, advisory: state.advisory } : null,
    methods: starts ? methodsOf(state) : null,
    // The picker opened on its own also says that the branches are still being fetched.
    branches: picker || starts && candidates.length ? candidates.map(value => ({ value, label: branchLabel(value) })) : null,
    branch: (settings || plan === "plan") && wizard.show_branch_controls !== false ? { draft: state.branch.draft } : null,
    speed: speedOf(wizard), runtime: runtimeOf(wizard, confirmation, confirm, setup),
  };
}

export function createLaunchWizardSurface({ document, sendWizardAction, requestWorkAdvisory,
  similarWork = { opens: () => false, open: () => false }, currentProject = () => "" }) {
  const state = createUiStateStore(CLOSED);
  const store = createUiStateStore(null);
  const visibilityModel = createUiStateStore({ open: false });
  let advisorySequence = 0, latestAdvisory = 0, advisoryTimer = 0;
  // The request of a wizard that was left to look at similar work.
  let kept = null;

  const patch = change => state.update(current => ({ ...current, ...change }));
  // Whether the wizard, or why it did not open, can be acted on.
  const settled = () => { const { wizard, openError } = state.read(); return Boolean(wizard || openError); };
  const usable = () => { const current = state.read(); return Boolean(current.wizard) && !current.openError && !current.pending; };

  function send(action, options) {
    const disposition = options ? sendWizardAction(action, options) : sendWizardAction(action);
    if (disposition !== "unavailable") state.update(current => current.wizard ? { ...current, awaiting: Math.max(current.awaiting, current.answered) + 1 } : current);
    return disposition;
  }

  function settleBranch() {
    const { wizard, branch } = state.read();
    if (wizard?.branch_mode !== "create_new" || branch.draft === branch.sent) return;
    patch({ branch: { ...branch, sent: branch.draft } });
    send({ kind: "set_branch_name", value: branch.draft });
  }

  // A holder's session is stopped or moved once. An attempt that did not go out
  // is not kept for later: it can be made again after gwt shows the holder anew.
  function askHolder(kind) {
    const holder = holderOf(state.read().wizard);
    if (!usable() || !canTarget(holder) || holder[kind === "move_existing_pane" ? "move_available" : "stop_available"] !== true) return;
    const action = { kind, fingerprint: holder.fingerprint, window_id: holder.holder_window_id };
    patch({ pending: { action, disconnected: false } });
    if (send(action, { queueIfDisconnected: false }) !== "sent") state.update(current => current.pending
      ? { ...current, pending: { ...current.pending, disconnected: true } } : current);
  }

  function cancel() {
    const current = state.read();
    if (!settled() || isLocked(current)) return;
    if (current.openError) state.update(() => CLOSED);
    else send({ kind: "cancel" });
  }

  // Similar work is looked for while the request is written. The first search
  // takes seconds, so it says at once that it runs.
  function searchAdvisory() {
    clearTimeout(advisoryTimer);
    advisoryTimer = 0;
    const query = state.read().request.draft.trim();
    if (!query) return forgetAdvisory();
    patch({ advisory: { ...state.read().advisory, loading: true } });
    advisoryTimer = setTimeout(() => {
      advisoryTimer = 0;
      if (!takesRequest(state.read())) return patch({ advisory: { ...state.read().advisory, loading: false } });
      latestAdvisory = ++advisorySequence;
      requestWorkAdvisory({ id: "launch-wizard", query, request_id: latestAdvisory });
    }, ADVISORY_DELAY_MS);
  }

  // An answer still on its way is for a text that is gone.
  function forgetAdvisory() {
    clearTimeout(advisoryTimer);
    advisoryTimer = 0;
    latestAdvisory = ++advisorySequence;
    patch({ advisory: CLOSED.advisory });
  }

  // Whoever looked at similar work and starts anyway goes on with their text.
  function bringBackRequest() {
    if (!kept || !takesRequest(state.read())) return;
    const { project, draft } = kept;
    kept = null;
    if (project !== currentProject()) return;
    actions.writeRequest(draft);
    actions.settleRequest();
  }

  const actions = {
    send, settleBranch, cancel,
    openSimilar(index) {
      const { advisory, request } = state.read(), result = advisory.results[index];
      if (!usable() || isLocked(state.read()) || !result?.opens) return;
      kept = { project: currentProject(), draft: request.draft };
      cancel();
      similarWork.open(result.found);
    },
    back() {
      if (!usable()) return;
      if (holderOf(state.read().wizard)) return askHolder("move_existing_pane");
      settleBranch();
      send({ kind: "back" });
    },
    submit() {
      if (!usable()) return;
      if (holderOf(state.read().wizard)) return askHolder("stop_and_start_successor");
      settleBranch();
      patch({ pending: { action: { kind: "submit" }, disconnected: false } });
      send({ kind: "submit" });
    },
    goto(phase) {
      if (!usable()) return;
      settleBranch();
      send({ kind: "goto_step", phase });
    },
    useStartMethod(method) {
      if (!usable()) return;
      const action = { kind: "use_start_method", method };
      patch({ pending: { action, disconnected: false } });
      send(action);
    },
    openBranch(name) { if (usable()) send({ kind: "select_existing_branch", branch_name: name }); },
    writeBranch(draft) { patch({ branch: { ...state.read().branch, draft } }); },
    writeRequest(draft) {
      patch({ request: { ...state.read().request, draft } });
      searchAdvisory();
    },
    // gwt gets the request when the field is left, not with each key.
    settleRequest() {
      const { wizard, request } = state.read();
      if (!wizard || request.draft === request.sent) return;
      patch({ request: { ...request, sent: request.draft } });
      send({ kind: "set_initial_prompt", value: request.draft });
    },
  };

  state.subscribe(launchWizardView, view => store.update(() => view));
  state.subscribe(isOpen, open => visibilityModel.update(current => current.open === open ? current : { open }));
  const modal = document.getElementById("wizard-modal"), dialog = modal.querySelector(".modal-shell");
  mountIsland("launch-wizard", dialog, { store, actions, modalEl: modal, dialogEl: dialog });

  return {
    visibilityModel,
    openLaunchAgentPendingWizard() {
      state.update(() => ({ ...CLOSED, opening: { title: say`Launch Agent`, meta: say`Agent launch`, message: say`Preparing Launch Agent...` } }));
    },
    applyLaunchWizardStateEvent({ wizard }) {
      const anew = Boolean(wizard && !state.read().wizard);
      if (anew) forgetAdvisory();
      state.update(current => withWizard(current, wizard));
      if (anew) bringBackRequest();
    },
    applyLaunchWizardOpenErrorEvent({ title, message }) {
      state.update(() => ({ ...CLOSED, openError: { title: title || say`Launch Agent`, message: message || say`Unable to open Launch Wizard` } }));
    },
    applyWorkAdvisoryResultEvent(event) {
      if (event?.request_id < latestAdvisory) return;
      const found = Array.isArray(event?.results) ? event.results.slice(0, 5) : [];
      patch({ advisory: { loading: false, results: found.map(result => ({ kind: SIMILAR_KINDS[result.scope] || say`Earlier work`,
        title: result.title || "", subtitle: result.subtitle || "", opens: similarWork.opens(result), found: result })) } });
    },
    // The answer to a search was lost with the connection.
    resyncWorkAdvisory(replayedRequestIds = []) {
      const current = state.read();
      if (takesRequest(current) && current.advisory.loading && !advisoryTimer && !replayedRequestIds.includes(latestAdvisory)) searchAdvisory();
    },
    handleLaunchWizardTransportChange(connected) {
      state.update(current => connected ? { ...current, resync: true }
        : { ...current, pending: isHolderAction(current.pending?.action) ? { ...current.pending, disconnected: true } : current.pending });
    },
    // Escape is Cancel. An open wizard takes the key even when it cannot close.
    handleWizardEscapeKeydown(event) {
      if (!isOpen(state.read())) return false;
      event.preventDefault();
      cancel();
      return true;
    },
  };
}
