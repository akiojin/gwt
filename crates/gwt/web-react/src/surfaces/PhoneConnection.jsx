// Settings > Phone connection (Issue #6476).
import { useState } from "react";
import { CopyMark } from "../components/CopyMark.jsx";
import { Help, SettingsRow as Row } from "../components/SettingsRow.jsx";
import { useCopied } from "../hosts/useCopied.js";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { locale, said, say } from "../../../web/say.js";

const selectState = state => state;
const clock = seconds => `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
const day = unix =>
  new Date(unix * 1000).toLocaleDateString(locale, { year: "numeric", month: "short", day: "numeric" });
const clockTime = unix => new Date(unix * 1000).toLocaleTimeString(locale, { hour: "numeric", minute: "2-digit" });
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
  if (!asking) return <Row title={title} help={help}><Press onClick={() => setAsking(true)} aria-label={say`${label}: ${name}`}>{label}</Press></Row>;
  return <Row title={title} help={question}>
    <Press onClick={() => setAsking(false)}>{keep}</Press>
    <Press primary autoFocus onClick={() => { setAsking(false); onConfirm(); }}>{label}</Press>
  </Row>;
}

function Qr({ side, path }) {
  // Dark on light in both themes: many cameras do not read an inverted code.
  return <svg className="phone-qr" viewBox={`0 0 ${side} ${side}`} role="img" aria-label={say`Code for your phone`} shapeRendering="crispEdges">
    <path d={`M0 0h${side}v${side}H0z`} fill="#fff" /><path d={path} fill="#000" />
  </svg>;
}

function Copy({ onCopy }) {
  const [outcome, copy] = useCopied(() => onCopy().then(() => true), { failureStays: true });
  return <Press data-said={outcome ?? undefined} onClick={copy}><CopyMark copied={outcome === "copied"} />{{ copied: say`Copied`, failed: say`Could not copy` }[outcome] ?? say`Copy code##phone`}</Press>;
}

/// The open pairing: one thing to do at a time.
function Pairing({ pairing, page, qr, held, now, actions }) {
  const cancel = <Press onClick={actions.cancelPairing}>{say`Cancel`}</Press>;
  switch (pairing.stage) {
    case "preparing":
      return <><h4>{say`Preparing…`}</h4><Help>{say`Asking GitHub.`}</Help>{cancel}</>;
    case "ask_repository":
      return <>
        <h4>{say`Create a private repository?`}</h4>
        <Help>{say`gwt creates one empty repository, ${pairing.name}, in your GitHub account. Only you can see it. Your phone and this computer use it to find each other.`}</Help>
        <Help>{say`No code, conversation or terminal text is ever stored there. Those go directly between the two, encrypted.`}</Help>
        {held && <Help>{say`GitHub asked gwt to wait. You can continue at ${held}.`}</Help>}
        <div className="phone-actions">{cancel}{!held && <Press primary onClick={() => actions.pair(true)}>{say`Create and continue`}</Press>}</div>
      </>;
    case "approve_at_github":
      return <>
        <h4>{say`Allow this phone at GitHub`}</h4>
        <ol className="phone-steps">
          <li>{say`Only the first time: ${<Outside key="install" href={pairing.install_url}>{say`install the gwt app`}</Outside>} for the repository gwt-mobile-link only.`}</li>
          <li>{say`${<Outside key="github" href={pairing.verification_uri}>{say`Open GitHub##link`}</Outside>} and enter this code:`}</li>
        </ol>
        <output className="phone-code">{pairing.user_code}</output>
        <Help>{say`The permission covers that one repository.`}</Help>
        {cancel}
      </>;
    case "scan":
      return <>
        {qr && <Qr {...qr} />}
        <p className="phone-left">{say`Expires in ${<b key="left">{clock(Math.max(0, pairing.expires_at - now))}</b>}`}</p>
        <ol className="phone-steps">
          <li>{say`On your phone, open ${<b key="page">{page}</b>}.`}</li>
          <li>{say`On iPhone, add it to the Home Screen as the page explains, and open it from there.`}</li>
          <li>{say`Scan this code, then allow the phone here.`}</li>
        </ol>
        <Help>{say`The code works once, for one phone. It lets a phone ask for access, so do not share it.`}</Help>
        <div className="phone-actions"><Copy onCopy={actions.copyCode} />{!held && <Press onClick={() => actions.pair()}>{say`New code##phone`}</Press>}{cancel}</div>
      </>;
    case "waiting":
      return <>
        <h4>{say`Allow “${pairing.name}”?`}</h4>
        <Help>{say`Allow it only if your phone shows the same number now.`}</Help>
        <output className="phone-code">{pairing.check_code.slice(0, 3)} {pairing.check_code.slice(3)}</output>
        <Help>{say`The phone will see this project’s terminals and can type into them.`}</Help>
        <div className="phone-actions">
          <Press onClick={() => actions.refuse(pairing.request_id)}>{say`Decline`}</Press>
          {!pairing.asking && <Press primary onClick={() => actions.approve(pairing.request_id)}>{say`Allow`}</Press>}
        </div>
        {pairing.asking && <p className="phone-left" role="status">{say`gwt opened one more window on this computer, in front of the others. Press Allow this phone in it. If you do not see it, look on your other screens or press gwt in the taskbar.`}</p>}
        {pairing.problem && <p className="phone-problem" role="alert">{said(pairing.problem)}</p>}
      </>;
    case "failed":
      return <><h4>{say`The phone was not added`}</h4><Help>{said(pairing.reason)}</Help>
        {held ? <Help>{say`You can try again at ${held}.`}</Help> : <Press primary onClick={() => actions.pair()}>{say`Try again`}</Press>}</>;
    default:
      return null;
  }
}

const UNSAVED = {
  ended_access: say`gwt could not save that you ended a phone’s access, so it cut off every phone.`,
  allowed_phone: say`gwt could not save the phone you allowed, so it cut off every phone.`,
  removed_keys: say`gwt could not save that every phone’s access ended, so it cut off every phone. Their keys still work at GitHub.`,
};
const STOPPED = {
  ended_access: say`Stopped. When you turn it on again, gwt first saves that the access ended. If you quit gwt before that, the phone is allowed again.`,
  allowed_phone: say`Stopped. Turn it on again and add the phone once more.`,
  removed_keys: say`Stopped. Turn it on again and press “Remove all keys” once more. Until then, phones may be allowed again.`,
};

/// What gwt could not save about on or off, which only shows after a restart.
function Unsaved({ on, cause }) {
  return <div className="phone-problem" role="alert">
    <p>{on ? say`gwt could not save that this is on, so it turns off when gwt restarts.`
      : say`gwt could not save that this is off, so it may turn on again when gwt restarts.`}</p>
    <p>{said(cause)}</p>
  </div>;
}

/// It was on when gwt ended, and is not on again.
function Resuming({ resuming: { problem, again }, actions }) {
  return <>
    {problem && <div className="phone-problem" role="alert">
      <p>{say`This was on before gwt restarted, but it could not turn on again.`}</p>
      <p>{said(problem)}</p>
    </div>}
    <Row title={say`Connect from your phone`} help={again ? say`Turning on again…` : say`Off. Your phones cannot connect until you turn it on again.`}>
      <Press onClick={actions.turnOff}>{say`Keep off`}</Press>
      <Press primary onClick={actions.turnOn}>{say`Turn on again`}</Press>
    </Row>
  </>;
}

/// gwt turned itself off, because a restart would go back to the saved phones.
function Stopped({ stopped: { unsaved, cause }, actions }) {
  return <>
    <div className="phone-problem" role="alert">
      <p>{UNSAVED[unsaved]}</p>
      <p>{said(cause)}</p>
    </div>
    <Row title={say`Connect from your phone`} help={STOPPED[unsaved]}>
      <Press primary onClick={actions.turnOn}>{say`Turn on again`}</Press>
    </Row>
  </>;
}

/// Whether an allowed phone is here now, or when it last was. A phone that was
/// not connected since gwt keeps this says nothing.
function presenceOf(presence, now) {
  if (!presence?.last) return "";
  return presence.connected ? say`Connected since ${moment(presence.last, now)}.` : say`Last connected ${moment(presence.last, now)}.`;
}

/// What GitHub still has of phones whose access ended here.
function Withdrawals({ link, enabled, now }) {
  if (!link.revocations_left) return null;
  const until = waitOver(link.withdrawal_wait_until, now);
  const key = link.keys_left > 0;
  // Turned off, gwt asks GitHub only while somebody looks at this.
  const next = enabled
    ? until
      ? key ? say`gwt is still withdrawing its key at GitHub, and goes on at ${until}, when GitHub lets it.` : say`gwt still has to tidy up at GitHub, and goes on at ${until}, when GitHub lets it.`
      : key ? say`gwt is still withdrawing its key at GitHub and tries again by itself.` : say`gwt still has to tidy up at GitHub and tries again by itself.`
    : until
      ? key ? say`gwt is still withdrawing its key at GitHub. Open this again after ${until}, when GitHub lets gwt go on.` : say`gwt still has to tidy up at GitHub. Open this again after ${until}, when GitHub lets gwt go on.`
      : key ? say`gwt is still withdrawing its key at GitHub and tries again each time you open this.` : say`gwt still has to tidy up at GitHub and tries again each time you open this.`;
  // Turned off, gwt has no place to say what a look at GitHub ran into.
  return <Help>{[say`Access that ended here lets nobody in.`, next, !enabled && say`It needs this computer’s own GitHub account for that.`].filter(Boolean).join(" ")}</Help>;
}

/// GitHub takes the keys of all the person's phones back together, or none. So
/// a key stays there while another phone needs its own.
function Keys({ allowed, link, actions }) {
  if (!allowed && !link.keys_resting) return null;
  return <Guarded title={say`Lost a phone?`}
    help={[
      allowed ? say`Ending its access keeps it out of this computer. Its key, or one from a code that somebody saw, still works at GitHub while another phone may need its own.`
        : say`No phone is allowed here now, but a key still works at GitHub, because another computer has a phone or an old connection there.`,
      say`Whoever has such a key could see your computers’ internet addresses, disturb connections and use up your GitHub allowance.`,
    ].join(" ")}
    question={say`Remove the keys of all your phones? This computer cuts every phone off, and each phone needs a new code on each of your computers. On the others, also end the lost phone’s access.`}
    label={say`Remove all keys`} keep={say`Keep##access`} onConfirm={actions.removeKeys} />;
}

/// One allowed phone. One that was added twice stands here twice under one
/// name, so when it was added and whether it is connected tell the two apart.
function Phone({ device, presence, shared, now, actions }) {
  const added = device.added_at ? moment(device.added_at, now) : "";
  const which = shared && added ? day(device.added_at) === day(now) ? say`the ${device.name} you added at ${added}` : say`the ${device.name} you added on ${added}` : "";
  return <Guarded name={which || device.name}
    title={<>{device.name}{presence?.connected ? <span className="phone-now">{say`Connected now`}</span> : null}</>}
    help={[added && say`Added ${added}.`, presenceOf(presence, now), say`Access ends on ${day(device.expires_at)}.`].filter(Boolean).join(" ")}
    question={[which ? say`End the access of ${which}?` : say`End this phone’s access?`, which && presence?.connected && say`It is connected now.`, say`It is cut off at once and needs a new code to connect again.`].filter(Boolean).join(" ")}
    label={say`End access`} keep={say`Keep##access`} onConfirm={() => actions.endAccess(device.device_id)} />;
}

function Phones({ devices, presence, link, enabled = false, now, actions }) {
  // The one that was added last is most often the one in use.
  const allowed = devices.filter(device => !device.revoked).sort((one, other) => (other.added_at || 0) - (one.added_at || 0));
  const named = name => allowed.filter(device => device.name === name).length;
  const twice = allowed.some(device => named(device.name) > 1);
  return <>
    <h4>{say`Allowed phones (${allowed.length})`}</h4>
    {twice && <Help>{say`A phone is here once for each time you added it, also for another project. You can end the access of a line that you no longer use.`}</Help>}
    {allowed.map(device => <Phone key={device.device_id} device={device} presence={presence?.[device.device_id]} shared={named(device.name) > 1} now={now} actions={actions} />)}
    {allowed.length === 0 && <Help>{say`None yet.`}</Help>}
    <Withdrawals link={link} enabled={enabled} now={now} />
    <Keys allowed={allowed.length} link={link} actions={actions} />
    {link.keys_unconfirmed > 0 && <Row title={say`Check your phones’ access at GitHub`}
      help={say`GitHub refused to withdraw a key that no phone uses here any more. It may be gone already. To be sure, revoke gwt there; every phone then needs a new code.`}>
      <Outside href="https://github.com/settings/apps/authorizations">{say`Open on GitHub`}</Outside>
      <Press onClick={actions.keysChecked}>{say`Done`}</Press>
    </Row>}
  </>;
}

/// For a phone's network that this computer cannot reach by itself. gwt never
/// touches the router: letting the port through is the person's own step.
function FixedPort({ link: { udp_port: port, udp_port_problem: problem }, actions }) {
  if (!port) return <Row title={say`Fixed port`} help={say`Off. Only needed when mobile data cannot reach this computer. gwt then always uses one port, which you let through your router yourself.`}>
    <Press onClick={() => actions.fixedPort(true)}>{say`Use a fixed port`}</Press>
  </Row>;
  return <>
    <Guarded title={say`Fixed port: UDP ${port}`}
      help={say`In your router, forward UDP port ${port} to this computer, IPv4 only. The port is open only while a phone connects or is connected, and only your phones get an answer.`}
      question={say`Stop using this port? Remove it from your router too.`}
      label={say`Stop using it`} keep={say`Keep##access`} onConfirm={() => actions.fixedPort(false)} />
    {problem && <p className="phone-problem" role="status">{`${said(problem)} ${say`The last phone connected without it. Stop using it and turn it on again to get another number.`}`}</p>}
  </>;
}

/// GitHub carries only the first word of a new connection. The person can have
/// it asked again at once, but not before the time GitHub itself set.
function GithubProblem({ link, now, actions }) {
  const until = waitOver(link.github_wait_until, now);
  return <div className="phone-problem phone-again" role="status">
    <p>{[say`${said(link.github_problem)}.`, until && say`gwt asks again at ${until}.`, say`New connections wait until this is solved; phones already connected keep working.`].filter(Boolean).join(" ")}</p>
    {!until && <span className="settings-row-control"><Press onClick={actions.lookAgain} aria-disabled={link.looking_again || undefined}>{link.looking_again ? say`Trying…` : say`Try again now`}</Press></span>}
  </div>;
}

function Connections({ view, qr, now, actions }) {
  const { link, pairing } = view;
  const idle = pairing.stage === "none" || pairing.stage === "paired";
  const held = waitOver(link.pairing_wait_until, now);
  return <>
    {link.github_problem && <GithubProblem link={link} now={now} actions={actions} />}
    <Row title={say`Add a phone`} help={idle && held ? say`GitHub asked gwt to wait. You can show a code at ${held}.`
      : say`Show a code here, scan it with the phone, and allow the phone here. You do this once per phone.`}>
      {idle && !held && <Press primary onClick={() => actions.pair()}>{say`Show QR code`}</Press>}
    </Row>
    {!idle && <div className="phone-pairing" role="group" aria-label={say`Add a phone`}>
      <Pairing pairing={pairing} page={view.page} qr={qr} held={held} now={now} actions={actions} />
    </div>}
    <Phones devices={view.devices} presence={view.presence} link={link} enabled now={now} actions={actions} />
    {link.last_failure && <Help>{say`Last connection that did not work: ${said(link.last_failure)}.`}</Help>}
    <FixedPort link={link} actions={actions} />
    {link.repository && <Row title={say`GitHub repository`} help={say`${link.repository}, private. Your phone and this computer use it to find each other.`}>
      <Outside href={`https://github.com/${link.repository}`}>{say`Open on GitHub`}</Outside>
    </Row>}
    <Guarded title={say`Connect from your phone`} help={say`On, also after gwt restarts or updates, until you turn it off.`}
      question={say`Turn this off? Every phone is disconnected until you turn it on again.`}
      label={say`Turn off`} keep={say`Keep on`} onConfirm={actions.turnOff} />
  </>;
}

export function PhoneConnection({ store, actions }) {
  const { view, qr, error, now } = useStoreSelector(store, selectState);
  return <div className="phone-connection">
    {error && <p className="phone-problem" role="alert">{said(error)}</p>}
    {view?.unsaved_choice && <Unsaved on={view.enabled} cause={view.unsaved_choice} />}
    {!view ? !error && <Help>{say`Loading…`}</Help>
      : !view.available ? <Row title={say`Connect from your phone`} help={say`Not available in this version of gwt yet.`} />
      : view.stopped ? <Stopped stopped={view.stopped} actions={actions} />
      : !view.enabled ? <>{view.resuming ? <Resuming resuming={view.resuming} actions={actions} />
        : <Row title={say`Connect from your phone`} help={say`Off. Your phone connects directly to this computer, also from outside your home. GitHub is not asked until you turn this on.`}>
          <Press primary onClick={actions.turnOn}>{say`Turn on`}</Press>
        </Row>}
        {(view.devices.length > 0 || view.link.revocations_left > 0 || view.link.keys_resting > 0 || view.link.keys_unconfirmed > 0) && <Phones devices={view.devices} presence={view.presence} link={view.link} now={now} actions={actions} />}</>
      : <Connections view={view} qr={qr} now={now} actions={actions} />}
  </div>;
}
