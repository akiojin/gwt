// What the sign-in of a tool says, for a phone (mobile-remote-access FR-073).
// A terminal of 80 columns can neither be read nor typed into there, so the
// page shows the text of one that nobody sees, with its links and its code.

// The text of an xterm buffer. Lines that the terminal broke are one again.
export function terminalText(buffer) {
  const lines = [];
  for (let index = 0; index < buffer.length; index += 1) {
    const line = buffer.getLine(index);
    const text = line.translateToString(true);
    if (line.isWrapped && lines.length) lines[lines.length - 1] += text;
    else lines.push(text);
  }
  return lines.join("\n").replace(/[ \t]+$/gm, "").replace(/\n{3,}/g, "\n\n").trim();
}

const ADDRESS = /https:\/\/[^\s"'<>│|]+/g;
// A device code as the makers write it: two groups of letters and digits.
const CODE = /(?<![\w-])[A-Z0-9]{4}-[A-Z0-9]{4,5}(?![\w-])/;

// The parts to draw, and what a person needs of them: the pages to open, the
// first one first, and the code to enter there. `typed` is what the person
// sent, which some tools print again.
export function readLogin(text, typed = []) {
  const shown = typed.reduce((all, words) => all.replaceAll(words, "••••"), text || "");
  const parts = [];
  const links = [];
  let at = 0;
  for (const found of shown.matchAll(ADDRESS)) {
    const href = found[0].replace(/[).,;:\]]+$/, "");
    if (!URL.canParse(href)) continue;
    const { host } = new URL(href);
    parts.push({ text: shown.slice(at, found.index) }, { text: href.length > 60 ? `${host}/…` : href, href });
    at = found.index + href.length;
    if (!links.some(link => link.href === href)) links.push({ href, host });
  }
  parts.push({ text: shown.slice(at) });
  const code = parts.filter(part => !part.href).map(part => part.text.match(CODE)?.[0]).find(Boolean) || null;
  return { parts: parts.filter(part => part.text), links, code };
}
