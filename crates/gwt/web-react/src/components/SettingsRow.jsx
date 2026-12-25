// One row of a settings card: what it is, what it does, and its controls.
export const Help = ({ children, ...rest }) => <p className="settings-help" {...rest}>{children}</p>;

export function SettingsRow({ title, help = null, details = null, labelFor, stacked = false, children, ...rest }) {
  return <div className={`settings-row${stacked ? " settings-row-stacked" : ""}`} {...rest}>
    <div className="settings-row-text">
      {labelFor ? <label className="settings-row-title" htmlFor={labelFor}>{title}</label> : <span className="settings-row-title">{title}</span>}
      {help ? <Help>{help}</Help> : null}
      {details}
    </div>
    <div className="settings-row-control">{children}</div>
  </div>;
}
