import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { auditClosedAcceptance, uncheckedAcceptance } from "./audit-closed-acceptance.mjs";

test("acceptance audit keeps every unchecked item, including Japanese and unnumbered criteria", () => {
  assert.deepEqual(uncheckedAcceptance(`## 受け入れ基準
- [x] AC-1: done
- [ ] AC-2: remaining
* [ ] additional check
## Notes
- [ ] not acceptance
`), ["AC-2", "additional check"]);
  assert.deepEqual(uncheckedAcceptance("## ACCEPTANCE CRITERIA\n- [X] AC-1: done\n"), []);
  assert.deepEqual(uncheckedAcceptance("## 受け入れ条件\n- [ ] AC-A: remaining\n"), ["AC-A"]);
});

test("acceptance audit ignores code examples and SPEC section boundaries", () => {
  assert.deepEqual(uncheckedAcceptance(`\`\`\`markdown
## Acceptance Criteria
- [ ] AC-example: example
\`\`\`
## Acceptance Criteria
- [ ] AC-1: remaining
    - [ ] indented code
<!-- artifact:spec END -->
- [ ] task outside the spec
`), ["AC-1"]);
});

test("closed audit requests all pages and emits only COMPLETED Issues with unchecked acceptance", () => {
  const issue = (number, body, extra = {}) => ({
    number, state: "closed", state_reason: "completed", html_url: `https://example.test/issues/${number}`,
    body, ...extra,
  });
  const open = "## Acceptance Criteria\n- [ ] AC-1: remaining\n";
  const done = "## Acceptance Criteria\n- [x] AC-1: done\n";
  const report = auditClosedAcceptance("owner/repo", (command, args, options) => {
    assert.equal(command, "gh");
    assert.deepEqual(args, ["api", "--method", "GET", "repos/owner/repo/issues?state=closed&per_page=100", "--paginate", "--slurp"]);
    assert.equal(options.encoding, "utf8");
    return { status: 0, stdout: JSON.stringify([
      [issue(1, open), issue(2, done), issue(3, open, { state_reason: "not_planned" })],
      [issue(4, open, { pull_request: {} }), issue(5, open, { state: "open" }), issue(6, open)],
    ]) };
  });
  assert.deepEqual(report, [
    { number: 1, url: "https://example.test/issues/1", unchecked: ["AC-1"] },
    { number: 6, url: "https://example.test/issues/6", unchecked: ["AC-1"] },
  ]);
});

test("closed audit fails on GitHub errors or an invalid inventory instead of returning an empty success", () => {
  assert.throws(() => auditClosedAcceptance("owner/repo", () => ({ status: 1, stderr: "permission denied" })), /permission denied/);
  assert.throws(() => auditClosedAcceptance("owner/repo", () => ({ status: 0, stdout: "{}" })), /page arrays/);
  assert.throws(() => auditClosedAcceptance("owner/repo", () => ({ status: 0, stdout: "not JSON" })), SyntaxError);
});

test("closed audit reads only routed SPEC comments and assembles split acceptance", () => {
  const issue = {
    number: 7, state: "closed", state_reason: "completed", html_url: "https://example.test/issues/7",
    url: "https://api.github.com/repos/owner/repo/issues/7",
    labels: [],
    body: "<!-- gwt-spec id=7 version=1 -->\n<!-- sections:\nspec=comment:12,comment:11\n-->",
  };
  const comments = {
    11: "<!-- artifact:spec BEGIN part=1/2 -->\n## Acceptance Criteria\n- [x] AC-1: done\n<!-- artifact:spec END part=1/2 -->",
    12: "<!-- artifact:spec BEGIN part=2/2 -->\n- [ ] AC-2: remaining\n<!-- artifact:spec END part=2/2 -->",
  };
  const calls = [];
  assert.deepEqual(auditClosedAcceptance("owner/repo", (_command, args) => {
    calls.push(args[3]);
    const commentId = args[3].match(/\/issues\/comments\/(\d+)$/)?.[1];
    return { status: 0, stdout: JSON.stringify(commentId ? { body: comments[commentId], issue_url: issue.url } : [[issue]]) };
  }), [{ number: 7, url: issue.html_url, unchecked: ["AC-2"] }]);
  assert.deepEqual(calls, [
    "repos/owner/repo/issues?state=closed&per_page=100",
    "repos/owner/repo/issues/comments/12", "repos/owner/repo/issues/comments/11",
  ]);
  issue.body = issue.body.replace("comment:12,comment:11", "comment:11,comment:12");
  for (const id of [11, 12]) comments[id] = comments[id].replaceAll(/ part=\d\/2/g, "");
  assert.deepEqual(auditClosedAcceptance("owner/repo", (_command, args) => {
    const commentId = args[3].match(/\/issues\/comments\/(\d+)$/)?.[1];
    return { status: 0, stdout: JSON.stringify(commentId ? { body: comments[commentId], issue_url: issue.url } : [[issue]]) };
  }), [{ number: 7, url: issue.html_url, unchecked: ["AC-2"] }]);
  delete comments[11];
  assert.deepEqual(auditClosedAcceptance("owner/repo", (_command, args) => {
    const commentId = args[3].match(/\/issues\/comments\/(\d+)$/)?.[1];
    return { status: 0, stdout: JSON.stringify(commentId ? { body: comments[commentId], issue_url: issue.url } : [[issue]]) };
  }), [{ number: 7, url: issue.html_url, error: "missing SPEC section in comment:11" }]);
  // Plain bug reports can quote a SPEC routing index as a code example.
  issue.labels = [];
  issue.body = `\`\`\`markdown\n${issue.body}\n\`\`\`\n## Acceptance Criteria\n- [ ] AC-plain: remaining\n`;
  assert.deepEqual(auditClosedAcceptance("owner/repo", (_command, args) => {
    assert.equal(args[3], "repos/owner/repo/issues?state=closed&per_page=100");
    return { status: 0, stdout: JSON.stringify([[issue]]) };
  }), [{ number: 7, url: issue.html_url, unchecked: ["AC-plain"] }]);
});

test("closed audit rejects an explicitly empty SPEC route", () => {
  const issue = {
    number: 7, state: "closed", state_reason: "completed", html_url: "https://example.test/issues/7",
    labels: [],
    body: "<!-- gwt-spec id=7 version=1 -->\n<!-- sections:\nspec=\n-->\n## Acceptance Criteria\n- [x] AC-1: done\n",
  };
  assert.deepEqual(auditClosedAcceptance("owner/repo", () => ({
    status: 0, stdout: JSON.stringify([[issue]]),
  })), [{ number: 7, url: issue.html_url, error: "invalid SPEC comment route" }]);
});

test("closed audit rejects a routed SPEC comment belonging to another Issue", () => {
  const issue = {
    number: 7, state: "closed", state_reason: "completed", html_url: "https://example.test/issues/7",
    url: "https://api.github.com/repos/owner/repo/issues/7",
    labels: [],
    body: "<!-- gwt-spec id=7 version=1 -->\n<!-- sections:\nspec=comment:11\n-->",
  };
  const comment = {
    issue_url: "https://api.github.com/repos/owner/repo/issues/8",
    body: "<!-- artifact:spec BEGIN -->\n## Acceptance Criteria\n- [x] AC-1: done\n<!-- artifact:spec END -->",
  };
  assert.deepEqual(auditClosedAcceptance("owner/repo", (_command, args) => ({
    status: 0, stdout: JSON.stringify(args[3].endsWith("/comments/11") ? comment : [[issue]]),
  })), [{ number: 7, url: issue.html_url, error: "SPEC comment belongs to another Issue (comment:11)" }]);
});

test("one unreadable SPEC is reported without hiding the other Issues", () => {
  const closed = (number, body) => ({
    number, state: "closed", state_reason: "completed", body,
    html_url: `https://example.test/issues/${number}`,
    url: `https://api.github.com/repos/owner/repo/issues/${number}`,
  });
  const remaining = "## Acceptance Criteria\n- [ ] AC-1: remaining\n";
  const spec = "<!-- gwt-spec id=2 version=1 -->\n<!-- sections:\nspec=comment:21\n-->";
  const report = auditClosedAcceptance("owner/repo", (_command, args) => (args[3].endsWith("/comments/21")
    ? { status: 1, stderr: "gh: Not Found (HTTP 404)" }
    : { status: 0, stdout: JSON.stringify([[closed(1, remaining), closed(2, spec), closed(3, remaining)]]) }));
  assert.deepEqual(report, [
    { number: 1, url: "https://example.test/issues/1", unchecked: ["AC-1"] },
    { number: 2, url: "https://example.test/issues/2", error: "gh: Not Found (HTTP 404)" },
    { number: 3, url: "https://example.test/issues/3", unchecked: ["AC-1"] },
  ]);
});

test("the command prints the whole report and still fails when a SPEC is unreadable", { skip: process.platform === "win32" }, () => {
  const bin = mkdtempSync(path.join(tmpdir(), "gwt-audit-closed-"));
  try {
    const issues = [[
      { number: 1, state: "closed", state_reason: "completed", html_url: "https://example.test/issues/1", body: "<!-- gwt-spec id=1 version=1 -->\n<!-- sections:\nspec=\n-->" },
      { number: 2, state: "closed", state_reason: "completed", html_url: "https://example.test/issues/2", body: "## Acceptance Criteria\n- [ ] AC-1: remaining\n" },
    ]];
    writeFileSync(path.join(bin, "issues.json"), JSON.stringify(issues));
    writeFileSync(path.join(bin, "gh"), `#!/bin/sh\ncat "${bin}/issues.json"\n`, { mode: 0o755 });
    const result = spawnSync(process.execPath, [fileURLToPath(new URL("./audit-closed-acceptance.mjs", import.meta.url)), "owner/repo"], {
      encoding: "utf8", env: { ...process.env, PATH: `${bin}:${process.env.PATH}` },
    });
    assert.equal(result.status, 1);
    assert.deepEqual(JSON.parse(result.stdout).map((entry) => entry.number), [1, 2]);
    assert.match(result.stderr, /#1: invalid SPEC comment route/);
  } finally {
    rmSync(bin, { recursive: true, force: true });
  }
});
