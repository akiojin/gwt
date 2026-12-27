// xterm owns the DOM under its root and keeps state that a redraw would lose,
// so React never renders it. These are the only writes made to it, and to the
// panes that show and hide it.
export function focusTerminal(terminal) {
  terminal?.focus?.();
}

export function writeTerminal(terminal, data, onParsed) {
  terminal.write(data, onParsed);
}

export function setPaneHidden(element, hidden) {
  element.hidden = hidden;
}

// A live terminal moves whole from one place to another.
export function moveTerminal(terminal, place) {
  const element = terminal?.element;
  if (element && element.parentElement !== place) place.appendChild(element);
}

// Say on a terminal's element that it has the size a phone gave it.
export function markPhoneGrid(root, held) {
  root?.toggleAttribute("data-phone-grid", held);
}
