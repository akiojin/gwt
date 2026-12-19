import { spawnSync } from "node:child_process";
import { readFile } from "node:fs/promises";

// An absent PID needs no expensive platform query. A live or inaccessible PID
// still needs the caller's original identity checks before any cleanup signal.
export function inspectLiveFixtureProcess(pid, inspect) {
  try {
    process.kill(pid, 0);
  } catch (error) {
    if (error.code === "ESRCH") return "";
    if (error.code !== "EPERM") throw error;
  }
  return inspect();
}

// A PID reaped between opening and reading /proc/<pid>/stat fails with ESRCH
// rather than ENOENT (Issue #8581); both mean the process is gone.
export async function readLinuxProcessStat(pid, read = file => readFile(file, "utf8")) {
  let raw;
  try { raw = await read(`/proc/${pid}/stat`); }
  catch (error) { if (error.code === "ENOENT" || error.code === "ESRCH") return null; throw error; }
  const end = raw.lastIndexOf(")");
  if (end < 0) throw new Error(`Cannot parse PID ${pid} stat`);
  const fields = raw.slice(end + 1).trim().split(/\s+/);
  const parent = Number(fields[1]), birth = Number(fields[19]);
  if (!Number.isSafeInteger(parent) || !Number.isSafeInteger(birth) || birth <= 0) throw new Error(`Unknown PID ${pid} identity`);
  return { parent, birth };
}

// PowerShell + WMI startup on a saturated Windows runner has taken the whole
// former 10 s budget (Issue #7270), so a slow query must not read as a failure.
export const WINDOWS_PROCESS_QUERY_TIMEOUT_MS = 30_000;

export function queryWindowsProcess(script, run = spawnSync) {
  const result = run("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", script],
    { encoding: "utf8", timeout: WINDOWS_PROCESS_QUERY_TIMEOUT_MS, windowsHide: true });
  if (result.error) throw result.error;
  return result;
}
