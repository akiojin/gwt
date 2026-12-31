// The words of gwt's own screens (SPEC screen-languages). The English sentence
// is the key, so a sentence without a translation reads in English. `words.js`
// comes before every module and holds the words of the language gwt shows:
// `words` for the sentences of the pages, `sent` for those of gwt's Rust side.
// In English it holds none.
//
//   say`Open ${name}`         a sentence of this page
//   say`Theme##screen`        the same English word with another meaning
//   said(message)             a sentence that gwt itself sent in English
//
// What a person or an agent wrote goes through neither.

const SLOT = /\{(\d+)(!?)\}/;
const CONTEXT = /##[^#]*$/;
const MOST_KNOWN = 4_000;
// A form with fewer letters fits only numbers: "{0} days" is not "Two sunny days".
const FEW = 8;

/** `["Open ", 0, " now"]`: the text around the slots, and which slot it is. */
const partsOf = text => text.split(SLOT).reduce((parts, piece, index, pieces) => {
  if (index % 3 === 0) parts.push(piece);
  if (index % 3 === 1) parts.push({ slot: Number(piece), own: pieces[index + 1] === "!" });
  return parts;
}, []);
const escaped = text => text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
const letters = text => (text.match(/\p{L}/gu) || []).length;

export function createWords({ lang = "en", words = {}, sent = {} } = {}) {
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

  // Only a sentence that gwt sends is known by its form. A page has short ones,
  // like "Open {0}", which would fit half of another sentence.
  const matchers = () => patterns ??= Object.keys(sent).filter(key => SLOT.test(key)).map(key => {
    const parts = partsOf(key.replace(CONTEXT, "")), texts = parts.filter(part => typeof part === "string");
    const count = letters(texts.join(""));
    return {
      key, count,
      // The longest piece says at once that most sentences are another one.
      hint: texts.reduce((longest, text) => text.length > longest.length ? text : longest, ""),
      slots: parts.filter(part => typeof part !== "string").map(part => part.slot),
      form: new RegExp(`^${parts.map(part => typeof part === "string" ? escaped(part) : count < FEW ? "([\\d.,]+)" : "(.+?)").join("")}$`, "s"),
    };
  }).sort((left, right) => right.count - left.count);

  function sentence(text) {
    if (Object.hasOwn(sent, text)) return sent[text];
    // One word could be a name that a person gave, so only what gwt sends counts.
    if (/\s/.test(text) && has(text)) return words[text];
    for (const { key, hint, slots, form } of matchers()) {
      const found = text.includes(hint) && form.exec(text);
      if (!found) continue;
      const values = [];
      slots.forEach((slot, index) => { values[slot] = found[index + 1]; });
      return partsOf(sent[key]).map(part => typeof part === "string" ? part : part.own ? said(values[part.slot]) : values[part.slot]).join("");
    }
    return null;
  }

  // Several sentences of gwt in one text. `all` says whether each is known.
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
      return { text: read.text + gap + (next ?? piece), gap: "", translated: next !== null, all: read.all && next !== null };
    }, { text: first, gap: "", translated: true, all: true });
  }

  // The last value of a form would take every sentence after it, so the text is
  // read as one form only when its sentences are not all known by themselves.
  function look(text) {
    const parts = sentences(text);
    return parts?.all ? parts.text : sentence(text) ?? parts?.text ?? text;
  }

  function said(text) {
    if (lang === "en" || typeof text !== "string" || !text) return text;
    let answer = known.get(text);
    if (answer === undefined) {
      answer = look(text);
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
