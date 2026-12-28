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

/// What the person allowed: one project of one computer.
export const placeOf = ({ hostId, project }) => JSON.stringify([hostId, project]);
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

/// Make room for another computer in the place of the last one, which may have
/// no entry yet.
function change(store, computer, act) {
  const read = store.get(LAST);
  read.onsuccess = () => {
    const last = read.result;
    if (!last || entryOf(last) === entryOf(computer)) return act(last);
    const entry = store.get(entryOf(last));
    entry.onsuccess = () => {
      if (isNewer(last, entry.result)) store.put(merged(last, entry.result), entryOf(last));
      act(null);
    };
  };
}

/// Keep what later connections need, as the computer used last. The invitation
/// of the first one is spent.
export async function saveComputer({ secret: _spent, ...computer }) {
  // Without this the browser may clear the pairing when storage runs low.
  await navigator.storage?.persist?.().catch(() => false);
  await run("readwrite", store => change(store, computer, () => {
    store.put(computer, entryOf(computer));
    store.put(computer, LAST);
  }));
}

/// Take this one computer off this device. What the computer allowed is not
/// changed by that.
export const forgetComputer = computer => run("readwrite", store => change(store, computer, last => {
  store.delete(entryOf(computer));
  if (last) store.delete(LAST);
}));

/// Keep the name of a computer that lets this device in no more, and nothing
/// that could still open a door.
export const endComputer = ({ hostId, project, hostName, projectName, label }) =>
  run("readwrite", store => change(store, { hostId, project }, last => {
    store.put({ hostId, project, hostName, projectName, label, ended: true }, entryOf({ hostId, project }));
    if (last) store.delete(LAST);
  }));

/// Change what the person calls it, without making it the one used last.
export const nameComputer = computer => run("readwrite", store => change(store, computer, () => store.put(computer, entryOf(computer))));
