function Filter({ name, active, onClick, children }) {
  return <button type="button" className={`board-tab board-${name}-filter${active ? " active" : ""}`}
    data-action={`toggle-board-${name}`} aria-pressed={active} onClick={onClick}>
    {children}
  </button>;
}

function statusText({ error, loading, submitting, loadingOlder }) {
  if (error) return error;
  if (loading) return submitting ? "Saving post..." : "Loading posts...";
  return loadingOlder ? "Loading earlier posts..." : "";
}

// FR-040: what the timeline shows. The Works beside it narrow "All" further.
export function BoardToolbar({ status, types, filter, typeFilter, narrowed, count, unread,
  onAll, onForYou, onType, onRefresh }) {
  const tone = status.error ? " error" : status.loading ? " info" : "";
  return <>
    <div className="board-tabs" role="group" aria-label="Posts to show">
      <Filter name="for-you" active={filter === "for_you"} onClick={onForYou}>
        {unread > 0 ? `For you (${unread})` : "For you"}
      </Filter>
      <Filter name="all" active={filter !== "for_you" && !typeFilter} onClick={onAll}>
        All{!narrowed && <> <span className="board-tab-count">{count}</span></>}
      </Filter>
      {[...types].reverse().map(type =>
        <Filter key={type.id} name={type.id} active={typeFilter === type.id} onClick={() => onType(type.id)}>{type.plural}</Filter>)}
    </div>
    <div className={`board-status${tone}`} role={status.error ? "alert" : "status"}>{statusText(status)}</div>
    <button type="button" className="icon-button" data-action="refresh-board"
      aria-label="Refresh board" onClick={onRefresh}>↻</button>
  </>;
}

const COPY_PROBLEMS = {
  signed_out: () => "gwt is not signed in to GitHub. Run gh auth login, then refresh.",
  permission: repository => `This GitHub account cannot write Discussions in ${repository}. Ask the repository owner for access.`,
  disabled: repository => `Discussions, or the chosen category, are off in ${repository}. Turn them on in the repository settings.`,
  rate_limit: () => "GitHub's request limit is used up. gwt tries again later.",
  network: () => "GitHub could not be reached. gwt tries again later.",
  other: () => "Some posts were not copied.",
};

// FR-047: posts that leave this computer say so, and say why when they do not.
function DiscussionCopy({ discussion: { repository, problem, detail } }) {
  return <div className="board-source-copy">
    <p><b>Copied to GitHub Discussions</b> <span className="board-source-repository">{repository}</span></p>
    <p className="board-source-about">Decisions, blockers and handoffs are copied. Anyone who can open the repository can read them.</p>
    {problem && <p className="board-source-problem" role="alert" title={detail}>
      {(COPY_PROBLEMS[problem] || COPY_PROBLEMS.other)(repository)}
      {problem === "other" && detail ? ` ${detail}` : ""}
    </p>}
  </div>;
}

// FR-041: the Works that have posts, and where the Board is stored. On a
// narrow screen the list becomes one select (FR-045).
export function BoardWorks({ works, selected, selectedTitle, destination, onSelect, onKeepHere }) {
  const scopes = [["all", "All posts"], ["active", "Active works"],
    ...(selected === "selected_work" ? [["selected_work", selectedTitle]] : [])];
  return <>
    <section className="board-works-list" aria-labelledby="board-works-heading">
      <h2 id="board-works-heading">By work</h2>
      {scopes.map(([key, label]) =>
        <button type="button" key={key} className={`board-work${key === "active" ? " board-workspace-filter" : ""}`}
          data-board-scope={key} aria-pressed={selected === key} onClick={() => onSelect(key)}>
          <span className="board-work-name">{label}</span>
        </button>)}
      {works.map(work =>
        <button type="button" key={work.key} className={`board-work${work.isDone ? " done" : ""}`} data-lane-key={work.key}
          aria-pressed={selected === work.key} onClick={() => onSelect(work.key)}>
          <span className="board-work-name" title={work.label}>
            {work.issueNumbers.length > 0 && <b>{work.issueNumbers.map(number => `#${number}`).join(" ")} </b>}{work.label}
          </span>
          {work.branch && work.branch !== work.label && <span className="board-work-branch">{work.branch}</span>}
          <span className="board-work-count">
            {work.unread > 0 && <><b className="board-work-unread" aria-label={`${work.unread} unread`}>{work.unread}</b> / </>}{work.count}
          </span>
        </button>)}
    </section>
    <select className="board-works-select settings-select" aria-label="Posts by work" value={selected}
      onChange={event => onSelect(event.target.value)}>
      {scopes.map(([key, label]) => <option key={key} value={key}>{label}</option>)}
      {works.map(work => <option key={work.key} value={work.key}>
        {`${work.issueNumbers.map(number => `#${number} `).join("")}${work.label} (${work.unread > 0 ? `${work.unread} unread, ` : ""}${work.count})`}
      </option>)}
    </select>
    <section className="board-source" aria-label="Stored in">
      <h2>Stored in</h2>
      <p className="board-destination-chip" data-provider={destination.provider} data-signed-in={destination.signedIn}>
        <span className="board-destination-dot" />
        <span className="board-destination-text" title={destination.text}>{destination.text}</span>
      </p>
      {destination.retired && <div className="board-source-copy">
        <p>{`gwt no longer offers ${destination.retired} for the Board. The saved ${destination.retired} settings stay as they are.`}</p>
        {destination.message && <p role="status">{destination.message}</p>}
        <button className="wizard-button" type="button" data-action="board-keep-here" onClick={onKeepHere}>Keep the Board on this computer</button>
      </div>}
      {destination.discussion && <DiscussionCopy discussion={destination.discussion} />}
    </section>
  </>;
}
