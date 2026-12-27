import { firstMenuItem, moveInMenu } from "./useMenu.js";

const summaryOf = details => details.querySelector(":scope > summary");

// A native disclosure keeps its own open state, so a choice inside it closes
// the element instead of a copy of that state. What was pressed goes with it,
// so the keyboard goes back to the summary.
export function closeDisclosure(inside) {
  const details = inside?.closest("details");
  if (!details) return;
  if (details.contains(details.ownerDocument.activeElement)) summaryOf(details)?.focus();
  details.open = false;
}

// A disclosure that holds a menu: it opens on its first item, and has the keys
// of every other menu.
export function enterDisclosureMenu({ currentTarget: details }) {
  if (details.open && details.ownerDocument.activeElement === summaryOf(details)) firstMenuItem(details)?.focus();
}

export function disclosureMenuKey(event) {
  const details = event.currentTarget;
  if (!details.open) return;
  if (event.key !== "Escape" && event.key !== "Tab") { moveInMenu(event, details); return; }
  if (event.key === "Escape") event.stopPropagation();
  closeDisclosure(details.querySelector('[role="menu"]'));
}
