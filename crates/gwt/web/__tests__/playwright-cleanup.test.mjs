import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { once } from "node:events";
import { fileURLToPath } from "node:url";
import { setTimeout as delay } from "node:timers/promises";
import test from "node:test";

const guard = fileURLToPath(new URL("../../playwright/browser-guard.cjs", import.meta.url));

// A stand-in that deliberately survives loss of its parent, unlike a healthy
// Chrome that exits when its DevTools pipe closes. No browser install needed.
async function worker(t) {
  const proc = spawn(process.execPath, ["-e", `
    const marker = require(process.argv[1]).watchChromium();
    const browser = require("node:child_process").spawn(process.execPath,
      ["-e", "process.send(1); process.disconnect(); setTimeout(() => {}, 45000)", "--", marker],
      { detached: true, windowsHide: true, stdio: ["ignore", "ignore", "inherit", "ipc"] });
    browser.once("message", () => process.send(browser.pid));
  `, guard], { stdio: ["ignore", "ignore", "inherit", "ipc"] });
  t.after(() => proc.kill());
  const [pid] = await Promise.race([
    once(proc, "message"),
    once(proc, "exit").then(() => { throw new Error("worker exited before launch"); }),
  ]);
  t.after(() => { if (alive(pid)) process.kill(pid, "SIGKILL"); });
  return { proc, pid };
}

function alive(pid) {
  try {
    process.kill(pid, 0);
    // A container init may defer reaping an already exited orphan.
    return process.platform !== "linux" || !/^State:\s+Z/m.test(readFileSync(`/proc/${pid}/status`, "utf8"));
  }
  catch (error) { if (["ESRCH", "ENOENT"].includes(error.code)) return false; throw error; }
}

test("abrupt worker exit reaps only its own browser", async t => {
  const peer = await worker(t);
  const victim = await worker(t);
  assert.equal(alive(victim.pid), true);
  victim.proc.kill("SIGKILL");
  for (let i = 0; i < 150 && alive(victim.pid); ++i) await delay(100);
  assert.equal(alive(victim.pid), false);
  assert.equal(alive(peer.pid), true);
});
