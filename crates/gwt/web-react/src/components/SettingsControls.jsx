import { useState } from "react";
import { useCopied } from "../hosts/useCopied.js";
import { useNativeChange } from "../hosts/useNativeChange.js";
import { useSlidingMark } from "../hosts/useSlidingMark.js";
import { CopyMark } from "./CopyMark.jsx";
import { say } from "../../../web/say.js";

export const SettingsButton = ({ children, ...rest }) => <button type="button" className="wizard-button" {...rest}>{children}</button>;

// What copying came to stands on the button that was pressed.
export function SettingsCopy({ text, onCopy, ...rest }) {
  const [said, copy] = useCopied(() => onCopy(text), { failureStays: true });
  return <SettingsButton {...rest} data-said={said ?? undefined} onClick={copy}><CopyMark copied={said === "copied"} />{{ copied: say`Copied`, failed: say`Not copied` }[said] ?? say`Copy`}</SettingsButton>;
}

// Something the other settings screen decides (FR-038).
export const SettingsLink = ({ section, actions, children }) =>
  <button type="button" className="text-button" data-settings-link={section} onClick={() => actions.openSection(section, true)}>{children}</button>;

export const SettingsSwitch = ({ onSwitch, ...rest }) => (
  <input type="checkbox" className="settings-checkbox settings-switch" role="switch" {...rest} onChange={event => onSwitch(event.target.checked)} />
);

// `choices` is [value, label] for each option.
export function SettingsSelect({ value, choices, onChoose, ...rest }) {
  return <select className="settings-select" value={String(value)} onChange={event => onChoose(event.target.value)} {...rest}>
    {choices.map(([choice, label]) => <option key={choice} value={String(choice)}>{label}</option>)}
  </select>;
}

// A choice of a few, all of them visible.
export function SettingsSegment({ label, choices, value, disabled, onChoose, buttonProps = () => {}, ...rest }) {
  const list = useSlidingMark('[aria-pressed="true"]');
  return <div className="settings-segment" role="group" aria-label={label} ref={list} {...rest}>
    {choices.map(([choice, text]) => <button key={choice} type="button" data-choice={choice} aria-pressed={choice === value} disabled={disabled}
      {...buttonProps(choice)} onClick={() => onChoose(choice)}>{text}</button>)}
  </div>;
}

// A number that counts once the field is left or Enter is pressed. What is
// being typed stays until then, whatever arrives meanwhile.
export function SettingsNumber({ value, onCommit, ...rest }) {
  const [draft, setDraft] = useState(null);
  const input = useNativeChange(text => { setDraft(null); onCommit(text); });
  return <input ref={input} type="number" className="settings-input" step="1" {...rest} value={draft ?? value ?? ""}
    onChange={event => setDraft(event.target.value)} onBlur={() => setDraft(null)} />;
}
