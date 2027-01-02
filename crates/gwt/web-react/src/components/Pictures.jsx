import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useFocusTrap } from "../hosts/useFocusTrap.js";
import { say } from "../../../web/say.js";

// Pictures that were sent: small ones in the message, and one of them large
// when it is pressed (pm-conversation-home FR-063).
const COPY = {
  open: name => say`See ${name} large`,
  of: (index, count) => say`${index + 1} of ${count}`,
  previous: say`Previous picture`,
  next: say`Next picture`,
  close: say`Close`,
};

function Viewer({ pictures, index, onShow, onClose, document }) {
  const dialog = useFocusTrap(true, null, { focusDialog: true });
  const { name, preview } = pictures[index], several = pictures.length > 1;
  const step = by => onShow((index + by + pictures.length) % pictures.length);
  const latest = useRef(null);
  latest.current = event => {
    if (event.key === "Escape") onClose();
    else if (several && event.key === "ArrowLeft") step(-1);
    else if (several && event.key === "ArrowRight") step(1);
    else return;
    event.preventDefault();
    event.stopPropagation();
  };
  useEffect(() => {
    const onKeyDown = event => latest.current(event);
    document.addEventListener("keydown", onKeyDown, true);
    return () => document.removeEventListener("keydown", onKeyDown, true);
  }, [document]);
  return createPortal(
    <div className="modal-backdrop open" data-picture-viewer="" onClick={event => { if (event.target === event.currentTarget) onClose(); }}>
      <div className="modal-shell picture-viewer" role="dialog" aria-modal="true" aria-label={name} tabIndex={-1} ref={dialog}>
        <div className="picture-viewer__stage"><img src={preview} alt={name} /></div>
        <div className="picture-viewer__foot">
          <b title={name}>{name}</b>
          {several ? <>
            <span role="status">{COPY.of(index, pictures.length)}</span>
            <button type="button" className="wizard-button" aria-label={COPY.previous} title={COPY.previous} onClick={() => step(-1)}>‹</button>
            <button type="button" className="wizard-button" aria-label={COPY.next} title={COPY.next} onClick={() => step(1)}>›</button>
          </> : null}
          <button type="button" className="wizard-button" onClick={onClose}>{COPY.close}</button>
        </div>
      </div>
    </div>,
    document.body,
  );
}

// `onGone` hears of one that cannot be shown.
export function Pictures({ pictures, onGone }) {
  const [shown, setShown] = useState(null);
  const list = useRef(null);
  return <>
    <ul className="gwt-pictures" aria-label={say`Pictures`} data-one={pictures.length === 1 || undefined} ref={list}>
      {pictures.map(({ id, name, preview }, index, all) => <li key={id}>
        <button type="button" data-picture={name} aria-label={COPY.open(name)} title={name} onClick={() => setShown(index)}><img src={preview} alt={name} onError={() => onGone?.(all[index])} /></button>
      </li>)}
    </ul>
    {shown !== null && pictures[shown] ? <Viewer pictures={pictures} index={shown} onShow={setShown} onClose={() => setShown(null)} document={list.current.ownerDocument} /> : null}
  </>;
}
