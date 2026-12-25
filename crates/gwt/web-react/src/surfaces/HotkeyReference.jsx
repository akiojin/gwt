import { useFocusTrap } from "../hosts/useFocusTrap.js";
import { useStoreSelector } from "../store/useStoreSelector.js";

const GROUPS = [
  ["Navigation", [["Board surface", "⌘ B"], ["Issue surface", "⌘ G"], ["Logs surface", "⌘ L"]]],
  ["Help", [["This card", "⌘ ?"], ["Close overlay", "Esc"]]],
];
const selectOpen = state => state.open;

export function HotkeyReference({ store, onClose }) {
  const open = useStoreSelector(store, selectOpen);
  const card = useFocusTrap(open, null, { focusDialog: true });
  return (
    <div className="op-hotkey-overlay" id="op-hotkey-overlay" data-open={open ? "true" : undefined} aria-hidden={open ? undefined : "true"}
      onClick={event => { if (event.target === event.currentTarget) onClose(); }}
      onKeyDown={event => { if (open && event.key === "Escape") { event.preventDefault(); onClose(); } }}>
      <div className="op-hotkey-card" role="dialog" aria-modal="true" aria-label="Hotkey reference" tabIndex={-1} ref={card}>
        <h2 className="op-hotkey-card__title">Operator Hotkeys</h2>
        {GROUPS.map(([title, rows]) => (
          <div className="op-hotkey-card__group" key={title}>
            <h3 className="op-hotkey-card__group-title">{title}</h3>
            {rows.map(([name, keys]) => (
              <div className="op-hotkey-card__row" key={name}><span>{name}</span><kbd className="op-kbd">{keys}</kbd></div>
            ))}
          </div>
        ))}
      </div>
    </div>
  );
}
