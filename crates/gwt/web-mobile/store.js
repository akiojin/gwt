// The computers this device remembers: one entry for each project of each
// computer, with a key of its own. A key is stored as an object whose private
// half the browser never gives out, so it cannot be copied.

const NAME = "gwt-mobile";
const STORE = "computers";
/// The computer used last. Pages before 2026-12-28 know only this one, so it is
/// still written: such a page goes on with it and leaves the entries alone.
const LAST = "current";
/// A computer whose person has not allowed this phone yet, as far as it knows.
const ASKED = "asked";
const ENTRY = "computer:";

/// iOS can leave this unanswered for as long as the page is open.
const ANSWER_MS = 4_000;

/// What the person allowed: one project of one computer, or that computer with
/// all its projects (`all`), by the code of this one. A computer is known by its
/// key.
export const placeOf = ({ hostId, hostFingerprint, project }) => JSON.stringify([hostId, hostFingerprint, project]);
/// The project of it that is in use now.
export const projectOf = ({ project, projectNow }) => projectNow ?? project;
/// What is kept for that project: a message that is being written, pictures.
export const spotOf = (computer, project = projectOf(computer)) => placeOf({ ...computer, project });
const entryOf = computer => ENTRY + placeOf(computer);

function open() {
  return new Promise((resolve, reject) => {
    setTimeout(() => reject(new Error("The phone's storage does not answer.")), ANSWER_MS);
    // A higher version would lock out the pages before this one.
    const request = indexedDB.open(NAME, 1);
    request.onupgradeneeded = () => request.result.createObjectStore(STORE);
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
}

/// One transaction: all that `act` does with the store is kept, or nothing.
async function run(mode, act) {
  const database = await open();
  try {
    return await new Promise((resolve, reject) => {
      const transaction = database.transaction(STORE, mode);
      const request = act(transaction.objectStore(STORE));
      transaction.oncomplete = () => resolve(request?.result);
      transaction.onabort = () => reject(transaction.error);
      transaction.onerror = () => reject(transaction.error);
    });
  } finally {
    database.close();
  }
}

/// Whether an earlier page paired `last` after `entry` was kept.
const isNewer = (last, entry) => !entry || (last.deviceId !== entry.deviceId && last.expiresAt > (entry.expiresAt ?? 0));
const merged = (last, entry) => (entry?.label ? { ...last, label: entry.label } : last);

/// Every computer, also the one an earlier page kept.
export async function loadComputers() {
  let keys, values;
  await run("readonly", store => {
    keys = store.getAllKeys();
    values = store.getAll();
  });
  const stored = new Map(keys.result.map((key, index) => [key, values.result[index]]));
  const last = stored.get(LAST);
  if (last && isNewer(last, stored.get(entryOf(last)))) stored.set(entryOf(last), merged(last, stored.get(entryOf(last))));
  return [...stored].filter(([key]) => key.startsWith(ENTRY)).map(([, computer]) => computer);
}

export const loadAsked = () => run("readonly", store => store.get(ASKED));
export const forgetAsked = () => run("readwrite", store => store.delete(ASKED));
/// Kept apart, so that a phone that is not allowed keeps its earlier computers.
export const saveAsked = asked => run("readwrite", store => store.put(asked, ASKED));

/// Look at what is kept of this computer now, and change it in the same
/// transaction: another tab may have changed it meanwhile. `act` gets that, and
/// whether it is the one used last. Another computer used last gets an entry
/// first, as it may have none yet.
function change(store, computer, act) {
  const read = (key, next) => {
    const request = store.get(key);
    request.onsuccess = () => next(request.result);
  };
  const own = entryOf(computer);
  read(LAST, last => read(own, entry => {
    if (!last) return act(entry, false);
    if (entryOf(last) === own) return act(isNewer(last, entry) ? merged(last, entry) : entry, true);
    read(entryOf(last), other => {
      if (isNewer(last, other)) store.put(merged(last, other), entryOf(last));
      act(entry, false);
    });
  }));
}
/// Change what is kept, only while it is still what the caller knows. A computer
/// that was added again has another device, and one that was removed is gone.
const changeKnown = (computer, act) => run("readwrite", store => change(store, computer, (now, isLast) => {
  if (now && now.deviceId === computer.deviceId) act(store, now, isLast);
}));

/// Keep a computer that was just added, as the one used last. Its invitation is
/// spent.
export async function addComputer({ secret: _spent, ...computer }) {
  // Without this the browser may clear the pairing when storage runs low.
  navigator.storage?.persist?.().catch(() => false);
  await run("readwrite", store => change(store, computer, () => {
    store.put(computer, entryOf(computer));
    store.put(computer, LAST);
  }));
}

/// This computer is used now, and `news` of it changed.
export const useComputer = (computer, news) => changeKnown(computer, (store, now) => {
  if (now.ended) return;
  const next = { ...now, ...news };
  store.put(next, entryOf(computer));
  store.put(next, LAST);
});

/// Take this one computer off this device. What the computer allowed is not
/// changed by that.
export const forgetComputer = computer => run("readwrite", store => change(store, computer, (_now, isLast) => {
  store.delete(entryOf(computer));
  if (isLast) store.delete(LAST);
}));

/// What stays of a computer that lets this device in no more: nothing that
/// could still open a door.
export const endedOf = ({ hostId, hostFingerprint, project, deviceId, hostName, projectName, label, expiresAt }) =>
  ({ hostId, hostFingerprint, project, deviceId, hostName, projectName, label, expiresAt, ended: true });
export const endComputer = computer => changeKnown(computer, (store, now, isLast) => {
  store.put(endedOf(now), entryOf(computer));
  if (isLast) store.delete(LAST);
});

/// Change what is known of it, such as what the person calls it, without making
/// it the one used last.
export const noteComputer = (computer, news) =>
  changeKnown(computer, (store, now) => store.put({ ...now, ...news }, entryOf(computer)));
