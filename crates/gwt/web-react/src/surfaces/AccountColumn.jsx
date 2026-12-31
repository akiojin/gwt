import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { focusElement } from "../hosts/focus.js";
import { dragRow, rowTops, slideRows } from "../hosts/movableRows.js";
import { UsageWindow } from "./ProviderUsage.jsx";
import { say } from "../../../web/say.js";

// Every account in the order of use, one row each (tools-and-accounts FR-020,
// FR-021). The row itself moves: by its handle, or with the two buttons.

// The windows of the plan, each with its own bar. A row whose usage cannot be
// read says so instead of looking unused.
function RowUsage({ row, saving, onSignIn }) {
  const { usage, state } = row;
  const windows = usage?.windows || [];
  return (
    <div className="gwt-env__usage">
      {state.label ? <span className="gwt-env__state" data-state={state.kind}>{state.label}</span> : null}
      {windows.length ? (
        <div className="op-usage-wins">{windows.map((window, index) => <UsageWindow key={index} window={window} />)}</div>
      ) : null}
      {!windows.length && usage?.credits && !usage.usingCredits ? <span>{usage.credits}</span> : null}
      {row.canSignIn ? (
        <button type="button" className="exec-env__primary" aria-label={say`Sign in to ${row.title}`} disabled={saving} onClick={() => onSignIn(row.id)}>{say`Sign in`}</button>
      ) : null}
    </div>
  );
}

function Row({ row, several, saving, moved, handle, actions }) {
  const label = row.title;
  return (
    <li className="gwt-account" data-account={row.id} data-off={row.on ? undefined : ""} data-moved={moved ? "" : undefined} data-state={row.state.kind}>
      {several ? <span className="gwt-account__grip" aria-hidden="true" title={say`Drag to move`} {...handle} /> : null}
      <span className="gwt-env__place">{row.number}</span>
      <button type="button" className="gwt-env__open" aria-label={say`Details for ${label}`} onClick={() => actions.onOpen(row.id)}>
        <span className="gwt-account__maker">{row.maker ? `${row.maker} ` : ""}<b>{row.product}</b></span>
        <span>{row.name}</span>
        {row.detail ? <span>{row.detail}</span> : null}
      </button>
      <span className="gwt-account__tools-used">
        {row.tools.length ? row.tools.map(tool => (
          <span key={tool.id} data-missing={tool.installed ? undefined : ""} title={tool.installed ? undefined : say`Not installed`}>{tool.name}</span>
        )) : <span data-missing="">{say`No tool can use it`}</span>}
      </span>
      <RowUsage row={row} saving={saving} onSignIn={actions.onSignIn} />
      <span className="gwt-env__controls">
        {several ? (
          <>
            <button type="button" data-move="up" aria-label={say`Use ${label} earlier`} title={say`Use earlier`} disabled={!row.canMoveUp} onClick={event => actions.onStep(event, row, -1)}>↑</button>
            <button type="button" data-move="down" aria-label={say`Use ${label} later`} title={say`Use later`} disabled={!row.canMoveDown} onClick={event => actions.onStep(event, row, 1)}>↓</button>
          </>
        ) : null}
        <input type="checkbox" role="switch" className="settings-checkbox settings-switch" checked={row.on} aria-label={say`Use ${label}`}
          disabled={row.onlyOne || saving} title={row.onlyOne ? say`Keep at least one account on` : undefined} onChange={() => actions.onUse(row.id, !row.on)} />
      </span>
    </li>
  );
}

const AGAIN_WITHIN = { ms: 4000, px: 12 };

export function AccountColumn({ column, saving, onOpen, onSignIn, onMove, onUse }) {
  const list = useRef(null);
  const tops = useRef(new Map());
  const moved = useRef(null);
  const [told, tell] = useState("");
  const [lately, setLately] = useState(null);
  useEffect(() => {
    if (!lately) return undefined;
    const timer = setTimeout(() => setLately(null), 2000);
    return () => clearTimeout(timer);
  }, [lately]);
  const move = (row, to, button = null) => {
    setLately({ id: row.id });
    moved.current = { id: row.id, button };
    const after = column.filter(item => item.id !== row.id);
    after.splice(to, 0, row);
    const number = after.filter(item => item.number).indexOf(row) + 1;
    tell(number ? say`${row.title} is number ${number} now.` : say`${row.title} moved.`);
    onMove(row.id, to);
  };
  // After a press another row is under the pointer. A second press at the same
  // spot goes on with the same account.
  const last = useRef(null);
  const step = (event, pressed, by) => {
    const { clientX: x, clientY: y, detail, timeStamp: at } = event;
    const before = last.current;
    const again = detail > 0 && before && at - before.at < AGAIN_WITHIN.ms && Math.hypot(x - before.x, y - before.y) < AGAIN_WITHIN.px;
    const row = again ? column.find(item => item.id === before.id) : pressed;
    const direction = again ? before.by : by;
    const to = (row?.place ?? 0) - 1 + direction;
    if (!row || to < 0 || to >= column.length) return;
    last.current = detail > 0 ? { id: row.id, by: direction, x, y, at } : null;
    move(row, to, detail > 0 ? null : by < 0 ? "up" : "down");
  };
  // The rows slide to their new places, and the keyboard stays on the account.
  useLayoutEffect(() => {
    const before = tops.current;
    tops.current = rowTops(list.current);
    const { current } = moved;
    moved.current = null;
    if (!current) return;
    slideRows(list.current, before, tops.current);
    if (!current.button) return;
    const row = [...list.current.children].find(item => item.dataset.account === current.id);
    const button = row.querySelector(`[data-move="${current.button}"]`);
    focusElement(button.disabled ? row.querySelector("[data-move]:not(:disabled)") : button);
  });
  const several = column.length > 1;
  return (
    <>
      <ol className="gwt-env__list" aria-label={say`Accounts in the order the Project Manager uses them`} data-several={several ? "" : undefined} ref={list}>
        {column.map(row => (
          <Row key={row.id} row={row} several={several} saving={saving} moved={lately?.id === row.id} actions={{ onOpen, onSignIn, onUse, onStep: step }}
            handle={{ onPointerDown: event => dragRow(event, list.current, row.id, to => move(row, to)) }} />
        ))}
      </ol>
      <p className="repo-screen__sr" role="status">{told}</p>
    </>
  );
}
