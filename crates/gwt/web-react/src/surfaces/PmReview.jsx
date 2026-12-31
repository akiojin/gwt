// Settings > PM: how each Project Manager did, counted from the records, and
// what another tool found (pm-evaluation-and-audit FR-032 to FR-034). The words
// of the other tool are only ever shown as text.
import { Help, SettingsRow } from "../components/SettingsRow.jsx";
import { SettingsButton, SettingsSwitch } from "../components/SettingsControls.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { dateAndClock } from "../../../web/time-format.js";
import { relativeTimeLabel } from "./time-labels.js";
import { say, said } from "../../../web/say.js";

const selectState = state => state;

export function lasted(seconds) {
  if (seconds < 60) return say`under 1 min`;
  if (seconds < 3600) return say`${Math.floor(seconds / 60)} min`;
  if (seconds < 86_400) return say`${Math.floor(seconds / 3600)} h`;
  const days = Math.floor(seconds / 86_400);
  return days === 1 ? say`1 day` : say`${days} days`;
}
const usually = times => (times?.count ? say`Usually ${lasted(times.median_seconds)}` : say`None`);
const sentence = (...parts) => parts.filter(Boolean).join(" ");

/** Each number with what it is out of: [what, value, more]. */
export function numbers({ overruled: over, questions, waits, levels, replies }) {
  const rows = [];
  if (over) rows.push([say`You decided otherwise`, String(over.undone + over.taken_up_again + over.other_than_recommended), sentence(
    over.undone + over.kept === 1 ? say`You undid ${over.undone} of 1 change it had made first.` : say`You undid ${over.undone} of ${over.undone + over.kept} changes it had made first.`,
    !over.taken_up_again ? "" : over.taken_up_again === 1 ? say`You decided 1 question it had taken back.` : say`You decided ${over.taken_up_again} questions it had taken back.`,
    !over.recommendations ? "" : over.recommendations === 1 ? say`You answered ${over.other_than_recommended} of 1 question otherwise than it recommended.`
      : say`You answered ${over.other_than_recommended} of ${over.recommendations} questions otherwise than it recommended.`)]);
  if (questions) rows.push([say`Questions that reached you`, String(questions.asked), questions.answered
    ? say`You answered ${questions.answered}, ${questions.as_recommended} as recommended. You marked ${questions.needless} as not needed.` : say`You answered none.`]);
  if (waits) rows.push([say`Others waited for its answer`, usually(waits.answered), sentence(
    !waits.answered.count ? say`It closed no question of an agent.` : waits.answered.count === 1 ? say`1 answer, the longest after ${lasted(waits.answered.longest_seconds)}.`
      : say`${waits.answered.count} answers, the longest after ${lasted(waits.answered.longest_seconds)}.`,
    !waits.waiting ? "" : waits.waiting === 1 ? say`1 waits now, for up to ${lasted(waits.longest_waiting_seconds)}.` : say`${waits.waiting} wait now, for up to ${lasted(waits.longest_waiting_seconds)}.`,
    !waits.not_written_down ? "" : waits.not_written_down === 1 ? say`1 answer not written down yet.` : say`${waits.not_written_down} answers not written down yet.`)]);
  if (levels) rows.push([say`The level it chose was enough`, levels.landed ? say`${levels.at_first_level} of ${levels.landed}` : say`None`, sentence(
    levels.landed ? say`Out of the tasks that were finished.` : say`No task was finished.`,
    levels.raised ? say`${levels.raised} went on at a higher level.` : "",
    levels.sent_back ? say`${levels.sent_back} came back at least once.` : "",
    levels.gave_up ? say`${levels.gave_up} more did not succeed.` : "")]);
  if (replies) rows.push([say`It replied to you`, usually(replies), !replies.count ? say`You wrote nothing in its current conversation.`
    : replies.count === 1 ? say`1 reply, the longest after ${lasted(replies.longest_seconds)}.` : say`${replies.count} replies, the longest after ${lasted(replies.longest_seconds)}.`]);
  return rows;
}

// Where a finding stands, alone or in front of what the PM replied.
const WHERE = {
  waits_for_pm: reply => reply ? say`Waits for the PM's answer: ${reply}` : say`Waits for the PM's answer.`,
  fixed: reply => reply ? say`The PM says that it is put right: ${reply}` : say`The PM says that it is put right.`,
  waits_for_user: reply => reply ? say`The PM does not agree. Home asks you who is right: ${reply}` : say`The PM does not agree. Home asks you who is right.`,
  finding_is_right: reply => reply ? say`You said that the finding is right: ${reply}` : say`You said that the finding is right.`,
  pm_is_right: reply => reply ? say`You said that the PM is right: ${reply}` : say`You said that the PM is right.`,
};

function Piece({ label, at, text }) {
  return <li><b>{said(label)}</b>{at ? <> <time dateTime={at}>{dateAndClock(at)}</time></> : null}<p>{text}</p></li>;
}

function Finding({ finding, state }) {
  return <li className="pm-review__finding" data-finding={finding.kind} data-important={state.important || undefined}>
    <b>{said(state.says)}</b>
    <p>{finding.what}</p>
    <p><span className="pm-review__label">{say`Better:`}</span> {finding.should}</p>
    <p className="pm-review__state" data-finding-state={state.state}>{WHERE[state.state](state.reply?.text)}</p>
    <details><summary>{say`What it rests on`}</summary>
      <ul><Piece {...finding.about} />{finding.evidence.map((piece, index) => <Piece key={index} {...piece} />)}</ul>
    </details>
  </li>;
}

function why({ why: reason, version }) {
  if (reason === "release") return say`before release ${version}`;
  return reason === "asked" ? say`because you asked` : "";
}

function Check({ check }) {
  const { findings, states } = check;
  return <section className="pm-review__check" data-check={check.id}>
    <h5>{say`${<time key="at" dateTime={check.at}>{dateAndClock(check.at)}</time>} by ${check.tool}`} {why(check)}</h5>
    <Help>{sentence(
      check.same_tool && say`This is the tool the PM uses itself: no other one was there.`,
      check.records === 1 ? say`It read 1 record.` : say`It read ${check.records} records.`, check.left > 0 && say`${check.left} are left for the next check.`)}</Help>
    {findings.length ? <ul className="pm-review__findings">{findings.map((finding, index) => <Finding key={finding.id} finding={finding} state={states[index]} />)}</ul>
      : <p>{say`It found nothing wrong.`}</p>}
  </section>;
}

function Question({ item, busy, onMark }) {
  return <SettingsRow title={item.question} help={say`You answered: ${item.answer} (${dateAndClock(item.answered_at)})`} data-question={item.id}>
    <SettingsButton aria-pressed={item.needless} disabled={busy} onClick={() => onMark(item.id, !item.needless)}
      aria-label={item.needless ? say`This was not needed: ${item.question}` : say`Not needed: ${item.question}`}>{item.needless ? say`✓ Not needed` : say`Not needed`}</SettingsButton>
  </SettingsRow>;
}

function Shown({ shown, row, busy, actions }) {
  const { evaluation, questions, checks } = shown;
  return <div className="pm-review__shown" data-pm-review-shown={shown.project_key}>
    <h4>{say`The last 7 days`}</h4>
    {evaluation.unread.map(text => <Help key={text} role="alert">{said(text)}</Help>)}
    <dl className="pm-review__numbers">{numbers(evaluation).map(([what, value, more]) => <div key={what}>
      <dt>{what}</dt><dd>{value}</dd><dd className="pm-review__more">{more}</dd></div>)}</dl>
    <details><summary>{say`What is not counted`}</summary><ul>{evaluation.not_counted.map(text => <li key={text}>{said(text)}</li>)}</ul></details>
    {questions.length ? <details><summary>{say`Questions you answered (${questions.length})`}</summary>
      <Help>{say`Mark a question the PM could have decided without you. The answer stays.`}</Help>
      {questions.map(item => <Question key={item.id} item={item} busy={busy} onMark={actions.mark} />)}
    </details> : null}
    <div className="pm-review__heading"><h4>{say`Checks by another tool`}</h4>
      <SettingsButton disabled={busy || row.running} onClick={actions.check}>{row.running ? say`Checking…` : say`Check now`}</SettingsButton></div>
    {row.running ? <Help role="status">{say`It can take some minutes. You can close this.`}</Help> : null}
    {checks?.changed_outside ? <Help role="alert">{say`Something other than gwt changed the record of these checks. A part of it may be missing.`}</Help> : null}
    {checks?.audits.length ? checks.audits.map(check => <Check key={check.id} check={check} />) : <Help>{checks ? say`None yet.` : say`They could not be read.`}</Help>}
  </div>;
}

function summary({ running, last, waits_because: waits }) {
  if (running) return say`Checking now…`;
  if (!last) return said(waits) ?? say`Not checked yet`;
  const { findings, tool, unanswered } = last, at = relativeTimeLabel(last.at);
  return sentence(!findings ? say`Checked ${at} by ${tool}: nothing found.` : findings === 1 ? say`Checked ${at} by ${tool}: 1 finding.` : say`Checked ${at} by ${tool}: ${findings} findings.`,
    unanswered > 0 && (unanswered === 1 ? say`1 waits for the PM.` : say`${unanswered} wait for the PM.`), said(waits));
}

export function PmReview({ store, actions, open }) {
  const { view, error, pending } = useStoreSelector(store, selectState);
  const shownKey = useStoreSelector(open, selectState);
  const busy = Boolean(pending);
  return <div data-pm-review="">
    <h3 className="settings-card-title">{say`How the Project Managers did`}</h3>
    <div className="settings-card">
      {error ? <Help role="alert">{said(error)}</Help> : null}
      {!view && !error ? <Help role="status">{say`Reading the records…`}</Help> : null}
      {view ? <>
        <SettingsRow title={say`Have another tool check the Project Managers`} labelFor="pm-review-switch"
          help={say`Once a day and before a release, another tool you use reads what each PM decided, did and said, and points out what went wrong. It changes nothing. One check uses up to about 55,000 tokens.`}>
          <SettingsSwitch id="pm-review-switch" checked={view.enabled} disabled={busy} onSwitch={actions.turn} />
        </SettingsRow>
        {view.projects.map(row => {
          const open = row.project_key === shownKey;
          return <div key={row.project_key} data-pm-review-row={row.project_key}>
            <SettingsRow title={row.name} details={<p className="settings-status">{summary(row)}</p>}>
              <SettingsButton aria-expanded={open} aria-label={open ? say`Hide how the PM of ${row.name} did` : say`Show how the PM of ${row.name} did`}
                onClick={() => actions.show(open ? null : row.project_key)}>{open ? say`Hide` : say`Show`}</SettingsButton>
            </SettingsRow>
            {!open ? null : view.shown?.project_key === shownKey ? <Shown shown={view.shown} row={row} busy={busy} actions={actions} />
              : <Help role="status">{say`Reading the records…`}</Help>}
          </div>;
        })}
      </> : null}
    </div>
  </div>;
}
