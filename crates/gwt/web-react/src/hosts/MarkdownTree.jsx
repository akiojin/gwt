// SPEC #5016 AC-019 (T-HTML-3): the host sends Markdown as a typed node tree
// (crates/gwt/src/board_remote/markdown_tree.rs). This maps each allowed node
// to a React element. Text is always a text node, unknown kinds render
// nothing, and no HTML string is parsed, so no client sanitizer is needed.

const SAFE_HREF = /^(https?:\/\/|mailto:)/i;

function Inlines({ nodes }) {
  return (nodes || []).map((node, index) => <Inline key={index} node={node} />);
}

function Inline({ node }) {
  switch (node?.type) {
    case "text":
      return node.text ?? "";
    case "code":
      return <code>{node.text ?? ""}</code>;
    case "strong":
      return (
        <strong>
          <Inlines nodes={node.children} />
        </strong>
      );
    case "emphasis":
      return (
        <em>
          <Inlines nodes={node.children} />
        </em>
      );
    case "strikethrough":
      return (
        <del>
          <Inlines nodes={node.children} />
        </del>
      );
    case "link":
      // The host already limits schemes; keep the same rule here.
      return typeof node.href === "string" && SAFE_HREF.test(node.href) ? (
        <a href={node.href} target="_blank" rel="noopener noreferrer">
          <Inlines nodes={node.children} />
        </a>
      ) : (
        <Inlines nodes={node.children} />
      );
    case "soft_break":
      return "\n";
    case "hard_break":
      return <br />;
    default:
      return null;
  }
}

function Blocks({ nodes }) {
  return (nodes || []).map((node, index) => <Block key={index} node={node} />);
}

function Block({ node }) {
  switch (node?.type) {
    case "paragraph":
      return (
        <p>
          <Inlines nodes={node.children} />
        </p>
      );
    case "heading": {
      const level = Math.min(6, Math.max(1, Number(node.level) || 1));
      const Tag = `h${level}`;
      return (
        <Tag>
          <Inlines nodes={node.children} />
        </Tag>
      );
    }
    case "list": {
      const items = (node.items || []).map((item, index) => (
        <li key={index}>
          {typeof item.checked === "boolean" && (
            <input type="checkbox" checked={item.checked} disabled readOnly />
          )}
          <ListItemBody blocks={item.children} />
        </li>
      ));
      return node.ordered ? (
        <ol start={Number.isSafeInteger(node.start) ? node.start : undefined}>
          {items}
        </ol>
      ) : (
        <ul>{items}</ul>
      );
    }
    case "code_block":
      return (
        <pre>
          <code
            className={node.language ? `language-${node.language}` : undefined}
          >
            {node.text ?? ""}
          </code>
        </pre>
      );
    case "block_quote":
      return (
        <blockquote>
          <Blocks nodes={node.children} />
        </blockquote>
      );
    case "table":
      return (
        <table>
          <thead>
            <tr>
              {(node.head || []).map((cell, index) => (
                <th key={index}>
                  <Inlines nodes={cell} />
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {(node.rows || []).map((row, rowIndex) => (
              <tr key={rowIndex}>
                {row.map((cell, index) => (
                  <td key={index}>
                    <Inlines nodes={cell} />
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      );
    case "thematic_break":
      return <hr />;
    default:
      return null;
  }
}

// A tight list item holds a single paragraph; render its inlines directly so
// the list reads like the CommonMark HTML it replaces.
function ListItemBody({ blocks }) {
  if (blocks?.length === 1 && blocks[0]?.type === "paragraph") {
    return <Inlines nodes={blocks[0].children} />;
  }
  return <Blocks nodes={blocks} />;
}

export function MarkdownTree({ nodes, className = "" }) {
  return (
    <div
      className={`knowledge-markdown-body${className ? ` ${className}` : ""}`}
    >
      <Blocks nodes={nodes} />
    </div>
  );
}
