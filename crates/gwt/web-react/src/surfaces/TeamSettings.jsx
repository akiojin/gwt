// Project settings > Team (specs/core/team-work-on-github.md FR-024..FR-028).
import { Fragment, useEffect, useRef, useState } from "react";

import { Help, SettingsRow } from "../components/SettingsRow.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { dateAndClock } from "../../../web/time-format.js";
import { say } from "../../../web/say.js";

const selectState = state => state;
export const plural = (count, name) => `${count} ${name}${count === 1 ? "" : "s"}`;
export const when = value => dateAndClock(value);

export const Press = ({ children, ...rest }) => <button type="button" className="wizard-button" {...rest}>{children}</button>;
const Switch = ({ label, checked, disabled, onChange }) =>
  <input type="checkbox" role="switch" className="settings-checkbox settings-switch" aria-label={label}
    checked={checked} disabled={disabled} onChange={() => onChange(!checked)} />;
export const Attention = ({ children }) => <Help className="settings-help settings-row-attention" role="alert">{children}</Help>;

function Section({ title, count = null, children }) {
  return <section className="team-settings-section" aria-label={title}>
    <h3 className="settings-card-title">{title}{count === null ? null : <span className="team-settings-count"> {count}</span>}</h3>
    <div className="settings-card">{children}</div>
  </section>;
}

function connection(view) {
  if (!view.repository) return [say`No GitHub repository`, say`The others are found through the project's repository on GitHub, and this project has none.`];
  const open = view.visibility === "PUBLIC" ? " The repository is public, so everybody can read it." : "";
  return [say`Working through GitHub`, say`Work, hand-overs and questions of ${view.repository} arrive some minutes after they change.${open}`];
}

export function workText({ issue, title, machine, this_machine: here, work, renewed_at: renewed }) {
  const parts = [here ? "this computer" : machine];
  if (work) {
    parts.push(work.state.replaceAll("_", " "));
    if (work.tool) parts.push(work.tool);
    if (work.branch) parts.push(work.branch);
    if (work.pull_request) parts.push(`PR #${work.pull_request}`);
  }
  parts.push(`last heard ${when(renewed)}`);
  return { title: `#${issue} ${title}`, help: parts.join(" · ") };
}

export function handOverText({ from, from_this_machine: here, to, branch, declined, reserved_until: until }) {
  const offered = `${here ? "You" : from ?? "Somebody"} offered this to ${to}`;
  if (declined) return say`${offered}. The answer was no, so anyone may start it.`;
  return `${offered}${branch ? `, on ${branch}` : ""}. Nobody else can start it until ${when(until)}.`;
}

const count = value => value.toLocaleString("en-US");
const spentText = ({ new: fresh, cached }) => `about ${count(fresh)} tokens${cached ? `, and ${count(cached)} read again from the cache` : ""}`;

// What arrived says nothing, so that nobody takes it for read.
const DELIVERY = {
  waiting: " Its arrival is not confirmed yet. gwt sends it when both computers are on.",
  dropped: " Its arrival was not confirmed, and it is not sent any more.",
  refused: " The other computer did not take it, and it is not sent again.",
};

export function questionText({ from, to, issue, replies, agent_replies_left: left, waits_for_this_side: ours, spent = null, own_computers: own = false, direct = null }) {
  const about = issue ? `, about #${issue}` : "";
  const said = replies.length === 0 ? say`No answer yet.` : `${plural(replies.length, "answer")}. ${ours ? "It waits for this side." : "It waits for the other side."}`;
  const limit = left === 0 ? ` The agents stopped at the limit. ${own || direct ? "Tell your PM if it should ask again." : "Comment in the Discussion to let them go on."}` : "";
  return `${from ? `${from} asks ${to}` : `Asked of ${to}`}${about}. ${said}${limit}${own ? " Between your computers, through the repository only you can read." : ""}${direct ? ` It goes directly, not through GitHub.${DELIVERY[direct] ?? ""}` : ""}${spent ? ` Your PM's answers used ${spentText(spent)}.` : ""}`;
}

const PMS_TALK = {
  agreed: other => ({ title: say`${other}: the PMs talk`, help: say`Your PM answers their questions from what the project's records show, and that uses your plan. What only you can decide comes to you.` }),
  asked: other => ({ title: say`${other}'s PM asks yours something`, help: say`Your PM sees none of it until you agree, once. The question is below and under "Needs you".` }),
  not_agreed: other => ({ title: say`${other}: only answers to your questions`, help: say`Your PM does not see what their PM asks on its own until you agree, once.` }),
  stopped: other => ({ title: `${other}: stopped`, help: say`Nothing goes between the two PMs, not even what is waiting to be sent.` }),
};

// FR-037 to FR-039: once for each account, and only by a press here or on the card.
function OtherPerson({ person: { account, talk }, pending, actions }) {
  const text = PMS_TALK[talk]?.(account);
  if (!text) return null;
  return <SettingsRow {...text}>
    {talk === "agreed" ? null : <Press disabled={!!pending} aria-label={say`Let our PMs talk: ${account}`} onClick={() => actions.stopPerson(account, false)}>{say`Let our PMs talk`}</Press>}
    {talk === "stopped" ? null : <Press disabled={!!pending} aria-label={say`Stop: ${account}`} onClick={() => actions.stopPerson(account, true)}>{say`Stop`}</Press>}
  </SettingsRow>;
}

const computerText = ({ name, number }) => say`${name}, number ${number}`;
const HINDRANCES = {
  app: say`Not possible here: gwt writes to GitHub as its App in this project, and an App stands for no person.`,
  not_asked: say`Not possible yet: GitHub has not said who you are. Press Refresh above.`,
};

export function directText({ account, wanted = false, told = false, computers = [] }, number) {
  if (!wanted) return { title: say`${account}: questions go through GitHub`,
    help: say`Directly, they go from computer to computer, and nothing of them is on GitHub. For that, gwt writes the key of this computer into your latest question with ${account} there. ${account}'s computer then sees the addresses of yours, on the internet and in your home or office network.` };
  if (computers.length === 0) return { title: say`${account}: not connected yet`,
    help: told ? say`${account} was told about this computer, number ${number}. The PMs talk directly once ${account} agrees, too.`
      : say`${account} is told about this computer in the next question between you two on GitHub.` };
  return { title: say`${account}: the PMs talk directly`,
    help: `New questions go from computer to computer. If you two compare, ${account} sees the number ${number ?? "of this computer"} for yours.` };
}

const computerState = ({ connected, clocks_differ: clocks }) => [
  connected ? "connected now" : "connects when there is something to say",
  clocks && "its clock and the one here may differ, so check both",
].filter(Boolean).join("; ");

// request-task-sharing, direct talk: once for each person and each computer,
// and only by a press here or on the card.
function DirectTalk({ account, direct, pending, actions }) {
  const person = direct.people.find(one => one.account.toLowerCase() === account.toLowerCase()) ?? { account };
  const { wanted = false, computers = [], offered = [] } = person;
  const hindrance = HINDRANCES[direct.hindrance];
  const start = !wanted && offered.length === 0;
  return <>
    <SettingsRow {...directText({ ...person, account }, direct.number)}
      details={<>
        {computers.filter(({ unused }) => !unused).map(computer => <Help key={computer.id} role="status">{say`Their computer is ${computerText(computer)}: ${computerState(computer)}.`}</Help>)}
        {hindrance ? <Help role="status">{hindrance}</Help> : null}
      </>}>
      {start ? <Press disabled={!!pending || !!hindrance} aria-label={say`Talk directly: ${account}`} onClick={() => actions.talkDirectly(account, true)}>{say`Talk directly`}</Press> : null}
      {wanted ? <Press disabled={!!pending} aria-label={say`End direct talk: ${account}`} onClick={() => actions.talkDirectly(account, false)}>{say`Go back to GitHub`}</Press> : null}
    </SettingsRow>
    {[...offered, ...computers.filter(({ unused }) => unused)].map(computer => <SettingsRow key={computer.id}
      title={computer.unused ? say`${account}'s computer was away for long: ${computerText(computer)}` : say`${account} offers a computer: ${computerText(computer)}`}
      help={computer.unused ? say`Nothing comes from it any more until you agree to it again.` : say`If you do not know of it, ask ${account} for its number in person or by phone first.`}>
      <Press disabled={!!pending || !!hindrance} aria-label={say`Talk directly: ${account}, ${computer.number}`} onClick={() => actions.agreeToComputer(account, computer.id)}>{say`Talk directly`}</Press>
    </SettingsRow>)}
  </>;
}

// It cannot be undone, so the first press only asks.
function OwnComputer({ computer, pending, actions }) {
  const [asked, setAsked] = useState(false);
  return <SettingsRow title={say`Your other computer: ${computerText(computer)}`}
    help={asked ? say`No gwt will talk with it again. This cannot be undone.` : say`If it is lost, take it back here. Everybody's gwt then stops talking with it.`}>
    {asked ? <>
      <Press onClick={() => setAsked(false)}>{say`Keep it`}</Press>
      <Press disabled={!!pending} onClick={() => actions.takeBackComputer(computer.id)}>{say`Take it back for good`}</Press>
    </> : <Press disabled={!!pending} aria-label={say`Take back: ${computer.number}`} onClick={() => setAsked(true)}>{say`Take back`}</Press>}
  </SettingsRow>;
}

function Replies({ question: { replies } }) {
  if (replies.length === 0) return null;
  return <details className="team-question-replies">
    <summary>{say`What was said`}</summary>
    <ul>{replies.map(({ id, from, by_person: person, at, text, direct }) => <li key={id}>
      <Help>{`${person ? from ?? "You" : from ? `${from}'s PM` : "Your PM"} · ${when(at)}${DELIVERY[direct] ? `.${DELIVERY[direct]}` : ""}`}</Help>
      <span className="team-question-text">{text}</span>
    </li>)}</ul>
  </details>;
}

const ENDINGS = { resolved: "answered", escalated: "left to a person", withdrawn: "taken back" };
const ACTS = {
  offered: (who, issue, to) => say`${who} offered ${issue} to ${to}`,
  withdrawn: (who, issue) => say`${who} took the offer of ${issue} back`,
  declined: (who, issue) => say`${who} said no to ${issue}`,
  taken_up: (who, issue) => say`${who} took ${issue} up`,
  taken_in: (who, issue) => say`${who} took in the other work on ${issue}`,
  asked: (who, issue, to) => `${who} asked ${to}${issue ? ` about ${issue}` : ""}`,
  answered: (who, issue, to) => `${who} answered ${to}${issue ? ` about ${issue}` : ""}`,
  closed: (who, issue, to, ending) => `${who} closed the question to ${to}${issue ? ` about ${issue}` : ""}: ${ENDINGS[ending] ?? "ended"}`,
  change_asked: (who, _issue, to) => say`${who} asked ${to} to change a request`,
  change_made: (_who, _issue, to) => say`A request changed here, as ${to} asked`,
  change_refused: (_who, _issue, to) => say`A request did not change here, although ${to} asked`,
  questions_stopped: who => say`${who} stopped the questions`,
  questions_resumed: who => say`${who} let the questions go on`,
  all_questions_stopped: who => say`${who} stopped the questions in every project`,
  all_questions_resumed: who => say`${who} took back the stop for every project`,
  person_agreed: (who, _issue, to) => say`${who} let your PM talk with ${to}'s`,
  direct_agreed: (who, _issue, to) => say`${who} let the PMs talk directly with ${to}'s computer`,
  direct_stopped: (who, _issue, to) => say`${who} ended the direct talk with ${to}`,
  computer_taken_back: who => say`${who} took a computer back`,
  person_stopped: (who, _issue, to) => say`${who} stopped the questions with ${to}`,
  not_sent: (_who, issue, to) => `Your "Ask" or "Send" to ${to}${issue ? ` about ${issue}` : ""} did not go: the questions with ${to} were stopped, or the question was closed`,
  progress_shown: who => say`${who} turned on "Show how far my work is"`,
  progress_hidden: who => say`${who} turned off "Show how far my work is"`,
};

/** One act of the record, or null for one that only a newer gwt knows. */
export function recordText({ at, act, by, role, machine, with: other, own_computers: own, issue, ending, spent }) {
  const say = ACTS[act];
  if (!say) return null;
  const who = role === "person" ? by ?? say`You` : by ? say`${by}'s PM` : say`Your PM`;
  const parts = [when(at)];
  if (own) parts.push("between your computers");
  if (machine) parts.push(machine);
  if (spent) parts.push(spentText(spent));
  return { title: say(who, issue ? `#${issue}` : "", other ?? "the other side", ending), help: parts.join(" · ") };
}

function Record({ entries }) {
  const shown = entries.map(recordText).filter(Boolean);
  if (shown.length === 0) return null;
  return <Section title={say`Record`}>
    {shown.map(({ title, help }, index) => <SettingsRow key={index} title={title} help={help} />)}
  </Section>;
}

const filesText = (files, more) => `${files.join(", ")}${more ? ` and ${plural(more, "more file")}` : ""}`;

// FR-046. What meets here, so that the two can say who does which part.
export function overlapText({ branch_here: here, issue_here: issue, same_issue: same, files, more_files: more }) {
  const own = issue && !same ? `#${issue} here, on ${here},` : `${here} here`;
  return `${same ? `${own} works on the same task` : `${own} changes the same files`}${files.length ? `: ${filesText(files, more)}` : ""}.`;
}

// gwt sends them ordered by person.
function People({ team }) {
  if (team.work.length === 0) return <SettingsRow title={say`Nobody is working now`} help={say`Whoever starts an Issue shows up here, also when they show no more than that.`} />;
  return team.work.map(work => {
    const { title, help } = workText(work);
    const meets = (team.overlaps ?? []).filter(({ issue, machine }) => issue === work.issue && machine === work.machine);
    return <SettingsRow key={work.issue} title={title} help={help}
      details={meets.map(one => <Help key={one.branch_here} role="status">{overlapText(one)}</Help>)}><span className="team-settings-person">{work.person ?? say`Unknown`}</span></SettingsRow>;
  });
}

function questionsHelp(view) {
  if (!view.board_shared) return say`Questions to other people travel through GitHub Discussions, and the messages between agents are not shared there. Your own computers ask each other once they are connected under System.`;
  return say`The PMs of two people can ask each other. After ${view.reply_limit} answers of agents in a row they stop, until a person comments in the Discussion.`;
}

// FR-034. The person decides here; gwt writes it on the Issue like their PM would.
function OfferActions({ offer, pending, actions }) {
  const { issue, declined, from_this_machine: ours, to_this_person: mine } = offer;
  if (declined) return null;
  if (ours) return <Press disabled={!!pending} onClick={() => actions.withdraw(issue)}>{say`Take back`}</Press>;
  if (!mine) return null;
  return <>
    <Press disabled={!!pending} onClick={() => actions.openTask(issue)}>{say`Open the task`}</Press>
    <Press disabled={!!pending} onClick={() => actions.decline(issue)}>{say`Say no`}</Press>
  </>;
}

function OfferForm({ view, pending, error, actions }) {
  const form = useRef(null), sent = useRef(false), [round, setRound] = useState(0);
  useEffect(() => {
    if (pending) return;
    // What was typed stays when gwt says why it could not be offered.
    if (sent.current && !error) setRound(count => count + 1);
    sent.current = false;
  }, [pending, error]);
  function offer(event) {
    event.preventDefault();
    const value = name => form.current.querySelector(`[name="${name}"]`).value.trim();
    const issue = Number(value("issue").replace(/^#/, "")), to = value("to").replace(/^@/, "");
    if (!Number.isSafeInteger(issue) || issue < 1 || !to) return;
    sent.current = true;
    actions.handOver(issue, to, value("branch"));
  }
  const field = { type: "text", className: "settings-input", autoComplete: "off", spellCheck: false, disabled: !!pending };
  const readers = view.visibility === "PUBLIC" ? "everybody can read, because the repository is public" : "whoever can read the repository can read";
  return <form key={round} ref={form} className="team-offer" onSubmit={offer}>
    <input {...field} name="issue" aria-label={say`Issue number`} placeholder={say`Issue, like 123`} required pattern="\s*#?[0-9]+\s*" />
    <input {...field} name="to" aria-label={say`GitHub account`} placeholder={say`GitHub account`} required />
    <input {...field} name="branch" aria-label={say`Branch to continue`} placeholder={say`Branch (optional)`} />
    <button type="submit" className="wizard-button" disabled={!!pending}>{pending === "change" ? say`Asking GitHub…` : say`Offer`}</button>
    <Help>{say`The offer is a comment on the Issue, which ${readers}.`}</Help>
  </form>;
}

function OfferedWork({ view, pending, error, actions }) {
  const offers = view.team.hand_overs;
  return <Section title={say`Offered work`} count={offers.length || null}>
    {offers.map(offer => <SettingsRow key={offer.issue} title={`#${offer.issue} ${offer.title}`}
      help={`${handOverText(offer)}${offer.declined ? "" : offer.to_this_person ? " To take it, start the task." : offer.to_this_person === null ? " GitHub did not say whether that is you." : ""}`}>
      <OfferActions offer={offer} pending={pending} actions={actions} />
    </SettingsRow>)}
    <SettingsRow stacked title={say`Offer a task to somebody`} help={say`For work that is stopped here. Only that person can start it for 24 hours. Push the branch first if they should go on from it.`}>
      <OfferForm view={view} pending={pending} error={error} actions={actions} />
    </SettingsRow>
  </Section>;
}

function View({ view, pending, error, actions, openSharing }) {
  const [title, help] = connection(view);
  const { team, questions, people = [], unsent = [], direct = null } = view;
  const stale = team?.not_fresh ?? [];
  return <>
    <Section title={say`Connection`}>
      <SettingsRow title={title} help={help}
        details={stale.length ? <Help role="status">{say`GitHub did not answer about ${stale.map(issue => `#${issue}`).join(", ")}. Shown as last seen.`}</Help> : null}>
        <Press disabled={!!pending || !view.repository} onClick={actions.refresh}>{pending === "status" ? say`Reading…` : say`Refresh`}</Press>
      </SettingsRow>
      <SettingsRow title={say`Show how far my work is`}
        help={say`Adds the state, tool, branch and PR of running work to the comment that claims its Issue. Whoever can read the repository can read it. Applies to every project on this computer.`}>
        <Switch label={say`Show how far my work is`} checked={view.share_progress} disabled={!!pending} onChange={actions.shareProgress} />
      </SettingsRow>
    </Section>
    {team ? <Section title={say`Working now`} count={team.work.length}><People team={team} /></Section> : null}
    {team ? <OfferedWork view={view} pending={pending} error={error} actions={actions} /> : null}
    <Section title={say`Questions between PMs`} count={questions.length || null}>
      <SettingsRow title={say`Stop the questions`} help={questionsHelp(view)}
        details={<>
          {!view.board_shared && openSharing ? <Help><button type="button" className="text-button" onClick={openSharing}>{say`Choose whether to share them`}</button></Help> : null}
          {view.all_questions_stopped ? null : view.questions_stopped ? <Help role="status">{say`Stopped. Nothing is asked or answered in this project until you turn this off, also after a restart.`}</Help> : null}
        </>}>
        <Switch label={say`Stop the questions`} checked={view.questions_stopped} disabled={!!pending} onChange={actions.stopQuestions} />
      </SettingsRow>
      <SettingsRow title={say`Stop them in every project`} help={say`Applies to every project on this computer, also to those you add later. Your own work goes on.`}
        details={view.all_questions_stopped ? <Help role="status">{say`Stopped. Nothing is asked or answered in any project until you turn this off, also after a restart. A project that you stopped on its own stays stopped.`}</Help> : null}>
        <Switch label={say`Stop them in every project`} checked={view.all_questions_stopped} disabled={!!pending} onChange={actions.stopAllQuestions} />
      </SettingsRow>
      {people.map(person => <Fragment key={person.account}>
        <OtherPerson person={person} pending={pending} actions={actions} />
        {direct && person.talk === "agreed" ? <DirectTalk account={person.account} direct={direct} pending={pending} actions={actions} /> : null}
      </Fragment>)}
      {direct?.problem ? <SettingsRow title={say`Direct talk rests`} help={say`gwt tries again in a minute: ${direct.problem}`} /> : null}
      {direct?.own.map(computer => <OwnComputer key={computer.id} computer={computer} pending={pending} actions={actions} />)}
      {unsent.map(({ question, to, issue, text }) => <SettingsRow key={`${question}:${text}`} title={text}
        help={`Not sent yet. Your PM wants to tell ${to}'s PM this${issue ? `, about #${issue}` : ""}. Answer under "Needs you".`} />)}
      {questions.map(question => <SettingsRow key={question.id} title={question.text} help={questionText(question)}
        details={<Replies question={question} />} />)}
    </Section>
    <Record entries={view.record ?? []} />
  </>;
}

export function TeamSettings({ store, actions, openSharing }) {
  const { view, error, pending } = useStoreSelector(store, selectState);
  return <div className="team-settings">
    {error ? <Attention>{error}</Attention> : null}
    {view ? <View view={view} pending={pending} error={error} actions={actions} openSharing={openSharing} /> : error ? <Press onClick={actions.refresh}>{say`Try again`}</Press> : <Help role="status">{say`Asking GitHub…`}</Help>}
  </div>;
}
