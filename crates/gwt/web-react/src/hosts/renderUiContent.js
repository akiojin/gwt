import { domElementFactory, renderMarkdownTree } from './markdown-tree.js';

// Renderer selection follows the content model type, rather than per-view wiring.
// `markdown_tree` is the host's typed Markdown tree (SPEC #5016 AC-019), mapped
// to elements without parsing HTML. Markdown without a tree, and raw user text,
// always use textContent. This module never parses HTML strings.
export function renderUiContent(document, content, className = '') {
  if (!['text', 'markdown', 'markdown_tree'].includes(content?.type)) {
    throw new TypeError(`Unsupported UI content: ${content?.type}`);
  }
  const node = document.createElement('div');
  node.className = className;
  if (content.type !== 'text') node.classList.add('knowledge-markdown-body');
  const tree = content.type === 'markdown_tree'
    ? renderMarkdownTree(content.nodes, domElementFactory(document)) : [];
  if (tree.length) node.append(...tree);
  else {
    node.classList.add('is-plaintext');
    node.textContent = content.body || '';
  }
  return node;
}
