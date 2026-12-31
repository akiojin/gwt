import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { build, run, runCore, targets } from "./ci-windows-tests.mjs";

test("exited fixture PIDs skip inspection without hiding live or uncertain processes", async (t) => {
  const { inspectLiveFixtureProcess } = await import("../crates/gwt/playwright/tests/_helpers/process-inspection.mjs");
  let code;
  let queries = 0;
  t.mock.method(process, "kill", (pid, signal) => {
    assert.equal(pid, 42);
    assert.equal(signal, 0);
    if (code) throw Object.assign(new Error("process probe"), { code });
    return true;
  });
  const inspect = () => { queries++; return "fixture identity"; };
  code = "ESRCH";
  assert.equal(inspectLiveFixtureProcess(42, inspect), "");
  assert.equal(queries, 0);
  for (code of [undefined, "EPERM"]) assert.equal(inspectLiveFixtureProcess(42, inspect), "fixture identity");
  code = "EIO";
  assert.throws(() => inspectLiveFixtureProcess(42, inspect), /process probe/);
  assert.equal(queries, 2);
});

test("a Linux PID reaped while its stat is read counts as absent, not as an unknown identity", async () => {
  // Issue #8581: the daemon owner exiting during the post-GUI wait made the
  // /proc read fail with ESRCH, which the wait reported as a missed reap.
  const { readLinuxProcessStat } = await import("../crates/gwt/playwright/tests/_helpers/process-inspection.mjs");
  const stat = "13255 (gwtd) S 1 13255 13255 0 -1 4194560 1 0 0 0 0 0 0 0 20 0 1 0 4242 0 0";
  let failure;
  const read = async (file) => {
    assert.equal(file, "/proc/13255/stat");
    if (failure) throw Object.assign(new Error("proc read"), { code: failure });
    return stat;
  };
  assert.deepEqual(await readLinuxProcessStat(13255, read), { parent: 1, birth: 4242 });
  for (failure of ["ENOENT", "ESRCH"]) assert.equal(await readLinuxProcessStat(13255, read), null);
  failure = "EACCES";
  await assert.rejects(readLinuxProcessStat(13255, read), /proc read/);
});

test("Windows fixture process queries outlast a saturated runner's CIM startup", async () => {
  // Issue #7270: Get-CimInstance took the whole old 10 s budget (10 055 ms
  // observed) and failed the cold-restart owner capture with ETIMEDOUT.
  const { queryWindowsProcess } = await import("../crates/gwt/playwright/tests/_helpers/process-inspection.mjs");
  const calls = [];
  const result = queryWindowsProcess("$PID", (command, args, options) => {
    calls.push({ command, args, options });
    return { status: 0, stdout: "42\n", stderr: "" };
  });
  assert.equal(result.stdout, "42\n");
  assert.equal(calls[0].command, "powershell.exe");
  assert.deepEqual(calls[0].args, ["-NoProfile", "-NonInteractive", "-Command", "$PID"]);
  assert.ok(calls[0].options.timeout >= 30_000, `timeout ${calls[0].options.timeout} must exceed observed CIM latency`);
  assert.equal(calls[0].options.windowsHide, true);
  const timedOut = Object.assign(new Error("spawnSync powershell.exe ETIMEDOUT"), { code: "ETIMEDOUT" });
  assert.throws(() => queryWindowsProcess("$PID", () => ({ error: timedOut })), { code: "ETIMEDOUT" });
});

test("a refused fixture operation fails with its name and refusal, not a JSON parse error", async () => {
  // Issue #7752: `JSON.parse(envelope.output)` on a refusal threw `"undefined" is not valid JSON`.
  const { operationOutput } = await import("../crates/gwt/playwright/tests/_helpers/operation-envelope.mjs");
  assert.deepEqual(operationOutput("issue.monitor.status", { ok: true, output: '{"inbox":[]}' }), { inbox: [] });
  assert.deepEqual(operationOutput("issue.monitor.status", { ok: true, output: { inbox: [] } }), { inbox: [] });
  const refusal = { ok: false, error: "status read timeout after 200ms", error_code: "API_ERROR", operation: "issue.monitor.status" };
  assert.throws(() => operationOutput("issue.monitor.status", refusal), error =>
    error.message.startsWith("Fixture issue.monitor.status failed: ")
      && error.message.includes("status read timeout after 200ms") && error.message.includes("API_ERROR"));
  assert.throws(() => operationOutput("issue.monitor.status", { ok: true }), /^Error: Fixture issue\.monitor\.status failed: /);
});

test("a refused fixture read is retried within a bound and every refusal is reported", async () => {
  const { readOperationOutput } = await import("../crates/gwt/playwright/tests/_helpers/operation-envelope.mjs");
  const refusal = { ok: false, error: "status read timeout after 200ms" };
  const replies = [refusal, { ok: true, output: '{"inbox":[1]}' }];
  const refusals = [];
  let waits = 0;
  const options = { attempts: 2, wait: async () => { waits++; }, onRefusal: refusal => refusals.push(refusal) };
  assert.deepEqual(await readOperationOutput("issue.monitor.status", async () => replies.shift(), options), { inbox: [1] });
  assert.equal(waits, 1);
  assert.equal(refusals.length, 1);
  assert.equal(refusals[0].attempt, 1);
  assert.match(refusals[0].error, /Fixture issue\.monitor\.status failed: .*status read timeout after 200ms/);
  let runs = 0;
  await assert.rejects(readOperationOutput("issue.monitor.status", async () => { runs++; return refusal; }, options),
    /Fixture issue\.monitor\.status failed: .*status read timeout after 200ms/);
  assert.equal(runs, 2, "the bound stops the retries");
  assert.equal(refusals.length, 3);
});

test("required Windows CI builds and runs the gate lifecycle regressions", () => {
  assert.ok(targets("default").some(([pkg, kind, name]) =>
    pkg === "gwt-terminal" && kind === "test" && name === "pty_start_gate_test"));
  const workflow = fs.readFileSync(new URL("../.github/workflows/test.yml", import.meta.url), "utf8")
    .replace(/\r\n/g, "\n");
  const windowsJob = workflow.split("  test-windows-rust:\n")[1]?.split(/\n  [\w-]+:/)[0];
  assert.ok(windowsJob?.includes(
    "node scripts/ci-windows-tests.mjs run-runtime gwt-terminal test pty_start_gate_test -- --test-threads=1"));
});

test("Windows CI runs the cross-process FIFO reservation contention regression", () => {
  const workflow = fs.readFileSync(new URL("../.github/workflows/test.yml", import.meta.url), "utf8")
    .replace(/\r\n/g, "\n");
  const windowsJob = workflow.split("  test-windows-rust:\n")[1]?.split(/\n  [\w-]+:/)[0];
  assert.ok(windowsJob?.includes(
    "node scripts/ci-windows-tests.mjs run-runtime gwt test cli_contracts verification_lease_cli_test::deferred_fifo_survives_status_read_contention_and_new_processes -- --exact --nocapture"));
});

function fixture(t) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "gwt-windows-tests-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  return root;
}

function artifacts(root, group) {
  return targets(group).map(([pkg, kind, name]) => {
    const executable = path.join(root, "target", "debug", "deps", `${kind}-${name}.exe`);
    fs.mkdirSync(path.dirname(executable), { recursive: true });
    fs.writeFileSync(executable, "");
    return {
      reason: "compiler-artifact", package_id: `path+file:///workspace/${pkg}#1.0.0`,
      manifest_path: path.join(root, "crates", pkg, "Cargo.toml"),
      target: { kind: [kind], name }, profile: { test: true }, executable,
    };
  });
}

test("default Windows integration targets use Cargo's consolidated registrations", () => {
  const manifest = fs.readFileSync(new URL("../crates/gwt/Cargo.toml", import.meta.url), "utf8");
  const declared = [...manifest.matchAll(/\[\[test\]\]\s+name = "([^"]+)"/g)].map((match) => match[1]);
  const selected = targets("default").filter(([pkg, kind]) => pkg === "gwt" && kind === "test");
  assert.equal(new Set(selected.map((target) => target.join("|"))).size, selected.length);
  for (const [, , name] of selected) assert.ok(declared.includes(name), `${name} must be a Cargo test target`);
});

test("library and runtime builds partition every default harness and retain all feature roots", (t) => {
  const root = fixture(t);
  const libs = targets("default-lib");
  const runtime = targets("default-runtime");
  const keys = (items) => items.map((target) => target.join("|")).sort();
  assert.deepEqual(keys([...libs, ...runtime]), keys(targets("default")));
  assert.ok(libs.every(([, kind]) => kind === "lib"));
  assert.ok(runtime.every(([, kind]) => kind !== "lib"));
  for (const group of ["default-lib", "default-runtime"]) {
    assert.equal(build(group, root, (command, args) => {
      assert.deepEqual(args.filter((_, index) => args[index - 1] === "-p"),
        ["gwt", "gwt-core", "gwt-agent", "gwt-terminal"]);
      assert.equal(args.includes("--lib"), group === "default-lib");
      assert.equal(args.includes("--bin"), group === "default-runtime");
      assert.equal(args.includes("--test"), group === "default-runtime");
      assert.equal(args.includes("--all-features"), false);
      return { status: 0, stdout: artifacts(root, group).map(JSON.stringify).join("\n") };
    }), 0);
  }
});

test("each feature set prepares its artifacts and runs the exact target with Cargo's cwd and failure status", (t) => {
  const root = fixture(t);
  for (const group of ["default", "default-lib", "default-runtime", "warm", "socket"]) {
    let builds = 0;
    const messages = artifacts(root, group);
    assert.equal(build(group, root, (command, args) => {
      builds++;
      assert.equal(command, "cargo");
      if (group === "socket" && builds === 1) {
        assert.deepEqual(args, ["build", "-p", "gwt-core", "-p", "gwt", "--example", "gwtd", "--profile", "test", "--message-format=json"]);
        return { status: 0, stdout: JSON.stringify({ ...messages.at(-1), profile: { test: false },
          target: { kind: ["example"], name: "gwtd" }, executable: path.join(root, "target", "debug", "examples", "gwtd") }) };
      }
      assert.equal(args[0], "test");
      assert.ok(args.includes("--no-run"));
      assert.ok(args.includes("--message-format=json"));
      assert.equal(args.includes("--all-features"), group === "warm");
      if (group === "socket") {
        assert.deepEqual(targets(group), [
          ["gwt-core", "lib", "gwt_core"],
          ["gwt-core", "test", "test_hygiene_test"],
          ["gwt-core", "test", "daemon_socket_path_limit"],
          ["gwt", "lib", "gwt"],
          ["gwt", "example", "socket_fixtures"],
        ]);
        assert.deepEqual(args, ["test", "-p", "gwt-core", "-p", "gwt", "--lib",
          "--test", "test_hygiene_test", "--test", "daemon_socket_path_limit",
          "--example", "socket_fixtures", "--no-run", "--message-format=json"]);
      }
      // A normal binary and a different package's same-name harness must not win.
      const decoys = [
        { ...messages[0], profile: { test: false }, executable: "wrong.exe" },
        { ...messages[0], package_id: "registry+other#unrelated@1.0.0", manifest_path: "/other/Cargo.toml", executable: "wrong.exe" },
      ];
      return { status: 0, stdout: [...decoys, ...messages].map(JSON.stringify).join("\n") };
    }), 0);
    assert.equal(builds, group === "socket" ? 2 : 1);
    const [pkg, kind, name] = targets(group)[0];
    assert.equal(run(group, [pkg, kind, name, "the_filter", "--", "--exact", "--test-threads=1"], root,
      (command, args, options) => {
        assert.equal(command, messages[0].executable);
        assert.deepEqual(args, ["the_filter", "--exact", "--test-threads=1"]);
        assert.equal(options.cwd, path.join(root, "crates", pkg));
        if (group === "socket") assert.equal(options.env.GWT_TEST_GWTD_EXE,
          path.join(root, "target", "debug", "examples", "gwtd"));
        const pathKey = Object.keys(options.env).find((key) => key.toLowerCase() === "path");
        assert.ok(options.env[pathKey].split(path.delimiter).includes(path.dirname(command)));
        return { status: 37 };
      }), 37);
  }
});

test("failed builds invalidate old manifests and missing artifacts cannot silently pass", (t) => {
  const root = fixture(t);
  const manifest = path.join(root, "target", "ci-windows-tests-default.json");
  fs.mkdirSync(path.dirname(manifest), { recursive: true });
  fs.writeFileSync(manifest, "stale");
  assert.equal(build("default", root, () => ({ status: 19, stdout: "" })), 19);
  assert.equal(fs.existsSync(manifest), false);
  assert.throws(() => build("default", root, () => ({ status: 0, stdout: "" })), /missing.*gwt/i);
  assert.throws(() => run("default", ["gwt", "lib", "gwt"], root), /ENOENT/);
});

test("core artifacts include every Cargo harness and run without rebuilding at default parallelism", (t) => {
  const root = fixture(t);
  const messages = artifacts(root, "warm").map((message) => ({
    ...message, manifest_path: path.join(root, "crates", "gwt-core", "Cargo.toml"),
    target: { kind: ["lib"], name: "gwt_core" },
  }));
  messages.push({ ...messages[0], target: { kind: ["test"], name: "index_coordinator" },
    executable: path.join(root, "target", "debug", "deps", "index_coordinator.exe") });
  messages.push({ ...messages[0], target: { kind: ["test"], name: "windows_process_resolver" },
    executable: path.join(root, "target", "debug", "deps", "windows_process_resolver.exe") });
  assert.equal(build("core", root, (command, args) => {
    assert.equal(command, "cargo");
    assert.deepEqual(args, ["test", "-p", "gwt-core", "--all-features", "--no-run", "--message-format=json"]);
    return { status: 0, stdout: messages.map(JSON.stringify).join("\n") };
  }), 0);
  const manifest = JSON.parse(fs.readFileSync(path.join(root, "target", "ci-windows-tests-core.json")));
  assert.deepEqual(Object.keys(manifest), ["gwt-core|lib|gwt_core", "gwt-core|test|index_coordinator",
    "gwt-core|test|windows_process_resolver"]);
  assert.equal(run("core", ["gwt-core", "test", "index_coordinator"], root, (command, args) => {
    assert.equal(command, messages[1].executable);
    assert.deepEqual(args, []);
    return { status: 0 };
  }), 0);
  const executed = [];
  assert.equal(runCore(root, (command, args) => {
    executed.push(command);
    assert.deepEqual(args, []);
    return { status: executed.length === 2 ? 23 : 0 };
  }), 23);
  assert.deepEqual(executed, messages.slice(0, 2).map((message) => message.executable));
});

// The socket adapter requires the exact real front door from this build.
test("socket preparation fails closed without its real gwtd artifact", (t) => {
  const root = fixture(t);
  assert.equal(build("socket", root, () => ({ status: 19, stdout: "" })), 19);
  assert.throws(() => build("socket", root, () => ({ status: 0, stdout: "" })), /missing.*gwtd/i);
  let builds = 0;
  assert.equal(build("socket", root, () => {
    if (++builds === 1) return { status: 0, stdout: JSON.stringify({ ...artifacts(root, "socket").at(-1),
      profile: { test: false }, target: { kind: ["example"], name: "gwtd" }, executable: "/current/gwtd" }) };
    return { status: 23, stdout: "" };
  }), 23);
  assert.equal(fs.existsSync(path.join(root, "target", "ci-windows-tests-socket.json")), false);
});
