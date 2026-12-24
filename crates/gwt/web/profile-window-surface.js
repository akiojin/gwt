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
            // Another set was asked for, so nothing more is saved to this one.
            leaving: false,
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
          if (!key) {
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

      function removeProfileEnvOverride(draft, key) {
        const normalized = normalizeProfileEnvKey(key);
        draft.envVars = (draft.envVars || []).filter(
          (entry) => normalizeProfileEnvKey(entry.key) !== normalized,
        );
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

      function setProfileEnvOverride(draft, key, value) {
        const normalized = normalizeProfileEnvKey(key);
        if (!normalized) {
          return null;
        }
        removeProfileDisabledKey(draft, normalized);
        const existing = (draft.envVars || []).find(
          (entry) => normalizeProfileEnvKey(entry.key) === normalized,
        );
        if (existing) {
          existing.key = normalized;
          existing.value = value ?? "";
          return existing;
        }
        const entry = { key: normalized, value: value ?? "" };
        draft.envVars.push(entry);
        return entry;
      }

      function setProfileRowMode(draft, key, mode) {
        const normalized = normalizeProfileEnvKey(key);
        if (!normalized) {
          return;
        }
        if (mode === "use_os") {
          removeProfileEnvOverride(draft, normalized);
          removeProfileDisabledKey(draft, normalized);
          return;
        }
        if (mode === "disabled") {
          removeProfileEnvOverride(draft, normalized);
          if (
            !(draft.disabledEnv || []).some(
              (entry) => normalizeProfileEnvKey(entry) === normalized,
            )
          ) {
            draft.disabledEnv.push(normalized);
          }
          return;
        }
        const existing = (draft.envVars || []).find(
          (entry) => normalizeProfileEnvKey(entry.key) === normalized,
        );
        setProfileEnvOverride(draft, normalized, existing?.value ?? "");
      }

      function profileEnvironmentRows(snapshot, draft) {
        const payload = profileDraftPayload(draft);
        const osEntries = (snapshot.os_env || [])
          .map((entry) => ({
            key: normalizeProfileEnvKey(entry.key),
            value: entry.value ?? "",
          }))
          .filter((entry) => entry.key)
          .sort((left, right) => left.key.localeCompare(right.key));
        const overrides = new Map(payload.envVars.map((entry) => [entry.key, entry]));
        const disabled = new Set(payload.disabledEnv);
        const osKeys = new Set();
        const rows = [];

        for (const entry of osEntries) {
          osKeys.add(entry.key);
          const mode = disabled.has(entry.key)
            ? "disabled"
            : overrides.has(entry.key)
              ? "override"
              : "use_os";
          const profileValue = overrides.get(entry.key)?.value ?? "";
          rows.push({
            kind: "os",
            key: entry.key,
            osValue: entry.value,
            mode,
            profileValue,
            result:
              mode === "disabled"
                ? "Disabled"
                : mode === "override"
                  ? profileValue
                  : entry.value,
          });
        }

        const addedKeys = new Set();
        for (const entry of payload.envVars) {
          if (osKeys.has(entry.key)) {
            continue;
          }
          addedKeys.add(entry.key);
          rows.push({
            kind: "added",
            key: entry.key,
            osValue: "",
            mode: "override",
            profileValue: entry.value,
            result: entry.value,
          });
        }
        for (const key of payload.disabledEnv) {
          if (osKeys.has(key) || addedKeys.has(key)) {
            continue;
          }
          rows.push({
            kind: "added",
            key,
            osValue: "",
            mode: "disabled",
            profileValue: "",
            result: "Disabled",
          });
        }

        rows.sort((left, right) => {
          if (left.kind !== right.kind) {
            return left.kind === "os" ? -1 : 1;
          }
          return left.key.localeCompare(right.key);
        });

        (draft.envVars || []).forEach((entry, index) => {
          if (normalizeProfileEnvKey(entry.key)) {
            return;
          }
          rows.push({
            kind: "pending",
            key: entry.key || "",
            osValue: "",
            mode: "override",
            profileValue: entry.value ?? "",
            result: entry.value ?? "",
            draftIndex: index,
          });
        });

        return rows;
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
        const selected = selectedProfileEntry(ensureProfileState(windowId));
        const activate = element?.querySelector("[data-action='activate-profile']");
        const remove = element?.querySelector("[data-action='delete-profile']");
        if (activate) activate.disabled = !selected || selected.is_active;
        if (remove) remove.disabled = !selected || selected.is_default || selected.is_active;
      }

      function profileHasEditableFocus(windowId) {
        const element = windowMap.get(windowId);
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
        if (!profileDraftIsDirty(state)) {
          updateProfileData(windowId, { saving: false });
          return;
        }
        if (state.draft.name !== state.draft.currentName) {
          state.renamePending = true;
          state.sentNames.push(state.draft.name.trim());
        }
        updateProfileData(windowId, { loading: true, saving: true, error: "" });
        const payload = profileDraftPayload(state.draft);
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
        if (profileDraftIsDirty(state)) {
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

      function createProfile(windowId) {
        const state = ensureProfileState(windowId);
        if (profileDraftIsDirty(state)) {
          flushProfileSave(windowId);
        } else {
          clearProfileSaveTimer(state);
        }
        const name = window.prompt("Environment variable set name", "");
        if (!name) {
          return;
        }
        state.leaving = true;
        updateProfileData(windowId, { loading: true, error: "" });
        send({
          kind: "create_profile",
          id: windowId,
          name,
        });
      }

      function setActiveProfile(windowId) {
        const state = ensureProfileState(windowId);
        if (!state.selectedProfile) {
          return;
        }
        updateProfileData(windowId, { loading: true, error: "" });
        send({
          kind: "set_active_profile",
          id: windowId,
          profile_name: state.selectedProfile,
        });
      }

      function deleteProfile(windowId) {
        const state = ensureProfileState(windowId);
        if (!state.selectedProfile) {
          return;
        }
        if (!window.confirm(`Delete the "${state.selectedProfile}" environment variable set? Projects that use it will have no set assigned.`)) {
          return;
        }
        clearProfileSaveTimer(state);
        updateProfileData(windowId, { loading: true, saving: false, error: "" });
        send({
          kind: "delete_profile",
          id: windowId,
          profile_name: state.selectedProfile,
        });
      }

      function renderProfileList(windowId) {
        const list = windowMap.get(windowId)?.querySelector(".profile-list");
        if (!list) return;
        const state = ensureProfileState(windowId);
        const data = profileData(windowId);
        const profiles = data.snapshot?.profiles || [];
        list.innerHTML = "";
        if (!data.loading && profiles.length === 0) {
          const empty = createNode("div", "profile-empty workspace-empty-state");
          empty.appendChild(createNode("div", "mock-label", "No environment variable sets yet"));
          empty.appendChild(
            createNode(
              "div",
              "profile-empty-copy",
              "Create a set to define overrides and disable inherited variables.",
            ),
          );
          const button = createNode("button", "wizard-button primary", "New environment variable set");
          button.type = "button";
          button.addEventListener("click", () => createProfile(windowId));
          empty.appendChild(button);
          list.appendChild(empty);
        }

        for (const profile of profiles) {
          const row = createNode("button", "profile-row");
          row.type = "button";
          if (profile.name === state.selectedProfile) {
            row.classList.add("selected");
            row.setAttribute("aria-current", "true");
          } else {
            row.removeAttribute("aria-current");
          }
          row.addEventListener("click", () => selectProfile(windowId, profile.name));
          const header = createNode("div", "profile-row-header");
          header.appendChild(createNode("div", "profile-row-title", profile.name));
          const chips = createNode("div", "profile-row-chips");
          if (profile.is_active) {
            chips.appendChild(createNode("span", "profile-chip active", "Device default"));
          }
          if (profile.is_default) {
            chips.appendChild(createNode("span", "profile-chip", "Built-in"));
          }
          header.appendChild(chips);
          row.appendChild(header);
          row.appendChild(
            createNode(
              "div",
              "profile-row-copy",
              profile.description || "No description yet",
            ),
          );
          const meta = createNode(
            "div",
            "profile-row-meta",
            `${profile.env_vars.length} env override${profile.env_vars.length === 1 ? "" : "s"} · ${profile.disabled_env.length} disabled variable${profile.disabled_env.length === 1 ? "" : "s"}`,
          );
          row.appendChild(meta);
          const projectCount = profile.assigned_project_count || 0;
          row.appendChild(createNode("div", "profile-row-meta",
            `Assigned to ${projectCount} project${projectCount === 1 ? "" : "s"}`));
          list.appendChild(row);
        }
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
        }
        state.renderedContext = profileRenderContext(state);

        updateProfileStatus(windowId);
        renderProfileList(windowId);

        editor.innerHTML = "";
        const selected = selectedProfileEntry(state);
        if (!selected || !state.draft) {
          const empty = createNode("div", "profile-empty workspace-empty-state");
          empty.appendChild(createNode("div", "mock-label", "Select an environment variable set"));
          empty.appendChild(
            createNode(
              "div",
              "profile-empty-copy",
              "Select a set to edit its variables.",
            ),
          );
          editor.appendChild(empty);
          updateProfileStatus(windowId);
          return;
        }

        const actions = createNode("div", "profile-inline-actions");
        const activeButton = createNode("button", "wizard-button", "Use as device default");
        activeButton.type = "button";
        activeButton.dataset.action = "activate-profile";
        activeButton.disabled = selected.is_active || data.loading;
        activeButton.addEventListener("click", () => setActiveProfile(windowId));
        actions.appendChild(activeButton);

        const deleteButton = createNode("button", "wizard-button", "Delete");
        deleteButton.type = "button";
        deleteButton.dataset.action = "delete-profile";
        deleteButton.disabled = selected.is_default || selected.is_active || data.loading;
        if (selected.is_default) deleteButton.title = "The built-in set cannot be deleted.";
        else if (selected.is_active) deleteButton.title = "Choose another device default before deleting this set.";
        deleteButton.addEventListener("click", () => deleteProfile(windowId));
        actions.appendChild(deleteButton);
        editor.appendChild(actions);

        const metadata = createNode("div", "profile-section");
        metadata.appendChild(createNode("div", "mock-label", "Set details"));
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
        metadata.appendChild(nameField);

        const descriptionField = createNode("label", "profile-field");
        descriptionField.appendChild(createNode("span", "", "Description"));
        const descriptionInput = document.createElement("textarea");
        descriptionInput.className = "profile-textarea";
        descriptionInput.value = state.draft.description;
        descriptionInput.addEventListener("input", () => {
          state.draft.description = descriptionInput.value;
          scheduleProfileSave(windowId);
        });
        descriptionInput.addEventListener("blur", () => flushProfileSave(windowId));
        descriptionField.appendChild(descriptionInput);
        metadata.appendChild(descriptionField);
        editor.appendChild(metadata);

        const envSection = createNode("div", "profile-section profile-env-section");
        envSection.appendChild(createNode("div", "mock-label", "Variables"));
        const envGrid = createNode("div", "profile-env-grid");
        const headerRow = createNode("div", "profile-env-grid-row profile-env-grid-head");
        for (const label of ["Key", "OS", "Mode", "Set value", "Result"]) {
          headerRow.appendChild(createNode("div", "", label));
        }
        envGrid.appendChild(headerRow);

        const rows = profileEnvironmentRows(snapshot, state.draft);
        rows.forEach((envRow, index) => {
          const row = createNode(
            "div",
            `profile-env-grid-row profile-env-row is-${envRow.mode}`,
          );
          row.dataset.envKind = envRow.kind;
          row.dataset.envKey = normalizeProfileEnvKey(envRow.key);

          if (envRow.kind === "os") {
            const keyCell = createNode("div", "profile-env-key", envRow.key);
            keyCell.title = envRow.key;
            row.appendChild(keyCell);
          } else {
            const keyInput = document.createElement("input");
            keyInput.type = "text";
            keyInput.placeholder = "KEY";
            keyInput.value = envRow.key;
            keyInput.setAttribute("aria-label", `Environment variable key, row ${index + 1}`);
            keyInput.addEventListener("input", () => {
              const pending = envRow.kind === "pending"
                ? state.draft.envVars[envRow.draftIndex]
                : null;
              // Two rows with one name would merge into one variable, and the
              // next key typed here would rename the other row. While the name
              // is taken, this row keeps its last own name, and a new row none.
              const taken = profileEnvKeyIsTaken(
                state.draft,
                pending ? pending.key : envRow.key,
                keyInput.value,
              );
              keyInput.setAttribute("aria-invalid", String(taken));
              if (taken || profileData(windowId).error === PROFILE_ENV_KEY_TAKEN) {
                updateProfileData(windowId, { error: taken ? PROFILE_ENV_KEY_TAKEN : "" });
              }
              if (taken && pending) pending.key = envRow.key = "";
              if (taken) return;
              if (envRow.kind === "pending") {
                state.draft.envVars[envRow.draftIndex].key = keyInput.value;
                envRow.key = keyInput.value;
              } else if (envRow.mode === "disabled") {
                const previous = normalizeProfileEnvKey(envRow.key);
                const target = (state.draft.disabledEnv || []).findIndex(
                  (entry) => normalizeProfileEnvKey(entry) === previous,
                );
                if (target >= 0) {
                  state.draft.disabledEnv[target] = keyInput.value;
                  envRow.key = keyInput.value;
                }
              } else {
                const previous = normalizeProfileEnvKey(envRow.key);
                const target = (state.draft.envVars || []).find(
                  (entry) => normalizeProfileEnvKey(entry.key) === previous,
                );
                if (target) {
                  target.key = keyInput.value;
                  envRow.key = keyInput.value;
                }
              }
              row.dataset.envKey = normalizeProfileEnvKey(keyInput.value);
              scheduleProfileSave(windowId);
            });
            keyInput.addEventListener("blur", () => {
              flushProfileSave(windowId);
            });
            row.appendChild(keyInput);
          }

          const osCell = createNode("div", "profile-env-os-value", envRow.osValue || "-");
          osCell.title = envRow.osValue || "";
          row.appendChild(osCell);

          const modeSelect = document.createElement("select");
          modeSelect.setAttribute("aria-label", `Environment variable mode, row ${index + 1}`);
          const modeOptions =
            envRow.kind === "os"
              ? [
                  ["use_os", "Use OS"],
                  ["override", "Override"],
                  ["disabled", "Disabled"],
                ]
              : [
                  ["override", "Enabled"],
                  ["disabled", "Disabled"],
                ];
          for (const option of modeOptions) {
            const element = document.createElement("option");
            element.value = option[0];
            element.textContent = option[1];
            modeSelect.appendChild(element);
          }
          modeSelect.value = envRow.mode;
          modeSelect.addEventListener("change", () => {
            const rowKey =
              envRow.kind === "pending"
                ? state.draft.envVars[envRow.draftIndex]?.key
                : envRow.key;
            if (envRow.kind === "pending" && !normalizeProfileEnvKey(rowKey)) {
              if (modeSelect.value === "use_os") {
                state.draft.envVars.splice(envRow.draftIndex, 1);
              }
            } else {
              setProfileRowMode(state.draft, rowKey, modeSelect.value);
            }
            renderProfile(windowId, true);
            scheduleProfileSave(windowId);
          });
          row.appendChild(modeSelect);

          const valueInput = document.createElement("input");
          valueInput.type = "text";
          valueInput.placeholder = "Set value";
          valueInput.value = envRow.profileValue;
          valueInput.setAttribute("aria-label", `Set value, row ${index + 1}`);
          const resultCell = createNode("div", "profile-env-result", envRow.result);
          resultCell.title = envRow.result;
          valueInput.addEventListener("input", () => {
            if (envRow.kind === "pending") {
              state.draft.envVars[envRow.draftIndex].value = valueInput.value;
              resultCell.textContent = valueInput.value;
            } else {
              setProfileEnvOverride(state.draft, envRow.key, valueInput.value);
              modeSelect.value = "override";
              resultCell.textContent = valueInput.value;
            }
            scheduleProfileSave(windowId);
          });
          valueInput.addEventListener("blur", () => flushProfileSave(windowId));
          row.appendChild(valueInput);
          row.appendChild(resultCell);
          envGrid.appendChild(row);
        });

        const addRow = createNode("button", "profile-env-add-row", "+ Add variable");
        addRow.type = "button";
        addRow.addEventListener("click", () => {
          state.draft.envVars.push({ key: "", value: "" });
          renderProfile(windowId, true);
        });
        envGrid.appendChild(addRow);
        envSection.appendChild(envGrid);
        editor.appendChild(envSection);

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
              state.selectedProfile = snapshot?.selected_profile || null;
              const renamed = profileRenameIsAcknowledged(state, previousProfile, snapshot);
              if (state.selectedProfile !== previousProfile) {
                state.renamePending = false;
                state.sentNames = [];
                state.leaving = state.leaving && renamed;
              }
              if (renamed) {
                state.draft.currentName = state.selectedProfile;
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
              <div class="workspace-toolbar is-stacked">
                <div class="workspace-toolbar-main">
                  <div class="knowledge-heading" role="heading" aria-level="2">Environment variables</div>
                  <div class="profile-status"></div>
                </div>
                <div class="workspace-toolbar-actions">
                  <button class="wizard-button" type="button" data-action="new-profile">New environment variable set</button>
                  <button class="icon-button" data-action="refresh-profile" aria-label="Refresh environment variable sets">↻</button>
                </div>
              </div>
              <div class="profile-layout workspace-split">
                <div class="profile-list-pane">
                  <div class="profile-list"></div>
                </div>
                <div class="profile-editor-pane"></div>
              </div>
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
          body
            .querySelector("[data-action='new-profile']")
            .addEventListener("click", (event) => {
              event.stopPropagation();
              createProfile(windowData.id);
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
