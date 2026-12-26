// The one paired computer this phone remembers. The key is stored as an object
// whose private half the browser never gives out, so it cannot be copied.

const NAME = "gwt-mobile";
const STORE = "computers";
const ONLY = "current";
/// A computer whose person has not allowed this phone yet, as far as it knows.
const ASKED = "asked";

/// iOS can leave this unanswered for as long as the page is open.
const ANSWER_MS = 4_000;

function open() {
  return new Promise((resolve, reject) => {
    setTimeout(() => reject(new Error("The phone's storage does not answer.")), ANSWER_MS);
    const request = indexedDB.open(NAME, 1);
    request.onupgradeneeded = () => request.result.createObjectStore(STORE);
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
}

async function run(mode, act) {
  const database = await open();
  try {
    return await new Promise((resolve, reject) => {
      const transaction = database.transaction(STORE, mode);
      const request = act(transaction.objectStore(STORE));
      transaction.oncomplete = () => resolve(request.result);
      transaction.onabort = () => reject(transaction.error);
      transaction.onerror = () => reject(transaction.error);
    });
  } finally {
    database.close();
  }
}

export const loadComputer = () => run("readonly", store => store.get(ONLY));
export const loadAsked = () => run("readonly", store => store.get(ASKED));
export const forgetAsked = () => run("readwrite", store => store.delete(ASKED));
/// Kept apart, so that a phone that is not allowed keeps its earlier computer.
export const saveAsked = asked => run("readwrite", store => store.put(asked, ASKED));
export const forgetComputer = () => run("readwrite", store => store.delete(ONLY));

/// Keep what later connections need. The invitation of the first is spent.
export async function saveComputer({ secret: _spent, ...computer }) {
  // Without this the browser may clear the pairing when storage runs low.
  await navigator.storage?.persist?.().catch(() => false);
  await run("readwrite", store => store.put(computer, ONLY));
}
