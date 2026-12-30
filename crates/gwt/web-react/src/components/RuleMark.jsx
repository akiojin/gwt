import { say } from "../../../web/say.js";

// The kinds of a rule about what AI may do (pm-agent FR-3431-R9), wherever one
// shows: the shape says it, the colour repeats it.
const line = { fill: "none", stroke: "currentColor", strokeWidth: 1.6, strokeLinecap: "round", strokeLinejoin: "round" };

const SHAPES = {
  never: <><circle {...line} cx="8" cy="8" r="6" /><path {...line} d="M3.8 3.8l8.4 8.4" /></>,
  ask_first: <><path {...line} d="M8 2.4c3.4 0 6 2.2 6 5.1s-2.6 5.1-6 5.1c-.7 0-1.4-.1-2-.3L2.9 13.6l.9-2.6C2.7 10.1 2 8.9 2 7.5c0-2.9 2.6-5.1 6-5.1z" /><path {...line} d="M8 5.2v2.9m0 1.8v.1" /></>,
  go_ahead: <path {...line} d="M3 4l4 4-4 4m5.5-8l4 4-4 4" />,
};

/** The strictest first: where two rules fit one step, the earlier one decides. */
export const RULE_KINDS = ["never", "ask_first", "go_ahead"];

export const RULE_WORDS = {
  never: { title: say`Never`, says: say`AI does not do these, and looks for no way around them.` },
  ask_first: { title: say`Ask first`, says: say`AI leaves the step undone until you answer.` },
  go_ahead: { title: say`Go ahead`, says: say`AI does these without asking and tells you afterwards. Never, Ask first and what gwt itself asks you to approve win over it.` },
};

export function RuleMark({ kind }) {
  return <span className="rule-mark" data-rule={kind}><svg viewBox="0 0 16 16" aria-hidden="true" focusable="false">{SHAPES[kind]}</svg></span>;
}

/** What gwt keeps from happening by itself, whoever tries, or does no longer. */
export function RuleStops({ words, freed = false }) {
  return words.length ? <p className="rule-stops">{freed ? say`gwt no longer stops AI before it can: ${words.join(", ")}` : say`gwt stops AI before it can: ${words.join(", ")}`}</p> : null;
}
