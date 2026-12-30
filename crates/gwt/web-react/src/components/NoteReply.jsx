import { sendsOnEnter } from "../hosts/keys.js";
import { say, said } from "../../../web/say.js";

// Where a person answers what agents put on record. What is written is kept by
// the line that opens, so closing it loses nothing.
export function NoteReply({ state, onChange, onSend }) {
  const { text, sending, error } = state;
  const send = event => { event.preventDefault(); if (text.trim() && !sending) onSend(text); };
  return (
    <form className="task-talk__answer" onSubmit={send}>
      <textarea rows={2} aria-label={say`Your reply`} placeholder={say`Reply here. The agents that wrote are told.`} value={text} readOnly={sending}
        onChange={event => onChange(event.target.value)} onKeyDown={event => { if (sendsOnEnter(event)) send(event); }} />
      <button type="submit" className="wizard-button" data-action="reply" disabled={sending || !text.trim()}>{sending ? say`Sending…` : say`Reply`}</button>
      {error ? <p className="task-talk__error" role="alert">{said(error)}</p> : null}
    </form>
  );
}
