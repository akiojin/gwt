import { createUiStateStore } from "./ui-state-store.js";
import { createIslandContainer, mountIsland } from "./react/islands.js";
import { say } from "./say.js";

// What the agents of the open project learned, as a list a person reads,
// corrects and forgets (lessons-semantic-search FR-036 to FR-041). The log is
// read when the list opens and after each change; nothing asks again by itself.
// `project_memory` answers a list and a change alike.

const FIRST = 20;
const MORE = 50;
const EMPTY = Object.freeze({
  loading: false, changing: false, view: null, error: "", changeError: "", query: "", limit: FIRST,
  // Entries taken out on this page, which can still be put back. `after` is
  // the entry above, or null at the top.
  forgotten: [],
  // The entry being corrected, with the words as they stand in its fields.
  edit: null,
  // The entry that takes the keyboard focus when its row comes back.
  returned: null,
  // Counts the times something else sent the reader here.
  reveal: 0,
});
const NOT_SENT = say`The connection was lost, so this change may not have been made. Look at the list again before you repeat it.`;

export function createProjectMemory({ send, projectRoot, openTask, setTimer = setTimeout, clearTimer = clearTimeout }) {
  const store = createUiStateStore(EMPTY);
  const set = patch => store.update(state => ({ ...state, ...patch }));
  let request = 0, listing = 0, change = null, root = null, typing = 0, askedFor = "";

  function ask(extra) {
    const { query, limit } = store.read();
    const id = ++request;
    askedFor = query;
    return send({ kind: "project_memory", request_id: id, query, limit, ...extra }) === "unavailable" ? 0 : id;
  }
  function load() {
    clearTimer(typing);
    // The answer to a change brings the list too.
    if (!root || change) return;
    listing = ask({});
    set({ loading: listing > 0, returned: null });
  }
  // Words typed while a change was on its way still have to be looked for.
  store.subscribe(({ changing }) => changing, changing => {
    if (!changing && store.read().query !== askedFor) load();
  });
  function enter() {
    if ((projectRoot() || null) === root) return;
    root = projectRoot() || null;
    listing = 0;
    change = null;
    store.update(({ reveal }) => ({ ...EMPTY, reveal }));
  }

  function submit(asked, about = {}) {
    if (change) return;
    clearTimer(typing);
    listing = 0;
    set({ changeError: "", loading: false });
    const id = ask({ change: asked });
    if (!id) { set({ changeError: NOT_SENT }); return; }
    change = { id, asked, ...about };
    set({ changing: true });
  }
  const actions = {
    find(query) {
      set({ query, limit: FIRST });
      clearTimer(typing);
      typing = setTimer(load, 250);
    },
    more() { set({ limit: store.read().limit + MORE }); load(); },
    retry: () => load(),
    openTask: number => openTask(number),
    edit: entry => set({ changeError: "", edit: { id: entry.id, title: entry.title, names: entry.parts.map(part => part.name), parts: entry.parts.map(part => part.text) } }),
    type: patch => store.update(state => ({ ...state, edit: { ...state.edit, ...patch } })),
    typePart: (at, text) => store.update(state => ({ ...state, edit: { ...state.edit, parts: state.edit.parts.map((part, i) => i === at ? text : part) } })),
    cancel: () => { if (!change) set({ edit: null, changeError: "", returned: store.read().edit?.id ?? null }); },
    save() {
      const { edit } = store.read();
      if (edit) submit({ action: "edit", id: edit.id, title: edit.title, parts: edit.parts });
    },
    forget: entry => submit({ action: "forget", id: entry.id }, { entry }),
    restore: item => submit({ action: "restore", ...item.record }, { item }),
  };

  function changed(state, { asked, entry, item }, { view, forgotten: record }) {
    const before = state.view?.entries || [];
    const at = before.findIndex(({ id }) => id === asked.id);
    let { forgotten } = state, returned = null;
    if (asked.action === "forget") {
      const after = before[at - 1]?.id ?? null;
      const above = forgotten.filter(other => other.after === after);
      const below = forgotten.filter(other => other.after === entry.id).map(other => ({ ...other, after }));
      const rest = forgotten.filter(other => other.after !== after && other.after !== entry.id);
      forgotten = [...rest, ...above, { key: `${entry.id} ${request}`, id: entry.id, title: entry.title, after, record }, ...below];
    } else if (asked.action === "restore") {
      forgotten = forgotten.filter(other => other !== item);
      returned = item.id;
    } else {
      // The entry has a new id where it stood.
      returned = view?.entries[at]?.id ?? null;
      forgotten = forgotten.map(other => other.after === asked.id ? { ...other, after: returned } : other);
    }
    return { forgotten, returned, ...(asked.action === "edit" ? { edit: null } : {}) };
  }

  function receive(event) {
    const { request_id: id, view, change_error: changeError } = event;
    const made = change?.id === id ? change : null;
    if (!made && id !== listing) return;
    if (made) change = null;
    store.update(state => ({
      ...state, loading: false, error: event.error || "", ...(view ? { view } : {}),
      ...(made ? { changing: false, changeError: changeError || "" } : {}),
      ...(made && !changeError ? changed(state, made, event) : {}),
    }));
  }

  return {
    store, receive,
    check() { enter(); load(); },
    mount: container => mountIsland("project-memory", createIslandContainer(container), { store, actions, first: FIRST }),
    // Show the entries that hold these words, such as a search result, once
    // the settings of the project open.
    show(query) {
      enter();
      set({ query, limit: FIRST, reveal: store.read().reveal + 1 });
    },
    // An answer that was on its way is lost; a change is never sent twice.
    connected() {
      const lost = Boolean(change);
      change = null;
      set({ loading: false, changing: false, ...(lost ? { changeError: NOT_SENT } : {}) });
      if (root) load();
    },
  };
}
