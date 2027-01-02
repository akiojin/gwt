import { SheetClose } from "../components/SheetClose.jsx";
import { useFocusTrap } from "../hosts/useFocusTrap.js";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { say } from "../../../web/say.js";

const selectOpen = state => state.open;

// "How to use gwt": one row for each question, which opens its answer.
export function Guide({ store, topics, onClose }) {
  const open = useStoreSelector(store, selectOpen);
  const dialog = useFocusTrap(open);
  if (!open) return null;
  return (
    <div className="modal-backdrop open" onClick={event => { if (event.target === event.currentTarget) onClose(); }}>
      <div ref={dialog} className="modal-shell gwt-guide" role="dialog" aria-modal="true" aria-labelledby="gwt-guide-title" tabIndex={-1}
        onKeyDown={event => { if (event.key === "Escape") { event.stopPropagation(); onClose(); } }}>
        <header className="gwt-guide__head">
          <h2 id="gwt-guide-title">{say`How to use gwt`}</h2>
          <SheetClose onClose={onClose} />
        </header>
        {topics.map(({ id, title, text }) => (
          <details key={id} className="gwt-guide__topic" data-guide-topic={id}>
            <summary>{title}</summary>
            <p>{text}</p>
          </details>
        ))}
      </div>
    </div>
  );
}
