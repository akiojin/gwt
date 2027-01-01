// What the Project Manager is called and drawn as (work-slots FR-002). One
// name and icon hold for this computer, and the PM of each project shows them
// with the project's name. Without a name it is called by its role alone.

// The ids must match `AVATAR_PRESET_IDS` in crates/gwt/src/agent_names.rs.
export const PM_DRAWINGS = Object.freeze([
  { id: "cat", glyph: "🐱", label: "Cat" },
  { id: "owl", glyph: "🦉", label: "Owl" },
  { id: "bear", glyph: "🐻", label: "Bear" },
  { id: "fox", glyph: "🦊", label: "Fox" },
  { id: "penguin", glyph: "🐧", label: "Penguin" },
  { id: "robot", glyph: "🤖", label: "Robot" },
]);
// Colors behind a letter, `AVATAR_COLOR_COUNT` in the same file.
export const PM_COLORS = Object.freeze([1, 2, 3, 4, 5, 6]);
export const PM_ROLE = "Project Manager";
const pmOf = project => (project ? `${project} PM` : PM_ROLE);

// `role` is empty where the name is the role already.
export function pmWho(look, project = "") {
  const role = pmOf(project);
  return look?.name ? { name: look.name, role } : { name: role, role: "" };
}

// The same in a sentence or a list, where nothing stands beside the name.
export function pmText(look, project = "") {
  const { name, role } = pmWho(look, project);
  return role ? `${name} (${role})` : name;
}

// The face: `imageUrl`, or the `glyph` to draw, on `color` where one was
// chosen. It is the same on every page and phone, so without a name the letter
// is that of the role. An empty picture is one that cannot be shown. As long as
// nothing was chosen it is the `foreman` of the building site (task-site FR-004).
export function pmFace(look) {
  const drawing = PM_DRAWINGS.find(({ id }) => id === look?.drawing);
  const glyph = drawing?.glyph ?? Array.from(look?.name || PM_ROLE)[0].toUpperCase();
  if (look?.picture) return { imageUrl: look.picture, glyph };
  if (drawing) return { glyph, drawing: drawing.id };
  if (PM_COLORS.includes(look?.color)) return { glyph, color: look.color };
  return look?.name || look?.picture === "" ? { glyph } : { glyph, foreman: true };
}
