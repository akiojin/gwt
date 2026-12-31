import { createUiStateStore } from "./ui-state-store.js";
import { locale, say } from "./say.js";

// What the list of projects says about all of them (project-list-screen
// FR-009, FR-010): what this computer did today and how many tasks it runs.
// What today finished is read when the list shows and when a task leaves the
// navigation meanwhile, never on a timer. A number nobody knows is left out.

const AMOUNT = new Intl.NumberFormat(locale, { notation: "compact", maximumFractionDigits: 1 });

// The readable projects are a minimum of the whole.
const atLeast = ({ count, unread_projects: unread }) => unread ? (count ? `${count}+` : null) : String(count);

function tokensToday(consumption) {
  const known = (consumption || []).filter(entry => entry.today);
  if (!known.length) return null;
  const amount = AMOUNT.format(known.reduce((sum, { today }) => sum + (today.input || 0) + (today.output || 0) + (today.cached || 0), 0));
  return known.some(entry => entry.partial) ? `${amount}+` : amount;
}

const clock = hour => `${String(hour % 24).padStart(2, "0")}:00`;

// The tokens of today by hour, over all tools. A day without any has no bars.
function hoursOf(consumption) {
  const sums = Array.from({ length: 24 }, (_, hour) => (consumption || []).reduce((sum, entry) => sum + (entry.today_hours?.[hour] || 0), 0));
  const most = Math.max(...sums);
  if (!most) return null;
  const busiest = sums.indexOf(most);
  return {
    label: say`Tokens by hour. Most were used from ${clock(busiest)} to ${clock(busiest + 1)}.`,
    bars: sums.map((sum, hour) => ({ share: Math.round(sum / most * 100), label: say`${clock(hour)} to ${clock(hour + 1)}: ${AMOUNT.format(sum)} tokens` })),
  };
}

function nowView({ tokens, hours, daily, today, limit, running, places }) {
  const count = Number(running);
  // An agent that waits, or that reviews, keeps its place too.
  const taken = Math.max(count, places);
  return {
    hours,
    // The number stands before its words.
    today: [
      ["tokens", tokens, daily ? say`of ${AMOUNT.format(daily * 1_000_000)} tokens##after a number` : say`tokens##after a number`],
      ["finished", today && atLeast(today.finished), today?.finished.count === 1 && !today.finished.unread_projects ? say`task finished##after a number` : say`tasks finished##after a number`],
      ["landed", today && atLeast(today.landed), today?.landed.count === 1 && !today.landed.unread_projects ? say`pull request merged##after a number` : say`pull requests merged##after a number`],
    ].filter(([, value]) => value !== null).map(([kind, value, label]) => ({ kind, value, label })),
    atOnce: running === null || limit === null ? null
      : { running: count, limit, taken, free: Math.max(0, limit - taken) },
  };
}

export function createProjectListNow({ send }) {
  let known = { tokens: null, hours: null, daily: null, today: null, limit: null, running: null, places: 0 };
  const store = createUiStateStore(nowView(known));
  let request = 0, shown = false, connected = false;
  // The tasks of the navigation, once the whole list came.
  let tasks = null;
  const know = change => {
    known = { ...known, ...change };
    const next = nowView(known);
    if (JSON.stringify(next) !== JSON.stringify(store.read())) store.update(() => next);
  };
  const load = () => {
    if (!shown || !connected) return;
    request += 1;
    send({ kind: "load_today", request_id: request });
  };
  return {
    store,
    show(visible) {
      if (visible === shown) return;
      shown = visible;
      load();
    },
    connected() { connected = true; load(); },
    connectionLost() { connected = false; tasks = null; },
    // The projects of the navigation, whole after every change.
    setProjects({ loaded, projects }) {
      const sum = key => projects.reduce((all, project) => all + (project[key] || 0), 0);
      know({ running: loaded ? sum("running") : null, places: loaded ? sum("places") : 0 });
    },
    receive(event) {
      switch (event.kind) {
        case "today":
          if (event.request_id === request) know({ today: event });
          break;
        case "side_list":
        {
          const ids = (event.tasks || []).map(task => task.id);
          // A whole list names nothing that left: what is not in it did.
          const left = event.full ? (tasks ? [...tasks].filter(id => !ids.includes(id)) : []) : event.removed || [];
          tasks = event.full ? new Set(ids) : tasks && new Set([...tasks, ...ids].filter(id => !left.includes(id)));
          if (left.length) load();
          break;
        }
        case "provider_usage":
          know({ tokens: tokensToday(event.consumption), hours: hoursOf(event.consumption) });
          break;
        case "machine_settings":
          know({ limit: Number.isSafeInteger(event.worker_count) && event.worker_count > 0 ? event.worker_count : null,
            daily: Number.isSafeInteger(event.daily_tokens_millions) && event.daily_tokens_millions > 0 ? event.daily_tokens_millions : null });
          break;
      }
    },
  };
}
