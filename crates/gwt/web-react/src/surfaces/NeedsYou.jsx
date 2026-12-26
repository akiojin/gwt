import { useRef, useState } from "react";
import { TaskMark } from "../components/TaskMark.jsx";
import { focusElement } from "../hosts/focus.js";
import { localTimeLabel, relativeTimeLabel } from "./time-labels.js";

// The Needs you tab of a project, and the same list for every project at
// `/?view=decisions` (pm-conversation-home FR-032 to FR-034). Every question is
// answered where it stands. What to show is decided by `needs-you.js`.
const COPY = {
  title: "Needs you",
  back: "Back to Home",
  waiting: "Waiting for you",
  empty: "Nothing needs you",
  emptyHint: "When the PM or an agent needs your decision, it appears here.",
  unknown: "Nothing to show yet",
  unknownHint: "Some questions could not be read, so this list may be incomplete.",
  changed: "The PM changed these first",
  toCheck: count => `${count} to check`,
  answered: "Answered",
  takenBack: "Taken back by the PM",
  deferred: "Decide later",
  recommended: "Recommended",
  own: "Answer in your own words",
  ownLabel: "Your answer",
  send: "Send answer",
  cancel: "Cancel",
  later: "Decide later",
  details: "Details",
  close: "Close details",
  ask: "Ask the PM about this",
  takeBack: "Take back the answer",
  takeBackHint: "The question waits for you again, and whoever went on with your answer is told to wait.",
  decide: "Decide this myself",
  decideHint: "The question waits for you again, and whoever went on without it is told to wait.",
  openTask: number => `Open task #${number}`,
};

const Chevron = ({ open = null }) => (
  <svg className="task-chevron" viewBox="0 0 16 16" aria-hidden="true" focusable="false"><path d={open === null ? "M6 4l4 4-4 4" : open ? "M4 10l4-4 4 4" : "M4 6l4 4 4-4"} /></svg>
);

function Time({ iso }) {
  const label = relativeTimeLabel(iso);
  return label ? <time dateTime={iso} title={localTimeLabel(iso) ?? undefined}>{label}</time> : null;
}

const Facts = ({ facts }) => <dl className="need-facts">{facts.map(({ label, value }) => <div key={label}><dt>{label}</dt><dd>{value}</dd></div>)}</dl>;

// The line a card or a closed row starts with. It opens the task while there is one.
function Head({ row, mark, note, actions }) {
  const inside = <>
    {mark}
    <span className="need-head__text"><b>{row.question}</b><small>{[note, row.issue ? `#${row.issue}` : null].filter(Boolean).join(" · ")}</small></span>
    <Time iso={row.at ?? row.createdAt} />
  </>;
  return row.issue
    ? <button type="button" className="need-head" data-need-task={row.issue} title={COPY.openTask(row.issue)} onClick={() => actions.openTask(row.projectKey, row.issue)}>{inside}<Chevron /></button>
    : <div className="need-head">{inside}</div>;
}

function Card({ card, busy, inProject, actions }) {
  const [open, setOpen] = useState(false);
  const [text, setText] = useState(null);
  const ownRef = useRef(null);
  const writing = text !== null;
  const close = () => { setText(null); focusElement(ownRef.current); };
  const send = event => {
    event.preventDefault();
    if (text.trim() && !busy) actions.answerText(card.id, text);
  };
  return (
    <article className="need-card" data-home-topic={card.id} data-decision-waiting="" aria-label={card.question}>
      <Head row={card} mark={<TaskMark state="waiting" />} note={[card.kind, card.project].filter(Boolean).join(" · ")} actions={actions} />
      <div className="need-card__body">
        {card.deferred && !card.status ? <span className="need-pill">{COPY.deferred}</span> : null}
        {card.lead ? <p className="need-card__lead">{card.lead}</p> : null}
        {card.options.length ? <div className="need-options" data-explained={card.options.some(option => option.effect) || undefined}>
          {card.options.map((option, index) => (
            <button type="button" className="wizard-button" key={index} data-home-option={index} disabled={busy} aria-label={option.label}
              aria-description={[option.recommended ? COPY.recommended : "", option.effect].filter(Boolean).join(". ") || undefined}
              onClick={() => actions.answer(card.id, index)}>
              <span>{option.label}{option.recommended ? <small>{COPY.recommended}</small> : null}</span>
              {option.effect ? <small>{option.effect}</small> : null}
            </button>
          ))}
        </div> : null}
        {writing ? (
          <form className="need-own" onSubmit={send}>
            <textarea rows={2} autoFocus aria-label={COPY.ownLabel} value={text} readOnly={busy} onInput={event => setText(event.currentTarget.value)}
              onKeyDown={event => {
                if (event.nativeEvent?.isComposing || event.keyCode === 229) return;
                if (event.key === "Escape") close();
                else if (event.key === "Enter" && !event.shiftKey) send(event);
              }} />
            <button type="submit" className="wizard-button primary" disabled={busy || !text.trim()}>{COPY.send}</button>
            <button type="button" className="text-button" onClick={close}>{COPY.cancel}</button>
          </form>
        ) : null}
        <div className="need-actions">
          {writing ? null : <button type="button" className="text-button" data-need-own ref={ownRef} disabled={busy} onClick={() => setText("")}>{COPY.own}</button>}
          <button type="button" className="text-button" data-home-defer disabled={busy} onClick={() => actions.defer(card.id)}>{COPY.later}</button>
          {card.facts.length ? <button type="button" className="text-button" data-need-details aria-expanded={open} onClick={() => setOpen(!open)}>{open ? COPY.close : COPY.details}</button> : null}
          {inProject ? <button type="button" className="text-button" data-need-ask onClick={() => actions.askAbout(card.id)}>{COPY.ask}</button> : null}
        </div>
        {open ? <Facts facts={card.facts} /> : null}
        {card.status ? <p className="gwt-home__status" role="status">{card.status}</p> : null}
        {card.error ? <p className="gwt-home__status gwt-home__status--error" role="alert">{card.error}</p> : null}
      </div>
    </article>
  );
}

const Outcome = ({ row }) => <>
  {row.status ? <p className="gwt-home__status" role="status">{row.status}</p> : null}
  {row.error ? <p className="gwt-home__status gwt-home__status--error" role="alert">{row.error}</p> : null}
</>;

function Answered({ row, busy, actions }) {
  return (
    <div className="need-answered" data-need-answered={row.id}>
      <div className="need-answered__line">
        <Head row={row} mark={<TaskMark state="done" />} note={row.answer} actions={actions} />
        {row.canReopen ? <button type="button" className="text-button" data-need-reopen disabled={busy} title={COPY.takeBackHint}
          aria-label={`${COPY.takeBack}: ${row.question}`} onClick={() => actions.reopen(row.projectKey, row.id)}>{COPY.takeBack}</button> : null}
      </div>
      <Outcome row={row} />
    </div>
  );
}

function TakenBack({ row, busy, actions }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="need-back" data-need-taken-back={row.id}>
      <button type="button" className="need-head" aria-expanded={open} onClick={() => setOpen(!open)}>
        <TaskMark state="stopped" />
        <span className="need-head__text"><b>{row.question}</b><small>{row.reason}</small></span>
        <Time iso={row.at} />
        <Chevron open={open} />
      </button>
      {open ? <div className="need-card__body">
        <Facts facts={row.facts} />
        <div className="need-actions">
          {row.canReopen ? <button type="button" className="wizard-button" data-need-reopen disabled={busy} title={COPY.decideHint} onClick={() => actions.reopen(row.projectKey, row.id)}>{COPY.decide}</button> : null}
          {row.issue ? <button type="button" className="text-button" onClick={() => actions.openTask(row.projectKey, row.issue)}>{COPY.openTask(row.issue)}</button> : null}
        </div>
        <Outcome row={row} />
      </div> : null}
    </div>
  );
}

const Section = ({ id, title, count, children }) => (
  <section className="need-section" data-needs={id} aria-label={title}>
    <h2>{title}<span>{count}</span></h2>
    {children}
  </section>
);

export function NeedsYou({ view, actions }) {
  const { needs, busy, inProject } = view;
  const cards = list => list.map(card => <Card key={card.id} card={card} busy={busy} inProject={inProject} actions={actions} />);
  const Title = inProject ? "h2" : "h1";
  return (
    <section className="needs-you" data-home aria-label={COPY.title}>
      <header className="needs-you__head">
        {inProject ? null : <a className="text-button" href="/">{COPY.back}</a>}
        <Title className={inProject ? "task-mark__label" : undefined}>{COPY.title}</Title>
        <p data-home-waitjump role="status">{view.waitingLabel}</p>
      </header>
      {view.notices.map(notice => <p className="gwt-home__note gwt-home__note--error" role="alert" key={notice}>{notice}</p>)}
      {needs.waiting.length ? <div className="need-cards" aria-label={COPY.waiting}>{cards(needs.waiting)}</div>
        : view.loaded && !needs.changed.length ? <div className="task-empty" data-needs-empty>
          <h2>{view.waiting === null ? COPY.unknown : COPY.empty}</h2>
          <p>{view.waiting === null ? COPY.unknownHint : COPY.emptyHint}</p>
        </div> : null}
      {needs.changed.length ? <Section id="changed" title={COPY.changed} count={COPY.toCheck(needs.changed.length)}><div className="need-cards">{cards(needs.changed)}</div></Section> : null}
      {needs.answered.length ? <Section id="answered" title={COPY.answered} count={needs.answered.length}>
        <div className="need-rows">{needs.answered.map(row => <Answered key={row.id} row={row} busy={busy} actions={actions} />)}</div>
      </Section> : null}
      {needs.takenBack.length ? <Section id="taken-back" title={COPY.takenBack} count={needs.takenBack.length}>
        <div className="need-rows">{needs.takenBack.map(row => <TakenBack key={row.id} row={row} busy={busy} actions={actions} />)}</div>
      </Section> : null}
    </section>
  );
}
