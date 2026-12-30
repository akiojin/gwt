import { useEffect, useState } from "react";
import { mayShowChange } from "../hosts/motion.js";

// Longer than --motion-roll.
const ROLLED_MS = 400;

// A number whose changed digits roll over, up for more and down for less. It is
// plain text before and after, and the text is right from the first moment.
export function RollingNumber({ value }) {
  const text = String(value);
  const [shown, setShown] = useState({ text, was: null });
  if (shown.text !== text) setShown({ text, was: mayShowChange(globalThis.window) ? shown.text : null });
  // The clock ends it, not the movement: a screen out of sight has none, and
  // would make up for it when the person comes back.
  useEffect(() => {
    if (shown.was === null) return undefined;
    const timer = setTimeout(() => setShown({ text: shown.text, was: null }), ROLLED_MS);
    return () => clearTimeout(timer);
  }, [shown]);
  if (shown.was === null || shown.text !== text) return text;
  // A number that got longer or shorter rolls as a whole.
  const [now, before] = shown.was.length === text.length ? [[...text], [...shown.was]] : [[text], [shown.was]];
  return (
    <span className="rolling" data-roll={parseFloat(text) < parseFloat(shown.was) ? "down" : "up"}>
      {now.map((digit, index) => digit === before[index] ? <span key={index}>{digit}</span>
        : <span key={`${index}:${text}`} className="rolling__digit" data-was={before[index]}>{digit}</span>)}
    </span>
  );
}
