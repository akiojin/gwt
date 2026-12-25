// Hosts own imperative DOM (SPEC #6943): focus placement is an imperative
// operation, so surfaces decide *which* element should receive focus and
// this module performs the focus itself.
export function focusElement(element) {
  element?.focus();
}

export function focusFirstEnabledButton(element) {
  if (!element) return;
  const button = [...element.querySelectorAll("button")].find(candidate => !candidate.disabled);
  button?.focus();
}

export function focusWithoutScroll(element) {
  try {
    element?.focus?.({ preventScroll: true });
  } catch {
    element?.focus?.();
  }
}

// Bring a block into view without moving the keyboard focus.
export function revealBlock(element) {
  element?.scrollIntoView?.({ block: "nearest" });
}

export function revealNotification(entry) {
  entry.setAttribute("tabindex", "-1");
  entry.scrollIntoView?.({ block: "nearest" });
  focusWithoutScroll(entry);
}
