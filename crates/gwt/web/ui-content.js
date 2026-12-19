export { renderUiContent } from "./react/islands.js";

export function markdownContent(section) {
  return { type: 'markdown', body: section?.body || '', body_html: section?.body_html || '' };
}

// GitHub colors are external data, never CSS supplied by a label name.
export function createRepositoryLabelChip(document, name, color) {
  const chip = document.createElement('span');
  chip.className = 'issue-card-label';
  chip.textContent = name;
  chip.title = name;
  if (/^[0-9a-f]{6}$/i.test(color || '')) {
    chip.style.setProperty('--github-label-color', `#${color}`);
  }
  return chip;
}
