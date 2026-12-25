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

test("Codex project hook denies direct forms without echoing input or blocking dry runs", () => {
  const config = read(".codex/config.toml");
  assert.match(config, /\[\[hooks\.PreToolUse\]\]\s+matcher = "\^Bash\$"\s+\[\[hooks\.PreToolUse\.hooks\]\]\s+type = "command"/);
  assert.ok(config.includes('node "$(git rev-parse --show-toplevel)/scripts/codex-deny.mjs"'));
  const invoke = (command, tool_name = "Bash") => {
    const result = spawnSync(process.execPath, [fileURLToPath(new URL("./codex-deny.mjs", import.meta.url))], {
      input: JSON.stringify({ tool_name, tool_input: { command } }), encoding: "utf8",
    });
    assert.equal(result.status, 0, result.stderr);
    return result.stdout;
  };
  // The gwt hook that takes this over is checked with the same examples.
  const { denied, allowed } = JSON.parse(read("crates/gwt/tests/fixtures/codex_direct_bans.json"));
  for (const [id, commands] of Object.entries(denied)) {
    for (const command of commands) {
      const output = JSON.parse(invoke(command)).hookSpecificOutput;
      assert.equal(output.hookEventName, "PreToolUse");
      assert.equal(output.permissionDecision, "deny", command);
      assert.equal(output.permissionDecisionReason, `gwt DENY-${id} (AGENTS.md)`);
    }
  }
  for (const command of allowed) assert.equal(invoke(command), "", command);
  assert.equal(invoke("cat .env", "other"), "");
});

test("the repository declares every shared ban for the gwt hook", () => {
  const { bans } = JSON.parse(read(".codex/gwt-direct-bans.json"));
  assert.deepEqual([...bans].sort(), Object.keys(approved).sort());
});
