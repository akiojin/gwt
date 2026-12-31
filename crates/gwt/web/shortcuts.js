import { createHotkeyManager, usesCommandKey } from "./hotkey.js";
import { mountIsland, typesByTouch } from "./react/islands.js";
import { createUiStateStore } from "./ui-state-store.js";
import { say } from "./say.js";

// The keys every page shares (operator-design-system FR-074 to FR-077), in one
// table: what is pressed, what the list says, and the command it runs. A row
// without a command is handled where it belongs and is only listed here.
const GROUPS = [
  { title: say`Screens`, rows: [
    { key: "1", label: say`Home`, command: "open-home" },
    { key: "2", label: say`Needs you`, command: "open-needs" },
    { key: "3", label: say`Tasks`, command: "open-tasks" },
    { key: "4", label: say`Terminals side by side`, command: "open-terminals" },
    { key: "K", label: say`Search`, command: "open-search" },
    { key: ",", label: say`Settings`, command: "open-settings" },
    { key: "L", label: say`Logs`, command: "open-logs" },
  ] },
  { title: say`Actions`, rows: [
    { key: "B", label: say`Hide or show the navigation`, command: "toggle-navigation" },
    { key: "G", label: say`Open Home and talk to the PM`, command: "talk-to-pm" },
    // project-tab-management FR-025: it stays out of text fields.
    { key: "O", label: say`Open a project`, command: "open-project", hub: true },
    { key: "⇧ →", label: say`Next running agent`, project: true },
    { key: "⇧ ←", label: say`Previous running agent`, project: true },
    { key: "/", label: say`This list` },
  ] },
];
// In a message or an answer. The text boxes handle these themselves; where a
// person types by touch, Enter starts a new line.
const WRITING = touch => ({ title: say`Writing a message`, rows: touch
  ? [{ keys: ["Enter"], label: say`New line` }, { key: "Enter", label: say`Send` }]
  : [{ keys: ["Enter"], label: say`Send` }, { keys: ["Shift", "Enter"], label: say`New line` }] });

// The rows of one kind of page, with the keys as this computer names them.
function shortcutGroups({ hub, commandKey, touch }) {
  const keys = key => (commandKey ? ["⌘", ...key.split(" ")] : ["Ctrl", ...key.replace("⇧", "Shift").split(" ")]);
  return [...GROUPS, WRITING(touch)].map(({ title, rows }) => ({ title,
    rows: rows.filter(row => !(hub && row.project)).map(({ key, keys: plain, label }) => ({ label, keys: plain ?? keys(key) })) }));
}

// A dialog keeps the page behind it as it is.
function dialogIsOpen(document) {
  return [...document.querySelectorAll('[aria-modal="true"]')]
    .some(dialog => !dialog.closest('[aria-hidden="true"], [hidden]') && (dialog.checkVisibility?.() ?? true));
}

// `run` receives the command. Returns the switch of the list itself.
export function installShortcuts({ document, container, run, signal, hub = false, commandKey = usesCommandKey(), hotkey = createHotkeyManager({ commandKey }) }) {
  const store = createUiStateStore({ open: false });
  const close = () => store.update(() => ({ open: false }));
  const toggle = () => {
    if (!store.read().open && dialogIsOpen(document)) return false;
    store.update(({ open }) => ({ open: !open }));
    return true;
  };
  if (container) mountIsland("hotkey-reference", container, { store, groups: shortcutGroups({ hub, commandKey, touch: typesByTouch(document) }), onClose: close });
  for (const { rows } of GROUPS) {
    for (const { key, command, hub: onlyHub } of rows) {
      if (!command || (onlyHub && !hub)) continue;
      hotkey.register(`cmd+${key}`, event => {
        if (event.repeat) return true;
        // From the list, a key goes where the list says.
        if (store.read().open) close();
        else if (dialogIsOpen(document)) return false;
        run(command);
        return true;
      }, { whileTyping: command !== "open-project" });
    }
  }
  // "/" itself, "?", and a layout that needs Shift for "/".
  for (const combo of ["cmd+/", "cmd+shift+?", "cmd+shift+/"]) {
    hotkey.register(combo, event => (event.repeat ? true : toggle()), { whileTyping: true });
  }
  const detach = hotkey.attach(document);
  signal?.addEventListener("abort", detach);
  return toggle;
}
