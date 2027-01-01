const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const test = require("node:test");

const bash = process.platform === "win32"
  ? path.join(process.env.ProgramFiles, "Git/bin/bash.exe") : "bash";
const shellPath = value => process.platform === "win32"
  ? value.replaceAll("\\", "/").replace(/^([A-Za-z]):/, (_, drive) => `/${drive.toLowerCase()}`) : value;
const nativePath = value => process.platform === "win32"
  ? value.replace(/^\/([A-Za-z])\//, (_, drive) => `${drive}:/`) : value;

// A stub mktemp exits 77 at the runner's first preparation step, so a 77
// status proves the version check let the run through.
for (const [version, supported] of [["v22.23.4", true], ["v26.13.0", true], ["v24.11.0", false]]) {
  test(`runner ${supported ? "accepts" : "rejects"} Node ${version} before preparing Playwright`, () => {
    const bin = fs.mkdtempSync(path.join(os.tmpdir(), "gwt-node-version-"));
    try {
      fs.writeFileSync(path.join(bin, "node"), `#!/usr/bin/env bash\nprintf "${version}\\n"\n`, { mode: 0o755 });
      fs.writeFileSync(path.join(bin, "mktemp"), "#!/usr/bin/env bash\nexit 77\n", { mode: 0o755 });
      const result = spawnSync(bash, [shellPath(path.join(__dirname, "run-visual-tests.sh")), "--list"], {
        encoding: "utf8",
        env: { ...process.env, PATH: [bin, process.env.PATH].join(path.delimiter) },
      });
      if (supported) {
        assert.equal(result.status, 77, result.stderr);
        return;
      }
      assert.equal(result.status, 1, result.stderr);
      assert.match(result.stderr, /requires Node\.js 22\.x or 26\.x/);
      assert.ok(result.stderr.includes(version), result.stderr);
      assert.match(result.stderr, /PATH/);
    } finally {
      fs.rmSync(bin, { recursive: true, force: true });
    }
  });
}

test("project isolation runner preserves the caller repository under inherited Git state", () => {
  const fixture = fs.mkdtempSync(path.join(os.tmpdir(), "gwt-isolation-git-env-"));
  const cleanEnv = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("GIT_")));
  try {
    const caller = path.join(fixture, "caller");
    const initialized = spawnSync("git", ["init", "--quiet", caller], { env: cleanEnv, encoding: "utf8" });
    assert.equal(initialized.status, 0, initialized.stderr);
    const head = fs.readFileSync(path.join(caller, ".git/HEAD"), "utf8");
    const source = fs.readFileSync(path.join(__dirname, "verify-issue-3287.sh"), "utf8");
    const prologueEnd = source.indexOf("\nREPO_ROOT=");
    assert.ok(prologueEnd > 0);
    const result = spawnSync(bash, ["-c", source.slice(0, prologueEnd) + `
git init --quiet --initial-branch=develop --separate-git-dir "$GWT_GIT_ENV_ROOT/target.git" "$GWT_GIT_ENV_ROOT/target"
`], {
      encoding: "utf8",
      env: { ...cleanEnv, GWT_GIT_ENV_ROOT: shellPath(fixture),
        GIT_DIR: shellPath(path.join(caller, ".git")), GIT_COMMON_DIR: shellPath(path.join(caller, ".git")),
        GIT_WORK_TREE: shellPath(caller) },
    });
    assert.equal(result.status, 0, result.stderr);
    assert.ok(fs.existsSync(path.join(fixture, "target/.git")), "the fixture gets its own Git marker");
    assert.ok(fs.statSync(path.join(caller, ".git")).isDirectory(), "caller Git metadata stays in place");
    assert.equal(fs.readFileSync(path.join(caller, ".git/HEAD"), "utf8"), head);
  } finally {
    fs.rmSync(fixture, { recursive: true, force: true });
  }
});

for (const exitCode of [0, 1]) {
  test(`runner keeps PNG/trace and cleans temporary files after exit ${exitCode}`, () => {
    const fixture = fs.mkdtempSync(path.join(os.tmpdir(), "gwt visual runner-"));
    try {
      for (const directory of ["scripts", "crates/gwt/playwright/test-results", "crates/gwt/web", "deps/node_modules/.bin", "deps/node_modules/@playwright/test", "inherited-node-path/gwt-inherited-fixture", "scratch"]) {
        fs.mkdirSync(path.join(fixture, directory), { recursive: true });
      }
      fs.copyFileSync(path.join(__dirname, "run-visual-tests.sh"), path.join(fixture, "scripts/run-visual-tests.sh"));
      fs.writeFileSync(path.join(fixture, "scripts/playwright-version.txt"), "1.65.1\n");
      fs.writeFileSync(path.join(fixture, "crates/gwt/playwright/playwright.config.ts"), "");
      fs.writeFileSync(path.join(fixture, "crates/gwt/web/index.html"), "fixture");
      fs.writeFileSync(path.join(fixture, "deps/node_modules/@playwright/test/index.js"), 'module.exports = { origin: "pinned" };');
      fs.writeFileSync(path.join(fixture, "inherited-node-path/gwt-inherited-fixture/index.js"), 'module.exports = { origin: "inherited" };');
      fs.writeFileSync(path.join(fixture, "deps/node_modules/.bin/playwright"), `#!/usr/bin/env bash
set -euo pipefail
node -e '
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const root = fs.realpathSync(process.env.GWT_RUNNER_TEST_NATIVE_ROOT);
assert.equal(require("@playwright/test").origin, "pinned");
assert.equal(require("gwt-inherited-fixture").origin, "inherited");
assert.equal(fs.realpathSync(process.env.GWT_PLAYWRIGHT_NODE_MODULES), fs.realpathSync(path.join(root, "deps/node_modules")));
for (const key of ["GWT_PLAYWRIGHT_CHECKOUT_ROOT", "GWT_PLAYWRIGHT_PROJECT_ROOT"]) {
  assert.equal(fs.realpathSync(process.env[key]), root);
}
'
output="$PWD/crates/gwt/playwright/test-results"
printf '%s\\n' "$@" > "$GWT_RUNNER_TEST_LOG.args"
while [[ $# -gt 0 ]]; do
  case "$1" in
    --output) output="$2"; shift ;;
  esac
  shift
done
test -f crates/gwt/web/index.html
# Playwright replaces its output directory, including any pre-existing symlink.
case "$output" in
  "$GWT_RUNNER_TEST_ROOT"/*) rm -rf "$output" ;;
  *) exit 64 ;;
esac
mkdir -p "$output"
printf 'PNG attachment' > "$output/screenshot.png"
printf 'trace attachment' > "$output/trace.zip"
printf '%s\\n' "$PWD" "$output" > "$GWT_RUNNER_TEST_LOG"
exit "$GWT_RUNNER_TEST_EXIT"
`, { mode: 0o755 });
      const log = path.join(fixture, "run.log");
      const result = spawnSync(bash, [shellPath(path.join(fixture, "scripts/run-visual-tests.sh")), "--trace=on", "--reporter=list,/evidence/reporter.cjs", "--grep", "two words"], {
        encoding: "utf8",
        env: {
          ...process.env,
          TMPDIR: shellPath(path.join(fixture, "scratch")),
          GWT_PLAYWRIGHT_DEPS_DIR: shellPath(path.join(fixture, "deps")),
          GWT_PLAYWRIGHT_CHECKOUT_ROOT: shellPath(fixture),
          GWT_PLAYWRIGHT_PROJECT_ROOT: shellPath(fixture),
          GWT_RUNNER_TEST_LOG: shellPath(log),
          GWT_RUNNER_TEST_ROOT: shellPath(fixture),
          GWT_RUNNER_TEST_NATIVE_ROOT: fixture,
          GWT_RUNNER_TEST_EXIT: String(exitCode),
          NODE_PATH: path.join(fixture, "inherited-node-path"),
        },
      });
      assert.equal(result.status, exitCode, result.stderr);
      const [runner, output] = fs.readFileSync(log, "utf8").trim().split("\n");
      const args = fs.readFileSync(log + ".args", "utf8").trim().split("\n");
      assert.equal(fs.existsSync(nativePath(runner)), false, "temporary runner and web symlink must be removed");
      assert.equal(fs.readFileSync(path.join(nativePath(output), "screenshot.png"), "utf8"), "PNG attachment");
      assert.equal(fs.readFileSync(path.join(nativePath(output), "trace.zip"), "utf8"), "trace attachment");
      assert.match(path.relative(path.join(fixture, "crates/gwt/playwright/test-results"), nativePath(output)), /^run\.[\w]+$/);
      assert.deepEqual(args.slice(-4), ["--trace=on", "--reporter=list,/evidence/reporter.cjs", "--grep", "two words"],
        "verification arguments remain forwarded, unchanged and in order");
    } finally {
      fs.rmSync(fixture, { recursive: true, force: true });
    }
  });
}
