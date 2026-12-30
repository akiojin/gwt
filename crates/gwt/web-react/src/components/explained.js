// What a control says about itself. The shared popover beside the controls
// (`hosts/useControlExplanations.js`) reads the text from the element.
export function explainedProps(explained, { focusable = false } = {}) {
  if (!explained?.text) return undefined;
  return {
    "data-issue-explanation": explained.text,
    "data-issue-explanation-key": explained.key,
    "aria-description": explained.text,
    tabIndex: focusable ? 0 : undefined,
  };
}
