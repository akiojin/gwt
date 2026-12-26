// The parts of a sheet: its title and its buttons stay in view while the
// middle scrolls.
export const Sheet = ({ title, titleId, bodyId, actions, children }) => <>
  <div className="modal-header"><h2 id={titleId}>{title}</h2></div>
  <div className="modal-body" id={bodyId}>{children}</div>
  {actions && <div className="modal-footer">{actions}</div>}
</>;
