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

// Issue #9937: every Playwright browser of this repository starts headless. A
// virtual display or a window moved off the screen is still a window. What asks
// for one is refused before anything starts, and is named.
const WINDOW_ARGUMENT = /^--(?:headed|debug|ui|ui-host|ui-port)(?:=|$)/;
const WINDOW_VARIABLES = ["PWDEBUG", "GWT_HEADED_E2E", "P01_HEADED"];

/** The switches of a command line and an environment that ask for a window. */
function windowRequests(argv, env) {
  const asks = name => !["", "0", "false"].includes(String(env[name] ?? "").trim().toLowerCase());
  return [...new Set(argv.filter(argument => WINDOW_ARGUMENT.test(argument)).map(argument => argument.split("=")[0])),
    ...WINDOW_VARIABLES.filter(asks)];
}

function refuseWindow(argv, env) {
  const asked = windowRequests(argv, env);
  if (!asked.length) return;
  throw new Error(`Playwright runs headless only (Issue #9937). Remove ${asked.join(", ")}: ` +
    "no test, check or measurement of this repository opens a browser window.");
}

/**
 * Makes every start of this browser type headless, and refuses a caller or a
 * project that asks for a window. The environment is read again at each start:
 * PWDEBUG opens a window after the options were read.
 */
function headlessOnly(browserType, { argv = process.argv, env = process.env } = {}) {
  for (const [method, at] of [["launch", 0], ["launchServer", 0], ["launchPersistentContext", 1]]) {
    const start = browserType[method];
    if (typeof start !== "function" || start.headlessOnly) continue;
    browserType[method] = async function (...args) {
      refuseWindow(argv, env);
      const without = args[at]?.ignoreDefaultArgs ?? this._playwright?._defaultLaunchOptions?.ignoreDefaultArgs;
      if (args[at]?.headless === false || this._playwright?._defaultLaunchOptions?.headless === false) {
        throw new Error(`Playwright runs headless only (Issue #9937). ${method} was asked for headless: false.`);
      }
      // Playwright's own --headless argument is what keeps the window away.
      if (without === true || (Array.isArray(without) && without.some(argument => argument.startsWith("--headless")))) {
        throw new Error(`Playwright runs headless only (Issue #9937). ${method} was asked to leave out --headless.`);
      }
      // Said here, it outranks what the project or the command line asked for.
      args[at] = { ...args[at], headless: true };
      return start.apply(this, args);
    };
    browserType[method].headlessOnly = true;
  }
  return browserType;
}

/**
 * What the running browser says it is: true headless, false a window, and
 * undefined when it cannot be asked. A context cannot override this user agent.
 */
async function measuredHeadless(browser) {
  let session;
  try {
    session = await browser.newBrowserCDPSession();
    return /\bHeadlessChrome\//.test((await session.send("Browser.getVersion")).userAgent);
  } catch {
    return undefined;
  } finally {
    try { await session?.detach(); } catch { /* The browser closed first. */ }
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

module.exports = { watchChromium, windowRequests, refuseWindow, headlessOnly, measuredHeadless };
