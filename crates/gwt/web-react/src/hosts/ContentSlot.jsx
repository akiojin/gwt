import { renderUiContent } from "../../../web/ui-content.js";
import { useLayoutEffect, useRef } from "react";

// The shared UI content renderer owns the sanitized Markdown subtree.
export function ContentSlot({ content }) {
  const slot = useRef(null);
  useLayoutEffect(() => {
    const node = slot.current;
    node.replaceChildren(renderUiContent(node.ownerDocument, content));
  }, [content]);
  return <div ref={slot} />;
}
