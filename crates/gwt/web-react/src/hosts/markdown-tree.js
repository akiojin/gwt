// SPEC #5016 AC-019 (T-HTML-3): the host sends Markdown as a typed node tree
// (crates/gwt/src/board_remote/markdown_tree.rs). This is the one mapping from
// allowed nodes to elements. `h(tag, attrs, ...children)` builds an element,
// so React views and imperative DOM views share it. Text is always passed as
// a string child, unknown kinds render nothing, and no HTML string is parsed.
// An `h.text(words)` may draw plain words its own way; the words of a link and
// of code are never handed to it.

// "#42" in the words of a PM is that task. A pull request has a number of the
// same kind, and "#1a2b3c" is none.
export const TASK_NUMBER = /(?<!(?:PRs?|pull requests?) )(?<![\w#/&])#([1-9]\d*)(?![\w-])/i;

const SAFE_HREF = /^(https?:\/\/|mailto:)/i;

// An address that stands in the words as it is. It ends before Japanese words
// and before the mark that ends the sentence.
const BARE_ADDRESS = /(?<![\w/])(https?:\/\/(?:[\w\-.~:/?#[\]@!$&'*+,;=%]|\([\w\-.~:/?#@!$&'*+,;=%]*\))*(?:[\w/~#=&%+-]|\([\w\-.~:/?#@!$&'*+,;=%]*\)))/i;

const link = (href, h, ...words) =>
  h("a", { href, target: "_blank", rel: "noopener noreferrer" }, ...words);

function inlines(nodes, h, inLink = false) {
  return (nodes || [])
    .map((node) => inline(node, h, inLink))
    .flat()
    .filter((child) => child !== null);
}

function words(text, h, inLink) {
  if (inLink) return text;
  return text
    .split(BARE_ADDRESS)
    .map((part, index) =>
      index % 2 ? link(part, h, part) : h.text && part ? h.text(part) : part,
    )
    .filter((part, _, all) => part !== "" || all.length === 1);
}

function inline(node, h, inLink) {
  switch (node?.type) {
    case "text":
      return words(node.text ?? "", h, inLink);
    case "code":
      return h("code", null, node.text ?? "");
    case "strong":
      return h("strong", null, ...inlines(node.children, h, inLink));
    case "emphasis":
      return h("em", null, ...inlines(node.children, h, inLink));
    case "strikethrough":
      return h("del", null, ...inlines(node.children, h, inLink));
    case "link":
      // The host already limits schemes; keep the same rule here.
      return typeof node.href === "string" && SAFE_HREF.test(node.href)
        ? link(node.href, h, ...inlines(node.children, h, true))
        : h("span", null, ...inlines(node.children, h, inLink));
    case "soft_break":
      return "\n";
    case "hard_break":
      return h("br", null);
    default:
      return null;
  }
}

function blocks(nodes, h) {
  return (nodes || [])
    .map((node) => block(node, h))
    .filter((child) => child !== null);
}

// A tight list item holds a single paragraph; render its inlines directly so
// the list reads like the CommonMark HTML it replaces.
function listItemBody(children, h) {
  if (children?.length === 1 && children[0]?.type === "paragraph") {
    return inlines(children[0].children, h);
  }
  return blocks(children, h);
}

function block(node, h) {
  switch (node?.type) {
    case "paragraph":
      return h("p", null, ...inlines(node.children, h));
    case "heading": {
      const level = Math.min(6, Math.max(1, Number(node.level) || 1));
      return h(`h${level}`, null, ...inlines(node.children, h));
    }
    case "list": {
      const items = (node.items || []).map((item) => {
        const box =
          typeof item.checked === "boolean"
            ? [
                h("input", {
                  type: "checkbox",
                  checked: item.checked,
                  disabled: true,
                  readOnly: true,
                }),
              ]
            : [];
        return h("li", null, ...box, ...listItemBody(item.children, h));
      });
      return node.ordered
        ? h(
            "ol",
            Number.isSafeInteger(node.start) ? { start: node.start } : null,
            ...items,
          )
        : h("ul", null, ...items);
    }
    case "code_block":
      return h(
        "pre",
        null,
        h(
          "code",
          node.language ? { className: `language-${node.language}` } : null,
          node.text ?? "",
        ),
      );
    case "block_quote":
      return h("blockquote", null, ...blocks(node.children, h));
    case "table":
      return h(
        "table",
        null,
        h(
          "thead",
          null,
          h(
            "tr",
            null,
            ...(node.head || []).map((cell) =>
              h("th", null, ...inlines(cell, h)),
            ),
          ),
        ),
        h(
          "tbody",
          null,
          ...(node.rows || []).map((row) =>
            h(
              "tr",
              null,
              ...(row || []).map((cell) => h("td", null, ...inlines(cell, h))),
            ),
          ),
        ),
      );
    case "thematic_break":
      return h("hr", null);
    default:
      return null;
  }
}

/** Map one run of inline nodes to elements built by `h`. */
export function renderInlines(nodes, h) {
  return inlines(nodes, h);
}

/** Map a host Markdown tree to elements built by `h`. */
export function renderMarkdownTree(nodes, h) {
  return Array.isArray(nodes) ? blocks(nodes, h) : [];
}

/** An `h` that builds DOM elements in `document` (text stays text nodes). */
export function domElementFactory(document) {
  return function h(tag, attrs, ...children) {
    const element = document.createElement(tag);
    for (const [name, value] of Object.entries(attrs || {})) {
      if (value === null || value === undefined || value === false) continue;
      if (name === "className") element.className = value;
      else if (value === true) element.setAttribute(name.toLowerCase(), "");
      else element.setAttribute(name, String(value));
    }
    for (const child of children) {
      element.append(
        typeof child === "string" ? document.createTextNode(child) : child,
      );
    }
    return element;
  };
}
