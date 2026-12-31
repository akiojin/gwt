import { chooseFiles } from "../hosts/file-input.js";
import { say } from "../../../web/say.js";

// The files of a message to an agent: chosen, still being added, or refused
// with the reason. What they are is decided by `composer-files.js`.
const Clip = () => (
  <svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" focusable="false">
    <path d="m20 11-8.5 8.5a5 5 0 0 1-7-7L13 4a3.4 3.4 0 0 1 4.8 4.8l-8.4 8.4a1.7 1.7 0 0 1-2.4-2.4L14.5 7" /></svg>
);

export const AttachButton = ({ disabled, onChoose }) => (
  <button type="button" className="task-files__attach" data-action="add-files" aria-label={say`Attach files`} title={say`Attach files`} disabled={disabled}
    onClick={event => chooseFiles(event.currentTarget.ownerDocument, onChoose)}><Clip /></button>
);

export function ComposerFiles({ files, disabled, actions }) {
  if (!files.length) return null;
  return (
    <ul className="task-files" aria-label={say`Files to send`}>{files.map(({ id, name, preview, state, error }) => (
      <li key={id} data-file={name} data-file-state={state}>
        {preview ? <img src={preview} alt="" /> : <Clip />}
        <span className="task-files__name"><b title={name}>{name}</b>
          {state === "adding" ? <small role="status">{say`Adding…`}</small> : state === "failed" ? <small role="alert">{error}</small> : null}</span>
        {state === "failed" ? <button type="button" className="text-button" data-action="retry-file" disabled={disabled} onClick={() => actions.retryFile(id)}>{say`Try again`}</button> : null}
        <button type="button" className="task-files__remove" aria-label={say`Remove ${name}`} title={say`Remove`} disabled={disabled} onClick={() => actions.removeFile(id)}>×</button>
      </li>
    ))}</ul>
  );
}

// The names under a message that was sent.
export const SentFiles = ({ files }) => (
  <ul className="task-files task-files--sent" aria-label={say`Files`}>{files.map((name, index) => <li key={index} data-file={name}><Clip /><span className="task-files__name"><b title={name}>{name}</b></span></li>)}</ul>
);
