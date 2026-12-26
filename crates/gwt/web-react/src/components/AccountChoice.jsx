import { useId } from "react";

const MODES = [
  { same: true, title: "Same as this computer", text: "Accounts you add to this computer are used here too." },
  { same: false, title: "Choose for this project", text: "Only the checked ones are used. One you add later is not used until you check it." },
];

// Which accounts a project uses (tools-and-accounts FR-031). `choice` comes
// from `accountChoice`; `onChoose` gets the chosen ids, or null for the same as
// this computer.
export function AccountChoice({ choice, disabled = false, onChoose }) {
  const name = useId();
  const used = choice.rows.filter(row => row.on);
  return (
    <div className="account-choice" data-account-choice={choice.same ? "same" : "chosen"}>
      <div className="account-choice__modes" role="radiogroup" aria-label="Accounts this project uses">
        {MODES.map(mode => (
          <label key={mode.title} className="account-choice__mode">
            <input type="radio" name={name} checked={mode.same === choice.same} disabled={disabled}
              onChange={() => onChoose(mode.same ? null : choice.start)} />
            <span><b>{mode.title}</b> <span>{mode.text}</span></span>
          </label>
        ))}
      </div>
      {choice.warning ? <p className="account-choice__warning" role="alert">{choice.warning}</p> : null}
      {choice.same ? (
        <ul className="account-choice__used" aria-label="Accounts in use">
          {used.map(row => <li key={row.id} data-account={row.id} data-waiting={row.usable ? undefined : ""}><b>{row.product}</b> {row.name}{row.reason ? <span className="account-choice__reason"> · {row.reason}</span> : null}</li>)}
        </ul>
      ) : (
        <ul className="account-choice__list" aria-label="Accounts of this computer">
          {choice.rows.map(row => (
            <li key={row.id}>
              <label data-account={row.id} title={row.last ? "At least one stays checked" : undefined}>
                <input type="checkbox" className="settings-checkbox" checked={row.on} disabled={disabled || row.last} onChange={() => onChoose(row.turned)} />
                <span className="account-choice__row">
                  <span><b>{row.product}</b> <span>{row.name}</span></span>{" "}
                  {row.reason ? <span className="account-choice__reason">{row.reason}</span> : null}
                </span>
              </label>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
