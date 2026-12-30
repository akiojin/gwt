// Where the open project keeps what its agents write to each other, shown in
// Settings: on this computer, still in a place gwt no longer offers, or shared
// on GitHub Discussions, where others can read it.
import { mountIsland } from "./react/islands.js";
import { createUiStateStore } from "./ui-state-store.js";
import { say } from "./say.js";

const NOT_CONNECTED = say`Not connected to gwt. Try again once the connection is back.`;
const NOT_SHARED = { enabled: false, category: say`General`, unsent: 0, refused: 0, elsewhere: 0 };

// - send(message): forward a frontend event over the WebSocket bridge.
// - projectRoot(): the open project's folder, or "" when there is none.
// - onSharingChanged(): sharing was switched on or off.
export function createMessageStorage({ send, projectRoot, onSharingChanged = () => {} }) {
  const store = createUiStateStore({});
  // The project whose answer is still awaited.
  let awaited = null;

  let known = {};
  store.subscribe(state => state, state => {
    const changed = Object.keys(state).some(root => known[root] && known[root].sharing.enabled !== state[root].sharing.enabled);
    known = state;
    if (changed) onSharingChanged();
  });

  // The answer to every request of this page: `project_board_config`.
  function applyProjectMessagesConfig(event) {
    if (event.project_root === awaited) awaited = null;
    store.update(state => ({ ...state, [event.project_root]: {
      resolvedProvider: event.resolved_provider || "",
      message: event.message || "",
      discussion: event.discussion || null,
      sharing: event.sharing || NOT_SHARED,
      busy: "",
    } }));
  }

  const patchOf = root => more => store.update(state => (state[root] ? { ...state, [root]: { ...state[root], ...more } } : state));
  function read(root) {
    awaited = root;
    patchOf(root)({ busy: "" });
    send({ kind: "get_project_board_config", project_root: root });
  }

  function mount(host) {
    const root = projectRoot();
    if (!root) return null;
    const patch = patchOf(root);
    function ask(busy, message) {
      awaited = root;
      patch({ busy, message: "" });
      if (send(message) === "unavailable") patch({ busy: "", message: NOT_CONNECTED });
    }
    // What an earlier page was waiting for may never have been answered.
    read(root);
    return mountIsland("message-storage", host, {
      store,
      root,
      actions: Object.freeze({
        // The saved channel and tenant are left out, so they stay as they are.
        keepHere: () => ask("save", { kind: "update_project_board_config", project_root: root, provider: "local" }),
        share: enabled => ask("save", { kind: "update_board_discussions", enabled }),
        setCategory: category => ask("save", { kind: "update_board_discussions", category }),
        // Names what the person read, so that a project moved since is asked again.
        allowPublic: repository => ask("retry", { kind: "retry_board_sharing", project_root: root, allow_public: repository }),
        tryAgain: () => ask("retry", { kind: "retry_board_sharing", project_root: root }),
      }),
    });
  }

  return {
    receive: applyProjectMessagesConfig,
    mount,
    // What was on its way when the connection went is never answered.
    connected() { if (awaited) read(awaited); },
  };
}
