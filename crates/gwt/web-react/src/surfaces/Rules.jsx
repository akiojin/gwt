// The rules for what AI may do (pm-agent FR-3431-R9, settings-and-profiles
// FR-040): never, ask first, go ahead. The user approves one on the PM's card or
// writes it here, and here they change and remove it.
import { useEffect, useRef, useState } from "react";
import { MovingRows } from "../components/MovingRows.jsx";
import { RULE_KINDS, RULE_WORDS, RuleMark, RuleStops } from "../components/RuleMark.jsx";
import { Help, SettingsRow } from "../components/SettingsRow.jsx";
import { SettingsButton, SettingsSegment } from "../components/SettingsControls.jsx";
import { lang, say, said } from "../../../web/say.js";

const LONGEST = 300;
const CHOICES = RULE_KINDS.map(kind => [kind, RULE_WORDS[kind].title]);
// What lets AI do more is not said from a phone (mobile-remote-access FR-055).
const STRICTER = CHOICES.filter(([kind]) => kind !== "go_ahead");
const EXAMPLES = {
  never: say`For example: push to main without a pull request`,
  ask_first: say`For example: anything that costs money, is published or cannot be undone`,
  go_ahead: say`For example: fixes that pass every check`,
};
const day = value => new Date(value).toLocaleDateString(lang === "en" ? "en-US" : lang, { month: "short", day: "numeric" });

// What it says and how strict it is. The kind stands first: it is the choice.
function RuleForm({ kind: first, text: before = "", stops = [], label, submit, busy, disabled, choices = CHOICES, onSubmit, onCancel, clear }) {
  const [kind, setKind] = useState(first);
  const [text, setText] = useState(before);
  const [held, setHeld] = useState(() => stops.map(stop => stop.operation));
  useEffect(() => { if (clear) setText(""); }, [clear]);
  const holds = kind !== "go_ahead";
  return <form className="rule-form" onSubmit={event => {
    event.preventDefault();
    if (!text.trim() || busy) return;
    // A rule is one line, also when it was pasted as more.
    onSubmit({ text: text.replace(/\s+/g, " ").trim(), rule: kind, stops: holds ? held : [] });
  }}>
    <SettingsSegment label={say`What kind of rule`} choices={choices} value={kind} disabled={disabled} onChoose={setKind} />
    {/* A rule being changed stands under the words of the kind it has. */}
    {onCancel && kind === first ? null : <p className="settings-help">{RULE_WORDS[kind].says}</p>}
    <textarea className="settings-input" rows={2} maxLength={LONGEST} value={text} disabled={disabled} aria-label={label} autoFocus={Boolean(onCancel)}
      placeholder={EXAMPLES[kind]} onChange={event => setText(event.target.value)} />
    {holds && stops.length ? <fieldset className="rule-form__stops"><legend>{say`gwt stops AI before it can`}</legend>
      {stops.map(stop => <label key={stop.operation}><input type="checkbox" className="settings-checkbox" checked={held.includes(stop.operation)}
        onChange={event => setHeld(event.target.checked ? [...held, stop.operation] : held.filter(one => one !== stop.operation))} /> {said(stop.words)}</label>)}
    </fieldset> : null}
    <div className="settings-link-row">
      <button type="submit" className="wizard-button" disabled={disabled || busy || !text.trim()}>{busy ? submit.busy : submit.label}</button>
      {onCancel ? <button type="button" className="text-button" onClick={onCancel}>{say`Cancel`}</button> : null}
    </div>
  </form>;
}

// What was typed stays until gwt has it.
function useSaved(state, action, done) {
  const saving = useRef(false);
  const { pending, error } = state;
  useEffect(() => {
    if (saving.current && pending !== action) {
      saving.current = false;
      if (!error) done();
    }
  }, [pending, error]);
  return () => { saving.current = true; };
}

function Rule({ scope, item, state, phone, actions }) {
  const [changing, setChanging] = useState(false);
  const save = useSaved(state, "change_rule", () => setChanging(false));
  const busy = Boolean(state.pending);
  if (changing) return <div className="rule-edit" data-rule-id={item.id}>
    <RuleForm kind={item.rule} text={item.text} stops={item.stops} label={say`Change: ${item.text}`} submit={{ label: say`Save`, busy: say`Saving…` }}
      busy={busy} onCancel={() => setChanging(false)} onSubmit={change => { save(); actions.changeRule(scope, item.id, change); }} />
  </div>;
  return <SettingsRow title={item.text} help={item.in_settings ? say`Added ${day(item.added_at)}` : say`You approved it on ${day(item.added_at)}`} data-rule-id={item.id}
    details={<RuleStops words={(item.stops ?? []).map(stop => said(stop.words))} />}>
    {phone ? null : <>
      <button type="button" className="text-button" disabled={busy} aria-label={say`Change: ${item.text}`} onClick={() => setChanging(true)}>{say`Change`}</button>
      <button type="button" className="text-button" disabled={busy} aria-label={say`Remove: ${item.text}`} onClick={() => actions.removeRule(scope, item.id)}>{say`Remove`}</button>
    </>}
  </SettingsRow>;
}

function Add({ scope, state, disabled, phone, actions }) {
  const [added, setAdded] = useState(0);
  const save = useSaved(state, "add_rule", () => setAdded(count => count + 1));
  return <div className="rule-add"><RuleForm kind="ask_first" label={say`New rule`} submit={{ label: say`Add rule`, busy: state.pending === "add_rule" ? say`Adding…` : say`Add rule` }}
    busy={Boolean(state.pending)} disabled={disabled} choices={phone ? STRICTER : CHOICES} clear={added} onSubmit={({ text, rule }) => { save(); actions.addRule(scope, text, rule); }} /></div>;
}

// Without its record gwt cannot tell what a rule says, so it holds back all
// that one could name. The way out is the user's, and here.
function Unread({ list, busy, phone, actions }) {
  return <div className="settings-ask rule-unread" role="alert">
    <b>{list.missing ? say`The record of your rules and standing instructions is missing.` : say`gwt cannot read the record of your rules and standing instructions.`}</b>
    <Help>{list.missing
      ? say`There were rules in it. Until gwt can read it, AI cannot do what a rule may hold back here, such as closing Issues or pull requests. If you have a copy of the file, put it back. Or start a new record: none of the earlier rules and instructions is in use then, so add them again.`
      : say`Until gwt can read it, AI cannot do what a rule may hold back here, such as closing Issues or pull requests. If you have a copy of the file, put it back. Or start a new record: none of the earlier rules and instructions is in use then, so add them again. The old file stays next to it.`}</Help>
    <Help><code>{list.file}</code></Help>
    {phone ? null : <div className="settings-link-row">
      <SettingsButton disabled={busy} onClick={() => actions.startAnew(list.scope)}>{say`Start a new record`}</SettingsButton>
    </div>}
  </div>;
}

// What the person left behind stays named, so an empty list is no surprise.
const PutAside = ({ list }) => <div className="rule-aside" data-rules-aside={list.scope}>
  <Help>{list.scope === "every_project"
    ? say`You started a new record for every project. The rules and instructions from before are not in use until you add them again. The old record is in this file, and this note goes when the file does.`
    : say`You started a new record. The rules and instructions from before are not in use until you add them again. The old record is in this file, and this note goes when the file does.`}</Help>
  <Help><code>{list.put_aside}</code></Help>
</div>;

// The way from a project's own list to the one for every project.
export function ForEveryProject({ count, onOpen }) {
  const settings = <button key="settings" type="button" className="text-button" onClick={onOpen}>{say`gwt settings`}</button>;
  return <>{count === 1 ? say`1 more for every project is in ${settings}.` : count ? say`${count} more for every project are in ${settings}.` : say`Those for every project are in ${settings}.`}</>;
}

export function Rules({ state, scope, items, error, phone, actions, openOther }) {
  const project = scope === "project";
  // One for every project holds this project back as well.
  const unread = (state.view?.lists ?? []).filter(list => list.unreadable && list.scope !== "overall_pm");
  const lost = unread.some(list => list.scope === scope);
  const aside = (state.view?.lists ?? []).filter(list => list.put_aside && !list.unreadable && list.scope === scope);
  const others = project ? (state.view?.lists ?? []).filter(list => list.scope !== "project").flatMap(list => list.items).filter(item => item.rule).length : 0;
  return <div data-rules={scope}>
    <h3 className="settings-card-title">{say`Rules`}</h3>
    <MovingRows steady order={items.map(({ item }) => item.id + item.rule).join()} items=".rule-group > h4, [data-rule-id], .rule-add" className="settings-card">
      <Help>{project ? say`What AI may do in this project. The PM and the agents follow it from their next step on.` : say`What AI may do in every project. The PM and the agents follow it from their next step on.`}
        {" "}{phone ? say`Tell the PM a rule, and you approve it on the computer.` : say`Tell the PM a rule, and it asks you here in gwt to approve it.`}
        {phone ? <> {say`Those for every project are on the computer, where you also change a rule or take it out.`}</> : project ? <> <ForEveryProject count={others} onOpen={openOther} /></> : null}</Help>
      {unread.map(list => <Unread key={list.scope} list={list} busy={Boolean(state.pending)} phone={phone} actions={actions} />)}
      {aside.map(list => <PutAside key={list.scope} list={list} />)}
      {RULE_KINDS.map(kind => {
        const rows = items.filter(({ item }) => item.rule === kind);
        return rows.length ? <section key={kind} className="rule-group" data-rule-group={kind} aria-label={RULE_WORDS[kind].title}>
          <h4><RuleMark kind={kind} /><span>{RULE_WORDS[kind].title}</span><small>{RULE_WORDS[kind].says}</small></h4>
          {rows.map(entry => <Rule key={entry.item.id} {...entry} state={state} phone={phone} actions={actions} />)}
        </section> : null;
      })}
      {state.view && !items.length && !lost ? <Help>{say`None yet.`}</Help> : null}
      <Add scope={scope} state={state} disabled={!state.view || lost} phone={phone} actions={actions} />
      {error ? <p className="settings-status" data-kind="error" role="alert">{said(error)}</p> : null}
    </MovingRows>
  </div>;
}
