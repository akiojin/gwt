// How the tools are named on every screen. An agent has no name and no face of
// its own (work-slots FR-003); those of the Project Manager are in pm-look.js.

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
