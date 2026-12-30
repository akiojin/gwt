import { say, said } from "./say.js";

// What the search needs, and what is there instead (setup-prerequisites-discoverability FR-001).
export function pythonText({ versions, found = [], install_command: command = "" }) {
  return {
    command,
    needs: [say`Needs ${said(versions)}.`, found.length ? say`Found, but not usable: ${found.join("; ")}.` : ""].filter(Boolean).join(" "),
    next: command ? say`To install it, run this in a terminal, then press Check again.`
      : say`Install one of them from python.org or with your system's package manager, then press Check again.`,
  };
}
