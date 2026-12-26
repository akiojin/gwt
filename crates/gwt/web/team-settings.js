// Settings a person changes about working with others and with their own
// computers: Project settings > Team (SPEC team-work-on-github) and
// Settings > System > My computers (SPEC request-task-sharing).
//
// Nothing polls. gwt is asked when the section opens and on a press.

import { createIslandContainer, mountIsland, removeIslandContainer } from "./react/islands.js";
import { createUiStateStore } from "./ui-state-store.js";

const NOT_CONNECTED = "Not connected to gwt. Try again once the connection is back.";

/** `replies` holds gwt's latest answer; the socket only writes it there. */
export function createSection({ send, replies, kind, island: name, actions: actionsOf = () => ({}), keep = view => view }) {
  const model = createUiStateStore({ view: null, error: "", pending: "" });
  let request = 0;

  function ask(action, more = {}) {
    request += 1;
    model.update(state => ({ ...state, pending: action, error: "" }));
    if (send({ kind, request_id: request, action, ...more }) === "unavailable") {
      model.update(state => ({ ...state, pending: "", error: NOT_CONNECTED }));
    }
  }

  replies.subscribe(reply => reply, reply => {
    // A later press already asked for something newer.
    if (reply?.request_id !== request) return;
    const { kind: _kind, request_id: _id, error = "", ...view } = reply;
    model.update(state => ({ pending: "", error, view: keep(view, state.view) }));
  });

  const actions = Object.freeze({ refresh: () => ask("status"), ...actionsOf(ask) });

  return Object.freeze({
    refresh: actions.refresh,
    /** Show it in `container` and read the state once. The returned function takes it away. */
    mount(container, props = {}) {
      model.update(() => ({ view: null, error: "", pending: "" }));
      const host = createIslandContainer(container);
      const island = mountIsland(name, host, { store: model, actions, ...props });
      actions.refresh();
      return () => {
        request += 1;
        island.unmount();
        removeIslandContainer(host);
      };
    },
  });
}

// The mark beside the project's name (team-work-on-github FR-035): that work of
// this project is shared through GitHub, or null when nothing is. A claim alone
// is part of starting a task and gets no mark.
export function sharingMark({ repository, visibility, board_shared: board, share_progress: progress, questions_stopped: here, all_questions_stopped: everywhere }) {
  const shared = [board && "the Board and questions between PMs", progress && "how far running work is"].filter(Boolean);
  if (!repository || !shared.length) return null;
  const paused = Boolean(board && (here || everywhere));
  return {
    label: paused ? "Questions stopped" : "Shared through GitHub", paused,
    title: [`${repository} shares ${shared.join(", and ")}.`, visibility === "PUBLIC" && "Everybody can read it.",
      paused && `Questions between PMs are stopped${everywhere ? " in every project" : ""}.`, "Open the Team settings"].filter(Boolean).join(" "),
  };
}

// `inProject` says whether the connection belongs to a project.
export const createTeamSettings = ({ send, replies, inProject = () => true, openTask = () => {} }) => {
  const section = createSection({
    send, replies, kind: "team", island: "team-settings",
    // A switch is answered without asking GitHub again.
    keep: (view, before) => ({ ...view, team: view.team ?? before?.team ?? null }),
    actions: ask => ({
      shareProgress: enabled => ask("share_progress", { enabled }),
      stopQuestions: stopped => ask("stop_questions", { stopped }),
      stopAllQuestions: stopped => ask("stop_all_questions", { stopped }),
      handOver: (issue, to, branch) => ask("change", { issue, change: { kind: "hand_over", to, ...(branch ? { branch } : {}) } }),
      withdraw: issue => ask("change", { issue, change: { kind: "withdraw" } }),
      decline: issue => ask("change", { issue, change: { kind: "decline" } }),
      openTask,
    }),
  });
  return Object.freeze({
    ...section,
    // Asked once per connection. Id 0 is no answer to the settings themselves.
    askSharing: () => { if (inProject()) send({ kind: "team", request_id: 0, action: "sharing" }); },
  });
};

export const createOwnComputers = ({ send, replies }) => createSection({
  send, replies, kind: "own_machines", island: "own-computers",
  actions: ask => ({
    sync: () => ask("sync"),
    connect: address => ask("connect", { address }),
    turnOff: () => ask("turn_off"),
  }),
});
