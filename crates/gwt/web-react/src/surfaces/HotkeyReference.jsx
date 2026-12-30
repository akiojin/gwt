import { useEffect } from "react";
import { SheetClose } from "../components/SheetClose.jsx";
import { useFocusTrap } from "../hosts/useFocusTrap.js";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { say } from "../../../web/say.js";

const selectOpen = state => state.open;

// The keys come from the table that registers them (shortcuts.js).
export function HotkeyReference({ store, groups, onClose }) {
  const open = useStoreSelector(store, selectOpen);
  const card = useFocusTrap(open, null, { focusDialog: true });
  // A shortcut can move the focus into a terminal while the card is open.
  useEffect(() => {
    if (!open) return undefined;
    const document = card.current.ownerDocument;
    const onKeyDown = event => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      onClose();
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);
  return (
    <div className="op-hotkey-overlay" id="op-hotkey-overlay" data-open={open ? "true" : undefined} aria-hidden={open ? undefined : "true"}
      onClick={event => { if (event.target === event.currentTarget) onClose(); }}>
      <div className="op-hotkey-card" role="dialog" aria-modal="true" aria-label={say`Keyboard shortcuts`} tabIndex={-1} ref={card}>
        <div className="op-hotkey-card__head">
          <h2 className="op-hotkey-card__title">{say`Keyboard shortcuts`}</h2>
          <SheetClose onClose={onClose} />
        </div>
        {groups.map(({ title, rows }) => (
          <div className="op-hotkey-card__group" key={title}>
            <h3 className="op-hotkey-card__group-title">{title}</h3>
            {rows.map(({ label, keys }) => (
              <div className="op-hotkey-card__row" key={label}>
                <span>{label}</span>
                <span className="op-hotkey-card__keys">{keys.map(key => <kbd className="op-kbd" key={key}>{key}</kbd>)}</span>
              </div>
            ))}
          </div>
        ))}
      </div>
    </div>
  );
}
