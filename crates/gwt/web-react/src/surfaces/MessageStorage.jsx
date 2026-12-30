// What agents write to each other: where this project keeps it, and whether
// others can read it on GitHub (board-remote-discussion-sync FR-034).
import { useState } from "react";
import { SettingsButton, SettingsSwitch } from "../components/SettingsControls.jsx";
import { Help, SettingsRow } from "../components/SettingsRow.jsx";
import { useNativeChange } from "../hosts/useNativeChange.js";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { dateAndClock } from "../../../web/time-format.js";
import { say, said } from "../../../web/say.js";

// Slack and Teams are no longer offered. A project whose messages are still
// kept in one of them names it, so that it can be brought back to this computer.
const RETIRED_PLACES = { slack: "Slack", teams: "Teams" };

const COPY_PROBLEMS = {
  signed_out: () => say`gwt is not signed in to GitHub. Run gh auth login, then open this again.`,
  permission: repository => say`This GitHub account cannot write Discussions in ${repository}. Ask the repository owner for access.`,
  disabled: repository => say`Discussions, or the chosen category, are off in ${repository}. Turn them on in the repository settings.`,
  rate_limit: () => say`GitHub's request limit is used up. gwt tries again later.`,
  network: () => say`GitHub could not be reached. gwt tries again later.`,
  other: () => say`Some messages were not copied.`,
};

// Why messages wait, and what to do about it (FR-027).
const SHARING_PROBLEMS = {
  offline: () => say`GitHub could not be reached.`,
  signed_out: () => say`gwt is not signed in to GitHub. Run gh auth login, then try again.`,
  rate_limited: () => say`GitHub's request limit is used up, or kept for starting tasks.`,
  no_permission: ({ repository }) => say`This GitHub account cannot write Discussions in ${repository}. Ask the repository owner for access, then try again.`,
  discussions_disabled: ({ repository }) => say`Discussions are off in ${repository}. Turn them on in the repository settings on GitHub, then try again.`,
  category_missing: ({ repository, category }) => say`${repository} has no Discussions category named ${category}. Add it on GitHub, or choose another one below.`,
  remote_error: () => say`GitHub answered something unexpected.`,
  became_public: ({ repository }) => say`${repository} is public now, and was not before. gwt stopped sending: everybody on the internet could read the messages.`,
  local_error: () => say`This computer could not save what it sent or received. Check that the disk has room, then try again.`,
};

const selectPlaces = state => state;
const time = value => dateAndClock(value);

// The older copy of one project, chosen in its own file.
function DiscussionCopy({ discussion: { repository, problem, detail } }) {
  return <>
    <p className="settings-help"><b>{say`Copied to GitHub Discussions`}</b> {repository}</p>
    <p className="settings-help">{say`Decisions, blockers and handoffs are copied. Anyone who can open the repository can read them.`}</p>
    {problem && <p className="settings-status error" role="alert" title={said(detail)}>
      {(COPY_PROBLEMS[problem] || COPY_PROBLEMS.other)(repository)}
      {problem === "other" && detail ? ` ${said(detail)}` : ""}
    </p>}
  </>;
}

function whoReads({ repository, visibility }) {
  if (!repository) return say`This project has no GitHub repository, so its messages stay on this computer.`;
  if (visibility === "PUBLIC") return say`${repository} is public: everybody on the internet can read them.`;
  if (visibility) return say`Everybody who can open ${repository} can read them.`;
  return say`Everybody who can open ${repository} can read them. If it is public, that is everybody on the internet.`;
}

// Said before anything leaves this computer, because it cannot be taken back.
function BeforeSharing({ sharing, onShare, onCancel }) {
  const title = say`Other people will be able to read these messages`;
  return <div className="settings-ask" role="group" aria-label={title} data-share-ask>
    <b role="alert">{title}</b>
    <Help>{whoReads(sharing)}</Help>
    <Help>{say`It is turned on for every project on this computer. The messages of each project go to its own repository, and in a public repository everybody on the internet can read them.`}</Help>
    <Help>{say`Decisions, blockers, handoffs and closed questions are shared from now on. Keys, mail addresses and personal folder names are hidden first, names of other projects are not. Messages written before stay here.`}
      {sharing.unsent > 0 ? ` ${sharing.unsent === 1 ? say`1 message from the last time this was on also goes out.` : say`${sharing.unsent} messages from the last time this was on also go out.`}` : ""}</Help>
    <Help>{say`What is on GitHub stays there when you turn this off.`}</Help>
    <div className="settings-link-row">
      <SettingsButton onClick={onCancel}>{say`Do not share`}</SettingsButton>
      <SettingsButton data-action="share-messages" onClick={onShare}>{say`Share them`}</SettingsButton>
    </div>
  </div>;
}

function ShareSwitch({ sharing, busy, onShare }) {
  const [asking, setAsking] = useState(false);
  const answer = share => { setAsking(false); if (share) onShare(true); };
  return <SettingsRow title={say`Share on GitHub Discussions`} data-share-messages
    help={say`Agents and people on other computers can then read them. Applies to every project on this computer.`}
    details={asking && !sharing.enabled ? <BeforeSharing sharing={sharing} onShare={() => answer(true)} onCancel={() => answer(false)} /> : null}>
    <SettingsSwitch aria-label={say`Share on GitHub Discussions`} checked={sharing.enabled} disabled={busy}
      onSwitch={on => (on ? setAsking(true) : onShare(false))} />
  </SettingsRow>;
}

function Problem({ sharing }) {
  const { problem, detail, retry_at: retryAt } = sharing;
  const known = SHARING_PROBLEMS[problem];
  return <p className="settings-status error" role="alert" title={said(detail)}>
    {known ? known(sharing) : say`Some messages could not be sent.`}
    {retryAt && problem !== "became_public" ? ` ${say`gwt tries again at ${time(retryAt)}.`}` : ""}
  </p>;
}

// The place changed since the person agreed, so it is asked once more.
function NowPublic({ sharing: { repository, unsent }, busy, onAllow }) {
  return <div className="settings-ask" role="group" aria-label={say`Share in a public repository`} data-public-ask>
    <Help>{[say`Messages from now on go out again only after you agree.`,
      unsent > 0 && (unsent === 1 ? say`1 message written before goes out too.` : say`${unsent} messages written before go out too.`),
      say`To share none of them, turn sharing off above.`].filter(Boolean).join(" ")}</Help>
    <div className="settings-link-row">
      <SettingsButton data-action="share-public" disabled={busy} onClick={() => onAllow(repository)}>{say`Share them with everybody`}</SettingsButton>
    </div>
  </div>;
}

function Shared({ sharing, busy, onAllowPublic }) {
  const { repository, url, problem, unsent, refused, elsewhere, last_checked: checked } = sharing;
  if (!repository) return <Help>{whoReads(sharing)}</Help>;
  return <>
    <Help>{say`Shared in the ${<a key="a" href={url} target="_blank" rel="noopener noreferrer">{say`Discussions of ${repository}`}</a>}.`} {whoReads(sharing)}</Help>
    {problem ? <Problem sharing={sharing} /> : <Help>{checked ? say`Last checked ${time(checked)}.` : say`GitHub was not asked yet. That happens with the next message, or within some minutes.`}</Help>}
    {problem === "became_public" ? <NowPublic sharing={sharing} busy={busy} onAllow={onAllowPublic} /> : null}
    {unsent > 0 ? <Help role="status">{unsent === 1 ? say`1 message not on GitHub yet.` : say`${unsent} messages not on GitHub yet.`}</Help> : null}
    {refused > 0 ? <Help role="status" className="settings-help settings-row-attention">{refused === 1 ? say`1 message could not be sent, and stays on this computer. Try again sends it once more.`
      : say`${refused} messages could not be sent, and stay on this computer. Try again sends them once more.`}</Help> : null}
    {elsewhere > 0 ? <Help role="status">{elsewhere === 1 ? say`1 message written while this project pointed to another repository stays on this computer.`
      : say`${elsewhere} messages written while this project pointed to another repository stay on this computer.`}</Help> : null}
  </>;
}

function Category({ sharing, busy, onCategory }) {
  const [draft, setDraft] = useState(null);
  const input = useNativeChange(text => { setDraft(null); onCategory(text); });
  return <SettingsRow title={say`Category`} help={say`The Discussions category the messages go to, in every project. Empty means General.`}>
    <input ref={input} type="text" className="settings-input" aria-label={say`Discussions category`} disabled={busy}
      value={draft ?? sharing.category} onChange={event => setDraft(event.target.value)} onBlur={() => setDraft(null)} />
  </SettingsRow>;
}

export function MessageStorage({ store, root, actions }) {
  const config = useStoreSelector(store, selectPlaces)[root];
  if (!config) return null;
  const { sharing, busy } = config;
  const retired = RETIRED_PLACES[config.resolvedProvider];
  // A rate limit has to pass; asking again would not help.
  const canRetry = sharing.enabled && sharing.problem !== "became_public" && sharing.repository && sharing.problem !== "rate_limited" && (sharing.problem || sharing.refused > 0 || sharing.unsent > 0);
  return <>
    <ShareSwitch sharing={sharing} busy={Boolean(busy)} onShare={actions.share} />
    <SettingsRow title={say`This project`} data-project-messages details={<>
      {retired ? <Help>{say`The messages are still kept in ${retired}, which gwt no longer offers. The saved ${retired} settings stay as they are.`}</Help>
        : sharing.enabled ? <Shared sharing={sharing} busy={Boolean(busy)} onAllowPublic={actions.allowPublic} /> : <Help>{say`Kept on this computer.`}</Help>}
      {config.discussion && !sharing.enabled && <DiscussionCopy discussion={config.discussion} />}
      {config.message && <Help role="status">{said(config.message)}</Help>}
    </>}>
      {retired ? <SettingsButton data-action="project-messages-keep-here" onClick={actions.keepHere}>{say`Keep them on this computer`}</SettingsButton> : null}
      {canRetry ? <SettingsButton data-action="share-again" disabled={Boolean(busy)} onClick={actions.tryAgain}>{busy === "retry" ? say`Trying…` : say`Try again`}</SettingsButton> : null}
    </SettingsRow>
    {sharing.enabled ? <Category sharing={sharing} busy={Boolean(busy)} onCategory={actions.setCategory} /> : null}
  </>;
}
