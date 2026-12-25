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
