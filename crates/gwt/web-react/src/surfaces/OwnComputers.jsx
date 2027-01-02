// Settings > System > My computers (specs/core/request-task-sharing.md FR-028..FR-031).
import { useState } from "react";

import { Help, SettingsRow } from "../components/SettingsRow.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { Attention, Press, when } from "./TeamSettings.jsx";
import { said, say } from "../../../web/say.js";

const selectState = state => state;
const WHAT = say`Requests and running work of your projects show up on each of your computers. Sent are titles, goals, how far the work is with a line about it, branches, PR numbers and what your PMs ask each other. Code, terminals and what you wrote to the PM stay on the computer.`;

function Connect({ pending, actions }) {
  const [address, setAddress] = useState("");
  return <form className="own-computers-connect" onSubmit={event => { event.preventDefault(); actions.connect(address); }}>
    <input type="text" className="settings-input" aria-label={say`Repository address`} autoComplete="off" spellCheck={false}
      placeholder="https://github.com/you/private-repository.git" defaultValue="" onInput={event => setAddress(event.currentTarget.value)} />
    <button type="submit" className="wizard-button primary" disabled={!!pending || !address.trim()}>{pending === "connect" ? say`Asking…` : say`Connect`}</button>
  </form>;
}

export function connectionText({ last_success: success, last_error: error }) {
  if (error) return success ? say`Not reached. Last exchange ${when(success)}. It is tried again every minute.` : say`Not reached yet. It is tried again every minute.`;
  return success ? say`Connected. Last exchange ${when(success)}.` : say`Waiting for the first exchange.`;
}

export function computerText({ requests, work, changed_at: changed }) {
  return [requests.length === 1 ? say`1 request` : say`${requests.length} requests`, say`${work.length} working on tasks`, say`last change ${when(changed)}`].join(" · ");
}

const REQUEST_STATES = { pending: say`Queued`, in_progress: say`In progress`, waiting: say`Waiting`, completed: say`Completed`, cancelled: say`Cancelled` };
const WORK_STATES = { starting: say`Starting`, working: say`Working`, waiting: say`Waiting`, reviewing: say`Reviewing`, delivering: say`Delivering`,
  needs_person: say`Needs you there`, queued: say`Queued`, stopped: say`Stopped`, failed: say`Failed`, finished: say`Finished` };

function Line({ title, state, children }) {
  return <li>
    <span className="own-computers-line"><strong>{title}</strong><span>{state}</span></span>
    {children}
  </li>;
}

// Read only: a change is asked of the PM, which sends it to the computer that holds the request.
function Contents({ name, requests, work }) {
  if (requests.length + work.length === 0) return null;
  return <details className="own-computers-contents">
    <summary aria-label={say`Requests and work on ${name}`}>{say`Requests and work`}</summary>
    {requests.length ? <ul aria-label={say`Requests`}>{requests.map((request, index) =>
      <Line key={index} title={request.title} state={REQUEST_STATES[request.status] || request.status}>
        {request.goal ? <Help>{request.goal}</Help> : null}
        {request.next ? <Help>{request.status === "waiting" ? say`Why it waits: ${request.next}` : say`Next: ${request.next}`}</Help> : null}
        {request.change_waiting ? <Help>{say`A change asked from here has no answer yet.`}</Help> : null}
      </Line>)}</ul> : null}
    {work.length ? <ul aria-label={say`Work on tasks`}>{work.map(item =>
      <Line key={item.issue} title={`#${item.issue} ${item.title}`} state={WORK_STATES[item.state] || item.state}>
        {item.doing ? <Help>{item.doing}</Help> : null}
      </Line>)}</ul> : null}
  </details>;
}

function Connected({ view, pending, actions }) {
  const { computers, unreadable, waiting } = view;
  return <>
    <SettingsRow title={view.address} help={connectionText(view)}
      details={view.last_error ? <Attention>{said(view.last_error)}</Attention>
        : waiting ? <Help role="status">{waiting === 1 ? say`1 change asked of another computer, without an answer yet.` : say`${waiting} changes asked of another computer, without an answer yet.`}</Help> : null}>
      <Press disabled={!!pending} onClick={actions.sync}>{pending === "sync" ? say`Exchanging…` : say`Exchange now`}</Press>
      <Press disabled={!!pending} onClick={actions.turnOff}>{say`Turn off`}</Press>
    </SettingsRow>
    {computers.map(computer => <SettingsRow key={computer.name + computer.changed_at} title={computer.name} help={computerText(computer)}
      details={<>
        {computer.older_gwt ? <Attention>{say`Update gwt on ${computer.name}. Its older gwt cannot read what the PMs of your computers say to each other. Once they do, it shows nothing new from the computers that spoke.`}</Attention> : null}
        <Contents {...computer} />
      </>} />)}
    {unreadable.map(({ machine, reason }) => <SettingsRow key={machine} title={say`A computer that cannot be read`} help={said(reason)} />)}
    {computers.length + unreadable.length === 0
      ? <SettingsRow title={say`No other computer yet`} help={view.address.includes("/gwt-my-computers") ? say`Press Connect my computers there too, with this project open. Both addresses must name the same GitHub account. It shows up here within some minutes.` : say`Enter the same address there, with this project open. It shows up here within some minutes.`} /> : null}
  </>;
}

function View({ view, pending, actions }) {
  return view.address
    ? <Connected view={view} pending={pending} actions={actions} />
    : <SettingsRow title={say`Share between my computers`}
      help={`${WHAT} ${say`Press this on each of your computers. The first time, gwt creates the private repository gwt-my-computers in your GitHub account; the other computers find it there.`}`}
      details={<details className="own-computers-contents">
        <summary>{say`Use another git repository`}</summary>
        <Help>{say`Take an empty one that only you can read, and the same one on every computer.`}</Help>
        <Connect pending={pending} actions={actions} />
      </details>}>
      <Press disabled={!!pending} onClick={actions.connectMine}>{pending === "connect_mine" ? say`Connecting…` : say`Connect my computers`}</Press>
    </SettingsRow>;
}

export function OwnComputers({ store, actions }) {
  const { view, error, pending } = useStoreSelector(store, selectState);
  return <div className="own-computers">
    {error ? <Attention>{said(error)}</Attention> : null}
    <div className="settings-card">
      {view ? <View view={view} pending={pending} actions={actions} />
        : <SettingsRow title={say`Share between my computers`} help={error ? say`The state is not known.` : say`Reading…`}>
          {error ? <Press onClick={actions.refresh}>{say`Try again`}</Press> : null}
        </SettingsRow>}
    </div>
  </div>;
}
