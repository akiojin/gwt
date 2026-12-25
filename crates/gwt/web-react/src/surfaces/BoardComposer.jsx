// Shift+Enter posts; Enter is a new line, and an IME conversion never posts.
export function submitOnShiftEnter(submit) {
  return event => {
    if (event.key === "Enter" && event.shiftKey && !event.nativeEvent.isComposing) {
      event.preventDefault();
      submit();
    }
  };
}

export function BoardComposer({ types, type, works, generalKey, target,
  title, body, submitting, onType, onTarget, onTitle, onBody, onSubmit }) {
  return <div className="board-composer-form">
    <div className="board-composer-row">
      <div className="board-type-choice" role="group" aria-label="Post type">
        {types.map(option => <button type="button" key={option.id} data-board-type={option.id}
          aria-pressed={type === option.id} onClick={() => onType(option.id)}>{option.label}</button>)}
      </div>
      <select className="board-composer-to-select settings-select" aria-label="Send to" value={target}
        onChange={event => onTarget(event.target.value)}>
        <option value={generalKey}>To everyone</option>
        {works.map(work => <option key={work.id} value={work.id}>{work.label}</option>)}
      </select>
    </div>
    <input type="text" className="board-title-input" maxLength={150} aria-label="Title (optional)"
      placeholder="Title (optional)" value={title} onChange={event => onTitle(event.target.value)} />
    <div className="board-composer-row is-body">
      <textarea className="board-textarea board-scroll-surface" value={body} rows={2} aria-label="Post"
        placeholder="Share with agents and the Project Manager. Posts stay on record."
        onChange={event => onBody(event.target.value)} onKeyDown={submitOnShiftEnter(onSubmit)} />
      <button type="button" className="wizard-button primary" disabled={submitting || !body.trim()} onClick={onSubmit}>
        {submitting ? "Saving..." : "Post"}
      </button>
    </div>
  </div>;
}
