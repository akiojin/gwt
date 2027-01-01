// Settings > Phone connection (Issue #6476).
import { useState } from "react";
import { CopyMark } from "../components/CopyMark.jsx";
import { Help, SettingsRow as Row } from "../components/SettingsRow.jsx";
import { useCopied } from "../hosts/useCopied.js";
import { useStoreSelector } from "../store/useStoreSelector.js";

const selectState = state => state;
const clock = seconds => `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
const day = unix =>
  new Date(unix * 1000).toLocaleDateString("en-US", { year: "numeric", month: "short", day: "numeric" });
const clockTime = unix => new Date(unix * 1000).toLocaleTimeString("en-US", { hour: "numeric", minute: "2-digit" });
/// The clock time alone for today, with the day before that.
const moment = (unix, now) => day(unix) === day(now) ? clockTime(unix) : `${day(unix)}, ${clockTime(unix)}`;

/// A time to wait for, never named too early.
const waitOver = (unix, now) => unix > now ? moment(Math.ceil(unix / 60) * 60, now) : "";

const Outside = ({ href, children }) => <a className="phone-link" href={href} target="_blank" rel="noopener noreferrer">{children}</a>;
const Press = ({ primary = false, onClick, children, ...rest }) =>
  <button type="button" className={`wizard-button${primary ? " primary" : ""}`} onClick={onClick} {...rest}>{children}</button>;

/// A step that disconnects somebody asks once more in place.
function Guarded({ title, name = title, help, question, label, keep, onConfirm }) {
  const [asking, setAsking] = useState(false);
  if (!asking) return <Row title={title} help={help}><Press onClick={() => setAsking(true)} aria-label={`${label}: ${name}`}>{label}</Press></Row>;
  return <Row title={title} help={question}>
    <Press onClick={() => setAsking(false)}>{keep}</Press>
    <Press primary autoFocus onClick={() => { setAsking(false); onConfirm(); }}>{label}</Press>
  </Row>;
}

function Qr({ side, path }) {
  // Dark on light in both themes: many cameras do not read an inverted code.
  return <svg className="phone-qr" viewBox={`0 0 ${side} ${side}`} role="img" aria-label="Code for your phone" shapeRendering="crispEdges">
    <path d={`M0 0h${side}v${side}H0z`} fill="#fff" /><path d={path} fill="#000" />
  </svg>;
}

function Copy({ onCopy }) {
  const [said, copy] = useCopied(() => onCopy().then(() => true), { failureStays: true });
  return <Press data-said={said ?? undefined} onClick={copy}><CopyMark copied={said === "copied"} />{{ copied: "Copied", failed: "Could not copy" }[said] ?? "Copy code"}</Press>;
}

/// The open pairing: one thing to do at a time.
function Pairing({ pairing, page, qr, held, now, actions }) {
  const cancel = <Press onClick={actions.cancelPairing}>Cancel</Press>;
  switch (pairing.stage) {
    case "preparing":
      return <><h4>Preparing…</h4><Help>Asking GitHub.</Help>{cancel}</>;
    case "ask_repository":
      return <>
        <h4>Create a private repository?</h4>
        <Help>gwt creates one empty repository, {pairing.name}, in your GitHub account. Only you can see it. Your phone and this computer use it to find each other.</Help>
        <Help>No code, conversation or terminal text is ever stored there. Those go directly between the two, encrypted.</Help>
        {held && <Help>GitHub asked gwt to wait. You can continue at {held}.</Help>}
        <div className="phone-actions">{cancel}{!held && <Press primary onClick={() => actions.pair(true)}>Create and continue</Press>}</div>
      </>;
    case "approve_at_github":
      return <>
        <h4>Allow this phone at GitHub</h4>
        <ol className="phone-steps">
          <li>Only the first time: <Outside href={pairing.install_url}>install the gwt app</Outside> for the repository gwt-mobile-link only.</li>
          <li><Outside href={pairing.verification_uri}>Open GitHub</Outside> and enter this code:</li>
        </ol>
        <output className="phone-code">{pairing.user_code}</output>
        <Help>The permission covers that one repository.</Help>
        {cancel}
      </>;
    case "scan":
      return <>
        {qr && <Qr {...qr} />}
        <p className="phone-left">Expires in <b>{clock(Math.max(0, pairing.expires_at - now))}</b></p>
        <ol className="phone-steps">
          <li>On your phone, open <b>{page}</b>.</li>
          <li>On iPhone, add it to the Home Screen as the page explains, and open it from there.</li>
          <li>Scan this code, then allow the phone here.</li>
        </ol>
        <Help>The code works once, for one phone. It lets a phone ask for access, so do not share it.</Help>
        <div className="phone-actions"><Copy onCopy={actions.copyCode} />{!held && <Press onClick={() => actions.pair()}>New code</Press>}{cancel}</div>
      </>;
    case "waiting":
      return <>
        <h4>Allow “{pairing.name}”?</h4>
        <Help>Allow it only if your phone shows the same number now.</Help>
        <output className="phone-code">{pairing.check_code.slice(0, 3)} {pairing.check_code.slice(3)}</output>
        <Help>The phone will see every project on this computer, also one you add later, and can type into their terminals.</Help>
        <div className="phone-actions">
          <Press onClick={() => actions.refuse(pairing.request_id)}>Decline</Press>
          {!pairing.asking && <Press primary onClick={() => actions.approve(pairing.request_id)}>Allow</Press>}
        </div>
        {pairing.asking && <p className="phone-left" role="status">gwt opened one more window on this computer, in front of the others. Press Allow this phone in it. If you do not see it, look on your other screens or press gwt in the taskbar.</p>}
        {pairing.problem && <p className="phone-problem" role="alert">{pairing.problem}</p>}
      </>;
    case "failed":
      return <><h4>The phone was not added</h4><Help>{pairing.reason}</Help>
        {held ? <Help>You can try again at {held}.</Help> : <Press primary onClick={() => actions.pair()}>Try again</Press>}</>;
    default:
      return null;
  }
}

const UNSAVED = {
  ended_access: "gwt could not save that you ended a phone’s access, so it cut off every phone.",
  allowed_phone: "gwt could not save the phone you allowed, so it cut off every phone.",
  removed_keys: "gwt could not save that every phone’s access ended, so it cut off every phone. Their keys still work at GitHub.",
};
const STOPPED = {
  ended_access: "Stopped. When you turn it on again, gwt first saves that the access ended. If you quit gwt before that, the phone is allowed again.",
  allowed_phone: "Stopped. Turn it on again and add the phone once more.",
  removed_keys: "Stopped. Turn it on again and press “Remove all keys” once more. Until then, phones may be allowed again.",
};

/// What gwt could not save about on or off, which only shows after a restart.
function Unsaved({ on, cause }) {
  return <div className="phone-problem" role="alert">
    <p>{on ? "gwt could not save that this is on, so it turns off when gwt restarts."
      : "gwt could not save that this is off, so it may turn on again when gwt restarts."}</p>
    <p>{cause}</p>
  </div>;
}

/// It was on when gwt ended, and is not on again.
function Resuming({ resuming: { problem, again }, actions }) {
  return <>
    {problem && <div className="phone-problem" role="alert">
      <p>This was on before gwt restarted, but it could not turn on again.</p>
      <p>{problem}</p>
    </div>}
    <Row title="Connect from your phone" help={again ? "Turning on again…" : "Off. Your phones cannot connect until you turn it on again."}>
      <Press onClick={actions.turnOff}>Keep off</Press>
      <Press primary onClick={actions.turnOn}>Turn on again</Press>
    </Row>
  </>;
}

/// gwt turned itself off, because a restart would go back to the saved phones.
function Stopped({ stopped: { unsaved, cause }, actions }) {
  return <>
    <div className="phone-problem" role="alert">
      <p>{UNSAVED[unsaved]}</p>
      <p>{cause}</p>
    </div>
    <Row title="Connect from your phone" help={STOPPED[unsaved]}>
      <Press primary onClick={actions.turnOn}>Turn on again</Press>
    </Row>
  </>;
}

/// Whether an allowed phone is here now, or when it last was. A phone that was
/// not connected since gwt keeps this says nothing.
function presenceOf(presence, now) {
  if (!presence?.last) return "";
  return presence.connected ? `Connected since ${moment(presence.last, now)}. ` : `Last connected ${moment(presence.last, now)}. `;
}

/// What GitHub still has of phones whose access ended here.
function Withdrawals({ link, enabled, now }) {
  if (!link.revocations_left) return null;
  const until = waitOver(link.withdrawal_wait_until, now);
  const left = link.keys_left > 0
    ? "gwt is still withdrawing its key at GitHub"
    : "gwt still has to tidy up at GitHub";
  // Turned off, gwt asks GitHub only while somebody looks at this.
  const next = enabled
    ? until ? `, and goes on at ${until}, when GitHub lets it.` : " and tries again by itself."
    : until ? `. Open this again after ${until}, when GitHub lets gwt go on.` : " and tries again each time you open this.";
  // Turned off, gwt has no place to say what a look at GitHub ran into.
  return <Help>Access that ended here lets nobody in. {left}{next}{!enabled && " It needs this computer’s own GitHub account for that."}</Help>;
}

/// GitHub takes the keys of all the person's phones back together, or none. So
/// a key stays there while another phone needs its own.
function Keys({ allowed, link, actions }) {
  if (!allowed && !link.keys_resting) return null;
  return <Guarded title="Lost a phone?"
    help={`${allowed ? "Ending its access keeps it out of this computer. Its key, or one from a code that somebody saw, still works at GitHub while another phone may need its own."
      : "No phone is allowed here now, but a key still works at GitHub, because another computer has a phone or an old connection there."} Whoever has such a key could see your computers’ internet addresses, disturb connections and use up your GitHub allowance.`}
    question="Remove the keys of all your phones? This computer cuts every phone off, and each phone needs a new code on each of your computers. On the others, also end the lost phone’s access."
    label="Remove all keys" keep="Keep" onConfirm={actions.removeKeys} />;
}

/// One allowed phone. One that was added twice stands here twice under one
/// name, so when it was added and whether it is connected tell the two apart.
function Phone({ device, presence, shared, enabled, widening, now, actions }) {
  const added = device.added_at ? moment(device.added_at, now) : "";
  const which = shared && added ? `the ${device.name} you added ${day(device.added_at) === day(now) ? "at" : "on"} ${added}` : "";
  const access = <Guarded name={which || device.name}
    title={<>{device.name}{presence?.connected ? <span className="phone-now">Connected now</span> : null}</>}
    help={`${added && `Added ${added}. `}${presenceOf(presence, now)}Access ends on ${day(device.expires_at)}.`}
    question={`End ${which ? `the access of ${which}` : "this phone’s access"}?${which && presence?.connected ? " It is connected now." : ""} It is cut off at once and needs a new code to connect again.`}
    label="End access" keep="Keep" onConfirm={() => actions.endAccess(device.device_id)} />;
  if (device.all_projects) return access;
  return <>{access}<OneProject name={which || device.name} device={device} enabled={enabled} widening={widening} actions={actions} /></>;
}

/// A phone from before one permission covered every project. It stays at the one
/// of its code until the person says so in gwt's own window.
function OneProject({ name, device, enabled, widening, actions }) {
  const own = widening?.device_id === device.device_id ? widening : null;
  return <>
    <Row title="One project only" help={enabled ? "This phone was allowed for one project. You can allow it every project on this computer. It needs no new code." : "This phone was allowed for one project. Turn this on to allow it every project."}>
      {enabled && !widening?.asking && <Press onClick={() => actions.allowAllProjects(device.device_id)} aria-label={`Allow all projects: ${name}`}>Allow all projects</Press>}
    </Row>
    {own?.asking && <p className="phone-left" role="status">gwt opened one more window on this computer, in front of the others. Press Allow all projects in it. If you do not see it, look on your other screens or press gwt in the taskbar.</p>}
    {own?.problem && <p className="phone-problem" role="alert">{own.problem}</p>}
  </>;
}

function Phones({ devices, presence, link, enabled = false, widening, now, actions }) {
  // The one that was added last is most often the one in use.
  const allowed = devices.filter(device => !device.revoked).sort((one, other) => (other.added_at || 0) - (one.added_at || 0));
  const named = name => allowed.filter(device => device.name === name).length;
  const twice = allowed.some(device => named(device.name) > 1);
  return <>
    <h4>Allowed phones ({allowed.length})</h4>
    {twice && <Help>A phone is here once for each time you added it. You can end the access of a line that you no longer use.</Help>}
    {allowed.map(device => <Phone key={device.device_id} device={device} presence={presence?.[device.device_id]} shared={named(device.name) > 1} enabled={enabled} widening={widening} now={now} actions={actions} />)}
    {allowed.length === 0 && <Help>None yet.</Help>}
    <Withdrawals link={link} enabled={enabled} now={now} />
    <Keys allowed={allowed.length} link={link} actions={actions} />
    {link.keys_unconfirmed > 0 && <Row title="Check your phones’ access at GitHub"
      help="GitHub refused to withdraw a key that no phone uses here any more. It may be gone already. To be sure, revoke gwt there; every phone then needs a new code.">
      <Outside href="https://github.com/settings/apps/authorizations">Open on GitHub</Outside>
      <Press onClick={actions.keysChecked}>Done</Press>
    </Row>}
  </>;
}

/// For a phone's network that this computer cannot reach by itself. gwt never
/// touches the router: letting the port through is the person's own step.
function FixedPort({ link: { udp_port: port, udp_port_problem: problem }, actions }) {
  if (!port) return <Row title="Fixed port" help="Off. Only needed when mobile data cannot reach this computer. gwt then always uses one port, which you let through your router yourself.">
    <Press onClick={() => actions.fixedPort(true)}>Use a fixed port</Press>
  </Row>;
  return <>
    <Guarded title={`Fixed port: UDP ${port}`}
      help={`In your router, forward UDP port ${port} to this computer, IPv4 only. The port is open only while a phone connects or is connected, and only your phones get an answer.`}
      question="Stop using this port? Remove it from your router too."
      label="Stop using it" keep="Keep" onConfirm={() => actions.fixedPort(false)} />
    {problem && <p className="phone-problem" role="status">{problem} The last phone connected without it. Stop using it and turn it on again to get another number.</p>}
  </>;
}

/// GitHub carries only the first word of a new connection. The person can have
/// it asked again at once, but not before the time GitHub itself set.
function GithubProblem({ link, now, actions }) {
  const until = waitOver(link.github_wait_until, now);
  return <div className="phone-problem phone-again" role="status">
    <p>{link.github_problem}.{until && ` gwt asks again at ${until}.`} New connections wait until this is solved; phones already connected keep working.</p>
    {!until && <span className="settings-row-control"><Press onClick={actions.lookAgain} aria-disabled={link.looking_again || undefined}>{link.looking_again ? "Trying…" : "Try again now"}</Press></span>}
  </div>;
}

function Connections({ view, qr, now, actions }) {
  const { link, pairing } = view;
  const idle = pairing.stage === "none" || pairing.stage === "paired";
  const held = waitOver(link.pairing_wait_until, now);
  return <>
    {link.github_problem && <GithubProblem link={link} now={now} actions={actions} />}
    <Row title="Add a phone" help={idle && held ? `GitHub asked gwt to wait. You can show a code at ${held}.`
      : "Show a code here, scan it with the phone, and allow the phone here. You do this once per phone, for all projects."}>
      {idle && !held && <Press primary onClick={() => actions.pair()}>Show QR code</Press>}
    </Row>
    {!idle && <div className="phone-pairing" role="group" aria-label="Add a phone">
      <Pairing pairing={pairing} page={view.page} qr={qr} held={held} now={now} actions={actions} />
    </div>}
    <Phones devices={view.devices} presence={view.presence} link={link} enabled widening={view.widening} now={now} actions={actions} />
    {link.last_failure && <Help>Last connection that did not work: {link.last_failure}.</Help>}
    <FixedPort link={link} actions={actions} />
    {link.repository && <Row title="GitHub repository" help={`${link.repository}, private. Your phone and this computer use it to find each other.`}>
      <Outside href={`https://github.com/${link.repository}`}>Open on GitHub</Outside>
    </Row>}
    <Guarded title="Connect from your phone" help="On, also after gwt restarts or updates, until you turn it off."
      question="Turn this off? Every phone is disconnected until you turn it on again."
      label="Turn off" keep="Keep on" onConfirm={actions.turnOff} />
  </>;
}

export function PhoneConnection({ store, actions }) {
  const { view, qr, error, now } = useStoreSelector(store, selectState);
  return <div className="phone-connection">
    {error && <p className="phone-problem" role="alert">{error}</p>}
    {view?.unsaved_choice && <Unsaved on={view.enabled} cause={view.unsaved_choice} />}
    {!view ? !error && <Help>Loading…</Help>
      : !view.available ? <Row title="Connect from your phone" help="Not available in this version of gwt yet." />
      : view.stopped ? <Stopped stopped={view.stopped} actions={actions} />
      : !view.enabled ? <>{view.resuming ? <Resuming resuming={view.resuming} actions={actions} />
        : <Row title="Connect from your phone" help="Off. Your phone connects directly to this computer, also from outside your home. GitHub is not asked until you turn this on.">
          <Press primary onClick={actions.turnOn}>Turn on</Press>
        </Row>}
        {(view.devices.length > 0 || view.link.revocations_left > 0 || view.link.keys_resting > 0 || view.link.keys_unconfirmed > 0) && <Phones devices={view.devices} presence={view.presence} link={view.link} now={now} actions={actions} />}</>
      : <Connections view={view} qr={qr} now={now} actions={actions} />}
  </div>;
}
