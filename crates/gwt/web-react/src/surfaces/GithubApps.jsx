import { SheetClose } from "../components/SheetClose.jsx";
import { useId, useRef } from "react";
import { StateIcon } from "../components/StateIcon.jsx";
import { useFocusTrap } from "../hosts/useFocusTrap.js";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { say } from "../../../web/say.js";

// gwt's own GitHub App: setting it up, what is left of a removed one, and
// whose name a project writes with. The host owns the state, the rules and
// the strings; see github-apps.js.
const all = state => state;
const Outside = ({ href, children }) => <a className="gwt-ghapp__link" href={href} target="_blank" rel="noopener noreferrer">{children}</a>;
const Status = ({ row }) => <span className="gwt-ghapp__status" data-tone={row.tone || undefined}><StateIcon name={row.icon} />{row.text}</span>;
const Problem = ({ text }) => (text ? <p className="gwt-ghapp__problem" role="alert">{text}</p> : null);

function Fact({ title, children }) {
  return <><dt>{title}</dt><dd>{children}</dd></>;
}

export function Dialog({ title, onClose, actions, children, ...rest }) {
  const id = useId();
  const dialog = useFocusTrap(true);
  return (
    <div className="modal-backdrop open gwt-ghapp" onKeyDown={event => { if (event.key === "Escape") { event.stopPropagation(); onClose(); } }}>
      <div ref={dialog} className="modal-shell" role="dialog" aria-modal="true" aria-labelledby={`${id}-title`} {...rest}>
        <header className="modal-header"><h2 id={`${id}-title`}>{title}</h2><SheetClose onClose={onClose} /></header>
        <div className="modal-body">{children}</div>
        <footer className="modal-footer">{actions}</footer>
      </div>
    </div>
  );
}

/** How a pull request of gwt looks on GitHub, for the name it will have. */
function Look({ copy, name }) {
  return (
    <section className="gwt-ghapp__look">
      <h3>{copy.title}</h3>
      <figure>
        <figcaption><b>{name}</b><span>"bot"</span></figcaption>
        <p>{copy.sample}</p>
        <p className="gwt-ghapp__note">— {copy.signed}</p>
      </figure>
    </section>
  );
}

/** The three steps that let this computer use an App made on another one. */
function GiveKey({ view, row, cannot, actions }) {
  const words = view.copy.giveKey;
  const file = useRef(null);
  const at = view.sheet.step;
  const button = { type: "button", className: "wizard-button primary", disabled: view.busy || Boolean(cannot) };
  const open = label => <a className="wizard-button" data-github-app-make-key href={row.settingsUrl} target="_blank" rel="noopener noreferrer" onClick={() => actions.openedKeys(row.key)}>{label}</a>;
  const controls = [
    cannot ? null : open(words.open),
    <>
      <input
        ref={file} type="file" accept=".pem" hidden data-github-app-file
        onChange={event => actions.giveKey(row.key, event.currentTarget.files[0])}
      />
      <button {...button} data-github-app-choose onClick={() => file.current.click()}>{words.choose}</button>
      {open(words.again)}
    </>,
    <span className="gwt-ghapp__status" role="status"><StateIcon name="activity" />{view.copy.busy}</span>,
  ];
  return (
    <ol className="gwt-ghapp__presses" data-github-app-steps={at}>
      {words.steps.map(([title, help], index) => (
        <li key={title} aria-current={index + 1 === at ? "step" : undefined} data-done={index + 1 < at || undefined}>
          <b>{title}</b><span>{help}</span>
          {index + 1 === at && controls[index] ? <div className="gwt-ghapp__actions">{controls[index]}</div> : null}
        </li>
      ))}
    </ol>
  );
}

function Sheet({ view, actions }) {
  const { copy, sheet } = view;
  const { row } = sheet;
  const start = row?.status === "not_created";
  const ready = Boolean(row?.done);
  const mine = row?.key === "mine";
  // An installed App needs neither a browser on this computer nor a new page.
  const cannot = row?.pressesHere || row?.needsKey ? view.cannot : "";
  return (
    <Dialog
      title={sheet.title} onClose={actions.closeSheet} data-github-app-sheet={row?.status || "loading"}
      actions={<>
        <button type="button" className="wizard-button" data-github-app-close onClick={actions.closeSheet}>{start ? copy.later : copy.close}</button>
        {row?.made ? <button type="button" className="wizard-button" data-github-app-remove disabled={view.busy} onClick={() => actions.askRemoval(true)}>{copy.remove}</button> : null}
        {row?.action ? (
          <button type="button" className="wizard-button primary" data-github-app-go disabled={view.busy || Boolean(cannot)} onClick={() => actions.go(row.key)}>{row.action}</button>
        ) : null}
      </>}
    >
      {!row ? <p role="status">{copy.loading}</p> : (
        <>
          {sheet.given ? <p className="gwt-ghapp__done" role="status"><StateIcon name="done" />{copy.giveKey.done}</p> : null}
          {start ? <p>{copy.why}</p> : row.needsKey ? <p>{copy.giveKey.lead}</p> : ready ? <p className="gwt-ghapp__done"><StateIcon name="done" />{sheet.done}</p> : (
            <div className="gwt-ghapp__state">
              <Status row={row} />
              {row.detail ? <p>{row.detail}</p> : null}
              {row.link ? <Outside href={row.link.url}>{row.link.text}</Outside> : null}
            </div>
          )}
          {cannot ? <p className="gwt-ghapp__problem" role="alert"><b>{copy.cannot}</b> {cannot}</p> : null}
          {start || ready ? <Look copy={copy.look} name={row.name || `gwt-${row.account}`} /> : null}
          <dl className="gwt-ghapp__facts">
            {row.bot ? <Fact title={copy.name}><code>{row.bot}</code></Fact> : null}
            {row.missing ? <Fact title={copy.missing}>{row.missing}</Fact> : null}
            {row.made && !mine && row.repository ? <Fact title={copy.repository}><code>{row.repository}</code></Fact> : null}
            {mine && ready ? <Fact title={copy.installed}>{row.installedOn.length ? row.installedOn.map(name => <div key={name}><code>{name}</code></div>) : copy.nowhere}</Fact> : null}
            {row.needsKey ? <Fact title={copy.giveKey.own[0]}>{copy.giveKey.own[1]}</Fact> : ready ? <Fact title={copy.key[0]}>{copy.key[1]}{row.fingerprint ? <><br /><code>{row.fingerprint}</code></> : null}</Fact> : (
              <>
                <Fact title={copy.writes[0]}>{copy.writes[1]}</Fact>
                <Fact title={copy.where}>{sheet.where}</Fact>
              </>
            )}
          </dl>
          {row.needsKey ? <GiveKey view={view} row={row} cannot={view.cannot} actions={actions} /> : null}
          {start ? (
            <section>
              <h3>{copy.stepsTitle}</h3>
              <ol className="gwt-ghapp__presses">{copy.steps.slice(0, mine ? 1 : 2).map(([press, help]) => <li key={press}><b>{press}</b><span>{help}</span></li>)}</ol>
            </section>
          ) : null}
          {ready && row.keysUrl ? <p className="gwt-ghapp__note"><b>{copy.lostKey[0]}</b> {copy.lostKey[1]} <Outside href={row.keysUrl}>{copy.lostKey[2]}</Outside></p> : null}
          {start ? <p className="gwt-ghapp__note">{copy.once} {mine ? copy.thenInstall : ""} {copy.gist}</p> : null}
          {sheet.start && !ready ? <p className="gwt-ghapp__note">{sheet.start}</p> : null}
          {start ? (
            <p className="gwt-ghapp__note">
              {copy.other}{" "}
              <button type="button" className="wizard-button" data-github-app-key disabled={view.busy || Boolean(cannot)} onClick={() => actions.addKey(row.key)}>{copy.addKey}</button>
            </p>
          ) : null}
        </>
      )}
      <p className="gwt-ghapp__note" role="status">{view.busy && !row?.needsKey ? copy.busy : ""}</p>
      {view.tab ? <p className="gwt-ghapp__problem" role="alert">{copy.blocked} <Outside href={view.tab}>{copy.openGithub}</Outside></p> : null}
      <Problem text={view.error} />
    </Dialog>
  );
}

/** Neither Enter nor Escape removes anything: the first button keeps the App. */
function Removal({ view, actions }) {
  const { copy, sheet } = view;
  const keep = () => actions.askRemoval(false);
  return (
    <Dialog
      title={sheet.removeTitle} onClose={keep} data-github-app-sheet="removal"
      actions={<>
        <button type="button" className="wizard-button" data-github-app-keep onClick={keep}>{copy.removal.cancel}</button>
        {sheet.row.fingerprint ? <button type="button" className="wizard-button" data-github-app-forget disabled={view.busy} onClick={() => actions.forgetKey(sheet.row.key)}>{copy.removal.here}</button> : null}
        <button type="button" className="wizard-button danger" data-github-app-remove-confirm disabled={view.busy} onClick={() => actions.removeApp(sheet.row.key)}>{copy.removal.confirm}</button>
      </>}
    >
      <ul className="gwt-ghapp__notes">{sheet.removeNotes.map(note => <li key={note}>{note}</li>)}</ul>
      {sheet.row.fingerprint ? (
        <p className="gwt-ghapp__note">
          {copy.removal.hereHelp} <code>{sheet.row.fingerprint}</code>{" "}
          {sheet.row.keysUrl ? <Outside href={sheet.row.keysUrl}>{copy.lostKey[2]}</Outside> : null}
        </p>
      ) : null}
      <Problem text={view.error} />
    </Dialog>
  );
}

function OwnLogin({ view, actions }) {
  const words = view.copy.identity;
  const cancel = () => actions.askLogin(false);
  return (
    <Dialog
      title={words.question} onClose={cancel} data-github-identity="question"
      actions={<>
        <button type="button" className="wizard-button" onClick={cancel}>{words.cancel}</button>
        <button type="button" className="wizard-button primary" data-github-identity-confirm onClick={actions.useLogin}>{words.back}</button>
      </>}
    ><p>{words.questionHelp}</p></Dialog>
  );
}

export function GithubAppDialogs({ store, actions }) {
  const view = useStoreSelector(store, all);
  if (view.sheet?.removing) return <Removal key="removal" view={view} actions={actions} />;
  if (view.sheet) return <Sheet key="sheet" view={view} actions={actions} />;
  return view.asking ? <OwnLogin view={view} actions={actions} /> : null;
}

function AppRow({ row, copy, actions }) {
  return (
    <div className="settings-row" data-github-app={row.key} data-status={row.status}>
      <div className="settings-row-text">
        <span className="settings-row-title">{row.title}</span>
        {row.status === "not_created" ? <p className="settings-help">{copy.offer}</p> : (
          <p className="settings-help">{row.bot ? <code>{row.bot}</code> : null} <Status row={row} />{row.usedText ? ` ${row.usedText}` : ""}</p>
        )}
      </div>
      <div className="settings-row-control">
        <button type="button" className="wizard-button" aria-label={`${row.open}: ${row.title}`} onClick={() => actions.open(row.key)}>{row.open}</button>
      </div>
    </div>
  );
}

function Leftover({ left, copy, busy, actions }) {
  const button = (label, onClick, primary = false) => (
    <button type="button" className={`wizard-button${primary ? " primary" : ""}`} aria-label={`${label}: ${left.name}`} disabled={busy} onClick={onClick}>{label}</button>
  );
  return (
    <li data-github-app-left={left.id}>
      <b><code>{left.name}</code></b>
      <ol className="gwt-ghapp__stages">
        {left.steps.map(step => (
          <li key={step.text} data-state={step.state}>
            {{ done: <StateIcon name="done" />, failed: <StateIcon name="error" />, running: <StateIcon name="activity" />, yours: <StateIcon name="decision" /> }[step.state] || null}
            {step.state === "skipped" ? say`${step.text} (${copy.skipped})` : step.state === "yours" ? say`${step.text} (${copy.yours})` : step.text}
          </li>
        ))}
      </ol>
      {left.error ? <p className="gwt-ghapp__problem">{left.error}</p> : null}
      {left.note ? <p className="gwt-ghapp__note">{left.note}</p> : null}
      <div className="gwt-ghapp__actions">
        {left.canRetry ? button(copy.retry, () => actions.retry(left.id), true) : null}
        {left.canDelete ? <Outside href={left.deleteUrl}>{left.deleteLabel}</Outside> : null}
        {left.canDelete ? button(copy.deleted, () => actions.deleted(left.id)) : null}
        {left.canKeep ? button(copy.keep, () => actions.keep(left.id)) : null}
        {!left.canRetry && !left.canDelete ? <span className="gwt-ghapp__note">{copy.working}</span> : null}
      </div>
      {left.canKeep ? <p className="gwt-ghapp__note">{copy.keepHelp}</p> : null}
    </li>
  );
}

export function GithubApps({ store, actions }) {
  const view = useStoreSelector(store, all);
  const { copy, apps: rows, leftovers } = view;
  const error = view.sheet || view.asking ? "" : view.error;
  return (
    <section className="gwt-ghapp__apps" aria-label={copy.app} data-github-apps>
      <div className="settings-card">
        {rows.map(row => <AppRow key={row.key} row={row} copy={copy} actions={actions} />)}
        {rows.length ? null : (
          <div className="settings-row"><div className="settings-row-text">
            <span className="settings-row-title">{copy.app}</span>
            <p className="settings-help">{copy.loading}</p>
          </div></div>
        )}
      </div>
      <Problem text={error} />
      {leftovers.length ? (
        <div className="gwt-ghapp__left" data-github-app-leftovers>
          <h4>{copy.leftovers.title} <span>{leftovers.length}</span></h4>
          <p className="gwt-ghapp__note">{copy.leftovers.lead}</p>
          <ul className="gwt-ghapp__list">{leftovers.map(left => <Leftover key={left.id} left={left} copy={copy.leftovers} busy={view.busy} actions={actions} />)}</ul>
        </div>
      ) : null}
    </section>
  );
}

export function GithubIdentity({ store, actions }) {
  const view = useStoreSelector(store, all);
  const { copy, here, uses } = view;
  const words = copy.identity;
  const none = view.loaded && !here;
  return (
    <section className="gwt-ghapp__identity" aria-label={words.title} data-github-identity-section={uses ? "app" : "login"}>
      <h3 className="settings-card-title">{words.title}</h3>
      <div className="settings-card">
        <div className="settings-row">
          <div className="settings-row-text">
            <span className="settings-row-title">{uses ? words.app : words.own}</span>
            <p className="settings-help">{uses && here?.bot ? <><code>{here.bot}</code> </> : null}{none ? words.noRepository : view.otherOwner ? view.otherOwner : uses ? words.appHelp : words.ownHelp}</p>
            <Problem text={view.stopped || (view.sheet || view.asking ? "" : view.error)} />
          </div>
          {here && !view.otherOwner ? (
            <div className="settings-row-control">
              {here.status === "ready" ? null : <button type="button" className="wizard-button" onClick={() => actions.open(here.key)}>{here.open}</button>}
              {uses
                ? <button type="button" className="wizard-button" data-github-identity-back disabled={view.busy} onClick={() => actions.askLogin(true)}>{words.back}</button>
                : here.status === "ready" ? <button type="button" className="wizard-button" data-github-identity-on disabled={view.busy} onClick={actions.useApp}>{words.use}</button> : null}
            </div>
          ) : null}
        </div>
      </div>
    </section>
  );
}

/** The App's line of the first setup; the setup draws the number before it. */
export function GithubAppSetup({ store, actions }) {
  const view = useStoreSelector(store, all);
  const { copy, setup } = view;
  return (
    <div className="gwt-ghapp__setup" data-github-app-setup={setup.ready ? "ready" : setup.impossible ? "impossible" : setup.looking ? "looking" : "open"}>
      <div className="gwt-ghapp__setup-row">
        <span className="gwt-ghapp__setup-text"><b>{copy.app}</b><span role="status">{setup.text}</span></span>
        {setup.button ? (
          <button type="button" className={`wizard-button${setup.disabled ? "" : " primary"}`} data-github-app-start aria-label={`${setup.button}: ${copy.app}`} disabled={setup.disabled} onClick={() => actions.open("mine")}>{setup.button}</button>
        ) : null}
      </div>
      {setup.byId ? (
        <p className="gwt-ghapp__note">
          {copy.setup.known}{" "}
          <button type="button" className="gwt-ghapp__textbutton" data-github-app-by-id disabled={view.busy} onClick={() => actions.addKey("mine")}>{copy.setup.byId}</button>
        </p>
      ) : null}
      <Problem text={setup.error} />
    </div>
  );
}
