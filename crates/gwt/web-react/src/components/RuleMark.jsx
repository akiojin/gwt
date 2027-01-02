import { PixelIcon } from "./Pixel.jsx";
import { say } from "../../../web/say.js";

// The kinds of a rule about what AI may do (pm-agent FR-3431-R9), wherever one
// shows: the shape says it, the colour repeats it.
const SHAPES = { never: "never", ask_first: "ask", go_ahead: "ahead" };

/** The strictest first: where two rules fit one step, the earlier one decides. */
export const RULE_KINDS = ["never", "ask_first", "go_ahead"];

export const RULE_WORDS = {
  never: { title: say`Never`, says: say`AI does not do these, and looks for no way around them.` },
  ask_first: { title: say`Ask first`, says: say`AI leaves the step undone until you answer.` },
  go_ahead: { title: say`Go ahead`, says: say`AI does these without asking and tells you afterwards. Never, Ask first and what gwt itself asks you to approve win over it.` },
};

export function RuleMark({ kind }) {
  return <span className="rule-mark" data-rule={kind}><PixelIcon name={SHAPES[kind]} /></span>;
}

/** What gwt keeps from happening by itself, whoever tries, or does no longer. */
export function RuleStops({ words, freed = false }) {
  return words.length ? <p className="rule-stops">{freed ? say`gwt no longer stops AI before it can: ${words.join(", ")}` : say`gwt stops AI before it can: ${words.join(", ")}`}</p> : null;
}
