// The places the Board's parts are mounted into. It is drawn once: the parts
// draw themselves, so nothing here changes while the Board is open.
export function BoardFrame() {
  return <div className="board-root">
    <div className="board-layout">
      <div className="board-chat-shell">
        <div className="board-toolbar" />
        <div className="board-timeline-scroll board-scroll-surface workspace-scroll">
          <div className="board-timeline" />
        </div>
        <div className="board-composer-bar"><div className="board-composer-pane" /></div>
      </div>
      <aside className="board-works" aria-label="Posts by work" />
    </div>
  </div>;
}
