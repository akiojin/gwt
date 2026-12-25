// What a page shows outside its body: the colors on the root element and the
// icon on the browser tab. Neither belongs to a surface.
export function setDocumentTheme(document, theme) {
  document.documentElement.setAttribute("data-theme", theme);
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
