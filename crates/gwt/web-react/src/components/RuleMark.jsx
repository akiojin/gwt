import { PixelIcon } from "./Pixel.jsx";

// The kinds of a rule about what AI may do (pm-agent FR-3431-R9), wherever one
// shows: the shape says it, the colour repeats it.
const SHAPES = { never: "never", ask_first: "ask", go_ahead: "ahead" };

/** The strictest first: where two rules fit one step, the earlier one decides. */
export const RULE_KINDS = ["never", "ask_first", "go_ahead"];

export const RULE_WORDS = {
  never: { title: "Never", says: "AI does not do these, and looks for no way around them." },
  ask_first: { title: "Ask first", says: "AI leaves the step undone until you answer." },
  go_ahead: { title: "Go ahead", says: "AI does these without asking and tells you afterwards. Never, Ask first and what gwt itself asks you to approve win over it." },
};

export function RuleMark({ kind }) {
  return <span className="rule-mark" data-rule={kind}><PixelIcon name={SHAPES[kind]} /></span>;
}

/** What gwt keeps from happening by itself, whoever tries, or does no longer. */
export function RuleStops({ words, freed = false }) {
  return words.length ? <p className="rule-stops">{freed ? "gwt no longer stops AI before it can: " : "gwt stops AI before it can: "}{words.join(", ")}</p> : null;
}
