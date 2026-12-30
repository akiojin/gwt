// Issue #7635 (SPEC #7007 T-017): the one avatar part every Agent display
// uses. The avatar belongs to the agent (design item 18), so it is read from
// the ledger member, never from the tool a session runs on. A member with no
// avatar, or one this build cannot draw, shows its initial (item 20).

// The ids must match `AVATAR_PRESET_IDS` in crates/gwt/src/agent_names.rs.
const AVATAR_PRESETS = Object.freeze([
  { id: "cat", glyph: "🐱", label: "Cat" },
  { id: "owl", glyph: "🦉", label: "Owl" },
  { id: "bear", glyph: "🐻", label: "Bear" },
  { id: "fox", glyph: "🦊", label: "Fox" },
  { id: "penguin", glyph: "🐧", label: "Penguin" },
  { id: "robot", glyph: "🤖", label: "Robot" },
].map(preset => Object.freeze(preset)));

// Colors behind an initial, `AVATAR_COLOR_COUNT` in the same file.
const AVATAR_COLORS = Object.freeze([1, 2, 3, 4, 5, 6]);

// An image a person once uploaded is kept as a PNG data URL in this machine's
// ledger and still marks that agent's work.
const AVATAR_IMAGE_PREFIX = "data:image/png;base64,";

export function agentAvatar(member) {
  const avatar = member?.avatar;
  const initial = Array.from(String(member?.name || "").trim() || "?")[0].toUpperCase();
  if (avatar?.kind === "upload" && typeof avatar.image === "string" && avatar.image.startsWith(AVATAR_IMAGE_PREFIX)) {
    return { kind: "upload", presetId: null, glyph: initial, imageUrl: avatar.image, label: "Uploaded image" };
  }
  const preset = avatar?.kind === "preset" ? AVATAR_PRESETS.find(item => item.id === avatar.preset_id) : null;
  if (preset) return { kind: "preset", presetId: preset.id, glyph: preset.glyph, label: preset.label };
  const color = AVATAR_COLORS.includes(avatar?.color) ? avatar.color : null;
  return { kind: "default", presetId: null, glyph: initial, label: "Initial", ...(color && { color }) };
}

// The product name of a tool, for every way its id is written; "" for one this
// build does not know. The names match `display_name` in gwt-agent's types.rs.
const TOOL_NAMES = Object.freeze({
  claude: "Claude Code",
  "claude-code": "Claude Code",
  claudecode: "Claude Code",
  "claude code": "Claude Code",
  claude_code: "Claude Code",
  codex: "Codex",
  grok: "Grok Build",
  "grok-build": "Grok Build",
  "grok build": "Grok Build",
  grok_build: "Grok Build",
  agy: "Antigravity CLI",
  antigravity: "Antigravity CLI",
  "antigravity-cli": "Antigravity CLI",
  "antigravity cli": "Antigravity CLI",
  antigravity_cli: "Antigravity CLI",
  opencode: "OpenCode",
  "open-code": "OpenCode",
  open_code: "OpenCode",
  openclaw: "OpenClaw",
  "open-claw": "OpenClaw",
  open_claw: "OpenClaw",
  hermes: "Hermes Agent",
  "hermes-agent": "Hermes Agent",
  "hermes agent": "Hermes Agent",
  hermes_agent: "Hermes Agent",
  gh: "GitHub Copilot",
  copilot: "GitHub Copilot",
  "github-copilot": "GitHub Copilot",
  "github copilot": "GitHub Copilot",
  github_copilot: "GitHub Copilot",
  muse: "Muse Code",
  musecode: "Muse Code",
  "muse-code": "Muse Code",
  "muse code": "Muse Code",
  muse_code: "Muse Code",
  qwen: "Qwen Code",
  qwencode: "Qwen Code",
  "qwen-code": "Qwen Code",
  "qwen code": "Qwen Code",
  qwen_code: "Qwen Code",
  zcode: "ZCode",
  "z-code": "ZCode",
  "z code": "ZCode",
});

export const knownToolName = id => TOOL_NAMES[String(id || "").trim().toLowerCase()] || "";

// How much a session thinks, in the four words every tool shares. A record
// holds the step of its tool, which is not shown (terminal-emulation FR-019).
const REASONINGS = { low: ["none", "minimal", "low"], standard: ["medium", "standard"], high: ["high"], max: ["xhigh", "max", "ultra", "ultracode"] };
const REASONING_NAMES = { low: "Low", standard: "Standard", high: "High", max: "Highest" };
export function reasoningName(step) {
  const said = String(step || "").trim();
  const level = Object.keys(REASONINGS).find(name => REASONINGS[name].includes(said.toLowerCase()));
  return level ? REASONING_NAMES[level] : said && said[0].toUpperCase() + said.slice(1);
}
