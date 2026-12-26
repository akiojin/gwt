// Own the imperative mount boundary between the legacy shell and a React root.
export function createIslandContainer(parent, before = null) {
  const container = parent.ownerDocument.createElement("div");
  container.className = "react-island";
  parent.insertBefore(container, before);
  return container;
}

// Create an island container the caller attaches itself: some shells order
// their surfaces only after every surface has been created.
export function createDetachedIslandContainer(document) {
  const container = document.createElement("div");
  container.className = "react-island";
  return container;
}

// Show a surface inside the host the page gives it, or keep it hidden in its
// parking place. Moving the container keeps the React root alive.
export function placeIslandContainer(container, host, parking) {
  const parent = host || parking;
  if (container.parentElement !== parent) parent.appendChild(container);
  container.hidden = !host;
}

export function emptyContainer(container) {
  container.replaceChildren();
}

export function removeIslandContainer(container) {
  container.remove();
}

// The live region and the update CTA must remain siblings in the notice stack.
export function createToastRegion(parent, { className, ariaRole, ariaLive, ariaLabel, styleText, styleMarker }) {
  ensureIslandStyle(parent, styleText, styleMarker);
  const region = parent.ownerDocument.createElement("aside");
  region.className = className;
  region.setAttribute("role", ariaRole);
  region.setAttribute("aria-live", ariaLive);
  if (ariaLabel) region.setAttribute("aria-label", ariaLabel);
  parent.appendChild(region);
  return region;
}

function ensureIslandStyle(root, styleText, styleMarker) {
  if (!styleText) {
    return;
  }
  const owner = root.ownerDocument;
  const head = owner.head || owner.body || root;
  if (styleMarker && head.querySelector?.(`style[${styleMarker}]`)) {
    return;
  }
  const style = owner.createElement("style");
  if (styleMarker) {
    style.setAttribute(styleMarker, "true");
  }
  style.textContent = styleText;
  head.appendChild(style);
}
