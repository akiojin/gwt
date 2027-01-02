// The quotes that came back into the box with a message that did not go, and the
// project each is from (pm-conversation-home FR-046). A quote is known by where
// it stands, not by its words: it can be changed, and a line of the person's own
// can look like one. `spots` are those in the box now. `known` are the lines with
// one that came back or were cut, so that one that is put back is found again.

export const NO_QUOTES = Object.freeze({ text: "", spots: [], known: [] });

const QUOTE = /^> .*\S.*$/gm;
const LINE = /^.+$/gm;
const isQuote = words => /> +\S/.test(words);

// What changed between two texts, as one piece: `from` to `end` of the old one,
// longer by `more` in the new one. Where it could stand in two places, as when
// one of two lines that begin alike goes, it is a whole line that changed.
function changeOf(old, text) {
  const most = Math.min(old.length, text.length), more = text.length - old.length;
  let from = 0, after = 0;
  while (from < most && old[from] === text[from]) from += 1;
  while (after < most - from && old[old.length - 1 - after] === text[text.length - 1 - after]) after += 1;
  const end = old.length - after;
  const longer = more > 0 ? text : old, size = Math.abs(more);
  if (from === (more > 0 ? end : end + more)) {
    for (let at = from; at >= 0 && (at === from || longer[at] === longer[at + size]); at -= 1) {
      if (at === 0 || longer[at - 1] === "\n") return { from: at, end: at + end - from, more };
    }
  }
  return { from, end, more };
}

// The same quotes after the box was edited, by hand or not.
export function followQuotes(quotes, text) {
  if (text === quotes.text || !quotes.known.length) return quotes;
  const { from, end, more } = changeOf(quotes.text, text);
  const spots = [], known = [...quotes.known];
  for (const spot of quotes.spots) {
    const isBefore = spot.to <= from, isAfter = spot.from >= end;
    const start = isBefore || spot.from < from ? spot.from : isAfter ? spot.from + more : end + more;
    const stop = isBefore ? spot.to : isAfter || spot.to > end ? spot.to + more : from;
    if (isQuote(text.slice(start, Math.max(start, stop)))) spots.push({ ...spot, from: start, to: stop });
    else if (from <= spot.from && end >= spot.to) {
      // Gone at once, as when it is cut. What is taken out letter by letter
      // leaves nothing that a line of the person's own could be taken for.
      for (const { 0: words, index } of quotes.text.matchAll(LINE)) {
        if (index < spot.to && index + words.length > spot.from && isQuote(words)) known.push({ projectKey: spot.projectKey, words });
      }
    }
  }
  for (const { 0: words, index } of text.matchAll(LINE)) {
    const again = known.findLast(one => one.words === words);
    if (again && !spots.some(spot => spot.from < index + words.length && spot.to > index)) {
      spots.push({ projectKey: again.projectKey, from: index, to: index + words.length });
    }
  }
  return { text, spots, known };
}

// `words` of a message for `projectKey` are added at the end of the box, which
// has `text` then.
export function addQuotes(quotes, text, words, projectKey) {
  const start = text.length - words.length;
  const added = [...words.matchAll(QUOTE)].map(({ 0: line, index }) => ({ projectKey, words: line, from: start + index, to: start + index + line.length }));
  return {
    text,
    spots: [...quotes.spots, ...added.map(({ from, to }) => ({ projectKey, from, to }))],
    known: [...quotes.known, ...added.map(({ words: line }) => ({ projectKey, words: line }))],
  };
}
