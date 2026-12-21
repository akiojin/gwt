export function BoardComposer({ reply, onJump, onCancel, works, generalKey, target,
  title, body, submitting, onTarget, onTitle, onBody, onSubmit }) {
  function handleKeyDown(event) {
    if (event.key === "Enter" && event.shiftKey && !event.nativeEvent.isComposing) {
      event.preventDefault();
      if (!submitting) onSubmit();
    }
  }

  return <>
    {reply && <div className="board-reply-banner">
      <span className="board-reply-banner-text">{reply}</span>
      <button type="button" className="text-button" onClick={onJump}>Jump to original</button>
      <button type="button" className="icon-button" aria-label="Cancel reply" onClick={onCancel}>×</button>
    </div>}
    <label className="board-composer-to">
      <span className="mock-label">To</span>
      <select className="board-composer-to-select settings-select" value={target}
        onChange={event => onTarget(event.target.value)}>
        <option value={generalKey}>General (broadcast)</option>
        {works.map(work => <option key={work.id} value={work.id}>
          {work.titleSummary || work.title || work.branch || work.id}
        </option>)}
      </select>
    </label>
    <label className="board-composer-field board-composer-title-field">
      <span className="mock-label">Title (optional)</span>
      <input type="text" className="board-title-input" maxLength={150}
        placeholder="Short subject for this post" value={title}
        onChange={event => onTitle(event.target.value)} />
    </label>
    <label className="board-composer-field">
      <span className="mock-label">Share a Board update</span>
      <textarea className="board-textarea board-scroll-surface" value={body}
        placeholder="Share the current state, next action, or blocker"
        onChange={event => onBody(event.target.value)} onKeyDown={handleKeyDown} />
    </label>
    <div className="board-composer-actions">
      <button type="button" className="wizard-button primary" disabled={submitting} onClick={onSubmit}>
        {submitting ? "Saving..." : "Post"}
      </button>
    </div>
  </>;
}
