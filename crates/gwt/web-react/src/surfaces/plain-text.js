// The words of a Markdown source, without its marks.
export const withoutMarks = text => text
  .replace(/^#+\s+/gm, "").replace(/^(\s*)[-*]\s+/gm, "$1• ").replace(/\*\*|`/g, "");
