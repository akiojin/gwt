import { MarkdownTree } from "../hosts/MarkdownTree.jsx";

export function PmContent({ content }) {
  if (content.type === "markdown_tree" && content.nodes?.length) {
    return <MarkdownTree nodes={content.nodes} className="pm-chat__text" />;
  }
  if (!["markdown_tree", "markdown", "text"].includes(content.type)) throw new TypeError("Unsupported UI content");
  const markdown = content.type === "text" ? "" : " knowledge-markdown-body";
  return <div className={`pm-chat__text${markdown} is-plaintext`}>{content.body}</div>;
}
