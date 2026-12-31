import { test } from 'node:test';
import assert from 'node:assert/strict';
import { parseHTML } from 'linkedom';
import { readFileSync } from 'node:fs';
import { renderUiContent } from '../react/islands.js';

test('views render model-typed content without selecting Markdown or injecting a renderer', () => {
  for (const file of ['logs-surface.js', 'knowledge-kanban-surface.js']) {
    const source = readFileSync(new URL(`../${file}`, import.meta.url), 'utf8');
    assert.doesNotMatch(source, /markdownContent|createKnowledgeMarkdownBody|renderUiContent/, file);
  }
  for (const [view, model, renderer] of [
    ['IssueDetail', 'section', 'Content'],
    ['IssueDetail', 'comment', 'Content'],
  ]) {
    const source = readFileSync(new URL('../../web-react/src/surfaces/' + view + '.jsx', import.meta.url), 'utf8');
    assert.doesNotMatch(source, /markdownContent|createKnowledgeMarkdownBody|dangerouslySetInnerHTML/);
    assert.ok(source.includes('<' + renderer + ' content={' + model + '.content}'), view);
  }
  const notes = readFileSync(new URL('../../web-react/src/surfaces/ReleaseNotesWindow.jsx', import.meta.url), 'utf8');
  // SPEC #5016 AC-019: Release notes render the host's typed Markdown tree as
  // React elements; no HTML string reaches the DOM.
  const tree = readFileSync(new URL('../../web-react/src/hosts/MarkdownTree.jsx', import.meta.url), 'utf8');
  assert.doesNotMatch(notes, /markdownContent|createKnowledgeMarkdownBody|renderUiContent/);
  assert.match(notes, /<MarkdownTree nodes=\{section\.content\.nodes\}/);
  assert.doesNotMatch(tree, /innerHTML|dangerouslySetInnerHTML/);
  const app = readFileSync(new URL('../app.js', import.meta.url), 'utf8');
  assert.doesNotMatch(app, /createKnowledgeMarkdownBody|markdownContent|renderUiContent/);
});

test('the model type selects the shared renderer and never injects host HTML', () => {
  const { document } = parseHTML('<html><body></body></html>');
  // SPEC #5016 AC-019: a stale body_html is ignored; markdown without a tree is text.
  const content = { type: 'markdown', body: '**Answer**', body_html: '<p><strong>Answer</strong></p>' };
  const knowledge = renderUiContent(document, content, 'knowledge-section-body');
  const board = renderUiContent(document, content, 'board-body');
  assert.equal(knowledge.innerHTML, board.innerHTML);
  assert.equal(knowledge.querySelector('strong'), null);
  assert.equal(knowledge.textContent, '**Answer**');
  assert.ok(knowledge.classList.contains('knowledge-markdown-body'));
  const fallback = renderUiContent(document, { type: 'markdown', body: '<script>literal</script>' });
  assert.equal(fallback.querySelector('script'), null);
  assert.equal(fallback.textContent, '<script>literal</script>');
  assert.ok(fallback.classList.contains('is-plaintext'));
  assert.throws(() => renderUiContent(document, {type:'unregistered',body:'answer'}), /Unsupported UI content/);
});


test('an address that stands in the words as it is becomes a link', () => {
  const { document } = parseHTML('<html><body></body></html>');
  const links = (...children) => [...renderUiContent(document, { type: 'markdown_tree', nodes: [{ type: 'paragraph', children }], body: '' }).querySelectorAll('a')]
    .map(link => [link.textContent, link.getAttribute('href')]);
  const text = words => ({ type: 'text', text: words });
  const same = href => [href, href];
  assert.deepEqual(links(text('See https://example.com/a_(b). Then (https://example.com/c), https://example.com/dを見て')),
    ['https://example.com/a_(b)', 'https://example.com/c', 'https://example.com/d'].map(same));
  assert.deepEqual(links(text('https://example.com/wiki/京都 と https://example.com/を')), [same('https://example.com/')], 'not to another page');
  assert.deepEqual(links(text('https://example.com/pkg/'), { type: 'strong', children: [text('init')] }, text('.py')), []);
  assert.deepEqual(links({ type: 'strong', children: [text('https://example.com/x')] }), [same('https://example.com/x')]);
  assert.deepEqual(links({ type: 'link', href: 'https://example.com/y', children: [text('https://example.com/z')] }), [['https://example.com/z', 'https://example.com/y']]);
  assert.deepEqual(links({ type: 'code', text: 'https://example.com' }, text('nohttps://example.com ftp://example.com')), []);
});

// SPEC #5016 AC-019 (T-HTML-3): Knowledge sends a typed Markdown tree that the
// shared renderer maps to elements without parsing any HTML string.
test('markdown_tree content renders host nodes as elements and keeps raw HTML literal', () => {
  const { document } = parseHTML('<html><body></body></html>');
  const nodes = [
    { type: 'heading', level: 2, children: [{ type: 'text', text: 'Title' }] },
    { type: 'list', ordered: false, items: [
      { checked: true, children: [{ type: 'paragraph', children: [{ type: 'text', text: 'done' }] }] },
      { children: [{ type: 'paragraph', children: [
        { type: 'strong', children: [{ type: 'text', text: 'bold' }] },
        { type: 'text', text: ' <img src=x onerror=alert(1)> ' },
        { type: 'link', href: 'https://example.com/a', children: [{ type: 'text', text: 'site' }] },
        { type: 'link', href: 'javascript:alert(1)', children: [{ type: 'text', text: 'bad' }] },
        { type: 'unknown_kind', text: 'dropped' },
      ] }] },
    ] },
    { type: 'table', head: [[{ type: 'text', text: 'Key' }]], rows: [[[{ type: 'code', text: 'A' }]]] },
  ];
  const node = renderUiContent(document, { type: 'markdown_tree', nodes, body: 'raw' }, 'knowledge-section-body');
  assert.ok(node.classList.contains('knowledge-section-body'));
  assert.ok(node.classList.contains('knowledge-markdown-body'));
  assert.ok(!node.classList.contains('is-plaintext'));
  assert.equal(node.querySelector('h2').textContent, 'Title');
  const box = node.querySelector('li input[type="checkbox"]');
  assert.ok(box.hasAttribute('checked') && box.hasAttribute('disabled'));
  assert.equal(node.querySelector('li strong').textContent, 'bold');
  assert.equal(node.querySelector('img'), null);
  assert.match(node.textContent, /<img src=x onerror=alert\(1\)>/);
  const links = node.querySelectorAll('a');
  assert.equal(links.length, 1);
  assert.equal(links[0].getAttribute('href'), 'https://example.com/a');
  assert.equal(links[0].getAttribute('rel'), 'noopener noreferrer');
  assert.match(node.textContent, /bad/);
  assert.doesNotMatch(node.textContent, /dropped/);
  assert.equal(node.querySelector('table th').textContent, 'Key');
  assert.equal(node.querySelector('table td code').textContent, 'A');
});

test('markdown_tree content without nodes falls back to the plaintext body', () => {
  const { document } = parseHTML('<html><body></body></html>');
  const node = renderUiContent(document, { type: 'markdown_tree', nodes: [], body: '<b>raw</b>' });
  assert.ok(node.classList.contains('is-plaintext'));
  assert.equal(node.querySelector('b'), null);
  assert.equal(node.textContent, '<b>raw</b>');
});

test('issue details carry the host tree, never host HTML', () => {
  for (const file of ['knowledge-kanban-surface.js', 'logs-surface.js']) {
    const source = readFileSync(new URL(`../${file}`, import.meta.url), 'utf8');
    assert.doesNotMatch(source, /body_html/, file);
  }
  for (const file of ['knowledge-kanban-surface.js']) {
    const source = readFileSync(new URL(`../${file}`, import.meta.url), 'utf8');
    assert.match(source, /type: "markdown_tree", nodes: /, file);
  }
  const renderer = readFileSync(new URL('../../web-react/src/hosts/renderUiContent.js', import.meta.url), 'utf8');
  assert.doesNotMatch(renderer, /innerHTML|body_html/);
});
