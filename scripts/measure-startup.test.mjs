// Runs the script against stand-ins for gwt, gwtd and the browser.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const GWT = `#!/usr/bin/env node
const server = require("node:http").createServer((_, reply) => reply.end());
server.listen(0, "127.0.0.1", () => require("node:fs").writeFileSync(
  process.env.GWT_BROWSER_URL_FILE, "http://127.0.0.1:" + server.address().port));
`;
const GWTD = `#!/usr/bin/env node
const { operation } = JSON.parse(require("node:fs").readFileSync(0, "utf8"));
const output = operation === "perf.startup"
  ? { startup: { process_started_at: new Date(Date.now() + 60_000).toISOString(), first_frame_within_budget: true,
      restored_window_count: 0, developer_mode: process.env.STAND_IN_DEVELOPER_MODE === "on",
      phases: ["first_frame", "shell_interactive", "restore_drain"].map(phase => ({ phase })) } }
  : { health: { status: "healthy", issues: [] }, status: "healthy", issues: [] };
console.log(JSON.stringify({ ok: true, output }));
`;
const PLAYWRIGHT = `const page = { addInitScript() {}, on() {}, goto() {}, screenshot() {} };
exports.chromium = { launch: async () => ({ newPage: async () => page, close() {} }) };
`;

function measure(developerMode) {
  const root = mkdtempSync(path.join(tmpdir(), "measure-startup-"));
  try {
    for (const folder of ["scripts", "target/debug", "modules/playwright", "home", "crates/gwt/playwright"]) mkdirSync(path.join(root, folder), { recursive: true });
    const script = path.join(root, "scripts/measure-startup.mjs");
    copyFileSync(fileURLToPath(new URL("./measure-startup.mjs", import.meta.url)), script);
    copyFileSync(fileURLToPath(new URL("../crates/gwt/playwright/browser-guard.cjs", import.meta.url)), path.join(root, "crates/gwt/playwright/browser-guard.cjs"));
    for (const [name, source] of [["gwt", GWT], ["gwtd", GWTD]]) {
      writeFileSync(path.join(root, "target/debug", name), source);
      chmodSync(path.join(root, "target/debug", name), 0o755);
    }
    writeFileSync(path.join(root, "modules/playwright/index.js"), PLAYWRIGHT);
    const out = path.join(root, "report.json");
    const run = spawnSync(process.execPath, [script, "--home", path.join(root, "home"), "--out", out], {
      encoding: "utf8", timeout: 60_000,
      env: { ...process.env, GWT_PLAYWRIGHT_NODE_MODULES: path.join(root, "modules"), STAND_IN_DEVELOPER_MODE: developerMode },
    });
    return { status: run.status, report: JSON.parse(readFileSync(out, "utf8")) };
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

test("a start that kept its budget passes", { skip: process.platform === "win32" }, () => {
  const { status, report } = measure("off");
  assert.deepEqual(report.errors, []);
  assert.equal(report.passed, true);
  assert.equal(status, 0);
});

test("a start measured under Developer Mode is refused", { skip: process.platform === "win32" }, () => {
  const { status, report } = measure("on");
  assert.match(report.errors.join("\n"), /Developer Mode was recording/);
  assert.equal(report.passed, false);
  assert.equal(status, 1);
});
