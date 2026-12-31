// Settings a person changes about working with others and with their own
// computers: Project settings > Team (SPEC team-work-on-github) and
// Settings > System > My computers (SPEC request-task-sharing).
//
// Nothing polls. gwt is asked when the section opens and on a press.

import { createDetachedIslandContainer, mountIsland, placeIslandContainer, removeIslandContainer } from "./react/islands.js";
import { createUiStateStore } from "./ui-state-store.js";
import { say } from "./say.js";

const NOT_CONNECTED = say`Not connected to gwt. Try again once the connection is back.`;
const CHANGE_LOST = say`The connection was lost, so this change may not have been made. Look before you repeat it.`;

/** `replies` holds gwt's latest answer; the socket only writes it there. With
 * `words`, a section keeps what a person writes in it while it is closed; it
 * names, from the props, which of its forms is meant. */
export function createSection({ send, replies, kind, island: name, actions: actionsOf = () => ({}), keep = view => view, words = null }) {
  const model = createUiStateStore({ view: null, error: "", pending: "" });
  const closed = new Map();
  let request = 0, shown = 0, lost = "", queued = false;

  function ask(action, more = {}, note = "") {
    request += 1;
    lost = note;
    model.update(state => ({ ...state, pending: action, error: note }));
    const went = send({ kind, request_id: request, action, ...more });
    queued = went === "queued";
    if (went === "unavailable") model.update(state => ({ ...state, pending: "", error: NOT_CONNECTED }));
  }

  replies.subscribe(reply => reply, reply => {
    // A later press already asked for something newer.
    if (reply?.request_id !== request) return;
    const { kind: _kind, request_id: _id, error = "", ...view } = reply;
    model.update(state => ({ pending: "", error: error || lost, view: keep(view, state.view) }));
  });

  const actions = Object.freeze({ refresh: () => ask("status"), ...actionsOf(ask) });

  return Object.freeze({
    refresh: actions.refresh,
    /** Show it in `container` and read the state once. The returned function takes it away. */
    mount(container, props = {}) {
      const form = words?.(props), before = closed.get(form);
      closed.delete(form);
      const { pending } = model.read(), changing = pending && pending !== "status";
      if (!changing) model.update(() => ({ view: null, error: "", pending: "" }));
      const host = before?.host ?? createDetachedIslandContainer(container.ownerDocument);
      placeIslandContainer(host, container);
      const now = { store: model, actions, ...props };
      const island = before?.island ?? mountIsland(name, host, now);
      if (before) island.update(now);
      shown += 1;
      // The answer to a change brings the state too.
      if (!changing) actions.refresh();
      return () => {
        shown -= 1;
        if (words && !closed.has(form)) closed.set(form, { host, island });
        else island.unmount();
        removeIslandContainer(host);
      };
    },
    /** What was on its way when the connection went is never answered. */
    connected() {
      // A request that waited for the connection goes out now.
      if (queued) { queued = false; return; }
      const { view, pending } = model.read();
      if (shown && (pending || !view)) ask("status", {}, pending && pending !== "status" ? CHANGE_LOST : "");
      else if (!shown) model.update(state => ({ ...state, pending: "" }));
    },
  });
}

// The mark beside the project's name (team-work-on-github FR-035): that work of
// this project is shared through GitHub, or null when nothing is. A claim alone
// is part of starting a task and gets no mark.
export function sharingMark({ repository, visibility, board_shared: board, share_progress: progress, questions_stopped: here, all_questions_stopped: everywhere }) {
  if (!repository || !(board || progress)) return null;
  const paused = Boolean(board && (here || everywhere));
  return {
    label: paused ? say`Questions stopped` : say`Shared through GitHub`, paused,
    title: [board && progress ? say`${repository} shares the Board and questions between PMs, and how far running work is.`
      : board ? say`${repository} shares the Board and questions between PMs.` : say`${repository} shares how far running work is.`,
    visibility === "PUBLIC" && say`Everybody can read it.`,
    paused && (everywhere ? say`Questions between PMs are stopped in every project.` : say`Questions between PMs are stopped.`), say`Open the Team settings`].filter(Boolean).join(" "),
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
      stopPerson: (account, stopped) => ask("stop_person", { account, stopped }),
      talkDirectly: (account, enabled) => ask("talk_directly", { account, enabled }),
      agreeToComputer: (account, computer) => ask("agree_to_computer", { account, computer }),
      takeBackComputer: computer => ask("take_back_computer", { computer }),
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
    connectMine: () => ask("connect_mine"),
    turnOff: () => ask("turn_off"),
  }),
});
