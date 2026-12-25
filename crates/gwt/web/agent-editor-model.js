import { AVATAR_COLORS, AVATAR_PRESETS, agentAvatar } from "./agent-avatar.js";

// What a person decides about the Project Manager or an agent, for the setup
// and for the page that changes them later: name, icon, speed, personality.
// `editor` is `{ index, draft }`: "pm", the place among the agents, or `null`
// for a new one.

const COPY = {
  editPm: "Edit the Project Manager",
  editAgent: "Edit the agent",
  addAgent: "Add an agent",
  name: "Name",
  icon: "Icon",
  letter: "Letter",
  color: "Letter, color",
  image: "Choose an image…",
  personality: "Personality",
  personalityHint: "Write anything, or leave it empty. The agent reads it each time it starts work.",
  personalityPlaceholder: "For example: Write the tests first. Keep explanations short.",
  remove: "Remove",
  last: "At least one agent stays.",
  cancel: "Cancel",
  save: "Save",
  add: "Add",
  needName: "Enter a name.",
  sameName: "This name is already used.",
  speed: "Speed",
  speeds: { "": "Standard", fast: "Fast", fastest: "Ultra Fast" },
  speedHint: "The Project Manager gives urgent work to a faster agent.",
  speedPaid: "Used where the tool offers it, and Standard elsewhere. It uses a plan up sooner, and Claude charges for Fast on top of the plan.",
  noPersonality: "No personality yet",
};
const NAME_MAX = 40;
const PERSONALITY_MAX = 4000;

export function agentRow(agent) {
  const text = (agent.personality || "").trim().replace(/\s+/g, " ");
  return {
    name: agent.name, avatar: agentAvatar(agent), speed: agent.speed && agent.speed !== "normal" ? COPY.speeds[agent.speed] || "" : "",
    detail: text || COPY.noPersonality, empty: !text,
  };
}

export function editorView(editor, crew, { pmNote = "", speed = false } = {}) {
  if (!editor) return null;
  const pm = editor.index === "pm";
  const adding = editor.index === null;
  const others = [crew.pm, ...crew.agents].filter((_, at) => at !== (pm ? 0 : adding ? -1 : editor.index + 1));
  const { draft } = editor;
  const name = draft.name.trim();
  const taken = others.some(agent => agent.name.trim().toLowerCase() === name.toLowerCase());
  const length = Array.from(draft.personality || "").length;
  const chosen = draft.speed && draft.speed !== "normal" ? draft.speed : "";
  return {
    copy: COPY, pm, adding, colors: AVATAR_COLORS, presets: AVATAR_PRESETS,
    modelNote: pm ? pmNote : "",
    title: pm ? COPY.editPm : adding ? COPY.addAgent : COPY.editAgent,
    draft, avatar: agentAvatar(draft), avatarError: editor.avatarError || "",
    speeds: speed ? Object.entries(COPY.speeds).map(([value, label]) => ({ value, label, chosen: value === chosen })) : null,
    speedHint: chosen ? COPY.speedPaid : pm ? "" : COPY.speedHint,
    length, nameMax: NAME_MAX, personalityMax: PERSONALITY_MAX,
    reason: !name ? COPY.needName : taken ? COPY.sameName : "",
    canSave: Boolean(name) && !taken && length <= PERSONALITY_MAX,
    canRemove: !pm && !adding && crew.agents.length > 1,
    showRemove: !pm && !adding,
  };
}

// The fields that are saved, without the ones that were left empty.
export const plainAgent = agent => ({
  name: agent.name.trim(),
  ...(agent.avatar && { avatar: agent.avatar }),
  ...(agent.speed && { speed: agent.speed }),
  ...(agent.personality?.trim() && { personality: agent.personality.trim() }),
});
