import { useStoreSelector } from "../store/useStoreSelector.js";

// Slack and Teams are no longer offered. A project whose messages are still
// kept in one of them names it, so that it can be brought back to this computer.
const RETIRED_PLACES = { slack: "Slack", teams: "Teams" };

const COPY_PROBLEMS = {
  signed_out: () => "gwt is not signed in to GitHub. Run gh auth login, then open this again.",
  permission: repository => `This GitHub account cannot write Discussions in ${repository}. Ask the repository owner for access.`,
  disabled: repository => `Discussions, or the chosen category, are off in ${repository}. Turn them on in the repository settings.`,
  rate_limit: () => "GitHub's request limit is used up. gwt tries again later.",
  network: () => "GitHub could not be reached. gwt tries again later.",
  other: () => "Some messages were not copied.",
};

const selectPlaces = state => state;

// Messages that leave this computer say so, and say why when they do not.
function DiscussionCopy({ discussion: { repository, problem, detail } }) {
  return <>
    <p className="settings-help"><b>Copied to GitHub Discussions</b> {repository}</p>
    <p className="settings-help">Decisions, blockers and handoffs are copied. Anyone who can open the repository can read them.</p>
    {problem && <p className="settings-status error" role="alert" title={detail}>
      {(COPY_PROBLEMS[problem] || COPY_PROBLEMS.other)(repository)}
      {problem === "other" && detail ? ` ${detail}` : ""}
    </p>}
  </>;
}

// Where this project keeps what its agents write to each other.
export function MessageStorage({ store, root, onKeepHere }) {
  const config = useStoreSelector(store, selectPlaces)[root];
  if (!config) return null;
  const retired = RETIRED_PLACES[config.resolvedProvider];
  return <div className="settings-row" data-project-messages>
    <div className="settings-row-text">
      <span className="settings-row-title">This project</span>
      {retired ? <p className="settings-help">{`The messages are still kept in ${retired}, which gwt no longer offers. The saved ${retired} settings stay as they are.`}</p>
        : <p className="settings-help">Kept on this computer.</p>}
      {config.discussion && <DiscussionCopy discussion={config.discussion} />}
      {config.message && <p className="settings-help" role="status">{config.message}</p>}
    </div>
    {retired && <div className="settings-row-control">
      <button className="wizard-button" type="button" data-action="project-messages-keep-here" onClick={onKeepHere}>Keep them on this computer</button>
    </div>}
  </div>;
}
