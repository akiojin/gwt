import { SheetClose } from "../components/SheetClose.jsx";
import { useLayoutEffect, useRef } from "react";
import { useSlidingMark } from "../hosts/useSlidingMark.js";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { useFocusTrap } from "../hosts/useFocusTrap.js";
import { focusWithoutScroll } from "../hosts/focus.js";
import { say, said } from "../../../web/say.js";

// The "Report a gwt bug" sheet (SPEC bug-report-sheet). The host decides what can
// be sent; this only draws the public text it was given.
const selectState = state => state;

// Every string this sheet shows.
const COPY = {
  title: say`Report a gwt bug`,
  tabs: { new: say`New report`, history: say`History` },
  what: say`What happened`,
  placeholder: say`What you did, and what happened`,
  goesTo: say`What gets sent`,
  destination: say`It goes to the developers of gwt as an issue on GitHub (akiojin/gwt). Anyone can read it there.`,
  empty: say`Nothing yet. What you write above appears here exactly as it will be sent.`,
  headline: say`Title`,
  error: say`Error`,
  about: say`About gwt`,
  environment: preview => `gwt ${preview.gwt_version}, ${preview.os}`,
  includeError: say`Include the last error gwt recorded`,
  removed: items => say`Hidden before sending: ${items.map(said).reduce((all, item) => say`${all}, ${item}`)}.`,
  unreadable: percent => say`${percent}% of the text is hidden. The developers may not be able to read it.`,
  names: say`gwt hides the name of this project. It cannot recognize other names, so check that no other project or person is named above.`,
  exact: say`Show the exact text`,
  only: say`Only the text above is sent, with a random report number so that gwt can find it again. Conversations, files and logs are not. If someone has already reported the same thing, yours is added to that issue as a comment.`,
  changed: say`The text changed since you read it, so nothing was sent. Check it again.`,
  cancel: say`Cancel`,
  close: say`Close`,
  send: say`Send this report`,
  sending: say`Sending…`,
  automaticTitle: say`Automatic reports`,
  automaticState: on => (on == null ? say`gwt could not read whether "Work without asking" is on in this project.` : on ? say`"Work without asking" is on in this project now.` : say`"Work without asking" is off in this project now.`),
  loading: say`Loading reports…`,
  none: say`No reports yet.`,
  author: { user: say`You`, agent: say`Agent`, automatic: say`Automatic` },
  authorTitle: {
    user: say`You wrote and sent this report here.`,
    agent: say`An agent wrote this report. It is sent only after you approve it.`,
    automatic: say`This report was sent without asking you.`,
  },
  state: { sent: say`Sent`, sending: say`Sending`, not_sent: say`Not sent`, kept: say`Kept here`, waiting: say`Waits for your answer`, uncertain: say`Arrival unknown` },
  why: { kept: say`You chose not to send it.`, waiting: say`Answer it in Needs you.` },
  issue: number => say`Open #${number}`,
  check: say`Check whether it arrived`,
  checking: say`Checking…`,
  follow: say`See what became of it`,
  followAgain: say`Check again`,
  outcome: {
    open: () => say`It is open on GitHub. The developers have not taken it up yet.`,
    working: ({ owner }) => say`The developers work on it in #${owner}.`,
    finished: ({ owner }) => say`The work in #${owner} is done and waits for a release.`,
    released: ({ version, installed }) => `${say`gwt ${version} has a change for it.`} ${installed ? say`You already have that version.` : say`Update gwt to get it.`}`,
    closed: () => say`It was closed on GitHub, and no release is recorded for it.`,
  },
  checkedAt: time => say`Checked ${time}`,
  sendAgain: say`Send again`,
  reading: say`Reading the report…`,
};

const ICONS = {
  sent: "M8 14A6 6 0 1 0 8 2a6 6 0 0 0 0 12ZM5.4 8.2l1.8 1.8 3.4-3.8",
  sending: "M13 8a5 5 0 1 1-1.6-3.7M13 2.5v3h-3",
  not_sent: "M8 14A6 6 0 1 0 8 2a6 6 0 0 0 0 12ZM8 5v3.6M8 10.9v.1",
  kept: "M4 7.5h8V13H4zM5.5 7.5V5.5a2.5 2.5 0 0 1 5 0v2",
  waiting: "M8 14A6 6 0 1 0 8 2a6 6 0 0 0 0 12ZM8 4.8V8l2.2 1.4",
  uncertain: "M8 14A6 6 0 1 0 8 2a6 6 0 0 0 0 12ZM6.3 6.4a1.8 1.8 0 1 1 2.5 1.7c-.5.2-.8.5-.8 1M8 11.2v.1",
  open: "M6 3.5 10.5 8 6 12.5",
};

function Icon({ name }) {
  return <svg className="bug-report__icon" viewBox="0 0 16 16" aria-hidden="true"><path d={ICONS[name]} /></svg>;
}

// The whole Issue, character for character: its title, then its body.
function ExactText({ text }) {
  return <pre className="bug-report__exact" tabIndex={0} aria-label={say`Exact text on GitHub`}>{`${text.title}\n\n${text.body}`}</pre>;
}

// What gwt took out reads as a mark in the text, not as the person's words.
const MASK = /(\[REDACTED[^\]]*\])/;
const Masked = ({ text }) => text.split(MASK).map((part, index) => (index % 2 ? <mark key={index} className="bug-report__hidden">{part}</mark> : part));

function Preview({ preview, current }) {
  return (
    <div className="bug-report__preview" data-bug-preview data-current={current} aria-busy={!current}>
      <h4>{COPY.headline}</h4>
      <p><Masked text={preview.title} /></p>
      <h4>{COPY.what}</h4>
      <p className="bug-report__words"><Masked text={preview.what} /></p>
      {preview.error ? <><h4>{COPY.error}</h4><p className="bug-report__words is-code"><Masked text={preview.error} /></p></> : null}
      <h4>{COPY.about}</h4>
      <p>{COPY.environment(preview)}</p>
      <details>
        <summary>{COPY.exact}</summary>
        <ExactText text={preview} />
      </details>
    </div>
  );
}

function NewReport({ state, actions, what }) {
  const { preview, lastError, context } = state;
  return (
    <>
      {context ? (
        <div className="bug-report__notice" data-tone="error"><Icon name="not_sent" /><span>{context.title ? <strong>{context.title}</strong> : null}{said(context.message)}</span></div>
      ) : null}
      <label className="bug-report__field">
        <span>{COPY.what}</span>
        <textarea ref={what} rows={4} value={state.text} placeholder={COPY.placeholder} readOnly={Boolean(state.busy)}
          onChange={event => actions.setText(event.target.value)} />
      </label>
      {lastError ? (
        <label className="bug-report__check">
          <input type="checkbox" checked={state.includeError} disabled={Boolean(state.busy)} onChange={event => actions.setIncludeError(event.target.checked)} />
          <span>{COPY.includeError}</span>
        </label>
      ) : null}
      <section className="bug-report__public" aria-labelledby="bug-report-public">
        <h3 id="bug-report-public">{COPY.goesTo}</h3>
        <p className="bug-report__meta">{COPY.destination}</p>
        {state.changed ? <p className="bug-report__notice" data-tone="error" role="alert"><Icon name="not_sent" /><span>{COPY.changed}</span></p> : null}
        {preview ? <Preview preview={preview} current={state.current} /> : <p className="bug-report__preview is-empty">{COPY.empty}</p>}
        {preview?.unreadable ? <p className="bug-report__notice" data-tone="error" data-bug-unreadable><Icon name="not_sent" /><span>{COPY.unreadable(preview.masked_percent)}</span></p> : null}
        {preview?.removed.length ? <p className="bug-report__meta" data-bug-removed>{COPY.removed(preview.removed)}</p> : null}
        {preview ? <p className="bug-report__meta">{COPY.names}</p> : null}
        <p className="bug-report__meta">{COPY.only}</p>
      </section>
    </>
  );
}

// What the developers did with a report that arrived. Read once, on a press.
function Outcome({ report, busy, actions }) {
  const { outcome } = report;
  return (
    <>
      <p className="bug-report__meta bug-report__outcome" data-bug-outcome={outcome?.stage} role="status">
        {outcome ? <><strong>{COPY.outcome[outcome.stage](outcome)}</strong> <span title={outcome.time.title}>{COPY.checkedAt(outcome.time.text)}</span></> : null}
      </p>
      <button type="button" className="wizard-button is-compact" data-bug-follow disabled={Boolean(busy)} onClick={() => actions.follow(report.id)}>
        {busy === report.id ? COPY.checking : outcome ? COPY.followAgain : COPY.follow}
      </button>
    </>
  );
}

function Report({ report, detail, busy, actions }) {
  const open = detail?.id === report.id;
  const reason = said(report.reason) || COPY.why[report.state];
  const id = `bug-report-${report.id}`;
  return (
    <li className="bug-report__row" data-report={report.id} data-state={report.state}>
      <button type="button" className="bug-report__row-head" aria-expanded={open} aria-controls={open ? id : undefined} onClick={() => actions.toggle(report.id)}>
        <Icon name="open" />
        <span className="bug-report__row-title">{report.title}</span>
        <span className="bug-report__tag" title={COPY.authorTitle[report.author]}>{COPY.author[report.author]}</span>
        <span className="bug-report__state"><Icon name={report.state} />{COPY.state[report.state]}</span>
        <span className="bug-report__meta" title={report.time.title}>{report.time.text}</span>
      </button>
      <div className="bug-report__row-foot">
        {report.state !== "sent" && reason ? <p className="bug-report__meta">{reason}</p> : null}
        {report.issue_url ? <a href={report.issue_url} target="_blank" rel="noreferrer noopener">{COPY.issue(report.issue_number)}</a> : null}
        {report.state === "sent" && report.issue_number ? <Outcome report={report} busy={busy} actions={actions} /> : null}
        {report.state === "uncertain" ? (
          <button type="button" className="wizard-button" data-bug-check disabled={Boolean(busy)} onClick={() => actions.check(report.id)}>{busy === report.id ? COPY.checking : COPY.check}</button>
        ) : null}
      </div>
      {open ? (
        <div className="bug-report__detail" id={id}>
          {detail.changed ? <p className="bug-report__notice" data-tone="error" role="alert"><Icon name="not_sent" /><span>{COPY.changed}</span></p> : null}
          {detail.text ? <ExactText text={detail.text} /> : <p className="bug-report__meta" role="status">{COPY.reading}</p>}
          {detail.canSend ? <button type="button" className="wizard-button primary" data-bug-resend disabled={Boolean(busy)} onClick={actions.resend}>{busy === report.id ? COPY.sending : COPY.sendAgain}</button> : null}
        </div>
      ) : null}
    </li>
  );
}

function History({ state, actions }) {
  const { reports } = state;
  return (
    <>
      <section className="bug-report__automatic" aria-labelledby="bug-report-automatic">
        <h3 id="bug-report-automatic">{COPY.automaticTitle}</h3>
        <p className="bug-report__meta"><strong>{say`Work without asking.`}</strong> {state.note}</p>
        <p className="bug-report__meta" data-bug-automatic>{COPY.automaticState(state.automatic)}</p>
      </section>
      {!reports ? <p className="bug-report__meta" role="status">{COPY.loading}</p>
        : reports.length ? <ul className="bug-report__rows">{reports.map(report => <Report key={report.id} report={report} detail={state.detail} busy={state.busy} actions={actions} />)}</ul>
          : <p className="bug-report__meta">{COPY.none}</p>}
    </>
  );
}

export function BugReport({ store, actions }) {
  const state = useStoreSelector(store, selectState);
  const { open, view, busy } = state;
  const dialog = useFocusTrap(open);
  const what = useRef(null);
  const tabs = useSlidingMark('[aria-pressed="true"]');
  useLayoutEffect(() => { if (open && view === "new") focusWithoutScroll(what.current); }, [open, view]);
  // An answer can remove the button that had the focus; the sheet keeps it.
  useLayoutEffect(() => {
    const sheet = dialog.current;
    if (open && sheet && !sheet.contains(sheet.ownerDocument.activeElement)) focusWithoutScroll(sheet);
  });
  const isNew = view === "new";
  return (
    <div id="bug-report" className={`modal-backdrop${open ? " open" : ""}`} aria-hidden={open ? undefined : "true"}
      onClick={event => { if (event.target === event.currentTarget) actions.close(); }}
      onKeyDown={event => { if (event.key === "Escape") { event.stopPropagation(); actions.close(); } }}>
      {open ? (
        <div className="modal-shell bug-report" role="dialog" aria-modal="true" aria-labelledby="bug-report-title" tabIndex={-1} ref={dialog}>
          <header className="bug-report__head">
            <h2 id="bug-report-title">{COPY.title}</h2>
            <div className="settings-segment bug-report__tabs" role="group" aria-label={say`View##which list is shown`} ref={tabs}>
              <button type="button" aria-pressed={isNew} onClick={actions.showNew}>{COPY.tabs.new}</button>
              <button type="button" aria-pressed={!isNew} onClick={actions.showHistory}>{COPY.tabs.history}{state.reports?.length ? <span className="bug-report__count">{state.reports.length}</span> : null}</button>
            </div>
            <SheetClose onClose={actions.close} />
          </header>
          <div className="bug-report__body" key={view}>
            {state.notice ? <p className="bug-report__notice" data-tone={state.notice.tone} role={state.notice.tone === "error" ? "alert" : "status"} data-bug-notice><Icon name={state.notice.tone === "ok" ? "sent" : state.notice.tone === "error" ? "not_sent" : "waiting"} /><span>{state.notice.text}</span></p> : null}
            {isNew ? <NewReport state={state} actions={actions} what={what} /> : <History state={state} actions={actions} />}
          </div>
          <footer className="bug-report__foot">
            {isNew && (state.problem || state.blocked) ? <p className="bug-report__meta" data-bug-blocked role={state.problem ? "alert" : undefined} data-tone={state.problem ? "error" : undefined}>{state.problem || state.blocked}</p> : null}
            <button type="button" className="wizard-button" onClick={actions.close}>{isNew ? COPY.cancel : COPY.close}</button>
            {isNew ? <button type="button" className="wizard-button primary" data-bug-send disabled={!state.sendable} onClick={actions.send}>{busy ? COPY.sending : COPY.send}</button> : null}
          </footer>
        </div>
      ) : null}
    </div>
  );
}
