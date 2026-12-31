// A stand-in for GitHub that lives on this machine only: REST, GraphQL and the
// `gh` command. It holds the repositories of the rehearsal and one token, and
// refuses whatever it does not know, so that a rehearsal never passes on an
// answer nobody wrote.
//
//   node github.cjs            serve; writes its address to $REHEARSAL_HOME/github-url
//   node github.cjs --gh ARGS  the `gh` command
const fs = require("node:fs");
const http = require("node:http");
const path = require("node:path");
const { execFileSync } = require("node:child_process");

const HOME = process.env.REHEARSAL_HOME;
const OWNER = "fixture";
const LOGIN = "fixture";
// The branch that work goes into; it is the default one, so a merge closes what it names.
const { base: BASE, projects: PROJECTS } = JSON.parse(fs.readFileSync(path.join(HOME, "rehearsal.json"), "utf8"));
const URL_FILE = path.join(HOME, "github-url");
const log = (name, value) => fs.appendFileSync(path.join(HOME, name), `${JSON.stringify(value)}\n`);

if (process.argv[2] === "--gh") gh(process.argv.slice(3));
else serve();

// ---------------------------------------------------------------- gh command
async function gh(argv) {
  const stdin = argv.some((arg, i) => arg === "-" || (arg === "--input" && argv[i + 1] === "-")) ? fs.readFileSync(0, "utf8") : "";
  const base = fs.readFileSync(URL_FILE, "utf8");
  const answer = await fetch(`${base}/__gh`, { method: "POST", body: JSON.stringify({ argv, stdin, cwd: process.cwd() }) }).then(r => r.json());
  process.stderr.write(answer.stderr ?? "");
  process.stdout.write(answer.stdout ?? "", () => process.exit(answer.code ?? 0));
}

// ------------------------------------------------------------------- the state
const iso = () => new Date().toISOString().replace(/\.\d+Z$/, "Z");
// How GitHub as a whole does, for every repository.
const service = { offline: false, limited: false, denied: false };
const repositories = new Map(PROJECTS.map((name, i) => [`${OWNER}/${name}`, {
  issues: [], pulls: [], labels: new Map(), nextNumber: 1, nextComment: 9000 + i * 100_000, ids: i * 1_000_000,
  // What a check answers for a new head: "success", "failure" or "pending".
  checks: "success", protection: true, autoMergeAllowed: true,
}]));
// What the repositories held before, in a home of an older gwt.
for (const [slug, row] of repositories) {
  const file = path.join(HOME, `github-${slug.split("/")[1]}.json`);
  if (!fs.existsSync(file)) continue;
  const { issues, pulls, labels, nextNumber, nextComment, ids } = JSON.parse(fs.readFileSync(file, "utf8"));
  Object.assign(row, { issues, pulls, nextNumber, nextComment, ids, labels: new Map(labels.map(name => [name, { id: `LA_${name}`, name, color: "ededed", description: "" }])) });
}
// Every answer is about one repository at a time, and is made in one go.
let SLUG, REPO, bare, state;
function enter(slug) {
  if (!repositories.has(slug)) return false;
  [SLUG, REPO, state] = [slug, slug.split("/")[1], repositories.get(slug)];
  bare = path.join(HOME, "origins", `${REPO}.git`);
  return true;
}
const home = () => enter(`${OWNER}/${PROJECTS[0]}`);
// The repository that has the thing with this node id: `I_<repository>_<number>`.
function holding(id) {
  const slug = `${OWNER}/${/^[A-Z]+_(.+?)(?:_\d+)?$/.exec(id)?.[1]}`;
  if (!enter(slug)) throw new Error(`no repository holds ${id}`);
}
home();
const git = (...args) => execFileSync("git", ["-C", bare, ...args], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).trim();
const sha = ref => { try { return git("rev-parse", "--verify", `refs/heads/${ref}`); } catch { return null; } };
const label = name => { if (!state.labels.has(name)) state.labels.set(name, { id: `LA_${name}`, name, color: "ededed", description: "" }); return state.labels.get(name); };
const issueOf = number => state.issues.find(row => row.number === Number(number));
const pullOf = number => state.pulls.find(row => row.number === Number(number));
const thing = number => issueOf(number) ?? pullOf(number);

function newIssue({ title, body = "", labels = [], assignees = [] }) {
  const number = state.nextNumber++;
  labels.forEach(label);
  const now = iso();
  const issue = { number, id: `I_${REPO}_${number}`, databaseId: state.ids + 100000 + number, title, body, state: "OPEN", stateReason: null, labels: [...labels], assignees, comments: [], children: [], parent: null, createdAt: now, updatedAt: now, closedAt: null, events: [] };
  state.issues.push(issue);
  return issue;
}
function touch(row) { row.updatedAt = iso(); return row; }
function comment(row, body) {
  const now = iso(), id = state.nextComment++;
  const made = { id: `IC_${REPO}_${id}`, databaseId: id, body, author: LOGIN, createdAt: now, updatedAt: now, on: row.number };
  row.comments.push(made); touch(row);
  return made;
}
const anyComment = id => [...state.issues, ...state.pulls].flatMap(row => row.comments).find(row => row.databaseId === Number(id) || row.id === id);
const closedChildren = row => (row.children ?? []).filter(number => issueOf(number).state === "CLOSED").length;
function closeIssue(issue, reason = "completed", by = null) {
  issue.state = "CLOSED"; issue.stateReason = String(reason).toUpperCase(); issue.closedAt = iso();
  issue.events.push({ __typename: "ClosedEvent", createdAt: issue.closedAt, closer: by, actor: { login: LOGIN }, stateReason: issue.stateReason });
  touch(issue);
}
const files = pull => {
  const base = pull.baseSha, head = pull.headSha;
  return git("diff", "--numstat", `${base}...${head}`).split("\n").filter(Boolean).map(line => {
    const [additions, deletions, name] = line.split("\t");
    return { path: name, filename: name, additions: Number(additions) || 0, deletions: Number(deletions) || 0, status: "modified", changeType: "MODIFIED" };
  });
};
function newPull({ title, body = "", head, base, draft = false, labels = [] }) {
  const headSha = sha(head);
  if (!headSha) return null;
  const number = state.nextNumber++, now = iso();
  const pull = { number, id: `PR_${REPO}_${number}`, databaseId: state.ids + 200000 + number, title, body, head, base, headSha, baseSha: git("merge-base", base, head), draft, state: "OPEN", labels: [...labels], comments: [], reviews: [], threads: [], createdAt: now, updatedAt: now, mergedAt: null, closedAt: null, mergeCommit: null, autoMerge: null, checks: {}, events: [] };
  state.pulls.push(pull);
  return pull;
}
const closing = pull => [...`${pull.body}`.matchAll(/\b(?:close[sd]?|fix(?:e[sd])?|resolve[sd]?)\s+#(\d+)/gi)].map(m => issueOf(m[1])).filter(Boolean);
function checkOf(pull) {
  const known = pull.checks[pull.headSha] ??= { conclusion: state.checks, at: iso(), id: state.ids + 300000 + Object.keys(pull.checks).length + pull.number * 100 };
  if (known.conclusion === "pending") return { status: "IN_PROGRESS", conclusion: "", ...known };
  return { status: "COMPLETED", ...known, conclusion: known.conclusion.toUpperCase() };
}
function mergeable(pull) {
  if (pull.state !== "OPEN") return "UNKNOWN";
  try { git("merge-tree", "--write-tree", pull.base, pull.head); return "MERGEABLE"; } catch { return "CONFLICTING"; }
}
function mergeState(pull) {
  if (pull.draft) return "DRAFT";
  if (mergeable(pull) === "CONFLICTING") return "DIRTY";
  return checkOf(pull).conclusion === "SUCCESS" ? "CLEAN" : "BLOCKED";
}
function merge(pull) {
  const tree = git("merge-tree", "--write-tree", pull.base, pull.head).split("\n")[0];
  const env = { ...process.env, GIT_AUTHOR_NAME: "fixture", GIT_AUTHOR_EMAIL: "fixture@example.invalid", GIT_COMMITTER_NAME: "fixture", GIT_COMMITTER_EMAIL: "fixture@example.invalid" };
  const made = execFileSync("git", ["-C", bare, "commit-tree", tree, "-p", sha(pull.base), "-p", pull.headSha, "-m", `Merge pull request #${pull.number}\n\n${pull.title}`], { encoding: "utf8", env }).trim();
  git("update-ref", `refs/heads/${pull.base}`, made);
  Object.assign(pull, { state: "MERGED", mergedAt: iso(), closedAt: iso(), mergeCommit: made, autoMerge: null });
  touch(pull);
  for (const issue of closing(pull)) if (issue.state === "OPEN" && pull.base === BASE) closeIssue(issue, "completed", { __typename: "PullRequest", number: pull.number });
}
// GitHub follows the branch, and merges by itself once auto-merge is armed.
function refresh() {
  for (const pull of state.pulls.filter(row => row.state === "OPEN")) {
    const now = sha(pull.head);
    if (now && now !== pull.headSha) { pull.headSha = now; pull.baseSha = git("merge-base", pull.base, pull.head); touch(pull); }
    if (pull.autoMerge && mergeState(pull) === "CLEAN") merge(pull);
  }
}

// ------------------------------------------------------------------------ REST
const user = { login: LOGIN, id: 1, type: "User" };
const htmlUrl = (kind, number) => `https://github.com/${SLUG}/${kind}/${number}`;
const restLabel = name => ({ ...label(name), id: 1, node_id: `LA_${name}` });
const restComment = row => ({ id: row.databaseId, node_id: row.id, body: row.body, user, author_association: "OWNER", created_at: row.createdAt, updated_at: row.updatedAt, html_url: `${htmlUrl("issues", row.on)}#issuecomment-${row.databaseId}` });
const restIssue = row => ({
  number: row.number, id: row.databaseId, node_id: row.id, title: row.title, body: row.body, state: row.state === "OPEN" ? "open" : "closed", state_reason: row.stateReason?.toLowerCase() ?? null,
  labels: row.labels.map(restLabel), assignees: [], comments: row.comments.length, user, author_association: "OWNER", created_at: row.createdAt, updated_at: row.updatedAt, closed_at: row.closedAt, locked: false,
  html_url: htmlUrl(row.head ? "pull" : "issues", row.number), ...(row.head ? { pull_request: { url: "x", merged_at: row.mergedAt } } : {}),
  sub_issues_summary: { total: row.children?.length ?? 0, completed: closedChildren(row), percent_completed: 0 },
});
const restRepo = () => ({ id: state.ids + 1, node_id: `R_${REPO}`, name: REPO, full_name: SLUG, private: true, owner: { ...user }, default_branch: BASE, html_url: `https://github.com/${SLUG}`, fork: false, has_issues: true, has_discussions: false, archived: false, allow_auto_merge: state.autoMergeAllowed, allow_merge_commit: true, allow_squash_merge: true, allow_rebase_merge: true, delete_branch_on_merge: false, permissions: { admin: true, maintain: true, push: true, triage: true, pull: true } });
const restPull = row => ({ ...restIssue(row), id: row.databaseId, draft: row.draft, merged: row.state === "MERGED", merged_at: row.mergedAt, merge_commit_sha: row.mergeCommit, mergeable: mergeable(row) === "MERGEABLE", mergeable_state: mergeState(row).toLowerCase(), auto_merge: row.autoMerge, commits: 1, changed_files: files(row).length, additions: 1, deletions: 0, maintainer_can_modify: false,
  head: { ref: row.head, sha: row.headSha, label: `${OWNER}:${row.head}`, repo: restRepo(), user }, base: { ref: row.base, sha: sha(row.base), label: `${OWNER}:${row.base}`, repo: restRepo(), user } });
const checkRun = pull => { const c = checkOf(pull); return { id: c.id, name: "build", head_sha: pull.headSha, status: c.status.toLowerCase(), conclusion: c.conclusion ? c.conclusion.toLowerCase() : null, started_at: c.at, completed_at: c.conclusion ? c.at : null, details_url: `https://github.com/${SLUG}/actions/runs/${c.id}/job/${c.id}`, html_url: `https://github.com/${SLUG}/actions/runs/${c.id}`, app: { id: 15368, slug: "github-actions" }, output: { title: null, summary: null } }; };
const rest404 = { status: 404, body: { message: "Not Found" } };

function rest(method, url, payload) {
  const at = new URL(url, "http://x"), parts = decodeURIComponent(at.pathname).replace(/^\//, "").split("/");
  const q = at.searchParams, ok = (body, status = 200) => ({ status, body });
  const page = rows => { const size = Number(q.get("per_page") ?? 30), n = Number(q.get("page") ?? 1); return ok(rows.slice((n - 1) * size, n * size)); };
  if (parts[0] === "rate_limit") { const row = { limit: 5000, remaining: 4900, used: 100, reset: Math.floor(Date.now() / 1000) + 3600 }; return ok({ resources: { core: row, graphql: row, search: row }, rate: row }); }
  if (parts[0] === "user" && parts.length === 1) return ok(user);
  if (parts[0] === "users") return ok({ ...user, login: parts[1] });
  if (parts[0] !== "repos") return null;
  const slug = parts.slice(1, 3).join("/");
  if (slug !== "{owner}/{repo}" && !enter(slug)) return rest404;
  const [kind, number, sub, more] = parts.slice(3);
  if (!kind) return ok(restRepo());
  if (kind === "issues" && !number) {
    if (method === "POST") return ok(restIssue(newIssue({ ...payload, labels: (payload.labels ?? []).map(l => l.name ?? l) })), 201);
    const want = (q.get("labels") ?? "").split(",").filter(Boolean), which = q.get("state") ?? "open", since = q.get("since");
    return page([...state.issues, ...state.pulls].filter(row => (which === "all" || (which === "open") === (row.state === "OPEN")) && want.every(l => row.labels.includes(l)) && (!since || row.updatedAt >= since))
      .sort((a, b) => (q.get("direction") === "asc" ? 1 : -1) * (q.get("sort") === "updated" ? a.updatedAt.localeCompare(b.updatedAt) || a.number - b.number : a.number - b.number)).map(restIssue));
  }
  if (kind === "issues" && number === "comments") {
    const row = anyComment(sub);
    if (!row) return rest404;
    if (method === "PATCH") { row.body = payload.body; row.updatedAt = iso(); touch(thing(row.on)); }
    if (method === "DELETE") { const on = thing(row.on); on.comments = on.comments.filter(c => c !== row); return ok(null, 204); }
    return ok(restComment(row));
  }
  if (kind === "issues") {
    const row = thing(number);
    if (!row) return rest404;
    if (!sub && method === "PATCH") {
      if (payload.title !== undefined) row.title = payload.title;
      if (payload.body !== undefined) row.body = payload.body ?? "";
      if (payload.labels) { row.labels = payload.labels.map(l => l.name ?? l); row.labels.forEach(label); }
      if (payload.state === "closed" && row.state === "OPEN") closeIssue(row, payload.state_reason ?? "completed");
      if (payload.state === "open" && row.state === "CLOSED") { row.state = "OPEN"; row.stateReason = "REOPENED"; row.closedAt = null; }
      touch(row);
    }
    if (!sub) return ok(restIssue(row));
    if (sub === "comments") return method === "POST" ? ok(restComment(comment(row, payload.body)), 201) : page(row.comments.map(restComment));
    if (sub === "labels" && method === "POST") { for (const l of payload.labels ?? payload) { label(l); if (!row.labels.includes(l)) row.labels.push(l); } touch(row); }
    if (sub === "labels" && method === "PUT") { row.labels = [...(payload.labels ?? payload)]; touch(row); }
    if (sub === "labels" && method === "DELETE") { if (!row.labels.includes(more)) return { status: 404, body: { message: "Label does not exist" } }; row.labels = row.labels.filter(l => l !== more); touch(row); }
    if (sub === "labels") return ok(row.labels.map(restLabel));
    if (sub === "sub_issues") {
      if (method === "GET") return page(row.children.map(issueOf).map(restIssue));
      const child = state.issues.find(i => i.databaseId === payload.sub_issue_id); if (!child) return rest404;
      row.children.push(child.number); child.parent = row.number; return ok(restIssue(row), 201);
    }
    if (sub === "parent") return row.parent ? ok(restIssue(issueOf(row.parent))) : rest404;
    if (sub === "timeline" || sub === "events") return ok([]);
  }
  if (kind === "labels") {
    if (!number) { if (method === "POST") { label(payload.name); return ok(restLabel(payload.name), 201); } return page([...state.labels.keys()].map(restLabel)); }
    return state.labels.has(number) ? ok(restLabel(number)) : rest404;
  }
  if (kind === "pulls" && !number) {
    if (method === "POST") { const pull = newPull({ ...payload, head: payload.head.replace(/^.*:/, "") }); return pull ? ok(restPull(pull), 201) : { status: 422, body: { message: "Validation Failed", errors: [{ field: "head", code: "invalid" }] } }; }
    const which = q.get("state") ?? "open", head = q.get("head")?.replace(/^.*:/, "");
    return page(state.pulls.filter(row => (which === "all" || (which === "open") === (row.state === "OPEN")) && (!head || row.head === head) && (!q.get("base") || row.base === q.get("base"))).reverse().map(restPull));
  }
  if (kind === "pulls") {
    const pull = pullOf(number);
    if (!pull) return rest404;
    if (!sub && method === "PATCH") {
      for (const key of ["title", "body", "base"]) if (payload[key] !== undefined) pull[key] = payload[key];
      if (payload.state === "closed") Object.assign(pull, { state: "CLOSED", closedAt: iso() });
      if (payload.state === "open") Object.assign(pull, { state: "OPEN", closedAt: null });
      touch(pull);
    }
    if (!sub) return ok(restPull(pull));
    if (sub === "files") return page(files(pull));
    if (sub === "commits") return ok([{ sha: pull.headSha }]);
    if (sub === "reviews" || sub === "comments" || sub === "requested_reviewers") return ok(sub === "requested_reviewers" ? { users: [], teams: [] } : []);
    if (sub === "merge" && method === "PUT") { if (mergeState(pull) !== "CLEAN") return { status: 405, body: { message: "Pull Request is not mergeable" } }; merge(pull); return ok({ sha: pull.mergeCommit, merged: true }); }
  }
  if (kind === "branches") {
    const tail = parts.slice(4), protection = tail.at(-1) === "protection", name = (protection ? tail.slice(0, -1) : tail).join("/");
    if (!number) return ok([{ name: BASE, protected: state.protection, commit: { sha: sha(BASE) } }]);
    if (protection) return state.protection && name === BASE ? ok({ required_status_checks: { strict: false, contexts: ["build"], checks: [{ context: "build", app_id: 15368 }] }, enforce_admins: { enabled: true }, allow_force_pushes: { enabled: false }, allow_deletions: { enabled: false } }) : { status: 404, body: { message: "Branch not protected" } };
    return sha(name) ? ok({ name, protected: state.protection && name === BASE, commit: { sha: sha(name) } }) : rest404;
  }
  if (kind === "rules") return ok([]);
  if (kind === "rulesets") return ok([]);
  if (kind === "git") { const ref = parts.slice(6).join("/"); return sha(ref) ? ok({ ref: `refs/heads/${ref}`, object: { sha: sha(ref), type: "commit" } }) : rest404; }
  if (kind === "commits") {
    const pull = state.pulls.find(row => row.headSha === number);
    if (sub === "check-runs") return ok({ total_count: pull ? 1 : 0, check_runs: pull ? [checkRun(pull)] : [] });
    if (sub === "status") return ok({ state: "success", statuses: [], total_count: 0 });
    if (sub === "statuses") return ok([]);
    if (sub === "pulls") return ok(state.pulls.filter(row => row.headSha === number || row.mergeCommit === number).map(restPull));
    if (!number) return ok([]);
    return ok({ sha: number });
  }
  if (kind === "compare") { const [base, head] = number.split("..."); const count = range => Number(git("rev-list", "--count", range)); const ahead = count(`${base}..${head}`), behind = count(`${head}..${base}`); return ok({ status: ahead && behind ? "diverged" : ahead ? "ahead" : behind ? "behind" : "identical", ahead_by: ahead, behind_by: behind, merge_base_commit: { sha: git("merge-base", base, head) }, files: [] }); }
  if (kind === "actions" && number === "runs" && !sub) return ok({ total_count: 0, workflow_runs: [] });
  if (kind === "actions" && number === "workflows") return ok({ total_count: 0, workflows: [] });
  if (kind === "collaborators") return page([{ ...user, permissions: restRepo().permissions, role_name: "admin" }]);
  if (kind === "releases") return ok(number ? null : [], number ? 404 : 200);
  return null;
}

// --------------------------------------------------------------------- GraphQL
function parse(text) {
  const tokens = text.replace(/#[^\n"]*$/gm, "").match(/"""[\s\S]*?"""|"(?:\\.|[^"\\])*"|\.\.\.|[A-Za-z_]\w*|-?\d+(?:\.\d+)?|[{}()[\]:$!=@|]/g);
  let i = 0;
  const peek = () => tokens[i], take = expected => { const t = tokens[i++]; if (expected && t !== expected) throw new Error(`GraphQL: expected ${expected}, got ${t}`); return t; };
  const value = () => {
    const t = take();
    if (t === "$") return { v: take() };
    if (t === "[") { const out = []; while (peek() !== "]") out.push(value()); take(); return { list: out }; }
    if (t === "{") { const out = {}; while (peek() !== "}") { const k = take(); take(":"); out[k] = value(); } take(); return { object: out }; }
    if (t[0] === '"') return { c: JSON.parse(t) };
    if (/^-?\d/.test(t)) return { c: Number(t) };
    return { c: { true: true, false: false, null: null }[t] ?? t };
  };
  const args = () => { const out = {}; if (peek() === "(") { take(); while (peek() !== ")") { const k = take(); take(":"); out[k] = value(); } take(); } return out; };
  const set = () => {
    const out = []; take("{");
    while (peek() !== "}") {
      if (peek() === "...") {
        take();
        if (peek() === "on") { take(); const on = take(); out.push({ on, set: set() }); } else out.push({ spread: take() });
        continue;
      }
      let name = take(), alias = name;
      if (peek() === ":") { take(); name = take(); }
      const a = args(); while (peek() === "@") { take(); take(); args(); }
      out.push({ name, alias, args: a, set: peek() === "{" ? set() : null });
    }
    take(); return out;
  };
  const fragments = {}, operations = [];
  while (i < tokens.length) {
    if (peek() === "fragment") { take(); const name = take(); take("on"); const on = take(); fragments[name] = { on, set: set() }; continue; }
    if (peek() === "{") { operations.push({ kind: "query", set: set(), defaults: {} }); continue; }
    const kind = take(); const defaults = {};
    if (peek() !== "{" && peek() !== "(") take();
    if (peek() === "(") { take(); while (peek() !== ")") { take("$"); const name = take(); take(":"); while (/^[A-Za-z_[\]!]/.test(peek()) && peek() !== "$") take(); if (peek() === "=") { take(); defaults[name] = value(); } } take(); }
    operations.push({ kind, set: set(), defaults });
  }
  return { fragments, operation: operations[0] };
}
const connection = (rows, args = {}) => {
  const start = args.after ? Number(args.after) : 0, size = args.first ?? args.last ?? 100;
  const nodes = args.last && !args.first ? rows.slice(-size) : rows.slice(start, start + size);
  return { nodes, edges: nodes.map(node => ({ node, cursor: "0" })), totalCount: rows.length, pageInfo: { hasNextPage: !args.last && start + size < rows.length, endCursor: String(start + nodes.length), hasPreviousPage: false, startCursor: "0" } };
};
const actor = { __typename: "User", login: LOGIN, id: "U_1" };
const gLabel = name => ({ __typename: "Label", ...label(name) });
const gComment = row => ({ __typename: "IssueComment", ...row, author: actor, authorAssociation: "OWNER", url: restComment(row).html_url, isMinimized: false });
const gIssue = row => row && ({
  __typename: "Issue", ...row, url: htmlUrl("issues", row.number), author: actor, authorAssociation: "OWNER", locked: false, repository: () => gRepo(),
  labels: a => connection(row.labels.map(gLabel), a), assignees: a => connection([], a), comments: a => connection(row.comments.map(gComment), a), milestone: null,
  parent: () => gIssue(issueOf(row.parent)), subIssues: a => connection(row.children.map(issueOf).map(gIssue), a), subIssuesSummary: { total: row.children.length, completed: closedChildren(row), percentCompleted: 0 },
  timelineItems: a => connection(row.events, a), blockedBy: a => connection([], a), blocking: a => connection([], a), closed: row.state === "CLOSED",
  closedByPullRequestsReferences: a => connection(state.pulls.filter(p => closing(p).includes(row)).map(gPull), a), projectItems: a => connection([], a), linkedBranches: a => connection([], a),
});
const gCheck = pull => { const run = checkRun(pull); return { __typename: "CheckRun", databaseId: run.id, name: "build", status: checkOf(pull).status, conclusion: checkOf(pull).conclusion || null, detailsUrl: run.details_url, startedAt: run.started_at, completedAt: run.completed_at, isRequired: true, checkSuite: { app: { slug: "github-actions", databaseId: 15368 }, workflowRun: { databaseId: run.id, event: "pull_request", workflow: { name: "CI" } } } }; };
const gRollup = pull => { const c = checkOf(pull); return { state: c.status !== "COMPLETED" ? "PENDING" : c.conclusion, contexts: a => connection([gCheck(pull)], a) }; };
const gCommit = pull => ({ __typename: "Commit", oid: pull.headSha, committedDate: pull.updatedAt, message: pull.title, messageHeadline: pull.title, statusCheckRollup: gRollup(pull) });
const gPull = row => row && ({
  __typename: "PullRequest", ...row, url: htmlUrl("pull", row.number), author: actor, isDraft: row.draft, merged: row.state === "MERGED", closed: row.state !== "OPEN", headRefName: row.head, baseRefName: row.base, headRefOid: row.headSha, baseRefOid: sha(row.base),
  headRepository: gRepo, baseRepository: gRepo, headRepositoryOwner: actor, isCrossRepository: false, repository: gRepo, mergeable: mergeable(row), mergeStateStatus: mergeState(row), reviewDecision: null,
  mergeCommit: row.mergeCommit && { oid: row.mergeCommit }, autoMergeRequest: row.autoMerge && { enabledAt: row.autoMerge.enabledAt, mergeMethod: "MERGE", enabledBy: actor }, mergedBy: row.mergedAt && actor,
  labels: a => connection(row.labels.map(gLabel), a), comments: a => connection(row.comments.map(gComment), a), reviews: a => connection([], a), latestReviews: a => connection([], a), reviewThreads: a => connection([], a), reviewRequests: a => connection([], a), assignees: a => connection([], a),
  files: a => connection(files(row), a), changedFiles: files(row).length, additions: 1, deletions: 0, statusCheckRollup: gRollup(row), commits: a => connection([{ commit: gCommit(row) }], a), closingIssuesReferences: a => connection(closing(row).map(gIssue), a), timelineItems: a => connection([], a), maintainerCanModify: false, milestone: null, viewerCanEnableAutoMerge: true,
});
const byLabels = (rows, labels) => labels?.length ? rows.filter(row => labels.some(l => row.labels.includes(l))) : rows;
const byState = (rows, states) => states?.length ? rows.filter(row => [].concat(states).includes(row.state)) : rows;
const ordered = (rows, order) => [...rows].sort((a, b) => (order?.direction === "ASC" ? 1 : -1) * (order?.field === "UPDATED_AT" ? a.updatedAt.localeCompare(b.updatedAt) || a.number - b.number : a.number - b.number));
const gBranch = name => sha(name) && ({ __typename: "Ref", id: `REF_${name}`, name, target: { __typename: "Commit", oid: sha(name) }, branchProtectionRule: null });
const gRepo = () => ({
  __typename: "Repository", id: `R_${REPO}`, name: REPO, nameWithOwner: SLUG, owner: actor, url: `https://github.com/${SLUG}`, isPrivate: true, hasDiscussionsEnabled: false, viewerPermission: "ADMIN", autoMergeAllowed: state.autoMergeAllowed, defaultBranchRef: gBranch(BASE),
  issue: a => gIssue(issueOf(a.number)), pullRequest: a => gPull(pullOf(a.number)), issueOrPullRequest: a => gIssue(issueOf(a.number)) ?? gPull(pullOf(a.number)),
  issues: a => connection(ordered(byState(byLabels(state.issues, a.labels ?? a.filterBy?.labels), a.states ?? a.filterBy?.states), a.orderBy).map(gIssue), a),
  pullRequests: a => connection(ordered(byState(byLabels(state.pulls, a.labels), a.states).filter(p => (!a.headRefName || p.head === a.headRefName) && (!a.baseRefName || p.base === a.baseRefName)), a.orderBy).map(gPull), a),
  ref: a => gBranch(a.qualifiedName.replace("refs/heads/", "")), label: a => state.labels.has(a.name) ? gLabel(a.name) : null, labels: a => connection([...state.labels.keys()].map(gLabel), a), discussions: a => connection([], a), discussionCategories: a => connection([], a), object: a => { const pull = state.pulls.find(p => p.headSha === a.oid || p.headSha === a.expression); return pull ? gCommit(pull) : null; },
});
const limit = () => ({ cost: 1, limit: 5000, remaining: 4900, used: 100, nodeCount: 1, resetAt: new Date(Date.now() + 3600_000).toISOString() });
const node = id => holding(id) ?? gIssue(state.issues.find(r => r.id === id)) ?? gPull(state.pulls.find(r => r.id === id)) ?? (id === `R_${REPO}` ? gRepo() : null);
const pullWith = id => { holding(id); return state.pulls.find(row => row.id === id); };
const roots = {
  query: { repository: a => enter(`${a.owner}/${a.name}`) ? gRepo() : null, rateLimit: limit, viewer: actor, node: a => node(a.id), nodes: a => { if (new Set(a.ids.map(id => id.replace(/_\d+$/, "").replace(/^[A-Z]+_/, ""))).size > 1) throw new Error("nodes of two repositories in one question"); return a.ids.map(node); }, search: a => { log("graphql-search.jsonl", a); return { ...connection([], a), issueCount: 0 }; } },
  mutation: {
    enablePullRequestAutoMerge: a => { const pull = pullWith(a.input.pullRequestId); pull.autoMerge = { enabledAt: iso() }; refresh(); return { pullRequest: gPull(pull) }; },
    disablePullRequestAutoMerge: a => { const pull = pullWith(a.input.pullRequestId); pull.autoMerge = null; return { pullRequest: gPull(pull) }; },
    markPullRequestReadyForReview: a => { const pull = pullWith(a.input.pullRequestId); pull.draft = false; touch(pull); return { pullRequest: gPull(pull) }; },
    convertPullRequestToDraft: a => { const pull = pullWith(a.input.pullRequestId); pull.draft = true; touch(pull); return { pullRequest: gPull(pull) }; },
    mergePullRequest: a => { const pull = pullWith(a.input.pullRequestId); merge(pull); return { pullRequest: gPull(pull) }; },
    addComment: a => { holding(a.input.subjectId); const row = [...state.issues, ...state.pulls].find(r => r.id === a.input.subjectId); return { commentEdge: { node: gComment(comment(row, a.input.body)) } }; },
    addSubIssue: a => { holding(a.input.issueId); const parent = state.issues.find(r => r.id === a.input.issueId), child = state.issues.find(r => r.id === a.input.subIssueId); if (child.parent) issueOf(child.parent).children = issueOf(child.parent).children.filter(n => n !== child.number); parent.children.push(child.number); child.parent = parent.number; touch(parent); return { issue: gIssue(parent), subIssue: gIssue(child) }; },
    removeSubIssue: a => { holding(a.input.issueId); const parent = state.issues.find(r => r.id === a.input.issueId), child = state.issues.find(r => r.id === a.input.subIssueId); parent.children = parent.children.filter(n => n !== child.number); child.parent = null; return { issue: gIssue(parent), subIssue: gIssue(child) }; },
  },
};
function graphql(query, variables = {}) {
  const errors = [];
  const { fragments, operation } = parse(query);
  const scope = { ...Object.fromEntries(Object.entries(operation.defaults).map(([k, v]) => [k, real(v)])), ...variables };
  function real(v) { if ("v" in v) return scope[v.v]; if (v.list) return v.list.map(real); if (v.object) return Object.fromEntries(Object.entries(v.object).map(([k, x]) => [k, real(x)])); return v.c; }
  const pick = (source, set, out = {}) => {
    for (const field of set) {
      const inner = field.spread ? fragments[field.spread] : field.on ? field : null;
      if (inner) { if (!source.__typename || inner.on === source.__typename || ["Node", "Actor", "RequestedReviewer", "Closer", "Comment"].includes(inner.on)) pick(source, inner.set, out); continue; }
      let value = source[field.name];
      if (value === undefined) { errors.push({ type: "undefinedField", path: [field.alias], message: `Field '${field.name}' doesn't exist on type '${source.__typename ?? "?"}'` }); continue; }
      if (typeof value === "function") value = value(Object.fromEntries(Object.entries(field.args).map(([k, v]) => [k, real(v)])));
      out[field.alias] = value == null || !field.set ? value ?? null : Array.isArray(value) ? value.map(row => row && pick(row, field.set)) : pick(value, field.set);
      if (value === null && ["issue", "pullRequest", "repository"].includes(field.name)) errors.push({ type: "NOT_FOUND", path: [field.alias], message: `Could not resolve to a ${field.name}.` });
    }
    return out;
  };
  const data = pick(roots[operation.kind], operation.set);
  return { data, ...(errors.length ? { errors } : {}) };
}

// ------------------------------------------------------------------ gh, served
const jsonFields = {
  issue: row => ({ ...restIssue(row), id: row.id, number: row.number, title: row.title, body: row.body, state: row.state, stateReason: row.stateReason ?? "", url: htmlUrl("issues", row.number), labels: row.labels.map(gLabel), author: actor, assignees: [], comments: row.comments.map(c => ({ ...gComment(c), id: c.id })), createdAt: row.createdAt, updatedAt: row.updatedAt, closedAt: row.closedAt, milestone: null }),
  pr: row => { const g = gPull(row); return { ...g, labels: row.labels.map(gLabel), comments: row.comments.map(gComment), reviews: [], latestReviews: [], reviewRequests: [], assignees: [], files: files(row), commits: [{ oid: row.headSha, messageHeadline: row.title, committedDate: row.updatedAt, authors: [actor] }], statusCheckRollup: [{ ...gCheck(row), workflowName: "CI" }], closingIssuesReferences: closing(row).map(i => ({ number: i.number, url: htmlUrl("issues", i.number) })), headRepository: { id: `R_${REPO}`, name: REPO, nameWithOwner: SLUG }, headRepositoryOwner: actor, reviewDecision: "", repository: undefined, baseRepository: undefined }; },
  repo: () => ({ ...gRepo(), issue: undefined, defaultBranchRef: { name: BASE }, owner: { login: OWNER }, visibility: "PRIVATE" }),
};
function remote(cwd) {
  try { return /[:/]([^/:]+\/[^/]+?)(?:\.git)?$/.exec(execFileSync("git", ["remote", "get-url", "origin"], { cwd, encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).trim())?.[1]; } catch { return undefined; }
}
function serveGh({ argv, stdin, cwd }) {
  const has = (...names) => argv.some(a => names.includes(a)), all = (...names) => argv.flatMap((a, i) => names.includes(a) ? [argv[i + 1]] : names.filter(n => a.startsWith(`${n}=`)).map(n => a.slice(n.length + 1)));
  const opt = (...names) => all(...names)[0], out = value => ({ stdout: `${typeof value === "string" ? value : JSON.stringify(value)}\n`, code: 0 }), fail = (stderr, code = 1) => ({ stderr: `${stderr}\n`, code });
  const [area, verb, target] = argv;
  // As `gh` does: the repository that is named, or the one of the folder.
  const named = area === "repo" && target && !target.startsWith("-") ? target : /^https:\/\/github\.com\/([^/]+\/[^/]+)\//.exec(target)?.[1];
  // gh takes OWNER/REPO, HOST/OWNER/REPO and the page's URL.
  const about = (opt("--repo", "-R") ?? named ?? remote(cwd))?.replace(/^(https:\/\/)?github\.com\//, "");
  const needed = ["issue", "pr", "repo", "label", "run"].includes(area) || argv.some(arg => arg.includes("{owner}/{repo}"));
  if (!about && needed) return fail("failed to run git: fatal: not a git repository (or any of the parent directories): .git");
  if (about && !enter(about)) return fail(`GraphQL: Could not resolve to a Repository with the name '${about}'. (repository)`);
  if (area === "--version") return out("gh version 2.80.0 (2025-09-23)");
  if (area === "auth" && verb === "token") return out("fixture-only");
  if (area === "auth" && verb === "status") return service.denied ? fail("You are not logged into any GitHub hosts. To log in, run: gh auth login") : { stdout: `github.com\n  ✓ Logged in to github.com account ${LOGIN} (keyring)\n  - Active account: true\n  - Token scopes: 'repo', 'workflow'\n`, code: 0 };
  if (area === "auth") return out("");
  if (service.offline) return fail("error connecting to api.github.com\ncheck your internet connection or https://githubstatus.com");
  if (service.denied) return fail("HTTP 401: Bad credentials (https://api.github.com/graphql)\nTry authenticating with:  gh auth login");
  if (service.limited) return fail("HTTP 403: API rate limit exceeded for user ID 1. (https://api.github.com/graphql)");
  const body = () => opt("--body", "-b") ?? (opt("--body-file", "-F") ? (opt("--body-file", "-F") === "-" ? stdin : fs.readFileSync(path.resolve(cwd, opt("--body-file", "-F")), "utf8")) : undefined);
  const chosen = (kind, row) => { const wanted = opt("--json").split(","), full = jsonFields[kind](row), missing = wanted.find(f => full[f] === undefined); if (missing) throw new Error(`Unknown JSON field: "${missing}"`); return Object.fromEntries(wanted.map(f => [f, full[f]])); };
  const show = value => { const jq = opt("--jq", "-q"); return jq ? jqLite(jq, value) : out(value); };
  function jqLite(filter, value) {
    try { return { stdout: execFileSync("jq", ["-r", filter], { input: JSON.stringify(value), encoding: "utf8" }), code: 0 }; } catch (error) { return fail(`jq: ${error.message}`); }
  }
  if (area === "api") {
    const skip = new Set(["-H", "--header", "-X", "--method", "-f", "--raw-field", "-F", "--field", "--input", "--jq", "-q", "--hostname", "--cache", "-t", "--template"]);
    let where = null; for (let i = 1; i < argv.length; i++) { if (skip.has(argv[i])) i++; else if (!argv[i].startsWith("-")) { where = argv[i]; break; } }
    const fields = {}; for (let i = 1; i < argv.length; i++) if (["-f", "--raw-field", "-F", "--field"].includes(argv[i])) { const raw = argv[i][1] === "f" || argv[i] === "--raw-field", [k, ...rest_] = argv[i + 1].split("="); let v = rest_.join("="); if (!raw) v = v === "@-" ? stdin : v === "null" ? null : v === "true" ? true : v === "false" ? false : /^-?\d+$/.test(v) ? Number(v) : v; if (k.endsWith("[]")) (fields[k.slice(0, -2)] ??= []).push(v); else fields[k] = v; }
    const given = opt("--input") ? JSON.parse(opt("--input") === "-" ? stdin : fs.readFileSync(path.resolve(cwd, opt("--input")), "utf8")) : fields;
    const method = opt("-X", "--method") ?? (Object.keys(fields).length || opt("--input") ? "POST" : "GET");
    let status = 200, answer;
    if (where === "graphql") { const { query, variables, ...rest_ } = given; answer = graphql(query, { ...rest_, ...variables }); }
    else {
      let url = where; if (method === "GET" && Object.keys(fields).length) url += (url.includes("?") ? "&" : "?") + new URLSearchParams(fields);
      const result = rest(method, url.replace(/^https:\/\/api\.github\.com/, ""), given);
      if (!result) { log("unsupported.jsonl", { argv }); return fail(`rehearsal GitHub does not know: ${argv.join(" ")}`, 64); }
      ({ status } = result); answer = result.body;
    }
    const head = has("--include", "-i") ? `HTTP/2.0 ${status} ${status < 300 ? "OK" : "Error"}\r\nContent-Type: application/json; charset=utf-8\r\nX-Ratelimit-Limit: 5000\r\nX-Ratelimit-Remaining: 4900\r\nX-Ratelimit-Reset: ${Math.floor(Date.now() / 1000) + 3600}\r\nX-Ratelimit-Resource: core\r\n\r\n` : "";
    if (answer?.errors) return { stdout: head + JSON.stringify(answer), stderr: `gh: ${answer.errors.map(e => e.message).join("\n")}\n`, code: 1 };
    if (status >= 400) return { stdout: head + JSON.stringify(answer), stderr: `gh: ${answer.message} (HTTP ${status})\n`, code: 1 };
    if (opt("--jq", "-q")) return show(answer);
    return { stdout: head + (answer === null ? "" : has("--slurp") ? JSON.stringify([answer]) : JSON.stringify(answer)), code: 0 };
  }
  if (area === "repo" && verb === "view") return has("--json") ? show(chosen("repo", null)) : out(SLUG);
  if (area === "label" && verb === "list") return show([...state.labels.keys()].map(gLabel));
  if (area === "label" && verb === "create") { label(target); return out(""); }
  if (area === "issue") {
    if (verb === "create") { const made = newIssue({ title: opt("--title", "-t"), body: body(), labels: all("--label", "-l").flatMap(l => l.split(",")) }); return out(htmlUrl("issues", made.number)); }
    if (verb === "list") { const which = (opt("--state", "-s") ?? "open").toUpperCase(), want = all("--label", "-l"); return show(ordered(state.issues.filter(r => (which === "ALL" || r.state === which) && want.every(l => r.labels.includes(l)))).slice(0, Number(opt("--limit", "-L") ?? 30)).map(r => chosen("issue", r))); }
    const row = issueOf(String(target).split("/").at(-1)); if (!row) return fail("GraphQL: Could not resolve to an issue or pull request with the number of " + target + ". (repository.issue)");
    if (verb === "view") return show(chosen("issue", row));
    if (verb === "comment") return out(restComment(comment(row, body())).html_url);
    if (verb === "close") { closeIssue(row, (opt("--reason", "-r") ?? "completed").replace(" ", "_")); return out(""); }
    if (verb === "reopen") { row.state = "OPEN"; row.closedAt = null; touch(row); return out(""); }
    if (verb === "edit") { if (opt("--title", "-t")) row.title = opt("--title", "-t"); if (body() !== undefined) row.body = body(); for (const l of all("--add-label").flatMap(l => l.split(","))) { label(l); if (!row.labels.includes(l)) row.labels.push(l); } for (const l of all("--remove-label").flatMap(l => l.split(","))) row.labels = row.labels.filter(x => x !== l); touch(row); return out(htmlUrl("issues", row.number)); }
  }
  if (area === "pr") {
    if (verb === "create") { const head = opt("--head", "-H") ?? execFileSync("git", ["branch", "--show-current"], { cwd, encoding: "utf8" }).trim(); if (state.pulls.some(p => p.head === head && p.state === "OPEN")) return fail(`a pull request for branch "${head}" already exists`); const made = newPull({ title: opt("--title", "-t"), body: body(), head, base: opt("--base", "-B") ?? BASE, draft: has("--draft", "-d"), labels: all("--label", "-l") }); return made ? out(htmlUrl("pull", made.number)) : fail("pull request create failed: GraphQL: Head sha can't be blank (createPullRequest)"); }
    if (verb === "list") { const which = (opt("--state", "-s") ?? "open").toUpperCase(), head = opt("--head", "-H"), base = opt("--base", "-B"); return show(ordered(state.pulls.filter(p => (which === "ALL" || p.state === which) && (!head || p.head === head) && (!base || p.base === base))).slice(0, Number(opt("--limit", "-L") ?? 30)).map(p => chosen("pr", p))); }
    const named = target && !target.startsWith("-") ? target : execFileSync("git", ["branch", "--show-current"], { cwd, encoding: "utf8" }).trim();
    const pull = pullOf(String(named).split("/").at(-1)) ?? [...state.pulls].reverse().find(p => p.head === named); if (!pull) return fail(`no pull requests found for branch "${named}"`);
    if (verb === "view") return has("--json") ? show(chosen("pr", pull)) : out(pull.title);
    if (verb === "diff") return { stdout: git("diff", ...(has("--name-only") ? ["--name-only"] : []), `${pull.baseSha}...${pull.headSha}`) + "\n", code: 0 };
    if (verb === "ready") { pull.draft = has("--undo"); touch(pull); return out(""); }
    if (verb === "comment") return out(restComment(comment(pull, body())).html_url);
    if (verb === "edit") { if (opt("--title", "-t")) pull.title = opt("--title", "-t"); if (body() !== undefined) pull.body = body(); if (opt("--base", "-B")) pull.base = opt("--base", "-B"); for (const l of all("--add-label")) if (!pull.labels.includes(l)) pull.labels.push(l); touch(pull); return out(htmlUrl("pull", pull.number)); }
    if (verb === "close") { Object.assign(pull, { state: "CLOSED", closedAt: iso() }); touch(pull); return out(""); }
    if (verb === "reopen") { Object.assign(pull, { state: "OPEN", closedAt: null }); touch(pull); return out(""); }
    if (verb === "checks") return has("--json") ? show([{ name: "build", state: checkOf(pull).conclusion || "PENDING", bucket: "pass", workflow: "CI", link: checkRun(pull).details_url }]) : out("build\tpass");
    if (verb === "merge") {
      if (has("--disable-auto")) { pull.autoMerge = null; return out(""); }
      const pinned = opt("--match-head-commit"); if (pinned && pinned !== pull.headSha) return fail("GraphQL: Head branch was modified. Review and try the merge again. (mergePullRequest)");
      if (has("--auto") && mergeState(pull) !== "CLEAN") { pull.autoMerge = { enabledAt: iso() }; return out(""); }
      if (mergeState(pull) !== "CLEAN") return fail("X Pull request is not mergeable: the base branch policy prohibits the merge.");
      merge(pull); return out("");
    }
  }
  if (area === "run" && verb === "list") return show([]);
  log("unsupported.jsonl", { argv });
  return fail(`rehearsal GitHub does not know: gh ${argv.join(" ")}`, 64);
}

// ---------------------------------------------------------------------- server
function serve() {
  const server = http.createServer(async (request, response) => {
    let text = ""; for await (const chunk of request) text += chunk;
    const payload = text ? JSON.parse(text) : {};
    const send = (status, body) => { response.writeHead(status, { "Content-Type": "application/json", "X-RateLimit-Limit": "5000", "X-RateLimit-Remaining": "4900", "X-RateLimit-Reset": String(Math.floor(Date.now() / 1000) + 3600), "X-RateLimit-Resource": "core" }); response.end(body === null ? "" : JSON.stringify(body)); };
    try {
      home();
      const about = /^\/__state(?:\/(.+))?$/.exec(request.url);
      if (about) {
        if (about[1] && !enter(`${OWNER}/${about[1]}`)) return send(404, { message: `no repository ${about[1]}` });
        if (request.method === "POST") { const { set = {}, issue, comment: said, check } = payload; for (const [name, value] of Object.entries(set)) (name in service ? service : state)[name] = value; if (issue) newIssue(issue); if (said) comment(thing(said.number), said.body); if (check) for (const pull of state.pulls) pull.checks[pull.headSha] = { ...checkOf(pull), conclusion: check }; }
        refresh();
        return send(200, { ...service, ...state, labels: [...state.labels.keys()], pulls: state.pulls.map(p => ({ ...p, mergeState: mergeState(p) })) });
      }
      for (const slug of repositories.keys()) { enter(slug); refresh(); }
      home();
      if (request.url === "/__gh") { let answer; try { answer = serveGh(payload); } catch (error) { answer = { stderr: `rehearsal gh: ${error.message}\n`, code: 1 }; log("unsupported.jsonl", { argv: payload.argv, error: error.message }); } log("gh.jsonl", { at: iso(), argv: payload.argv, code: answer.code, ...(answer.code ? { stderr: answer.stderr } : {}) }); return send(200, answer); }
      if (service.offline) return request.socket.destroy();
      if (service.denied) return send(401, { message: "Bad credentials" });
      if (service.limited) return send(403, { message: "API rate limit exceeded for user ID 1." });
      let answer;
      if (request.url === "/graphql") { const result = graphql(payload.query, payload.variables); answer = { status: 200, body: result }; if (result.errors) log("unsupported.jsonl", { query: payload.query, variables: payload.variables, errors: result.errors }); }
      else answer = rest(request.method, request.url, payload);
      if (!answer) { log("unsupported.jsonl", { method: request.method, url: request.url, payload }); answer = { status: 501, body: { message: "rehearsal GitHub does not know this request" } }; }
      log("http.jsonl", { at: iso(), method: request.method, url: request.url, status: answer.status });
      return send(answer.status, answer.body);
    } catch (error) { log("unsupported.jsonl", { url: request.url, error: String(error.stack) }); return send(500, { message: String(error) }); }
  });
  server.listen(0, "127.0.0.1", () => { fs.writeFileSync(`${URL_FILE}.tmp`, `http://127.0.0.1:${server.address().port}`); fs.renameSync(`${URL_FILE}.tmp`, URL_FILE); });
  process.once("SIGTERM", () => process.exit(0));
}
