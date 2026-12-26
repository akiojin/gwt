// SPEC #5016 AC-019 (T-HTML-3): React view of the host's typed Markdown tree.
// The node mapping lives in markdown-tree.js and is shared with the DOM
// renderer, so both paths allow the same nodes and links.
import { Fragment, createElement } from "react";
import { renderMarkdownTree } from "./markdown-tree.js";

// Children are passed as arguments, not as an array, so React needs no keys.
function reactElement(tag, attrs, ...children) {
  return createElement(tag, attrs, ...children);
}

// "#42" in the words of a PM is that task. A pull request has a number of the
// same kind, and "#1a2b3c" is none.
const TASK_NUMBER = /(?<!(?:PRs?|pull requests?) )(?<![\w#/&])#([1-9]\d*)(?![\w-])/i;

// The words with each task number as a button. `openTask` says which it is.
function withTaskNumbers(words, openTask, label) {
  const parts = words.split(TASK_NUMBER);
  if (parts.length === 1) return words;
  return createElement(Fragment, null, ...parts.map((part, index) => (index % 2
    ? createElement("button", { type: "button", className: "text-button", "data-task-number": part, "aria-label": label(part), onClick: () => openTask(Number(part)) }, `#${part}`)
    : part)));
}

export const TaskWords = ({ text, onTask, taskLabel }) => (onTask ? withTaskNumbers(text, onTask, taskLabel) : text);

export function MarkdownTree({ nodes, className = "", fallback, onTask, taskLabel }) {
  const h = onTask ? Object.assign((...element) => reactElement(...element), { text: words => withTaskNumbers(words, onTask, taskLabel) }) : reactElement;
  const children = renderMarkdownTree(nodes, h);
  if (!children.length && fallback !== undefined) {
    return <div className={`${className} knowledge-markdown-body is-plaintext`}>{fallback}</div>;
  }
  return createElement(
    "div",
    { className: `knowledge-markdown-body${className ? ` ${className}` : ""}` },
    ...children,
  );
}
