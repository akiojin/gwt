import { useEffect } from "react";

// On a phone the navigation is a sheet over the page. The page ships the
// element; it carries which part of the navigation shows, if any.
export function useSheet(element, open) {
  useEffect(() => {
    if (element) element.dataset.sheet = open || "";
  }, [element, open]);
}
