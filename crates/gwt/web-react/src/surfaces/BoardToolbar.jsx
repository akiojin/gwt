function Filter({ name, active, title, onClick, children }) {
  return <button type="button" className={`text-button board-${name}-filter${active ? " active" : ""}`}
    data-action={`toggle-board-${name}`} aria-pressed={active} title={title} onClick={onClick}>
    {children}
  </button>;
}

function statusText({ error, loading, submitting, loadingOlder, newEntriesAvailable, count }) {
  if (error) return error;
  if (loading) return submitting ? "Saving entry..." : "Loading coordination...";
  const entries = `${count} entr${count === 1 ? "y" : "ies"}`;
  if (loadingOlder) return `Loading earlier entries... - ${entries}`;
  return newEntriesAvailable ? `${entries} - New updates` : entries;
}

export function BoardToolbar({ status, destination, filter, workTitle, unread,
  onDestination, onAll, onForYou, onWork, onRefresh }) {
  const selected = filter === "selected_work";
  const tone = status.error ? " error" : status.loading ? " info" : "";
  return <>
    <div className="workspace-toolbar-main">
      <div className="knowledge-heading">Board chat</div>
      <div className={`board-status${tone}`}>{statusText(status)}</div>
    </div>
    <div className="workspace-toolbar-actions" onClick={event => event.stopPropagation()}>
      <button className="board-destination-chip" data-action="board-destination" type="button"
        aria-label="Board destination settings" title={destination.title}
        data-provider={destination.provider} data-signed-in={destination.signedIn}
        onClick={event => onDestination(event.currentTarget)}>
        <span className="board-destination-dot" />
        <span className="board-destination-text">{destination.text}</span>
        <span className="board-destination-gear">⚙</span>
      </button>
      <Filter name="all" active={filter === "all"} onClick={onAll}>All</Filter>
      <Filter name="for-you" active={filter === "for_you"} onClick={onForYou}>
        {unread > 0 ? `For you (${unread})` : "For you"}
      </Filter>
      <Filter name="workspace" active={selected || filter === "workspace"}
        title={selected ? workTitle : "Active works"} onClick={onWork}>
        {selected ? "This work" : "Work"}
      </Filter>
      <button type="button" className="icon-button" data-action="refresh-board"
        aria-label="Refresh board" onClick={onRefresh}>↻</button>
    </div>
  </>;
}
