// Issue #8687: a check HOME under this checkout's target/ must not outlive its
// run with .gwt/runtime still linked to the user's shared runtime.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { access, lstat, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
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

const checkout = fileURLToPath(new URL("..", import.meta.url));

// Returns the links a PowerShell script creates but does not remove. A link is
// exempt only when its root variable provably lies outside the checkout; any
// path this cannot resolve is reported, so a new spelling fails closed.
function unremovedLinks(source) {
  const lines = source.split(/\r?\n/);
  const outside = (name, seen = []) => {
    if (seen.includes(name)) return false;
    const values = lines.map(line => line.match(/^\s*\$(\w+)\s*=\s*(.*)/)).filter(match => match?.[1] === name);
    return values.length > 0 && values.every(([, , value]) => {
      const parent = value.match(/^Join-Path \$(\w+) /)?.[1];
      return parent ? outside(parent, [...seen, name])
        : /^(Join-Path \()?\(?\[(IO\.Path\]::GetTempPath\(\)|Environment\]::GetFolderPath\('LocalApplicationData'\))/.test(value);
    });
  };
  const start = lines.findIndex(line => /^try\s*\{/.test(line));
  const end = lines.findLastIndex(line => /^\}\s*finally\s*\{/.test(line));
  const removed = lines.slice(end + 1).map(line => line.match(/^\s*Remove-DirectoryLink (".*")$/)?.[1]);
  return lines.flatMap((line, index) => {
    if (/^\s*#/.test(line) || !/-ItemType\s+['"]?(Junction|SymbolicLink)\b|\bmklink\b/i.test(line)) return [];
    const path = line.match(/\s-Path (".*?"|\(Join-Path \$\w+ )/)?.[1] ?? "";
    const root = path.match(/^(?:"|\(Join-Path )\$(\w+)/)?.[1];
    if (root && outside(root)) return [];
    const guarded = start >= 0 && start < index && index < end;
    return guarded && removed.includes(path) ? [] : [`${index + 1}: ${line.trim()}`];
  });
}

test("PowerShell checks remove every link they create inside the checkout", () => {
  const files = spawnSync("git", ["ls-files", "-z", "--", "*.ps1"], { cwd: checkout, encoding: "utf8" });
  assert.equal(files.status, 0, files.stderr);
  const scripts = files.stdout.split("\0").filter(Boolean);
  assert.ok(scripts.length > 0);
  const leftovers = scripts.flatMap(script =>
    unremovedLinks(readFileSync(join(checkout, script), "utf8")).map(link => `${script}:${link}`));
  assert.deepEqual(leftovers, [], "create the link inside the top-level try and remove it with"
    + " Remove-DirectoryLink (scripts/lib/directory-link.ps1) in the final finally");
});

test("the PowerShell link check rejects missing, misplaced and unresolvable cleanup", () => {
  const link = 'New-Item -ItemType Junction -Path "$checkHome/.gwt/runtime" -Target $runtime';
  const remove = 'Remove-DirectoryLink "$checkHome/.gwt/runtime"';
  const script = (body, cleanup, home = "Join-Path $checkout 'target/home'") =>
    `$checkHome = ${home}\ntry {\n  ${body}\n} finally {\n  ${cleanup}\n}\n`;
  const count = source => unremovedLinks(source).length;
  assert.equal(count(script(link, remove)), 0);
  assert.equal(count(script(link, remove).replaceAll("\n", "\r\n")), 0);
  assert.equal(count(script(link, "")), 1);
  assert.equal(count(script(link, `# ${remove}`)), 1);
  assert.equal(count(script(link, 'Remove-DirectoryLink "$checkHome/other"')), 1);
  assert.equal(count(`${link}\n${script("", remove)}`), 1, "a link made before the try can outlive a failure");
  assert.equal(count(script("cmd /c mklink /J $link $runtime", remove)), 1);
  assert.equal(count(script(link, "", "Join-Path ([IO.Path]::GetTempPath()) 'home'")), 0);
  assert.equal(count(`$evidence = Join-Path $checkout 'target/x'\n${script(link, "", "Join-Path $evidence 'home'")}`), 1);
});

const pwsh = spawnSync("pwsh", ["-NoProfile", "-Command", "exit 0"]);
test("Remove-DirectoryLink removes only a link", {
  skip: pwsh.error && !process.env.CI ? "pwsh is not installed" : false,
}, () => fixture(async ({ userHome, checkHome, link }) => {
  const shared = join(userHome, ".gwt/runtime/venv.txt"), owned = join(checkHome, "owned");
  await mkdir(join(userHome, ".gwt/runtime"), { recursive: true });
  await writeFile(shared, "shared");
  await linkSharedRuntime(userHome, checkHome);
  await mkdir(owned);
  await writeFile(join(owned, "file.txt"), "owned");
  const result = spawnSync("pwsh", ["-NoProfile", "-Command", `$ErrorActionPreference = 'Stop'
    . $env:LINK_HELPER
    foreach ($path in $env:LINK_PATH, $env:OWNED_PATH, "$env:OWNED_PATH/absent") { Remove-DirectoryLink $path }`], {
    encoding: "utf8",
    env: { ...process.env, LINK_HELPER: join(checkout, "scripts/lib/directory-link.ps1"), LINK_PATH: link, OWNED_PATH: owned },
  });
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stderr, "");
  await assert.rejects(lstat(link), { code: "ENOENT" });
  assert.equal(await readFile(shared, "utf8"), "shared");
  assert.equal(await readFile(join(owned, "file.txt"), "utf8"), "owned");
}));
