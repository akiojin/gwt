import { say } from "../../../web/say.js";

// What a control looks like between the press and gwt's answer: it keeps the
// confirmed state and the focus, takes no second press, and says that it waits.
export const waitingProps = waiting => waiting ? { "aria-disabled": true, "aria-busy": true } : {};

// `quiet` is for a place with no room for the word: only a screen reader reads it.
export const SwitchWait = ({ waiting, quiet = false }) =>
  <span className={quiet ? "switch-wait switch-wait--quiet" : "switch-wait"} role="status">{waiting ? say`Changing…` : ""}</span>;
