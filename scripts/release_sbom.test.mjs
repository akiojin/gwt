// Issue #9159: the list of shipped parts in a release.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { bundledPackages, sbom, shippedCrates, TARGETS, vendoredScript } from "./release_sbom.mjs";

const repo = fileURLToPath(new URL("..", import.meta.url));

test("only what gwt links through normal dependencies is a shipped crate", () => {
  const crate = (name, license = "MIT") => ({ id: name, name, version: "1.0.0", license });
  const dep = (pkg, ...kinds) => ({ pkg, dep_kinds: kinds.map((kind) => ({ kind })) });
  const metadata = {
    workspace_members: ["gwt", "gwt-core", "tool"],
    packages: ["gwt", "gwt-core", "tool", "linked", "builds", "tests", "both", "unused"].map((name) => crate(name)),
    resolve: { nodes: [
      { id: "gwt", deps: [dep("gwt-core", null), dep("builds", "build"), dep("tests", "dev"), dep("both", "dev", null)] },
      { id: "gwt-core", deps: [dep("linked", null)] },
      { id: "tool", deps: [dep("unused", null)] },
      ...["linked", "builds", "tests", "both", "unused"].map((id) => ({ id, deps: [] })),
    ] },
  };
  assert.deepEqual(shippedCrates(metadata).map((entry) => entry.name).sort(), ["both", "linked"]);
  metadata.packages[3].license = null;
  assert.throws(() => shippedCrates(metadata), /linked@1\.0\.0: no license/);
});

test("frontend parts come from the lockfile and the vendored headers", () => {
  const packages = { "": {}, "node_modules/@x/ui": { version: "2.0.0", license: "MIT" }, "node_modules/bundler": { version: "1.0.0", license: "MIT", dev: true } };
  assert.deepEqual(bundledPackages({ packages }).map((entry) => entry.purl), ["pkg:npm/%40x/ui@2.0.0"]);
  assert.throws(() => vendoredScript("vendor/a.js", "// no header"), /vendor\/a\.js: its header names no package/);
});

test("the list has one entry per part and version", () => {
  const part = { purl: "pkg:cargo/a@1.0.0" };
  assert.equal(sbom("1.0.0", [part, { ...part }]).components.length, 1);
});

test("the released platforms are the ones listed", () => {
  const release = readFileSync(join(repo, ".github/workflows/release.yml"), "utf8");
  const matrix = [...release.matchAll(/^ {12}target: (\S+)$/gm)].map((match) => match[1]);
  assert.deepEqual([...TARGETS].sort(), matrix.sort());
});

test("the list of this repository names both sides", (t) => {
  const dir = mkdtempSync(join(tmpdir(), "gwt-sbom-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const out = join(dir, "sbom.json");
  const result = spawnSync(process.execPath, [join(repo, "scripts/release_sbom.mjs"), "--version", "1.2.3-rc.4", "--out", out], { encoding: "utf8" });
  assert.equal(result.status, 0, result.stderr);
  const document = JSON.parse(readFileSync(out, "utf8"));
  assert.equal(document.bomFormat, "CycloneDX");
  assert.equal(document.metadata.component.version, "1.2.3-rc.4");
  const purls = document.components.map((entry) => entry.purl);
  for (const prefix of ["pkg:cargo/tokio@", "pkg:cargo/windows-sys@", "pkg:cargo/objc2@", "pkg:npm/react@", "pkg:npm/%40xterm/xterm@", "pkg:npm/highlight.js@"]) {
    assert.ok(purls.some((purl) => purl.startsWith(prefix)), prefix);
  }
  assert.ok(document.components.every((entry) => entry.name && entry.version && entry.licenses[0].expression));
});
