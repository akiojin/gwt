// SPEC #5016 AC-019 (T-HTML-3): React view of the host's typed Markdown tree.
// The node mapping lives in markdown-tree.js and is shared with the DOM
// renderer, so both paths allow the same nodes and links.
import { createElement } from "react";
import { renderMarkdownTree } from "./markdown-tree.js";

// Children are passed as arguments, not as an array, so React needs no keys.
function reactElement(tag, attrs, ...children) {
  return createElement(tag, attrs, ...children);
}

export function MarkdownTree({ nodes, className = "", fallback }) {
  const children = renderMarkdownTree(nodes, reactElement);
  if (!children.length && fallback !== undefined) {
    return <div className={`${className} knowledge-markdown-body is-plaintext`}>{fallback}</div>;
  }
  return createElement(
    "div",
    { className: `knowledge-markdown-body${className ? ` ${className}` : ""}` },
    ...children,
  );
}
