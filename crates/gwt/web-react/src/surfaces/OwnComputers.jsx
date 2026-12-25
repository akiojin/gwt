// Settings > System > My computers (specs/core/request-task-sharing.md FR-028..FR-031).
import { useState } from "react";

import { Help, SettingsRow } from "../components/SettingsRow.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { Attention, plural, Press, when } from "./TeamSettings.jsx";

const selectState = state => state;
const WHAT = "Requests and running work of your projects show up on each of your computers. Sent are titles, goals, how far the work is with a line about it, branches and PR numbers. Code, terminals and what you wrote to the PM stay on the computer.";

function Connect({ pending, actions }) {
  const [address, setAddress] = useState("");
  return <form className="own-computers-connect" onSubmit={event => { event.preventDefault(); actions.connect(address); }}>
    <input type="text" className="settings-input" aria-label="Repository address" autoComplete="off" spellCheck={false}
      placeholder="https://github.com/you/private-repository.git" defaultValue="" onInput={event => setAddress(event.currentTarget.value)} />
    <button type="submit" className="wizard-button primary" disabled={!!pending || !address.trim()}>{pending === "connect" ? "Asking…" : "Connect"}</button>
  </form>;
}

export function connectionText({ last_success: success, last_error: error }) {
  if (error) return success ? `Not reached. Last exchange ${when(success)}. It is tried again every minute.` : "Not reached yet. It is tried again every minute.";
  return success ? `Connected. Last exchange ${when(success)}.` : "Waiting for the first exchange.";
}

export function computerText({ requests, work, changed_at: changed }) {
  return `${plural(requests, "request")} · ${work} working on Issues · last change ${when(changed)}`;
}

function Connected({ view, pending, actions }) {
  const { computers, unreadable, waiting } = view;
  return <>
    <SettingsRow title={view.address} help={connectionText(view)}
      details={view.last_error ? <Attention>{view.last_error}</Attention>
        : waiting ? <Help role="status">{`${plural(waiting, "change")} asked of another computer, without an answer yet.`}</Help> : null}>
      <Press disabled={!!pending} onClick={actions.sync}>{pending === "sync" ? "Exchanging…" : "Exchange now"}</Press>
      <Press disabled={!!pending} onClick={actions.turnOff}>Turn off</Press>
    </SettingsRow>
    {computers.map(computer => <SettingsRow key={computer.name + computer.changed_at} title={computer.name} help={computerText(computer)} />)}
    {unreadable.map(({ machine, reason }) => <SettingsRow key={machine} title="A computer that cannot be read" help={reason} />)}
    {computers.length + unreadable.length === 0
      ? <SettingsRow title="No other computer yet" help="Enter the same address there, with this project open. It shows up here within some minutes." /> : null}
  </>;
}

function View({ view, pending, actions }) {
  return view.address
    ? <Connected view={view} pending={pending} actions={actions} />
    : <SettingsRow stacked title="Share between my computers"
      help={`${WHAT} Use an empty git repository that only you can read, and the same one on every computer.`}>
      <Connect pending={pending} actions={actions} />
    </SettingsRow>;
}

export function OwnComputers({ store, actions }) {
  const { view, error, pending } = useStoreSelector(store, selectState);
  return <div className="own-computers">
    {error ? <Attention>{error}</Attention> : null}
    <div className="settings-card">
      {view ? <View view={view} pending={pending} actions={actions} />
        : <SettingsRow title="Share between my computers" help={error ? "The state is not known." : "Reading…"}>
          {error ? <Press onClick={actions.refresh}>Try again</Press> : null}
        </SettingsRow>}
    </div>
  </div>;
}
