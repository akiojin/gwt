// A reply to something that was said to or by the Project Manager carries the
// words it answers as a quote in front (pm-conversation-home FR-011, FR-013,
// FR-046). The PM reads which message is meant, and the chat finds that message
// again after a reload: the quote is all that is kept. The computer and the
// phone both read and write it here.
//
// The PM's words stand alone: `> words`. Those of the person say so, and where
// the same words were said twice the time tells which: `> **Me, time:** words`.

const QUOTE_LENGTH = 200;
const TIME_UNKNOWN = "time unknown";

// The same message always gives the same quote.
export function quoteOf(text) {
  const words = String(text ?? "").replace(/[#*`|]/g, "").replace(/\s+/g, " ").trim();
  // Not in the middle of a sign of two halves: half a one is no text.
  return words.length > QUOTE_LENGTH ? `${words.slice(0, QUOTE_LENGTH - 1).replace(/[\uD800-\uDBFF]$/, "").trimEnd()}…` : words;
}

export const withQuote = (quote, text) => (quote ? `> ${quote}\n\n${text}` : text);

export function splitQuote(text) {
  const [, quote, rest] = /^> ([^\n]+)\n\n([\s\S]*)$/.exec(text ?? "") ?? [];
  return quote ? { quote, text: rest } : { quote: "", text };
}

// Whose words a quote has, and when they were said. `quoteOf` leaves no `*` in
// the words, so no message can look like this by itself.
function readQuote(quote) {
  const [, who, at, words] = /^\*\*(You|Me)(?:, ([^*]+))?:\*\* (.*)$/.exec(quote) ?? [];
  return who ? { isNamed: true, mine: who === "Me", at, words } : { isNamed: false, mine: false, words: quote };
}

// A reply that is only files has nothing behind its quote. A line of the
// person's own can look like that, so somebody has to have said what it quotes.
function splitReply(text, hasFiles, isSaid) {
  const reply = splitQuote(text);
  if (reply.quote || !hasFiles) return reply;
  const alone = splitQuote(`${text ?? ""}\n\n`), quote = alone.quote && readQuote(alone.quote);
  return quote && (quote.isNamed || isSaid(quote)) ? alone : reply;
}

const secondOf = at => {
  const time = Date.parse(at ?? "");
  return Number.isNaN(time) ? TIME_UNKNOWN : new Date(time).toISOString();
};

// One chat from its beginning: what each message says without its quote, and
// the message that quote means. Every message of the chat has to be in
// `messages`, also those nobody can reply to: { id, mine, text, files, at }.
// `isNamed` is false for words in front that nobody here said: the person can
// have typed them.
export function readReplies(messages) {
  const said = new Map();
  const keyOf = ({ mine, words }) => `${mine}:${words}`;
  const read = messages.map(({ id, mine, text, files = [], at }) => {
    const { quote: line, text: own } = mine ? splitReply(text, files.length > 0, quote => said.has(keyOf(quote))) : { quote: "", text };
    const quote = line ? readQuote(line) : null;
    const before = quote ? said.get(keyOf(quote)) ?? [] : [];
    // Two that fit as well lead nowhere rather than to the wrong one.
    const fits = quote?.at ? before.filter(one => one.at === quote.at) : before.slice(-1);
    const one = { id, mine, words: quoteOf(own) || quoteOf(files.join(", ")), at: secondOf(at) };
    if (said.has(keyOf(one))) said.get(keyOf(one)).push(one);
    else said.set(keyOf(one), [one]);
    return { one, text: own, quote: quote && { id: fits.length === 1 ? fits[0].id : null, isNamed: quote.isNamed || fits.length > 0, mine: quote.mine, text: quote.words, line } };
  });
  return read.map(({ one, text, quote }) => {
    const { mine, words, at } = one, isTwice = said.get(keyOf(one)).length > 1;
    const name = [mine ? "Me" : isTwice && "You", isTwice && at].filter(Boolean).join(", ");
    return { text, quote, cite: words && { mine, words, line: name ? `**${name}:** ${words}` : words } };
  });
}

// Every quote, and every line of the person's own like one, anywhere.
export const quotesIn = text => text.match(/^> .*$/gm) ?? [];
export const hasQuote = text => quotesIn(text).length > 0;

export const BOX_IS_TAKEN = "Send or clear your current message and reply first.";

// What goes back into the box of a message that did not go: its words, and what
// the box answers then. `reply` is that, and the words alone, when the chat
// knows what the message answers. In the box are `draft` and what it answers
// already: `isAnswer` for a question, `replyTo` for a message.
//
// A quote is for the words right below it, and one text has room for one on
// top. So below other words a message keeps its own quote. It stays where it is
// (null) when it would come right under another quote or in place of one. With a
// quote anywhere, it also does not go with what is for another PM (`isElsewhere`). A line in front that nobody here
// said can be a quote or the person's own: it counts as one, and stays.
export function putBack({ text, reply, draft, isAnswer = false, isElsewhere = false, replyTo }) {
  const isBelow = isAnswer || draft.trim() !== "";
  const isQuoting = Boolean(splitQuote(`${text}\n\n`).quote);
  if (isQuoting && (isBelow ? /(?:^|\n)> [^\n]*\s*$/.test(draft) : replyTo)) return null;
  if (isElsewhere && (isBelow || replyTo) && hasQuote(text)) return null;
  return !isBelow && reply ? reply : { text, replyTo };
}
