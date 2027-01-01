import { chooseFiles } from "../hosts/file-input.js";
import { PixelIcon } from "./Pixel.jsx";

// The files of a message to an agent: chosen, still being added, or refused
// with the reason. What they are is decided by `composer-files.js`.
const Clip = () => <PixelIcon name="clip" />;

export const AttachButton = ({ disabled, onChoose }) => (
  <button type="button" className="task-files__attach" data-action="add-files" aria-label="Attach files" title="Attach files" disabled={disabled}
    onClick={event => chooseFiles(event.currentTarget.ownerDocument, onChoose)}><Clip /></button>
);

export function ComposerFiles({ files, disabled, actions }) {
  if (!files.length) return null;
  return (
    <ul className="task-files" aria-label="Files to send">{files.map(({ id, name, preview, state, error }) => (
      <li key={id} data-file={name} data-file-state={state}>
        {preview ? <img src={preview} alt="" /> : <Clip />}
        <span className="task-files__name"><b title={name}>{name}</b>
          {state === "adding" ? <small role="status">Adding…</small> : state === "failed" ? <small role="alert">{error}</small> : null}</span>
        {state === "failed" ? <button type="button" className="text-button" data-action="retry-file" disabled={disabled} onClick={() => actions.retryFile(id)}>Try again</button> : null}
        <button type="button" className="task-files__remove" aria-label={`Remove ${name}`} title="Remove" disabled={disabled} onClick={() => actions.removeFile(id)}>×</button>
      </li>
    ))}</ul>
  );
}

// The names under a message that was sent.
export const SentFiles = ({ files }) => (
  <ul className="task-files task-files--sent" aria-label="Files">{files.map((name, index) => <li key={index} data-file={name}><Clip /><span className="task-files__name"><b title={name}>{name}</b></span></li>)}</ul>
);
