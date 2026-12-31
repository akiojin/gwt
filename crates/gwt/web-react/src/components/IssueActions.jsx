import { closeDisclosure, disclosureMenuKey, enterDisclosureMenu } from "../hosts/disclosure.js";
import { say } from "../../../web/say.js";

// What can be done with one issue, as buttons and as the rows of its ⋯ menu.
// `issueRowActionView` decides how each reads and whether it can be taken now.
export function IssueAction({ action, onRun, menuItem = false }) {
  return <button type="button" className={menuItem ? "knowledge-row-menu-item" : "wizard-button is-compact knowledge-row-action"}
    role={menuItem ? "menuitem" : undefined} data-action={action.id} aria-label={action.aria} disabled={action.disabled}
    title={action.title} data-blocked-reason={action.blockedReason}
    onClick={event => {
      event.stopPropagation();
      if (menuItem) closeDisclosure(event.currentTarget);
      onRun(action.run);
    }}>{action.label}</button>;
}

export function IssueMenu({ number, actions, onRun }) {
  if (!actions.length) return null;
  const more = say`More actions for task #${number}`;
  return <details className="knowledge-row-menu" onToggle={enterDisclosureMenu} onKeyDown={disclosureMenuKey}>
    <summary className="icon-button knowledge-row-menu-trigger" aria-label={more} title={more}>⋯</summary>
    <div className="knowledge-row-menu-list" role="menu">
      {actions.map(action => <IssueAction key={action.id} action={action} onRun={onRun} menuItem />)}
    </div>
  </details>;
}

// The tasks that a sentence names can be opened from it.
export const withTaskLinks = (text, open) => text.split(/(#\d+)/).map((part, index) => index % 2
  ? <button key={index} type="button" className="task-link" onClick={() => open(Number(part.slice(1)))}>{part}</button> : part);

// The queue of another computer keeps a task until a person takes it.
export const QueueAnyway = ({ onAdd }) => <p className="task-note">
  {say`${<button key="add" type="button" className="task-link" data-action="queue-anyway" onClick={onAdd}>{say`Add here anyway`}</button>} and take the place in the queue from the other computer.`}</p>;
