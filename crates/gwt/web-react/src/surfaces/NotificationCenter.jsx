import { memo, useState } from "react";
import { MovingRows } from "../components/MovingRows.jsx";
import { RollingNumber } from "../components/RollingNumber.jsx";
import { StateIcon } from "../components/StateIcon.jsx";
import { useSlidingMark } from "../hosts/useSlidingMark.js";
import { clockOf, dateAndClock } from "../../../web/time-format.js";
import { isPastNotice } from "../../../web/recent.js";
import { locale, said, say } from "../../../web/say.js";

// The notification screen (specs/gui/notification-toast-center.md FR-024 to
// FR-028, FR-032). The history model owns the rows; this surface groups them
// by day and draws one notice per row. Issue #3979: severity is encoded twice,
// by color and by the shape of the mark, so rows stay sortable in grayscale.
const SEVERITY_BY_LEVEL = { error: "critical", warn: "warning", success: "good" };
const CATEGORY_ICON = { decision: "decision", report: "done", info: "activity" };

const COPY = {
  title: say`Notifications`,
  lead: say`What the PM and the agents reported in this project.`,
  filters: say`Kind of notification`,
  all: say`All`,
  markRead: count => (count ? say`Mark ${count} as read` : say`No unread notifications`),
  clearAll: say`Clear all`,
  clearCategory: label => say`Clear "${label}"`,
  emptyTitle: say`No notifications`,
  emptyBody: say`Questions that need your answer, finished work, and news about limits and updates appear here.`,
  emptyCategoryTitle: say`No notifications of this kind`,
  emptyCategoryBody: say`Choose another kind to see the rest.`,
  dropped: count => (count === 1 ? say`1 older notification is no longer kept.` : say`${count} older notifications are no longer kept.`),
  quiet: say`Nothing new in the last 3 days`,
  earlier: count => say`Show ${count} from more than 3 days ago`,
  hideEarlier: say`Hide the older ones`,
  today: say`Today`,
  yesterday: say`Yesterday`,
  machine: say`This computer`,
  unread: say`Unread`,
  resolved: say`Resolved`,
  more: say`Show details`,
  less: say`Hide details`,
  dismiss: say`Dismiss notification`,
  details: say`Details`,
  occurrences: say`When it happened`,
  settings: say`Notification settings`,
  latest: (shown, count) => say`The latest ${shown} of ${count}.`,
  detailsGone: say`The diagnostic details are not kept after a reload. Logs has the original output.`,
};

const dayKey = date => `${date.getFullYear()}-${date.getMonth()}-${date.getDate()}`;

function dayLabel(date, now) {
  const yesterday = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1);
  if (dayKey(date) === dayKey(now)) return COPY.today;
  if (dayKey(date) === dayKey(yesterday)) return COPY.yesterday;
  return date.toLocaleDateString(locale, { month: "short", day: "numeric", weekday: "short",
    year: date.getFullYear() === now.getFullYear() ? undefined : "numeric" });
}

// Days newest first; the rows of one day keep the order of the history.
function groupByDay(rows, now) {
  const days = new Map();
  for (const row of rows) {
    const date = new Date(row.latestAt);
    const key = dayKey(date);
    const start = new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime();
    if (!days.has(key)) days.set(key, { key, start, label: dayLabel(date, now), rows: [] });
    days.get(key).rows.push(row);
  }
  return [...days.values()].sort((left, right) => right.start - left.start);
}

function sourceLabel(row) {
  if (row.project === null) return COPY.machine;
  return [row.project, row.issueNumber && `#${row.issueNumber}`].filter(Boolean).join(" ");
}

// The latest details stay in the page while hidden, so its own search and a
// reader's find reach them; the list of occurrences is drawn on demand.
function RowDetails({ id, row, expanded }) {
  return (
    <div className="notification-center__more" id={id} hidden={!expanded}>
      {row.details ? (
        <section className="notification-center__details">
          <h4>{COPY.details}</h4>
          <div className="notification-center__details-content">{said(row.details)}</div>
        </section>
      ) : row.hadDetails ? <p>{COPY.detailsGone}</p> : null}
      {expanded && row.count > 1 ? (
        <section className="notification-center__occurrences">
          <h4>{COPY.occurrences}</h4>
          {row.count > row.occurrences.length ? <p>{COPY.latest(row.occurrences.length, row.count)}</p> : null}
          <ol className="notification-center__occurrence-list">
            {[...row.occurrences].reverse().map((entry, index) => (
              <li key={index}>
                <time dateTime={entry.at}>{dateAndClock(entry.at)}</time>
                {[entry.title, entry.message, entry.details].filter(Boolean).map(said).join("\n")}
              </li>
            ))}
          </ol>
        </section>
      ) : null}
    </div>
  );
}

const NoticeRow = memo(function NoticeRow({ row, categoryLabels, activate, markRead, dismiss, bindRow }) {
  const [expanded, setExpanded] = useState(false);
  const severity = SEVERITY_BY_LEVEL[row.level] || "neutral";
  const icon = severity === "critical" ? "error" : severity === "warning" && row.category === "info" ? "warning" : CATEGORY_ICON[row.category];
  const expandable = Boolean(row.details || row.hadDetails || row.count > 1);
  const moreId = `notification-${row.id}-more`;
  const source = sourceLabel(row);
  const content = (
    <>
      <span className="notification-center__title">{said(row.genericTitle ? row.message : row.title)}</span>
      {row.message && !row.genericTitle ? <span className="notification-center__message">{said(row.message)}</span> : null}
      <span className="notification-center__meta">
        <span className="notification-center__category" data-category={row.category}>{categoryLabels[row.category]}</span>
        {source ? <span className="notification-center__source">{source}</span> : null}
        {row.count > 1 ? <span className="notification-center__count" title={say`${row.count} occurrences`}>×{row.count}</span> : null}
        {row.resolved ? <span className="notification-center__resolved">{COPY.resolved}</span> : null}
        {row.unread ? <span className="notification-center__unread-text">{COPY.unread}</span> : null}
      </span>
    </>
  );
  return (
    <article ref={node => bindRow(row.id, node)} className="notification-center__item"
      data-level={row.level} data-kind={row.kind} data-category={row.category} data-severity={severity}
      data-unread={row.unread} data-resolved={row.surface ? row.resolved : undefined}
      data-error-key={row.surface && row.key ? row.key : undefined}>
      <span className="notification-center__dot" aria-hidden="true" />
      <span className="notification-center__severity" data-severity={severity} data-icon={icon}
        role={icon === "error" || icon === "warning" ? "img" : undefined}
        aria-label={icon === "error" ? say`Error` : icon === "warning" ? say`Warning` : undefined}
        aria-hidden={icon === "error" || icon === "warning" ? undefined : "true"}>
        <StateIcon name={icon} />
      </span>
      {row.activatable
        ? <button type="button" className="notification-center__open" onClick={() => activate(row.id)}>{content}</button>
        : <div className="notification-center__open" onClick={() => markRead(row.id)}>{content}</div>}
      <time className="notification-center__time" dateTime={row.latestAt}>{clockOf(row.latestAt)}</time>
      <span className="notification-center__row-actions">
        {expandable ? (
          <button type="button" className="notification-center__expand" aria-expanded={expanded} aria-controls={moreId}
            aria-label={expanded ? COPY.less : COPY.more} title={expanded ? COPY.less : COPY.more}
            onClick={() => { setExpanded(!expanded); markRead(row.id); }}>
            <StateIcon name={expanded ? "up" : "down"} />
          </button>
        ) : null}
        <button type="button" className="notification-center__dismiss" aria-label={COPY.dismiss} title={COPY.dismiss}
          onClick={() => dismiss(row.id)}><StateIcon name="close" /></button>
      </span>
      {expandable ? <RowDetails id={moreId} row={row} expanded={expanded} /> : null}
    </article>
  );
});

// What stands under a row that goes takes its place, the foot of the screen too.
const ROWS = ".notification-center__day-title, .notification-center__item, .notification-center__earlier, .notification-center__dropped, .notification-center__footer";

export function NotificationCenter({
  rows, categories, categoryCounts, categoryLabels, filter, dropped, unread, now,
  setFilter, earlier: open, setEarlier, clear, markAllRead, bindFooter, lead = COPY.lead, openSettings, ...actions
}) {
  const shown = filter === "all" ? rows : rows.filter(row => row.category === filter);
  // What is more than three days old opens when a person looks for it (FR-048).
  const recent = shown.filter(row => !isPastNotice(row, now)), earlier = shown.length - recent.length;
  const drawn = open ? shown : recent;
  const tabs = useSlidingMark('[aria-pressed="true"]', "::after");
  const filters = [["all", COPY.all, rows.length], ...categories.map(category => [category, categoryLabels[category], categoryCounts[category]])];
  return (
    <MovingRows settle as="section" order={drawn.map(row => row.id).join()} scene={filter} items={ROWS} className="notification-center" id="notification-center" aria-labelledby="notification-center-title">
      <header className="notification-center__header">
        <h2 id="notification-center-title">{COPY.title}</h2>
        <p>{lead}</p>
      </header>
      <div className="notification-center__bar">
        <div className="notification-center__categories" role="group" aria-label={COPY.filters} ref={tabs}>
          {filters.map(([value, label, count]) => (
            <button type="button" key={value} className="notification-center__category-count" data-category={value}
              aria-pressed={filter === value} onClick={() => setFilter(value)}>{label} <span><RollingNumber value={count} /></span></button>
          ))}
        </div>
        <div className="notification-center__actions">
          <button type="button" className="notification-center__mark-read" disabled={!unread} onClick={markAllRead}>{COPY.markRead(unread)}</button>
          <button type="button" className="notification-center__clear" disabled={!drawn.length} onClick={clear}>
            {filter === "all" ? COPY.clearAll : COPY.clearCategory(categoryLabels[filter])}
          </button>
        </div>
      </div>
      {shown.length ? drawn.length ? null : <div className="notification-center__empty"><h3>{COPY.quiet}</h3></div> : (
        <div className="notification-center__empty">
          <h3>{rows.length ? COPY.emptyCategoryTitle : COPY.emptyTitle}</h3>
          <p>{rows.length ? COPY.emptyCategoryBody : COPY.emptyBody}</p>
        </div>
      )}
      <div className="notification-center__list" role="log" aria-live="polite" aria-label={say`Notification history`}>
        {groupByDay(drawn, now).map(day => (
          <section key={day.key} className="notification-center__day" aria-label={day.label}>
            <h3 className="notification-center__day-title">{day.label} <span>{day.rows.length}</span></h3>
            {day.rows.map(row => <NoticeRow key={row.id} row={row} categoryLabels={categoryLabels} {...actions} />)}
          </section>
        ))}
      </div>
      {earlier ? <button type="button" className="text-button notification-center__earlier" data-notices-earlier aria-expanded={open} onClick={() => setEarlier(!open)}>{open ? COPY.hideEarlier : COPY.earlier(earlier)}</button> : null}
      {dropped ? <p className="notification-center__dropped">{COPY.dropped(dropped)}</p> : null}
      <footer className="notification-center__footer" ref={bindFooter}>
        {openSettings ? (
          <div className="notification-settings">
            <button type="button" className="notification-settings__toggle" onClick={openSettings}>{COPY.settings}</button>
          </div>
        ) : null}
      </footer>
    </MovingRows>
  );
}
