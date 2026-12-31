import { seedFixturePm } from "./pm-state.cjs";
import { spawn, spawnSync, type ChildProcess } from "node:child_process";
import { setTimeout as delay } from "node:timers/promises";
import { createServer } from "node:http";
import { existsSync } from "node:fs";
import { createHash, randomUUID } from "node:crypto";
import { mkdir, readFile, readdir, realpath, rename, writeFile } from "node:fs/promises";
import { dirname, isAbsolute, join } from "node:path";
import type { TestInfo } from "@playwright/test";
import { startExactRelaunchFixture, writeFixtureNodeCommand, type ExactRelaunchSetup } from "./exact-relaunch";

/** The reporter cuts a text attachment to 300 characters, so a failed test
 * prints the state its fixture left, whole, in the job log. */
export async function printFixtureState(info: TestInfo) {
  if (info.status === info.expectedStatus) return;
  for (const { name, body, path } of info.attachments) {
    if (!/^fixture-(?:monitor-state|daemon-stderr|gui-\d+-log)$/.test(name)) continue;
    const text = body?.toString() ?? (path ? await readFile(path, "utf8").catch(error => String(error)) : "");
    console.log(`[${info.project.name}] ${name}\n${text.slice(-30_000)}`);
  }
}

/** Real monitor, claims, materialization and PTY; GitHub and provider are local recorders. */
export async function startIssueQueueLaunchFixture(info: TestInfo, options: {
  page?: ExactRelaunchSetup["page"];
  issueNumber?: number;
  additionalIssueNumbers?: number[];
  initialBodies?: Record<number, string>;
  initialComments?: Record<number, { body: string; updated_at: string }[]>;
  monitorPreferences?: Record<string, unknown>;
  targetIssueNumber?: 44; switching?: boolean; positive?: boolean; terminalConvergence?: boolean; autonomousMode?: boolean;
  switchResumeCondition?: NonNullable<ExactRelaunchSetup["switching"]>["resumeCondition"];
  targetRefreshGate?: boolean;
  /** Issue #7451: a second repository and Host under the same HOME. */
  secondProject?: { issueNumbers: number[] };
  prepare?: ExactRelaunchSetup["prepare"];
  restoreDiagnostics?: ExactRelaunchSetup["restoreDiagnostics"];
} = {}) {
  const windows = process.platform === "win32";
  const comments: { id: number; body: string; updated_at: string }[] = [];
  const requests: { method: string; url: string }[] = [];
  const issue = {
    repo: "queue",
    number: options.issueNumber ?? 43, title: "Queue launch fixture", state: "OPEN",
    body: "## Acceptance Criteria\n- [ ] AC-1: Record the provider handoff.",
    labels: [{ name: "bug" }, { name: "auto-improve" }],
    url: `https://github.com/fixture/queue/issues/${options.issueNumber ?? 43}`,
    updatedAt: new Date().toISOString(),
  };
  const issues = [issue, ...(options.targetIssueNumber ? [{ ...issue, number: options.targetIssueNumber,
    title: "Next planned switch fixture", url: `https://github.com/fixture/queue/issues/${options.targetIssueNumber}` }] : []),
    ...(options.additionalIssueNumbers ?? []).map(number => ({ ...issue, number,
      title: `Queue refill fixture ${number}`, url: `https://github.com/fixture/queue/issues/${number}` })),
    ...(options.secondProject?.issueNumbers ?? []).map(number => ({ ...issue, repo: "queue-b", number,
      title: `Second project fixture ${number}`, url: `https://github.com/fixture/queue-b/issues/${number}` }))];
  if (new Set(issues.map(value => value.number)).size !== issues.length) throw new Error("Fixture Issue numbers must be unique across repositories");
  const repositoryOf = (text: string) => /(?:^|\/)repos\/fixture\/queue-b\//.test(text) ? "queue-b" : "queue";
  for (const [number, body] of Object.entries(options.initialBodies ?? {})) {
    const selected = issues.find(value => value.number === Number(number));
    if (!selected) throw new Error(`Initial body references unknown Issue ${number}`);
    selected.body = body;
  }
  const issueComments = new Map(issues.map(value => [value.number, value.number === issue.number ? comments : [] as typeof comments]));
  let nextCommentId = 1;
  for (const [number, initial] of Object.entries(options.initialComments ?? {})) {
    const selected = issueComments.get(Number(number));
    if (!selected) throw new Error(`Initial comments reference unknown Issue ${number}`);
    selected.push(...initial.map(comment => ({ ...comment, id: nextCommentId++ })));
  }
  const restIssue = (value: typeof issue) => ({ ...value, state: value.state.toLowerCase(), html_url: value.url,
    updated_at: value.updatedAt, user: { login: "fixture" } });
  const server = createServer(async (request, response) => {
    requests.push({ method: request.method || "", url: request.url || "" });
    let body = "";
    for await (const chunk of request) body += chunk;
    const payload = body ? JSON.parse(body) : {};
    let result: unknown;
    if (request.url === "/graphql" && request.method === "POST") {
      const number = Number(payload.variables?.number ?? /issue\s*\(\s*number:\s*(\d+)/.exec(payload.query || "")?.[1] ?? issue.number);
      const selected = issues.find(value => value.number === number);
      if (!selected) { response.writeHead(404); response.end("{}"); return; }
      result = { data: { repository: { issue: { ...selected,
        labels: { nodes: selected.labels },
        comments: { nodes: issueComments.get(number)!.map(comment => ({ databaseId: comment.id,
          body: comment.body, updatedAt: comment.updated_at })),
          pageInfo: { hasNextPage: false, endCursor: null } },
        timelineItems: { nodes: [], pageInfo: { hasNextPage: false, endCursor: null } },
      } } } };
    } else if (/^\/repos\/fixture\/queue(?:-b)?\/issues\/\d+\/comments$/.test(request.url || "") && request.method === "POST") {
      const number = Number(request.url!.split("/").at(-2));
      const selected = issueComments.get(number);
      if (!selected) { response.writeHead(404); response.end("{}"); return; }
      const comment = { id: nextCommentId++, body: payload.body, updated_at: new Date().toISOString() };
      selected.push(comment);
      result = comment;
    } else if (/^\/repos\/fixture\/queue(?:-b)?\/issues\/comments\/\d+$/.test(request.url || "") && request.method === "PATCH") {
      const comment = [...issueComments.values()].flat().find(entry => entry.id === Number(request.url!.split("/").at(-1)));
      if (!comment) { response.writeHead(404); response.end("{}"); return; }
      comment.body = payload.body;
      comment.updated_at = new Date().toISOString();
      result = comment;
    } else if (options.terminalConvergence && request.method === "PATCH"
      && /^\/repos\/fixture\/queue(?:-b)?\/issues\/\d+$/.test(request.url || "")) {
      const selected = issues.find(value => value.number === Number(request.url!.split("/").at(-1)));
      if (!selected) { response.writeHead(404); response.end("{}"); return; }
      selected.state = String(payload.state).toUpperCase();
      selected.updatedAt = new Date().toISOString();
      result = restIssue(selected);
    } else if (options.terminalConvergence && request.method === "DELETE"
      && /^\/repos\/fixture\/queue(?:-b)?\/issues\/\d+\/labels\//.test(request.url || "")) {
      const parts = request.url!.split("/");
      const selected = issues.find(value => value.number === Number(parts[5]));
      if (!selected) { response.writeHead(404); response.end("{}"); return; }
      selected.labels = selected.labels.filter(label => label.name !== decodeURIComponent(parts[7]));
      selected.updatedAt = new Date().toISOString();
      result = selected.labels;
    } else if (request.method === "GET" && /^\/repos\/fixture\/queue(?:-b)?\/issues(?:\?|$)/.test(request.url || "")) {
      const url = request.url ?? "";
      result = issues.filter(value => value.repo === repositoryOf(url)
        && (!options.switchResumeCondition || !url.includes("state=open") || value.state === "OPEN")).map(restIssue);
    } else if (request.method === "GET" && /^\/repos\/fixture\/queue(?:-b)?\/issues\/\d+(?:\?|$)/.test(request.url || "")) {
      const number = Number(request.url!.split("/").at(-1)!.split("?")[0]);
      const selected = issues.find(value => value.number === number);
      if (!selected) { response.writeHead(404); response.end("{}"); return; }
      result = restIssue(selected);
    } else if (request.method === "GET" && /^\/repos\/fixture\/queue(?:-b)?\/issues\/\d+\/comments(?:\?|$)/.test(request.url || "")) {
      const number = Number(request.url!.split("/").at(-2));
      result = (issueComments.get(number) || []).map(comment => ({ ...comment, user: { login: "fixture" }, created_at: comment.updated_at }));
    } else {
      response.writeHead(500); response.end(JSON.stringify({ message: "Unimplemented fixture request" })); return;
    }
    response.writeHead(200, { "Content-Type": "application/json" });
    response.end(JSON.stringify(result));
  });
  await new Promise<void>(resolve => server.listen(0, "127.0.0.1", resolve));
  const address = server.address();
  if (!address || typeof address === "string") throw new Error("Missing fixture server address");
  const endpoint = `http://127.0.0.1:${address.port}`;
  let auditEnv: NodeJS.ProcessEnv;
  let checkoutGwtd = "";
  let stableHook = "";
  let projectLogs = "";
  let projectState = "";
  let remotePath = "";
  let realGitPath = "";
  const hookAudits: unknown[] = [];
  function auditHooks(cwd: string, repair: boolean, env = auditEnv): { status: string; issues: string[] } {
    const operation = repair ? "hook.doctor" : "hook.health";
    const result = spawnSync(checkoutGwtd, [], { cwd, env, encoding: "utf8", timeout: 30_000, windowsHide: true,
      input: JSON.stringify({ schema_version: 1, operation, params: {
        ...(repair ? { repair: true } : {}), expected_hook_bin: stableHook,
        runtime_state_path: join(env.HOME!, ".gwt", "fixture-missing-runtime-state.json"),
      } }),
    });
    if (result.status !== 0) throw new Error(`${operation} failed: ${result.stdout} ${result.stderr}`);
    const envelope = JSON.parse(result.stdout);
    if (!envelope.ok) throw new Error(`${operation} refused: ${result.stdout}`);
    const output = typeof envelope.output === "string" ? JSON.parse(envelope.output) : envelope.output;
    const health = repair ? output.health : output;
    hookAudits.push({ operation, cwd, health });
    if (repair) {
      const registered = spawnSync(checkoutGwtd, [], { cwd, env, encoding: "utf8", timeout: 30_000, windowsHide: true,
        input: JSON.stringify({ schema_version: 1, operation: "hook.register_codex_managed_hook_trust", params: {
          project_root: cwd, codex_config: join(env.HOME!, ".codex/config.toml"), codex_hook_discovery: "both",
        } }),
      });
      if (registered.status !== 0 || !JSON.parse(registered.stdout).ok) throw new Error(`Fixture hook trust registration failed: ${registered.stderr}`);
      return auditHooks(cwd, false, env);
    }
    const issues = (health.issues ?? []).filter((issue: string) => !issue.startsWith("managed hook failure:") || !issue.includes("state=fail-open"));
    if (issues.length || (!repair && health.status === "inactive")) throw new Error(`Hook audit failed: ${JSON.stringify(health)}`);
    return health;
  }
  let daemon: ChildProcess | undefined;
  let secondDaemon: ChildProcess | undefined;
  let secondProject = "", secondEnv: NodeJS.ProcessEnv = {}, secondKey = "", secondState = "";
  // This fixture starts its daemons itself, so their stderr reaches no log file.
  const daemonRecords: { child: ChildProcess; second: boolean; stderr: string }[] = [];
  async function stopDaemon() {
    try { await stopOwnedDaemon(secondDaemon); }
    finally {
      try { await stopOwnedDaemon(daemon); }
      finally {
        const records = daemonRecords.splice(0);
        if (options.restoreDiagnostics && records.length) await info.attach("fixture-daemon-stderr", {
          body: JSON.stringify(records.map(({ child, second, stderr }) => ({ project: second ? "second" : "first",
            pid: child.pid, exit_code: child.exitCode, signal: child.signalCode, stderr })), null, 2),
          contentType: "application/json" });
      }
    }
  }
  async function stopOwnedDaemon(daemon: ChildProcess | undefined) {
    if (daemon && daemon.exitCode === null && daemon.signalCode === null) {
      daemon.kill("SIGTERM");
      const until = Date.now() + 5_000;
      while (daemon.exitCode === null && daemon.signalCode === null && Date.now() < until) await delay(100);
      if (daemon.exitCode === null && daemon.signalCode === null) daemon.kill("SIGKILL");
      const forcedUntil = Date.now() + 5_000;
      while (daemon.exitCode === null && daemon.signalCode === null && Date.now() < forcedUntil) await delay(100);
      if (daemon.exitCode === null && daemon.signalCode === null) throw new Error(`Owned fixture daemon ${daemon.pid} remained after shutdown`);
    }
  }
  async function startDaemon(project: string, env: NodeJS.ProcessEnv, second = false) {
    const daemon = spawn(checkoutGwtd, [], { cwd: project, env, windowsHide: true, stdio: ["pipe", "ignore", "pipe"] });
    if (second) secondDaemon = daemon; else assignDaemon(daemon);
    const record = { child: daemon, second, stderr: "" };
    daemonRecords.push(record);
    daemon.stderr?.on("data", chunk => { record.stderr += chunk; });
    daemon.stdin?.end(JSON.stringify({ schema_version: 1, operation: "daemon.start", params: {} }) + "\n");
    const until = Date.now() + 30_000;
    while (Date.now() < until) {
      if (daemon.exitCode !== null || daemon.signalCode !== null) throw new Error(`Fixture daemon exited: ${record.stderr}`);
      const status = spawnSync(checkoutGwtd, [], { cwd: project, env, encoding: "utf8", timeout: 5_000, windowsHide: true,
        input: JSON.stringify({ schema_version: 1, operation: "daemon.status", params: {} }) });
      if (status.status === 0 && status.stdout.includes(String(daemon.pid))) return;
      await delay(100);
    }
    throw new Error(`Fixture daemon readiness timed out: ${record.stderr}`);
  }
  function assignDaemon(started: ChildProcess) { daemon = started; }
  let fixture;
  try {
    fixture = await startExactRelaunchFixture(info, {
      page: options.page,
      restoreDiagnostics: options.restoreDiagnostics,
      terminalConvergence: options.terminalConvergence,
      freshNativeIds: !!options.switching || !!options.terminalConvergence,
      switching: options.switching ? { sourceIssueNumber: issue.number,
        positive: !!options.positive, resumeCondition: options.switchResumeCondition } : undefined,
      monitorPreferences: {
        enabled: true, autonomous_mode: options.autonomousMode ?? false, auto_close_merged_issues: false,
        auto_apply_updates: false,
        launch_profile: { agent_id: "codex", version: "installed", runtime_target: "Host", skip_permissions: true },
        ...options.monitorPreferences,
      },
      async beforeStart({ home, project, env, preferences }) {
        if (options.terminalConvergence)
          await writeFile(join(home, ".gwt/config.toml"), "[agent]\nterminal_close_grace_secs = 1\n");
        projectState = preferences;
        projectLogs = join(preferences, "..", "logs");
        if (options.switchResumeCondition) {
          seedFixturePm(preferences, { launch_profile: { agent_id: "codex" } });
        }
        if (options.secondProject) {
          // The second Host reads the same HOME; only its project root differs.
          secondEnv = { ...env, GWT_PROJECT_ROOT: secondProject };
          const status = spawnSync(checkoutGwtd, [], { cwd: secondProject, env: secondEnv, encoding: "utf8", timeout: 30_000, windowsHide: true,
            input: JSON.stringify({ schema_version: 1, operation: "issue.monitor.status", params: {} }) });
          const envelope = status.status === 0 ? JSON.parse(status.stdout) : null;
          secondKey = envelope?.ok ? envelope.project_store?.hash : "";
          if (!/^[a-zA-Z0-9_-]+$/.test(secondKey) || preferences.includes(secondKey))
            throw new Error(`Second project needs its own project store: ${status.stdout} ${status.stderr}`);
          secondState = join(home, ".gwt", "projects", secondKey, "project-state");
          await mkdir(secondState, { recursive: true });
          seedFixturePm(secondState);
          await writeFile(join(secondState, "issue-monitor.json"),
            await readFile(join(preferences, "issue-monitor.json")));
          await writeFile(join(home, ".gwt/session.json"), JSON.stringify({ tabs: [
            { id: "exact-relaunch", title: "exact-relaunch", project_root: project, kind: "git" },
            { id: "second-project", title: "second-project", project_root: secondProject, kind: "git" },
          ], active_tab_id: "exact-relaunch", recent_projects: [] }));
        }
        await startDaemon(project, env);
        if (options.secondProject) await startDaemon(secondProject, secondEnv, true);
      },
      async prepare({ home, bin, project, env }) {
        auditEnv = env;
        checkoutGwtd = join(bin, windows ? "gwtd.exe" : "gwtd");
        const disposable = /(^|[/\\])target[/\\](?:[^/\\]+[/\\])*(?:debug|release)[/\\]gwtd(?:\.exe)?(?:[^a-z0-9_.-]|$)/i;
        stableHook = process.env.GWT_HOOK_BIN || "";
        if (disposable.test(stableHook) || (stableHook && stableHook !== "gwtd" && (!isAbsolute(stableHook) || !existsSync(stableHook)))) stableHook = "";
        if (!stableHook) {
          delete env.GWT_HOOK_BIN;
          const resolved = spawnSync(checkoutGwtd, [], { cwd: project, env, encoding: "utf8", timeout: 30_000, windowsHide: true,
            input: JSON.stringify({ schema_version: 1, operation: "hook.doctor", params: {} }),
          });
          if (resolved.error) throw resolved.error;
          const envelope = resolved.stdout.trim() ? JSON.parse(resolved.stdout) : null;
          if (resolved.status !== 0 || !envelope?.ok) throw new Error(`Fixture hook fallback resolution failed: ${resolved.stderr}`);
          const output = typeof envelope.output === "string" ? JSON.parse(envelope.output) : envelope.output;
          stableHook = output.managed_hook_bin;
        }
        if (!stableHook || disposable.test(stableHook)) throw new Error("No stable managed-hook fallback resolved");
        env.GWT_HOOK_BIN = stableHook;
        const foundGit = spawnSync(windows ? "where.exe" : "which", ["git"], { encoding: "utf8", windowsHide: true });
        if (foundGit.error) throw foundGit.error;
        const realGit = foundGit.stdout.split(/\r?\n/).find(path => path && (!windows || /\.exe$/i.test(path)));
        if (!realGit) throw new Error("No native Git executable found for the fixture");
        realGitPath = realGit;
        const git = (...args: string[]) => {
          const result = spawnSync(realGit, args, { cwd: project, env, encoding: "utf8", windowsHide: true });
          if (result.status !== 0) throw new Error(`Fixture git failed: ${result.stderr}`);
        };
        const remote = join(home, "origin.git");
        remotePath = remote;
        if (options.terminalConvergence) {
          // Match this repository's treatment of generated local hook config.
          await writeFile(join(project, ".gitignore"), "/.codex/hooks.json\n");
          git("add", "--", ".gitignore");
          git("-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid",
            "commit", "-qm", "test: ignore generated local hook config");
        }
        git("init", "--bare", "-q", remote);
        git("remote", "add", "origin", remote);
        git("push", "-q", "-u", "origin", "main");
        git("--git-dir", remote, "symbolic-ref", "HEAD", "refs/heads/main");
        git("symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/main");
        const gitWrapper = `#!${process.execPath}\nconst cp=require('node:child_process');\nconst a=process.argv.slice(2);\nif(a.slice(-3).join(' ')==='remote get-url origin'){const o=cp.spawnSync(${JSON.stringify(realGit)},['config','--get','remote.origin.url'],{encoding:'utf8',windowsHide:true}).stdout||'';console.log(/origin-b\\.git\\s*$/.test(o)?'https://github.com/fixture/queue-b.git':'https://github.com/fixture/queue.git');process.exit(0);}\nconst r=cp.spawnSync(${JSON.stringify(realGit)},a,{stdio:'inherit',windowsHide:true});process.exit(r.status??1);\n`;
        await writeFixtureNodeCommand(bin, "git", gitWrapper, true);
        await writeFile(join(home, ".codex", "auth.json"), JSON.stringify({ OPENAI_API_KEY: "fixture-only" }));
        const ghLog = join(home, "gh-argv.jsonl");
        await writeFile(ghLog, "");
        const gh = `#!${process.execPath}
const fs=require('node:fs');const a=process.argv.slice(2);const text=a.join(' ');
fs.appendFileSync(${JSON.stringify(ghLog)},JSON.stringify(a)+'\\n');
const issueFile=${JSON.stringify(join(home, "fixture-issues.json"))};
const issues=fs.existsSync(issueFile)?JSON.parse(fs.readFileSync(issueFile,'utf8')):${JSON.stringify(issues)};
const selected=issues.find(issue=>issue.number===Number(a[2]))||issues[0];
if(a[0]==='--version'){console.log('gh version 2.80.0');process.exit(0);}
if(a[0]==='auth'){if(a[1]==='token')console.log('fixture-only');process.exit(0);}
if(a.includes('--include'))process.stdout.write('HTTP/2.0 200 OK\\r\\n\\r\\n');
if(a[0]==='api' && text.includes('/issues?')){const repo=text.includes('repos/fixture/queue-b/')?'queue-b':'queue';console.log(JSON.stringify(/[?&]page=1(?:&| |$)/.test(text)?issues.filter(issue=>issue.repo===repo${options.switchResumeCondition ? "&&(!text.includes('state=open')||issue.state==='OPEN')" : ""}):[]));process.exit(0);}
if(a[0]==='api' && text.includes('/pulls?')){console.log('[]');process.exit(0);}
if(a[0]==='issue'&&a[1]==='view'){
${options.targetRefreshGate ? `
  const gate=${JSON.stringify(join(home, "target-refresh"))};
  let held=false;
  if(a[2]==='44') {
    try {fs.renameSync(gate+'.armed',gate+'.claimed');held=true;}
    catch(error) {if(error.code!=='ENOENT')throw error;}
  }
  if(held) {
    fs.writeFileSync(gate+'.waiting.tmp',JSON.stringify({pid:process.pid,parent:process.ppid,cwd:process.cwd(),argv:a}));
    fs.renameSync(gate+'.waiting.tmp',gate+'.waiting');
    const until=Date.now()+30000;
    while(!fs.existsSync(gate+'.release')) {
      if(Date.now()>=until)throw new Error('Target refresh gate was not released');
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)),0,0,100);
    }
  }
` : ""}
  console.log(JSON.stringify({...selected,comments:[]}));
${options.targetRefreshGate ? `if(held)fs.writeFileSync(gate+'.returned','');` : ""}
  process.exit(0);
}
if(a[0]==='api'&&a[1]==='graphql'){
  // The working-set reader needs an explicit empty timeline per requested Issue.
  // An omitted alias means that GitHub did not answer for that Issue.
  const timeline={timelineItems:{nodes:[],pageInfo:{hasNextPage:false,endCursor:null}}};
  const repository={};
  for(const issue of issues){
    const alias='i'+issue.number;
    if(text.includes(alias+': issue(number: '+issue.number+')'))repository[alias]=timeline;
  }
  if(!Object.keys(repository).length)repository.issue=timeline;
  console.log(JSON.stringify({data:{repository}}));
  process.exit(0);
}
if(a[0]==='api'&&issues.some(issue=>a.includes('repos/fixture/'+issue.repo+'/branches/main/protection'))){
  console.log(JSON.stringify({required_status_checks:{contexts:['fixture-check']},allow_force_pushes:{enabled:false}}));
  process.exit(0);
}
if(a[0]==='pr'&&a[1]==='list'){console.log('[]');process.exit(0);}
console.error('Unimplemented fixture gh: '+text);process.exit(64);
`;
        const ghCommand = await writeFixtureNodeCommand(bin, "gh", gh, true);
        Object.assign(env, {
          ...(options.terminalConvergence ? { GWT_GITHUB_REPO: "fixture/queue" } : {}),
          RUST_LOG: "info",
          GWT_OWNER_GITHUB_TEST_MODE: "loopback-v1",
          GWT_OWNER_GITHUB_REST_BASE: endpoint,
          GWT_OWNER_GITHUB_GRAPHQL_URL: `${endpoint}/graphql`,
          GWT_OWNER_GITHUB_TOKEN: "fixture-only",
          GWT_TEST_GH: ghCommand,
        });
        await mkdir(join(project, ".codex"), { recursive: true });
        await writeFile(join(project, ".codex/hooks.json"), "{}");
        auditHooks(project, true);
        if (options.secondProject) {
          // A sibling directory keeps the second project's worktrees apart.
          secondProject = join(home, "second", "project");
          await mkdir(secondProject, { recursive: true });
          const secondGit = (...args: string[]) => {
            const result = spawnSync(realGit, args, { cwd: secondProject, env, encoding: "utf8", windowsHide: true });
            if (result.status !== 0) throw new Error(`Second project git failed: ${result.stderr}`);
          };
          const secondRemote = join(home, "origin-b.git");
          secondGit("init", "-q", "-b", "main");
          secondGit("-c", "user.name=gwt", "-c", "user.email=gwt@example.invalid",
            "commit", "-q", "--allow-empty", "-m", "second project fixture");
          secondGit("init", "--bare", "-q", secondRemote);
          secondGit("remote", "add", "origin", secondRemote);
          secondGit("push", "-q", "-u", "origin", "main");
          secondGit("--git-dir", secondRemote, "symbolic-ref", "HEAD", "refs/heads/main");
          secondGit("symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/main");
          await mkdir(join(secondProject, ".codex"), { recursive: true });
          await writeFile(join(secondProject, ".codex/hooks.json"), "{}");
          auditHooks(secondProject, true, { ...env, GWT_PROJECT_ROOT: secondProject });
        }
        await options.prepare?.({ home, bin, project, env });
      },
    });
  } catch (error) {
    try { await stopDaemon(); }
    finally { await new Promise<void>(resolve => server.close(() => resolve())); }
    throw error;
  }
  const active = fixture;
  const workItems = async () => JSON.parse(await readFile(join(projectState, "works.json"), "utf8"));
  function eventShardPath(cwd: string, eventId: string) {
    const digest = createHash("sha256").update(eventId).digest("hex");
    return join(cwd, ".gwt", "work", "events", digest.slice(0, 2), `${digest}.jsonl`);
  }
  function stagedDiff(cwd: string) {
    const result = spawnSync("git", ["diff", "--cached", "--binary"], { cwd, env: auditEnv, windowsHide: true });
    if (result.status !== 0) throw new Error("Fixture staged diff failed");
    return result.stdout;
  }
  async function seedActiveOrphan(cwd: string, sessionId: string) {
    // Pause only the owned GUI; retain the loopback service and daemon for
    // restart. No Session, ECR, capability or home projection is fabricated.
    await active.stop();
    const worktree = await realpath(cwd);
    const candidates = (await workItems()).work_items.filter((work: any) =>
      work.events.some((event: any) => event.kind === "start" && event.agent_session_id === sessionId));
    if (candidates.length !== 1 || candidates[0].status_category !== "done") {
      throw new Error("Fixture requires one authenticated terminal predecessor");
    }
    const predecessor = candidates[0];
    const start = predecessor.events.find((event: any) => event.kind === "start" && event.agent_session_id === sessionId);
    if (start.owner !== `Issue #${issue.number}` || !start.execution_container?.branch
      || await realpath(start.execution_container.worktree_path) !== worktree) {
      throw new Error("Fixture predecessor has no exact owner/container proof");
    }
    const successorId = `work-successor-${createHash("sha256").update(predecessor.id).digest("hex")}`;
    const orphan = { ...start, id: randomUUID(), work_item_id: successorId,
      agent_session_id: `fixture-departed-orphan-${randomUUID()}`, related_work_item_id: null,
      execution_container: { ...start.execution_container, worktree_path: worktree }, updated_at: new Date().toISOString() };
    const shard = eventShardPath(worktree, orphan.id);
    await mkdir(dirname(shard), { recursive: true });
    await writeFile(shard, `${JSON.stringify(orphan)}\n`, { flag: "wx" });
    const stagedPath = "retained-staged-source.txt";
    await writeFile(join(worktree, stagedPath), "Active orphan recovery must retain these staged bytes.\n");
    const staged = spawnSync("git", ["add", "--", stagedPath], { cwd: worktree, env: auditEnv, windowsHide: true });
    if (staged.status !== 0) throw new Error("Fixture stage failed");
    return { predecessorId: predecessor.id, successorId, orphan, worktree,
      branch: start.execution_container.branch, stagedDiff: stagedDiff(worktree) };
  }
  function readOperation(operation: "execution.status" | "perf.startup", cwd: string, exact = false) {
    const result = spawnSync(checkoutGwtd, [], { cwd, env: auditEnv, encoding: "utf8", timeout: 30_000, windowsHide: true,
      input: JSON.stringify({ schema_version: 1, operation,
        params: operation === "execution.status" && !exact ? { issue: issue.number } : {} }),
    });
    if (result.status !== 0) throw new Error(`Fixture ${operation} failed`);
    const envelope = JSON.parse(result.stdout);
    if (!envelope.ok) throw new Error(`Fixture ${operation} refused`);
    return typeof envelope.output === "string" ? JSON.parse(envelope.output) : envelope.output;
  }
  function scheduleOperation(
    operation: "issue.monitor.schedule.read" | "issue.monitor.schedule.reassign" | "issue.monitor.requeue" | "issue.monitor.launch_now"
      | "issue.monitor.config.set" | "issue.monitor.status" | "issue.monitor.profiles.set" | "issue.monitor.stop" | "issue.monitor.failover",
    params: Record<string, unknown> = {},
    projectRoot = active.project,
  ) {
    const result = spawnSync(checkoutGwtd, [], { cwd: projectRoot, env: auditEnv, encoding: "utf8", timeout: 30_000, windowsHide: true,
      input: JSON.stringify({ schema_version: 1, operation, params: { ...params, project_root: projectRoot } }),
    });
    if (result.error) throw result.error;
    if (!result.stdout.trim()) throw new Error(`Fixture ${operation} returned no envelope: ${result.stderr}`);
    return JSON.parse(result.stdout);
  }
  /** The loopback GitHub service runs on this worker, so an operation that reads it must not block the worker. */
  async function operationAsync(operation: string, params: Record<string, unknown> = {}, projectRoot = active.project) {
    const child = spawn(checkoutGwtd, [], { cwd: projectRoot, windowsHide: true,
      env: projectRoot === secondProject ? secondEnv : auditEnv });
    let stdout = "", stderr = "", timedOut = false;
    child.stdout.on("data", data => { stdout += data; });
    child.stderr.on("data", data => { stderr += data; });
    const timer = setTimeout(() => { timedOut = true; child.kill(); }, 60_000);
    try {
      child.stdin.end(JSON.stringify({ schema_version: 1, operation, params: { ...params, project_root: projectRoot } }));
      await new Promise<number | null>((resolve, reject) => { child.once("error", reject); child.once("close", resolve); });
    } finally { clearTimeout(timer); }
    if (timedOut || !stdout.trim()) throw new Error(`Fixture ${operation} returned no envelope: ${stderr}`);
    return JSON.parse(stdout);
  }
  /** Issue #7662: why a queued Issue did not launch, for `printFixtureState`. */
  async function attachMonitorState() {
    const lines: string[] = [];
    try {
      const { output } = await Promise.race([operationAsync("issue.monitor.status"),
        delay(10_000).then(() => { throw new Error("no answer in 10 s"); })]);
      const status = typeof output === "string" ? JSON.parse(output) : output;
      lines.push(JSON.stringify({ ...status, inbox: status.inbox?.map(({ issue_number, state, exclusion_reason,
        retry_not_before, error_message }: any) => ({ issue_number, state, exclusion_reason, retry_not_before, error_message })) }).slice(0, 6_000));
    } catch (error) { lines.push(`issue.monitor.status failed: ${error}`); }
    const launches: string[] = [], events: string[] = [];
    for await (const row of logRows()) {
      const text = JSON.stringify(row);
      if (/gwt\.launch/.test(text)) launches.push(text.slice(0, 400));
      else if (/"level":"(?:WARN|ERROR)"|Issues (?:control|scan|admission)|scan/i.test(text)) events.push(text.slice(0, 400));
    }
    // Scans go on while a launch hangs, and must not push its phases out.
    lines.push(...[...launches.sort().slice(-60), ...events.sort().slice(-60)].sort());
    await info.attach("fixture-monitor-state", { body: lines.join("\n"), contentType: "text/plain" });
  }
  async function closeIssue() {
    if (!options.terminalConvergence) throw new Error("Closing requires the isolated terminal fixture");
    // The loopback HTTP server runs on this worker. A synchronous child would
    // prevent it answering the canonical client's requests.
    const child = spawn(checkoutGwtd, [], {
      cwd: active.project, env: auditEnv, windowsHide: true,
    });
    let stdout = "", stderr = "", timedOut = false;
    child.stdout.on("data", data => { stdout += data; });
    child.stderr.on("data", data => { stderr += data; });
    const timer = setTimeout(() => { timedOut = true; child.kill(); }, 45_000);
    let code;
    try {
      child.stdin.end(JSON.stringify({ schema_version: 1, operation: "issue.close",
        params: { number: issue.number, reason: "completed" } }));
      code = await new Promise<number | null>((resolve, reject) => {
        child.once("error", reject);
        child.once("close", resolve);
      });
    } finally { clearTimeout(timer); }
    if (timedOut || code !== 0) throw new Error("Fixture issue.close failed: " + stdout + stderr);
    return JSON.parse(stdout);
  }
  async function* logRows() {
    for (const directory of [join(active.home, ".gwt", "logs"), projectLogs]) {
      for (const file of await readdir(directory).catch(() => [])) {
        if (!/\.log(?:\.|$)/.test(file)) continue;
        for (const line of (await readFile(join(directory, file), "utf8")).split("\n")) {
          let row;
          try { row = JSON.parse(line); } catch { continue; } // Retry an incomplete final write.
          yield row;
        }
      }
    }
  }
  async function restoreSummary(since: string) {
    for await (const row of logRows()) {
      if (row.target === "gwt.restore.admission" && row.fields?.scope === "startup restore"
        && row.fields.message === "session restore admission summary"
        && Date.parse(row.timestamp) >= Date.parse(since)) return row.fields;
    }
    return null;
  }
  // Issue #8526: nothing starts until someone assigns a member. These fixtures
  // have no Project Manager, so this person takes every recommendation. A
  // refused revision means that the queue moved; the next round reads it again.
  let assigning = true;
  const settledPreferences = new Map<string, string>();
  async function assignWaitingIssues(projectRoot: string, preferences: string) {
    const bytes = await readFile(preferences, "utf8").catch(() => "");
    const queues = bytes ? Object.values(JSON.parse(bytes).terminal_queues ?? {}) as { entries: unknown[] }[] : [];
    if (!queues.some(queue => queue.entries.length) || settledPreferences.get(projectRoot) === bytes) return;
    const reply = await operationAsync("issue.monitor.schedule.read", {}, projectRoot);
    if (!reply.ok) return;
    const schedule = typeof reply.output === "string" ? JSON.parse(reply.output) : reply.output;
    const wait = (schedule.unassigned ?? []).find((row: any) => row.recommended_member_id);
    if (!wait) { settledPreferences.set(projectRoot, bytes); return; }
    await operationAsync("issue.monitor.schedule.assign", {
      issue_number: wait.issue_number, agent_member_id: wait.recommended_member_id,
      expected_roster_revision: schedule.roster_revision, expected_queue_revision: schedule.queue_revision,
      expected_schedule_revision: schedule.schedule_revision,
    }, projectRoot);
  }
  const assigner = (async () => {
    while (assigning) {
      if (daemon && daemon.exitCode === null && daemon.signalCode === null) {
        for (const [root, state] of [[active.project, projectState], [secondProject, secondState]]) {
          if (root) await assignWaitingIssues(root, join(state, "issue-monitor.json")).catch(() => {});
        }
      }
      await new Promise(resolve => setTimeout(resolve, 500));
    }
  })();
  return { ...active, get url() { return active.url; }, get ownedPid() { return active.ownedPid; },
    targetRefreshGate: {
      arm: () => writeFile(join(active.home, "target-refresh.armed"), "", { flag: "wx" }),
      waiting: async () => {
        const bytes = await readFile(join(active.home, "target-refresh.waiting"), "utf8").catch(error => {
          if (error.code === "ENOENT") return null;
          throw error;
        });
        return bytes === null ? null : JSON.parse(bytes);
      },
      release: () => writeFile(join(active.home, "target-refresh.release"), ""),
      returned: () => readFile(join(active.home, "target-refresh.returned")).then(() => true, error => {
        if (error.code === "ENOENT") return false;
        throw error;
      }),
    },
    async restartRuntime(ownerPid: number) {
      if (daemon?.pid !== ownerPid) throw new Error("Saved switch host is not the owned fixture daemon");
      // Quiet GUI reconnects before replacing the physical owner. Provider
      // cleanup runs only after that owner has stopped driving the switch.
      await active.stopGui();
      await stopDaemon();
      await active.stop();
      await startDaemon(active.project, auditEnv);
      if (daemon?.pid === ownerPid) throw new Error("Fixture runtime owner was not replaced");
      await info.attach("runtime-owner-restart", {
        body: JSON.stringify({ previous_owner_pid: ownerPid, new_owner_pid: daemon?.pid }), contentType: "application/json",
      });
      return active.start();
    },
    issueNumber: issue.number, targetIssueNumber: options.targetIssueNumber, requests, comments, hookAudits, restoreSummary,
    async ownerCloseResult(windowId: string, since: string) {
      for await (const row of logRows()) {
        if (row.target === "gwt.pane.teardown" && row.fields?.stage === "owner_close_result"
          && row.fields.window_id === windowId && Date.parse(row.timestamp) >= Date.parse(since)) {
          return { timestamp: row.timestamp, ...row.fields };
        }
      }
      return null;
    },
    async switchCwdCensus() {
      const observations = [];
      for await (const row of logRows()) {
        if (row.target === "gwt::scheduler::switch_checkpoint::macos" && row.fields?.message === "Switch cwd census") {
          observations.push({ timestamp: row.timestamp, ...row.fields });
        }
      }
      return observations;
    },
    commentsForIssue: (number: number) => (issueComments.get(number) ?? []).map(comment => ({ ...comment })),
    async updateIssue(number: number, change: { body?: string; state?: "OPEN" | "CLOSED" }) {
      const selected = issues.find(value => value.number === number);
      if (!selected) throw new Error(`Cannot update unknown fixture Issue ${number}`);
      Object.assign(selected, change, { updatedAt: new Date().toISOString() });
      const path = join(active.home, "fixture-issues.json");
      await writeFile(`${path}.tmp`, JSON.stringify(issues));
      await rename(`${path}.tmp`, path);
    },
    actorEvents: async () => (await readFile(join(active.home, "switch-actor.jsonl"), "utf8").catch(() => ""))
      .split("\n").filter(Boolean).map(line => JSON.parse(line)),
    processAlive: (pid: number) => {
      const result = spawnSync("ps", ["-p", String(pid), "-o", "stat="], { encoding: "utf8" });
      return result.status === 0 && !/^[ZX]/.test(result.stdout.trim());
    },
    launchIssues: async () => Promise.all((await active.launches()).map(async launch => {
      const record = await readFile(join(active.home, ".gwt", "sessions", `${launch.gwt_session_id}.toml`), "utf8");
      return Number(/^linked_issue_number\s*=\s*(\d+)/m.exec(record)?.[1]);
    })),
    savedSource: (cwd: string) => {
      const read = (...args: string[]) => {
        const result = spawnSync(realGitPath, args, { cwd, env: auditEnv, encoding: "utf8" });
        if (result.status !== 0) throw new Error(`Fixture source observation failed: ${result.stderr}`);
        return result.stdout.trim();
      };
      const branch = read("symbolic-ref", "--short", "HEAD");
      return { branch, head: read("rev-parse", "HEAD"),
        remoteHead: read("--git-dir", remotePath, "rev-parse", `refs/heads/${branch}`),
        porcelain: read("status", "--porcelain=v1", "--untracked-files=all") };
    },
    workItems, eventShardPath, stagedDiff, seedActiveOrphan,
    scheduleOperation,
    fixtureOperation: scheduleOperation,
    operationAsync,
    second: { get project() { return secondProject; }, get key() { return secondKey; },
      preferencesBytes: () => readFile(join(secondState, "issue-monitor.json")) },
    closeIssue,
    monitorPreferencesBytes: () => readFile(join(projectState, "issue-monitor.json")),
    auditHooks: (cwd: string) => auditHooks(cwd, false),
    executionStatus: (cwd: string) => readOperation("execution.status", cwd),
    terminalExecutionStatus: (cwd: string) => readOperation("execution.status", cwd, true),
    startupReport: () => readOperation("perf.startup", active.project).startup,
    async restartHost() {
      const current = daemon;
      if (!current?.pid || current.exitCode !== null || current.signalCode !== null)
        throw new Error("Fixture Host restart requires its live owned daemon");
      await active.stop(async () => {
        await stopDaemon();
        const exited = current.exitCode !== null || current.signalCode !== null;
        await info.attach("fixture-owned-host-restart", {
          body: JSON.stringify({ pid: current.pid, exited }), contentType: "application/json",
        });
        if (!exited) throw new Error(`Owned fixture daemon ${current.pid} remained before restart`);
      });
      return active.restart();
    },
    async stop() {
      assigning = false;
      await assigner;
      await attachMonitorState().catch(error => console.warn(`fixture monitor state: ${error}`));
      try {
        if (options.targetRefreshGate) await writeFile(join(active.home, "target-refresh.release"), "");
      } finally {
        try { await active.stop(); }
        finally {
          try { await stopDaemon(); }
          finally { await new Promise<void>(resolve => server.close(() => resolve())); }
        }
      }
    },
  };
}
