// Project settings > Team (specs/core/team-work-on-github.md): what the people
// of this repository see of each other through GitHub.
//
// Nothing polls. GitHub is asked when the tab opens and on "Refresh".

import { createIslandContainer, mountIsland, removeIslandContainer } from "./react/islands.js";
import { createUiStateStore } from "./ui-state-store.js";

const NOT_CONNECTED = "Not connected to gwt. Try again once the connection is back.";

/** `replies` holds gwt's latest answer; the socket only writes it there. */
export function createTeamSettings({ send, replies }) {
  const model = createUiStateStore({ view: null, error: "", pending: false });
  let request = 0;

  function ask(action) {
    request += 1;
    model.update(state => ({ ...state, pending: true, error: "" }));
    if (send({ kind: "team", request_id: request, ...action }) === "unavailable") {
      model.update(state => ({ ...state, pending: false, error: NOT_CONNECTED }));
    }
  }

  replies.subscribe(reply => reply, reply => {
    // A later press already asked for something newer.
    if (reply?.request_id !== request) return;
    const { kind: _kind, request_id: _id, error = "", ...view } = reply;
    // A switch is answered without asking GitHub again.
    model.update(state => ({ pending: false, error, view: { ...view, team: view.team ?? state.view?.team ?? null } }));
  });

  const actions = Object.freeze({
    refresh: () => ask({ action: "status" }),
    shareProgress: enabled => ask({ action: "share_progress", enabled }),
    stopQuestions: stopped => ask({ action: "stop_questions", stopped }),
  });

  return Object.freeze({
    /** Show it in `container` and read the state once. The returned function takes it away. */
    mount(container) {
      model.update(() => ({ view: null, error: "", pending: false }));
      const host = createIslandContainer(container);
      const island = mountIsland("team-settings", host, { store: model, actions });
      actions.refresh();
      return () => {
        request += 1;
        island.unmount();
        removeIslandContainer(host);
      };
    },
  });
}
