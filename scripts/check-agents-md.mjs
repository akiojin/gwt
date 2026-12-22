#!/usr/bin/env node
// Guard for the repository instruction file (AGENTS.md).
//
// Why this exists: Codex reads AGENTS.md (plus any global/project chain)
// under a total budget (project_doc_max_bytes, default 32 KiB) and silently
// truncates the overflow, and Claude Code adherence drops as the file grows
// (Anthropic guidance: under 200 lines per file). In December 2026 the file
// reached 62 KiB / 485 lines and the whole SPEC/TDD workflow sat beyond the
// Codex cutoff without anyone noticing. This check keeps the file inside
// the budget with headroom for the per-machine global file, and also fails
// if a CLAUDE.md reappears at the root: Claude Code reads AGENTS.md
// directly only while no CLAUDE.md (or .claude/CLAUDE.md) exists beside it,
// so a regenerated CLAUDE.md would silently shadow AGENTS.md again.
//
// Budgets (bytes are UTF-8 file size):
//   warn above 20 KiB, fail above 24 KiB, fail above 200 lines.

import { existsSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const WARN_BYTES = 20 * 1024;
const FAIL_BYTES = 24 * 1024;
const FAIL_LINES = 200;

let failed = false;
const fail = (msg) => {
  console.error(`check-agents-md: FAIL: ${msg}`);
  failed = true;
};
const warn = (msg) => console.error(`check-agents-md: WARN: ${msg}`);

const agentsPath = join(root, "AGENTS.md");
if (!existsSync(agentsPath)) {
  fail("AGENTS.md is missing at the repository root");
} else {
  const buf = readFileSync(agentsPath);
  const text = buf.toString("utf8");
  const lines = text.split("\n").length - (text.endsWith("\n") ? 1 : 0);
  if (buf.length > FAIL_BYTES) {
    fail(
      `AGENTS.md is ${buf.length} bytes, over the ${FAIL_BYTES}-byte limit ` +
        "(Codex truncates instruction files at 32 KiB in total, including " +
        "the per-machine global file; keep headroom)",
    );
  } else if (buf.length > WARN_BYTES) {
    warn(`AGENTS.md is ${buf.length} bytes, over the ${WARN_BYTES}-byte warning level`);
  }
  if (lines > FAIL_LINES) {
    fail(`AGENTS.md is ${lines} lines, over the ${FAIL_LINES}-line limit`);
  }
  if (!failed) {
    console.log(`check-agents-md: OK: AGENTS.md is ${buf.length} bytes, ${lines} lines`);
  }
}

for (const shadow of ["CLAUDE.md", join(".claude", "CLAUDE.md"), "AGENTS.override.md"]) {
  if (existsSync(join(root, shadow))) {
    fail(
      `${shadow} exists at the repository root and shadows AGENTS.md ` +
        "(Claude Code reads AGENTS.md directly only when no CLAUDE.md is " +
        "present; AGENTS.override.md replaces AGENTS.md for Codex only)",
    );
  }
}

process.exit(failed ? 1 : 0);
