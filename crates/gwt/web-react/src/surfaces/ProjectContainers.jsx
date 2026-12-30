// The containers of this project (docker-devcontainer-ui FR-030 to FR-032).
// A project that does not use Compose shows nothing here.
import { useState } from "react";
import { Help, SettingsRow } from "../components/SettingsRow.jsx";
import { SettingsButton } from "../components/SettingsControls.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { say, said } from "../../../web/say.js";

const selectState = state => state;
const LABELS = { start: say`Start`, stop: say`Stop`, restart: say`Restart`, recreate: say`Recreate` };
const QUESTIONS = { start: say`Start this container?`, stop: say`Stop this container?`, restart: say`Restart this container?`, recreate: say`Recreate this container?` };
const NAMED = { start: name => say`Start ${name}`, stop: name => say`Stop ${name}`, restart: name => say`Restart ${name}`, recreate: name => say`Recreate ${name}` };
const DOING = { start: say`Starting…`, stop: say`Stopping…`, restart: say`Restarting…`, recreate: say`Recreating…` };
const STATES = { running: say`Running`, stopped: say`Stopped`, working: say`gwt is changing it` };
const OFFERED = { running: ["stop", "restart", "recreate"], stopped: ["start", "recreate"], working: [] };
const same = (left, right) => left?.folder === right?.folder && left?.service === right?.service;
const place = ({ branch, folder }) => branch || folder.split(/[\\/]/).filter(Boolean).at(-1);

function consequences({ action, agents }) {
  const stops = agents.length === 1 ? say`${agents[0]} works in it and stops too.`
    : agents.length ? say`${agents.join(", ")} work in it and stop too.` : "";
  const then = {
    stop: say`gwt starts the container again when their task goes on.`,
    recreate: say`What was changed inside the container is lost. Named volumes stay.`,
  }[action];
  return [stops, then].filter(Boolean).join(" ");
}

function Container({ row, pressed, confirm, busy, onPress, onKeep }) {
  const label = say`${row.service} in ${place(row)}`;
  const doing = busy && same(pressed, row) ? DOING[pressed.action] : "";
  const agents = !row.agents.length ? "" : row.agents.length === 1 ? say`${row.agents[0]} works in it.` : say`${row.agents.join(", ")} work in it.`;
  const help = [say`${place(row)}.`, doing || say`${STATES[row.state]}.`, doing ? "" : agents].filter(Boolean).join(" ");
  return <SettingsRow title={row.service} help={help} data-container={row.service}
    details={confirm ? <div className="settings-ask" role="group" aria-label={QUESTIONS[confirm.action]}>
      <b>{QUESTIONS[confirm.action]}</b>
      <Help>{consequences(confirm)}</Help>
      <div className="settings-link-row">
        <SettingsButton disabled={busy} onClick={onKeep}>{say`Leave it`}</SettingsButton>
        <SettingsButton disabled={busy} onClick={() => onPress(row, confirm.action, confirm.agents.length)}>{LABELS[confirm.action]}</SettingsButton>
      </div>
    </div> : null}>
    {confirm ? null : <div className="settings-link-row">
      {OFFERED[row.state].map(action => <SettingsButton key={action} disabled={busy} aria-label={NAMED[action](label)}
        onClick={() => onPress(row, action)}>{LABELS[action]}</SettingsButton>)}
    </div>}
  </SettingsRow>;
}

export function ProjectContainers({ store, actions }) {
  const { view, error, pending } = useStoreSelector(store, selectState);
  const [pressed, setPressed] = useState(null);
  const [left, setLeft] = useState(null);
  if (!view?.uses_compose) return null;
  const confirm = view.confirm && view.confirm !== left ? view.confirm : null;
  const press = (row, action, agreed) => {
    setPressed({ ...row, action });
    actions.change(row, action, agreed);
  };
  return <div data-project-containers="">
    <h3 className="settings-card-title">{say`Containers`}</h3>
    <div className="settings-card">
      <Help>{say`The containers that Docker Compose made for this project. gwt makes one when an agent starts in it.`}</Help>
      {view.containers.map(row => <Container key={`${row.folder}\n${row.service}`} row={row} pressed={pressed} busy={Boolean(pending)}
        confirm={same(confirm, row) ? confirm : null} onPress={press} onKeep={() => setLeft(confirm)} />)}
      {view.containers.length || error ? null : <Help>{say`None yet.`}</Help>}
      {error ? <p className="settings-status" data-kind="error" role="alert">{said(error)}</p> : null}
      <SettingsRow title={say`Changed outside gwt?`} help={say`gwt reads the containers when you open this.`}>
        <SettingsButton disabled={Boolean(pending)} onClick={actions.refresh}>{pending === "status" ? say`Checking…` : say`Check again`}</SettingsButton>
      </SettingsRow>
    </div>
  </div>;
}
