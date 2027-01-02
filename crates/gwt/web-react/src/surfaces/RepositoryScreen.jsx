import { Fragment, useEffect, useRef } from "react";
import { scrollIntoContainer, scrollToTopOf } from "../hosts/scroll.js";
import { TaskMark } from "../components/TaskMark.jsx";
import { useStoreSelector } from "../store/useStoreSelector.js";
import { dateAndClock, dateOf } from "../../../web/time-format.js";
import { say, said } from "../../../web/say.js";

// The Branches screen of a project: its local branches, those that are only on
// GitHub, its worktrees with what keeps each one, and a read-only look into
// their files (specs/gui/repository-browser-window.md FR-077 to FR-097). The store carries
// the view; the backend decided every reason shown here.
const selectView = state => state;
const FIRST_ROWS = 50;

// Every string this surface shows.
const COPY = {
  title: say`Branches`,
  lead: say`The local branches and worktrees of this project on this computer. A work/issue-… branch is the place where one task is worked on. A task that has not started yet has at most a branch, and no worktree.`,
  loading: say`Reading the repository…`,
  refresh: say`Refresh`,
  retry: say`Try again`,
  branches: {
    title: say`Branches`,
    lead: say`↑ counts the commits that are not pushed yet, ↓ the commits that are not pulled yet. Choose a branch with a worktree to see its files below.`,
    head: [say`Name`, say`Upstream`, say`Ahead / behind`, say`Task`, ""],
    noUpstream: say`No upstream (not pushed yet)`,
    gone: say`Upstream is gone`,
    noWorktree: say`No worktree`,
    shared: say`Shared branch`,
    pm: say`The PM's own`,
    viewing: say`Showing files`,
    empty: say`This repository has no local branches yet.`,
    start: say`Start here`,
    resume: say`Continue`,
    conversation: say`Open conversation`,
    updated: at => say`Last commit ${at}`,
    view: name => say`Show the files of ${name}`,
    ahead: count => say`${count} ahead`,
    behind: count => say`${count} behind`,
    issue: number => say`Open task #${number}`,
  },
  github: {
    title: say`On GitHub only`,
    lead: say`Pushed by someone else or from another computer. You can carry on from where they are.`,
    check: say`Check GitHub`,
    checking: say`Checking GitHub…`,
    checked: at => say`Last checked ${at}.`,
    unknown: say`It is not known when GitHub was last checked.`,
    empty: say`GitHub has no other branches, as far as gwt knows.`,
    merged: say`Merged`,
  },
  worktrees: {
    title: say`Worktrees`,
    lead: say`Where the work of finished tasks can be cleaned up. Merged only says that the branch is in the base branch. What is inside is checked before anything is deleted.`,
    selectMerged: count => say`Select ${count} merged`,
    picked: count => say`${count} selected`,
    clear: say`Clear selection`,
    cleanUp: count => say`Clean up ${count}…`,
    checking: ({ done, total }) => say`Checking ${Math.min(done + 1, total)} of ${total}…`,
    idle: say`No agent is using it`,
    merged: say`Merged`,
    detached: say`No branch`,
    empty: say`There are no worktrees.`,
    pick: name => say`Select ${name} for cleanup`,
  },
  auto: {
    title: say`When a task is finished`,
    lead: say`What gwt does with the worktrees of a task once it is closed. It checks the same things as a cleanup by hand and keeps whatever it cannot prove safe to delete.`,
    follow: { off: say`Follow this computer (off)`, propose: say`Follow this computer (only tell me)`, auto: say`Follow this computer (clean up automatically)` },
    modes: { off: say`Off`, propose: say`Only tell me`, auto: say`Clean up automatically` },
    unknown: say`This project has no repository on origin, so it follows this computer.`,
    confirmTitle: say`Clean up without asking each time?`,
    confirm: say`Once a task is closed, gwt deletes its worktree and its local branch by itself. It keeps a worktree with uncommitted changes, commits that are not merged, files such as .env, or an agent at work, and it copies the task's own records first. Tasks that are already finished are left alone.`,
    confirmYes: say`Turn on`,
    cancel: say`Cancel`,
    saving: say`Saving…`,
    recent: say`Latest results`,
    none: say`Nothing has been cleaned up automatically yet.`,
    outcomes: { removed: say`Cleaned up`, proposed: say`Can be cleaned up`, kept: say`Kept`, failed: say`Failed` },
    records: path => say`Its records are in ${path}`,
  },
  saved: {
    title: say`Saved before a cleanup`,
    lead: say`Changes that were not committed when gwt removed their worktree. gwt set them aside and never deletes them. To bring one back, copy its command and run it in any worktree of this project: it makes a new branch and changes none that you have.`,
    unread: say`The saved changes could not be read. Choose Refresh to try again.`,
    at: (time, base) => (base ? say`Saved ${time}, on top of ${base.slice(0, 10)}` : say`Saved ${time}`),
    files: count => (count === 1 ? say`1 file changed` : say`${count} files changed`),
    more: count => say`and ${count} more`,
    copy: say`Copy command`,
    copied: say`Command copied.`,
    notCopied: say`The command could not be copied. Copy it from below.`,
    copyOf: (branch, time) => say`Copy command to bring back ${branch}, saved ${time}`,
    older: (shown, total) => say`The latest ${shown} of ${total} are listed.`,
  },
  files: {
    title: say`Files`,
    lead: place => say`${place}. Read only. Files that Git ignores and files that usually hold secrets are not shown.`,
    tree: say`Folders`,
    none: say`There is no worktree to show files from.`,
    empty: say`Nothing to show in this folder.`,
    loading: say`Loading…`,
    more: say`This folder has more entries than fit here.`,
    pickTitle: say`Choose a file`,
    pick: say`Its content appears here.`,
    copy: say`Copy path`,
    lines: count => (count === 1 ? say`1 line` : say`${count} lines`),
    refused: {
      denied: [say`This file is not shown`, say`Git ignores it, or it is one of the files that usually hold secrets.`],
      binary: [say`This file cannot be shown as text`, say`It is not UTF-8 or UTF-16 text.`],
      missing: [say`This file is no longer there`, say`It was moved or deleted after the folder was read.`],
      not_a_file: [say`This is not a file`, say`There is no text to show.`],
    },
    tooLarge: bytes => [say`This file is too large to show here`, say`It has ${(bytes / 1048576).toFixed(1)} MB. Open it in your editor.`],
  },
  showAll: count => say`Show all ${count}`,
};

// Git writes "2026-12-24 10:00:00 +0900", which only some engines parse.
function shortDate(value) {
  const at = new Date(String(value || "").replace(/^(\S+) (\S+) ([+-]\d\d):?(\d\d)$/, "$1T$2$3:$4"));
  if (Number.isNaN(at.getTime())) return value || "";
  return dateOf(at);
}

function shortTime(value) {
  const at = new Date(value);
  if (Number.isNaN(at.getTime())) return value;
  return dateAndClock(at);
}

function ShowAll({ rows, open, onOpen }) {
  if (open || rows.length <= FIRST_ROWS) return null;
  return <button type="button" className="repo-screen__more" onClick={onOpen}>{COPY.showAll(rows.length)}</button>;
}
const isBelowFolders = viewer => viewer?.offsetTop > viewer?.previousElementSibling?.offsetTop;
const firstRows = (rows, open) => (open ? rows : rows.slice(0, FIRST_ROWS));

function Pick({ branch, view, actions }) {
  return (
    <label className="repo-screen__pick">
      <input
        type="checkbox"
        className="repo-screen__check"
        data-repo-pick={branch}
        aria-label={COPY.worktrees.pick(branch)}
        checked={view.selected.includes(branch)}
        disabled={Boolean(view.checking)}
        onChange={() => actions.toggle(branch)}
      />
    </label>
  );
}

function BranchRow({ branch, view, actions, onView }) {
  const copy = COPY.branches;
  const viewing = branch.worktree !== null && branch.worktree === view.files.worktree;
  const name = <span className="repo-screen__mono repo-screen__name">{branch.name}</span>;
  const tracked = branch.upstream && !branch.upstream_gone;
  const agent = branch.agents[0];
  return (
    <li className="repo-screen__row repo-screen__row--branch" data-repo-branch={branch.name} data-viewing={viewing || undefined}>
      <span className="repo-screen__cell-pick">{branch.kept ? null : <Pick branch={branch.name} view={view} actions={actions} />}</span>
      <span className="repo-screen__cell-name">
        <span className="repo-screen__line">
          {branch.worktree
            ? <button type="button" className="repo-screen__open" title={copy.view(branch.name)} onClick={() => onView(branch.worktree)}>{name}</button>
            : name}
          {branch.shared ? <span className="repo-screen__pill" data-tone="accent">{copy.shared}</span> : null}
          {branch.pm ? <span className="repo-screen__pill">{copy.pm}</span> : null}
          {viewing ? <span className="repo-screen__pill">{copy.viewing}</span> : null}
          {branch.worktree ? null : <span className="repo-screen__faint">{copy.noWorktree}</span>}
        </span>
        {branch.updated ? <span className="repo-screen__faint">{copy.updated(shortDate(branch.updated))}</span> : null}
      </span>
      <span className="repo-screen__cell-upstream repo-screen__faint" title={branch.upstream || undefined}>
        {branch.upstream_gone ? copy.gone : branch.upstream ? <span className="repo-screen__mono">{branch.upstream}</span> : copy.noUpstream}
      </span>
      <span className="repo-screen__cell-counts">
        {tracked ? (
          <>
            <span data-zero={!branch.ahead || undefined} aria-label={copy.ahead(branch.ahead)}>{`↑${branch.ahead}`}</span>{" "}
            <span data-zero={!branch.behind || undefined} aria-label={copy.behind(branch.behind)}>{`↓${branch.behind}`}</span>
          </>
        ) : <span data-zero>—</span>}
      </span>
      <span className="repo-screen__cell-issue">
        {branch.issue
          ? <button type="button" className="repo-screen__link" aria-label={copy.issue(branch.issue)} onClick={() => actions.openIssue(branch.issue)}>{`#${branch.issue}`}</button>
          : <span className="repo-screen__faint">—</span>}
      </span>
      <span className="repo-screen__cell-action">
        {agent
          ? <button type="button" className="plank" data-repo-conversation onClick={() => actions.openConversation(agent.window_id)}>{copy.conversation}</button>
          : branch.pm ? null
            : <button type="button" className="plank" data-repo-start onClick={() => actions.start(branch.name)}>{branch.shared ? copy.start : copy.resume}</button>}
      </span>
    </li>
  );
}

function Branches({ view, actions, onView }) {
  const rows = view.view.branches;
  const copy = COPY.branches;
  return (
    <section className="repo-screen__section" aria-label={copy.title}>
      <h2>{copy.title}<span className="repo-screen__count">{rows.length}</span></h2>
      <p className="repo-screen__lead">{copy.lead}</p>
      {rows.length ? (
        <div className="repo-screen__table">
          <div className="repo-screen__head repo-screen__row--branch" aria-hidden="true">
            <span />{copy.head.map(label => <span key={label}>{label}</span>)}
          </div>
          <ul>{firstRows(rows, view.showAll.branches).map(branch => (
            <BranchRow key={branch.name} branch={branch} view={view} actions={actions} onView={onView} />
          ))}</ul>
        </div>
      ) : <p className="repo-screen__empty">{copy.empty}</p>}
      <ShowAll rows={rows} open={view.showAll.branches} onOpen={() => actions.showAll("branches")} />
    </section>
  );
}

function GithubRow({ branch, actions }) {
  const copy = COPY.branches;
  const last = [branch.author, branch.updated && copy.updated(shortDate(branch.updated))].filter(Boolean).join(" · ");
  return (
    <li className="repo-screen__row repo-screen__row--github" data-repo-github={branch.name}>
      <span className="repo-screen__cell-name">
        <span className="repo-screen__line">
          <span className="repo-screen__mono repo-screen__name">{branch.name}</span>
          {branch.merged ? <span className="repo-screen__pill">{COPY.github.merged}</span> : null}
        </span>
        {last ? <span className="repo-screen__faint">{last}</span> : null}
      </span>
      <span className="repo-screen__cell-issue">
        {branch.issue
          ? <button type="button" className="repo-screen__link" aria-label={copy.issue(branch.issue)} onClick={() => actions.openIssue(branch.issue)}>{`#${branch.issue}`}</button>
          : null}
      </span>
      <span className="repo-screen__cell-action">
        <button type="button" className="plank" data-repo-start onClick={() => actions.start(branch.name)}>{copy.start}</button>
      </span>
    </li>
  );
}

// What was on GitHub at the last fetch. Only the button asks GitHub again.
function OnGithub({ view, actions }) {
  const { github: rows, github_checked_at: checkedAt, auto_cleanup: cleanup } = view.view;
  if (!cleanup.repository_known) return null;
  const copy = COPY.github;
  const { checking, error } = view.github;
  return (
    <section className="repo-screen__section repo-screen__github" aria-label={copy.title}>
      <div className="repo-screen__bar">
        <div>
          <h2>{copy.title}<span className="repo-screen__count">{rows.length}</span></h2>
          <p className="repo-screen__lead">{copy.lead} {checkedAt ? copy.checked(shortTime(checkedAt)) : copy.unknown}</p>
        </div>
        <div className="repo-screen__buttons">
          <button type="button" className="plank" data-repo-check-github disabled={checking} onClick={actions.checkGithub}>{checking ? copy.checking : copy.check}</button>
        </div>
      </div>
      {error ? <p className="repo-screen__error" role="alert">{error}</p> : null}
      {rows.length ? (
        <ul className="repo-screen__table">{firstRows(rows, view.showAll.github).map(branch => (
          <GithubRow key={branch.name} branch={branch} actions={actions} />
        ))}</ul>
      ) : <p className="repo-screen__empty">{copy.empty}</p>}
      <ShowAll rows={rows} open={view.showAll.github} onOpen={() => actions.showAll("github")} />
    </section>
  );
}

// What the task in an agent's window does now, as the navigation shows it.
function AgentMark({ side, windowId }) {
  const task = useStoreSelector(side, ({ tasks, more }) => [...tasks, ...more].find(entry => entry.windowId === windowId) ?? null);
  return task ? <TaskMark state={task.state} label={task.stateLabel} /> : null;
}

function WorktreeRow({ worktree, view, side, actions, onView }) {
  const copy = COPY.worktrees;
  const viewing = worktree.path === view.files.worktree;
  const place = <span className="repo-screen__mono repo-screen__name">{worktree.place}</span>;
  return (
    <li className="repo-screen__row repo-screen__row--worktree" data-repo-worktree={worktree.branch || worktree.place} data-viewing={viewing || undefined}>
      <span className="repo-screen__cell-pick">
        {worktree.kept || !worktree.branch ? null : <Pick branch={worktree.branch} view={view} actions={actions} />}
      </span>
      <span className="repo-screen__cell-name">
        <span className="repo-screen__line">
          {worktree.readable
            ? <button type="button" className="repo-screen__open" title={COPY.branches.view(worktree.place)} onClick={() => onView(worktree.path)}>{place}</button>
            : place}
          {viewing ? <span className="repo-screen__pill">{COPY.branches.viewing}</span> : null}
        </span>
        <span className="repo-screen__faint repo-screen__mono">{worktree.branch || copy.detached}</span>
      </span>
      <span className="repo-screen__cell-agents repo-screen__faint">
        {worktree.agents.length ? worktree.agents.map(agent => (
          <button key={agent.window_id} type="button" className="repo-screen__link" title={COPY.branches.conversation} onClick={() => actions.openConversation(agent.window_id)}><AgentMark side={side} windowId={agent.window_id} />{agent.name}</button>
        )) : copy.idle}
      </span>
      <span className="repo-screen__cell-state" data-kept={worktree.kept ? true : undefined}>{said(worktree.kept) || copy.merged}</span>
    </li>
  );
}

function Worktrees({ view, side, actions, onView }) {
  const rows = view.view.worktrees;
  const copy = COPY.worktrees;
  const merged = rows.filter(row => row.branch && !row.kept).length;
  return (
    <section className="repo-screen__section" aria-label={copy.title}>
      <div className="repo-screen__bar">
        <div>
          <h2>{copy.title}<span className="repo-screen__count">{rows.length}</span></h2>
          <p className="repo-screen__lead">{copy.lead}</p>
        </div>
        <div className="repo-screen__buttons">
          {merged && !view.selected.length ? <button type="button" className="plank" data-repo-select-merged onClick={actions.selectMerged}>{copy.selectMerged(merged)}</button> : null}
        </div>
      </div>
      {rows.length ? (
        <ul className="repo-screen__table">{firstRows(rows, view.showAll.worktrees).map(worktree => (
          <WorktreeRow side={side} key={worktree.path} worktree={worktree} view={view} actions={actions} onView={onView} />
        ))}</ul>
      ) : <p className="repo-screen__empty">{copy.empty}</p>}
      <ShowAll rows={rows} open={view.showAll.worktrees} onOpen={() => actions.showAll("worktrees")} />
      <AutoCleanup view={view} actions={actions} />
    </section>
  );
}

// What gwt set aside before it removed a worktree. Reading and copying only.
function SavedWork({ view, actions }) {
  const { saved_work: saved } = view.view;
  const copy = COPY.saved;
  if (saved === undefined || saved?.total === 0) return null;
  const copies = saved?.copies ?? [];
  return (
    <section className="repo-screen__section" aria-label={copy.title} data-repo-saved>
      <h2>{copy.title}{saved ? <span className="repo-screen__count">{saved.total}</span> : null}</h2>
      <p className="repo-screen__lead">{copy.lead}</p>
      {saved ? null : <p className="repo-screen__error" role="alert">{copy.unread}</p>}
      {copies.length ? (
        <ul className="repo-screen__table">{copies.map(entry => {
          const unnamed = entry.file_count - entry.files.length;
          const answered = view.savedCopied?.commit === entry.commit ? view.savedCopied : null;
          return (
            <li key={`${entry.commit}:${entry.branch}`} className="repo-screen__row repo-screen__row--saved" data-repo-saved-copy={entry.commit}>
              <span className="repo-screen__cell-name">
                <span className="repo-screen__mono repo-screen__name">{entry.branch}</span>
                <span className="repo-screen__faint">{copy.at(shortTime(entry.saved_at), entry.based_on)}</span>
                <details className="repo-screen__saved-files">
                  <summary>{copy.files(entry.file_count)}</summary>
                  <ul className="repo-screen__mono">
                    {entry.files.map(file => <li key={file}>{file}</li>)}
                    {unnamed > 0 ? <li>{copy.more(unnamed)}</li> : null}
                  </ul>
                </details>
              </span>
              <span className="repo-screen__cell-action repo-screen__saved-action">
                <button type="button" className="plank" data-repo-restore title={entry.restore} aria-label={copy.copyOf(entry.branch, shortTime(entry.saved_at))} onClick={() => actions.copyRestore(entry)}>{copy.copy}</button>
                <span className="repo-screen__faint" role="status">{answered ? (answered.copied ? copy.copied : copy.notCopied) : ""}</span>
              </span>
              {answered && !answered.copied ? <code className="repo-screen__mono repo-screen__saved-command">{entry.restore}</code> : null}
            </li>
          );
        })}</ul>
      ) : null}
      {saved && saved.total > copies.length ? <p className="repo-screen__lead">{copy.older(copies.length, saved.total)}</p> : null}
    </section>
  );
}

// What the ticked rows lead to. Rows are ticked in two lists, so this stays at
// the foot of the screen, in sight from each of them.
function Picked({ view, actions }) {
  const copy = COPY.worktrees;
  const count = view.selected.length;
  return (
    <>
      <p className="repo-screen__sr" role="status">{view.checking ? copy.checking(view.checking) : ""}</p>
      {count || view.checkError ? (
        <div className="repo-screen__picked" data-repo-picked>
          <span className="repo-screen__picked-count">{copy.picked(count)}</span>
          <button type="button" className="plank" disabled={!count || Boolean(view.checking)} onClick={actions.clearSelection}>{copy.clear}</button>
          <button type="button" className="plank repo-screen__primary" data-repo-clean-up disabled={!count || view.loading}
            aria-disabled={Boolean(view.checking) || undefined} onClick={() => { if (!view.checking) actions.check(); }}>
            {view.checking ? copy.checking(view.checking) : copy.cleanUp(count)}
          </button>
          {view.checkError ? <p className="repo-screen__error" role="alert">{view.checkError}</p> : null}
        </div>
      ) : null}
    </>
  );
}

function AutoCleanup({ view, actions }) {
  const copy = COPY.auto;
  const { auto_cleanup: cleanup } = view.view;
  const { saving, confirm, error } = view.auto;
  const value = confirm ? "auto" : cleanup.project ?? "";
  return (
    <div className="repo-screen__auto" data-repo-auto={cleanup.project ?? "follow"}>
      <div className="repo-screen__bar">
        <div>
          <h3 id="repo-screen-auto">{copy.title}</h3>
          <p className="repo-screen__lead">{copy.lead}</p>
        </div>
        <select
          aria-labelledby="repo-screen-auto"
          value={value}
          disabled={saving || !cleanup.repository_known}
          onChange={event => actions.chooseAuto(event.target.value || null)}
        >
          <option value="">{copy.follow[cleanup.device]}</option>
          {Object.entries(copy.modes).map(([mode, label]) => <option key={mode} value={mode}>{label}</option>)}
        </select>
      </div>
      {cleanup.repository_known ? null : <p className="repo-screen__lead">{copy.unknown}</p>}
      {saving ? <p className="repo-screen__lead" role="status">{copy.saving}</p> : null}
      {error ? <p className="repo-screen__error" role="alert">{error}</p> : null}
      {confirm ? (
        <div className="repo-screen__confirm" role="group" aria-label={copy.confirmTitle} data-repo-auto-confirm>
          <strong>{copy.confirmTitle}</strong>
          <p>{copy.confirm}</p>
          <div className="repo-screen__buttons">
            <button type="button" className="plank" onClick={actions.cancelAuto}>{copy.cancel}</button>
            <button type="button" className="plank repo-screen__primary" onClick={actions.confirmAuto}>{copy.confirmYes}</button>
          </div>
        </div>
      ) : null}
      <h4>{copy.recent}</h4>
      {cleanup.recent.length ? (
        <ul className="repo-screen__recent">
          {[...cleanup.recent].reverse().map(entry => (
            <li key={`${entry.at}:${entry.branch}`} data-outcome={entry.outcome}>
              <span className="repo-screen__outcome">{copy.outcomes[entry.outcome] ?? entry.outcome}</span>
              <span className="repo-screen__mono">{entry.branch}</span>
              <span className="repo-screen__faint">{shortDate(entry.at)}</span>
              {entry.reason ? <span className="repo-screen__faint repo-screen__reason">{said(entry.reason)}</span> : null}
              {entry.archive ? <span className="repo-screen__faint repo-screen__reason">{copy.records(entry.archive)}</span> : null}
            </li>
          ))}
        </ul>
      ) : <p className="repo-screen__lead">{copy.none}</p>}
    </div>
  );
}

function Folder({ path, depth, files, actions, currentRef }) {
  const folder = files.folders[path];
  if (!folder?.open) return null;
  const indent = { paddingInlineStart: `calc(var(--space-2) + ${depth} * var(--space-4))` };
  const note = text => <li className="repo-screen__faint repo-screen__note" style={indent}>{text}</li>;
  return (
    <ul>
      {folder.error ? note(folder.error) : null}
      {folder.loading && !folder.entries ? note(COPY.files.loading) : null}
      {folder.entries?.map(entry => {
        const open = entry.directory && Boolean(files.folders[entry.path]?.open);
        return (
          <li key={entry.path}>
            <button
              type="button"
              ref={files.path === entry.path ? currentRef : undefined}
              className="repo-screen__file"
              data-repo-file={entry.path}
              data-folder={entry.directory || undefined}
              style={indent}
              title={entry.path}
              aria-expanded={entry.directory ? open : undefined}
              aria-current={files.path === entry.path ? "true" : undefined}
              onClick={() => (entry.directory ? actions.toggleFolder(entry.path) : actions.openFile(entry.path))}
            >
              <span aria-hidden="true" className="repo-screen__twist">{entry.directory ? (open ? "▾" : "▸") : ""}</span>
              <span>{entry.name}</span>
            </button>
            {entry.directory ? <Folder path={entry.path} depth={depth + 1} files={files} actions={actions} currentRef={currentRef} /> : null}
          </li>
        );
      })}
      {folder.entries && !folder.entries.length ? note(COPY.files.empty) : null}
      {folder.truncated ? note(COPY.files.more) : null}
    </ul>
  );
}

function Content({ files, actions }) {
  const copy = COPY.files;
  const message = ([title, body]) => <div className="repo-screen__blank"><h3>{title}</h3><p>{body}</p></div>;
  if (files.path === null) return message([copy.pickTitle, copy.pick]);
  const { content } = files;
  let lines = null;
  let body;
  if (files.error) body = <p className="repo-screen__error" role="alert">{files.error}</p>;
  else if (!content) body = <p className="repo-screen__blank">{copy.loading}</p>;
  else if (content.state === "text") {
    lines = content.text === "" ? 0 : content.text.replace(/\r?\n$/, "").split("\n").length;
    // Two blocks of text, not one element per line: a long file stays light.
    body = (
      <div className="repo-screen__code" role="region" aria-label={files.path} tabIndex={0}>
        <pre aria-hidden="true" className="repo-screen__numbers">{Array.from({ length: Math.max(lines, 1) }, (_, index) => index + 1).join("\n")}</pre>
        <pre className="repo-screen__text">{content.text}</pre>
      </div>
    );
  } else body = message(content.state === "too_large" ? copy.tooLarge(content.bytes) : copy.refused[content.state] ?? copy.refused.denied);
  return (
    <>
      <div className="repo-screen__file-head">
        <span className="repo-screen__mono repo-screen__name">{files.path}</span>
        {lines === null ? null : <span className="repo-screen__faint">{copy.lines(lines)}</span>}
        <span className="repo-screen__faint" role="status">{files.copied || ""}</span>
        <button type="button" className="plank" onClick={() => actions.copyPath(files.path)}>{copy.copy}</button>
      </div>
      {body}
    </>
  );
}

function Files({ view, actions, sectionRef, viewerRef }) {
  const { files } = view;
  const copy = COPY.files;
  const worktree = view.view.worktrees.find(row => row.path === files.worktree);
  const treeRef = useRef(null);
  const currentRef = useRef(null);
  // A file opened from another screen shows up as its folders are read.
  useEffect(() => {
    if (files.jump) scrollIntoContainer(treeRef.current, currentRef.current);
  }, [files.jump, files.folders]);
  return (
    <section className="repo-screen__section" aria-label={copy.title} ref={sectionRef}>
      <h2>{copy.title}</h2>
      {worktree ? (
        <>
          <p className="repo-screen__lead">{copy.lead(<Fragment key="place">
            <span className="repo-screen__mono">{worktree.place}</span>
            {worktree.branch ? <>{" · "}<span className="repo-screen__mono">{worktree.branch}</span></> : null}
          </Fragment>)}</p>
          <div className="repo-screen__files">
            <nav className="repo-screen__tree" aria-label={copy.tree} ref={treeRef}><Folder path="" depth={0} files={files} actions={actions} currentRef={currentRef} /></nav>
            <div className="repo-screen__viewer" ref={viewerRef}><Content files={files} actions={actions} /></div>
          </div>
        </>
      ) : <p className="repo-screen__empty">{copy.none}</p>}
    </section>
  );
}

export function RepositoryScreen({ store, side, actions }) {
  const view = useStoreSelector(store, selectView);
  const rootRef = useRef(null);
  const filesRef = useRef(null);
  const viewerRef = useRef(null);
  const showFiles = () => scrollToTopOf(rootRef.current, filesRef.current);
  // Choosing a row shows its files further down: bring them into sight.
  const asked = useRef(false);
  useEffect(() => {
    if (!asked.current) return;
    asked.current = false;
    showFiles();
  }, [view.files.worktree]);
  // A file another screen asked for. The page is only long enough to reach it
  // once its text is there. In one column the folders would push it down.
  useEffect(() => {
    if (!view.files.jump) return;
    scrollToTopOf(rootRef.current, isBelowFolders(viewerRef.current) ? viewerRef.current : filesRef.current);
  }, [view.files.jump, view.files.loading, view.files.folders]);
  const onView = path => {
    asked.current = true;
    if (path === view.files.worktree) {
      asked.current = false;
      showFiles();
    } else actions.openWorktree(path);
  };
  return (
    <section className="repo-screen" ref={rootRef} aria-label={COPY.title} aria-busy={view.loading}>
      <header className="repo-screen__header">
        <div>
          <h1>{COPY.title}</h1>
          <p className="repo-screen__lead">{COPY.lead}</p>
          {view.view ? <p className="repo-screen__lead repo-screen__mono">{view.view.path}</p> : null}
        </div>
        <button type="button" className="plank" data-repo-refresh disabled={view.loading} onClick={actions.reload}>{view.error ? COPY.retry : COPY.refresh}</button>
      </header>
      <p className="repo-screen__status" role="status">{view.loading ? COPY.loading : ""}</p>
      {view.error ? <p className="repo-screen__error" role="alert">{view.error}</p> : null}
      {view.view ? (
        <>
          <Branches view={view} actions={actions} onView={onView} />
          <OnGithub view={view} actions={actions} />
          <Worktrees side={side} view={view} actions={actions} onView={onView} />
          <SavedWork view={view} actions={actions} />
          <Files view={view} actions={actions} sectionRef={filesRef} viewerRef={viewerRef} />
          <Picked view={view} actions={actions} />
        </>
      ) : null}
    </section>
  );
}
