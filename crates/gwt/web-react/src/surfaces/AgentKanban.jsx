import React, { useState } from "react";
import { TerminalHost } from "../hosts/TerminalHost.jsx";
import { say } from "../../../web/say.js";

const keepPress = event => event.stopPropagation();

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
            title={collapsed ? say`Expand` : say`Collapse`} aria-label={collapsed ? say`Expand card` : say`Collapse card`} onClick={action(card.onToggle)}>
            {collapsed ? "+" : "-"}
          </button>
          <button type="button" data-action="undock" className="agent-kanban-card-action"
            title={focusesExisting ? say`Focus its existing window` : say`Undock`}
            aria-label={focusesExisting ? say`Focus its existing window` : say`Undock agent window`}
            onClick={action(card.onUndock)}>
            {focusesExisting ? "◎" : "↗"}
          </button>
        </div>
      </div>
      {!collapsed && <div className="agent-kanban-card-terminal">
        <TerminalHost id={id} sessionId={card.sessionId} open={createTerminalRuntime} onPress={keepPress} />
      </div>}
    </article>
  );
}

export function AgentKanban({ boardId, count, lanes, onLaunchAgent, createTerminalRuntime, dragType, onDrop }) {
  return (
    <div className="agent-kanban-root" data-board-id={boardId}>
      <div className="agent-kanban-toolbar">
        <div className="agent-kanban-heading">{say`Agent Kanban`}</div>
        <div className="agent-kanban-status">{say`${count} Agents`}</div>
      </div>
      <div className="agent-kanban-lanes">
        {lanes.map(({ id, title, cards }) => (
          <section key={id} className="agent-kanban-lane" data-board-id={boardId} data-lane-id={id}
            aria-label={say`${title} agents##lane`}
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
                title={say`Launch Agent`} aria-label={say`Launch Agent in ${title}`}
                onClick={action(() => onLaunchAgent?.({ boardId, laneId: id }))}>{say`Launch Agent`}</button>
            </div>
            <div className="agent-kanban-card-stack" data-board-id={boardId} data-lane-id={id}>
              {cards.length === 0 ? <div className="agent-kanban-empty">{say`Drop agents here`}</div>
                : cards.map(card => <Card key={card.id} card={card} dragType={dragType}
                    createTerminalRuntime={createTerminalRuntime} />)}
            </div>
          </section>
        ))}
      </div>
    </div>
  );
}
