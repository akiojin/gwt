import { IssueAction, IssueMenu } from "../components/IssueActions.jsx";
import { explainedProps } from "../components/explained.js";
import { BorrowedTerminal } from "../hosts/TerminalHost.jsx";
import { StopTask } from "./IssueDetail.jsx";

// "Terminals side by side": every issue an agent works on, as its header over
// the terminal that takes input. The window decides which issues are shown and
// what their headers say.
function Pair({ pair, current, actions }) {
  const { number, windowId, role, badge, elapsed, output, terminal } = pair;
  const run = action => actions.run(number, action);
  const size = pair.expanded ? "Shrink" : "Expand";
  return (
    <div className={`issue-split-pair${current ? " selected" : ""}${terminal ? "" : " is-in-agents"}`} role="listitem"
      data-issue-number={number} data-window-id={windowId} data-size={pair.expanded ? "expanded" : "normal"} aria-current={current ? "true" : undefined}>
      <div className="issue-split-header" onClick={event => { if (!event.target.closest(".knowledge-row-actions")) actions.open(number); }}>
        <div className="issue-split-title-wrap">
          <div className="issue-split-title">{pair.title}</div>
          <div className="issue-split-number">{role ? `#${number} · ${role}` : `#${number}`}</div>
        </div>
        <span className="knowledge-row-badge" data-tone={badge.tone} data-state-key={badge.key} {...explainedProps(badge.explained, { focusable: true })}>{badge.label}</span>
        <span className="issue-split-elapsed" title={elapsed ? `${badge.label} for ${elapsed}` : ""}>{elapsed}</span>
        <div className="knowledge-row-actions" role="group" aria-label={`Task #${number} actions`}>
          {pair.actions.map(action => <IssueAction key={action.id} action={action} onRun={run} />)}
          <button type="button" className="wizard-button is-compact knowledge-row-action" data-action="toggle-pair-size" aria-expanded={pair.expanded}
            aria-label={`${size} the agent pane for task #${number}`} onClick={() => actions.resize(windowId, !pair.expanded)}>{size}</button>
          {pair.overflow.length ? <IssueMenu number={number} actions={pair.overflow} onRun={run} /> : null}
        </div>
      </div>
      <StopTask stop={pair.stop} number={number} onStop={options => actions.stop(number, options)} onClose={actions.closeStop} />
      <div className="issue-split-output" title={output}>{output}</div>
      {/* One place takes input. An agent with a window of its own shows only its state here. */}
      {terminal
        ? <div className="issue-split-terminal"><BorrowedTerminal key={terminal.key} id={windowId} open={actions.openTerminal} /></div>
        : <div className="issue-split-placeholder">Shown in its own window. Input goes there.</div>}
    </div>
  );
}

// Which terminals stand side by side: every one there is, the shown ones pressed.
function Choices({ choices, actions }) {
  return (
    <div className="issue-split-choices" role="group" aria-label="Terminals to show, up to 4">
      {choices.map(({ id, number, title, role, on }) => (
        <button key={id} type="button" className="issue-split-choice" data-pair-choice={id} aria-pressed={on} title={title} onClick={() => actions.choose(id)}>
          <b>{`#${number}`}</b> <span>{role ? `${role} · ${title}` : title}</span>
        </button>
      ))}
    </div>
  );
}

export function IssuePairs({ pairs, choices, selected, actions }) {
  if (!pairs.length) return <div className="knowledge-empty">No running agents to show side by side</div>;
  const list = pairs.map(pair => <Pair key={pair.windowId} pair={pair} current={pair.number === selected} actions={actions} />);
  return <>{choices?.length ? <Choices choices={choices} actions={actions} /> : null}{list}</>;
}
