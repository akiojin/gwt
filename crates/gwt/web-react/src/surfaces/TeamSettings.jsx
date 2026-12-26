// Project settings > Team (specs/core/team-work-on-github.md FR-024..FR-028).
import { Help, SettingsRow } from "../components/SettingsRow.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";

const selectState = state => state;
export const plural = (count, name) => `${count} ${name}${count === 1 ? "" : "s"}`;
export const when = value => new Date(value).toLocaleString("en-US", { month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });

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
  if (!view.repository) return ["No GitHub repository", "The others are found through the project's repository on GitHub, and this project has none."];
  const open = view.visibility === "PUBLIC" ? " The repository is public, so everybody can read it." : "";
  return ["Working through GitHub", `Work, hand-overs and questions of ${view.repository} arrive some minutes after they change.${open}`];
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
  if (declined) return `${offered}. The answer was no, so anyone may start it.`;
  return `${offered}${branch ? `, on ${branch}` : ""}. Nobody else can start it until ${when(until)}.`;
}

export function questionText({ from, to, issue, replies, agent_replies_left: left, waits_for_this_side: ours }) {
  const about = issue ? `, about #${issue}` : "";
  const said = replies.length === 0 ? "No answer yet." : `${plural(replies.length, "answer")}. ${ours ? "It waits for this side." : "It waits for the other side."}`;
  const limit = left === 0 ? " The agents stopped at the limit. Comment in the Discussion to let them go on." : "";
  return `${from ? `${from} asks ${to}` : `Asked of ${to}`}${about}. ${said}${limit}`;
}

// gwt sends them ordered by person.
function People({ team }) {
  if (team.work.length === 0) return <SettingsRow title="Nobody is working now" help="Whoever starts an Issue shows up here, also when they show no more than that." />;
  return team.work.map(work => {
    const { title, help } = workText(work);
    return <SettingsRow key={work.issue} title={title} help={help}><span className="team-settings-person">{work.person ?? "Unknown"}</span></SettingsRow>;
  });
}

function questionsHelp(view) {
  if (!view.board_shared) return "The questions travel through GitHub Discussions, and the messages between agents are not shared there.";
  return `The PMs of two people can ask each other. After ${view.reply_limit} answers of agents in a row they stop, until a person comments in the Discussion.`;
}

function View({ view, pending, actions, openSharing }) {
  const [title, help] = connection(view);
  const { team, questions } = view;
  const stale = team?.not_fresh ?? [];
  return <>
    <Section title="Connection">
      <SettingsRow title={title} help={help}
        details={stale.length ? <Help role="status">{`GitHub did not answer about ${stale.map(issue => `#${issue}`).join(", ")}. Shown as last seen.`}</Help> : null}>
        <Press disabled={!!pending || !view.repository} onClick={actions.refresh}>{pending === "status" ? "Reading…" : "Refresh"}</Press>
      </SettingsRow>
      <SettingsRow title="Show how far my work is"
        help="Adds the state, tool, branch and PR of running work to the comment that claims its Issue. Whoever can read the repository can read it. Applies to every project on this computer.">
        <Switch label="Show how far my work is" checked={view.share_progress} disabled={!!pending} onChange={actions.shareProgress} />
      </SettingsRow>
    </Section>
    {team ? <Section title="Working now" count={team.work.length}><People team={team} /></Section> : null}
    {team?.hand_overs.length ? <Section title="Offered work" count={team.hand_overs.length}>
      {team.hand_overs.map(offer => <SettingsRow key={offer.issue} title={`#${offer.issue} ${offer.title}`} help={handOverText(offer)} />)}
    </Section> : null}
    <Section title="Questions between PMs" count={questions.length || null}>
      <SettingsRow title="Stop the questions" help={questionsHelp(view)}
        details={<>
          {!view.board_shared && openSharing ? <button type="button" className="text-button" onClick={openSharing}>Choose whether to share them</button> : null}
          {view.questions_stopped ? <Help role="status">Stopped. Nothing is asked or answered in this project until you turn this off, also after a restart.</Help> : null}
        </>}>
        <Switch label="Stop the questions" checked={view.questions_stopped} disabled={!!pending} onChange={actions.stopQuestions} />
      </SettingsRow>
      {questions.map(question => <SettingsRow key={question.id} title={question.text} help={questionText(question)} />)}
    </Section>
  </>;
}

export function TeamSettings({ store, actions, openSharing }) {
  const { view, error, pending } = useStoreSelector(store, selectState);
  return <div className="team-settings">
    {error ? <Attention>{error}</Attention> : null}
    {view ? <View view={view} pending={pending} actions={actions} openSharing={openSharing} /> : error ? <Press onClick={actions.refresh}>Try again</Press> : <Help role="status">Asking GitHub…</Help>}
  </div>;
}
