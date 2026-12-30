import { say } from "./say.js";

// What the search needs, and what is there instead (setup-prerequisites-discoverability FR-001).
export function pythonText({ versions, found = [], install_command: command = "" }) {
  return {
    command,
    needs: `Needs ${versions}.${found.length ? ` Found, but not usable: ${found.join("; ")}.` : ""}`,
    next: command ? say`To install it, run this in a terminal, then press Check again.`
      : say`Install one of them from python.org or with your system's package manager, then press Check again.`,
  };
}
