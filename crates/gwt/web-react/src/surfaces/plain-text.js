// The words of a Markdown source, without its marks.
export const withoutMarks = text => text
  .replace(/^#+\s+/gm, "").replace(/^(\s*)[-*]\s+/gm, "$1• ").replace(/\*\*|`/g, "");

// The start of a text, cut between two words where it has spaces.
export function beginning(text, most) {
  if (text.length <= most) return text;
  const cut = text.slice(0, most);
  return `${cut.slice(0, Math.max(cut.lastIndexOf(" "), cut.lastIndexOf("\n"), most - 40)).trimEnd()}…`;
}

// A name for a row. Earlier work can be named by all of its request, which is
// Markdown of any length.
export const rowName = text => beginning(withoutMarks(text.replace(/```\w*/g, " "))
  .replace(/(^|\s)#{1,6}\s+/g, " ").replace(/\s+/g, " ").trim(), 120);
