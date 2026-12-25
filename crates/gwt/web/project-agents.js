import { createUiStateStore } from "./ui-state-store.js";
import { createProjectOperationId } from "./project-execution-policy-model.js";
import { prepareAvatarUpload } from "./agent-avatar.js";
import { agentRow, editorView, plainAgent } from "./agent-editor-model.js";
import { createIslandContainer, mountIsland } from "./react/islands.js";

// settings-and-profiles FR-035: the agents of one project. They are this
// computer's agents; a project may leave one out, give it another speed or
// personality, or add one of its own. The React surface `ProjectAgents` draws
// it; this host owns the rules and every string.
//
// The project's own changes come with the roster as `project_crew`:
//   { off: [member_id], changed: { [member_id]: { speed?, personality? } }, own: [member_id], unreadable? }
// A gwt that does not keep them sends none, and then nothing here changes an
// agent. Each change is one `change_project_crew` request, answered with the
// roster or with `agent_roster_error` under the same request id.

const COPY = {
  title: "Agents",
  lead: "This project uses this computer's agents. What you change here applies to this project only.",
  shared: "This project uses this computer's agents. gwt cannot keep a change for one project yet, so a change on the Agents page applies to every project.",
  unreadable: "gwt cannot read this project's own changes to the agents, so it uses this computer's agents. Nothing was deleted.",
  count: n => `${n} agent${n === 1 ? "" : "s"}`,
  loading: "Loading agents…",
  none: "No agents yet.",
  open: "Open Agents",
  edit: "Edit", off: "Leave out", on: "Use again", reset: "Same as this computer", resetAll: "Reset all", add: "Add an agent for this project",
  offTag: "Not used here", ownTag: "This project only",
  last: "At least one agent stays.",
  saving: "Saving…",
  offline: "Not connected to gwt. Try again once the connection is back.",
  lost: "The connection was lost before the change was confirmed. Check the list above.",
  shareNote: "The name and icon are the same in every project, so people can tell who did the work.",
};

const plain = member => ({
  name: member.name, avatar: member.avatar, speed: member.traits?.speed, personality: member.traits?.personality,
});

function projectAgentsView(roster, { editor = null, pending = null, error = "" } = {}) {
  const unreadable = Boolean(roster.project_crew?.unreadable);
  const crew = unreadable ? null : roster.project_crew || null;
  const members = (roster.members || []).filter(member => !member.is_pm && !member.pm_project_key && !member.traits?.dedicated_pm);
  const changed = crew?.changed || {};
  const agents = members.map(member => {
    const own = Boolean(crew?.own?.includes(member.member_id));
    const change = own ? null : changed[member.member_id] || null;
    return { id: member.member_id, own, change, off: Boolean(crew?.off?.includes(member.member_id)), agent: { ...plain(member), ...change } };
  });
  const used = agents.filter(agent => !agent.off);
  const editing = crew && editor
    ? editorView({ ...editor, index: editor.id === null ? null : agents.findIndex(agent => agent.id === editor.id) },
      { pm: { name: "" }, agents: agents.map(agent => agent.agent) }, { speed: true })
    : null;
  const shared = editing && editor.id !== null && !agents.find(agent => agent.id === editor.id)?.own;
  return {
    ...COPY, loaded: roster.revision !== null, canChange: Boolean(crew), busy: Boolean(pending),
    lead: crew ? COPY.lead : unreadable ? COPY.unreadable : COPY.shared,
    count: COPY.count(used.length),
    status: pending ? COPY.saving : "",
    error,
    canReset: Boolean(crew) && agents.some(agent => (agent.own ? !agent.off : agent.off || agent.change)),
    rows: agents.map(agent => ({
      ...agentRow(agent.agent), id: agent.id, off: agent.off,
      tag: agent.off ? COPY.offTag : agent.own || agent.change ? COPY.ownTag : "",
      canReset: Boolean(agent.change), last: !agent.off && used.length === 1,
    })),
    editor: editing ? {
      ...editing, showRemove: false, canRemove: false, lookNote: shared ? COPY.shareNote : "",
      ...(shared && { reason: "", canSave: editing.length <= editing.personalityMax }),
    } : null,
  };
}

export function createProjectAgents({ projectKey, rosterModel, send, createCanvas, onOpenAgents }) {
  const state = createUiStateStore({ editor: null, pending: null, error: "" });
  const model = createUiStateStore(projectAgentsView(rosterModel.read()));
  const set = patch => state.update(current => ({ ...current, ...(typeof patch === "function" ? patch(current) : patch) }));
  const draw = () => model.update(() => projectAgentsView(rosterModel.read(), state.read()));
  state.subscribe(current => current, draw);
  rosterModel.subscribe(roster => roster, draw);

  const change = body => {
    if (state.read().pending) return;
    const requestId = createProjectOperationId();
    const sent = send({ kind: "change_project_crew", project_key: projectKey, request_id: requestId, change: body });
    set(sent === "unavailable" ? { error: COPY.offline } : { pending: requestId, error: "", editor: null });
  };
  const draft = patch => set(({ editor }) => (editor ? { editor: { ...editor, draft: { ...editor.draft, ...patch }, avatarError: "" } } : {}));
  const agentOf = id => {
    const { project_crew: crew, members } = rosterModel.read();
    return { ...plain(members.find(member => member.member_id === id)), ...crew.changed?.[id] };
  };

  const actions = {
    open: onOpenAgents,
    leaveOut: id => change({ kind: "off", member_id: id }),
    useAgain: id => change({ kind: "on", member_id: id }),
    reset: id => change({ kind: "reset", member_id: id }),
    resetAll: () => change({ kind: "reset_all" }),
    edit: id => set({ error: "", editor: { id, draft: agentOf(id) } }),
    add: () => set({ error: "", editor: { id: null, draft: { name: "" } } }),
    change: draft,
    chooseImage: async file => {
      const { avatar, error } = await prepareAvatarUpload(file, { createCanvas });
      if (avatar) draft({ avatar });
      else set(({ editor }) => (editor ? { editor: { ...editor, avatarError: error } } : {}));
    },
    cancelEdit: () => set({ editor: null }),
    saveEdit: () => {
      const { editor: view } = model.read();
      if (!view?.canSave) return;
      const { editor } = state.read();
      const agent = plainAgent(editor.draft);
      // An empty value is the choice itself here, not "keep this computer's".
      change(view.lookNote
        ? { kind: "change", member_id: editor.id, speed: agent.speed || null, personality: agent.personality || null }
        : { kind: "save", member_id: editor.id, agent });
    },
  };

  return Object.freeze({
    mount: host => mountIsland("project-agents", createIslandContainer(host), { store: model, actions }),
    /** `agent_roster` or `agent_roster_error` (null before the first one): settles the change it names. */
    answered(reply) {
      const { request_id: requestId, message, roster } = reply || {};
      if (requestId && requestId === state.read().pending) set({ pending: null, error: message || roster?.error || "" });
    },
    connectionLost() {
      if (state.read().pending) set({ pending: null, error: COPY.lost });
    },
  });
}
