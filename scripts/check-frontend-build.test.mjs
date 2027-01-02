// SPEC #6943 AC-2: scripts/check-frontend-build.sh detects a stale committed
// React bundle and accepts a fresh one. Requires crates/gwt/web-react/node_modules
// (run `npm ci --prefix crates/gwt/web-react --ignore-scripts` first).
// Also: branches that change different sources merge in the bundle without a
// conflict, and the merged bundle is the one a fresh build produces.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const repo = fileURLToPath(new URL("..", import.meta.url));
const script = join(repo, "scripts/check-frontend-build.sh");

function fixture() {
  const root = mkdtempSync(join(tmpdir(), "gwt-frontend-build-"));
  const pkg = join(root, "crates/gwt/web-react");
  mkdirSync(pkg, { recursive: true });
  for (const entry of ["package.json", "package-lock.json", "build.mjs", "src"]) {
    cpSync(join(repo, "crates/gwt/web-react", entry), join(pkg, entry), { recursive: true });
  }
  symlinkSync(join(repo, "crates/gwt/web-react/node_modules"), join(pkg, "node_modules"), "dir");
  mkdirSync(join(root, "crates/gwt/web/react"), { recursive: true });
  for (const entry of ["agent-avatar.js", "focus-trap.js", "login-text.js", "project-page-metadata.js", "recent.js", "say.js", "setup-python.js", "time-format.js", "ui-state-store.js", "react/islands.js"]) {
    cpSync(join(repo, "crates/gwt/web", entry), join(root, "crates/gwt/web", entry));
  }
  return root;
}

function buildBundle(root) {
  const outfile = join(root, "bundle.js");
  const result = spawnSync(process.execPath, [join(root, "crates/gwt/web-react/build.mjs"), outfile], { encoding: "utf8" });
  assert.equal(result.status, 0, result.stderr);
  return readFileSync(outfile, "utf8");
}

function check(root) {
  return spawnSync("bash", [script], {
    encoding: "utf8",
    env: { ...process.env, GWT_FRONTEND_BUILD_ROOT: root, GWT_FRONTEND_SKIP_NPM_CI: "1" },
  });
}

test("committed bundle that matches the sources passes", () => {
  const root = fixture();
  try {
    const result = check(root);
    assert.equal(result.status, 0, result.stderr);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("source change without a regenerated bundle fails with a recovery hint", () => {
  const root = fixture();
  try {
    const surface = join(root, "crates/gwt/web-react/src/surfaces/WorkspaceStateNotice.jsx");
    writeFileSync(surface, readFileSync(surface, "utf8").replace("say`Try again`", "say`Try again now`"));
    const result = check(root);
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /islands\.js is stale/);
    assert.match(result.stderr, /Recovery: .*build\.mjs/);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("changes to different sources merge in the bundle and match a fresh build", () => {
  const root = fixture();
  try {
    const source = path => join(root, "crates/gwt/web-react/src", path);
    const edit = (path, from, to) => {
      const text = readFileSync(source(path), "utf8");
      assert.ok(text.includes(from), `${path} no longer contains ${from}`);
      writeFileSync(source(path), text.replace(from, to));
    };
    const original = readFileSync(source("islands/index.js"), "utf8");
    const notice = readFileSync(source("surfaces/WorkspaceStateNotice.jsx"), "utf8");
    const base = buildBundle(root);

    // One branch adds a surface whose names (COPY, react, jsx) others also use.
    const addSurface = () => {
      writeFileSync(source("surfaces/AddedByOneBranch.jsx"), `import { useState } from "react";
const COPY = "Added";
export function AddedByOneBranch() {
  const [open] = useState(false);
  return <p hidden={open}>{COPY}</p>;
}
`);
      writeFileSync(source("islands/index.js"), `import { AddedByOneBranch } from "../surfaces/AddedByOneBranch.jsx";\n${readFileSync(source("islands/index.js"), "utf8")}`
        .replace("const islands = Object.freeze({", 'const islands = Object.freeze({\n  "added-by-one-branch": AddedByOneBranch,'));
    };
    addSurface();
    const ours = buildBundle(root);
    assert.match(ours, /"added-by-one-branch"/);

    // The other branch changes an existing one.
    rmSync(source("surfaces/AddedByOneBranch.jsx"));
    writeFileSync(source("islands/index.js"), original);
    edit("surfaces/WorkspaceStateNotice.jsx", "say`Try again`", "say`Try again now`");
    const theirs = buildBundle(root);
    assert.notEqual(readFileSync(source("surfaces/WorkspaceStateNotice.jsx"), "utf8"), notice);

    for (const [name, text] of Object.entries({ base, ours, theirs })) writeFileSync(join(root, name), text);
    const merged = spawnSync("git", ["merge-file", "-p", "ours", "base", "theirs"], {
      cwd: root, encoding: "utf8", maxBuffer: 64 * 1024 * 1024,
    });
    assert.equal(merged.status, 0, "the two bundles must merge without a conflict");
    addSurface();
    assert.ok(merged.stdout === buildBundle(root), "the merged bundle must equal a fresh build of both changes");
  } finally { rmSync(root, { recursive: true, force: true }); }
});

test("the committed bundle is checked out with LF on every platform", () => {
  const result = spawnSync("git", ["check-attr", "eol", "crates/gwt/web/react/islands.js"], { cwd: repo, encoding: "utf8" });
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /eol: lf/);
});
