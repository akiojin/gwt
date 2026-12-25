// For browsers without the async clipboard API: copies through a selection
// off the screen, and says whether the browser took it.
export function copyThroughSelection(document, text) {
  const textarea = document.createElement("textarea");
  textarea.value = text;
  textarea.setAttribute("readonly", "");
  Object.assign(textarea.style, { position: "fixed", top: "-1000px", left: "-1000px", opacity: "0" });
  document.body.appendChild(textarea);
  textarea.focus();
  textarea.select();
  try {
    return document.execCommand("copy");
  } catch {
    return false;
  } finally {
    textarea.remove();
  }
}
