import { say } from "../../../web/say.js";

// Keys a phone's keyboard does not have. They keep the terminal focused, so
// the keyboard stays up.
const KEYS = [["Esc", "\u001b"], ["Tab", "\t"], ["↑", "\u001b[A"], ["↓", "\u001b[B"], ["Ctrl+C", "\u0003"]];
const NAMES = { "↑": say`Up`, "↓": say`Down` };

export function TerminalKeys({ onKey }) {
  return KEYS.map(([label, data]) => (
    <button key={label} type="button" aria-label={NAMES[label] || label}
      onPointerDown={event => event.preventDefault()} onMouseDown={event => event.preventDefault()}
      onClick={() => onKey(data)}>{label}</button>
  ));
}
