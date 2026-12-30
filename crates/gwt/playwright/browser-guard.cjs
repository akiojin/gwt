// Worker teardown and signal handlers cannot run after SIGKILL. Keep one
// independent sentinel for each local Chromium child, including launchServer.
// The unique argument is inherited by neither other workers nor external CDP.
const { spawn, execFileSync } = require("node:child_process");
const { randomUUID } = require("node:crypto");
const { channel } = require("node:diagnostics_channel");

function watchChromium() {
  const token = randomUUID();
  const marker = "--gwt-playwright-owner=" + token;
  channel("child_process").subscribe(({ process: child }) => {
    child.once("spawn", () => {
      if (!child.spawnargs.includes(marker)) return;
      const guard = spawn(process.execPath, [__filename, String(child.pid), token], {
        detached: true, windowsHide: true, stdio: ["pipe", "ignore", "inherit"],
      });
      guard.unref();
      guard.stdin.unref();
      guard.on("error", error => console.error("Chromium sentinel failed", error));
      guard.stdin.on("error", error => {
        if (error.code !== "EPIPE") console.error(error);
      });
      child.once("exit", () => guard.stdin.end("exited"));
    });
  });
  return marker;
}

function reap(pid, token) {
  if (!Number.isSafeInteger(pid) || pid <= 1 || !/^[a-f0-9-]{36}$/.test(token)) return;
  const marker = "--gwt-playwright-owner=" + token;
  try {
    process.kill(pid, 0);
    // Recheck identity after worker loss. A numeric PID alone can be reused.
    if (process.platform === "win32") {
      execFileSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command",
        `$p = Get-CimInstance Win32_Process -Filter 'ProcessId=${pid}'; ` +
        `if ($p.CommandLine -like '*${marker}*') { taskkill.exe /PID ${pid} /T /F }`],
      { windowsHide: true, timeout: 30000 });
    } else {
      const args = execFileSync("ps", ["-ww", "-p", String(pid), "-o", "args="], { encoding: "utf8" });
      // Playwright puts each Unix browser in its own process group.
      if (args.split(/\s+/).includes(marker)) process.kill(-pid, "SIGKILL");
    }
  } catch (error) {
    // The browser can exit between the liveness and identity checks.
    try { process.kill(pid, 0); } catch { return; }
    console.error("Chromium cleanup failed", error);
  }
}

if (require.main === module) {
  let exited = false;
  // A force-killed writer can reset the pipe instead of sending EOF.
  process.stdin.on("error", () => { /* close below still verifies ownership */ });
  process.stdin.on("data", () => { exited = true; });
  process.stdin.on("close", () => {
    if (!exited) reap(Number(process.argv[2]), process.argv[3]);
  });
}

module.exports = { watchChromium };
