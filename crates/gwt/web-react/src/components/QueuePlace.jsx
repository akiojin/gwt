import { say } from "../../../web/say.js";

// Where a task stands before it starts: its turn, why it waits and what helps
// against each reason, the tasks next to it, and the ways to move it
// (task-conversation-screen FR-068, FR-069).
const MOVES = [["top", say`Move to top`], ["up", say`Move up`], ["down", say`Move down`], ["remove", say`Remove from queue`]];

// The tasks that a reason names can be opened from it.
const withTaskLinks = (text, open) => !open ? text : text.split(/(#\d+)/).map((part, index) => index % 2
  ? <button key={index} type="button" className="text-button" data-task-number={part.slice(1)} onClick={() => open(Number(part.slice(1)))}>{part}</button> : part);

function Help({ help, actions }) {
  if (help.kind === "link") return <a className="wizard-button is-compact" data-help="link" href={help.href} target="_blank" rel="noopener noreferrer">{help.label}</a>;
  const run = { task: actions.openTask && (() => actions.openTask(help.number)), ask: actions.askPm && (() => actions.askPm(help.request)),
    go: actions.goTo && (() => actions.goTo(help.to)) }[help.kind];
  return run ? <button type="button" className="wizard-button is-compact" data-help={help.to ?? help.kind} onClick={run}>{help.label}</button> : null;
}

function Moves({ place, actions }) {
  if (!place.position) return <button type="button" className="wizard-button is-compact primary" data-action="queue-add" onClick={() => actions.moveInQueue("add")}>{say`Add to queue`}</button>;
  const stays = { top: place.position === 1, up: place.position === 1, down: place.position === place.length };
  return MOVES.map(([id, label]) => <button type="button" key={id} className="wizard-button is-compact" data-action={`queue-${id}`} disabled={stays[id]} onClick={() => actions.moveInQueue(id)}>{label}</button>);
}

export function QueuePlace({ place, waits, actions }) {
  return (
    <section className="task-talk__waits" aria-label={say`Where this task stands`} data-place={place?.position}>
      <h2>{place?.title ?? say`In the queue`}</h2>
      <div className="task-talk__reasons" role="status" aria-label={say`Why it has not started`}>{waits.map(({ text, help }) => (
        <div key={text}><p>{withTaskLinks(text, actions.openTask)}</p>{help ? <Help help={help} actions={actions} /> : null}</div>))}</div>
      {place?.near.length ? <ol className="task-talk__near" aria-label={say`The tasks next to it`}>{place.near.map(({ number, title, position, current }) => (
        <li key={number}><button type="button" data-near-task={number} aria-current={current ? "true" : undefined} disabled={current} onClick={() => actions.openTask(number)}>
          <span>{position}</span><span>#{number} {title}</span></button></li>))}</ol> : null}
      {place && actions.moveInQueue ? <div className="task-talk__moves"><Moves place={place} actions={actions} /></div> : null}
      {place?.error ? <p className="task-talk__error" role="alert">{place.error}</p> : null}
    </section>
  );
}
