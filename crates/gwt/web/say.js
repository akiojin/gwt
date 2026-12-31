// The words of gwt's own screens (SPEC screen-languages). The English sentence
// is the key, so a sentence without a translation reads in English. `words.js`
// comes before every module and holds the words of the language gwt shows; in
// English it holds none.
//
//   say`Open ${name}`         a sentence of this page
//   say`Theme##screen`        the same English word with another meaning
//   said(message)             a sentence that gwt itself sent in English
//
// What a person or an agent wrote goes through neither.

const SLOT = /\{(\d+)(!?)\}/;
const CONTEXT = /##[^#]*$/;
const MOST_KNOWN = 4_000;

/** `["Open ", 0, " now"]`: the text around the slots, and which slot it is. */
const partsOf = text => text.split(SLOT).reduce((parts, piece, index, pieces) => {
  if (index % 3 === 0) parts.push(piece);
  if (index % 3 === 1) parts.push({ slot: Number(piece), own: pieces[index + 1] === "!" });
  return parts;
}, []);
const escaped = text => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
const letters = text => (text.match(/\p{L}/gu) || []).length;

export function createWords({ lang = "en", words = {} } = {}) {
  const has = key => Object.hasOwn(words, key);
  const plans = new WeakMap();
  const known = new Map();
  let patterns = null;

  const planOf = strings => {
    let plan = plans.get(strings);
    if (!plan) {
      const key = strings.reduce((text, piece, index) => `${text}{${index - 1}}${piece}`);
      plan = partsOf(has(key) ? words[key] : key.replace(CONTEXT, ""));
      plans.set(strings, plan);
    }
    return plan;
  };

  // A value that is an element makes the sentence a list of children.
  function say(strings, ...values) {
    const pieces = planOf(strings).map(part => typeof part === "string" ? part
      : part.own ? said(values[part.slot]) : values[part.slot]);
    return values.some(value => value !== null && typeof value === "object") ? pieces.filter(piece => piece !== "") : pieces.map(String).join("");
  }

  const matchers = () => patterns ??= Object.keys(words).filter(key => SLOT.test(key)).map(key => {
    const parts = partsOf(key.replace(CONTEXT, "")), texts = parts.filter(part => typeof part === "string");
    return {
      key, count: letters(texts.join("")),
      // The longest piece says at once that most sentences are another one.
      hint: texts.reduce((longest, text) => text.length > longest.length ? text : longest, ""),
      slots: parts.filter(part => typeof part !== "string").map(part => part.slot),
      form: new RegExp(`^${parts.map(part => typeof part === "string" ? escaped(part) : "(.+?)").join("")}$`, "s"),
    };
    // A key that is nearly all slots would fit what a person wrote.
  }).filter(({ count }) => count >= 5).sort((left, right) => right.count - left.count);

  function sentence(text) {
    if (has(text)) return words[text];
    for (const { key, hint, slots, form } of matchers()) {
      const found = text.includes(hint) && form.exec(text);
      if (!found) continue;
      const values = [];
      slots.forEach((slot, index) => { values[slot] = found[index + 1]; });
      return partsOf(words[key]).map(part => typeof part === "string" ? part : part.own ? said(values[part.slot]) : values[part.slot]).join("");
    }
    return null;
  }

  // Several sentences of gwt in one text: as many as are known, from the start.
  function sentences(text) {
    const pieces = text.split(/(?<=[.!?…])( |\n+)/);
    if (pieces.length < 3) return null;
    const first = sentence(pieces[0]);
    if (first === null) return null;
    return pieces.slice(1).reduce((read, piece, index) => {
      if (index % 2 === 0) return { ...read, gap: piece };
      const next = sentence(piece);
      // Japanese and Chinese set no space after their own full stop.
      const gap = read.gap === " " && next !== null && read.translated ? "" : read.gap;
      return { text: read.text + gap + (next ?? piece), gap: "", translated: next !== null };
    }, { text: first, gap: "", translated: true }).text;
  }

  function said(text) {
    if (lang === "en" || typeof text !== "string" || !text) return text;
    let answer = known.get(text);
    if (answer === undefined) {
      answer = sentence(text) ?? sentences(text) ?? text;
      if (known.size >= MOST_KNOWN) known.clear();
      known.set(text, answer);
    }
    return answer;
  }

  return { lang, say, said };
}

export const { lang, say, said } = createWords(globalThis.gwtWords);
/** For `Intl`: how this page writes dates and short numbers. */
export const locale = lang === "en" ? "en-US" : lang;
