import { domElementFactory, renderMarkdownTree } from './markdown-tree.js';

// Renderer selection follows the content model type, rather than per-view wiring.
// `markdown_tree` is the host's typed Markdown tree (SPEC #5016 AC-019), mapped
// to elements without parsing HTML. `markdown` body_html retains the existing
// backend-sanitized contract for views not yet moved to the tree; raw user
// text always uses textContent. This module never parses arbitrary HTML inputs.
export function renderUiContent(document, content, className = '') {
  if (!['text', 'markdown', 'markdown_tree'].includes(content?.type)) {
    throw new TypeError(`Unsupported UI content: ${content?.type}`);
  }
  const node = document.createElement('div');
  node.className = className;
  if (content.type !== 'text') node.classList.add('knowledge-markdown-body');
  const tree = content.type === 'markdown_tree'
    ? renderMarkdownTree(content.nodes, domElementFactory(document)) : [];
  const html = content.type === 'markdown' && typeof content.body_html === 'string'
    ? content.body_html.trim() : '';
  if (tree.length) node.append(...tree);
  else if (html) node.innerHTML = html;
  else {
    node.classList.add('is-plaintext');
    node.textContent = content.body || '';
  }
  return node;
}
