import { memo, useState } from "react";
import { MarkdownTree } from "../hosts/MarkdownTree.jsx";
import { submitOnShiftEnter } from "./BoardComposer.jsx";

const TYPE_LABELS = { question: "Question", finding: "Finding", report: "Report" };

function MessageBody({ content }) {
  if (!["text", "markdown", "markdown_tree"].includes(content?.type)) {
    throw new TypeError(`Unsupported UI content: ${content?.type}`);
  }
  if (content.type === "markdown_tree") {
    return <MarkdownTree className="board-message-body" nodes={content.nodes} fallback={content.body || ""} />;
  }
  return <div className={`board-message-body${content.type === "text" ? "" : " knowledge-markdown-body"} is-plaintext`}>
    {content.body || ""}
  </div>;
}

function MessageHead({ entry, labels, unread, answers, isReply, workName }) {
  const { glyph, imageUrl } = labels.avatar(entry);
  const at = entry.updated_at || entry.created_at;
  return (
    <header className="board-message-meta">
      <span className="board-avatar" aria-hidden="true">{imageUrl ? <img src={imageUrl} alt="" /> : glyph}</span>
      {entry.agent_color && <span className="agent-dot" />}
      <b className="board-message-author" title={labels.origin(entry) || undefined}>{labels.author(entry)}</b>
      {!isReply && <span className="board-type-badge">{TYPE_LABELS[labels.type(entry)]}</span>}
      {entry.kind === "handoff" && <span className="board-type-badge">Handoff</span>}
      {labels.mentionsSelf(entry) && <span className="board-audience-badge for-you">For you</span>}
      {answers && <span className="board-audience-badge">{`Reply to ${answers}`}</span>}
      {!answers && labels.recipients(entry).map((label, index) =>
        <span key={index} className="board-audience-badge">{label}</span>)}
      {!isReply && workName && <span className="board-message-work">{workName}</span>}
      <span className="board-message-time">
        {unread && <span className="board-unread-dot" role="img" aria-label="Unread" />}
        <time dateTime={at || undefined}>{labels.time(at)}</time>
      </span>
    </header>
  );
}

// FR-042: the draft stays with the post it answers until it is sent.
function ReplyBox({ parent, draft, submitting, labels, actions }) {
  const [text, setText] = useState(draft);
  const name = labels.author(parent);
  return (
    <div className="board-reply-box">
      <textarea className="board-reply-textarea board-scroll-surface" rows={2} value={text}
        aria-label={`Reply to ${name}`} placeholder={`Reply to ${name}`}
        onChange={event => { setText(event.target.value); actions.replyDraft(parent.id, event.target.value); }}
        onKeyDown={submitOnShiftEnter(actions.submitReply)} />
      <div className="board-reply-box-actions">
        <button type="button" className="wizard-button primary" disabled={submitting || !text.trim()}
          onClick={actions.submitReply}>{submitting ? "Saving..." : "Send reply"}</button>
        <button type="button" className="text-button" onClick={() => actions.reply(null)}>Cancel reply</button>
      </div>
    </div>
  );
}

const cardProps = (entry, kind, { focusId, unread, forYou }) => ({
  className: `board-message ${kind}${focusId === entry.id ? " focus-target" : ""}${forYou ? " for-you" : ""}`,
  "data-agent-color": entry.agent_color || undefined,
  "data-board-entry-id": entry.id || undefined,
  "data-unread": unread === undefined ? undefined : unread ? "new" : "seen",
  tabIndex: focusId === entry.id ? -1 : undefined,
  "aria-label": forYou ? "Board post addressed to you" : undefined,
});
const authorKind = entry => ({ user: "user", system: "system" })[String(entry.author_kind || "").toLowerCase()] || "agent";

const Reply = memo(function Reply({ entry, focusId, unread, answers, labels, actions }) {
  const forYou = labels.mentionsSelf(entry);
  return (
    <article {...cardProps(entry, `${authorKind(entry)} is-reply`, { focusId, unread, forYou })}>
      <MessageHead entry={entry} labels={labels} unread={unread !== undefined} answers={answers} isReply />
      {entry.title && <div className="board-message-title">{entry.title}</div>}
      <MessageBody content={entry.content} />
      <div className="board-message-actions">
        <button type="button" className="board-reply-button" onClick={() => actions.reply(entry.id)}>Reply</button>
      </div>
    </article>
  );
});

// One thread redraws only when its own posts, marks or reply box change:
// `unreadIds` and `focusId` are empty for every other thread.
const Thread = memo(function Thread({ thread, workName, issueNumber, focusId, unreadIds, originAction,
  replyTo, replyDraft, submitting, labels, actions }) {
  const { root, replies } = thread;
  const forYou = labels.mentionsSelf(root);
  const marks = new Map(unreadIds ? JSON.parse(unreadIds) : []);
  const byId = new Map(thread.replies.map(entry => [entry.id, entry]));
  const canConsult = actions.consult && authorKind(root) !== "user" && labels.type(root) !== "report";
  return (
    <article {...cardProps(root, authorKind(root), { focusId, unread: marks.get(root.id), forYou })}>
      <MessageHead entry={root} labels={labels} unread={marks.has(root.id)} workName={workName} />
      {root.parent_id && <button type="button" className="board-reply-quote" onClick={() => actions.jumpToPost(root.parent_id)}>
        Reply to an earlier post
      </button>}
      {root.title && <div className="board-message-title">{root.title}</div>}
      <MessageBody content={root.content} />
      {replies.length > 0 && <div className="board-replies">
        {replies.map(entry => <Reply key={entry.id} entry={entry} unread={marks.get(entry.id)}
          focusId={focusId === entry.id ? focusId : null} labels={labels} actions={actions}
          answers={byId.has(entry.parent_id) ? labels.author(byId.get(entry.parent_id)) : null} />)}
      </div>}
      {replyTo && <ReplyBox key={replyTo.id} parent={replyTo} draft={replyDraft} submitting={submitting}
        labels={labels} actions={actions} />}
      <div className="board-message-actions">
        {replyTo?.id !== root.id && <button type="button" className="board-reply-button" onClick={() => actions.reply(root.id)}>Reply</button>}
        {originAction && <button type="button" className="board-origin-button" onClick={() => actions.origin(root)}>{originAction}</button>}
        {issueNumber && actions.openIssue && <button type="button" className="board-issue-button"
          onClick={() => actions.openIssue(issueNumber)}>{`Open issue #${issueNumber}`}</button>}
        {canConsult && <button type="button" className="board-consult-button" onClick={() => actions.consult(root)}>Ask the PM</button>}
      </div>
    </article>
  );
});

const EMPTY = {
  board: ["No posts yet", "Agents write questions, findings and reports here. You can post too."],
  for_you: ["No posts addressed to you", "Posts that mention you appear here."],
  type: ["No posts of this type", "Choose another type to see its posts."],
  work: ["No posts in this work", "Choose another work, or show all posts."],
};

function Empty({ kind, onAll }) {
  const [title, text] = EMPTY[kind];
  return <div className="board-empty">
    <h3>{title}</h3>
    <p>{text}</p>
    {kind !== "board" && <button type="button" className="wizard-button" onClick={onAll}>Show all posts</button>}
  </div>;
}

export function BoardTimeline({ threads, unread, originActions, avatarVersion, focusId, replyTo, replyDraft, submitting,
  loading, loadingOlder, hasMoreBefore, hasNewerEntries, newEntriesAvailable, empty, actions, labels }) {
  return <>
    {hasNewerEntries && <button type="button" className="board-load-older board-load-latest"
      disabled={loading || loadingOlder} onClick={actions.latest}>Back to latest posts</button>}
    {hasMoreBefore && <button type="button" className="board-load-older" disabled={loadingOlder} onClick={actions.older}>
      {loadingOlder ? "Loading earlier posts..." : "Load earlier posts"}
    </button>}
    {!loading && !threads.length && <Empty kind={empty} onAll={actions.showAll} />}
    {threads.map(({ thread, work }) => {
      const entries = [thread.root, ...thread.replies];
      const has = id => id && entries.some(entry => entry.id === id);
      const marks = unread.size ? entries.filter(entry => unread.has(entry.id)).map(entry => [entry.id, unread.get(entry.id)]) : [];
      const replying = has(replyTo?.id) ? replyTo : null;
      return <Thread key={thread.id} thread={thread} avatarVersion={avatarVersion}
        workName={work?.isGeneral ? "Everyone" : work?.issueNumbers.length === 1 ? `#${work.issueNumbers[0]}` : work?.label}
        issueNumber={work?.issueNumbers.length === 1 ? work.issueNumbers[0] : null}
        focusId={has(focusId) ? focusId : null} unreadIds={marks.length ? JSON.stringify(marks) : ""}
        originAction={originActions.get(thread.id)} replyTo={replying}
        replyDraft={replying ? replyDraft : ""} submitting={Boolean(replying) && submitting} labels={labels} actions={actions} />;
    })}
    {newEntriesAvailable && <button type="button" className="board-new-posts" onClick={actions.showNew}>New posts ↓</button>}
  </>;
}
