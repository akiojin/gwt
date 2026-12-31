import { createUiStateStore } from "./ui-state-store.js";
import { createIslandContainer, mountIsland } from "./react/islands.js";
import { say, said } from "./say.js";

// What gwt puts into a project so that it can follow a tool there, and the
// scripts the person has gwt start (tools-and-accounts FR-030). gwt repairs its
// own part when it looks; only what it could not repair is shown, on the row
// of the tool in Tools.

const FOLLOWED = ["claude", "codex"];
const EMPTY = Object.freeze({ pending: 0, changing: false, problems: {}, left: {}, scripts: null, error: "", changeError: "", timing: "session_start", script: "" });

function problemsOf(report) {
  const problems = {};
  const add = (tool, reason) => {
    for (const id of tool ? [tool] : FOLLOWED) {
      problems[id] ??= say`gwt cannot follow this tool in this project. ${reason} Correct that, then open Tools again.`;
    }
  };
  for (const { provider, path, state, error } of report.configuration_audit?.configs || []) {
    if (state === "invalid_json") add(provider, say`${path} is not valid JSON: ${error}.`);
    else if (state === "unreadable") add(provider, say`${path} cannot be read: ${error}.`);
  }
  if (report.repair_error) add(report.repair_error.tool, say`${said(report.repair_error.message)}.`);
  return problems;
}

// What gwt found and neither repairs nor removes, by tool: hooks that look like
// its own in a form it does not write, and its own that the person turned off
// (hook-registration-ownership FR-014 and FR-019). No fault, so no row says it;
// the tool's own page does.
function leftAlone(report) {
  const left = {};
  const placesOf = tool => (left[tool] ??= { unverified: [], disabled: [] });
  for (const { provider, path, unverified_hooks: hooks } of report.configuration_audit?.configs || []) {
    for (const { event, group, handler } of hooks || []) placesOf(provider).unverified.push({ path, event, group: group + 1, hook: handler + 1 });
  }
  for (const key of report.codex_hook_audit?.trust?.disabled_gwt_hooks || []) placesOf("codex").disabled.push(codexPlace(key));
  return left;
}

// Codex names a hook by its place: <file>:<event>:<group>:<hook>.
function codexPlace(key) {
  const parts = key.split(":"), hook = Number(parts.pop()) + 1, group = Number(parts.pop()) + 1, event = parts.pop();
  return { path: parts.join(":"), event, group, hook };
}

export function createProjectHooks({ send, projectRoot, confirm }) {
  const store = createUiStateStore(EMPTY);
  const set = patch => store.update(state => ({ ...state, ...patch }));
  let request = 0;
  let asked = null;
  // The project was looked at on this page, so a new connection looks again.
  let looked = false;

  function ask(message, lost) {
    asked = projectRoot();
    set({ pending: ++request, changing: message.change?.action || false, error: "", changeError: "" });
    if (send({ ...message, request_id: request }) === "unavailable") set({ pending: 0, changing: false, ...lost });
  }
  function check() {
    if (!projectRoot()) return;
    looked = true;
    if (!store.read().pending) ask({ kind: "get_hook_doctor", repair: true }, {});
  }
  const NOT_SENT = say`The connection was lost, so this change may not have been made. Look at the list again before you repeat it.`;
  const actions = {
    type: patch => set(patch),
    register: () => {
      const { timing, script, pending } = store.read();
      if (script.trim() && !pending) ask({ kind: "update_user_hooks", change: { action: "register", timing, script: script.trim() } }, { changeError: NOT_SENT });
    },
    turn: (timing, script, on) => ask({ kind: "update_user_hooks", change: { action: "switch", timing, script, on } }, { changeError: NOT_SENT }),
    unregister: async (timing, script) => {
      if (await confirm(say`Stop starting "${script}"?\nNew sessions do not start it any more. The file stays.`, { title: say`Remove this script`, action: say`Remove` })) {
        ask({ kind: "update_user_hooks", change: { action: "remove", timing, script } }, { changeError: NOT_SENT });
      }
    },
  };

  function receive({ project_root: root, request_id: id, report, error }) {
    const state = store.read();
    if (root !== asked || !state.pending || id !== state.pending) return;
    if (!report) {
      set({ pending: 0, changing: false, [state.changing ? "changeError" : "error"]: error || say`gwt gave no answer.` });
      return;
    }
    const scripts = report.user_hooks || {};
    // The look that follows a lost connection leaves what became of the change.
    const changeError = state.changing ? scripts.change_error || "" : state.changeError;
    set({
      pending: 0, changing: false, changeError, scripts: scripts.hooks || [], error: scripts.error || "",
      ...(state.changing === "register" && !changeError ? { script: "" } : {}),
      // A change looks at the files but repairs nothing.
      problems: state.changing ? { ...state.problems, ...problemsOf(report) } : problemsOf(report),
      left: leftAlone(report),
    });
  }

  return {
    store, check, receive,
    mount: container => mountIsland("project-scripts", createIslandContainer(container), { store, actions }),
    // An answer that was on its way is lost; a change is never sent twice.
    connected() {
      const { changing } = store.read();
      set({ pending: 0, changing: false });
      if (looked) check();
      if (changing) set({ changeError: NOT_SENT });
    },
  };
}
