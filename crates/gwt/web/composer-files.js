import { say } from "./say.js";

// The files that go with a message to an agent (task-conversation-screen
// FR-030). They are added as soon as they are chosen, so what is wrong with one
// is known before the message goes. Once sent, only their place in the agent's
// work folder travels, at the end of the message.
//
// A file here: { id, name, preview, state: "adding" | "ready" | "failed", error, uploaded }
// The file itself is no data of a state, so it stays in here under its id.
const MOST = 16;
const PREVIEWED = new Set(["image/png", "image/jpeg", "image/webp", "image/gif"]);
// An `upload` that knows what the person can do about it says so in `reason`.
const reasonOf = error => error?.reason ? error.reason : error?.status === 413 ? say`This file is too large.` : say`This file could not be added.`;

// `read` and `write` hold the files of one session's composer. `write` ignores
// a session that is no longer on the screen. `upload` gets a signal, which
// says that nobody wants the file any more.
export function createComposerFiles({ upload, read, write, urls = globalThis.URL }) {
  let last = 0;
  const originals = new Map();
  const patch = (sessionId, id, change) => write(sessionId, files => files.map(file => file.id === id ? { ...file, ...change } : file));
  async function add(sessionId, id) {
    patch(sessionId, id, { state: "adding", error: "", uploaded: null });
    const original = originals.get(id);
    original.stop = new AbortController();
    try {
      const uploaded = await upload(original.file, original.stop.signal);
      patch(sessionId, id, { state: "ready", uploaded });
    } catch (error) {
      patch(sessionId, id, { state: "failed", error: reasonOf(error) });
    }
  }
  return {
    // Answers why nothing was added, or "".
    choose(sessionId, chosen) {
      if (read(sessionId).length + chosen.length > MOST) return say`Add up to ${MOST} files to one message.`;
      const added = chosen.map(file => {
        const id = ++last, preview = PREVIEWED.has(file.type) ? urls.createObjectURL(file) : null;
        originals.set(id, { file, preview });
        return { id, name: file.name || "file", state: "adding", error: "", uploaded: null, preview };
      });
      write(sessionId, files => [...files, ...added]);
      for (const { id } of added) void add(sessionId, id);
      return "";
    },
    retry(sessionId, id) {
      if (read(sessionId).find(item => item.id === id)?.state === "failed") void add(sessionId, id);
    },
    // Adds these once more: what was taken for a message that did not go.
    again(sessionId, ids) {
      for (const { id } of read(sessionId)) if (ids.includes(id)) void add(sessionId, id);
    },
    drop(sessionId, id) { write(sessionId, files => files.filter(file => file.id !== id)); },
    // Lets go of every file that no composer holds any more: sent or taken out.
    sweep(held) {
      const ids = new Set(held.map(file => file.id));
      for (const [id, { preview, stop }] of originals) if (!ids.has(id)) {
        stop?.abort();
        if (preview) urls.revokeObjectURL(preview);
        originals.delete(id);
      }
    },
  };
}

const NAMED = /(?:^|\n\n)(?:File: ("(?:[^"\\]|\\.)*")|Files: (\[[^\n]*\]))\s*$/;

// A message as it was written, and the names of the files that went with it,
// as the person knows them (`files`) and in the work folder (`places`).
export function withoutFiles(text) {
  const match = NAMED.exec(text ?? "");
  if (!match) return null;
  try {
    const paths = match[1] ? [JSON.parse(match[1])] : JSON.parse(match[2]);
    // Words that only look like this stay as they are.
    if (!paths.length || !paths.every(path => typeof path === "string" && /[\\/]?\.gwt[\\/]drop-files[\\/]/.test(path))) return null;
    const names = paths.map(path => path.split(/[\\/]/).at(-1));
    return { text: text.slice(0, match.index), files: names.map(name => name.replace(/^[0-9a-f]{32}-/, "")), places: names };
  } catch {
    return null;
  }
}
