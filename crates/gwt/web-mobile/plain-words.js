// The marks in what a PM wrote, as nodes of the same kind as gwt's own tree
// (markdown-tree.js). A question comes as plain text, and an earlier gwt sends
// everything so. Only what a PM uses is known here; the rest stays as it is.

const MARKS = /`([^`\n]+)`|\*\*([^*\n]+)\*\*|\[([^[\]\n]+)\]\((https?:\/\/[^\s()]+(?:\([^\s()]*\)[^\s()]*)*)\)/g;

/// One line of words.
export function wordsOf(text) {
  const nodes = [];
  let end = 0;
  const plain = until => {
    if (until > end) nodes.push({ type: "text", text: text.slice(end, until) });
  };
  for (const { 0: whole, 1: code, 2: weight, 3: name, 4: href, index } of text.matchAll(MARKS)) {
    plain(index);
    if (code) nodes.push({ type: "code", text: code });
    else if (weight) nodes.push({ type: "strong", children: wordsOf(weight) });
    else nodes.push({ type: "link", href, children: wordsOf(name) });
    end = index + whole.length;
  }
  plain(text.length);
  return nodes;
}

const RULER = /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/;
const ITEM = /^\s*(?:[-*+]|(\d{1,9})[.)])\s+(.*)$/;
const cellsOf = line => line.trim().replace(/^\||\|$/g, "").split("|").map(cell => wordsOf(cell.trim()));

export function treeOf(text) {
  const blocks = [];
  const lines = text.split("\n");
  // The block that the next line can go on with.
  let open = null;
  const begin = block => {
    blocks.push(block);
    open = block;
  };
  for (let at = 0; at < lines.length; at += 1) {
    const line = lines[at];
    const [, language] = line.match(/^\s*```([^`\s]*)[^`]*$/) ?? [];
    const [, marks, title] = line.match(/^(#{1,6})\s+(.*)$/) ?? [];
    const [item, number, words] = line.match(ITEM) ?? [];
    if (language !== undefined) {
      const close = lines.findIndex((other, index) => index > at && /^\s*```\s*$/.test(other));
      const until = close < 0 ? lines.length : close;
      blocks.push({ type: "code_block", ...(language && { language }), text: lines.slice(at + 1, until).join("\n") });
      open = null;
      at = until;
    } else if (!line.trim()) open = null;
    else if (marks) {
      blocks.push({ type: "heading", level: marks.length, children: wordsOf(title) });
      open = null;
    } else if (line.includes("|") && lines[at + 1]?.includes("|") && RULER.test(lines[at + 1])) {
      begin({ type: "table", head: cellsOf(line), rows: [] });
      at += 1;
    } else if (open?.type === "table" && line.includes("|")) open.rows.push(cellsOf(line));
    else if (item) {
      const ordered = number !== undefined;
      if (open?.type !== "list" || open.ordered !== ordered) {
        begin({ type: "list", ordered, ...(ordered && number !== "1" && { start: Number(number) }), items: [] });
      }
      open.items.push({ children: [{ type: "paragraph", children: wordsOf(words) }] });
    } else {
      const last = open?.type === "list" ? open.items.at(-1).children[0] : open?.type === "paragraph" ? open : null;
      if (last) last.children.push({ type: "soft_break" }, ...wordsOf(line.trim()));
      else begin({ type: "paragraph", children: wordsOf(line) });
    }
  }
  return blocks;
}
