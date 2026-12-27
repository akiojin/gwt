// Hosts own imperative DOM (SPEC #6943): focus placement is an imperative
// operation, so surfaces decide *which* element should receive focus and
// this module performs the focus itself.
export function focusElement(element) {
  element?.focus();
}

// A field whose text goes on being written.
export function focusAtEnd(field) {
  if (!field) return;
  field.focus();
  field.setSelectionRange?.(field.value.length, field.value.length);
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

// Focuses a field of a screen that is only just opening. It gives up when the
// person moves on to another field, or the screen does not come.
export function focusWhenShown(document, selector, { tries = 40, wait = run => setTimeout(run, 50) } = {}) {
  const before = document.activeElement;
  const attempt = left => {
    const field = document.querySelector(selector);
    if (field && (field.checkVisibility?.() ?? true)) { field.focus(); return; }
    const now = document.activeElement;
    if (left && (now === before || !now || now === document.body || now.localName === "main")) wait(() => attempt(left - 1));
  };
  attempt(tries);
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

// Takes the reader to a block further down, for the keyboard too.
export function goToSection(section) {
  if (!section) return;
  section.setAttribute("tabindex", "-1");
  section.scrollIntoView?.({ block: "start" });
  focusElement(section);
}
