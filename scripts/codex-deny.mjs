// #8670, ruling 76. Match direct command text only. Never run or log the input.
import { readFileSync } from "node:fs";

function directBan(command) {
  const text = command.trim();
  if (/^git[ \t]+reset[ \t]+--hard(?:[ \t]|$)/.test(text)) return "RESET";
  if (/^git[ \t]+stash[ \t]+drop(?:[ \t]|$)/.test(text)) return "STASH";
  // An option following the force flag may be a dry run.
  if (/^git[ \t]+clean[ \t]+-(?:f|df|fd)(?:[ \t]+--(?:[ \t]|$)|$)/.test(text)) return "CLEAN";

  // One literal file operand, optionally quoted as a whole.
  const match = /^cat[ \t]+(?:'([^']+)'|"([^"]+)"|([^\s'"]+))$/.exec(text);
  if (match) {
    const path = match[1] ?? match[2] ?? match[3];
    if (/(?:^|\/)\.env(?:\.local|\.production)?$/.test(path)) return "ENV";
  }
}

const event = JSON.parse(readFileSync(0, "utf8"));
const command = event.tool_input?.command;
if (event.tool_name === "Bash" && typeof command === "string") {
  const ban = directBan(command);
  if (ban) {
    process.stdout.write(JSON.stringify({
      hookSpecificOutput: {
        hookEventName: "PreToolUse",
        permissionDecision: "deny",
        permissionDecisionReason: `gwt DENY-${ban} (AGENTS.md)`,
      },
    }));
  }
}
