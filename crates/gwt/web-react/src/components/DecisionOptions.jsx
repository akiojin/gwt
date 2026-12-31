import { say } from "../../../web/say.js";

// The answers a question offers, each with what it changes when that is known.
// The question's own screen, the chat with the PM and a task's chat share it.
const RECOMMENDED = say`Recommended`;

export function DecisionOptions({ options, busy, onAnswer }) {
  if (!options.length) return null;
  return (
    <div className="need-options" data-explained={options.some(option => option.effect) || undefined}>
      {options.map((option, index) => (
        <button type="button" className="wizard-button" key={index} data-home-option={index} disabled={busy} aria-label={option.label}
          aria-description={option.recommended && option.effect ? say`Recommended. ${option.effect}` : option.recommended ? RECOMMENDED : option.effect || undefined}
          onClick={() => onAnswer(index)}>
          <span>{option.label}{option.recommended ? <small>{RECOMMENDED}</small> : null}</span>
          {option.effect ? <small>{option.effect}</small> : null}
        </button>
      ))}
    </div>
  );
}
