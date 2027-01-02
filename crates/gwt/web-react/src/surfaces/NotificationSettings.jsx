import { useEffect, useState } from "react";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { StateIcon } from "../components/StateIcon.jsx";
import { say, said } from "../../../web/say.js";

// This computer's notifications (specs/gui/notification-toast-center.md FR-029
// and FR-031, specs/core/settings-and-profiles.md FR-012): every row says what
// it does, and quiet hours show their times next to the switch.
const COPY = {
  title: say`Notifications on this computer`,
  status: {
    on: say`On. gwt tells you here when you are not looking at the project.`,
    undecided: say`Not set up yet. Turn it on to notice a question when you are not looking at gwt.`,
    blocked: say`Blocked by this browser or this computer.`,
    unavailable: say`Not available in this browser.`,
  },
  blockedHelp: say`To allow them, open this page's site settings in the browser, or gwt under Notifications in the system settings.`,
  turnOn: say`Turn on`,
  asking: say`Waiting for your answer…`,
  loading: say`Loading settings…`,
  open: say`Choose what notifies you`,
  rows: {
    decision: [say`Needs you`, say`When a question waits for you.`],
    report: [say`Finished`, say`When an agent finishes its work.`],
    info: [say`Info`, say`When an agent fails or is interrupted, and other news.`],
    sound: [say`Sound`, say`Plays only for a question that waits for you.`],
  },
  quiet: [say`Quiet hours`, say`Between these times, only a question that waits for you notifies you. The bell and the list still show the rest.`],
  quietDecisions: [say`Hold questions back too`, say`Nothing notifies you between these times. Work that needs an answer waits until you look.`],
  from: say`From##time`,
  to: say`To##time`,
  offer: say`Tell you on this computer when a question waits for you?`,
  notify: say`Notify me`,
  later: say`Not now`,
};
const selectState = state => state;

function Row({ label, help, checked, onChange, children }) {
  return (
    <div className="notification-settings__row">
      <label className="notification-settings__switch">
        <span><b>{label}</b><small>{help}</small></span>
        <input type="checkbox" role="switch" aria-label={label} checked={checked}
          onChange={event => onChange(event.currentTarget.checked)} />
      </label>
      {children}
    </div>
  );
}

function QuietHours({ hours, save }) {
  const time = (field, label) => (
    <label>{label}
      <input type="time" key={hours[field]} defaultValue={hours[field]} required
        onBlur={event => {
          const { value } = event.currentTarget;
          if (value && value !== hours[field]) save({ quiet_hours: { [field]: value } });
        }} />
    </label>
  );
  return (
    <Row label={COPY.quiet[0]} help={COPY.quiet[1]} checked={hours.enabled}
      onChange={enabled => save({ quiet_hours: { enabled } })}>
      <div className="notification-settings__times">{time("start", COPY.from)}{time("end", COPY.to)}</div>
      {hours.enabled ? <Row label={COPY.quietDecisions[0]} help={COPY.quietDecisions[1]} checked={Boolean(hours.decisions)}
        onChange={decisions => save({ quiet_hours: { decisions } })} /> : null}
    </Row>
  );
}

function Rows({ state, actions }) {
  const { settings } = state;
  if (!settings) return <p role="status">{said(state.error) || COPY.loading}</p>;
  return (
    <>
      {Object.entries(COPY.rows).map(([field, [label, help]]) => (
        <Row key={field} label={label} help={help} checked={settings[field]}
          onChange={checked => actions.save({ [field]: checked })} />
      ))}
      <QuietHours hours={settings.quiet_hours} save={actions.save} />
      {state.error ? <p className="notification-settings__error" role="alert">{said(state.error)}</p> : null}
    </>
  );
}

export function NotificationSettings({ store, actions, compact }) {
  const state = useStoreSelector(store, selectState);
  const [open, setOpen] = useState(!compact);
  const { permission } = state;
  useEffect(() => { if (!compact) actions.refresh(); }, [actions, compact]);
  return (
    <section className="notification-settings" aria-label={COPY.title}>
      <div className="notification-settings__status" data-permission={permission}>
        <StateIcon name="bell" />
        <p><b>{COPY.title}</b> {COPY.status[permission]}{permission === "blocked" ? ` ${COPY.blockedHelp}` : ""}</p>
        {permission === "undecided" ? (
          <button type="button" data-notification-turn-on disabled={state.asking} onClick={actions.turnOn}>
            {state.asking ? COPY.asking : COPY.turnOn}
          </button>
        ) : null}
      </div>
      {compact ? (
        <button type="button" className="notification-settings__toggle" aria-expanded={open} onClick={() => setOpen(!open)}>
          {COPY.open}<StateIcon name={open ? "up" : "down"} />
        </button>
      ) : null}
      {open ? <div className="notification-settings__rows"><Rows state={state} actions={actions} /></div> : null}
    </section>
  );
}

export function NotificationOffer({ store, actions }) {
  const offered = useStoreSelector(store, state => state.offered);
  if (!offered) return null;
  return (
    <div className="notification-offer" role="status">
      <StateIcon name="bell" />
      <span>{COPY.offer}</span>
      <button type="button" data-notification-turn-on onClick={actions.turnOn}>{COPY.notify}</button>
      <button type="button" data-notification-later onClick={actions.later}>{COPY.later}</button>
    </div>
  );
}
