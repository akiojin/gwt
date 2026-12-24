// terminal-emulation FR-008 / FR-009: addresses in a terminal's output open
// with Ctrl+click (Command+click on a Mac). A plain click stays the
// terminal's own, so selecting text or a program's mouse input is not taken.

const ADDRESS = /https?:\/\/[^\s"'<>`{}|\\^\u3000-\u303f\uff00-\uffef]+/g;
const PAIRS = { ")": "(", "]": "[" };

// A sentence's own full stop or closing bracket is not part of the address.
function trimmed(address) {
  let end = address.length;
  while (end > 0) {
    const last = address[end - 1];
    if (/[.,;:!?*_]/.test(last)) { end -= 1; continue; }
    const open = PAIRS[last], body = address.slice(0, end);
    if (open && body.split(last).length > body.split(open).length) { end -= 1; continue; }
    break;
  }
  return address.slice(0, end);
}

export function findAddresses(text) {
  return [...String(text).matchAll(ADDRESS)].flatMap(match => {
    const address = trimmed(match[0]);
    try {
      const { protocol, hostname } = new URL(address);
      return hostname && /^https?:$/.test(protocol) ? [{ address, index: match.index }] : [];
    } catch (_error) { return []; }
  });
}

export function opensLink(event) {
  return Boolean(event && (event.ctrlKey || event.metaKey));
}

// One entry per character, with the cell it stands in: wide characters take
// two cells, and a long address can run over several rows.
function characters(buffer, row) {
  let first = row;
  while (first > 0 && buffer.getLine(first)?.isWrapped) first -= 1;
  const cells = [];
  for (let y = first; ; y += 1) {
    const line = buffer.getLine(y);
    if (!line || (y > first && !line.isWrapped)) return cells;
    for (let x = 0; x < line.length; x += 1) {
      const cell = line.getCell(x);
      if (!cell || cell.getWidth() === 0) continue;
      const value = cell.getChars() || " ";
      for (let index = 0; index < value.length; index += 1) cells.push({ value: value[index], x, y });
    }
  }
}

// Asked by the terminal only for the row under the pointer.
export function createTerminalLinkProvider(terminal, open) {
  return {
    provideLinks(lineNumber, callback) {
      const cells = characters(terminal.buffer.active, lineNumber - 1);
      const links = findAddresses(cells.map(cell => cell.value).join("")).map(({ address, index }) => {
        const start = cells[index], end = cells[index + address.length - 1];
        return {
          text: address,
          range: { start: { x: start.x + 1, y: start.y + 1 }, end: { x: end.x + 1, y: end.y + 1 } },
          activate: event => { if (opensLink(event)) open(address); },
        };
      }).filter(link => link.range.start.y <= lineNumber && link.range.end.y >= lineNumber);
      callback(links.length ? links : undefined);
    },
  };
}
