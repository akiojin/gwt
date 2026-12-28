// #8670: pin the direct forms measured on the CLI. This checks configuration
// drift only. Matching and side effects are verified in an isolated repository.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import test from "node:test";
import { fileURLToPath } from "node:url";

const read = path => readFileSync(new URL("../" + path, import.meta.url), "utf8");
const settings = JSON.parse(read(".claude/settings.json"));
const instructions = read("AGENTS.md");
const operations = read("docs/agent-operations.md");
const approved = {
  ENV: ["Read(./**/.env)", "Read(./**/.env.local)", "Read(./**/.env.production)"],
  RESET: ["Bash(git reset --hard *)"],
  // A wildcard immediately after -f also blocks the harmless -f -n.
  CLEAN: ["-f", "-df", "-fd"].flatMap(flag => [
    `Bash(git clean ${flag})`,
    `Bash(git clean ${flag} -- *)`,
  ]),
  STASH: ["Bash(git stash drop *)"],
};

test("Claude project deny list contains only the measured direct forms, once each", () => {
  assert.ok(Array.isArray(settings.permissions?.deny), "permissions.deny is missing");
  assert.deepEqual([...settings.permissions.deny].sort(), Object.values(approved).flat().sort());
});

test("every shared ban has one matching row of measured Claude rules", () => {
  const ids = [...instructions.matchAll(/\bDENY-([A-Z]+)\b/g)].map(match => match[1]);
  assert.deepEqual(ids.sort(), Object.keys(approved).sort());
  const rows = operations.split("\n").filter(line => line.startsWith("| DENY-"));
  assert.equal(rows.length, ids.length);
  for (const id of ids) {
    const row = rows.find(line => line.startsWith(`| DENY-${id} |`));
    assert.ok(row, `missing DENY-${id} in docs/agent-operations.md`);
    const rules = [...row.split("|")[2].matchAll(/`([^`]+)`/g)].map(match => match[1]);
    assert.deepEqual(rules.sort(), [...approved[id]].sort(), `DENY-${id}`);
  }
});

test("Codex project Rules forbid only the five approved Git prefixes", () => {
  const prefixes = [
    ["git", "reset", "--hard"],
    ["git", "stash", "drop"],
    ...["-f", "-df", "-fd"].map(flag => ["git", "clean", flag, "--"]),
  ];
  const lines = read(".codex/rules/gwt.rules").split("\n")
    .map(line => line.trim()).filter(line => line && !line.startsWith("#"));
  assert.deepEqual(lines, prefixes.map(args =>
    `prefix_rule(pattern=[${args.map(arg => JSON.stringify(arg)).join(", ")}], decision="forbidden")`));
});

// Codex asks a person to review such a hook again in every new worktree, so the
// agent waits. The gwt hook refuses the same forms (hook/direct_bans.rs).
test("the repository registers no Codex hook of its own", () => {
  for (const path of [".codex/config.toml", ".codex/hooks.json"]) {
    const { stdout } = spawnSync("git", ["show", `:${path}`], {
      cwd: fileURLToPath(new URL("..", import.meta.url)), encoding: "utf8",
    });
    assert.doesNotMatch(stdout, /hooks/, path);
  }
});

test("the repository declares every shared ban for the gwt hook", () => {
  const { bans } = JSON.parse(read(".codex/gwt-direct-bans.json"));
  assert.deepEqual([...bans].sort(), Object.keys(approved).sort());
});
