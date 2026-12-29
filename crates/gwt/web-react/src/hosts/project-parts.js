// What index.html ships for one project. Each project gets it as it was shipped.
const PROJECT_PARTS = Object.freeze([
  "main", "#app-foot", "#wizard-modal", "#branch-cleanup-modal", "#migration-modal", "#operator-notice-stack",
]);
// A note that the frame itself has open is drawn into the body as well.
const FRAME_PARTS = ".app-head-popover";

// Keeps what one project may draw on, and gives it back untouched for the next
// (project-per-browser-tab FR-048).
export function keepProjectParts(document) {
  const parts = PROJECT_PARTS.map(selector => ({ selector, shipped: document.querySelector(selector).cloneNode(true) }));
  const hosts = [document.body, document.getElementById("app")].map(host => ({ host, shipped: new Set(host.children) }));
  return () => {
    for (const { host, shipped } of hosts) {
      for (const child of [...host.children]) {
        if (!shipped.has(child) && !child.matches(FRAME_PARTS)) child.remove();
      }
    }
    for (const { selector, shipped } of parts) {
      const fresh = shipped.cloneNode(true);
      const used = document.querySelector(selector);
      for (const { shipped: known } of hosts) if (known.delete(used)) known.add(fresh);
      used.replaceWith(fresh);
    }
  };
}
