// A phone's storage for the tests. It answers later, one request after
// another and one transaction after another, and keeps all that a transaction
// did or nothing.
export function phoneStorage(entries = []) {
  const storage = { kept: new Map(entries), opened: [] };
  let turn = Promise.resolve();
  const database = {
    close() {},
    transaction(_store, mode) {
      let draft, over;
      const before = turn;
      turn = new Promise(resolve => (over = resolve));
      const begun = before.then(() => (draft = new Map(storage.kept)));
      const transaction = {};
      let open = 0;
      const ask = act => {
        const request = {};
        open += 1;
        begun.then(() => setImmediate(() => {
          request.result = act();
          request.onsuccess?.();
          open -= 1;
          if (open) return;
          if (mode === "readwrite") storage.kept = draft;
          over();
          transaction.oncomplete();
        }));
        return request;
      };
      const write = act => {
        if (mode !== "readwrite") throw new Error("read only");
        return ask(act);
      };
      transaction.objectStore = () => ({
        get: key => ask(() => draft.get(key)),
        getAll: () => ask(() => [...draft.values()]),
        getAllKeys: () => ask(() => [...draft.keys()]),
        put: (value, key) => write(() => void draft.set(key, value)),
        delete: key => write(() => void draft.delete(key)),
      });
      return transaction;
    },
  };
  storage.indexedDB = {
    open(name, version) {
      storage.opened.push([name, version]);
      const request = { result: database };
      setImmediate(() => request.onsuccess());
      return request;
    },
  };
  return storage;
}
