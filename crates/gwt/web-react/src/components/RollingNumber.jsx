import { useState } from "react";
import { mayShowChange } from "../hosts/motion.js";

// A number whose changed digits roll over, up for more and down for less. It is
// plain text before and after, and the text is right from the first moment.
export function RollingNumber({ value }) {
  const text = String(value);
  const [shown, setShown] = useState({ text, was: null });
  if (shown.text !== text) setShown({ text, was: mayShowChange(globalThis.window) ? shown.text : null });
  if (shown.was === null || shown.text !== text) return text;
  // A number that got longer or shorter rolls as a whole.
  const [now, before] = shown.was.length === text.length ? [[...text], [...shown.was]] : [[text], [shown.was]];
  const last = now.findLastIndex((digit, index) => digit !== before[index]);
  const rest = event => { if (event.animationName === "roll-in") setShown({ text, was: null }); };
  return (
    <span className="rolling" data-roll={parseFloat(text) < parseFloat(shown.was) ? "down" : "up"}>
      {now.map((digit, index) => digit === before[index] ? <span key={index}>{digit}</span>
        : <span key={`${index}:${text}`} className="rolling__digit" data-was={before[index]} onAnimationEnd={index === last ? rest : undefined}>{digit}</span>)}
    </span>
  );
}
