// Pictures made of dots, 2px each: digits and a few fixed words, and the marks
// of a task. The text itself stays for a screen reader.
const GLYPHS = {
  0: "01110 10001 10011 10101 11001 10001 01110", 1: "00100 01100 00100 00100 00100 00100 01110", 2: "01110 10001 00001 00110 01000 10000 11111",
  3: "11110 00001 00001 01110 00001 00001 11110", 4: "00010 00110 01010 10010 11111 00010 00010", 5: "11111 10000 11110 00001 00001 10001 01110",
  6: "01110 10000 10000 11110 10001 10001 01110", 7: "11111 00001 00010 00100 01000 01000 01000", 8: "01110 10001 10001 01110 10001 10001 01110",
  9: "01110 10001 10001 01111 00001 00001 01110", "%": "11001 11010 00010 00100 01000 01011 10011", "/": "00001 00001 00010 00100 01000 10000 10000",
  G: "01110 10001 10000 10111 10001 10001 01111", W: "10001 10001 10001 10101 10101 11011 10001", T: "11111 00100 00100 00100 00100 00100 00100",
  H: "10001 10001 10001 11111 10001 10001 10001", O: "01110 10001 10001 10001 10001 10001 01110", M: "10001 11011 10101 10101 10001 10001 10001",
  g: "00000 01111 10001 10001 01111 00001 01110", w: "00000 10001 10001 10101 10101 01010 00000", t: "0100 1111 0100 0100 0101 0010 0000",
  E: "11111 10000 10000 11110 10000 10000 11111", " ": "000 000 000 000 000 000 000",
};
const cellsOf = rows => rows.flatMap((row, y) => [...row].flatMap((dot, x) => dot === "1" ? [`M${x} ${y}h1v1h-1z`] : [])).join("");

export function PixelText({ children, dot = 2 }) {
  const text = String(children);
  let width = 0;
  const parts = [...text].map((letter, index) => {
    const rows = (GLYPHS[letter] ?? GLYPHS[letter.toUpperCase()] ?? GLYPHS[" "]).split(" "), at = width;
    width += rows[0].length + 1;
    return <path key={index} d={cellsOf(rows)} transform={`translate(${at} 0)`} />;
  });
  return <span className="px-text"><svg viewBox={`0 0 ${width - 1} 7`} width={(width - 1) * dot} height={7 * dot} shapeRendering="crispEdges" aria-hidden="true">{parts}</svg><span className="px-text__said">{children}</span></span>;
}

// How many of a few are done or in use, one cell each. More than a glance can
// count become ten, where the last is full only at the end. The number always
// stands beside it.
const COUNTED = 12, PARTS = 10;
export function Cells({ full, of, severity }) {
  const many = of > COUNTED, cells = many ? PARTS : of;
  const filled = !many ? full : full >= of ? PARTS : Math.min(PARTS - 1, Math.ceil(full / of * PARTS));
  return <span className="cells" data-severity={severity} aria-hidden="true">{Array.from({ length: cells }, (_, index) => <i key={index} data-full={index < filled || undefined} />)}</span>;
}

// The signs and tools of a building site: a sign with a mark that asks, boards
// nailed across, a hammer, a barrier, a pile of timber, an empty plot, a glass to
// look through, and a house.
const MARKS = {
  waiting: "11111111 11100111 11100111 11111111 11100111 11111111 00011000 00011000",
  error: "11000011 11100111 01111110 00111100 00111100 01111110 11100111 11000011",
  running: "00011000 00111100 01111000 11110000 11011000 00001100 00000110 00000011",
  stopped: "00000000 11111111 10110111 11101101 11111111 01000010 01000010 11100111",
  queued: "00011000 00111100 00111100 00011000 01100110 11111111 11111111 01100110",
  idle: "11000011 10000001 00000000 00000000 00000000 00000000 10000001 11000011",
  checking: "00111000 01000100 10000010 10000010 01000100 00111110 00000111 00000011",
  done: "00011000 00111100 01111110 11111111 01111110 01100110 01100110 01100110",
};
export const hasMark = state => Object.hasOwn(MARKS, state ?? "");
export const PixelMark = ({ state, ref }) => <svg className="px-mark" ref={ref} viewBox="0 0 8 8" shapeRendering="crispEdges" aria-hidden="true" focusable="false"><path d={cellsOf(MARKS[state].split(" "))} /></svg>;
