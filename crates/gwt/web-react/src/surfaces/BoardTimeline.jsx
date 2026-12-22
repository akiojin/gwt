import { memo } from "react";
import { MarkdownTree } from "../hosts/MarkdownTree.jsx";

function MessageBody({ content }) {
  if (!["text", "markdown", "markdown_tree"].includes(content?.type)) {
    throw new TypeError(`Unsupported UI content: ${content?.type}`);
  }
  if (content.type === "markdown_tree") {
    return <MarkdownTree className="board-message-body" nodes={content.nodes} fallback={content.body || ""} />;
  }
  return <div className={`board-message-body${content.type === "text" ? "" : " knowledge-markdown-body"} is-plaintext`}>
    {content.body || ""}
  </div>;
}

const Message = memo(function Message({ entry, parent, originAction, focused, actions, labels }) {
  const kind = String(entry.author_kind || "").toLowerCase();
  const base = kind === "user" ? "board-message user" : kind === "system" ? "board-message system" : "board-message agent";
  const forYou = labels.mentionsSelf(entry);
  const origin = labels.origin(entry);
  return (
    <article className={`${base}${focused ? " focus-target" : ""}${forYou ? " for-you" : ""}`}
      data-agent-color={entry.agent_color || undefined} data-board-entry-id={entry.id || undefined}
      tabIndex={focused ? -1 : undefined} aria-label={forYou ? "Board post addressed to you" : undefined}>
      <div className="board-message-meta">
        {entry.agent_color && <span className="agent-dot" />}
        {`${labels.author(entry)} · ${labels.time(entry.updated_at || entry.created_at)}`}
        {labels.audience(entry).map((label, index) =>
          <span key={index} className={label === "For you" ? "board-audience-badge for-you" : "board-audience-badge"}>{label}</span>)}
        {origin && <span className="board-origin-badge">{origin}</span>}
      </div>
      {entry.parent_id && <button type="button" className="board-reply-quote" onClick={() => actions.jumpToPost(entry.parent_id)}>
        {parent ? `Reply to ${labels.author(parent)}: ${labels.preview(parent)}` : "Reply to earlier Board entry"}
      </button>}
      {entry.title && <div className="board-message-title">{entry.title}</div>}
      <MessageBody content={entry.content} />
      <div className="board-message-actions">
        <button type="button" className="board-reply-button" onClick={() => actions.reply(entry.id)}>Reply</button>
        {originAction && <button type="button" className="board-origin-button" onClick={() => actions.origin(entry)}>{originAction}</button>}
      </div>
    </article>
  );
});

export function BoardTimeline({ lanes, entriesById, agents, focusId, loading, loadingOlder,
  hasMoreBefore, hasNewerEntries, filter, actions, labels }) {
  return <>
    {hasNewerEntries && <button type="button" className="board-load-older board-load-latest"
      disabled={loading || loadingOlder} onClick={actions.latest}>Back to latest entries</button>}
    {hasMoreBefore && <button type="button" className="board-load-older" disabled={loadingOlder} onClick={actions.older}>
      {loadingOlder ? "Loading earlier entries..." : "Load earlier entries"}
    </button>}
    {!loading && !lanes.length && <div className="board-empty workspace-empty-state">
      {filter === "for_you" ? "No posts addressed to you."
        : filter === "workspace" || filter === "selected_work" ? "No posts in this Work." : "No coordination entries yet."}
    </div>}
    {lanes.map(({ key, label, entries, isGeneral, isDone, collapsed, unread }) =>
      <section key={key} data-lane-key={key}
        className={`board-lane${isGeneral ? " general" : ""}${isDone ? " done" : ""}${collapsed ? " collapsed" : ""}`}>
        <button type="button" className="board-lane-header" aria-expanded={!collapsed}
          onClick={() => actions.collapse(key, !collapsed)}>
          <span className="board-lane-caret">{collapsed ? "▸" : "▾"}</span>
          <span className="board-lane-label">{label}</span>
          <span className="board-lane-count">{entries.length}</span>
          {unread > 0 && <span className="board-lane-unread" aria-label={`${unread} unread in ${label}`}>{unread}</span>}
        </button>
        <div className="board-lane-body" hidden={collapsed}>
          {!collapsed && entries.map(entry =>
            <Message key={entry.id} entry={entry} parent={entriesById.get(entry.parent_id)}
              focused={focusId === entry.id} originAction={labels.originAction(entry, agents)} labels={labels} actions={actions} />)}
        </div>
      </section>)}
  </>;
}
