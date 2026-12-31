import { createContext, useContext, useLayoutEffect, useRef, useState } from "react";
import { focusElement } from "../hosts/focus.js";
import { useNativeChange } from "../hosts/useNativeChange.js";
import { chooseLaunchControlKind, reasoningSliderModel } from "./launch-controls.js";
import { say } from "../../../web/say.js";

// The controls of the launch settings. gwt owns every value and answers each
// change with the whole wizard, so a control shows what was just chosen until
// that answer is here. Earlier answers on their way cannot turn it back.
export const LaunchAnswers = createContext(true);

function useChosen(value) {
  const answered = useContext(LaunchAnswers);
  const [chosen, setChosen] = useState(null);
  const over = Boolean(chosen) && answered && !chosen.editing;
  useLayoutEffect(() => { if (over) setChosen(null); }, [over]);
  return [chosen && !over ? chosen.value : value, (next, editing = false) => setChosen(next === null ? null : { value: next, editing })];
}

export function LaunchField({ label, wide = false, className = "", labelRow, children }) {
  const name = <div className="launch-field-label">{label}</div>;
  return (
    <div className={`launch-field${wide ? " wide" : ""}${className ? ` ${className}` : ""}`}>
      {labelRow ? <div className="launch-field-label-row">{name}{labelRow}</div> : name}
      {children}
    </div>
  );
}

const Unavailable = ({ value }) => <option value={value} disabled>{say`${value} · unavailable`}</option>;

// A saved value that is no longer offered stays visible as what it is.
export function LaunchSelect({ label, options = [], value, onChange, wide, emptyLabel = say`Unavailable`, children }) {
  const [shown, choose] = useChosen(value);
  const known = options.some(option => option.value === shown);
  return (
    <LaunchField label={label} wide={wide}>
      <select className="launch-select" aria-label={label} disabled={!options.length} value={known || shown ? shown : options[0]?.value ?? ""}
        onChange={event => { choose(event.target.value); onChange(event.target.value); }}>
        {!known && shown ? <Unavailable value={shown} /> : null}
        {options.length ? options.map(option => <option key={option.value} value={option.value} disabled={Boolean(option.disabled)}>{option.label}</option>)
          : <option value="">{emptyLabel}</option>}
      </select>
      {children}
    </LaunchField>
  );
}

function LaunchSegments({ label, options, value, onChange, wide, children }) {
  const [shown, choose] = useChosen(value);
  const group = useRef(null);
  const at = options.findIndex(option => option.value === shown);
  const commit = option => {
    // Focusable so its state can be read, but never chosen.
    if (option.disabled) return;
    choose(option.value);
    onChange(option.value);
  };
  const onKeyDown = (event, index) => {
    const step = { ArrowLeft: -1, ArrowUp: -1, ArrowRight: 1, ArrowDown: 1 }[event.key];
    if (step) focusElement(group.current.children[(index + step + options.length) % options.length]);
    else if (event.key === "Enter" || event.key === " ") commit(options[index]);
    else return;
    event.preventDefault();
  };
  return (
    <LaunchField label={label} wide={wide}>
      <div ref={group} className="launch-segmented" role="radiogroup" aria-label={label}>
        {/* With no option chosen, the group still has to be reachable by keyboard. */}
        {options.map((option, index) => (
          <button key={option.value} type="button" className="launch-segmented__option" role="radio" data-value={option.value} data-agent-color={option.color || undefined}
            aria-checked={index === at} aria-disabled={option.disabled ? true : undefined} tabIndex={index === Math.max(at, 0) ? 0 : -1}
            onClick={() => commit(option)} onKeyDown={event => onKeyDown(event, index)}>
            {option.color ? <span className="agent-dot" /> : null}{option.label}
          </button>
        ))}
      </div>
      {children}
    </LaunchField>
  );
}

export function LaunchChoice(props) {
  return chooseLaunchControlKind(props.options) === "segmented" ? <LaunchSegments {...props} /> : <LaunchSelect {...props} />;
}

// A real checkbox lies over the drawn track, so that it stays one for keyboards,
// screen readers and tests.
const Switch = ({ checked, label, onChange }) => (
  <span className="launch-toggle__control">
    <input type="checkbox" className="launch-toggle__input" aria-label={label} checked={checked} onChange={event => onChange(event.target.checked)} />
    <span className="launch-toggle__track"><span className="launch-toggle__knob" /></span>
  </span>
);

export function LaunchToggle({ label, copy, checked, onChange, wide }) {
  const [shown, choose] = useChosen(Boolean(checked));
  return (
    <LaunchField label={label} wide={wide}>
      <label className="launch-toggle">
        <Switch checked={shown} label={copy} onChange={next => { choose(next); onChange(next); }} />
        <span className="launch-toggle__copy">{copy}</span>
      </label>
    </LaunchField>
  );
}

// Typing stays here. gwt gets the text once the field is left or Enter is pressed.
function SettledInput({ value, onSettle, ...input }) {
  const [shown, choose] = useChosen(value || "");
  const element = useNativeChange(text => { choose(text); onSettle(text); });
  return <input ref={element} className="launch-input" value={shown} onChange={event => choose(event.target.value, true)}
    onBlur={() => { if (shown === (value || "")) choose(null); }} {...input} />;
}

export function LaunchText({ label, value, placeholder, onChange, wide }) {
  return (
    <LaunchField label={label} wide={wide}>
      <SettledInput type="text" aria-label={label} placeholder={placeholder || undefined} value={value} onSettle={onChange} />
    </LaunchField>
  );
}

// Moving the slider only shows the step. The step is chosen once it is let go,
// or with each key.
export function LaunchReasoning({ label, options, value, onChange }) {
  const [shown, choose] = useChosen(value);
  const { stops, autoOption, hasAuto, isAuto, ordinalIndex, activeDescription } = reasoningSliderModel(options, shown);
  const settle = next => { choose(next); onChange(next); };
  const range = useNativeChange(index => { const stop = stops[Number(index) || 0]; if (stop) settle(stop.value); });
  // The step to go back to when Auto is turned off again.
  const step = useRef(ordinalIndex);
  if (!isAuto) step.current = ordinalIndex;
  const index = isAuto ? Math.min(step.current, Math.max(0, stops.length - 1)) : ordinalIndex;
  return (
    <LaunchField label={label} wide labelRow={hasAuto ? (
      <label className="launch-toggle launch-toggle--auto" data-reasoning-auto="true">
        <span className="launch-toggle__copy">{say`Auto`}</span>
        <Switch checked={isAuto} label={say`Auto reasoning effort`} onChange={on => { const next = on ? autoOption.value : stops[index]?.value; if (next != null) settle(next); }} />
      </label>) : null}>
      <div className="launch-range" data-suspended={isAuto ? "true" : undefined}>
        <input ref={range} type="range" className="launch-range__input" min="0" max={Math.max(0, stops.length - 1)} step="1" aria-label={label}
          aria-valuetext={stops[index]?.label ?? ""} disabled={isAuto} value={index} onChange={event => choose(stops[Number(event.target.value) || 0]?.value ?? value, true)} />
        <div className="launch-range__ticks">{stops.map((stop, at) => (
          <span key={stop.value} className="launch-range__tick" data-value={stop.value} data-active={at === index && !isAuto ? "true" : undefined}>{stop.label}</span>))}</div>
      </div>
      <div className="launch-range__description" data-reasoning-description="true">{activeDescription}</div>
    </LaunchField>
  );
}
