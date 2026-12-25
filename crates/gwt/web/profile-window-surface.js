// Profiles share canonical snapshots and status through one data model.
// Drafts, selection, focus, timers, and in-flight save control stay local.
//
// deps:
// - send(message): forward a frontend event over the WebSocket bridge.
// - createNode(tag, className, textContent): shared DOM helper.
// - windowMap: workspace window element map owned by app.js.
// - focusWindowLocally(windowId) / sendWindowFocus(windowId): focus paths.
import { createUiStateStore } from "/ui-state-store.js";

const PROFILE_ENV_KEY_TAKEN =
  "Another variable in this set already has this name. Choose a different name.";
// SPEC profile-window FR-027: shown in place of every value until Show.
const HIDDEN_VALUE = "••••••••";

export function createProfileWindowSurface({
  send,
  createNode,
  windowMap,
  focusWindowLocally,
  sendWindowFocus,
}) {
      const profileStateMap = new Map();
      const profileModel = createUiStateStore({});
      const profileSubscriptions = new Map();
      const emptyProfileData = {
        snapshot: null,
        loading: false,
        saving: false,
        error: "",
        reply: null,
      };

      function profileData(windowId) {
        return profileModel.read()[windowId] || emptyProfileData;
      }

      function updateProfileData(windowId, changes) {
        profileModel.update((current) => ({
          ...current,
          [windowId]: { ...emptyProfileData, ...current[windowId], ...changes },
        }));
      }

      function ensureProfileState(windowId) {
        if (!profileStateMap.has(windowId)) {
          profileStateMap.set(windowId, {
            windowId,
            selectedProfile: null,
            draft: null,
            saveTimer: null,
            renderedContext: null,
            renamePending: false,
            // Names sent in saves whose reply has not switched the set yet.
            sentNames: [],
            sentSignature: null,
            // Another set was asked for, so nothing more is saved to this one.
            leaving: false,
            // The computer's own variables: the group is open, and the rows
            // whose value the person asked to see.
            computerOpen: false,
            shownComputerValues: new Set(),
            // A name typed to stop passing a variable, not added yet.
            notPassedName: "",
          });
        }
        return profileStateMap.get(windowId);
      }

      function requestProfile(windowId) {
        ensureProfileState(windowId);
        if (profileData(windowId).loading) {
          return;
        }
        updateProfileData(windowId, { loading: true, error: "" });
        send({
          kind: "load_profile",
          id: windowId,
        });
      }

      function resyncProfile(windowIds) {
        for (const windowId of windowIds) {
          const state = profileStateMap.get(windowId);
          // A read cannot acknowledge an uncertain rename or rebase its draft.
          // Keep the draft/error until a reply or an explicit refresh resolves it.
          if (!state || state.renamePending) continue;
          updateProfileData(windowId, { loading: false });
          requestProfile(windowId);
        }
      }

      function clearProfileSaveTimer(state) {
        if (state.saveTimer !== null) {
          clearTimeout(state.saveTimer);
          state.saveTimer = null;
        }
      }

      function profileDraftFromEntry(profile) {
        if (!profile) {
          return null;
        }
        return {
          currentName: profile.name,
          name: profile.name,
          description: profile.description || "",
          envVars: (profile.env_vars || []).map((entry) => ({
            key: entry.key || "",
            value: entry.value || "",
          })),
          disabledEnv: (profile.disabled_env || []).map((entry) => entry || ""),
        };
      }

      function normalizeProfileEnvKey(key) {
        return String(key || "").trim();
      }

      function profileDraftPayload(draft) {
        if (!draft) {
          return { envVars: [], disabledEnv: [] };
        }
        const envByKey = new Map();
        for (const entry of draft.envVars || []) {
          const key = normalizeProfileEnvKey(entry.key);
          // A value nobody typed yet must not replace the computer's own.
          if (!key || entry.untouched) {
            continue;
          }
          envByKey.set(key, {
            key,
            value: entry.value ?? "",
          });
        }
        const disabledSet = new Set();
        for (const entry of draft.disabledEnv || []) {
          const key = normalizeProfileEnvKey(entry);
          if (key) {
            disabledSet.add(key);
          }
        }
        for (const key of disabledSet) {
          envByKey.delete(key);
        }
        return {
          envVars: Array.from(envByKey.values()).sort((left, right) =>
            left.key.localeCompare(right.key),
          ),
          disabledEnv: Array.from(disabledSet).sort((left, right) =>
            left.localeCompare(right),
          ),
        };
      }

      function removeProfileDisabledKey(draft, key) {
        const normalized = normalizeProfileEnvKey(key);
        draft.disabledEnv = (draft.disabledEnv || []).filter(
          (entry) => normalizeProfileEnvKey(entry) !== normalized,
        );
      }

      function profileEnvKeyIsTaken(draft, current, next) {
        const key = normalizeProfileEnvKey(next);
        return key !== "" && key !== normalizeProfileEnvKey(current) &&
          [...(draft.envVars || []).map((entry) => entry.key), ...(draft.disabledEnv || [])]
            .some((entry) => normalizeProfileEnvKey(entry) === key);
      }

      // The rows of the three groups. A row that sets a value carries its draft
      // entry, so an edit reaches the draft whatever its key is by then.
      function profileEnvironmentGroups(snapshot, draft) {
        const disabled = profileDraftPayload(draft).disabledEnv;
        const computer = new Map((snapshot.os_env || [])
          .map((entry) => [normalizeProfileEnvKey(entry.key), entry.value ?? ""])
          .filter(([key]) => key));
        const byKey = (left, right) => left.key.localeCompare(right.key);
        const named = new Map();
        const pending = [];
        for (const entry of draft.envVars || []) {
          const key = normalizeProfileEnvKey(entry.key);
          if (!key) pending.push({ kind: "pending", key: "", entry });
          else if (!disabled.includes(key)) {
            named.set(key, { kind: computer.has(key) ? "os" : "added", key, entry });
          }
        }
        return {
          variables: [...[...named.values()].sort(byKey), ...pending],
          notPassed: disabled.map((key) => ({ kind: computer.has(key) ? "os" : "added", key })),
          computer: [...computer].filter(([key]) => !named.has(key) && !disabled.includes(key))
            .map(([key, value]) => ({ kind: "os", key, value })).sort(byKey),
        };
      }

      function selectedProfileEntry(state) {
        const profiles = profileData(state.windowId).snapshot?.profiles || [];
        if (!state.selectedProfile) {
          return null;
        }
        return profiles.find((profile) => profile.name === state.selectedProfile) || null;
      }

      function syncProfileDraftFromSelection(state) {
        const selected = selectedProfileEntry(state);
        state.draft = profileDraftFromEntry(selected);
        state.sentSignature = null;
      }

      function profileDraftSignature(draft) {
        if (!draft) {
          return "";
        }
        const payload = profileDraftPayload(draft);
        return JSON.stringify({
          currentName: draft.currentName,
          name: draft.name,
          description: draft.description,
          envVars: payload.envVars,
          disabledEnv: payload.disabledEnv,
        });
      }

      function profileDraftIsDirty(state) {
        const selected = selectedProfileEntry(state);
        return profileDraftSignature(state.draft) !== profileDraftSignature(profileDraftFromEntry(selected));
      }

      // Undoing an edit whose save has no reply yet matches the old snapshot,
      // but the store may already hold that edit.
      function profileSaveIsNeeded(state) {
        return profileDraftIsDirty(state) ||
          Boolean(state.sentSignature && state.sentSignature !== profileDraftSignature(state.draft));
      }

      function updateProfileStatus(windowId) {
        const element = windowMap.get(windowId);
        const status = element?.querySelector(".profile-status");
        if (!status) {
          return;
        }
        const data = profileData(windowId);
        const profileCount = data.snapshot?.profiles?.length || 0;
        const activeProfile = data.snapshot?.active_profile || "default";
        status.textContent = data.error
          ? data.error
          : data.loading
            ? data.saving
              ? "Saving environment variable set…"
              : "Loading environment variable sets…"
            : data.saving
              ? "Saving environment variable set…"
              : `Device default: ${activeProfile} · ${profileCount} set${profileCount === 1 ? "" : "s"}`;
        status.className = "profile-status";
        if (data.error) {
          status.classList.add("error");
        } else if (data.loading || data.saving) {
          status.classList.add("info");
        }
        updateProfileActions(windowId);
      }

      // Fields drawn while a request was open may outlive its reply, so enable
      // their buttons again. A save must not disable them: it starts when a click
      // on one of them leaves a field, and that click would be lost.
      function updateProfileActions(windowId) {
        if (profileData(windowId).loading) return;
        const element = windowMap.get(windowId);
        for (const activate of element?.querySelectorAll("[data-action='activate-profile']") || []) activate.disabled = false;
        for (const remove of element?.querySelectorAll("[data-action='delete-profile']") || []) {
          remove.disabled = remove.dataset.blocked === "true";
        }
      }

      function profileHasEditableFocus(windowId) {
        const element = windowMap.get(windowId)?.querySelector(".profile-root");
        const active = document.activeElement;
        return Boolean(
          element &&
            active &&
            element.contains(active) &&
            active.matches?.("input, textarea, select"),
        );
      }

      // What the window shows besides the draft being edited. The reply to an
      // autosave changes none of it, however many saves overlap and whether
      // their replies arrive one by one, merged, or never (Issue #8991).
      function profileRenderContext(state) {
        const { snapshot } = profileData(state.windowId);
        return JSON.stringify([
          state.selectedProfile,
          snapshot?.os_env,
          snapshot?.profiles?.map((profile) => profile.name === state.selectedProfile
            ? { ...profile, description: null, env_vars: null, disabled_env: null }
            : profile),
        ]);
      }

      // Rebuilding the fields would drop the focus and the keys typed next.
      function profileEditingIsCurrent(windowId, state) {
        return profileHasEditableFocus(windowId) &&
          state.renderedContext === profileRenderContext(state);
      }

      function flushProfileSave(windowId) {
        const state = ensureProfileState(windowId);
        clearProfileSaveTimer(state);
        if (!state.draft) {
          updateProfileData(windowId, { saving: false });
          return;
        }
        if (!profileSaveIsNeeded(state)) {
          updateProfileData(windowId, { saving: false });
          return;
        }
        if (state.draft.name !== state.draft.currentName) {
          state.renamePending = true;
          state.sentNames.push(state.draft.name.trim());
        }
        updateProfileData(windowId, { loading: true, saving: true, error: "" });
        const payload = profileDraftPayload(state.draft);
        state.sentSignature = profileDraftSignature(state.draft);
        send({
          kind: "save_profile",
          id: windowId,
          current_name: state.draft.currentName,
          name: state.draft.name,
          description: state.draft.description,
          env_vars: payload.envVars,
          disabled_env: payload.disabledEnv,
        });
      }

      function scheduleProfileSave(windowId) {
        const state = ensureProfileState(windowId);
        clearProfileSaveTimer(state);
        updateProfileData(windowId, { saving: true });
        state.saveTimer = setTimeout(() => {
          state.saveTimer = null;
          flushProfileSave(windowId);
        }, 250);
      }

      function selectProfile(windowId, profileName) {
        const state = ensureProfileState(windowId);
        if (state.selectedProfile === profileName) {
          return;
        }
        if (profileSaveIsNeeded(state)) {
          flushProfileSave(windowId);
        } else {
          clearProfileSaveTimer(state);
        }
        state.leaving = true;
        updateProfileData(windowId, { loading: true, error: "" });
        send({
          kind: "select_profile",
          id: windowId,
          profile_name: profileName,
        });
      }

      function createProfile(windowId, requested = "") {
        const name = requested.trim();
        if (!name) {
          return;
        }
        const state = ensureProfileState(windowId);
        if (profileSaveIsNeeded(state)) {
          flushProfileSave(windowId);
        } else {
          clearProfileSaveTimer(state);
        }
        state.leaving = true;
        updateProfileData(windowId, { loading: true, error: "" });
        send({
          kind: "create_profile",
          id: windowId,
          name,
        });
      }

      function setActiveProfile(windowId, name = ensureProfileState(windowId).selectedProfile) {
        if (!name) {
          return;
        }
        updateProfileData(windowId, { loading: true, error: "" });
        send({
          kind: "set_active_profile",
          id: windowId,
          profile_name: name,
        });
      }

      function deleteProfile(windowId, name = ensureProfileState(windowId).selectedProfile) {
        const state = ensureProfileState(windowId);
        if (!name) {
          return;
        }
        if (!window.confirm(`Delete the "${name}" environment variable set? Projects that use it will have no set assigned.`)) {
          return;
        }
        if (name === state.selectedProfile) clearProfileSaveTimer(state);
        updateProfileData(windowId, { loading: true, saving: Boolean(state.saveTimer), error: "" });
        send({
          kind: "delete_profile",
          id: windowId,
          profile_name: name,
        });
      }

      function profileButton(text, label, onClick, action = "") {
        const button = createNode("button", "wizard-button is-compact", text);
        button.type = "button";
        if (label && label !== text) button.setAttribute("aria-label", label);
        if (action) button.dataset.action = action;
        button.addEventListener("click", onClick);
        return button;
      }

      const plural = (count, one, many = `${one}s`) => `${count} ${count === 1 ? one : many}`;

      function renderProfileList(windowId) {
        const list = windowMap.get(windowId)?.querySelector(".profile-list");
        if (!list) return;
        const state = ensureProfileState(windowId);
        const data = profileData(windowId);
        const profiles = data.snapshot?.profiles || [];
        list.replaceChildren();
        if (!data.loading && profiles.length === 0) {
          list.appendChild(createNode("p", "profile-empty-copy",
            "No environment variable sets yet. Name one below to start."));
        }

        for (const profile of profiles) {
          const isSelected = profile.name === state.selectedProfile;
          const row = createNode("div", "profile-row");
          row.dataset.profile = profile.name;
          const select = createNode("button", "profile-row-select");
          select.type = "button";
          if (isSelected) {
            row.classList.add("selected");
            select.setAttribute("aria-current", "true");
          }
          select.addEventListener("click", () => selectProfile(windowId, profile.name));
          const header = createNode("span", "profile-row-header");
          header.appendChild(createNode("span", "profile-row-title", profile.name));
          if (profile.is_active) {
            header.appendChild(createNode("span", "profile-chip active", "Device default"));
          }
          if (profile.is_default) {
            header.appendChild(createNode("span", "profile-chip", "Built-in"));
          }
          select.appendChild(header);
          if (profile.description) {
            select.appendChild(createNode("span", "profile-row-copy", profile.description));
          }
          const projectCount = profile.assigned_project_count || 0;
          select.appendChild(createNode("span", "profile-row-meta", [
            plural(profile.env_vars.length, "variable"),
            `${profile.disabled_env.length} not passed`,
            `Assigned to ${plural(projectCount, "project")}`,
          ].join(" · ")));
          row.appendChild(select);

          const actions = createNode("div", "profile-row-actions");
          if (!profile.is_active) {
            const activate = profileButton("Use as device default", `Use ${profile.name} as device default`,
              () => setActiveProfile(windowId, profile.name), "activate-profile");
            activate.disabled = data.loading;
            actions.appendChild(activate);
          }
          if (!profile.is_default) {
            const remove = profileButton("Delete", `Delete ${profile.name}`,
              () => deleteProfile(windowId, profile.name), "delete-profile");
            remove.dataset.blocked = String(Boolean(profile.is_active));
            remove.disabled = data.loading || profile.is_active;
            if (profile.is_active) remove.title = "Choose another device default before deleting this set.";
            actions.appendChild(remove);
          }
          row.appendChild(actions);
          list.appendChild(row);
        }
      }

      function profileGroup(title, help) {
        const group = createNode("section", "profile-group");
        group.appendChild(createNode("h4", "profile-group-title", title));
        if (help) group.appendChild(createNode("p", "profile-group-help", help));
        return group;
      }

      function profileEnvRow(windowId, row, mode) {
        const node = createNode("div", `profile-env-row is-${mode}`);
        node.dataset.envKind = row.kind;
        node.dataset.envKey = row.key;
        return node;
      }

      function profileKeyCell(key, note) {
        const cell = createNode("div", "profile-env-name");
        const name = createNode("div", "profile-env-key", key);
        name.title = key;
        cell.appendChild(name);
        if (note) cell.appendChild(createNode("div", "profile-env-note", note));
        return cell;
      }

      // The value stays out of titles and accessible names, so nothing but
      // the shown field holds it.
      function profileRevealButton(name, shown, onToggle) {
        const button = profileButton("", "", () => {
          shown = !shown;
          paint();
          onToggle(shown);
        }, "toggle-value");
        const paint = () => {
          button.textContent = shown ? "Hide" : "Show";
          button.setAttribute("aria-label", `${shown ? "Hide" : "Show"} the value of ${name() || "the new variable"}`);
          button.setAttribute("aria-pressed", String(shown));
        };
        paint();
        button.repaint = paint;
        return button;
      }

      function redrawProfileEditor(windowId, focusSelector = "") {
        renderProfile(windowId, true);
        if (focusSelector) {
          windowMap.get(windowId)?.querySelector(focusSelector)?.focus?.({ preventScroll: true });
        }
      }

      // A row whose value this set decides: one of the computer's variables, or
      // an added one, whose name can be edited.
      function renderVariableRow(windowId, state, row) {
        const { entry } = row;
        const node = profileEnvRow(windowId, row, "override");
        const currentName = () => normalizeProfileEnvKey(entry.key);
        const valueInput = document.createElement("input");
        const labelValue = () => valueInput.setAttribute("aria-label",
          `Set value for ${currentName() || "the new variable"}`);

        if (row.kind === "os") {
          node.appendChild(profileKeyCell(row.key, "Replaces this computer's value"));
        } else {
          const keyInput = document.createElement("input");
          keyInput.type = "text";
          keyInput.placeholder = "KEY";
          keyInput.value = entry.key;
          keyInput.autocomplete = "off";
          keyInput.spellcheck = false;
          keyInput.setAttribute("aria-label", "Environment variable key");
          keyInput.addEventListener("input", () => {
            // Two rows with one name would merge into one variable. While the
            // name is taken, this row keeps its last own name, and a new row
            // none.
            const taken = profileEnvKeyIsTaken(state.draft, entry.key, keyInput.value);
            keyInput.setAttribute("aria-invalid", String(taken));
            if (taken || profileData(windowId).error === PROFILE_ENV_KEY_TAKEN) {
              updateProfileData(windowId, { error: taken ? PROFILE_ENV_KEY_TAKEN : "" });
            }
            if (taken && row.kind === "pending") entry.key = "";
            if (taken) return;
            entry.key = keyInput.value;
            node.dataset.envKey = currentName();
            labelValue();
            reveal.repaint();
            scheduleProfileSave(windowId);
          });
          keyInput.addEventListener("blur", () => flushProfileSave(windowId));
          node.appendChild(keyInput);
        }

        valueInput.type = entry.shown ? "text" : "password";
        valueInput.autocomplete = "off";
        valueInput.spellcheck = false;
        valueInput.placeholder = entry.untouched ? "Not saved until you type a value" : "Empty value";
        valueInput.value = entry.value ?? "";
        labelValue();
        valueInput.addEventListener("input", () => {
          entry.value = valueInput.value;
          entry.untouched = false;
          valueInput.placeholder = "Empty value";
          scheduleProfileSave(windowId);
        });
        valueInput.addEventListener("blur", () => flushProfileSave(windowId));
        node.appendChild(valueInput);

        const actions = createNode("div", "profile-env-actions");
        const reveal = profileRevealButton(currentName, Boolean(entry.shown), (shown) => {
          entry.shown = shown;
          valueInput.type = shown ? "text" : "password";
        });
        actions.appendChild(reveal);
        const remove = profileButton(row.kind === "os" ? "Reset" : "Remove", "", () => {
          state.draft.envVars = state.draft.envVars.filter((candidate) => candidate !== entry);
          redrawProfileEditor(windowId, ".profile-env-add-row");
          scheduleProfileSave(windowId);
        }, "remove-variable");
        remove.setAttribute("aria-label", row.kind === "os"
          ? `Use this computer's value for ${row.key} again` : `Remove ${row.key || "the new variable"}`);
        actions.appendChild(remove);
        node.appendChild(actions);
        return node;
      }

      function renderNotPassedGroup(windowId, state, rows) {
        const group = profileGroup("Not passed",
          "Agents and terminals start without these variables of this computer.");
        const list = createNode("div", "profile-env-list");
        for (const row of rows) {
          const node = profileEnvRow(windowId, row, "disabled");
          node.appendChild(profileKeyCell(row.key, row.kind === "os" ? "" : "This computer has no such variable now"));
          const actions = createNode("div", "profile-env-actions");
          actions.appendChild(profileButton("Pass again", `Pass ${row.key} again`, () => {
            removeProfileDisabledKey(state.draft, row.key);
            redrawProfileEditor(windowId, ".profile-not-passed-name");
            scheduleProfileSave(windowId);
          }, "pass-variable"));
          node.appendChild(actions);
          list.appendChild(node);
        }
        if (!rows.length) list.appendChild(createNode("p", "profile-empty-copy", "Every variable of this computer is passed."));
        group.appendChild(list);

        const form = createNode("form", "profile-inline-form");
        const input = createNode("input", "profile-not-passed-name");
        input.type = "text";
        input.placeholder = "KEY";
        input.autocomplete = "off";
        input.spellcheck = false;
        input.value = state.notPassedName;
        input.setAttribute("aria-label", "Name of a variable not to pass");
        const add = profileButton("Add", "Add to the variables not passed", () => {});
        add.type = "submit";
        const sync = () => {
          const key = normalizeProfileEnvKey(input.value);
          const taken = profileEnvKeyIsTaken(state.draft, "", key);
          input.setAttribute("aria-invalid", String(taken));
          if (taken || profileData(windowId).error === PROFILE_ENV_KEY_TAKEN) {
            updateProfileData(windowId, { error: taken ? PROFILE_ENV_KEY_TAKEN : "" });
          }
          add.disabled = !key || taken;
        };
        add.disabled = !normalizeProfileEnvKey(input.value);
        input.addEventListener("input", () => { state.notPassedName = input.value; sync(); });
        form.addEventListener("submit", (event) => {
          event.preventDefault();
          if (add.disabled) return;
          state.draft.disabledEnv.push(normalizeProfileEnvKey(input.value));
          state.notPassedName = "";
          redrawProfileEditor(windowId, ".profile-not-passed-name");
          scheduleProfileSave(windowId);
        });
        form.append(input, add);
        group.appendChild(form);
        return group;
      }

      // Rows, and with them the values, enter the page only while it is open.
      function renderComputerGroup(windowId, state, rows) {
        const group = createNode("details", "profile-group profile-computer");
        group.open = state.computerOpen;
        const summary = createNode("summary", "profile-group-title",
          `From this computer · ${plural(rows.length, "variable")}`);
        const list = createNode("div", "profile-env-list");
        const fill = () => {
          list.replaceChildren();
          if (!group.open) return;
          for (const row of rows) {
            const node = profileEnvRow(windowId, row, "use_os");
            node.appendChild(profileKeyCell(row.key));
            let shown = state.shownComputerValues.has(row.key);
            const value = createNode("div", "profile-env-os-value", shown ? row.value : HIDDEN_VALUE);
            node.appendChild(value);
            const actions = createNode("div", "profile-env-actions");
            actions.appendChild(profileRevealButton(() => row.key, shown, (next) => {
              state.shownComputerValues[next ? "add" : "delete"](row.key);
              value.textContent = next ? row.value : HIDDEN_VALUE;
            }));
            actions.appendChild(profileButton("Set a value", `Set a value for ${row.key}`, () => {
              state.draft.envVars.push({ key: row.key, value: "", untouched: true, shown: true });
              redrawProfileEditor(windowId, `.profile-env-row[data-env-key="${CSS.escape(row.key)}"] input`);
            }, "set-value"));
            actions.appendChild(profileButton("Don't pass", `Don't pass ${row.key}`, () => {
              state.draft.disabledEnv.push(row.key);
              redrawProfileEditor(windowId, ".profile-computer > summary");
              scheduleProfileSave(windowId);
            }, "skip-variable"));
            node.appendChild(actions);
            list.appendChild(node);
          }
        };
        group.addEventListener("toggle", () => {
          if (state.computerOpen === group.open) return;
          state.computerOpen = group.open;
          fill();
        });
        group.append(summary, createNode("p", "profile-group-help",
          "Passed as they are, unless this set gives them a value or leaves them out."), list);
        fill();
        return group;
      }

      function renderProfile(windowId, preserveDraft = false) {
        const element = windowMap.get(windowId);
        if (!element) {
          return;
        }
        const body = element.querySelector(".window-body");
        if (!body) {
          return;
        }
        const state = ensureProfileState(windowId);
        const data = profileData(windowId);
        const snapshot = data.snapshot || {
          active_profile: "default",
          selected_profile: "default",
          profiles: [],
          os_env: [],
          merged_preview: [],
        };
        const profiles = snapshot.profiles || [];
        const status = body.querySelector(".profile-status");
        const editor = body.querySelector(".profile-editor-pane");
        if (!status || !editor) {
          return;
        }

        if (
          state.selectedProfile &&
          !profiles.some((profile) => profile.name === state.selectedProfile)
        ) {
          state.selectedProfile = null;
        }
        if (!state.selectedProfile) {
          state.selectedProfile =
            snapshot.selected_profile || snapshot.active_profile || (profiles[0] ? profiles[0].name : null);
          preserveDraft = false;
        }

        if (!preserveDraft || !state.draft || state.draft.currentName !== state.selectedProfile) {
          syncProfileDraftFromSelection(state);
          state.shownComputerValues.clear();
          state.notPassedName = "";
        }
        state.renderedContext = profileRenderContext(state);

        updateProfileStatus(windowId);
        renderProfileList(windowId);

        editor.replaceChildren();
        const selected = selectedProfileEntry(state);
        if (!selected || !state.draft) {
          return;
        }

        const metadata = profileGroup("Name and description");
        const nameField = createNode("label", "profile-field");
        nameField.appendChild(createNode("span", "", "Name"));
        const nameInput = document.createElement("input");
        nameInput.type = "text";
        nameInput.value = state.draft.name;
        nameInput.addEventListener("input", () => {
          state.draft.name = nameInput.value;
          scheduleProfileSave(windowId);
        });
        nameInput.addEventListener("blur", () => flushProfileSave(windowId));
        nameField.appendChild(nameInput);
        const descriptionField = createNode("label", "profile-field");
        descriptionField.appendChild(createNode("span", "", "Description"));
        const descriptionInput = document.createElement("textarea");
        descriptionInput.className = "profile-textarea";
        descriptionInput.rows = 1;
        descriptionInput.value = state.draft.description;
        descriptionInput.addEventListener("input", () => {
          state.draft.description = descriptionInput.value;
          scheduleProfileSave(windowId);
        });
        descriptionInput.addEventListener("blur", () => flushProfileSave(windowId));
        descriptionField.appendChild(descriptionInput);
        const fields = createNode("div", "profile-fields");
        fields.append(nameField, descriptionField);
        metadata.appendChild(fields);

        const groups = profileEnvironmentGroups(snapshot, state.draft);
        const variables = profileGroup(`Variables in "${selected.name}"`);
        const list = createNode("div", "profile-env-list");
        for (const row of groups.variables) list.appendChild(renderVariableRow(windowId, state, row));
        if (!groups.variables.length) list.appendChild(createNode("p", "profile-empty-copy", "No variables in this set."));
        variables.appendChild(list);
        const addRow = profileButton("+ Add variable", "", () => {
          state.draft.envVars.push({ key: "", value: "", shown: true });
          renderProfile(windowId, true);
        });
        addRow.classList.add("profile-env-add-row");
        variables.appendChild(addRow);

        editor.append(
          metadata,
          variables,
          renderNotPassedGroup(windowId, state, groups.notPassed),
          renderComputerGroup(windowId, state, groups.computer),
          createNode("p", "profile-group-help", "Changes apply to the next session that starts."),
        );
        updateProfileStatus(windowId);
      }

      // A renamed set is still the same set, so its draft goes on under the new
      // name (Issue #9005). A reply that merged a later switch is not a rename.
      function profileRenameIsAcknowledged(state, previousProfile, snapshot) {
        return Boolean(state.draft) &&
          state.selectedProfile !== previousProfile &&
          state.draft.currentName === previousProfile &&
          state.sentNames.includes(state.selectedProfile) &&
          !snapshot.profiles.some((profile) => profile.name === previousProfile);
      }

      // The typed name stays when the set was refused, with the reason above.
      function clearCreatedSetName(windowId, selected) {
        const input = windowMap.get(windowId)?.querySelector(".profile-new-set input");
        if (!input || !selected || input.value.trim() !== selected) return;
        input.value = "";
        input.dispatchEvent(new window.Event("input"));
      }

      function subscribeProfileWindow(windowId) {
        profileSubscriptions.get(windowId)?.();
        // Mount renders current data below; do not replay a previous save ACK.
        let previousReply = profileData(windowId).reply;
        const unsubscribeView = profileModel.subscribe(
          (current) => current[windowId]?.reply,
          (reply) => {
            if (!reply || reply === previousReply) return;
            previousReply = reply;
            const state = ensureProfileState(windowId);
            const previousProfile = state.selectedProfile;
            if (reply.kind === "snapshot") {
              const { snapshot } = profileData(windowId);
              if (state.sentSignature === profileDraftSignature(profileDraftFromEntry(
                snapshot?.profiles?.find((profile) => profile.name === state.selectedProfile)))) {
                state.sentSignature = null;
              }
              state.selectedProfile = snapshot?.selected_profile || null;
              clearCreatedSetName(windowId, state.selectedProfile);
              const renamed = profileRenameIsAcknowledged(state, previousProfile, snapshot);
              if (state.selectedProfile !== previousProfile) {
                state.renamePending = false;
                state.sentNames = [];
                state.leaving = state.leaving && renamed;
              }
              if (renamed) {
                state.draft.currentName = state.selectedProfile;
                state.sentSignature = null;
                if (state.draft.name.trim() === state.selectedProfile) {
                  state.draft.name = state.selectedProfile;
                }
                // Only the list shows the new name; the fields stay as they are.
                renderProfileList(windowId);
                state.renderedContext = profileRenderContext(state);
                updateProfileActions(windowId);
                // A save sent since the rename used the old name and was refused.
                if (!state.leaving) flushProfileSave(windowId);
                return;
              }
              const selectedProfileUnchanged =
                !previousProfile || previousProfile === state.selectedProfile;
              const hasNewerDraft =
                selectedProfileUnchanged && state.draft && profileDraftIsDirty(state);
              if (selectedProfileUnchanged &&
                  (hasNewerDraft || profileEditingIsCurrent(windowId, state))) {
                return;
              }
              // Here the draft of the same set matches the reply, except for added
              // rows that have no key yet and are not part of any save (#8998).
              renderProfile(windowId, selectedProfileUnchanged);
              return;
            }
            state.leaving = false;
            if (!profileEditingIsCurrent(windowId, state)) {
              renderProfile(windowId, true);
            }
          },
        );
        const unsubscribeStatus = profileModel.subscribe(
          (current) => current[windowId],
          () => updateProfileStatus(windowId),
        );
        profileSubscriptions.set(windowId, () => {
          unsubscribeView();
          unsubscribeStatus();
        });
      }

      function disposeProfileWindow(windowId) {
        const state = profileStateMap.get(windowId);
        if (!state && !profileSubscriptions.has(windowId) && !profileModel.read()[windowId]) return;
        if (state) clearProfileSaveTimer(state);
        profileSubscriptions.get(windowId)?.();
        profileSubscriptions.delete(windowId);
        profileStateMap.delete(windowId);
        profileModel.update((current) => {
          const next = { ...current };
          delete next[windowId];
          return next;
        });
      }

      // Mount owns the subscriptions; receivers never register renderers.
      function mountProfileWindow(windowData, body) {
          body.innerHTML = `
            <div class="profile-root">
              <div class="profile-head">
                <div class="knowledge-heading" role="heading" aria-level="3">Environment variables</div>
                <div class="profile-status" role="status"></div>
                <button class="icon-button" data-action="refresh-profile" aria-label="Refresh environment variable sets">↻</button>
              </div>
              <div class="profile-card profile-list-pane">
                <p class="profile-group-help">Group variables under a name and pass them to agents. Each project can use its own set.</p>
                <div class="profile-list"></div>
                <form class="profile-inline-form profile-new-set">
                  <input type="text" autocomplete="off" placeholder="New set name" aria-label="Name of the new environment variable set">
                  <button class="wizard-button is-compact" type="submit" data-action="new-profile" aria-label="New environment variable set" disabled>Add set</button>
                </form>
              </div>
              <div class="profile-card profile-editor-pane"></div>
            </div>
          `;
          body.addEventListener("mousedown", () => {
            focusWindowLocally(windowData.id);
            sendWindowFocus(windowData.id);
          });
          body
            .querySelector("[data-action='refresh-profile']")
            .addEventListener("click", (event) => {
              event.stopPropagation();
              const state = ensureProfileState(windowData.id);
              if (state.renamePending) updateProfileData(windowData.id, { loading: false });
              state.renamePending = false;
              updateProfileData(windowData.id, { error: "" });
              requestProfile(windowData.id);
              renderProfile(windowData.id, true);
            });
          const newSet = body.querySelector(".profile-new-set");
          const newSetName = newSet.querySelector("input");
          const addSet = newSet.querySelector("button");
          newSetName.addEventListener("input", () => { addSet.disabled = !newSetName.value.trim(); });
          newSet.addEventListener("submit", (event) => {
            event.preventDefault();
            createProfile(windowData.id, newSetName.value);
          });
          ensureProfileState(windowData.id);
          subscribeProfileWindow(windowData.id);
          const data = profileData(windowData.id);
          if (!data.snapshot && !data.loading && !data.error) {
            requestProfile(windowData.id);
          }
          renderProfile(windowData.id);
          return;
      }

      // Receivers publish data only. Mounted view/status subscriptions share it.
      function applyProfileReceiveEvent(event) {
        if (!windowMap.has(event.id)) return;
        switch (event.kind) {
          case "profile_snapshot": {
            updateProfileData(event.id, {
              snapshot: event.snapshot || null,
              loading: false,
              saving: Boolean(profileStateMap.get(event.id)?.saveTimer),
              error: "",
              reply: { kind: "snapshot" },
            });
            break;
          }
          case "profile_error": {
            updateProfileData(event.id, {
              loading: false,
              saving: Boolean(profileStateMap.get(event.id)?.saveTimer),
              error: event.message,
              reply: { kind: "error" },
            });
            break;
          }
          default:
            break;
        }
      }

      return {
        profileStateMap,
        ensureProfileState,
        requestProfile,
        resyncProfile,
        renderProfile,
        createProfile,
        setActiveProfile,
        flushProfileSave,
        deleteProfile,
        updateProfileStatus,
        profileHasEditableFocus,
        syncProfileDraftFromSelection,
        clearProfileSaveTimer,
        mountProfileWindow,
        applyProfileReceiveEvent,
        disposeProfileWindow,
      };
}
