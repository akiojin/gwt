// A key that belongs to a conversion (Japanese and others), not to the page.
export const isComposing = event => Boolean(event.nativeEvent?.isComposing) || event.keyCode === 229;

// A phone or a tablet: its keyboard on the screen has no Shift+Enter.
export const typesByTouch = document =>
  Boolean(document?.defaultView?.matchMedia?.("(hover: none) and (pointer: coarse)")?.matches);

// Enter sends and Shift+Enter starts a new line. Where a person types by touch,
// Enter starts the new line and the button sends; with a keyboard at hand,
// Command or Ctrl with Enter sends there too.
export const sendsOnEnter = event =>
  event.key === "Enter" && !event.shiftKey && !isComposing(event)
  && (event.metaKey || event.ctrlKey || !typesByTouch(event.currentTarget?.ownerDocument));
