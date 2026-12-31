// The update notice shares the legacy stack with transient alerts.
export function ensureUpdateShell(parent) {
  const document = parent.ownerDocument;
  let shell = document.getElementById("update-cta-shell");
  if (!shell) {
    document.getElementById("update-cta")?.remove();
    shell = document.createElement("div");
    shell.id = "update-cta-shell";
    shell.className = "update-cta-shell";
  }
  if (shell.parentElement !== parent) parent.appendChild(shell);
  return shell;
}

export function removeLegacyUpdateSurfaces(document) {
  document.querySelectorAll(".update-toast, .update-button").forEach(node => node.remove());
}

export function setUpdateDetailVisibility(detail, visible) {
  if (detail) detail.hidden = !visible;
}
