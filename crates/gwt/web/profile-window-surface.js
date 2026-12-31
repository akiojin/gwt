// Environment variable sets (SPEC profile-window): one immutable model that
// every open window shares, and the React view that draws it. A draft, the
// saves on their way and what a person asked to see live beside the snapshot;
// only the autosave timers and where the keyboard is stay out of it.
//
// deps:
// - send(message): forward a frontend event over the WebSocket bridge.
// - focusWindowLocally(windowId) / sendWindowFocus(windowId): focus paths.
import { createUiStateStore } from "/ui-state-store.js";
import { createIslandContainer, mountIsland, removeIslandContainer } from "/react/islands.js";
import { say, said } from "./say.js";

const PROFILE_ENV_KEY_TAKEN =
  say`Another variable in this set already has this name. Choose a different name.`;

const NO_ROWS = Object.freeze({ variables: [], notPassed: [], computer: [] });
const EMPTY = Object.freeze({
  snapshot: null,
  loading: false,
  saving: false,
  error: "",
  selectedProfile: null,
  draft: null,
  // How the draft was grouped when it was last laid out. Typing keeps a row in
  // its place, so a name on its way to its final text moves nothing.
  rows: NO_ROWS,
  renamePending: false,
  // Names sent in saves whose reply has not switched the set yet.
  sentNames: [],
  sentSignature: null,
  // Another set was asked for. `leave` is the request, held until this one's
  // last save is taken; a refused save stays here with its reason instead.
  leaving: false,
  leave: null,
  // The computer's own variables: the group is open, and the rows whose value
  // the person asked to see.
  computerOpen: false,
  shownComputerValues: [],
  // Names typed but not added yet.
  notPassedName: "",
  newSetName: "",
});

const normalizeKey = key => String(key || "").trim();

function draftPayload(draft) {
  if (!draft) return { envVars: [], disabledEnv: [] };
  const envByKey = new Map();
  for (const entry of draft.envVars) {
    const key = normalizeKey(entry.key);
    // A value nobody typed yet must not replace the computer's own.
    if (key && !entry.untouched) envByKey.set(key, { key, value: entry.value });
  }
  const disabled = new Set(draft.disabledEnv.map(normalizeKey).filter(Boolean));
  for (const key of disabled) envByKey.delete(key);
  return {
    envVars: [...envByKey.values()].sort((left, right) => left.key.localeCompare(right.key)),
    disabledEnv: [...disabled].sort((left, right) => left.localeCompare(right)),
  };
}

function draftSignature(draft) {
  if (!draft) return "";
  const { envVars, disabledEnv } = draftPayload(draft);
  return JSON.stringify([draft.currentName, draft.name, draft.description, envVars, disabledEnv]);
}

function keyIsTaken(draft, current, next) {
  const key = normalizeKey(next);
  return key !== "" && key !== normalizeKey(current) &&
    [...draft.envVars.map(entry => entry.key), ...draft.disabledEnv].some(entry => normalizeKey(entry) === key);
}

const profileNamed = (snapshot, name) =>
  snapshot?.profiles?.find(profile => profile.name === name) || null;

// A variable row names its draft entry, so an edit reaches the draft whatever
// its key is by then.
function groupRows(snapshot, draft) {
  const disabled = draftPayload(draft).disabledEnv;
  const computer = new Map((snapshot?.os_env || [])
    .map(entry => [normalizeKey(entry.key), entry.value ?? ""])
    .filter(([key]) => key));
  const kind = key => (computer.has(key) ? "os" : "added");
  const byKey = (left, right) => left.key.localeCompare(right.key);
  const named = new Map();
  const pending = [];
  for (const { id, key: typed } of draft.envVars) {
    const key = normalizeKey(typed);
    if (!key) pending.push({ kind: "pending", key, id });
    else if (!disabled.includes(key)) named.set(key, { kind: kind(key), key, id });
  }
  return {
    variables: [...[...named.values()].sort(byKey), ...pending],
    notPassed: disabled.map(key => ({ kind: kind(key), key })),
    computer: [...computer].filter(([key]) => !named.has(key) && !disabled.includes(key))
      .map(([key, value]) => ({ key, value })).sort(byKey),
  };
}

export function createProfileWindowSurface({ send, confirm, focusWindowLocally, sendWindowFocus }) {
  const profileModel = createUiStateStore({});
  const replyModel = createUiStateStore(null);
  const islands = new Map();
  const saveTimers = new Map();
  // Windows whose keyboard focus is in one of their fields.
  const editing = new Set();
  // Identifies drafts and their entries for as long as they are edited.
  let sequence = 0;

  const readProfileState = windowId => profileModel.read()[windowId] || null;

  function change(windowId, reduce) {
    profileModel.update(current => {
      const state = current[windowId];
      const next = state && reduce(state);
      return next === state ? current : { ...current, [windowId]: next };
    });
  }

  const merge = (windowId, changes) => change(windowId, state => ({ ...state, ...changes }));

  function ensureProfileState(windowId) {
    if (!readProfileState(windowId)) profileModel.update(current => ({ ...current, [windowId]: EMPTY }));
  }

  function nextId() {
    sequence += 1;
    return sequence;
  }

  const newEntry = entry => ({ id: nextId(), key: "", value: "", ...entry });

  const draftFromProfile = profile => profile && {
    id: nextId(),
    currentName: profile.name,
    name: profile.name,
    description: profile.description || "",
    envVars: (profile.env_vars || []).map(({ key, value }) => newEntry({ key: key || "", value: value || "" })),
    disabledEnv: (profile.disabled_env || []).map(key => key || ""),
  };

  // Lays the draft out again. While a field is being typed in, the rows keep
  // their places and only the variables nobody edits here follow the draft.
  function arrange(state, keepRows = false) {
    if (!state.draft) return { ...state, rows: NO_ROWS };
    const rows = groupRows(state.snapshot, state.draft);
    if (keepRows) return { ...state, rows: { ...rows, variables: state.rows.variables } };
    const envVars = state.draft.envVars.map(({ typedKey, keyTaken, ...entry }) => entry);
    return { ...state, draft: { ...state.draft, envVars }, rows };
  }

  function settle(state, preserveDraft, keepRows = false) {
    const { snapshot, draft } = state;
    const known = profileNamed(snapshot, state.selectedProfile);
    const selectedProfile = known ? state.selectedProfile
      : snapshot?.selected_profile || snapshot?.active_profile || snapshot?.profiles?.[0]?.name || null;
    if (known && preserveDraft && draft?.currentName === selectedProfile) return arrange(state, keepRows);
    return arrange({
      ...state,
      selectedProfile,
      draft: draftFromProfile(profileNamed(snapshot, selectedProfile)),
      sentSignature: null,
      shownComputerValues: [],
      notPassedName: "",
    });
  }

  const draftIsDirty = state => draftSignature(state.draft) !==
    draftSignature(draftFromProfile(profileNamed(state.snapshot, state.selectedProfile)));

  // Undoing an edit whose save has no reply yet matches the old snapshot, but
  // the store may already hold that edit.
  const saveIsNeeded = state => draftIsDirty(state) ||
    Boolean(state.sentSignature && state.sentSignature !== draftSignature(state.draft));

  function requestProfile(windowId) {
    ensureProfileState(windowId);
    if (readProfileState(windowId).loading) return;
    merge(windowId, { loading: true, error: "" });
    send({ kind: "load_profile", id: windowId });
  }

  function resyncProfile(windowIds) {
    for (const windowId of windowIds) {
      const state = readProfileState(windowId);
      // A read cannot acknowledge an uncertain rename or rebase its draft.
      // Keep the draft/error until a reply or an explicit refresh resolves it.
      if (!state || state.renamePending) continue;
      merge(windowId, { loading: false, leaving: false, leave: null });
      requestProfile(windowId);
    }
  }

  function refreshProfile(windowId) {
    change(windowId, state => ({
      ...state, loading: state.loading && !state.renamePending, renamePending: false, error: "",
      leaving: false, leave: null,
    }));
    requestProfile(windowId);
    change(windowId, state => settle(state, true));
  }

  function clearSaveTimer(windowId) {
    clearTimeout(saveTimers.get(windowId));
    saveTimers.delete(windowId);
  }

  function flushProfileSave(windowId) {
    clearSaveTimer(windowId);
    const state = readProfileState(windowId);
    if (!state) return;
    const { draft } = state;
    if (!draft || !saveIsNeeded(state)) {
      if (state.saving) merge(windowId, { saving: false });
      return;
    }
    const renames = draft.name !== draft.currentName;
    merge(windowId, {
      loading: true,
      saving: true,
      error: "",
      sentSignature: draftSignature(draft),
      renamePending: state.renamePending || renames,
      sentNames: renames ? [...state.sentNames, draft.name.trim()] : state.sentNames,
    });
    const payload = draftPayload(draft);
    send({
      kind: "save_profile",
      id: windowId,
      current_name: draft.currentName,
      name: draft.name,
      description: draft.description,
      env_vars: payload.envVars,
      disabled_env: payload.disabledEnv,
    });
  }

  function scheduleSave(windowId) {
    clearSaveTimer(windowId);
    merge(windowId, { saving: true });
    saveTimers.set(windowId, setTimeout(() => flushProfileSave(windowId), 250));
  }

  // Asks for another set, once what was typed in this one is saved. A rename
  // on its way is waited for: a save under the old name would be refused.
  function leaveFor(windowId, message) {
    const state = readProfileState(windowId);
    if (!saveIsNeeded(state)) {
      leaveNow(windowId, message);
      return;
    }
    if (!state.renamePending) flushProfileSave(windowId);
    merge(windowId, { leaving: true, leave: message, error: "" });
  }

  function leaveNow(windowId, message) {
    clearSaveTimer(windowId);
    merge(windowId, { leaving: true, leave: null, loading: true, saving: false, error: "" });
    send(message);
  }

  const notOpened = (reason, { profile_name: chosen, name = chosen }) =>
    `${/[.。]$/.test(reason) ? reason : say`${reason}.`} ${say`"${name}" was not opened, so your change is still here.`}`;

  async function deleteProfile(windowId, name) {
    const set = readProfileState(windowId).snapshot?.profiles?.find(profile => profile.name === name);
    const known = set?.assigned_projects || [], others = (set?.assigned_project_count || 0) - known.length;
    const users = others > 0 ? say`${known.join(", ")} and ${others} more` : known.join(", ");
    const question = known.length ? say`Delete "${name}"?\nProjects that use it (${users}) will have no set assigned. Its values are gone too.`
      : say`Delete "${name}"?\nProjects that use it will have no set assigned. Its values are gone too.`;
    if (!await confirm(question, { title: say`Delete this set`, action: say`Delete` })) {
      return;
    }
    if (name === readProfileState(windowId).selectedProfile) clearSaveTimer(windowId);
    merge(windowId, { loading: true, saving: saveTimers.has(windowId), error: "" });
    send({ kind: "delete_profile", id: windowId, profile_name: name });
  }

  const editDraft = (windowId, changes) =>
    change(windowId, state => ({ ...state, draft: { ...state.draft, ...changes(state.draft) } }));

  const editEntry = (windowId, id, changes) => editDraft(windowId, draft => ({
    envVars: draft.envVars.map(entry => (entry.id === id ? { ...entry, ...changes(entry) } : entry)),
  }));

  // A change that moves rows between the groups or takes one away.
  function regroup(windowId, changes) {
    change(windowId, state => arrange({ ...state, draft: { ...state.draft, ...changes(state.draft) } }));
  }

  function reportTakenKey(windowId, taken) {
    change(windowId, state => (taken || state.error === PROFILE_ENV_KEY_TAKEN
      ? { ...state, error: taken ? PROFILE_ENV_KEY_TAKEN : "" } : state));
  }

  const createActions = windowId => ({
    focusWindow() {
      focusWindowLocally(windowId);
      sendWindowFocus(windowId);
    },
    setEditing(active) {
      if (active) editing.add(windowId);
      else editing.delete(windowId);
    },
    flush: () => flushProfileSave(windowId),
    refresh: () => refreshProfile(windowId),
    selectSet(name) {
      if (readProfileState(windowId).selectedProfile === name) {
        if (readProfileState(windowId).leave) merge(windowId, { leaving: false, leave: null });
        return;
      }
      leaveFor(windowId, { kind: "select_profile", id: windowId, profile_name: name });
    },
    typeNewSet: newSetName => merge(windowId, { newSetName }),
    createSet() {
      const name = readProfileState(windowId).newSetName.trim();
      if (name) leaveFor(windowId, { kind: "create_profile", id: windowId, name });
    },
    // It also opens that set.
    activateSet(name) {
      const message = { kind: "set_active_profile", id: windowId, profile_name: name };
      if (readProfileState(windowId).selectedProfile !== name) {
        leaveFor(windowId, message);
        return;
      }
      merge(windowId, { loading: true, error: "" });
      send(message);
    },
    deleteSet: name => deleteProfile(windowId, name),
    edit(changes) {
      editDraft(windowId, () => changes);
      scheduleSave(windowId);
    },
    addVariable: () => regroup(windowId, draft => ({ envVars: [...draft.envVars, newEntry({ shown: true })] })),
    // Two rows with one name would merge into one variable. While the name is
    // taken, this row keeps its last own name, and a new row none.
    typeKey({ id, kind }, text) {
      const { draft } = readProfileState(windowId);
      const keyTaken = keyIsTaken(draft, draft.envVars.find(entry => entry.id === id).key, text);
      reportTakenKey(windowId, keyTaken);
      editEntry(windowId, id, entry => ({
        typedKey: text, keyTaken, key: !keyTaken ? text : kind === "pending" ? "" : entry.key,
      }));
      if (!keyTaken) scheduleSave(windowId);
    },
    typeValue(id, value) {
      editEntry(windowId, id, () => ({ value, untouched: false }));
      scheduleSave(windowId);
    },
    toggleValue: id => editEntry(windowId, id, entry => ({ shown: !entry.shown })),
    removeVariable(id) {
      regroup(windowId, draft => ({ envVars: draft.envVars.filter(entry => entry.id !== id) }));
      scheduleSave(windowId);
    },
    // Nothing is saved until a value is typed; the new row's id is returned so
    // that the view can put the keyboard there.
    setComputerValue(key) {
      const entry = newEntry({ key, untouched: true, shown: true });
      regroup(windowId, draft => ({ envVars: [...draft.envVars, entry] }));
      return entry.id;
    },
    skipVariable(key) {
      regroup(windowId, draft => ({ disabledEnv: [...draft.disabledEnv, key] }));
      scheduleSave(windowId);
    },
    passVariable(key) {
      regroup(windowId, draft => ({ disabledEnv: draft.disabledEnv.filter(entry => normalizeKey(entry) !== key) }));
      scheduleSave(windowId);
    },
    typeNotPassed(notPassedName) {
      merge(windowId, { notPassedName });
      reportTakenKey(windowId, keyIsTaken(readProfileState(windowId).draft, "", notPassedName));
    },
    addNotPassed() {
      const key = normalizeKey(readProfileState(windowId).notPassedName);
      if (!key || keyIsTaken(readProfileState(windowId).draft, "", key)) return;
      merge(windowId, { notPassedName: "" });
      regroup(windowId, draft => ({ disabledEnv: [...draft.disabledEnv, key] }));
      scheduleSave(windowId);
    },
    openComputer: open => change(windowId, state =>
      (state.computerOpen === open ? state : { ...state, computerOpen: open })),
    toggleComputerValue: key => change(windowId, state => ({
      ...state,
      shownComputerValues: state.shownComputerValues.includes(key)
        ? state.shownComputerValues.filter(shown => shown !== key) : [...state.shownComputerValues, key],
    })),
  });

  // A renamed set is still the same set, so its draft goes on under the new
  // name (Issue #9005). A reply that merged a later switch is not a rename.
  const renameIsAcknowledged = (state, selected, snapshot) => Boolean(state.draft) &&
    selected !== state.selectedProfile &&
    state.draft.currentName === state.selectedProfile &&
    state.sentNames.includes(selected) &&
    !profileNamed(snapshot, state.selectedProfile);

  function receiveSnapshot(state, snapshot, { saving, keepRows }) {
    const selected = snapshot?.selected_profile || null;
    const renamed = renameIsAcknowledged(state, selected, snapshot);
    const saved = state.sentSignature ===
      draftSignature(draftFromProfile(profileNamed(snapshot, state.selectedProfile)));
    const next = {
      ...state,
      snapshot,
      selectedProfile: selected,
      loading: false,
      saving,
      error: "",
      sentSignature: saved ? null : state.sentSignature,
      // The typed name stays when the set was refused, with the reason above.
      newSetName: selected && state.newSetName.trim() === selected ? "" : state.newSetName,
    };
    if (selected !== state.selectedProfile) {
      Object.assign(next, { renamePending: false, sentNames: [],
        leaving: state.leaving && renamed, leave: renamed ? state.leave : null });
    }
    if (renamed) {
      const { draft } = state;
      const name = draft.name.trim() === selected ? selected : draft.name;
      return { renamed, next: arrange({ ...next, sentSignature: null, draft: { ...draft, currentName: selected, name } }, true) };
    }
    // The draft of the same set goes on, whatever the reply to an older save
    // holds, with added rows that have no key yet (Issue #8998).
    const unchanged = !state.selectedProfile || state.selectedProfile === selected;
    return { renamed, next: settle(next, unchanged, keepRows || draftIsDirty(next)) };
  }

  // A removed window has no state a late reply could reach.
  function settleReply(reply) {
    const state = reply && readProfileState(reply.id);
    if (!state) return;
    const saving = saveTimers.has(reply.id);
    const keepRows = editing.has(reply.id);
    if (reply.kind === "profile_error") {
      const next = { ...state, loading: false, saving, leaving: false, leave: null,
        error: state.leave ? notOpened(said(reply.message), state.leave) : said(reply.message) };
      change(reply.id, () => settle(next, true, keepRows));
      return;
    }
    const { next, renamed } = receiveSnapshot(state, reply.snapshot || null, { saving, keepRows });
    change(reply.id, () => next);
    // A save sent since the rename used the old name and was refused.
    if (renamed && (next.leave || !next.leaving)) flushProfileSave(reply.id);
    if (next.leave && !saveIsNeeded(next)) leaveNow(reply.id, next.leave);
  }
  replyModel.subscribe(reply => reply, settleReply);

  // Receivers publish data only; the subscription above settles it.
  function applyProfileReceiveEvent(event) {
    replyModel.update(() => ({ ...event }));
  }

  function unmountProfileWindow(windowId) {
    const mounted = islands.get(windowId);
    if (!mounted) return;
    islands.delete(windowId);
    editing.delete(windowId);
    mounted.island.unmount();
    removeIslandContainer(mounted.container);
  }

  function disposeProfileWindow(windowId) {
    clearSaveTimer(windowId);
    unmountProfileWindow(windowId);
    if (!readProfileState(windowId)) return;
    replyModel.update(() => null);
    profileModel.update(({ [windowId]: closed, ...others }) => others);
  }

  // Opening the page again starts from what is saved, with every value hidden.
  function mountProfileWindow(windowData, body) {
    const windowId = windowData.id;
    unmountProfileWindow(windowId);
    ensureProfileState(windowId);
    const { snapshot, loading, error } = readProfileState(windowId);
    if (!snapshot && !loading && !error) requestProfile(windowId);
    change(windowId, state => settle(state, false));
    const container = createIslandContainer(body);
    const island = mountIsland("profile-window", container, {
      store: profileModel, select: state => state[windowId], actions: createActions(windowId),
    });
    islands.set(windowId, { container, island });
  }

  return {
    readProfileState,
    requestProfile,
    resyncProfile,
    flushProfileSave,
    mountProfileWindow,
    applyProfileReceiveEvent,
    disposeProfileWindow,
  };
}
