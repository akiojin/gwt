#!/usr/bin/env node
// Tells the open Issues that take on a spec, after a merge, that the spec's
// version went up (specs/core/spec-management.md FR-040, AC-024). A change of
// the revision alone is not news.
//
// Usage: node scripts/spec_version_notice.mjs --base <rev> [--head <rev>]
//            [--repo <owner/name>] [--dry-run]
// Exit codes: 0 done or nothing to tell, 1 a read or a post failed.
import { execFileSync } from "node:child_process";
import { parseArgs } from "node:util";
import { fileURLToPath } from "node:url";

import { parseFrontMatter, withoutFences } from "./validate-specs.mjs";

const SPEC_PATH = /^specs\/[^/]+\/[^/]+\.md$/;
// A title may stand with the ID: `**FR-074（execution lifecycle）**`.
const DEFINITION = /^\s*[-*]\s+\*\*((?:FR|AC|NF|NFR|INV)-[A-Za-z0-9][A-Za-z0-9-]*)(?:\s*(?:（[^*]*）|\([^*]*\))|\s*[:：])?\*\*/;
// The line that takes on criteria: issue-completion-settlement FR-028, read
// the same way as crates/gwt/src/spec_assignments.rs.
const CLAIM_LINE = /^\s*(?:[-*]\s+)?\**(?:[Ss]pecs?|仕様)\**\s*[:：]\**\s*(.+)$/;
const CLAIMED_PATH = /specs\/[A-Za-z0-9_-]+\/[A-Za-z0-9._-]+\.md/g;

const git = (root, ...args) =>
  execFileSync("git", ["-C", root, ...args], { encoding: "utf8", maxBuffer: 1 << 30, stdio: ["ignore", "pipe", "pipe"] });

/** Criterion ID to its text, one entry per definition line and what follows it. */
function criteriaOf(body) {
  const criteria = new Map();
  let current = null;
  for (const line of withoutFences(body)) {
    const id = DEFINITION.exec(line)?.[1];
    if (id) current = id;
    else if (/^(#|\s*[-*]\s+\*\*)/.test(line) || !line.trim()) current = null;
    if (current) criteria.set(current, `${criteria.get(current) ?? ""}${line.trim()}\n`);
  }
  return criteria;
}

/** The IDs added, reworded or removed between two texts of one spec. */
export function changedCriteria(before, after) {
  const [from, to] = [criteriaOf(before), criteriaOf(after)];
  return [...new Set([...to.keys(), ...from.keys()])].filter((id) => from.get(id) !== to.get(id));
}

/** The specs an Issue body takes on. A spec that is merely mentioned is not one. */
export function claimedSpecs(body) {
  const paths = new Set();
  for (const line of withoutFences(body ?? "")) {
    for (const path of CLAIM_LINE.exec(line)?.[1].match(CLAIMED_PATH) ?? []) paths.add(path);
  }
  return paths;
}

/** The specs whose version went up from base to head, with what depends on them. */
export function raisedSpecs(root, base, head) {
  const changed = git(root, "diff", "--name-only", "--no-renames", "--diff-filter=M", "-z", base, head, "--", "specs")
    .split("\0")
    .filter((path) => SPEC_PATH.test(path));
  const raised = [];
  for (const path of changed) {
    const before = parseFrontMatter(git(root, "show", `${base}:${path}`));
    const after = parseFrontMatter(git(root, "show", `${head}:${path}`));
    if (!before || !after || !(Number(after.fields.version) > Number(before.fields.version))) continue;
    raised.push({
      path,
      id: after.fields.id,
      from: Number(before.fields.version),
      to: Number(after.fields.version),
      criteria: changedCriteria(before.body, after.body),
      dependents: [],
    });
  }
  if (!raised.length) return raised;
  const specs = git(root, "ls-tree", "-r", "--name-only", "-z", head, "--", "specs").split("\0").filter((path) => SPEC_PATH.test(path));
  for (const path of specs) {
    const fields = parseFrontMatter(git(root, "show", `${head}:${path}`))?.fields;
    if (!fields || fields.status === "retired") continue;
    for (const spec of raised) if ((fields.depends_on ?? []).includes(spec.id)) spec.dependents.push(path);
  }
  return raised;
}

const marker = (spec) => `<!-- gwt-spec-version ${spec.path} v${spec.to} -->`;

/** One comment for every raised spec the Issue takes on and was not told of. */
export function noticeFor(specs, comments) {
  const news = specs.filter((spec) => !comments.some((comment) => comment.includes(marker(spec))));
  if (!news.length) return null;
  return [
    "この Issue が担当する仕様の版が上がりました。変わった基準を確かめてください。",
    ...news.map((spec) => [
      `- \`${spec.path}\`: v${spec.from} → v${spec.to}`,
      `  - 変わった基準: ${spec.criteria.join("、") || "なし（基準のほかの本文だけ）"}`,
      `  - この仕様に頼っている仕様: ${spec.dependents.map((path) => `\`${path}\``).join("、") || "なし"}`,
      marker(spec),
    ].join("\n")),
  ].join("\n\n");
}

function gh(...args) {
  return execFileSync("gh", ["api", ...args], { encoding: "utf8", maxBuffer: 1 << 30 });
}

const pages = (path) => JSON.parse(gh("--paginate", "--slurp", path)).flat();

function main() {
  const { values } = parseArgs({ options: {
    base: { type: "string" },
    head: { type: "string", default: "HEAD" },
    repo: { type: "string", default: process.env.GITHUB_REPOSITORY },
    root: { type: "string", default: fileURLToPath(new URL("..", import.meta.url)) },
    "dry-run": { type: "boolean", default: false },
  } });
  if (!values.base) throw new Error("--base is required");
  const raised = raisedSpecs(values.root, values.base, values.head);
  for (const spec of raised) {
    console.log(`${spec.path}: v${spec.from} -> v${spec.to}; changed: ${spec.criteria.join(", ") || "none"}; dependents: ${spec.dependents.join(", ") || "none"}`);
  }
  if (!raised.length) {
    console.log("no spec version went up");
    return;
  }
  for (const issue of pages(`repos/${values.repo}/issues?state=open&per_page=100`)) {
    if (issue.pull_request) continue;
    const claimed = claimedSpecs(issue.body);
    const specs = raised.filter((spec) => claimed.has(spec.path));
    if (!specs.length) continue;
    const comments = pages(`repos/${values.repo}/issues/${issue.number}/comments?per_page=100`).map((comment) => comment.body ?? "");
    const body = noticeFor(specs, comments);
    if (!body) {
      console.log(`#${issue.number}: already told`);
    } else if (values["dry-run"]) {
      console.log(`#${issue.number}: would be told\n${body}`);
    } else {
      gh("--silent", "-X", "POST", `repos/${values.repo}/issues/${issue.number}/comments`, "-f", `body=${body}`);
      console.log(`#${issue.number}: told`);
    }
  }
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  try {
    main();
  } catch (error) {
    console.error(`spec version notice: ${error.stderr || error.message}`);
    process.exitCode = 1;
  }
}
