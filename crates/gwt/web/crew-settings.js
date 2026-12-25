import { createUiStateStore } from "./ui-state-store.js";
import { prepareAvatarUpload } from "./agent-avatar.js";
import { agentRow, editorView, plainAgent } from "./agent-editor-model.js";
import { createDetachedIslandContainer, mountIsland } from "./react/islands.js";

// The Project Manager and the agents of this machine, on a machine that uses
// the overall Project Manager. Rendered by the React surface `CrewSettings`;
// this host owns the state and every string. Each save changes one member and
// is answered with everyone, so the page shows what was really saved.

const COPY = {
  title: "Agents",
  lead: "The number of agents is how many things are worked on at once. The Project Manager decides who does what.",
  pm: "Overall Project Manager",
  pmNote: "gwt picks the model. The Project Manager always runs on the strongest level.",
  agents: "Agents",
  count: n => (n === 1 ? "Works on one thing at a time" : `Work on up to ${n} things at a time`),
  add: "Add an agent",
  edit: "Edit",
  free: "Free",
  saving: "Saving…",
  loading: "Loading agents…",
  offline: "The connection to gwt was lost. It continues when the connection is back.",
  lost: "The connection was lost before the change was confirmed. Check the list below.",
  removeQuestion: name => `Remove ${name}?`,
  removeDetail: "Its name, icon and personality are deleted. What it did stays in each Issue.",
  removeConfirm: "Remove",
  cancel: "Cancel",
};

const EMPTY = Object.freeze({ connected: false, crew: null, editor: null, removing: null, saving: false, error: "" });

const rowOf = member => ({
  ...agentRow(member),
  now: member.issues?.length ? `Working on ${member.issues.map(number => `#${number}`).join(", ")}` : COPY.free,
});

function pageView(state) {
  const { crew, editor } = state;
  const editing = crew ? editorView(editor, crew, { pmNote: COPY.pmNote, speed: true }) : null;
  return {
    title: COPY.title, lead: COPY.lead, pm: COPY.pm, pmNote: COPY.pmNote, agents: COPY.agents, add: COPY.add, edit: COPY.edit,
    status: !state.connected ? COPY.offline : state.saving ? COPY.saving : crew ? "" : COPY.loading,
    error: state.error,
    busy: state.saving || !state.connected,
    pmRow: crew ? agentRow(crew.pm) : null,
    count: crew ? COPY.count(crew.agents.length) : "",
    rows: crew ? crew.agents.map(rowOf) : [],
    editor: editing && !state.removing ? { ...editing, canSave: editing.canSave && state.connected } : null,
    removing: state.removing ? {
      title: COPY.removeQuestion(state.removing.name), detail: COPY.removeDetail, confirm: COPY.removeConfirm, cancel: COPY.cancel,
    } : null,
  };
}

export function createCrewSettings({ document, send, events, createCanvas, toolActions }) {
  const state = createUiStateStore(EMPTY);
  const model = createUiStateStore(pageView(EMPTY));
  state.subscribe(current => current, current => model.update(() => pageView(current)));
  const set = patch => state.update(current => ({ ...current, ...(typeof patch === "function" ? patch(current) : patch) }));
  const memberAt = ({ crew }, index) => (index === "pm" ? crew.pm : crew.agents[index]);
  const save = change => {
    if (send({ kind: "change_crew", change }) !== "unavailable") set({ saving: true, error: "", editor: null, removing: null });
  };
  const draft = patch => set(({ editor }) => (editor ? { editor: { ...editor, draft: { ...editor.draft, ...patch }, avatarError: "" } } : {}));

  const actions = {
    edit: index => set(current => ({ error: "", editor: { index, draft: { ...memberAt(current, index) } } })),
    add: () => set({ error: "", editor: { index: null, draft: { name: "" } } }),
    change: draft,
    chooseImage: async file => {
      const { avatar, error } = await prepareAvatarUpload(file, { createCanvas });
      if (avatar) draft({ avatar });
      else set(({ editor }) => (editor ? { editor: { ...editor, avatarError: error } } : {}));
    },
    cancelEdit: () => set({ editor: null }),
    saveEdit: () => {
      if (!model.read().editor?.canSave) return;
      const { editor } = state.read();
      save({ kind: "save", member_id: editor.draft.member_id, agent: plainAgent(editor.draft) });
    },
    // The personality a person wrote cannot be brought back, so ask first.
    remove: () => {
      if (!model.read().editor?.canRemove) return;
      set(current => {
        const { member_id, name } = memberAt(current, current.editor.index);
        return { removing: { member_id, name } };
      });
    },
    cancelRemove: () => set({ removing: null }),
    confirmRemove: () => {
      const { removing } = state.read();
      if (removing) save({ kind: "remove", member_id: removing.member_id });
    },
  };

  const element = createDetachedIslandContainer(document);
  mountIsland("crew-settings", element, { store: model, actions, toolActions });

  events.subscribe(event => event, event => {
    if (event?.kind === "first_run_setup_error" && state.read().saving) set({ saving: false, error: event.message || "gwt could not save this." });
  });

  return {
    element,
    // Whether this machine has this page; an earlier one keeps its ledger.
    applyView(view) {
      const crew = view?.crew?.created ? view.crew : null;
      set({ crew, saving: false });
      return Boolean(crew);
    },
    reload: () => send({ kind: "get_first_run_setup", refresh: true }),
    connected: () => set({ connected: true }),
    connectionLost: () => set(({ saving }) => ({ connected: false, saving: false, ...(saving && { error: COPY.lost }) })),
  };
}
