import { useEffect } from "react";

const itemsOf = menu => [...menu.querySelectorAll('[role="menuitem"]')].filter(item => !item.disabled);

export const firstMenuItem = menu => itemsOf(menu)[0];

// The keys inside a menu: the arrows go round its items, Home and End go to the
// ends. Tab leaves the menu, as everywhere else.
export function moveInMenu(event, menu) {
  const items = itemsOf(menu);
  if (!items.length) return;
  const at = items.indexOf(menu.ownerDocument.activeElement);
  const to = { ArrowDown: at + 1, ArrowUp: at < 0 ? items.length - 1 : at - 1, Home: 0, End: items.length - 1 }[event.key];
  if (to === undefined) return;
  event.preventDefault();
  items[(to + items.length) % items.length].focus();
}

// A menu that a button opens. It opens on its first item, a press beside it or
// a Tab out of it closes it, and Escape goes back to the button.
export function useMenu({ open, close, button, menu }) {
  useEffect(() => {
    if (!open) return undefined;
    const opener = button.current;
    const list = menu.current;
    const { ownerDocument: document } = opener;
    const outside = event => { if (!opener.contains(event.target) && !list.contains(event.target)) close(); };
    const onKeyDown = event => {
      if (event.key === "Escape") {
        event.stopPropagation();
        close();
        opener.focus();
      } else if (event.key === "Tab" && list.contains(event.target)) {
        // On from the button, where the menu stood in the order.
        opener.focus();
        close();
      } else if (opener.contains(event.target) || list.contains(event.target)) moveInMenu(event, list);
    };
    firstMenuItem(list)?.focus();
    document.addEventListener("click", outside);
    document.addEventListener("focusin", outside);
    document.addEventListener("keydown", onKeyDown, true);
    return () => {
      document.removeEventListener("click", outside);
      document.removeEventListener("focusin", outside);
      document.removeEventListener("keydown", onKeyDown, true);
    };
  }, [open]);
}
