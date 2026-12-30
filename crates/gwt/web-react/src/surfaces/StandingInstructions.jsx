// What the Project Managers always follow, under the rules for all of AI
// (settings-and-profiles FR-040): for every project in gwt settings, for one
// project in its own settings.
import { useEffect, useRef, useState } from "react";
import { Help, SettingsRow } from "../components/SettingsRow.jsx";
import { SettingsButton } from "../components/SettingsControls.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { Rules } from "./Rules.jsx";
import { say } from "../../../web/say.js";

const selectState = state => state;
const LONGEST = 1000;
const day = value => new Date(value).toLocaleDateString("en-US", { month: "short", day: "numeric" });
const numbers = issues => issues.map(issue => `#${issue}`).join(", ");

function source(scope, item) {
  if (item.in_settings) return say`Added ${day(item.added_at)}`;
  return `Said to the ${scope === "overall_pm" ? "overall PM" : "PM"} on ${day(item.added_at)}`;
}

function Instruction({ scope, item, busy, phone, actions }) {
  const [asking, setAsking] = useState(false);
  const withdraw = () => { setAsking(false); actions.withdraw(scope, item.id); };
  return <SettingsRow title={item.text} help={source(scope, item)} data-standing={item.id}
    details={asking ? <div className="settings-ask" role="group" aria-label={say`Withdraw this instruction?`}>
      <b>{say`Withdraw this instruction?`}</b>
      <Help>{say`${numbers(item.issues)} may start by itself because of it. Without it, gwt waits for your word before it starts that again.`}</Help>
      <div className="settings-link-row">
        <SettingsButton onClick={() => setAsking(false)}>{say`Keep it`}</SettingsButton>
        <SettingsButton onClick={withdraw}>{say`Withdraw`}</SettingsButton>
      </div>
    </div> : null}>
    {asking || phone ? null : <SettingsButton disabled={busy} aria-label={say`Withdraw: ${item.text}`}
      onClick={() => (item.issues?.length ? setAsking(true) : withdraw())}>{say`Withdraw`}</SettingsButton>}
  </SettingsRow>;
}

function Add({ scope, state, disabled, actions }) {
  const { pending, error } = state;
  const [text, setText] = useState("");
  const adding = useRef(false);
  useEffect(() => {
    // The words stay until gwt has them.
    if (adding.current && pending !== "add") {
      adding.current = false;
      if (!error) setText("");
    }
  }, [pending, error]);
  return <form className="settings-standing-add" onSubmit={event => {
    event.preventDefault();
    if (!text.trim() || pending) return;
    adding.current = true;
    actions.add(scope, text);
  }}>
    <textarea className="settings-input" rows={2} maxLength={LONGEST} value={text} disabled={disabled} aria-label={say`New standing instruction`}
      placeholder={say`For example: do not start new tasks on Friday evening`} onChange={event => setText(event.target.value)} />
    <button type="submit" className="wizard-button" disabled={disabled || Boolean(pending) || !text.trim()}>{pending === "add" ? say`Adding…` : say`Add`}</button>
  </form>;
}

export function StandingInstructions({ store, actions, project = false, phone = false, openOther }) {
  const state = useStoreSelector(store, selectState);
  const scope = project ? "project" : "every_project";
  const lists = state.view?.lists.filter(list => (list.scope === "project") === project) ?? [];
  const all = lists.flatMap(list => list.items.map(item => ({ scope: list.scope, item })))
    .sort((left, right) => right.item.added_at.localeCompare(left.item.added_at));
  const items = all.filter(({ item }) => !item.rule);
  const lost = lists.some(list => list.unreadable);
  const others = project ? (state.view?.lists ?? []).filter(list => list.scope !== "project").flatMap(list => list.items).filter(item => !item.rule).length : 0;
  // A refusal stands in the card of what was pressed.
  const [pressed, setPressed] = useState("instructions");
  const from = (card, does) => (...args) => { setPressed(card); does(...args); };
  const { add, withdraw, addRule, changeRule, startAnew } = actions;
  return <>
  <Rules state={state} scope={scope} items={all.filter(({ item }) => item.rule)} error={pressed === "rules" ? state.error : ""} phone={phone} openOther={openOther}
    actions={{ addRule: from("rules", addRule), changeRule: from("rules", changeRule), startAnew: from("rules", startAnew), removeRule: from("rules", withdraw) }} />
  <div data-standing-instructions={scope}>
    <h3 className="settings-card-title">{say`Standing instructions`}</h3>
    <div className="settings-card">
      <Help>{project ? "The PM of this project always follows these, from its next turn on." : "The PM of every project always follows these, from its next turn on."}
        {phone ? " Those for every project are on the computer, where you also withdraw one." : project ? <> {others ? `${others} more for every project ${others === 1 ? "is" : "are"} in ` : "Those for every project are in "}
          <button type="button" className="text-button" onClick={openOther}>{say`gwt settings`}</button>.</> : null}</Help>
      {state.view ? null : state.error ? null : <Help role="status">{say`Reading them…`}</Help>}
      {lost ? <Help role="alert" className="settings-help settings-row-attention">{say`The record of the instructions could not be read. Nothing is changed until it can.`}</Help> : null}
      {items.map(entry => <Instruction key={entry.item.id} {...entry} busy={Boolean(state.pending)} phone={phone} actions={{ withdraw: from("instructions", withdraw) }} />)}
      {state.view && !items.length && !lost ? <Help>{say`None yet. What you tell the PM to always do shows up here too.`}</Help> : null}
      <Add scope={scope} state={state} disabled={!state.view || lost} actions={{ add: from("instructions", add) }} />
      {state.error && pressed === "instructions" ? <p className="settings-status" data-kind="error" role="alert">{state.error}</p> : null}
    </div>
  </div>
  </>;
}
