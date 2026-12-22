import { lstat, stat, symlink, unlink } from "node:fs/promises";
import { join } from "node:path";

const absent = error => { if (error.code !== "ENOENT") throw error; return null; };
const runtimeOf = home => join(home, ".gwt/runtime");

// An isolated check HOME borrows the user's installed runtime instead of
// rebuilding it. Pair this with unlinkSharedRuntime when the check ends.
export async function linkSharedRuntime(userHome, checkHome) {
  const shared = await stat(runtimeOf(userHome)).catch(absent);
  if (shared?.isDirectory()) {
    await symlink(runtimeOf(userHome), runtimeOf(checkHome), process.platform === "win32" ? "junction" : "dir");
  }
}

// A link left under target/ leads directory walkers into the shared runtime
// (Issue #8687). Remove only the link: never its target or a real directory.
export async function unlinkSharedRuntime(checkHome) {
  const entry = await lstat(runtimeOf(checkHome)).catch(absent);
  if (entry?.isSymbolicLink()) await unlink(runtimeOf(checkHome));
}
