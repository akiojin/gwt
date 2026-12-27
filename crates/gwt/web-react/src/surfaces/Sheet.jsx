import { SheetClose } from "../components/SheetClose.jsx";

// The parts of a sheet: its title and its buttons stay in view while the
// middle scrolls.
export const Sheet = ({ title, titleId, bodyId, actions, onClose, closing = false, children }) => <>
  <div className="modal-header"><h2 id={titleId}>{title}</h2>{onClose && <SheetClose onClose={onClose} disabled={closing} />}</div>
  <div className="modal-body" id={bodyId}>{children}</div>
  {actions && <div className="modal-footer">{actions}</div>}
</>;
