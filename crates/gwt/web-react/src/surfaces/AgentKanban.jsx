import React, { useLayoutEffect, useRef, useState } from "react";

function TerminalHost({ id, sessionId, createTerminalRuntime }) {
  const root = useRef(null);
  useLayoutEffect(() => {
    // The workspace owns xterm and reparents it when the card changes lanes.
    createTerminalRuntime?.(id, root.current);
  }, [id, sessionId, createTerminalRuntime]);
  return (
    <div className="agent-kanban-card-terminal">
      <div className="terminal-root" ref={root} onMouseDown={event => event.stopPropagation()} />
    </div>
  );
}

function action(callback) {
  return event => {
    event.preventDefault();
    event.stopPropagation();
    callback();
  };
}

function Card({ card, createTerminalRuntime, dragType }) {
  const [dragging, setDragging] = useState(false);
  const { id, collapsed, focusesExisting } = card;
  const toggle = collapsed ? "Expand" : "Collapse";
  return (
    <article className={dragging ? "agent-kanban-card dragging" : "agent-kanban-card"}
      data-window-id={id} data-collapsed={String(collapsed)} draggable
      onDragStart={event => {
        event.dataTransfer.setData(dragType, id);
        event.dataTransfer.setData("text/plain", id);
        event.dataTransfer.effectAllowed = "move";
        setDragging(true);
      }}
      onDragEnd={() => setDragging(false)}>
      <div className="agent-kanban-card-header">
        <div className="agent-kanban-card-title-wrap">
          <div className="agent-kanban-card-title">{card.title}</div>
          <div className="agent-kanban-card-meta">{card.meta}</div>
        </div>
        <div className="agent-kanban-card-actions">
          <button type="button" data-action="collapse" className="agent-kanban-card-action"
            title={toggle} aria-label={toggle + " card"} onClick={action(card.onToggle)}>
            {collapsed ? "+" : "-"}
          </button>
          <button type="button" data-action="undock" className="agent-kanban-card-action"
            title={focusesExisting ? "Focus existing Issue window" : "Undock"}
            aria-label={focusesExisting ? "Focus existing Issue window" : "Undock agent window"}
            onClick={action(card.onUndock)}>
            {focusesExisting ? "◎" : "↗"}
          </button>
        </div>
      </div>
      {!collapsed && <TerminalHost id={id} sessionId={card.sessionId} createTerminalRuntime={createTerminalRuntime} />}
    </article>
  );
}

export function AgentKanban({ boardId, count, lanes, onLaunchAgent, createTerminalRuntime, dragType, onDrop }) {
  return (
    <div className="agent-kanban-root" data-board-id={boardId}>
      <div className="agent-kanban-toolbar">
        <div className="agent-kanban-heading">Agent Kanban</div>
        <div className="agent-kanban-status">{count} Agents</div>
      </div>
      <div className="agent-kanban-lanes">
        {lanes.map(({ id, title, cards }) => (
          <section key={id} className="agent-kanban-lane" data-board-id={boardId} data-lane-id={id}
            aria-label={title + " agents"}
            onDragOver={event => {
              // Chromium protects the payload until drop. Only types are visible here.
              const types = event.dataTransfer.types;
              if (!types.includes(dragType) && !types.includes("text/plain")) return;
              event.preventDefault();
              event.dataTransfer.dropEffect = "move";
            }}
            onDrop={event => onDrop(event, boardId, id)}>
            <div className="agent-kanban-lane-header">
              <div className="agent-kanban-lane-title">{title}</div>
              <span className="agent-kanban-lane-count">{cards.length}</span>
              <button type="button" className="agent-kanban-lane-add" data-action="launch-agent"
                title="Launch Agent" aria-label={"Launch Agent in " + title}
                onClick={action(() => onLaunchAgent?.({ boardId, laneId: id }))}>Launch Agent</button>
            </div>
            <div className="agent-kanban-card-stack" data-board-id={boardId} data-lane-id={id}>
              {cards.length === 0 ? <div className="agent-kanban-empty">Drop agents here</div>
                : cards.map(card => <Card key={card.id} card={card} dragType={dragType}
                    createTerminalRuntime={createTerminalRuntime} />)}
            </div>
          </section>
        ))}
      </div>
    </div>
  );
}
