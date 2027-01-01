// Small copies of the pictures that this phone sent to a PM, so that they are
// still seen after the page was opened anew (pm-conversation-home FR-063). They
// stay on this phone. The page may show no picture that is not its own, so each
// is drawn on a canvas.

const NAME = "gwt-pictures";
const STORE = "small";
/// The longer side, twice what is shown, and how many each project keeps.
const SIDE = 480;
const MOST = 60;
const KINDS = /^image\/(png|jpeg|webp|gif|heic|heif)$/;
/// How the path of a file on the computer names what was uploaded.
export const pictureId = uploadId => String(uploadId).replaceAll("-", "").toLowerCase();

/// One change after the other: each reads what the one before wrote.
let turn = Promise.resolve();
function run(mode, act) {
  turn = turn.catch(() => {}).then(async () => {
    const database = await new Promise((resolve, reject) => {
      const request = indexedDB.open(NAME, 1);
      request.onupgradeneeded = () => request.result.createObjectStore(STORE);
      request.onsuccess = () => resolve(request.result);
      request.onerror = () => reject(request.error);
    });
    try {
      return await new Promise((resolve, reject) => {
        const transaction = database.transaction(STORE, mode);
        const request = act(transaction.objectStore(STORE));
        transaction.oncomplete = () => resolve(request.result);
        transaction.onabort = transaction.onerror = () => reject(transaction.error);
      });
    } finally {
      database.close();
    }
  });
  return turn;
}
export const forgetPictures = place => run("readwrite", store => store.delete(place)).catch(() => {});

function canvasOf(picture, most) {
  const scale = Math.min(1, most / Math.max(picture.width, picture.height));
  const canvas = document.createElement("canvas");
  canvas.width = Math.max(1, Math.round(picture.width * scale));
  canvas.height = Math.max(1, Math.round(picture.height * scale));
  canvas.getContext("2d").drawImage(picture, 0, 0, canvas.width, canvas.height);
  return canvas;
}

/// `place` names the computer and its project, and `changed` hears that a
/// picture can be shown.
export class Pictures {
  constructor(place, changed = () => {}) {
    Object.assign(this, { place, changed });
    this.canvases = new Map();
    this.kept = null;
  }

  /// A file went to the computer, which calls it `uploadId`.
  async take(uploadId, file) {
    if (!KINDS.test(file.type)) return;
    try {
      const canvas = canvasOf(await createImageBitmap(file), SIDE);
      const id = pictureId(uploadId);
      this.canvases.set(id, canvas);
      this.changed();
      const blob = await new Promise(resolve => canvas.toBlob(resolve, "image/jpeg", 0.75));
      const all = [...(await this.load()).filter(one => one.id !== id), { id, blob }].slice(-MOST);
      this.kept = Promise.resolve(all);
      await run("readwrite", store => store.put(all, this.place));
    } catch {
      // Its name stands there, as for any other file.
    }
  }

  load() {
    this.kept ??= run("readonly", store => store.get(this.place)).then(all => all ?? [], () => []);
    return this.kept;
  }

  /// The picture to put into the page, or nothing until it is there.
  show(id) {
    if (!id) return null;
    if (!this.canvases.has(id)) {
      this.canvases.set(id, null);
      this.load().then(async all => {
        const one = all.find(one => one.id === id);
        if (!one || this.canvases.get(id)) return;
        this.canvases.set(id, canvasOf(await createImageBitmap(one.blob), SIDE));
        this.changed();
      }).catch(() => {});
    }
    return this.canvases.get(id);
  }
}
