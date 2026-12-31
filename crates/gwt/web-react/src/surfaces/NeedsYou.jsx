import { useEffect, useRef, useState } from "react";
import { DecisionOptions } from "../components/DecisionOptions.jsx";
import { MovingRows } from "../components/MovingRows.jsx";
import { RollingNumber } from "../components/RollingNumber.jsx";
import { RULE_WORDS, RuleMark, RuleStops } from "../components/RuleMark.jsx";
import { TaskMark } from "../components/TaskMark.jsx";
import { focusElement } from "../hosts/focus.js";
import { isComposing, sendsOnEnter } from "../hosts/keys.js";
import { scrollIntoCenter } from "../hosts/scroll.js";
import { localTimeLabel, relativeTimeLabel } from "./time-labels.js";
import { isPast } from "../../../web/recent.js";
import { say } from "../../../web/say.js";

// The Needs you tab of a project, and the same list for every project at
// `/?view=decisions` (pm-conversation-home FR-032 to FR-034). Every question is
// answered where it stands. What to show is decided by `needs-you.js`.
const COPY = {
  title: say`Needs you`,
  back: say`Back to Home`,
  waiting: say`Questions`,
  empty: say`Nothing needs you`,
  emptyHint: say`When the PM or an agent needs your decision, it appears here.`,
  unknown: say`Nothing to show yet`,
  unknownHint: say`Some questions could not be read, so this list may be incomplete.`,
  changed: say`The PM changed these first`,
  toCheck: count => say`${count} to check`,
  asking: say`Waiting in a terminal`,
  openTerminal: say`Open its terminal`,
  checks: say`Merged, ready for you to check`,
  answered: say`Answered`,
  find: say`Find an earlier answer`,
  findHint: say`Words from the question or the answer, or #42`,
  found: count => count === 1 ? say`1 answer` : say`${count} answers`,
  notFound: say`No earlier answer has these words.`,
  more: say`Show older answers`,
  unrecorded: count => say`${count} not written down yet`,
  unrecordedHint: say`The PM or the agent writes an answer into the task's Issue or the spec, so that later work finds it.`,
  takenBack: say`Taken back by the PM`,
  showTakenBack: say`Show these questions`,
  hideTakenBack: say`Hide these questions`,
  deferred: say`Decide later`,
  old: days => say`Asked ${days} days ago. It may not matter any more.`,
  own: say`Answer in your own words`,
  ownLabel: say`Your answer`,
  send: say`Send answer`,
  cancel: say`Cancel`,
  later: say`Decide later`,
  details: say`Details`,
  close: say`Close details`,
  ask: say`Ask the PM about this`,
  takeBack: say`Take back the answer`,
  takeBackHint: say`The question waits for you again, and whoever went on with your answer is told to wait.`,
  decide: say`Decide this myself`,
  times: count => say`Changed ${count} times, the newest first. Your answer counts for all of them.`,
  why: say`Why`,
  where: say`Where`,
  when: say`When`,
  decideHint: say`The question waits for you again, and whoever went on without it is told to wait.`,
  whereBothFit: say`Where both fit`,
  holdsFor: say`Holds for`,
  youSaid: say`You said`,
  openTask: number => say`Open task #${number}`,
};

// More runs of one operation than this wait behind Details.
const SHOWN_CHANGES = 3;

// A short list needs no search.
const FIND_FROM = 5;

const Chevron = ({ open = null }) => (
  <svg className="task-chevron" viewBox="0 0 16 16" aria-hidden="true" focusable="false"><path d={open === null ? "M6 4l4 4-4 4" : open ? "M4 10l4-4 4 4" : "M4 6l4 4 4-4"} /></svg>
);

function Time({ iso }) {
  const label = relativeTimeLabel(iso);
  return label ? <time dateTime={iso} title={localTimeLabel(iso) ?? undefined}>{label}</time> : null;
}

const Facts = ({ facts }) => <dl className="need-facts">{facts.map(({ label, value }) => <div key={label}><dt>{label}</dt><dd>{value}</dd></div>)}</dl>;

// What the PM changed, or asks to change: the value before, then the one after.
function Changes({ changes: { list, place }, all }) {
  const shown = all ? list : list.slice(0, SHOWN_CHANGES);
  return shown.map(({ id, at, reason, rows }) => (
    <dl className="need-facts need-change" data-need-change key={id}>
      {rows.map(({ label, before, after }, index) => <div key={index}><dt>{label}</dt><dd>{before === null ? null : <><s>{before}</s>{" → "}</>}<b>{after}</b></dd></div>)}
      {reason ? <div><dt>{COPY.why}</dt><dd>{reason}</dd></div> : null}
      {place ? <div><dt>{COPY.where}</dt><dd>{place}</dd></div> : null}
      {at ? <div><dt>{COPY.when}</dt><dd><time dateTime={at}>{localTimeLabel(at)}</time></dd></div> : null}
    </dl>
  ));
}

const RuleLine = ({ rule: { kind, text }, gone = false }) => (
  <div className="rule-line" data-rule={kind} data-gone={gone || undefined}>
    <RuleMark kind={kind} />
    <p><b>{RULE_WORDS[kind].title}</b>{gone ? <s>{text}</s> : <span>{text}</span>}</p>
  </div>
);

// The rule as it will be followed, word for word, and what the user said.
function RuleAsked({ rule: { old, now, ends, stops, freed, beside, holdsFor, said } }) {
  return (
    <div className="rule-asked" data-rule-asked={now.kind}>
      {old ? <RuleLine rule={old} gone /> : null}
      <RuleLine rule={now} gone={ends} />
      {ends ? null : <p className="rule-asked__says">{RULE_WORDS[now.kind].says}</p>}
      <RuleStops words={stops} />
      <RuleStops words={freed} freed />
      <Facts facts={[...(beside ? [{ label: COPY.whereBothFit, value: beside }] : []), { label: COPY.holdsFor, value: holdsFor }, { label: COPY.youSaid, value: said }]} />
    </div>
  );
}

// The line a card or a closed row starts with. It opens the task while there is one.
function Head({ row, mark, note, actions }) {
  const inside = <>
    {mark}
    <span className="need-head__text"><b>{row.question}</b><small>{[note, row.issue ? `#${row.issue}` : null].filter(Boolean).join(" · ")}</small></span>
    <Time iso={row.at ?? row.createdAt} />
  </>;
  return row.issue || row.windowId
    ? <button type="button" className="need-head" data-need-task={row.issue ?? ""} title={row.windowId ? COPY.openTerminal : COPY.openTask(row.issue)} onClick={() => actions.openTask(row.projectKey, row.issue, row.windowId)}>{inside}<Chevron /></button>
    : <div className="need-head">{inside}</div>;
}

// What a question offers, wherever it stands: its options with what each of
// them does, the person's own words, and what is known about it.
export function Answer({ card, busy, onAsk, actions }) {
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
    <div className="need-card__body">
      {card.deferred && !card.status ? <span className="need-pill">{COPY.deferred}</span> : null}
      {card.askedDaysAgo ? <p className="need-card__lead" data-need-old>{COPY.old(card.askedDaysAgo)}</p> : null}
      {card.rule ? <RuleAsked rule={card.rule} /> : null}
      {card.lead ? <p className="need-card__lead">{card.lead}</p> : null}
      {card.changes?.times > 1 ? <p className="need-card__lead">{COPY.times(card.changes.times)}</p> : null}
      {card.changes ? <Changes changes={card.changes} all={open} /> : null}
      {card.balance.length ? <Facts facts={card.balance} /> : null}
      <DecisionOptions options={card.options} busy={busy} onAnswer={index => actions.answer(card.id, index)} />
      {writing ? (
        <form className="need-own" onSubmit={send}>
          <textarea rows={2} autoFocus aria-label={COPY.ownLabel} value={text} readOnly={busy} onInput={event => setText(event.currentTarget.value)}
            onKeyDown={event => {
              if (event.key === "Escape" && !isComposing(event)) close();
              else if (sendsOnEnter(event)) send(event);
            }} />
          <button type="submit" className="wizard-button primary" disabled={busy || !text.trim()}>{COPY.send}</button>
          <button type="button" className="text-button" onClick={close}>{COPY.cancel}</button>
        </form>
      ) : null}
      <div className="need-actions">
        {writing ? null : <button type="button" className="text-button" data-need-own ref={ownRef} disabled={busy} onClick={() => setText("")}>{COPY.own}</button>}
        <button type="button" className="text-button" data-home-defer disabled={busy} onClick={() => actions.defer(card.id)}>{COPY.later}</button>
        {card.facts.length ? <button type="button" className="text-button" data-need-details aria-expanded={open} onClick={() => setOpen(!open)}>{open ? COPY.close : COPY.details}</button> : null}
        {onAsk ? <button type="button" className="text-button" data-need-ask onClick={onAsk}>{COPY.ask}</button> : null}
      </div>
      {open ? <Facts facts={card.facts} /> : null}
      {card.status ? <p className="gwt-home__status" role="status">{card.status}</p> : null}
      {card.error ? <p className="gwt-home__status gwt-home__status--error" role="alert">{card.error}</p> : null}
    </div>
  );
}

function Card({ card, busy, inProject, asked, actions }) {
  const cardRef = useRef(null);
  // The one a link named is shown and takes the focus.
  useEffect(() => {
    if (!asked) return;
    scrollIntoCenter(cardRef.current);
    focusElement(cardRef.current);
  }, [asked]);
  return (
    <article className="need-card" data-home-topic={card.id} data-decision-waiting="" aria-label={card.question} ref={cardRef} tabIndex={-1}>
      <Head row={card} mark={<TaskMark state="waiting" />} note={[card.kind, card.project].filter(Boolean).join(" · ")} actions={actions} />
      <Answer card={card} busy={busy} onAsk={inProject ? () => actions.askAbout(card.id) : null} actions={actions} />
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
      {row.record ? <p className={`need-record${row.record.waits ? " need-record--waits" : ""}`} data-need-record title={row.record.waits ? COPY.unrecordedHint : undefined}>{row.record.text}</p> : null}
      <Outcome row={row} />
    </div>
  );
}

// The queue keeps every answer; the page shows those of the last days, and the
// rest once a person asks or searches (project-per-browser-tab FR-052).
function EarlierAnswers({ rows, find, busy, actions }) {
  const [words, setWords] = useState(find.words);
  const [all, setAll] = useState(false);
  const searching = words.trim() !== "";
  const shown = all || searching ? rows : rows.filter(row => row.record?.waits || !isPast(row.at));
  const more = () => { if (shown.length === rows.length) actions.moreAnswers(); setAll(true); };
  return (
    <Section id="answered" title={COPY.answered} count={find.unrecorded ? COPY.unrecorded(find.unrecorded) : searching ? COPY.found(find.count) : find.count}>
      {searching || find.count > FIND_FROM ? <input type="search" className="settings-input need-find" aria-label={COPY.find} placeholder={COPY.findHint} value={words}
        onInput={event => { setWords(event.currentTarget.value); actions.findAnswers(event.currentTarget.value); }} /> : null}
      {shown.length ? <div className="need-rows">{shown.map(row => <Answered key={row.id} row={row} busy={busy} actions={actions} />)}</div> : null}
      {searching && !rows.length ? <p className="gwt-home__note" role="status">{COPY.notFound}</p> : null}
      {find.count > shown.length && rows.length ? <button type="button" className="text-button" data-need-more onClick={more}>{COPY.more}</button> : null}
    </Section>
  );
}

// What the PM took back needs nothing, so it opens when a person looks for it.
function TakenBackList({ rows, busy, actions }) {
  const [open, setOpen] = useState(false);
  return (
    <Section id="taken-back" title={COPY.takenBack} count={rows.length}>
      <button type="button" className="text-button" data-need-show-taken-back aria-expanded={open} onClick={() => setOpen(!open)}>{open ? COPY.hideTakenBack : COPY.showTakenBack}</button>
      {open ? <div className="need-rows">{rows.map(row => <TakenBack key={row.id} row={row} busy={busy} actions={actions} />)}</div> : null}
    </Section>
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
    <h2>{title}<span>{typeof count === "number" ? <RollingNumber value={count} /> : count}</span></h2>
    {children}
  </section>
);

// What stands under the one that was answered takes its place.
const ORDER = ["waiting", "asking", "checks", "changed", "answered", "takenBack"];
const ROWS = ".needs-you > .need-cards > .need-card, .need-section, .task-empty";

export function NeedsYou({ view, actions }) {
  const { needs, busy, inProject } = view;
  const cards = list => list.map(card => <Card key={card.id} card={card} busy={busy} inProject={inProject} asked={card.id === view.openDecision} actions={actions} />);
  const Title = inProject ? "h2" : "h1";
  return (
    <MovingRows steady as="section" order={ORDER.map(part => needs[part].map(row => row.id).join()).join("|")} scene={needs.find.words} items={ROWS} className="needs-you" data-home aria-label={COPY.title}>
      <header className="needs-you__head">
        {inProject ? null : <a className="text-button" href="/">{COPY.back}</a>}
        <Title className={inProject ? "task-mark__label" : undefined}>{COPY.title}</Title>
        <p data-home-waitjump role="status">{view.waitingLabel}</p>
      </header>
      {view.notices.map(notice => <p className="gwt-home__note gwt-home__note--error" role="alert" key={notice}>{notice}</p>)}
      {needs.waiting.length ? <div className="need-cards" aria-label={COPY.waiting}>{cards(needs.waiting)}</div>
        : view.loaded && !needs.changed.length && !needs.checks.length && !needs.asking.length ? <div className="task-empty" data-needs-empty>
          <h2>{view.waiting === null ? COPY.unknown : COPY.empty}</h2>
          <p>{view.waiting === null ? COPY.unknownHint : COPY.emptyHint}</p>
        </div> : null}
      {needs.asking.length ? <Section id="asking" title={COPY.asking} count={needs.asking.length}>
        <div className="need-rows">{needs.asking.map(row => <div className="need-answered" key={row.id} data-need-asking={row.windowId}>
          <Head row={row} mark={<TaskMark state="waiting" />} note={row.note} actions={actions} /></div>)}</div>
      </Section> : null}
      {needs.checks.length ? <Section id="checks" title={COPY.checks} count={needs.checks.length}>
        <div className="need-rows">{needs.checks.map(row => <div className="need-answered" key={row.id} data-need-check={row.issue}>
          <Head row={row} mark={<TaskMark state="waiting" />} note={row.note} actions={actions} /></div>)}</div>
      </Section> : null}
      {needs.changed.length ? <Section id="changed" title={COPY.changed} count={COPY.toCheck(needs.changed.length)}><div className="need-cards">{cards(needs.changed)}</div></Section> : null}
      {needs.answered.length || needs.find.words ? <EarlierAnswers rows={needs.answered} find={needs.find} busy={busy} actions={actions} /> : null}
      {needs.takenBack.length ? <TakenBackList rows={needs.takenBack} busy={busy} actions={actions} /> : null}
    </MovingRows>
  );
}
