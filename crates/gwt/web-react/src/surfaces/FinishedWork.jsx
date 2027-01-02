import { TaskMark } from "../components/TaskMark.jsx";
import { say } from "../../../web/say.js";

// What the Tasks screen shows of finished work: the tasks by day, and how the
// work of each kind and level ended (issue-window-sole-work-surface FR-065, FR-066).
// What to show is decided by `finished-work.js`.

function Failure({ text, onReload }) {
  return (
    <div className="task-empty" data-kind="error" role="alert">
      <h2>{say`The finished tasks could not be read`}</h2>
      <p>{text}</p>
      <button type="button" className="wizard-button is-compact" data-action="reload-finished" onClick={onReload}>{say`Read again`}</button>
    </div>
  );
}

export function FinishedTasks({ view: { days, error, loading, searching }, selected, onOpen, onReload, onClearSearch }) {
  if (error) return <Failure text={error} onReload={onReload} />;
  if (!days) return loading ? <p className="task-note" role="status">{say`Reading the finished tasks…`}</p> : null;
  if (!days.length) {
    return searching ? (
      <div className="task-empty" data-kind="search"><h2>{say`No finished tasks match`}</h2>
        <button type="button" className="wizard-button is-compact" data-action="issue-list-search" onClick={onClearSearch}>{say`Clear search`}</button></div>
    ) : (
      <div className="task-empty" data-kind="finished"><h2>{say`No tasks have finished yet`}</h2>
        <p>{say`A task is listed here when its work is merged, with the tool and the model that did it.`}</p></div>
    );
  }
  return days.map(day => (
    <section className="task-section" key={day.label} data-finished-day aria-label={day.label}>
      <div className="task-section__head"><h2>{day.label}</h2>
        <span className="task-tally">{day.rows.length === 1 ? say`1 task` : say`${day.rows.length} tasks`}</span></div>
      <div className="task-rows" role="list" aria-label={day.label}>
        {day.rows.map(row => (
          <div className="knowledge-row" role="listitem" key={row.number} data-finished-number={row.number} data-selected={row.number === selected || undefined}>
            <button type="button" className="knowledge-row-select" aria-current={row.number === selected ? "true" : undefined} onClick={() => onOpen(row.number)}>
              <TaskMark state="done" />
              <span className="task-row__text">
                <span className="task-row__title"><span className="knowledge-row-number">{`#${row.number}`}</span><span className="knowledge-row-title">{row.title}</span></span>
                <small><span>{row.work}</span>{row.time ? <span>{say`Took ${row.time}`}</span> : null}{row.decided ? <span data-decided="">{row.decided}</span> : null}</small>
              </span>
              <span className="task-row__state">{row.at}</span>
            </button>
          </div>
        ))}
      </div>
    </section>
  ));
}

// How each tool does at each level, and how likely the draw takes it now
// (launch-resolver FR-038).
function ToolChances({ tools }) {
  return (
    <>
      <p className="task-note">{say`When work starts, gwt picks at random among the tools of its level. Good and fast work raises the chance of a tool at that level.`}</p>
      <table aria-label={say`Tools and their chances`}>
        <thead><tr><th scope="col">{say`Tool`}</th><th scope="col">{say`Chance now`}</th>
          {tools[0].counts.map(([label]) => <th key={label} scope="col">{label}</th>)}<th scope="col">{say`Working time`}</th></tr></thead>
        <tbody>{tools.map(row => (
          <tr key={row.id} data-tool-chance={row.id}>
            <td><b>{row.tool}</b><small>{`${row.level} · ${row.model}`}</small></td>
            <td data-label={say`Chance now`}><b>{row.chance}</b><small>{row.why}</small></td>
            {row.counts.map(([label, count]) => <td key={label} data-label={label}>{count}</td>)}
            <td data-label={say`Working time`}>{row.time}</td>
          </tr>
        ))}</tbody>
      </table>
    </>
  );
}

export function WorkResults({ view: { rows, tools = [], error, loading, measured }, onReload }) {
  return (
    <section className="work-results" aria-label={say`Results`}>
      {tools.length && !error ? <ToolChances tools={tools} /> : null}
      <p className="task-note">{say`The Project Manager uses these to choose the level the next work starts at. Work starts low and goes up one level when it is returned. Design starts at Level 3.`}</p>
      {measured.map(line => <p key={line} className="task-note" data-measured="">{line}</p>)}
      {error ? <Failure text={error} onReload={onReload} />
        : !rows ? <p className="task-note" role="status">{loading ? say`Reading the results…` : ""}</p>
        : rows.length === 0 ? <div className="task-empty" data-kind="results"><h2>{say`No results yet`}</h2>
          <p>{say`Each finished task is counted here by its kind, level and model.`}</p></div>
        : (
          <table aria-label={say`Results by kind of work and level`}>
            <thead><tr><th scope="col">{say`Kind and level`}</th><th scope="col">{say`Model`}</th>
              {rows[0].counts.map(([label]) => <th key={label} scope="col">{label}</th>)}<th scope="col">{say`Median time`}</th></tr></thead>
            <tbody>{rows.map(row => (
              <tr key={row.id}>
                <td><b>{row.kind}</b><small>{row.level}</small></td>
                <td>{row.model}<small>{row.tool}</small></td>
                {row.counts.map(([label, count]) => <td key={label} data-label={label}>{count}</td>)}
                <td data-label={say`Median time`}>{row.time}</td>
              </tr>
            ))}</tbody>
          </table>
        )}
    </section>
  );
}
