// A reply to something the Project Manager said (pm-conversation-home FR-011,
// FR-013) carries the words it answers as a quote in front. The PM reads which
// message is meant, and the chat finds that message again after a reload: the
// quote is all that is kept.

const QUOTE_LENGTH = 200;

// The same message always gives the same quote.
export function quoteOf(text) {
  const words = String(text ?? "").replace(/[#*`|]/g, "").replace(/\s+/g, " ").trim();
  return words.length > QUOTE_LENGTH ? `${words.slice(0, QUOTE_LENGTH - 1).trimEnd()}…` : words;
}

export const withQuote = (quote, text) => (quote ? `> ${quote}\n\n${text}` : text);

export function splitQuote(text) {
  const [, quote, rest] = /^> ([^\n]+)\n\n([\s\S]*)$/.exec(text ?? "") ?? [];
  return quote ? { quote, text: rest } : { quote: "", text };
}

// Set each written reply apart from what it quotes, and name the message.
export function withReplies(topics) {
  const said = new Map();
  return topics.map(topic => {
    if (topic.kind === "pm-message") said.set(quoteOf(topic.lines?.join(" ")), topic.id);
    if (topic.kind !== "message" || topic.author) return topic;
    const { quote, text } = splitQuote(topic.lines[0] ?? "");
    return quote ? { ...topic, lines: [text].filter(Boolean), quote: { text: quote, id: said.get(quote) ?? null } } : topic;
  });
}
