// The files that go with a message to an agent (task-conversation-screen
// FR-028). They are added as soon as they are chosen, so what is wrong with one
// is known before the message goes. Once sent, only their place in the agent's
// work folder travels, at the end of the message.
//
// A file here: { id, name, preview, file, state: "adding" | "ready" | "failed", error, uploaded }
const MOST = 16;
const PREVIEWED = new Set(["image/png", "image/jpeg", "image/webp", "image/gif"]);
const reasonOf = error => error?.status === 413 ? "This file is too large." : "This file could not be added.";

// `read` and `write` hold the files of one session's composer. `write` ignores
// a session that is no longer on the screen.
export function createComposerFiles({ upload, read, write, urls = globalThis.URL }) {
  let last = 0;
  const patch = (sessionId, id, change) => write(sessionId, files => files.map(file => file.id === id ? { ...file, ...change } : file));
  async function add(sessionId, { id, file }) {
    patch(sessionId, id, { state: "adding", error: "", uploaded: null });
    try {
      const uploaded = await upload(file);
      patch(sessionId, id, { state: "ready", uploaded });
    } catch (error) {
      patch(sessionId, id, { state: "failed", error: reasonOf(error) });
    }
  }
  const forget = files => { for (const { preview } of files) if (preview) urls.revokeObjectURL(preview); };
  return {
    // Answers why nothing was added, or "".
    choose(sessionId, chosen) {
      if (read(sessionId).length + chosen.length > MOST) return `Add up to ${MOST} files to one message.`;
      const added = chosen.map(file => ({ id: ++last, name: file.name || "file", file, state: "adding", error: "", uploaded: null,
        preview: PREVIEWED.has(file.type) ? urls.createObjectURL(file) : null }));
      write(sessionId, files => [...files, ...added]);
      for (const file of added) void add(sessionId, file);
      return "";
    },
    retry(sessionId, id) {
      const file = read(sessionId).find(item => item.id === id);
      if (file?.state === "failed") void add(sessionId, file);
    },
    remove(sessionId, id) {
      forget(read(sessionId).filter(file => file.id === id));
      write(sessionId, files => files.filter(file => file.id !== id));
    },
    clear(sessionId) { forget(read(sessionId)); write(sessionId, () => []); },
  };
}

const NAMED = /(?:^|\n\n)(?:File: ("(?:[^"\\]|\\.)*")|Files: (\[[^\n]*\]))\s*$/;

// A message as it was written, and the names of the files that went with it.
export function withoutFiles(text) {
  const match = NAMED.exec(text ?? "");
  if (!match) return null;
  try {
    const paths = match[1] ? [JSON.parse(match[1])] : JSON.parse(match[2]);
    // Words that only look like this stay as they are.
    if (!paths.length || !paths.every(path => typeof path === "string" && /[\\/]?\.gwt[\\/]drop-files[\\/]/.test(path))) return null;
    return { text: text.slice(0, match.index), files: paths.map(path => path.split(/[\\/]/).at(-1).replace(/^[0-9a-f]{32}-/, "")) };
  } catch {
    return null;
  }
}
