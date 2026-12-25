// What a page shows outside its body: the colors on the root element and the
// icon on the browser tab. Neither belongs to a surface.
export function setDocumentTheme(document, theme) {
  document.documentElement.setAttribute("data-theme", theme);
}

// Brings the tab to the front, when the person chose its desktop notification.
export function focusPage(view) {
  view.focus?.();
}

// Puts other parts in place of everything the page shows.
export function replacePage(document, className, parts) {
  document.body.className = className;
  document.body.replaceChildren(...parts);
}

export function setPageIcon(document, href, data = {}) {
  let icon = document.querySelector('link[rel="icon"]');
  if (!icon) {
    icon = document.createElement("link");
    icon.rel = "icon";
    document.head.append(icon);
  }
  Object.assign(icon.dataset, data);
  if (href.startsWith("data:image/svg+xml")) icon.type = "image/svg+xml";
  icon.setAttribute("href", href);
}
