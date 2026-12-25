// One row of a settings card: what it is, what it does, and its controls.
export const Help = ({ children, ...rest }) => <p className="settings-help" {...rest}>{children}</p>;

export function SettingsRow({ title, help, details = null, stacked = false, children }) {
  return <div className={`settings-row${stacked ? " settings-row-stacked" : ""}`}>
    <div className="settings-row-text"><span className="settings-row-title">{title}</span><Help>{help}</Help>{details}</div>
    <div className="settings-row-control">{children}</div>
  </div>;
}
