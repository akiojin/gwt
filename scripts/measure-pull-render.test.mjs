// Runs the preparation of the measurement against a stand-in for gwtd.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmodSync, copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

// The first state it reports is unusable, so the measurement ends there.
const GWTD = `#!/usr/bin/env node
const fs = require("node:fs");
const { operation, params } = JSON.parse(fs.readFileSync(0, "utf8"));
fs.appendFileSync(process.env.STAND_IN_LOG, JSON.stringify({ operation, params, codexHome: process.env.CODEX_HOME }) + "\\n");
console.log(JSON.stringify({ ok: true, output: JSON.stringify({ health: { status: "inactive", issues: [] } }) }));
`;

test("the measurement writes no settings outside its own folder", { skip: process.platform === "win32" }, () => {
  const root = mkdtempSync(path.join(tmpdir(), "measure-pull-render-"));
  try {
    for (const folder of ["scripts", "target/debug", "temp", "person/.codex"]) mkdirSync(path.join(root, folder), { recursive: true });
    const script = path.join(root, "scripts/measure-pull-render.mjs");
    copyFileSync(fileURLToPath(new URL("./measure-pull-render.mjs", import.meta.url)), script);
    const helpers = "crates/gwt/playwright/tests/_helpers";
    mkdirSync(path.join(root, helpers), { recursive: true });
    copyFileSync(fileURLToPath(new URL(`../${helpers}/pm-state.cjs`, import.meta.url)), path.join(root, helpers, "pm-state.cjs"));
    for (const name of ["gwt", "gwtd"]) {
      writeFileSync(path.join(root, "target/debug", name), GWTD);
      chmodSync(path.join(root, "target/debug", name), 0o755);
    }
    const log = path.join(root, "log"), person = path.join(root, "person");
    const run = spawnSync(process.execPath, [script, "--mode", "smoke", "--out", path.join(root, "out.json")], {
      encoding: "utf8", timeout: 60_000,
      env: { ...process.env, HOME: person, CODEX_HOME: path.join(person, ".codex"), TMPDIR: path.join(root, "temp"), GH_TOKEN: "none", STAND_IN_LOG: log },
    });
    assert.match(run.stderr, /Managed hook convergence failed/);
    const calls = readFileSync(log, "utf8").trim().split("\n").map(line => JSON.parse(line));
    assert.ok(calls.some(({ params }) => params.codex_config), "the step under test ran");
    for (const { operation, params, codexHome } of calls) {
      for (const used of [codexHome, params.codex_config].filter(Boolean)) assert.ok(!used.startsWith(person), `${operation} uses ${used}`);
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});
