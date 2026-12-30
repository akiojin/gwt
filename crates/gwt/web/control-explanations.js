import { say } from "./say.js";

// SPEC-4777: shared hover and keyboard explanations beside a control.
export { bindControlExplanations, setControlExplanation } from "./react/islands.js";

// Every switch that lets agents work without asking says this next to it (SPEC
// bug-report-sheet FR-014).
export const AUTOMATIC_REPORTS_NOTE = say`While this is on, reports about problems in gwt itself are sent to its developers without asking you. Anyone can read them on GitHub. They hold only the gwt version, the OS and fixed categories, never your text, names or files.`;
