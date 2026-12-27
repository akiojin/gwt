import { createUiStateStore } from "./ui-state-store.js";

// What the list of projects says about all of them (project-list-screen
// FR-009, FR-010): what this computer did today and how many tasks it runs.
// What today finished is read when the list shows and when a task leaves the
// navigation meanwhile, never on a timer. A number nobody knows is left out.

const AMOUNT = new Intl.NumberFormat("en", { notation: "compact", maximumFractionDigits: 1 });

// The readable projects are a minimum of the whole.
const atLeast = ({ count, unread_projects: unread }) => unread ? (count ? `${count}+` : null) : String(count);

function tokensToday(consumption) {
  const known = (consumption || []).filter(entry => entry.today);
  if (!known.length) return null;
  const amount = AMOUNT.format(known.reduce((sum, { today }) => sum + (today.input || 0) + (today.output || 0) + (today.cached || 0), 0));
  return known.some(entry => entry.partial) ? `${amount}+` : amount;
}

function nowView({ tokens, daily, today, limit, running }) {
  const count = Number(running);
  return {
    today: [
      ["tokens", tokens, daily ? `of ${AMOUNT.format(daily * 1_000_000)} tokens` : "tokens"],
      ["finished", today && atLeast(today.finished), today?.finished.count === 1 && !today.finished.unread_projects ? "task finished" : "tasks finished"],
      ["landed", today && atLeast(today.landed), today?.landed.count === 1 && !today.landed.unread_projects ? "pull request landed" : "pull requests landed"],
    ].filter(([, value]) => value !== null).map(([kind, value, label]) => ({ kind, value, label })),
    atOnce: running === null || limit === null ? null
      : { running: count, limit, free: Math.max(0, limit - count) },
  };
}

export function createProjectListNow({ send }) {
  let known = { tokens: null, daily: null, today: null, limit: null, running: null };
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
      know({ running: loaded ? projects.reduce((sum, project) => sum + project.running, 0) : null });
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
          know({ tokens: tokensToday(event.consumption) });
          break;
        case "machine_settings":
          know({ limit: Number.isSafeInteger(event.worker_count) && event.worker_count > 0 ? event.worker_count : null,
            daily: Number.isSafeInteger(event.daily_tokens_millions) && event.daily_tokens_millions > 0 ? event.daily_tokens_millions : null });
          break;
      }
    },
  };
}
