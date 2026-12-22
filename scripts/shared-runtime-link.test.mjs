// Issue #8687: a check HOME under this checkout's target/ must not outlive its
// run with .gwt/runtime still linked to the user's shared runtime.
import assert from "node:assert/strict";
import { access, lstat, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { linkSharedRuntime, unlinkSharedRuntime } from "../crates/gwt/playwright/tests/_helpers/shared-runtime-link.mjs";

async function fixture(run) {
  const root = await mkdtemp(join(tmpdir(), "gwt-shared-runtime-link-"));
  const userHome = join(root, "user"), checkHome = join(root, "check");
  await mkdir(join(checkHome, ".gwt"), { recursive: true });
  await mkdir(userHome);
  try { await run({ userHome, checkHome, link: join(checkHome, ".gwt/runtime") }); }
  finally { await rm(root, { recursive: true, force: true }); }
}

test("cleanup removes the link and keeps the shared runtime", () => fixture(async ({ userHome, checkHome, link }) => {
  const shared = join(userHome, ".gwt/runtime/venv.txt");
  await mkdir(join(userHome, ".gwt/runtime"), { recursive: true });
  await writeFile(shared, "shared");
  await linkSharedRuntime(userHome, checkHome);
  assert.equal(await readFile(join(link, "venv.txt"), "utf8"), "shared");
  await unlinkSharedRuntime(checkHome);
  await assert.rejects(lstat(link), { code: "ENOENT" });
  assert.equal(await readFile(shared, "utf8"), "shared");
  await unlinkSharedRuntime(checkHome); // cleanup may run after a partial setup
}));

test("a runtime the check created itself is evidence, not a link to remove", () => fixture(async ({ userHome, checkHome, link }) => {
  await linkSharedRuntime(userHome, checkHome); // no shared runtime on this host
  await assert.rejects(lstat(link), { code: "ENOENT" });
  await mkdir(link);
  await unlinkSharedRuntime(checkHome);
  await access(link);
}));
