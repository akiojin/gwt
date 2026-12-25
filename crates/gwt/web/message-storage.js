// Where the open project keeps what its agents write to each other, shown in
// Settings: on this computer, still in a place gwt no longer offers, or copied
// to GitHub Discussions, where others can read it.
import { mountIsland } from "./react/islands.js";
import { createUiStateStore } from "./ui-state-store.js";

// - send(message): forward a frontend event over the WebSocket bridge.
// - projectRoot(): the open project's folder, or "" when there is none.
export function createMessageStorage({ send, projectRoot }) {
  const store = createUiStateStore({});

  // The answer to a request of this page: `project_board_config`.
  function applyProjectMessagesConfig(event) {
    store.update(state => ({ ...state, [event.project_root]: {
      resolvedProvider: event.resolved_provider || "",
      message: event.message || "",
      discussion: event.discussion || null,
    } }));
  }

  function mount(host) {
    const root = projectRoot();
    if (!root) return null;
    send({ kind: "get_project_board_config", project_root: root });
    return mountIsland("message-storage", host, {
      store,
      root,
      // The saved channel and tenant are left out, so they stay as they are.
      onKeepHere: () => send({ kind: "update_project_board_config", project_root: root, provider: "local" }),
    });
  }

  return { receive: applyProjectMessagesConfig, mount };
}
