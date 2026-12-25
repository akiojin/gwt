// SPEC-3064 Phase 3 (E5) — Launch Wizard surface extracted from app.js.
// Owns the wizard state (launchWizard / launchWizardOpenError /
// launchWizardOpening / branch draft / pending action), the
// wizardInteractionGuard that defers destructive re-renders while a native
// <select>, segmented choice, or reasoning slider is mid-interaction, the field
// builders, the state transitions, renderLaunchWizard, the wizard chrome
// listeners (installWizardChrome), and the wizard branch of the global Esc
// handler. Pure movement from app.js: behavior, DOM output, and WS protocol
// are unchanged; the moved code keeps its original app.js indentation. The
// only textual change: in-module self-references through
// `frontendUnits.launchWizardSurface.*` became direct local calls
// (render → renderLaunchWizard, flushBranchDraft → flushWizardBranchDraft,
// sendAction → sendWizardAction).
//
// deps:
// - createNode(tag, className, textContent): shared DOM helper owned by
//   app.js (also used by Board / settings surfaces).
//   takes over the screen.
// - sendWizardAction(action): wizard action transport (owned by app.js so
//   the frontendUnits registry stays there).
import { createUiStateStore } from "/ui-state-store.js";
import { createInteractionGuard } from "/interaction-guard.js";
import { createFocusTrap } from "/focus-trap.js";
import {
  buildChoiceOrSelectField,
  buildReasoningField,
  buildToggleField,
  ultrafastUnavailableReason,
  unavailableOption,
} from "/launch-controls.js";

// SPEC-2359 W-24 (FR-572) / #3410: conversation history and Execution
// generation are independent intents. The legacy resume methods reopen the
// conversation with input enabled; producing authority is recovered by the
// backend continuation coordinator, and Work-level Continue work owns
// successor generations.
function launchWizardStartMethodIntent(methodKind) {
  switch (methodKind) {
    case "continue_last_session":
    case "open_session_picker":
      return "resume";
    case "focus_running_session":
      return "focus";
    default:
      return "launch";
  }
}

export function createLaunchWizardSurface({
  createNode,
  sendWizardAction,
  requestWorkAdvisory,
}) {
      const wizardModal = document.getElementById("wizard-modal");
      const wizardDialog = wizardModal.querySelector(".modal-shell");
      const wizardTitle = document.getElementById("wizard-title");
      const wizardMeta = document.getElementById("wizard-meta");
      const wizardSummary = document.getElementById("wizard-summary");
      const wizardBody = document.getElementById("wizard-body");
      const wizardError = document.getElementById("wizard-error");
      const wizardBackButton = document.getElementById("wizard-back-button");
      const wizardCancelButton = document.getElementById("wizard-cancel-button");
      const wizardSubmitButton = document.getElementById("wizard-submit-button");

      // SPEC-2359 US-83: the launch-facing wizard abstracts the remote/local
      // distinction — show plain branch names ("feature-foo") by stripping the
      // `origin/` prefix. Display-only: the action payload keeps the raw name
      // (the backend `select_existing_branch` normalizes either form).
      const displayBranchName = (name) =>
        typeof name === "string" ? name.replace(/^origin\//, "") : name;

      const visibilityModel = createUiStateStore({ open: false });
      let launchWizard = null;
      let launchWizardOpenError = null;
      let launchWizardOpening = null;
      let wizardWasOpen = false;
      let wizardBranchDraft = "";
      let wizardBranchBackendValue = "";
      let launchWizardPendingAction = null;
      let launchWizardPendingActionDisconnected = false;
      let launchWizardPendingActionQueued = false;
      // SPEC-2359 US-80 — Plan Agent duplicate-work advisory. The
      // work-registration prompt is always skippable; these locals drive the
      // debounced query and non-blocking results panel.
      // `wizardAdvisoryLatestRequestId` guards
      // against stale responses arriving out of order.
      let wizardPromptDraft = "";
      let wizardPromptBackendValue = "";
      let wizardAdvisoryResults = [];
      let wizardAdvisoryRequestSeq = 0;
      let wizardAdvisoryLatestRequestId = 0;
      let wizardAdvisoryTimer = 0;
      // The semantic search behind the advisory cold-loads the embedding model
      // (~several seconds), so show an in-flight indicator instead of an empty
      // panel while a non-empty prompt is being searched.
      let wizardAdvisoryLoading = false;
      // Issue #2698 PR 1 (B7) — defer destructive wizard re-renders
      // while the user has a native <select> dropdown open. The OS
      // dropdown overlay is anchored to the original DOM node; if
      // renderLaunchWizard() swaps `wizardBody` mid-interaction, the
      // user's selection commit lands on a destroyed element and is
      // silently lost. `wizardInteractionGuard` coalesces inbound
      // `launch_wizard_state` / `launch_wizard_open_error` messages
      // while active and replays the latest pending event on release.
      const wizardInteractionGuard = createInteractionGuard({
        onFlush: (deferred) => {
          if (!deferred || typeof deferred !== "object") {
            return;
          }
          if (deferred.kind === "launch_wizard_state") {
            if (shouldClearLaunchWizardPendingAction(deferred.wizard)) {
              clearLaunchWizardPendingAction();
            }
            clearLaunchWizardOpening();
            if (deferred.wizard) {
              launchWizardOpenError = null;
            }
            resetWizardPromptForOpening(deferred.wizard);
            launchWizard = deferred.wizard;
          } else if (deferred.kind === "launch_wizard_open_error") {
            clearLaunchWizardPendingAction();
            clearLaunchWizardOpening();
            launchWizard = null;
            launchWizardOpenError = {
              title: deferred.title || "Launch Agent",
              message: deferred.message || "Unable to open Launch Wizard",
            };
          }
          publishLaunchWizardVisibility();
          renderLaunchWizard();
        },
      });
      let branchCleanupWindowId = null;

      function publishLaunchWizardVisibility() {
        const open = Boolean(launchWizard || launchWizardOpenError || launchWizardOpening);
        visibilityModel?.update(state => state.open === open ? state : { open });
      }

      function setLaunchWizardPendingDisabled(root, disabled) {
        if (!disabled) return;
        const selector =
          "input, textarea, select, button, [role='button'], [contenteditable='true']";
        for (const element of root.querySelectorAll(selector)) {
          if ("disabled" in element) {
            element.disabled = true;
          }
          element.setAttribute("aria-disabled", "true");
          element.setAttribute("tabindex", "-1");
        }
      }


      function createLaunchSection(title, copy) {
        const section = createNode("section", "launch-section");
        const header = createNode("div", "launch-section-header");
        const text = createNode("div");
        text.appendChild(createNode("div", "launch-section-title", title));
        if (copy) {
          text.appendChild(createNode("div", "launch-section-copy", copy));
        }
        header.appendChild(text);
        section.appendChild(header);
        return section;
      }

      function createLaunchField(label, wide = false) {
        const field = createNode(
          "div",
          wide ? "launch-field wide" : "launch-field",
        );
        field.appendChild(createNode("div", "launch-field-label", label));
        return field;
      }

      function createChoiceButton(option, selected, onSelect) {
        const button = createNode("button", "launch-choice-button");
        button.type = "button";
        // SPEC-2356 — choice buttons toggle between mutually-exclusive
        // options (which agent to launch / which preset). aria-pressed
        // exposes the toggled state so screen readers announce which
        // option is currently selected without relying on the visual
        // .selected class alone.
        button.setAttribute("aria-pressed", selected ? "true" : "false");
        if (selected) {
          button.classList.add("selected");
        }
        const title = createNode("span", "launch-choice-title");
        if (option.color) {
          button.dataset.agentColor = option.color;
          title.appendChild(createNode("span", "agent-dot"));
        }
        title.appendChild(document.createTextNode(option.label));
        button.appendChild(title);
        if (option.description) {
          button.appendChild(
            createNode("span", "launch-choice-detail", option.description),
          );
        }
        button.addEventListener("click", onSelect);
        return button;
      }

      // SPEC-3864 FR-005..FR-007: agent-independent setup affordance. The
      // backend derives `launchWizard.agent_setup` from the selected agent's
      // descriptor (install or update for the installed CLI, configure when
      // first-time setup is missing), or reports that no supported agent is
      // installed; this renders whatever it says without any per-agent
      // branch.
      function appendAgentSetupNote(parent, setup) {
        if (!setup) return null;
        const note = createNode("div", "launch-note launch-agent-setup");
        note.dataset.agentId = setup.agent_id || "";
        note.dataset.setupKind = setup.kind || "";
        note.setAttribute("role", "note");
        note.setAttribute("aria-busy", String(Boolean(setup.pending)));
        note.appendChild(
          createNode("div", "launch-agent-setup__title", setup.title || ""),
        );
        note.appendChild(
          createNode("div", "launch-agent-setup__detail", setup.detail || ""),
        );
        if (setup.status) {
          const status = createNode("div", "launch-agent-setup__detail", setup.status);
          status.setAttribute("role", "status");
          status.setAttribute("aria-live", "polite");
          note.appendChild(status);
        }
        if (setup.action_label) {
          const button = createNode(
            "button",
            "launch-choice-button launch-agent-setup__action",
            setup.action_label,
          );
          button.type = "button";
          button.disabled = Boolean(setup.pending);
          button.addEventListener("click", () =>
            sendWizardAction({ kind: "run_agent_setup" }),
          );
          note.appendChild(button);
        }
        parent.appendChild(note);
        return note;
      }

      // Issue #9054: the backend says when gwt's safety hooks do not run in the
      // selected agent. Reuses the setup note's frame.
      function appendSafetyHooksNote(parent, notice) {
        if (!notice) return;
        const note = createNode("div", "launch-note launch-agent-setup launch-safety-hooks");
        note.setAttribute("role", "note");
        note.appendChild(
          createNode("div", "launch-agent-setup__title", "No gwt safety hooks"),
        );
        note.appendChild(createNode("div", "launch-agent-setup__detail", notice));
        parent.appendChild(note);
      }

      // Issue #4079 AC-2: Issues Agent Settings form always writes
      // candidate 1 of the launch pool, so the backend derives which candidate
      // that replaces and the pool summary the save will produce. Rendering it
      // here is what stops a switch from looking like it did nothing when the
      // chosen agent already sat further down the pool.
      function appendIssueMonitorPoolImpactNote(parent, impact) {
        if (!impact) return null;
        const note = createNode("div", "launch-note launch-pool-impact");
        note.dataset.poolAction = impact.action || "";
        note.dataset.agentId = impact.agent_id || "";
        note.setAttribute("role", "note");
        note.appendChild(
          createNode("div", "launch-pool-impact__title", impact.title || ""),
        );
        note.appendChild(
          createNode("div", "launch-pool-impact__detail", impact.detail || ""),
        );
        parent.appendChild(note);
        return note;
      }

      // Issue #7652 (SPEC #7007 items 243 and 251): the execution environment
      // this launch runs on, its place on the project's list, and why each
      // entry ahead of it is not the one used. The backend owns the wording.
      function appendExecutionEnvironmentNote(parent, environment) {
        if (!environment) return null;
        const note = createNode("div", "launch-note launch-environment");
        note.dataset.priority = environment.priority ? String(environment.priority) : "";
        note.setAttribute("role", "note");
        note.appendChild(createNode(
          "div",
          "launch-environment__title",
          `Execution environment · ${environment.name || ""}`,
        ));
        note.appendChild(createNode("div", "launch-environment__detail", environment.note || ""));
        for (const skipped of environment.skipped || []) {
          note.appendChild(createNode(
            "div",
            "launch-environment__skipped",
            `${skipped.priority}. ${skipped.name} — ${skipped.reason}`,
          ));
        }
        note.appendChild(createNode(
          "div",
          "launch-environment__detail",
          "Execution environments are tried in the order of this project's list.",
        ));
        parent.appendChild(note);
        return note;
      }

      // Issue #7771 (SPEC #7007 mock v3): a new launch on an Issue is planned
      // in three stages. These draw the parts the settings form does not
      // have: the registered agents with their traits, and the rows of the
      // plan. An agent's traits are fixed, so nothing here edits them.
      function appendIssuePlanTraits(parent, agent) {
        const traits = createNode("div", "assignee-traits");
        const add = (label, value, modifier) => {
          const chip = createNode(
            "span",
            modifier ? `assignee-trait ${modifier}` : "assignee-trait",
            `${label} `,
          );
          chip.appendChild(createNode("b", "", value));
          traits.appendChild(chip);
        };
        add("Reasoning", agent.reasoning || "Tool default");
        add("Speed", agent.speed || "Tool default");
        if (agent.personality) {
          add("Personality", agent.personality, "assignee-trait--personality");
        }
        parent.appendChild(traits);
        return traits;
      }

      function appendIssuePlanAssignees(parent, plan, onAssign) {
        const issue = createLaunchSection("Issue", "The work this launch starts.");
        issue.appendChild(
          createNode("div", "launch-static-value issue-plan-issue", `#${plan.issue_number}`),
        );
        parent.appendChild(issue);
        const section = createLaunchSection(
          "Assignee candidates",
          "Registered agents in roster order. The first one that can take the launch is chosen; pick another to change it. Traits belong to the agent and are not changed here.",
        );
        const list = createNode("div", "start-method-list assignee-list");
        for (const agent of plan.assignees || []) {
          const button = createNode("button", "start-method-button assignee-option");
          button.type = "button";
          button.dataset.agentMemberId = agent.agent_member_id;
          button.disabled = agent.available !== true;
          button.setAttribute("aria-pressed", agent.selected ? "true" : "false");
          if (agent.selected) {
            button.classList.add("selected");
          }
          const head = createNode("div", "start-method-head");
          head.appendChild(createNode("div", "start-method-title", agent.name));
          if (agent.selected) {
            head.appendChild(createNode("div", "start-method-badge", "Assignee"));
          }
          button.appendChild(head);
          button.appendChild(createNode("div", "start-method-summary", agent.status || ""));
          appendIssuePlanTraits(button, agent);
          button.addEventListener("click", () => {
            if (!button.disabled && !agent.selected) {
              onAssign(agent.agent_member_id);
            }
          });
          list.appendChild(button);
        }
        section.appendChild(list);
        parent.appendChild(section);
        return section;
      }

      function appendIssuePlanAssignee(parent, plan, onChange) {
        const agent = (plan.assignees || []).find((candidate) => candidate.selected);
        const section = createLaunchSection(
          "Assignee",
          "The agent this launch starts as. Its traits are fixed and this plan does not override them.",
        );
        const row = createNode("div", "launch-note issue-plan-assignee");
        row.appendChild(
          createNode("div", "launch-environment__title", agent ? agent.name : "No agent assigned"),
        );
        if (agent) {
          appendIssuePlanTraits(row, agent);
        }
        section.appendChild(row);
        const change = createNode(
          "button",
          "wizard-button issue-plan-change-assignee",
          "Change assignee",
        );
        change.type = "button";
        change.addEventListener("click", () => onChange());
        section.appendChild(change);
        parent.appendChild(section);
        return section;
      }

      // One function per row of the plan, so a row can be replaced by an
      // editable control without touching the others.
      function appendIssuePlanBranchRow(grid, plan) {
        const field = createLaunchField("Branch", true);
        field.classList.add("issue-plan-branch");
        field.appendChild(createNode("div", "launch-static-value", plan.branch || ""));
        field.appendChild(createNode("div", "launch-field-help", plan.branch_detail || ""));
        grid.appendChild(field);
        return field;
      }

      function appendIssuePlanPermissionsRow(grid, plan) {
        const field = createLaunchField("Permissions", true);
        field.classList.add("issue-plan-permissions");
        field.appendChild(createNode("div", "launch-static-value", plan.permissions || ""));
        field.appendChild(
          createNode(
            "div",
            "launch-field-help",
            "A launch from this wizard always starts this way.",
          ),
        );
        grid.appendChild(field);
        return field;
      }

      function appendIssuePlanRows(parent, plan, branchIsFixed) {
        const section = createLaunchSection(
          "Plan",
          "What this launch sets up. Where the session runs is chosen below.",
        );
        const grid = createNode("div", "launch-form-grid");
        if (branchIsFixed) {
          appendIssuePlanBranchRow(grid, plan);
        }
        appendIssuePlanPermissionsRow(grid, plan);
        section.appendChild(grid);
        parent.appendChild(section);
        return section;
      }

      // Issue #7652 (SPEC #7007 item 189): what a launch chooses is an
      // override for that launch. The Issues settings form saves what it
      // shows, so it carries no such note.
      function appendLaunchOverrideNote(parent, savedSettingsForm) {
        if (savedSettingsForm) return null;
        const note = createNode(
          "div",
          "launch-field-help launch-override-note",
          "Model, reasoning and speed chosen here apply to this launch only. They take priority over the execution environment's settings, and the agent's saved traits stay as they are.",
        );
        parent.appendChild(note);
        return note;
      }

      // Issue #4911: Issues settings form repeats the Agent
      // Settings block once per launch candidate, in launch order. The backend
      // owns the list — it holds one editable draft, so only the open set
      // carries the form and the others show what they launch with. Returns
      // the body of the open set, which the setup sections render into.
      function appendAgentSettingsSets(parent, pool) {
        const sets = Array.isArray(pool?.sets) ? pool.sets : [];
        if (sets.length === 0) return null;
        const list = createNode("div", "launch-agent-sets");
        let openBody = null;
        const appendSetButton = (row, className, text, label, disabledReason, action) => {
          const button = createNode("button", className, text);
          button.type = "button";
          button.setAttribute("aria-label", label);
          if (disabledReason) {
            button.disabled = true;
            if (typeof disabledReason === "string") button.title = disabledReason;
          }
          button.addEventListener("click", () => {
            if (button.disabled || !releaseWizardInteractionGuardForChromeAction()) return;
            sendWizardAction(action);
          });
          row.appendChild(button);
          return button;
        };
        sets.forEach((set, index) => {
          const isOpen = index === pool.active_index;
          const name = `Agent Settings ${index + 1}`;
          const block = createNode("section", "launch-agent-set");
          block.classList.toggle("is-open", isOpen);
          block.dataset.agentId = set.agent_id || "";
          block.dataset.agentMemberId = set.agent_member_id || "";
          block.setAttribute("aria-label", name);
          const header = createNode("div", "launch-agent-set__header");
          const heading = createNode("div", "launch-agent-set__heading");
          heading.appendChild(createNode("div", "launch-section-title", name));
          if (index === 0) {
            heading.appendChild(
              createNode("span", "launch-agent-set__badge", "Launches first"),
            );
          }
          header.appendChild(heading);
          const actions = createNode("div", "launch-agent-set__actions");
          if (!isOpen) {
            appendSetButton(actions, "wizard-button is-compact", "Edit", `Edit ${name}`, false, {
              kind: "select_agent_settings_set",
              index,
            });
          }
          appendSetButton(actions, "icon-button", "↑", `Move ${name} up`, index === 0, {
            kind: "move_agent_settings_set",
            index,
            to: index - 1,
          });
          appendSetButton(
            actions,
            "icon-button",
            "↓",
            `Move ${name} down`,
            index === sets.length - 1,
            { kind: "move_agent_settings_set", index, to: index + 1 },
          );
          appendSetButton(
            actions,
            "icon-button",
            "−",
            `Remove ${name}`,
            pool.remove_disabled_reason,
            { kind: "remove_agent_settings_set", index },
          );
          header.appendChild(actions);
          block.appendChild(header);
          const body = createNode("div", "launch-agent-set__body");
          if (isOpen) {
            openBody = body;
          } else {
            const summary = createNode("div", "wizard-confirm-summary");
            for (const item of set.summary || []) {
              const card = createNode("div", "wizard-summary-item");
              card.appendChild(createNode("div", "wizard-summary-label", item.label));
              card.appendChild(createNode("div", "wizard-summary-value", item.value));
              summary.appendChild(card);
            }
            body.appendChild(summary);
          }
          block.appendChild(body);
          list.appendChild(block);
        });
        const footer = createNode("div", "launch-agent-sets__footer");
        appendSetButton(
          footer,
          "wizard-button is-compact",
          "＋ Add Agent Settings",
          "Add Agent Settings",
          pool.add_disabled_reason,
          { kind: "add_agent_settings_set" },
        );
        for (const reason of [pool.add_disabled_reason, pool.remove_disabled_reason]) {
          if (reason) footer.appendChild(createNode("div", "launch-field-help", reason));
        }
        list.appendChild(footer);
        appendAgentSettingsOrderNote(list, pool);
        parent.appendChild(list);
        return openBody;
      }

      // Issue #4911: the sets launch in list order, so the form states the
      // order the save will produce in the words `issue.monitor.profiles` uses.
      function appendAgentSettingsOrderNote(parent, pool) {
        if (!pool?.resulting_summary) return null;
        const note = createNode(
          "div",
          "launch-note launch-agent-sets__order",
          `The first member in the list fixes the launch tool. Only selected members using that tool are tried in order. If none is available, new launches wait; tools never switch automatically. After saving: ${pool.resulting_summary}`,
        );
        note.setAttribute("role", "note");
        parent.appendChild(note);
        return note;
      }

      function appendChoiceField(
        parent,
        label,
        options,
        selectedValue,
        onSelect,
        wide = false,
      ) {
        const field = createLaunchField(label, wide);
        const row = createNode("div", "launch-choice-row");
        for (const option of options) {
          row.appendChild(
            createChoiceButton(option, option.value === selectedValue, () =>
              onSelect(option.value),
            ),
          );
        }
        field.appendChild(row);
        parent.appendChild(field);
        return field;
      }

      function appendSelectField(
        parent,
        label,
        options,
        selectedValue,
        onChange,
        wide = false,
        emptyLabel = "Unavailable",
      ) {
        const field = createLaunchField(label, wide);
        const select = createNode("select", "launch-select");
        // SPEC-2356 — launch-field labels are non-<label> divs, so set
        // aria-label directly. Reuses the visible label text so screen
        // readers and visual users see the same name.
        select.setAttribute("aria-label", label);
        if (options.length === 0) {
          select.disabled = true;
          const option = document.createElement("option");
          option.value = "";
          option.textContent = emptyLabel;
          select.appendChild(option);
        } else {
          for (const item of options) {
            const option = document.createElement("option");
            option.value = item.value;
            option.textContent = item.label;
            select.appendChild(option);
          }
          const hasSelected = options.some((item) => item.value === selectedValue);
          if (!hasSelected && selectedValue) {
            select.insertBefore(unavailableOption(document, selectedValue), select.firstChild);
          }
          select.value = hasSelected || selectedValue ? selectedValue : options[0].value;
          select.addEventListener("change", () => onChange(select.value));
        }
        field.appendChild(select);
        parent.appendChild(field);
        return field;
      }

      // SPEC-3152: free-text / numeric launch option (Hermes option fields).
      // Dispatches on change (blur/enter) so typing does not re-render mid-edit.
      function appendTextField(
        parent,
        label,
        value,
        placeholder,
        onChange,
        wide = false,
        inputType = "text",
      ) {
        const field = createLaunchField(label, wide);
        const input = document.createElement("input");
        input.type = inputType;
        input.className = "launch-input";
        input.setAttribute("aria-label", label);
        if (placeholder) {
          input.placeholder = placeholder;
        }
        input.value = value || "";
        input.addEventListener("change", () => onChange(input.value));
        field.appendChild(input);
        parent.appendChild(field);
        return field;
      }

      // SPEC-3152 / Issue #3863: Hermes single-choice picker (Provider /
      // Model / Profile). The choices are enumerated from the user's own
      // ~/.hermes (config.yaml) and passed in via launchWizard.hermes_*_options
      // — gwt does not hardcode Hermes lists (they would go stale). A leading
      // "use config default" option and a trailing "Other…" free-text entry
      // cover the default path and the long tail (values not present in
      // config). With no choices the field degrades to default + Other.
      function appendHermesChoiceField(
        parent,
        label,
        currentValue,
        choices,
        onChange,
        options = {},
      ) {
        const known = Array.isArray(choices) ? choices : [];
        const defaultLabel = options.defaultLabel || "(use config default)";
        const customLabel = options.customLabel || `Custom ${label.toLowerCase()}`;
        const field = createLaunchField(label, false);
        const select = createNode("select", "launch-select");
        select.setAttribute("aria-label", label);
        const addOption = (value, text) => {
          const option = document.createElement("option");
          option.value = value;
          option.textContent = text;
          select.appendChild(option);
        };
        addOption("", defaultLabel);
        for (const choice of known) {
          addOption(choice, choice);
        }
        addOption("__other__", "Other…");
        const isKnown = Boolean(currentValue) && known.includes(currentValue);
        const isOther = Boolean(currentValue) && !isKnown;
        select.value = currentValue ? (isKnown ? currentValue : "__other__") : "";

        const otherInput = document.createElement("input");
        otherInput.type = "text";
        otherInput.className = "launch-input";
        otherInput.placeholder = options.otherPlaceholder || "";
        otherInput.setAttribute("aria-label", customLabel);
        otherInput.value = isOther ? currentValue : "";
        otherInput.style.display = isOther ? "" : "none";
        otherInput.style.marginTop = "6px";
        otherInput.addEventListener("change", () => onChange(otherInput.value));

        select.addEventListener("change", () => {
          if (select.value === "__other__") {
            otherInput.style.display = "";
            otherInput.focus();
          } else {
            otherInput.style.display = "none";
            onChange(select.value);
          }
        });
        field.appendChild(select);
        field.appendChild(otherInput);
        parent.appendChild(field);
        return field;
      }

      function splitCsvValues(value) {
        return String(value || "")
          .split(",")
          .map((item) => item.trim())
          .filter((item) => item.length > 0);
      }

      // Issue #3863 AC-3/AC-4: Hermes multi-choice picker (Toolsets / Skills).
      // Known candidates render as checkboxes; an "Other" CSV input carries
      // values absent from the user's config. The wizard state keeps the
      // combined CSV string (the Hermes CLI flag format), so this control is
      // the only place that splits / joins it. With no choices only the CSV
      // input remains (the pre-#3863 free-text behaviour).
      function appendHermesMultiChoiceField(
        parent,
        label,
        currentValue,
        choices,
        onChange,
        options = {},
      ) {
        const known = Array.isArray(choices) ? choices : [];
        // Wide: a tall checkbox group must not stretch the sibling column
        // (a lone select would float mid-row next to it).
        const field = createLaunchField(label, true);
        const selected = splitCsvValues(currentValue);
        const otherInput = document.createElement("input");
        otherInput.type = "text";
        otherInput.className = "launch-input";
        otherInput.placeholder = options.otherPlaceholder || "";
        otherInput.setAttribute("aria-label", `Other ${label.toLowerCase()}`);
        otherInput.value = selected.filter((item) => !known.includes(item)).join(",");

        const checkboxes = [];
        const emit = () => {
          const values = [];
          for (const checkbox of checkboxes) {
            if (checkbox.checked && !values.includes(checkbox.value)) {
              values.push(checkbox.value);
            }
          }
          for (const extra of splitCsvValues(otherInput.value)) {
            if (!values.includes(extra)) {
              values.push(extra);
            }
          }
          onChange(values.join(","));
        };

        if (known.length > 0) {
          const list = createNode("div", "launch-multi-choice");
          list.setAttribute("role", "group");
          list.setAttribute("aria-label", label);
          for (const choice of known) {
            const item = createNode("label", "launch-inline-check");
            const checkbox = document.createElement("input");
            checkbox.type = "checkbox";
            checkbox.value = choice;
            checkbox.checked = selected.includes(choice);
            checkbox.setAttribute("aria-label", `${label}: ${choice}`);
            checkbox.addEventListener("change", emit);
            checkboxes.push(checkbox);
            item.appendChild(checkbox);
            item.appendChild(createNode("span", "", choice));
            list.appendChild(item);
          }
          field.appendChild(list);
          otherInput.style.marginTop = "6px";
        }
        otherInput.addEventListener("change", emit);
        field.appendChild(otherInput);
        parent.appendChild(field);
        return field;
      }


      // SPEC-2014 2026-05-29 amendment — operation-appropriate controls.
      // These delegate to the standalone launch-controls.js builders so the
      // control logic stays unit-testable; the wizard action payloads are
      // unchanged from the prior native <select> / checkbox controls.
      function appendReasoningField(parent, label, options, selectedValue, onChange) {
        const field = buildReasoningField(document, {
          label,
          options,
          selectedValue,
          onChange,
        });
        parent.appendChild(field);
        return field;
      }

      function appendToggleField(parent, label, copy, checked, onChange, wide = false) {
        const field = buildToggleField(document, {
          label,
          copy,
          checked,
          onChange,
          wide,
        });
        parent.appendChild(field);
        return field;
      }

      function appendChoiceOrSelectField(
        parent,
        label,
        options,
        selectedValue,
        onChange,
        wide = false,
      ) {
        const field = buildChoiceOrSelectField(document, {
          label,
          options,
          selectedValue,
          onChange,
          wide,
        });
        parent.appendChild(field);
        return field;
      }

      function runtimeTargetPayload(value) {
        return value === "docker" ? "Docker" : "Host";
      }

      function dockerLifecyclePayload(value) {
        switch (value) {
          case "connect":
            return "Connect";
          case "start":
            return "Start";
          case "restart":
            return "Restart";
          case "recreate":
            return "Recreate";
          case "create_and_start":
            return "CreateAndStart";
          default:
            return "Connect";
        }
      }

      function syncWizardDraftState() {
        if (!launchWizard) {
          wizardWasOpen = false;
          wizardBranchDraft = "";
          wizardBranchBackendValue = "";
          return;
        }

        if (!wizardWasOpen) {
          wizardWasOpen = true;
          wizardBranchDraft = launchWizard.branch_name || "";
          wizardBranchBackendValue = wizardBranchDraft;
          return;
        }

        if ((launchWizard.branch_name || "") !== wizardBranchBackendValue) {
          wizardBranchDraft = launchWizard.branch_name || "";
          wizardBranchBackendValue = wizardBranchDraft;
        }
      }

      function flushWizardBranchDraft() {
        if (!launchWizard || launchWizard.branch_mode !== "create_new") {
          return;
        }
        if (wizardBranchDraft === wizardBranchBackendValue) {
          return;
        }
        wizardBranchBackendValue = wizardBranchDraft;
        sendWizardAction({
          kind: "set_branch_name",
          value: wizardBranchDraft,
        });
      }

      // SPEC-2359 US-80 — is this a Plan Agent launch (where the work branch is
      // auto-created)? Plan Agent hides the branch controls; that is the signal
      // for showing the optional work-registration prompt and advisory.
      function isStartWorkLaunch() {
        return Boolean(launchWizard) && launchWizard.show_branch_controls === false;
      }

      // A wizard that opens starts without the text written in the last one:
      // that text would be shown here but never reach the new launch.
      function resetWizardPromptForOpening(nextWizard) {
        if (launchWizard || !nextWizard) return;
        clearTimeout(wizardAdvisoryTimer);
        wizardAdvisoryTimer = 0;
        wizardAdvisoryRequestSeq += 1;
        wizardAdvisoryLatestRequestId = wizardAdvisoryRequestSeq;
        wizardAdvisoryLoading = false;
        wizardAdvisoryResults = [];
        wizardPromptDraft = "";
        wizardPromptBackendValue = "";
      }

      function flushWizardPromptDraft() {
        if (!launchWizard || wizardPromptDraft === wizardPromptBackendValue) {
          return;
        }
        wizardPromptBackendValue = wizardPromptDraft;
        sendWizardAction({
          kind: "set_initial_prompt",
          value: wizardPromptDraft,
        });
      }

      function scheduleWorkAdvisory() {
        if (typeof requestWorkAdvisory !== "function") {
          return;
        }
        if (wizardAdvisoryTimer) {
          clearTimeout(wizardAdvisoryTimer);
          wizardAdvisoryTimer = 0;
        }
        const query = wizardPromptDraft.trim();
        if (!query) {
          // Empty prompt → quiet advisory (skippable, no noise). Advance the
          // request id so any response still in flight for previously typed
          // text is treated as stale and cannot repopulate the cleared panel.
          wizardAdvisoryRequestSeq += 1;
          wizardAdvisoryLatestRequestId = wizardAdvisoryRequestSeq;
          wizardAdvisoryLoading = false;
          wizardAdvisoryResults = [];
          renderWorkAdvisoryPanel();
          return;
        }
        // Show the in-flight indicator immediately so the multi-second model
        // load never looks like a frozen/unresponsive panel.
        wizardAdvisoryLoading = true;
        renderWorkAdvisoryPanel();
        wizardAdvisoryTimer = setTimeout(() => {
          wizardAdvisoryTimer = 0;
          if (!isStartWorkLaunch()) {
            wizardAdvisoryLoading = false;
            return;
          }
          wizardAdvisoryRequestSeq += 1;
          wizardAdvisoryLatestRequestId = wizardAdvisoryRequestSeq;
          requestWorkAdvisory({
            id: "launch-wizard",
            query,
            request_id: wizardAdvisoryRequestSeq,
          });
        }, 280);
      }

      function resyncWorkAdvisory(replayedRequestIds = []) {
        if (!isStartWorkLaunch() || !wizardAdvisoryLoading || wizardAdvisoryTimer
          || replayedRequestIds.includes(wizardAdvisoryLatestRequestId)) return;
        scheduleWorkAdvisory();
      }

      // SPEC-2359 US-80 — apply a duplicate-work advisory result. Ignore stale
      // responses (older than the latest in-flight request); empty results keep
      // the panel quiet.
      function applyWorkAdvisoryResultEvent(event) {
        if (!event || typeof event !== "object") {
          return;
        }
        if (
          typeof event.request_id === "number"
          && event.request_id < wizardAdvisoryLatestRequestId
        ) {
          return;
        }
        wizardAdvisoryLoading = false;
        wizardAdvisoryResults = Array.isArray(event.results) ? event.results : [];
        renderWorkAdvisoryPanel();
      }

      function renderWorkAdvisoryPanel() {
        const panel = document.getElementById("wizard-work-advisory");
        if (!panel) {
          return;
        }
        panel.innerHTML = "";
        if (wizardAdvisoryLoading) {
          // In-flight: keep the panel visible with an animated indicator so the
          // multi-second semantic search never reads as an unresponsive UI.
          // Reuses the project index search loading-dots animation.
          panel.hidden = false;
          const loading = createNode("div", "launch-advisory-loading");
          const dots = createNode("span", "index-search-loading-dots");
          for (let i = 0; i < 3; i += 1) {
            dots.appendChild(createNode("span", "index-search-loading-dot"));
          }
          loading.appendChild(dots);
          loading.appendChild(
            createNode("span", "launch-advisory-loading-text", "Searching related work…"),
          );
          panel.appendChild(loading);
          return;
        }
        if (!wizardAdvisoryResults.length) {
          panel.hidden = true;
          return;
        }
        panel.hidden = false;
        panel.appendChild(
          createNode(
            "div",
            "launch-advisory-title",
            "Related prior work — review before starting",
          ),
        );
        for (const result of wizardAdvisoryResults.slice(0, 5)) {
          const row = createNode("div", "launch-advisory-item");
          row.appendChild(
            createNode("span", "launch-advisory-scope", result.scope || "work"),
          );
          row.appendChild(
            createNode("span", "launch-advisory-item-title", result.title || ""),
          );
          if (result.subtitle) {
            row.appendChild(
              createNode("span", "launch-advisory-item-sub", result.subtitle),
            );
          }
          panel.appendChild(row);
        }
      }

      function renderWizardSummary() {
        wizardSummary.innerHTML = "";
        for (const item of launchWizard.launch_summary || []) {
          const card = createNode("div", "wizard-summary-item");
          card.appendChild(createNode("div", "wizard-summary-label", item.label));
          card.appendChild(createNode("div", "wizard-summary-value", item.value));
          wizardSummary.appendChild(card);
        }
      }

      // SPEC-2014 FR-128: progress rail step key → wizard phase. Clicking a
      // reachable step dispatches goto_step with the mapped phase so the
      // backend can jump the ManualSetup (Setup 3-step) wizard between
      // Path / Settings / Runtime / Confirm without re-walking each step.
      const WIZARD_RAIL_STEP_PHASE = Object.freeze({
        path: "path",
        setup: "settings",
        runtime: "runtime",
        start: "confirm",
        // Issue #7771: the three stages of a launch on an Issue.
        assignee: "settings",
        plan: "runtime",
        confirm: "confirm",
      });

      function gotoWizardStep(phase) {
        if (
          !releaseWizardInteractionGuardForChromeAction()
          || launchWizardOpenError
          || launchWizardPendingAction
        ) {
          return;
        }
        flushWizardBranchDraft();
        sendWizardAction({ kind: "goto_step", phase });
      }

      function renderWizardProgressRail() {
        const rail = createNode("aside", "wizard-progress-rail");
        rail.setAttribute("aria-label", "Launch progress");
        for (const step of launchWizard.progress_steps || []) {
          const item = createNode("div", "wizard-progress-step");
          const state = step.state || "pending";
          item.dataset.state = state;
          // SPEC-2014 FR-128 — only reached steps (active/done) are
          // navigable; pending steps stay inert. A null phase mapping
          // (unknown key) also stays inert.
          const targetPhase = WIZARD_RAIL_STEP_PHASE[step.key];
          const isClickable =
            Boolean(targetPhase) && (state === "active" || state === "done");
          if (isClickable) {
            item.dataset.clickable = "true";
            item.setAttribute("role", "button");
            item.setAttribute("tabindex", "0");
            item.setAttribute(
              "aria-label",
              `Go to ${step.label} step`,
            );
            const jump = () => gotoWizardStep(targetPhase);
            item.addEventListener("click", jump);
            item.addEventListener("keydown", (event) => {
              if (event.key === "Enter" || event.key === " " || event.key === "Spacebar") {
                event.preventDefault();
                jump();
              }
            });
          }
          item.appendChild(createNode("span", "wizard-progress-marker"));
          const copy = createNode("span", "wizard-progress-copy");
          copy.appendChild(createNode("span", "wizard-progress-label", step.label));
          if (step.detail) {
            copy.appendChild(createNode("span", "wizard-progress-detail", step.detail));
          }
          item.appendChild(copy);
          rail.appendChild(item);
        }
        return rail;
      }

      let wizardFocusReturn = null;
      let wizardFocusTrapRelease = null;

      function closeLaunchWizardLocal() {
        clearLaunchWizardPendingAction();
        clearLaunchWizardOpening();
        launchWizard = null;
        launchWizardOpenError = null;
        // Issue #2698 PR 1 (B7) — local close wins over any pending
        // backend state. Discard (do not replay) the deferred event
        // so we don't undo the user-initiated close.
        wizardInteractionGuard.discard();
        publishLaunchWizardVisibility();
        renderLaunchWizard();
      }

      function releaseWizardInteractionGuardForChromeAction() {
        if (wizardInteractionGuard.isActive()) {
          wizardInteractionGuard.release();
        }
        return Boolean(launchWizard || launchWizardOpenError);
      }

      function setLaunchWizardPendingAction(action) {
        launchWizardPendingAction = action || null;
        launchWizardPendingActionDisconnected = false;
        launchWizardPendingActionQueued = false;
        publishLaunchWizardVisibility();
        renderLaunchWizard();
      }

      function clearLaunchWizardPendingAction() {
        launchWizardPendingAction = null;
        launchWizardPendingActionDisconnected = false;
        launchWizardPendingActionQueued = false;
      }

      function isHolderDecisionPendingAction() {
        return Boolean(
          launchWizardPendingAction
            && (
              launchWizardPendingAction.kind === "stop_and_start_successor"
              || launchWizardPendingAction.kind === "move_existing_pane"
            ),
        );
      }

      function handleLaunchWizardTransportChange(connected) {
        if (!connected && isHolderDecisionPendingAction()) {
          launchWizardPendingActionDisconnected = true;
        }
      }

      function isLaunchWizardCancellationBlocked() {
        return Boolean(
          launchWizardPendingAction || launchWizard?.launch_materialization_pending,
        );
      }

      function shouldClearLaunchWizardPendingAction(nextWizard) {
        if (!launchWizardPendingAction) return false;
        const kind = launchWizardPendingAction.kind;
        if (kind !== "stop_and_start_successor" && kind !== "move_existing_pane") {
          return !nextWizard?.launch_materialization_pending;
        }
        if (!nextWizard) return true;
        if (nextWizard.launch_materialization_pending) return false;
        if (nextWizard.error || nextWizard.hydration_error) return true;
        if (launchWizardPendingActionDisconnected && !launchWizardPendingActionQueued) {
          return true;
        }
        const nextDecision = nextWizard.holder_decision;
        return !nextDecision
          || nextDecision.fingerprint !== launchWizardPendingAction.fingerprint
          || nextDecision.holder_window_id !== launchWizardPendingAction.window_id;
      }

      function openLaunchPendingWizard({ title, meta, message }) {
        clearLaunchWizardPendingAction();
        launchWizard = null;
        launchWizardOpenError = null;
        launchWizardOpening = {
          title,
          meta,
          message,
        };
        publishLaunchWizardVisibility();
        renderLaunchWizard();
      }

      // SPEC-3214 T-042: the standalone existing-branch picker keeps the
      // pending-wizard UX the removed Start Work entry used to provide.
      function openExistingBranchPendingWizard() {
        openLaunchPendingWizard({
          title: "Open existing branch",
          meta: "Branch picker",
          message: "Fetching remote branches...",
        });
      }

      function openLaunchAgentPendingWizard() {
        openLaunchPendingWizard({
          title: "Launch Agent",
          meta: "Agent launch",
          message: "Preparing Launch Agent...",
        });
      }

      function clearLaunchWizardOpening() {
        launchWizardOpening = null;
      }

      function syncLaunchWizardPendingChrome(isPending) {
        wizardModal.classList.toggle("is-launch-pending", isPending);
        if (wizardDialog) {
          wizardDialog.classList.toggle("is-launch-pending", isPending);
          wizardDialog.setAttribute("aria-busy", isPending ? "true" : "false");
        }
      }

      function closeLaunchWizardFromChrome() {
        if (!releaseWizardInteractionGuardForChromeAction()) {
          return;
        }
        if (isLaunchWizardCancellationBlocked()) return;
        clearLaunchWizardPendingAction();
        if (launchWizardOpenError) {
          closeLaunchWizardLocal();
          return;
        }
        sendWizardAction({ kind: "cancel" });
      }

      function isPrimaryPointerActivation(event) {
        return !event || event.button === 0 || event.button === undefined;
      }

      function currentHolderDecision() {
        const decision = launchWizard?.holder_decision;
        return decision && typeof decision === "object" ? decision : null;
      }

      function hasHolderDecisionTarget(decision) {
        return Boolean(
          decision
            && typeof decision.fingerprint === "string"
            && decision.fingerprint.length > 0
            && typeof decision.holder_window_id === "string"
            && decision.holder_window_id.length > 0,
        );
      }

      function holderDecisionActionAvailable(decision, actionKind) {
        if (!hasHolderDecisionTarget(decision)) {
          return false;
        }
        return actionKind === "stop_and_start_successor"
          ? decision.stop_available === true
          : decision.move_available === true;
      }

      function handleHolderDecisionAction(
        actionKind,
        button,
        interactionGuardReleased = false,
      ) {
        if (
          (!interactionGuardReleased
            && !releaseWizardInteractionGuardForChromeAction())
          || launchWizardOpenError
          || launchWizardPendingAction
          || button.disabled
        ) {
          return;
        }
        const decision = currentHolderDecision();
        if (!holderDecisionActionAvailable(decision, actionKind)) {
          return;
        }
        const action = {
          kind: actionKind,
          fingerprint: decision.fingerprint,
          window_id: decision.holder_window_id,
        };
        setLaunchWizardPendingAction(action);
        // A destructive holder action must not enter the generic reconnect
        // queue: once shifted from that queue, a second disconnect could lose
        // the only delivery while leaving the UI locked forever. An unsent or
        // disconnected attempt becomes manually retryable after the next
        // authoritative same-decision snapshot.
        const disposition = sendWizardAction(action, {
          queueIfDisconnected: false,
        });
        launchWizardPendingActionQueued = false;
        if (disposition !== "sent") {
          launchWizardPendingActionDisconnected = true;
        }
      }

      function handleLaunchWizardSubmitFromChrome() {
        if (currentHolderDecision()) {
          handleHolderDecisionAction("stop_and_start_successor", wizardSubmitButton);
          return;
        }
        if (
          !releaseWizardInteractionGuardForChromeAction()
          || launchWizardOpenError
          || wizardSubmitButton.disabled
        ) {
          return;
        }
        flushWizardBranchDraft();
        setLaunchWizardPendingAction({ kind: "submit" });
        sendWizardAction({ kind: "submit" });
      }

      function renderLaunchWizard() {
        wizardSubmitButton.classList.remove("destructive");
        if (!launchWizard && !launchWizardOpenError && !launchWizardOpening) {
          clearLaunchWizardPendingAction();
          syncLaunchWizardPendingChrome(false);
          const wasOpenBeforeClose = wizardModal.classList.contains("open");
          wizardModal.classList.remove("open");
          // SPEC-2356 — keep aria-hidden in lockstep with .open so screen
          // readers stop announcing the wizard when it slides closed.
          wizardModal.setAttribute("aria-hidden", "true");
          // SPEC-2356 — release the focus trap before restoring focus so
          // the trap doesn't intercept the focus move and pull it back in.
          if (wasOpenBeforeClose && typeof wizardFocusTrapRelease === "function") {
            wizardFocusTrapRelease();
            wizardFocusTrapRelease = null;
          }
          // SPEC-2356 — restore focus to the trigger that opened the wizard
          // so keyboard users land back on Open Workspace / Launch Agent / etc.
          if (wasOpenBeforeClose && wizardFocusReturn && typeof wizardFocusReturn.focus === "function") {
            try { wizardFocusReturn.focus({ preventScroll: true }); }
            catch { wizardFocusReturn.focus(); }
            wizardFocusReturn = null;
          }
          wizardSummary.innerHTML = "";
          wizardBody.innerHTML = "";
          wizardError.hidden = true;
          wizardError.textContent = "";
          if (wizardTitle) wizardTitle.textContent = "Launch Agent";
          wizardSubmitButton.textContent = "Launch";
          wizardSubmitButton.disabled = false;
          wizardSubmitButton.hidden = false;
          wizardBackButton.hidden = true;
          wizardBackButton.disabled = false;
          wizardCancelButton.textContent = "Cancel";
          wizardCancelButton.disabled = false;
          syncWizardDraftState();
          return;
        }

        syncWizardDraftState();
        // Issue #3192 — this derivation runs BEFORE the opening/openError
        // early returns below, so it is reached for generic branch / agent
        // pending states where `launchWizard` is null
        // (`launchWizardOpening` is set instead). Read the field null-safely:
        // a bare `launchWizard.launch_materialization_pending` throws and
        // renderLaunchWizard() never reaches the `.open` toggle, so the rail
        // button silently does nothing. Dereferences AFTER those early
        // returns are non-null by construction and stay bare.
        const isLaunchMaterializationPending = Boolean(
          launchWizard?.launch_materialization_pending,
        );
        const isLaunchActionPending =
          Boolean(launchWizardPendingAction) || isLaunchMaterializationPending;
        const isLaunchOpeningPending = Boolean(launchWizardOpening);
        const isLaunchSubmitPending =
          launchWizardPendingAction?.kind === "submit" || isLaunchMaterializationPending;
        syncLaunchWizardPendingChrome(isLaunchActionPending || isLaunchOpeningPending);
        const wasOpenWizard = wizardModal.classList.contains("open");
        if (!wasOpenWizard) {
          // Capture trigger BEFORE flipping .open so render-driven focus
          // moves don't overwrite our save.
          wizardFocusReturn = document.activeElement;
        }
        wizardModal.classList.add("open");
        wizardModal.removeAttribute("aria-hidden");
        if (!wasOpenWizard && wizardDialog && typeof wizardDialog.focus === "function") {
          // SPEC-2356 — move focus into the dialog so screen readers
          // announce "Launch Agent dialog" and keyboard users land inside.
          try { wizardDialog.focus({ preventScroll: true }); }
          catch { wizardDialog.focus(); }
        }
        if (!wasOpenWizard && wizardDialog) {
          // SPEC-2356 — trap Tab inside the wizard while it's open so
          // keyboard users can't escape into background content.
          wizardFocusTrapRelease = createFocusTrap(wizardDialog, { document });
        }

        if (launchWizardOpening) {
          if (wizardTitle) {
            wizardTitle.textContent = launchWizardOpening.title || "Launch Agent";
          }
          wizardMeta.textContent = launchWizardOpening.meta || "Agent launch";
          wizardBackButton.hidden = true;
          wizardBackButton.disabled = true;
          wizardSubmitButton.hidden = true;
          wizardSubmitButton.disabled = true;
          wizardCancelButton.textContent = "Cancel";
          wizardCancelButton.disabled = true;
          wizardError.hidden = true;
          wizardError.textContent = "";
          wizardSummary.innerHTML = "";
          wizardBody.innerHTML = "";
          const openingPanel = createNode("div", "launch-panel wizard-disabled");
          openingPanel.appendChild(
            createNode(
              "div",
              "launch-note launch-pending-note",
              launchWizardOpening.message || "Preparing Launch Agent...",
            ),
          );
          wizardBody.appendChild(openingPanel);
          return;
        }

        if (launchWizardOpenError) {
          if (wizardTitle) {
            wizardTitle.textContent = launchWizardOpenError.title || "Launch Agent";
          }
          wizardMeta.textContent =
            launchWizardOpenError.title === "Start Work"
              ? "Plan Agent launch"
              : "Launch Agent";
          wizardBackButton.hidden = true;
          wizardBackButton.disabled = false;
          wizardSubmitButton.hidden = true;
          wizardSubmitButton.disabled = true;
          wizardCancelButton.textContent = "Close";
          wizardCancelButton.disabled = false;
          wizardError.hidden = false;
          wizardError.textContent =
            launchWizardOpenError.message || "Unable to open Launch Wizard";
          wizardSummary.innerHTML = "";
          wizardBody.innerHTML = "";
          return;
        }

        const holderDecision = currentHolderDecision();
        const hasHolderTarget = hasHolderDecisionTarget(holderDecision);
        wizardSubmitButton.hidden = false;
        wizardBackButton.textContent = holderDecision
          ? launchWizardPendingAction?.kind === "move_existing_pane"
            ? "Moving..."
            : "Move existing pane"
          : "Back";
        wizardBackButton.hidden = !launchWizard.show_back_button;
        if (holderDecision) {
          wizardBackButton.hidden = false;
        }
        wizardBackButton.disabled = holderDecision
          ? Boolean(
              isLaunchActionPending
                || !hasHolderTarget
                || holderDecision.move_available !== true,
            )
          : Boolean(
              isLaunchActionPending
                || launchWizard.is_hydrating
                || launchWizard.runtime_resolution_pending
                || !launchWizard.show_back_button,
            );
        wizardCancelButton.textContent = "Cancel";
        if (wizardTitle) wizardTitle.textContent = launchWizard.title || "Launch Agent";
        wizardMeta.textContent = launchWizard.show_branch_controls === false
          ? "Plan Agent launch"
          : `Selected branch · ${
              displayBranchName(
                launchWizard.selected_branch_name || launchWizard.branch_name || "Work",
              )
            }`;
        wizardSubmitButton.textContent = isLaunchSubmitPending
          ? "Launching..."
          : launchWizard.primary_action_label || (
          launchWizard.is_hydrating
            ? "Loading..."
            : launchWizard.runtime_context_resolved === false
              ? "Continue"
              : launchWizard.branch_mode === "create_new"
                ? "Create and launch"
                : "Launch"
        );
        wizardSubmitButton.disabled = Boolean(
          isLaunchActionPending
            || launchWizard.is_hydrating
            || launchWizard.runtime_resolution_pending
            || launchWizard.primary_action_enabled === false,
        );
        if (holderDecision) {
          wizardSubmitButton.textContent =
            launchWizardPendingAction?.kind === "stop_and_start_successor"
              ? "Stopping..."
              : "Stop and start successor";
          wizardSubmitButton.classList.add("destructive");
          wizardSubmitButton.disabled = Boolean(
            isLaunchActionPending
              || !hasHolderTarget
              || holderDecision.stop_available !== true,
          );
        }
        wizardCancelButton.disabled = isLaunchActionPending;

        if (launchWizard.error || launchWizard.hydration_error) {
          wizardError.hidden = false;
          wizardError.textContent =
            launchWizard.error || launchWizard.hydration_error;
        } else {
          wizardError.hidden = true;
          wizardError.textContent = "";
        }

        renderWizardSummary();
        // SPEC-2014 FR-126/FR-127 — the backend now drives four mutually
        // exclusive wizard phases through dedicated flags:
        //   show_manual_setup       → Settings form
        //   show_runtime_confirmation→ Runtime step
        //   show_confirm             → Confirm (read-only summary + Launch)
        //   show_start_methods       → entry (start method picker)
        // The backend already strictly clears show_manual_setup during
        // Runtime / Confirm, but we re-derive exclusive locals here so the
        // renderer never paints two phases at once.
        const showConfirm = Boolean(launchWizard.show_confirm);
        const isRuntimeConfirmation = Boolean(
          launchWizard.runtime_context_resolved
          && launchWizard.show_runtime_confirmation
          && !showConfirm
        );
        const showManualSetup =
          launchWizard.show_manual_setup !== false
          && !isRuntimeConfirmation
          && !showConfirm;
        const showStartMethods = Boolean(
          launchWizard.show_start_methods
            && !isRuntimeConfirmation
            && !showConfirm
            && !launchWizard.runtime_resolution_pending
            && (launchWizard.start_methods || []).length > 0,
        );
        // Issue #7771: a stage of an Issue launch stands where the settings
        // form would be drawn.
        const planStage = launchWizard.issue_plan?.stage || null;
        const showSetupForms = showManualSetup && !isRuntimeConfirmation && !planStage;
        wizardBody.innerHTML = "";
        const wizardMain = createNode("div", "wizard-main");
        wizardMain.appendChild(renderWizardProgressRail());
        const wizardContentPane = createNode("div", "wizard-content-pane");
        const panel = createNode("div", "launch-panel");
        const isRuntimeResolutionPending = Boolean(launchWizard.runtime_resolution_pending);
        panel.classList.toggle(
          "wizard-disabled",
          isRuntimeResolutionPending || isLaunchActionPending,
        );
        if (launchWizard.is_hydrating) {
          panel.appendChild(
            createNode(
              "div",
              "launch-note",
              "Loading branch workspace, recent sessions, and Docker options...",
            ),
          );
        }
        if (launchWizard.runtime_resolution_pending) {
          panel.appendChild(
            createNode(
              "div",
              "launch-note",
              launchWizard.runtime_resolution_message || "Preparing runtime...",
            ),
          );
        }
        if (isLaunchSubmitPending) {
          panel.appendChild(
            createNode(
              "div",
              "launch-note launch-pending-note",
              launchWizard.launch_materialization_message || "Preparing worktree...",
            ),
          );
        }
        if (holderDecision) {
          const section = createLaunchSection(
            "Existing session",
            "Choose how to continue with the session already holding this work.",
          );
          section.appendChild(
            createNode(
              "div",
              "launch-note",
              holderDecision.holder_summary
                || (holderDecision.holder_session_id
                  ? `Session ${holderDecision.holder_session_id} is holding this work.`
                  : "An existing session is holding this work."),
            ),
          );
          if (!hasHolderTarget || holderDecision.stop_available !== true) {
            section.appendChild(
              createNode(
                "div",
                "launch-field-help",
                holderDecision.stop_unavailable_reason
                  || "Stop and start successor is unavailable for this session.",
              ),
            );
          }
          if (!hasHolderTarget || holderDecision.move_available !== true) {
            section.appendChild(
              createNode(
                "div",
                "launch-field-help",
                holderDecision.move_unavailable_reason
                  || "Move existing pane is unavailable for this session.",
              ),
            );
          }
          panel.appendChild(section);
        }

        // SPEC-3165 — the generic work-registration prompt stays skippable
        // and continues to drive the duplicate-work advisory.
        // Issue #7771: the stages of an Issue launch already have their Issue.
        if (isStartWorkLaunch() && !launchWizard.issue_plan?.stage) {
          const section = createLaunchSection(
            "Register an Issue",
            "Optional — describe the work for the Plan Agent to turn into an Issue or SPEC. You can skip this.",
          );
          const textarea = createNode("textarea", "launch-intake-input");
          textarea.placeholder = "e.g. register an issue for the login auth bug";
          textarea.rows = 2;
          textarea.value = wizardPromptDraft;
          textarea.addEventListener("input", () => {
            wizardPromptDraft = textarea.value;
            scheduleWorkAdvisory();
          });
          // Persist the prompt to wizard state on blur only (not per keystroke)
          // so typing never triggers a disruptive full wizard re-render.
          textarea.addEventListener("blur", () => {
            flushWizardPromptDraft();
          });
          section.appendChild(textarea);
          const advisory = createNode("div", "launch-advisory");
          advisory.id = "wizard-work-advisory";
          advisory.hidden = wizardAdvisoryResults.length === 0;
          section.appendChild(advisory);
          panel.appendChild(section);
          // Repaint any results already received into the fresh panel node.
          renderWorkAdvisoryPanel();
        }

        // SPEC-2014 FR-127 — Confirm step: a read-only review of the
        // resolved launch configuration plus the footer Launch button.
        // No editable controls are rendered here; the user revisits an
        // earlier phase (via the progress rail or Back) to change anything.
        if (showConfirm) {
          const section = createLaunchSection(
            "Confirm",
            "Review the launch configuration. Use the steps above or Back to change anything.",
          );
          const summaryList = createNode("div", "wizard-confirm-summary");
          for (const item of launchWizard.launch_summary || []) {
            const card = createNode("div", "wizard-summary-item");
            card.appendChild(createNode("div", "wizard-summary-label", item.label));
            card.appendChild(createNode("div", "wizard-summary-value", item.value));
            summaryList.appendChild(card);
          }
          section.appendChild(summaryList);
          appendAgentSettingsOrderNote(section, launchWizard.issue_monitor_pool);
          panel.appendChild(section);
        }

        if (showStartMethods) {
          const section = createLaunchSection(
            "Start methods",
            "Pick the safest next step for this agent on the selected branch.",
          );

          const methodList = createNode("div", "start-method-list");
          const startMethodGroups = [
            {
              id: "recommended",
              title: "Recommended",
              copy: "Best next step for the current state.",
            },
            {
              id: "available",
              title: "Available",
              copy: "Other ways to start, resume, or focus this agent.",
            },
            {
              id: "unavailable",
              title: "Unavailable",
              copy: "Requires saved settings, saved sessions, or a running agent.",
            },
          ];
          const methodsByGroup = new Map(
            startMethodGroups.map((group) => [group.id, []]),
          );
          for (const method of launchWizard.start_methods || []) {
            const fallbackGroup =
              method.enabled === false ? "unavailable" : "available";
            const requestedGroup =
              method.group || (method.enabled === false ? "unavailable" : "available");
            const groupId = methodsByGroup.has(requestedGroup)
              ? requestedGroup
              : fallbackGroup;
            methodsByGroup.get(groupId).push(method);
          }
          for (const group of startMethodGroups) {
            const methods = methodsByGroup.get(group.id) || [];
            if (methods.length === 0) {
              continue;
            }
            const groupNode = createNode(
              "div",
              `start-method-group start-method-group--${group.id}`,
            );
            const groupHeader = createNode("div", "start-method-group-header");
            groupHeader.appendChild(
              createNode("div", "start-method-group-title", group.title),
            );
            groupHeader.appendChild(
              createNode("div", "start-method-group-copy", group.copy),
            );
            groupNode.appendChild(groupHeader);
            for (const method of methods) {
              const button = createNode("button", "start-method-button");
              button.type = "button";
              const startMethodIntent = launchWizardStartMethodIntent(method.kind);
              button.dataset.executionIntent = startMethodIntent;
              const isStartMethodPending =
                launchWizardPendingAction?.kind === "use_start_method"
                  && launchWizardPendingAction.method === method.kind;
              button.classList.toggle("is-pending", isStartMethodPending);
              if (method.recommended === true) {
                button.classList.add("start-method-button--recommended");
              }
              button.disabled = method.enabled === false || isLaunchActionPending;
              const head = createNode("div", "start-method-head");
              head.appendChild(
                createNode(
                  "div",
                  "start-method-title",
                  isStartMethodPending
                    ? startMethodIntent === "resume"
                      ? "Opening..."
                      : startMethodIntent === "focus"
                        ? "Focusing..."
                        : "Preparing..."
                    : method.label,
                ),
              );
              if (method.badge) {
                head.appendChild(createNode("div", "start-method-badge", method.badge));
              }
              button.appendChild(head);
              button.appendChild(
                createNode("div", "start-method-summary", method.summary || ""),
              );
              const detail = method.enabled === false
                ? method.disabled_reason
                : method.detail;
              if (detail) {
                button.appendChild(createNode("div", "start-method-detail", detail));
              }
              const handleStartMethodLaunchAction = () => {
                if (
                  !releaseWizardInteractionGuardForChromeAction()
                  || button.disabled
                  || launchWizardPendingAction
                ) {
                  return;
                }
                setLaunchWizardPendingAction({
                  kind: "use_start_method",
                  method: method.kind,
                });
                sendWizardAction({
                  kind: "use_start_method",
                  method: method.kind,
                });
              };
              button.addEventListener("pointerup", (event) => {
                if (!isPrimaryPointerActivation(event)) {
                  return;
                }
                event.preventDefault();
                handleStartMethodLaunchAction();
              });
              button.addEventListener("click", () => {
                handleStartMethodLaunchAction();
              });
              groupNode.appendChild(button);
            }
            methodList.appendChild(groupNode);
          }
          section.appendChild(methodList);

          panel.appendChild(section);
        }

        // SPEC-2359 US-83 / FR-444: "open an existing branch" picker. Lets the
        // user continue on an eligible remote branch (no new work/* branch)
        // instead of starting a fresh work branch. Each candidate dispatches
        // SelectExistingBranch, which flips the wizard to continue-on-branch.
        const openBranchCandidates = Array.isArray(launchWizard.open_branch_candidates)
          ? launchWizard.open_branch_candidates
          : [];
        // SPEC-3214 FR-010: the standalone picker mode always renders this
        // section — it IS the surface — including a fetching placeholder
        // while the candidate refresh is still running.
        const isExistingBranchMode = launchWizard.mode === "existing_branch";
        if (isExistingBranchMode && openBranchCandidates.length === 0) {
          const branchPickerSection = createLaunchSection(
            "Open an existing branch",
            "Continue on a remote branch instead of creating a new work branch.",
          );
          branchPickerSection.appendChild(
            createNode(
              "div",
              "start-method-summary",
              "Fetching remote branches...",
            ),
          );
          panel.appendChild(branchPickerSection);
        }
        if ((showStartMethods || isExistingBranchMode) && openBranchCandidates.length > 0) {
          const branchPickerSection = createLaunchSection(
            "Open an existing branch",
            "Continue on a remote branch instead of creating a new work branch.",
          );
          const candidateList = createNode("div", "start-method-list");
          for (const candidate of openBranchCandidates) {
            const button = createNode("button", "start-method-button");
            button.type = "button";
            button.setAttribute("data-existing-branch", candidate);
            button.appendChild(
              createNode("div", "start-method-title", displayBranchName(candidate)),
            );
            button.appendChild(
              createNode(
                "div",
                "start-method-summary",
                "Continue on this branch (tracks the remote)",
              ),
            );
            const openExistingBranch = () => {
              if (
                !releaseWizardInteractionGuardForChromeAction()
                || launchWizardPendingAction
              ) {
                return;
              }
              sendWizardAction({
                kind: "select_existing_branch",
                branch_name: candidate,
              });
            };
            button.addEventListener("click", openExistingBranch);
            candidateList.appendChild(button);
          }
          branchPickerSection.appendChild(candidateList);
          panel.appendChild(branchPickerSection);
        }

        if (planStage === "assignee") {
          appendIssuePlanAssignees(panel, launchWizard.issue_plan, (agentMemberId) =>
            sendWizardAction({ kind: "set_agent_member", agent_member_id: agentMemberId }));
        }
        if (planStage === "plan") {
          appendIssuePlanAssignee(panel, launchWizard.issue_plan, () =>
            gotoWizardStep("settings"));
          if (launchWizard.execution_environment) {
            const environment = createLaunchSection(
              "Execution environment",
              "Decided by the order of this project's list.",
            );
            appendExecutionEnvironmentNote(environment, launchWizard.execution_environment);
            panel.appendChild(environment);
          }
          appendIssuePlanRows(
            panel,
            launchWizard.issue_plan,
            launchWizard.show_branch_controls === false,
          );
        }

        if (
          (showSetupForms || planStage === "plan")
          && launchWizard.show_branch_controls !== false
        ) {
          const section = createLaunchSection(
            "Branch",
            "Choose the selected branch or create a new branch from it.",
          );
          const grid = createNode("div", "launch-form-grid");
          appendChoiceField(
            grid,
            "Branch target",
            [
              {
                value: "use_selected",
                label: "Use selected",
                description:
                  launchWizard.selected_branch_name || "Launch on the selected branch",
              },
              {
                value: "create_new",
                label: "Create new",
                description: `Base · ${
                  launchWizard.selected_branch_name || "selected branch"
                }`,
              },
            ],
            launchWizard.branch_mode,
            (value) => {
              sendWizardAction({
                kind: "set_branch_mode",
                create_new: value === "create_new",
              });
            },
            true,
          );

          if (launchWizard.branch_mode === "create_new") {
            appendChoiceField(
              grid,
              "Branch type",
              launchWizard.branch_type_options || [],
              launchWizard.selected_branch_type,
              (value) => {
                flushWizardBranchDraft();
                sendWizardAction({
                  kind: "set_branch_type",
                  prefix: value,
                });
              },
              true,
            );
            const field = createLaunchField("Branch name", true);
            const input = createNode("input", "launch-input");
            input.type = "text";
            // SPEC-2356 — launch-field labels are <div>s (not <label>s)
            // so screen readers can't programmatically associate them
            // with the input. Set aria-label directly so the input
            // announces with its purpose ("Branch name, edit text").
            input.setAttribute("aria-label", "Branch name");
            input.value = wizardBranchDraft;
            input.placeholder = "feature/my-task";
            input.addEventListener("input", () => {
              wizardBranchDraft = input.value;
            });
            input.addEventListener("blur", () => {
              flushWizardBranchDraft();
            });
            field.appendChild(input);
            field.appendChild(
              createNode(
                "div",
                "launch-field-help",
                `Base branch · ${launchWizard.selected_branch_name || "selected"}`,
              ),
            );
            grid.appendChild(field);
          } else {
            const note = createLaunchField("Resolved target", true);
            note.appendChild(
              createNode(
                "div",
                "launch-note",
                launchWizard.selected_branch_name || launchWizard.branch_name,
              ),
            );
            grid.appendChild(note);
          }

          section.appendChild(grid);
          panel.appendChild(section);
        }

        // Issue #4911: in Issues settings form the sections below
        // are one Agent Settings set, so they render inside the open set.
        const setupParent = (
          showSetupForms
            && appendAgentSettingsSets(panel, launchWizard.issue_monitor_pool)
        ) || panel;

        if (showSetupForms) {
          const section = createLaunchSection(
            "Launch",
            "Choose what to launch on the selected branch.",
          );
          const grid = createNode("div", "launch-form-grid");
          appendChoiceOrSelectField(
            grid,
            "Target",
            launchWizard.launch_target_options || [],
            launchWizard.selected_launch_target,
            (value) =>
              sendWizardAction({
                kind: "set_launch_target",
                target: value === "shell" ? "shell" : "agent",
              }),
          );
          if (launchWizard.show_agent_settings) {
            if (launchWizard.issue_monitor_pool) {
              const members = [...(launchWizard.agent_member_options || [])];
              const selected = launchWizard.selected_agent_member_id || "";
              if (!members.some(member => member.value === selected)) members.push({ value: selected,
                label: selected ? `${selected} · Unavailable member` : "Select a registered member…" });
              const memberField = appendSelectField(grid, "Agent", members, selected,
                value => sendWizardAction({ kind: "set_agent_member", agent_member_id: value }));
              const explanation = members.find(member => member.value === selected)?.description;
              if (explanation) memberField.appendChild(createNode("div", "launch-field-help", explanation));
              const tool = createLaunchField("Tool");
              tool.appendChild(createNode("div", "launch-note", launchWizard.selected_agent_id || "Unavailable tool"));
              grid.appendChild(tool);
            } else {
              appendChoiceOrSelectField(grid, "Agent", launchWizard.agent_options || [], launchWizard.selected_agent_id,
                value => sendWizardAction({ kind: "set_agent", agent_id: value }));
            }
            if (launchWizard.selected_agent_id === "grok" || launchWizard.selected_agent_id === "muse"
              || launchWizard.selected_agent_id === "qwen") {
              appendTextField(
                grid,
                "Model",
                launchWizard.selected_model,
                {
                  muse: "Muse model id, e.g. muse-wonder-1.0 (blank = config)",
                  qwen: "Qwen Code model id (blank = config)",
                }[launchWizard.selected_agent_id] || "Grok model id (blank = config)",
                (value) =>
                  sendWizardAction({
                    kind: "set_model",
                    model: value,
                  }),
              );
            } else if ((launchWizard.model_options || []).length > 0
              || (launchWizard.selected_agent_id === "codex" && launchWizard.selected_model)) {
              const modelField = appendSelectField(
                grid,
                "Model",
                launchWizard.model_options || [],
                launchWizard.selected_model,
                (value) =>
                  sendWizardAction({
                    kind: "set_model",
                    model: value,
                  }),
              );
              if (launchWizard.selected_agent_id === "codex" && launchWizard.selected_model
                && !(launchWizard.model_options || []).some(option => option.value === launchWizard.selected_model)) {
                const select = modelField.querySelector("select");
                const saved = createNode("option", "", `${launchWizard.selected_model} · unavailable`);
                saved.value = launchWizard.selected_model;
                saved.disabled = true;
                select.prepend(saved);
                select.value = saved.value;
              }
            }
            // Explain restored model status beside the model field.
            if (launchWizard.model_fallback_notice) {
              const fallback = createLaunchField("Model changed", true);
              fallback.appendChild(
                createNode("div", "launch-note", launchWizard.model_fallback_notice),
              );
              grid.appendChild(fallback);
            }
            if (launchWizard.selected_agent_id === "codex" && launchWizard.show_codex_speed) {
              const unavailable = ultrafastUnavailableReason(
                launchWizard.codex_ultrafast_unavailable_reason,
              );
              const speeds = [
                { value: "off", label: "Off" },
                { value: "fast", label: "Fast" },
              ];
              // Keep a saved speed visible; the reason below says it is unavailable.
              if (!unavailable || launchWizard.codex_speed === "ultrafast") {
                speeds.push({ value: "ultrafast", label: "Ultrafast", disabled: Boolean(unavailable) });
              }
              const speed = appendChoiceOrSelectField(
                grid,
                "Speed",
                speeds,
                launchWizard.codex_speed || "off",
                (value) => sendWizardAction({ kind: "set_codex_speed", speed: value }),
              );
              if (unavailable) {
                speed.appendChild(createNode("div", "launch-field-help", unavailable));
              }
            }
            if (launchWizard.selected_agent_id === "claude" && launchWizard.show_fast_mode) {
              appendToggleField(
                grid,
                "Fast mode",
                "Use Claude Code Fast mode",
                launchWizard.fast_mode,
                (enabled) => sendWizardAction({ kind: "set_fast_mode", enabled }),
              );
            }
            if (launchWizard.show_reasoning) {
              const reasoningLabel = launchWizard.selected_agent_id === "grok"
                ? "Effort"
                : "Reasoning";
              appendReasoningField(
                grid,
                reasoningLabel,
                launchWizard.reasoning_options || [],
                launchWizard.selected_reasoning,
                (value) =>
                  sendWizardAction({
                    kind: "set_reasoning",
                    reasoning: value,
                  }),
              );
            }
          } else {
            const note = createLaunchField("Shell", true);
            note.appendChild(
              createNode(
                "div",
                "launch-note",
                "Open a plain shell in the selected branch and runtime.",
              ),
            );
            grid.appendChild(note);
          }
          if (launchWizard.show_windows_shell) {
            appendChoiceOrSelectField(
              grid,
              "Shell",
              launchWizard.windows_shell_options || [],
              launchWizard.selected_windows_shell,
              (value) =>
                sendWizardAction({
                  kind: "set_windows_shell",
                  shell: value,
                }),
            );
          }
          section.appendChild(grid);
          if (launchWizard.show_agent_settings) {
            appendAgentSetupNote(section, launchWizard.agent_setup);
            appendSafetyHooksNote(section, launchWizard.safety_hooks_notice);
            appendIssueMonitorPoolImpactNote(
              section,
              launchWizard.issue_monitor_pool_impact,
            );
            appendLaunchOverrideNote(section, launchWizard.issue_monitor_pool);
            appendExecutionEnvironmentNote(section, launchWizard.execution_environment);
          }
          setupParent.appendChild(section);
        }

        // SPEC-3152: Hermes-specific launch options, rendered only for the
        // Hermes agent. Provider is a curated dropdown sourced from the user's
        // config; the remaining fields are optional overrides (blank uses the
        // user's hermes setup / config.yaml). The wizard stays flat — no
        // nested disclosure — per the launch-wizard flatness invariant.
        if (showSetupForms && launchWizard.show_hermes_options) {
          const section = createLaunchSection(
            "Hermes options",
            "Provider, model, profile, toolsets and skills for the Hermes agent, listed from your ~/.hermes config. Blank fields use your hermes setup (config.yaml); pick Other… for values not in config.",
          );
          const grid = createNode("div", "launch-form-grid");
          appendHermesChoiceField(
            grid,
            "Provider",
            launchWizard.hermes_provider,
            launchWizard.hermes_provider_options || [],
            (value) =>
              sendWizardAction({
                kind: "set_hermes_option",
                field: "provider",
                value,
              }),
            { otherPlaceholder: "custom provider id", customLabel: "Custom provider" },
          );
          // Issue #3863 AC-1: model candidates follow the selected provider
          // (`providers.<id>.models`); the wizard state stays free-text so
          // "Other…" still reaches `set_model` unchanged.
          appendHermesChoiceField(
            grid,
            "Model",
            launchWizard.selected_model,
            launchWizard.hermes_model_options || [],
            (value) =>
              sendWizardAction({
                kind: "set_model",
                model: value,
              }),
            {
              otherPlaceholder: "e.g. anthropic/claude-sonnet-4",
              customLabel: "Custom model",
            },
          );
          appendHermesChoiceField(
            grid,
            "Profile",
            launchWizard.hermes_profile,
            launchWizard.hermes_profile_options || [],
            (value) =>
              sendWizardAction({
                kind: "set_hermes_option",
                field: "profile",
                value,
              }),
            { otherPlaceholder: "custom profile name", customLabel: "Custom profile" },
          );
          appendHermesMultiChoiceField(
            grid,
            "Toolsets",
            launchWizard.hermes_toolsets,
            launchWizard.hermes_toolset_options || [],
            (value) =>
              sendWizardAction({
                kind: "set_hermes_option",
                field: "toolsets",
                value,
              }),
            { otherPlaceholder: "other toolsets, comma-separated (optional)" },
          );
          appendHermesMultiChoiceField(
            grid,
            "Skills",
            launchWizard.hermes_skills,
            launchWizard.hermes_skill_options || [],
            (value) =>
              sendWizardAction({
                kind: "set_hermes_option",
                field: "skills",
                value,
              }),
            { otherPlaceholder: "other skills, comma-separated (optional)" },
          );
          appendTextField(
            grid,
            "Max turns",
            launchWizard.hermes_max_turns,
            "e.g. 40 (optional)",
            (value) =>
              sendWizardAction({
                kind: "set_hermes_option",
                field: "max_turns",
                value,
              }),
            false,
            "number",
          );
          appendToggleField(
            grid,
            "Safe mode",
            "Disable user config/plugins (also disables gwt hooks)",
            Boolean(launchWizard.hermes_safe_mode),
            (enabled) =>
              sendWizardAction({
                kind: "set_hermes_safe_mode",
                enabled,
              }),
          );
          section.appendChild(grid);
          setupParent.appendChild(section);
        }

        // SPEC-3151 FR-008: OpenCode-specific launch options, rendered only
        // for the OpenCode agent. OpenCode takes a single free-text
        // `provider/model` string (auth is host-global, so no provider bridge
        // is needed). The "not set up" hint and its in-pane launcher moved to
        // the agent-independent setup affordance (SPEC-3864).
        if (showSetupForms && launchWizard.show_opencode_options) {
          const section = createLaunchSection(
            "OpenCode options",
            "Model and provider sign-in for the OpenCode agent. Blank model uses your OpenCode config.",
          );
          const grid = createNode("div", "launch-form-grid");
          appendTextField(
            grid,
            "Model",
            launchWizard.selected_model,
            "e.g. anthropic/claude-sonnet-4 (blank = config)",
            (value) =>
              sendWizardAction({
                kind: "set_model",
                model: value,
              }),
          );
          section.appendChild(grid);
          setupParent.appendChild(section);
        }

        // SPEC-2014 Amendment 2026-05-20 (FR-057 / FR-058):
        // The Linked issue section renders only when the wizard was opened
        // through the Knowledge Issue Bridge. The issue number is shown as
        // read-only text instead of an editable input.
        if (showSetupForms && launchWizard.show_linked_issue) {
          const section = createLaunchSection(
            "Linked issue",
            "Read-only: this agent will be linked to the originating issue.",
          );
          const grid = createNode("div", "launch-form-grid");
          const field = createLaunchField("Issue number", false);
          // The launch-field label already announces "Issue number"; the
          // static value div is read alongside that label so SR users hear
          // "Issue number, #N" without needing a per-value aria-label.
          const value = createNode("div", "launch-static-value");
          value.textContent = `#${launchWizard.linked_issue_number}`;
          field.appendChild(value);
          grid.appendChild(field);
          section.appendChild(grid);
          panel.appendChild(section);
        }

        const hasRuntimeControls =
          launchWizard.show_runtime_target ||
          (launchWizard.show_docker_service &&
            (launchWizard.docker_service_options || []).length > 0) ||
          (launchWizard.show_docker_lifecycle &&
            (launchWizard.docker_lifecycle_options || []).length > 0);
        if (
          launchWizard.show_runtime_confirmation &&
          !showConfirm &&
          (hasRuntimeControls || isRuntimeConfirmation || !showManualSetup)
        ) {
          const section = createLaunchSection(
            "Runtime",
            "Choose where the session runs and how Docker services are used.",
          );
          const grid = createNode("div", "launch-form-grid");
          let appendedRuntimeControl = false;
          if (launchWizard.show_runtime_target) {
            appendChoiceOrSelectField(
              grid,
              "Runtime target",
              launchWizard.runtime_target_options || [],
              launchWizard.selected_runtime_target,
              (value) =>
                sendWizardAction({
                  kind: "set_runtime_target",
                  target: runtimeTargetPayload(value),
                }),
            );
            appendedRuntimeControl = true;
          }
          if (
            launchWizard.show_docker_service &&
            (launchWizard.docker_service_options || []).length > 0
          ) {
            appendSelectField(
              grid,
              "Docker service",
              launchWizard.docker_service_options || [],
              launchWizard.selected_docker_service,
              (value) =>
                sendWizardAction({
                  kind: "set_docker_service",
                  service: value,
                }),
            );
            appendedRuntimeControl = true;
          }
          if (
            launchWizard.show_docker_lifecycle &&
            (launchWizard.docker_lifecycle_options || []).length > 0
          ) {
            appendSelectField(
              grid,
              "Docker lifecycle",
              launchWizard.docker_lifecycle_options || [],
              launchWizard.selected_docker_lifecycle,
              (value) =>
                sendWizardAction({
                  kind: "set_docker_lifecycle",
                  intent: dockerLifecyclePayload(value),
                }),
            );
            appendedRuntimeControl = true;
          }
          if (!appendedRuntimeControl) {
            const note = createLaunchField("Runtime target", true);
            note.appendChild(
              createNode(
                "div",
                "launch-note",
                launchWizard.selected_runtime_target === "docker"
                  ? "Docker"
                  : "Host",
              ),
            );
            grid.appendChild(note);
          }
          section.appendChild(grid);
          // Issue #7652 (item 197): inherited from this project's last
          // launch, or a change made for this one.
          if (launchWizard.runtime_target_note) {
            section.appendChild(createNode(
              "div",
              "launch-field-help launch-runtime-note",
              launchWizard.runtime_target_note,
            ));
          }

          panel.appendChild(section);
        }

        setLaunchWizardPendingDisabled(
          panel,
          isRuntimeResolutionPending || isLaunchActionPending || launchWizard.agent_setup?.pending,
        );
        wizardContentPane.appendChild(panel);
        wizardMain.appendChild(wizardContentPane);
        wizardBody.appendChild(wizardMain);
      }

      // SPEC-3064 Phase 3 (E5): receive() delegates. The guard defer and
      // the wizard state mutation live here because launchWizard /
      // launchWizardOpenError are module-level lets now.
      function applyLaunchWizardStateEvent(event) {
        // Issue #2698 PR 1 (B7) — defer when user is mid-dropdown.
        if (
          wizardInteractionGuard.defer({
            kind: "launch_wizard_state",
            wizard: event.wizard,
          })
        ) {
          return;
        }
        const previousHolderFingerprint = currentHolderDecision()?.fingerprint || null;
        if (shouldClearLaunchWizardPendingAction(event.wizard)) {
          clearLaunchWizardPendingAction();
        }
        clearLaunchWizardOpening();
        if (event.wizard) {
          launchWizardOpenError = null;
        }
        resetWizardPromptForOpening(event.wizard);
        launchWizard = event.wizard;
        publishLaunchWizardVisibility();
        renderLaunchWizard();
        const nextHolderFingerprint = currentHolderDecision()?.fingerprint || null;
        if (
          nextHolderFingerprint
          && nextHolderFingerprint !== previousHolderFingerprint
          && !wizardCancelButton.disabled
          && typeof wizardCancelButton.focus === "function"
        ) {
          try { wizardCancelButton.focus({ preventScroll: true }); }
          catch { wizardCancelButton.focus(); }
        }
      }

      function applyLaunchWizardOpenErrorEvent(event) {
        // Issue #2698 PR 1 (B7) — defer when user is mid-dropdown.
        if (
          wizardInteractionGuard.defer({
            kind: "launch_wizard_open_error",
            title: event.title,
            message: event.message,
          })
        ) {
          return;
        }
        clearLaunchWizardPendingAction();
        clearLaunchWizardOpening();
        launchWizard = null;
        launchWizardOpenError = {
          title: event.title || "Launch Agent",
          message: event.message || "Unable to open Launch Wizard",
        };
        publishLaunchWizardVisibility();
        renderLaunchWizard();
      }

      // SPEC-3064 Phase 3 (E5): wizard branch of the global Esc handler.
      // preventDefaults and returns true when the wizard modal consumed the
      // event; app.js falls through to the other modals when it returns
      // false.
      function handleWizardEscapeKeydown(event) {
        if (wizardModal.classList.contains("open")) {
          // Wizard cancel is the explicit cancellation path; map Esc to
          // the same action so the modal isn't a keyboard trap.
          if (!releaseWizardInteractionGuardForChromeAction()) {
            event.preventDefault();
            return true;
          }
          if (isLaunchWizardCancellationBlocked()) {
            event.preventDefault();
            return true;
          }
          if (launchWizardOpenError) {
            closeLaunchWizardLocal();
          } else {
            sendWizardAction({ kind: "cancel" });
          }
          event.preventDefault();
          return true;
        }
        return false;
      }

      // SPEC-3064 Phase 3 (E5): wizard chrome wiring (footer buttons +
      // interaction-guard listeners), called once from app.js boot.
      function installWizardChrome() {
      wizardCancelButton.addEventListener("click", closeLaunchWizardFromChrome);
      wizardBackButton.addEventListener("click", () => {
        if (!releaseWizardInteractionGuardForChromeAction()) return;
        if (launchWizardOpenError || wizardBackButton.disabled) return;
        if (currentHolderDecision())
          return handleHolderDecisionAction("move_existing_pane", wizardBackButton, true);
        flushWizardBranchDraft();
        sendWizardAction({ kind: "back" });
      });
      wizardSubmitButton.addEventListener("pointerup", (event) => {
        if (!isPrimaryPointerActivation(event)) {
          return;
        }
        event.preventDefault();
        handleLaunchWizardSubmitFromChrome();
      });
      wizardSubmitButton.addEventListener("click", handleLaunchWizardSubmitFromChrome);
      // Issue #2698 PR 1 (B7) — interaction-guard wiring for native
      // <select> dropdowns inside the wizard body. We register
      // delegated listeners on `wizardBody` so they survive the
      // destructive re-render of its children. Activation on
      // pointerdown matches when the OS overlay opens; release on
      // `change` (commit), `focusout` (cancel), and `Escape` covers
      // every common termination path.
      // SPEC-2014 2026-05-29: the reasoning slider (`.launch-range__input`)
      // needs the same guard. Each value change commits set_reasoning, and the
      // backend echoes launch_wizard_state; without deferral that re-render
      // destroys and recreates the slider mid-drag (breaking the drag) and
      // drops keyboard focus between Arrow steps. Activate on focusin (covers
      // mouse press and keyboard tab-in) and release on focusout so re-renders
      // are coalesced for the whole interaction, not committed on every step.
      const isGuardedRange = (el) =>
        Boolean(el && el.classList && el.classList.contains("launch-range__input"));
      const isGuardedSegmentedOption = (el) =>
        Boolean(
          el
            && el.classList
            && el.classList.contains("launch-segmented__option"),
        );
      wizardBody.addEventListener("pointerdown", (event) => {
        const target = event.target;
        if (
          target
          && (
            target.tagName === "SELECT"
            || isGuardedRange(target)
            || isGuardedSegmentedOption(target)
          )
        ) {
          wizardInteractionGuard.activate();
        }
      });
      wizardBody.addEventListener("focusin", (event) => {
        if (
          isGuardedRange(event.target)
          || isGuardedSegmentedOption(event.target)
        ) {
          wizardInteractionGuard.activate();
        }
      });
      wizardBody.addEventListener("change", (event) => {
        const target = event.target;
        // <select> commits on change; the range keeps the guard active across
        // multiple Arrow steps / the post-drag focused state until focusout.
        if (target && target.tagName === "SELECT") {
          wizardInteractionGuard.release();
        }
      });
      wizardBody.addEventListener("focusout", (event) => {
        const target = event.target;
        if (
          target
          && (
            target.tagName === "SELECT"
            || isGuardedRange(target)
            || isGuardedSegmentedOption(target)
          )
        ) {
          wizardInteractionGuard.release();
        }
      });
      wizardModal.addEventListener("keydown", (event) => {
        if (event.key === "Escape" && wizardInteractionGuard.isActive()) {
          wizardInteractionGuard.release();
        }
      });
      }

      return {
        visibilityModel,
        syncWizardDraftState,
        flushWizardBranchDraft,
        renderLaunchWizard,
        openExistingBranchPendingWizard,
        openLaunchAgentPendingWizard,
        applyLaunchWizardStateEvent,
        applyLaunchWizardOpenErrorEvent,
        applyWorkAdvisoryResultEvent,
        resyncWorkAdvisory,
        handleLaunchWizardTransportChange,
        handleWizardEscapeKeydown,
        installWizardChrome,
      };
}
