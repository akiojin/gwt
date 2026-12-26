// What a page shows outside its body: the colors on the root element and the
// icon on the browser tab. Neither belongs to a surface.
export function setDocumentTheme(document, theme) {
  document.documentElement.setAttribute("data-theme", theme);
}

// Leaves the whole width to the page on a wide window (components.css).
export function setNavigationHidden(document, hidden) {
  if (hidden) document.documentElement.dataset.navigation = "hidden";
  else delete document.documentElement.dataset.navigation;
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

// The main part of a page whose views come and go inside it.
export function createPageMain(document, className) {
  const main = document.createElement("main");
  main.className = className;
  main.dataset.hub = "";
  return main;
}

// The view that shows decides how the frame around it is laid out.
export function markPageView(main, view, { chat = false, setup = false } = {}) {
  main.dataset.hubView = view;
  main.ownerDocument.body.classList.toggle("route-body--chat", chat);
  main.ownerDocument.body.classList.toggle("route-body--setup", setup);
}

// The backdrop and dialog a surface draws into, as index.html has them for a
// project's page.
export function createDialogShell(document, { id, labelledBy }) {
  const modal = document.createElement("div"), dialog = document.createElement("div");
  modal.id = id;
  modal.className = "modal-backdrop";
  modal.setAttribute("aria-hidden", "true");
  dialog.className = "modal-shell";
  dialog.tabIndex = -1;
  for (const [name, value] of Object.entries({ role: "dialog", "aria-modal": "true", "aria-labelledby": labelledBy })) dialog.setAttribute(name, value);
  modal.append(dialog);
  return { modal, dialog };
}

// A canvas that is never shown: a picked image is scaled on it.
export function createCanvas(document) {
  return document.createElement("canvas");
}

// Which page this is, for the styles of its frame.
export function markPageRoute(document, route) {
  document.documentElement.dataset.route = route;
}

export function loadPageModule(document, src) {
  const script = document.createElement("script");
  script.type = "module";
  script.src = src;
  document.head.append(script);
}
