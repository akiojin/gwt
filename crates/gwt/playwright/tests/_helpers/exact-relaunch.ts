import { seedFixturePm } from "./pm-state.cjs";
import { spawn, spawnSync, type ChildProcess } from "node:child_process";
import { randomUUID } from "node:crypto";
import { createWriteStream } from "node:fs";
import { access, copyFile, mkdir, mkdtemp, readdir, readFile, realpath, symlink, writeFile } from "node:fs/promises";
import { homedir, tmpdir } from "node:os";
import { delimiter, join, resolve } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import type { Page, TestInfo } from "@playwright/test";
import { watchExactRelaunchProcesses } from "./exact-relaunch-processes.cjs";
import { inspectLiveFixtureProcess, queryWindowsProcess, readLinuxProcessStat } from "./process-inspection.mjs";

export async function readProcessState(pid: number): Promise<{ birth: number; parent: number } | null> {
  if (process.platform === "linux") return readLinuxProcessStat(pid);
  const result = spawnSync("ps", ["-p", String(pid), "-o", "lstart=", "-o", "ppid="], { encoding: "utf8", timeout: 5_000 });
  if (result.error) throw result.error;
  if (result.status === 1 && !result.stdout.trim() && !result.stderr.trim()) return null;
  const match = result.status === 0 ? result.stdout.trim().match(/^(.*?)\s+(\d+)$/) : null;
  const birth = match ? Math.floor(Date.parse(match[1]) / 1000) : NaN, parent = match ? Number(match[2]) : NaN;
  if (!Number.isSafeInteger(birth) || birth <= 0 || !Number.isSafeInteger(parent)) throw new Error(`Unknown PID ${pid} identity`);
  return { birth, parent };
}

// Unknown activity is significant: only a definitely foreign project may be skipped.
export function selectLatestOwnActivity(candidates: any[], projectKey: string): any | null {
  for (let index = candidates.length - 1; index >= 0; index -= 1) {
    const activity = candidates[index];
    if (typeof activity?.project_key === "string" && /^[a-f0-9]{16}$/.test(activity.project_key) && activity.project_key !== projectKey) continue;
    return activity ?? null;
  }
  return null;
}

export async function readLatestOwnActivity(page: Page, expectedProjectKey?: string) {
  const { projectKey, candidates } = await page.evaluate(() => ({
    projectKey: location.pathname.split("/")[2],
    candidates: ((window as any).__gwtPlaywrightMessages ?? []).flatMap(({ payload }: any) => {
      if (payload?.kind === "local_agent_activity") return [payload.activity ?? null];
      if (payload?.projection && Object.hasOwn(payload.projection, "local_agent_activity"))
        return [payload.projection.local_agent_activity ?? null];
      return [];
    }),
  }));
  const snapshot = selectLatestOwnActivity(candidates, projectKey);
  if (!/^[a-f0-9]{16}$/.test(projectKey) || (expectedProjectKey !== undefined && projectKey !== expectedProjectKey)
    || snapshot?.project_key !== projectKey || !/^\d+:\d+$/.test(snapshot?.host_id ?? "")
    || !Number.isFinite(Date.parse(snapshot?.observed_at)) || !Array.isArray(snapshot?.agents) || !snapshot.agents.length)
    throw new Error("Latest own project activity is unavailable or unknown");
  return snapshot;
}

// Rust's bare-command search on Windows requires a PE executable for git/gh;
// the provider itself uses the production-supported .cmd launch route.
export async function writeFixtureNodeCommand(bin: string, name: string, source: string, native = false) {
  const windows = process.platform === "win32";
  const script = join(bin, windows ? `${name}.cjs` : name);
  // Issue #5028: close writable fixture FDs in a child before any PTY spawn.
  const written = spawnSync(process.execPath, ["-e",
    "const fs=require('node:fs');fs.writeFileSync(process.argv[1],fs.readFileSync(0));fs.chmodSync(process.argv[1],0o755);",
    script], { input: source, encoding: "utf8", windowsHide: true });
  if (written.error) throw written.error;
  if (written.status !== 0) throw new Error(`Fixture executable writer failed: ${written.stderr}`);
  if (!windows) return script;
  if (!native) {
    const command = join(bin, `${name}.cmd`);
    await writeFile(command, `@echo off\r\n"${process.execPath}" "%~dp0${name}.cjs" %*\r\n`);
    return command;
  }
  const adapter = join(bin, "fixture-node.exe");
  if (!await access(adapter).then(() => true, () => false)) {
    const rust = join(bin, "fixture-node.rs");
    await writeFile(rust, `fn main() {
    let script = std::env::current_exe().unwrap().with_extension("cjs");
    let status = std::process::Command::new(${JSON.stringify(process.execPath)})
        .arg(script).args(std::env::args_os().skip(1)).status().expect("fixture Node command");
    std::process::exit(status.code().unwrap_or(1));
}\n`);
    const built = spawnSync("rustc", ["--crate-name", "fixture_node", "-C", "debuginfo=0", rust, "-o", adapter],
      { encoding: "utf8", windowsHide: true });
    if (built.error) throw built.error;
    if (built.status !== 0) throw new Error(`Fixture native adapter failed: ${built.stderr}`);
  }
  const command = join(bin, `${name}.exe`);
  await copyFile(adapter, command);
  return command;
}

export type ExactRelaunchInvocation = {
  pid: number;
  argv: string[];
  cwd: string;
  gwt_session_id: string | null;
  provider_session_id: string;
  session_id_argument: string | null;
  resume_session_id: string | null;
  at: string;
};

/** Real checkout/backend/PTY; the provider executable is a recorder. The optional
 * resource fixture fixes hardware inputs while retaining the native Session census.
 * Never fabricates durable gwt Sessions, execution ledgers, or Work records.
 * The optional source actor uses the provider's ordinary authenticated commands.
 * Each invocation owns a fresh HOME, retained as evidence after cleanup.
 */
export type ExactRelaunchSetup = {
  page?: Page;
  fixedMachineCapacity?: boolean;
  exitNotice?: string;
  freshNativeIds?: boolean;
  terminalConvergence?: boolean;
  switching?: { sourceIssueNumber: number; positive: boolean;
    resumeCondition?: { blocker_numbers: number[]; reason: string; next_action: string } };
  prepare?: (context: { home: string; bin: string; project: string; env: NodeJS.ProcessEnv }) => Promise<void>;
  monitorPreferences?: Record<string, unknown>;
  restoreDiagnostics?: boolean;
  beforeStart?: (context: { home: string; project: string; env: NodeJS.ProcessEnv; preferences: string }) => Promise<void>;
};

export async function startExactRelaunchFixture(testInfo: TestInfo, setup: ExactRelaunchSetup = {}) {
  const windows = process.platform === "win32";
  const suffix = windows ? ".exe" : "";
  const root = resolve(process.env.GWT_PLAYWRIGHT_CHECKOUT_ROOT ?? process.cwd());
  const gwt = join(root, `target/debug/gwt${suffix}`);
  const gwtd = join(root, `target/debug/gwtd${suffix}`);
  await Promise.all([access(gwt), access(gwtd)]);
  const home = await realpath(await mkdtemp(join(tmpdir(), "gwt-exact-relaunch-")));
  const bin = join(home, "bin");
  const state = join(home, ".gwt");
  const argvLog = join(home, "provider-argv.jsonl");
  const nativeId = randomUUID();
  const env: NodeJS.ProcessEnv = { ...process.env };
  // No ambient parent Session, capability, Git selection, or credentials may
  // enter this independent instance, including its initial Git operations.
  for (const key of Object.keys(env)) {
    if (/^(GWT_|CODEX_|CLAUDE_|GIT_)/i.test(key)
      || ["GH_TOKEN", "GITHUB_TOKEN", "OPENAI_API_KEY", "ANTHROPIC_API_KEY"].includes(key.toUpperCase())
      || key.toUpperCase() === "PATH") delete env[key];
  }
  Object.assign(env, {
    HOME: home, USERPROFILE: home, CODEX_HOME: join(home, ".codex"),
    CLAUDE_CONFIG_DIR: join(home, ".claude"),
    PATH: [bin, process.env.PATH ?? process.env.Path ?? ""].join(delimiter),
    GIT_TERMINAL_PROMPT: "0", GH_PROMPT_DISABLED: "1",
    GWT_HOOK_BIN: "gwtd", GWT_PROJECT_ROOT: join(home, "project"),
    GWT_DISABLE_BACKGROUND_INDEX: "1",
  });
  await Promise.all([mkdir(bin), mkdir(state), mkdir(join(home, ".codex"))]);
  await writeFile(argvLog, "");
  // The project is a throwaway repository, not this checkout: startup restore
  // refuses a worktree whose HEAD already landed on origin/develop, and the
  // launch materializes hooks into the project, which must not touch the checkout.
  const project = join(home, "project");
  const branch = "main";
  await mkdir(project);
  const git = (...args: string[]) => spawnSync("git", args, { cwd: project, env, encoding: "utf8", windowsHide: true });
  for (const args of [["init", "-q", "-b", branch], ["-c", "user.name=gwt", "-c", "user.email=gwt@example.invalid",
    "commit", "-q", "--allow-empty", "-m", "exact relaunch fixture"]]) {
    const result = git(...args);
    if (result.status !== 0) throw new Error(`Fixture project git ${args[0]} failed: ${result.stderr}`);
  }

  // This actor follows the Host's instruction with its own ambient bridge.
  // The runner receives observations, never the launch capability or an ACK handle.
  const switchActor = setup.switching ? `const switching=${JSON.stringify(setup.switching)};\n` + String.raw`
const cp = require('node:child_process');
const sourceDirectory = process.cwd();
const idleDirectory = path.join(process.env.HOME, 'provider-idle', process.env.GWT_SESSION_ID);
const actorLog = path.join(process.env.HOME, 'switch-actor.jsonl');
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
const actorEvent = (stage, extra = {}) => fs.appendFileSync(actorLog, JSON.stringify({stage,
  pid:process.pid,gwt_session_id:process.env.GWT_SESSION_ID,provider_session_id:native,cwd:process.cwd(),...extra})+'\n');
const observedRuntime = () => {
  const bytes = fs.readFileSync(process.env.GWT_SESSION_RUNTIME_PATH);
  const runtime = JSON.parse(bytes);
  const withoutCurrent = {...runtime};
  delete withoutCurrent.current_hook_event;
  return {runtime_status:runtime.status,current_hook_event:runtime.current_hook_event ?? null,
    runtime_without_current_sha256:require('node:crypto').createHash('sha256').update(JSON.stringify(withoutCurrent)).digest('hex'),
    runtime_sha256:require('node:crypto').createHash('sha256').update(bytes).digest('hex')};
};
const sourceEnvelope = (operation, params = {}) => {
  const result = cp.spawnSync(process.env.GWT_BIN_PATH, [], {cwd:sourceDirectory,env:process.env,
    encoding:'utf8',timeout:60000,input:JSON.stringify({schema_version:1,operation,params})});
  let envelope;
  try { envelope = JSON.parse(result.stdout); } catch {}
  if (result.status !== 0 || !envelope?.ok) {
    actorEvent('operation_refused', {operation,exit_status:result.status});
    throw new Error('Source operation refused: '+operation);
  }
  return envelope;
};
const sourceOperation = (operation, params = {}) => {
  const output = sourceEnvelope(operation,params).output;
  if (typeof output !== 'string') return output;
  try { return JSON.parse(output); } catch { return output; }
};
const git = (...gitArgs) => {
  const result = cp.spawnSync('git',gitArgs,{cwd:sourceDirectory,env:process.env,encoding:'utf8',timeout:60000});
  if (result.status !== 0) throw new Error('Source git failed: '+gitArgs[0]);
  return result.stdout.trim();
};
const nativeHook = (event, prompt) => {
  startupEvent('native_hook_begin',{event});
  const hooks = JSON.parse(fs.readFileSync(path.join(sourceDirectory,'.codex','hooks.json'),'utf8'));
  const input = JSON.stringify({session_id:native,hook_event_name:event,cwd:sourceDirectory,
    transcript_path:rollout,prompt,stop_hook_active:false});
  for (const group of hooks.hooks?.[event] ?? []) for (const hook of group.hooks ?? []) {
    if (hook.type !== 'command') continue;
    const result = cp.spawnSync('/bin/sh',['-c',hook.command],{cwd:sourceDirectory,env:process.env,
      input,encoding:'utf8',timeout:60000});
    actorEvent('native_hook_result',{event,exit_status:result.status,signal:result.signal,
      session_lease_contended:/Session lease is held by another gwt operation/.test(result.stderr ?? '')});
    if (result.status !== 0 || /"decision"\s*:\s*"block"/.test(result.stdout)) {
      throw new Error('Native hook refused: '+event);
    }
  }
  actorEvent('native_hook',{event});
  startupEvent('native_hook_returned',{event});
};
const observe = async (read, description) => {
  const deadline = Date.now()+60000;
  while (Date.now()<deadline) {
    const value = read();
    if (value) return value;
    await pause(100);
  }
  throw new Error('Source observation timed out: '+description);
};
const actorReady = (async () => {
  if (switching.resumeCondition && process.env.GWT_PM_PROFILE_REVISION) {
    actorEvent('pm_ready');
    return;
  }
  startupEvent('execution_status_begin');
  const owner = sourceOperation('execution.status').owner_number;
  startupEvent('execution_status_returned');
  nativeHook('UserPromptSubmit',args.at(-1));
  if (owner === switching.sourceIssueNumber && !fs.existsSync(path.join(sourceDirectory,'source-in-progress.txt'))) {
    fs.writeFileSync(path.join(sourceDirectory,'source-in-progress.txt'),'Unfinished source implementation awaiting its next step.\n');
    git('add','--','source-in-progress.txt');
    git('-c','user.name=Switch fixture','-c','user.email=switch@example.invalid','commit','-m','fixture: unfinished source progress');
  }
  sourceOperation('issue.monitor.wait',{number:owner,reason:'Awaiting fixture operator',resume_condition:'Operator requests checkpoint or resumes current work'});
  nativeHook('Stop');
  const normal = observedRuntime();
  actorEvent('normal_n1',normal);
  if (normal.current_hook_event?.event !== 'Stop' || normal.current_hook_event?.outcome !== 'normal')
    throw new Error('Genuine initial Stop did not establish current Normal observation');
  let treeChild;
  if (switching.positive && owner === switching.sourceIssueNumber) {
    fs.mkdirSync(idleDirectory,{recursive:true});
    treeChild = cp.spawn(process.execPath,['-e','setInterval(()=>{},1000)','GWT_SWITCH_TREE_CHILD',process.env.HOME],
      {cwd:idleDirectory,env:{PATH:process.env.PATH,HOME:process.env.HOME},stdio:'ignore'}).pid;
  }
  actorEvent('idle',{owner_number:owner,tree_child_pid:treeChild});
})().catch(error=>{actorEvent('actor_failed',{message:error.message});throw error;});
// Prevent an unhandled-rejection exit while stdin is waiting for the real Host instruction.
actorReady.catch(()=>{});
const rawMonitorProbe = async () => {
  await actorReady;
  actorEvent('raw_accepted',observedRuntime());
  nativeHook('Stop');
  actorEvent('raw_successor',observedRuntime());
};
const pmSwitchRequest = () => {
  const request = JSON.parse(fs.readFileSync(path.join(process.env.HOME, 'switch-request.json'), 'utf8'));
  const result = cp.spawnSync(process.env.GWT_BIN_PATH, [], {cwd:sourceDirectory,env:process.env,
    encoding:'utf8',timeout:60000,input:JSON.stringify({schema_version:1,operation:'issue.monitor.switch.request',params:request})});
  actorEvent('pm_switch_reply', {operation:request.operation_id, exit_status:result.status, envelope:JSON.parse(result.stdout)});
};
const checkpointed = new Set();
const checkpoint = async line => {
  await actorReady;
  const operation = /GWT checkpoint request ([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})/.exec(line)?.[1];
  if (!operation || checkpointed.has(operation)) return;
  checkpointed.add(operation);
  process.chdir(sourceDirectory);
  actorEvent('checkpoint_before_prompt',{operation,...observedRuntime()});
  nativeHook('UserPromptSubmit',line);
  actorEvent('checkpoint_activity',{operation,...observedRuntime()});
  const intent = sourceOperation('issue.monitor.switch.read').intents.find(value=>value.operation_id===operation);
  if (!intent || intent.stage !== 'checkpointing') {
    sourceOperation('issue.monitor.wait',{number:switching.sourceIssueNumber,clear:true});
    nativeHook('Stop');
    actorEvent('checkpoint_cancelled',{operation});
    return;
  }
  actorEvent('checkpoint_received',{operation});
  sourceOperation('board.post',{kind:'handoff',owners:[String(switching.sourceIssueNumber)],
    body:'Saved current source checkpoint '+operation+'\nNext action: resume the unfinished source implementation.'});
  const entry = sourceOperation('board.show',{all:true}).board.entries.find(value=>
    value.origin_session_id===process.env.GWT_SESSION_ID && value.body.split(/\s+/).includes(operation));
  if (!entry) throw new Error('Own checkpoint Board entry missing');
  const hash = sourceEnvelope('issue.monitor.status').project_store.hash;
  const worksPath = path.join(process.env.HOME,'.gwt','projects',hash,'project-state','works.json');
  const work = await observe(()=>JSON.parse(fs.readFileSync(worksPath,'utf8')).work_items.find(value=>
    value.events.some(event=>event.agent_session_id===process.env.GWT_SESSION_ID)
    && value.board_refs.includes(entry.id)),'canonical Board link');
  sourceOperation('workspace.update',{status:'idle',summary:'Saved source checkpoint '+operation,
    progress_summary:'Saved the actual source and immutable Work shards',next_action:'Resume the unfinished source implementation'});
  fs.writeFileSync(path.join(sourceDirectory,'checkpoint-source.txt'),'Saved source checkpoint '+operation+'\n');
  git('add','--all');
  git('-c','user.name=Switch fixture','-c','user.email=switch@example.invalid','commit','-m','fixture: saved source checkpoint '+operation);
  git('push','-u','origin','HEAD');
  const head = git('rev-parse','HEAD');
  sourceOperation('issue.monitor.switch.ack',{operation_id:operation,head,work_id:work.id,board_entry_id:entry.id,
    ...(switching.resumeCondition ? {resume_condition:switching.resumeCondition} : {})});
  actorEvent('checkpoint_acked',{operation,head,work_id:work.id,board_entry_id:entry.id});
  sourceOperation('issue.monitor.wait',{number:switching.sourceIssueNumber,reason:'Saved checkpoint awaits switch',resume_condition:'Switch cancelled or saved work resumed'});
  if (switching.positive) {
    actorEvent('awaiting_normal_n2',{operation,...observedRuntime()});
    await observe(()=> {
      const release = path.join(process.env.HOME,'normal-n2-'+operation+'.json');
      return fs.existsSync(release) && JSON.parse(fs.readFileSync(release,'utf8')).operation === operation;
    },'genuine checkpoint Stop release');
  }
  // Record cwd before Stop publishes Idle: the Host may then exit this actor.
  actorEvent('checkpoint_idle',{operation});
  actorEvent('normal_n2_started',{operation});
  nativeHook('Stop');
  actorEvent('normal_n2_hook_returned',{operation});
};
` : "";

  const terminalActor = setup.terminalConvergence ? String.raw`
const terminalOperation = (operation, params = {}) => {
  const result = require('node:child_process').spawnSync(process.env.GWT_BIN_PATH, [], {
    cwd:process.cwd(),env:process.env,encoding:'utf8',timeout:60000,windowsHide:true,
    input:JSON.stringify({schema_version:1,operation,params}),
  });
  const envelope = JSON.parse(result.stdout || '{}');
  if (result.status !== 0 || !envelope.ok) throw new Error(operation + ': ' + result.stdout + result.stderr);
  return envelope;
};
const terminalHook = (event, prompt) => {
  const hooks = JSON.parse(fs.readFileSync(path.join(process.cwd(), '.codex/hooks.json'), 'utf8'));
  const input = JSON.stringify({session_id:native,hook_event_name:event,cwd:process.cwd(),
    transcript_path:rollout,prompt,stop_hook_active:false});
  for (const group of hooks.hooks?.[event] ?? []) for (const hook of group.hooks ?? []) {
    if (hook.type !== 'command') continue;
    const windows = process.platform === 'win32';
    const result = require('node:child_process').spawnSync(windows ? (process.env.ComSpec || 'cmd.exe') : '/bin/sh',
      windows ? ['/d','/s','/c',hook.command] : ['-c',hook.command],
      {input,encoding:'utf8',timeout:60000,windowsHide:true,windowsVerbatimArguments:windows});
    if (result.status !== 0 || /"decision"\s*:\s*"block"/.test(result.stdout || ''))
      throw new Error(event + ' refused: ' + result.stdout + result.stderr);
  }
};
const prepareTerminalWarning = () => {
  terminalHook('UserPromptSubmit', 'Prepare the closed owner terminal convergence fixture');
  const cp = require('node:child_process');
  const git = (...args) => {
    const result = cp.spawnSync('git', args, {cwd:process.cwd(),env:process.env,encoding:'utf8',windowsHide:true});
    if (result.status !== 0) throw new Error('fixture git failed: ' + result.stderr);
    return result.stdout.trim();
  };
  terminalOperation('pane.name');
  terminalOperation('workspace.update', {purpose:'Closed owner convergence fixture'});
  const branch = git('branch', '--show-current');
  // The remote is this fixture's private bare repository. Preserve its source;
  // point only this branch's bookkeeping readback at an absent remote ref.
  git('config', 'branch.' + branch + '.remote', 'origin');
  git('config', 'branch.' + branch + '.merge', 'refs/heads/terminal-warning-missing');
  terminalOperation('workspace.update', {status:'done',summary:'Delivered owner has zero source changes'});
  fs.writeFileSync(path.join(process.env.HOME, 'terminal-warning-prepared-' + process.env.GWT_SESSION_ID + '.json'), '{}');
};
const completeTerminalWarning = () => {
  terminalOperation('execution.no_action', {reason:'The private integration base already contains this owner source'});
  const diagnosis = JSON.parse(terminalOperation('execution.status').output);
  const hash = terminalOperation('issue.monitor.status').project_store.hash;
  let normalized = fs.realpathSync(process.cwd()).replaceAll('\\', '/').replace(/\/$/, '');
  if (process.platform === 'win32') normalized = normalized.toLowerCase();
  const crypto = require('node:crypto');
  const key = crypto.createHash('sha256').update(normalized).digest('hex').slice(0,16);
  const trusted = path.join(process.env.HOME, '.gwt/projects', hash, 'trusted', key);
  const paths = ['execution-control.json', 'work-event-settlement.json', 'execution-no-action.json']
    .map(name => path.join(trusted, name));
  const shards = path.join(process.cwd(), '.gwt/work/events');
  for (const bucket of fs.readdirSync(shards)) {
    if (!/^[0-9a-f]{2}$/.test(bucket)) continue;
    for (const name of fs.readdirSync(path.join(shards, bucket)))
      if (/^[0-9a-f]{64}\.jsonl$/.test(name)) paths.push(path.join(shards, bucket, name));
  }
  // Stop canonically refreshes the receipt. Only the later observer close is
  // required to preserve these files, so capture its baseline after Stop.
  terminalHook('Stop');
  const hashes = Object.fromEntries(paths.map(file =>
    [file, crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex')]));
  fs.writeFileSync(path.join(process.env.HOME, 'terminal-warning-' + process.env.GWT_SESSION_ID + '.json'),
    JSON.stringify({diagnosis,hashes}));
  console.log('GWT_FIXTURE_TERMINAL_WARNING_READY');
};
const terminalActorFailure = error => {
  fs.writeFileSync(path.join(process.env.HOME, 'terminal-warning-failed-' + process.env.GWT_SESSION_ID + '.json'),
    JSON.stringify({error:error.message}));
  console.error('GWT_FIXTURE_TERMINAL_WARNING_FAILED ' + error.message);
};
` : "";
  // The fake provider owns only native conversation metadata. In particular,
  // its native conversation UUID is independent from GWT_SESSION_ID.
  const startupRecorder = setup.switching
    ? `const startupEvent = (stage, extra = {}) => fs.appendFileSync(${JSON.stringify(join(home, "switch-startup.jsonl"))}, JSON.stringify({stage,pid:process.pid,gwt_session_id:process.env.GWT_SESSION_ID,home_matches_fixture:process.env.HOME===${JSON.stringify(home)},codex_home_matches_fixture:process.env.CODEX_HOME===${JSON.stringify(join(home, ".codex"))},...extra})+'\\n');`
    : "const startupEvent = () => {};";
  const provider = `#!${process.execPath}
const fs = require('node:fs');
const path = require('node:path');
const readline = require('node:readline');
const hookProvider = 'codex';
const args = process.argv.slice(2);
if (args.includes('--version') || args.includes('-V')) {
  console.log('codex-cli 0.116.0'); process.exit(0);
}
// The sign-in check is not an interactive provider session.
if (args.length === 2 && args[0] === 'login' && args[1] === 'status') {
  console.log('Logged in using ChatGPT'); process.exit(0);
}
// gwt asks Codex for its limits through its own server; that is no session.
if (args.includes('app-server')) process.exit(1);
// Configuration preflight is not an interactive provider session.
const configOptions = ['--config','-c','--profile','-p','--enable','--disable'];
let configEnd = 0;
while (configEnd < args.length - 2) {
  if (configOptions.includes(args[configEnd])) configEnd += 2;
  else if (/^--(?:config|profile|enable|disable)=/.test(args[configEnd])) configEnd += 1;
  else break;
}
if (configEnd === args.length - 2 && args.at(-2) === 'features' && args.at(-1) === 'list') {
  process.exit(0);
}
const option = name => {
  const index = args.indexOf(name);
  return index < 0 ? (args.find(a => a.startsWith(name + '='))?.slice(name.length + 1) ?? null)
    : (args[index + 1] ?? null);
};
const resumeAt = args.indexOf('resume');
const resumed = resumeAt < 0 ? null : (args.slice(resumeAt + 1).find(a => /^[0-9a-f]{8}-[0-9a-f-]{27}$/i.test(a)) ?? null);
const requested = option('--session-id');
const native = resumed || requested || ${setup.freshNativeIds ? "require('node:crypto').randomUUID()" : JSON.stringify(nativeId)};
const at = new Date().toISOString();
const directory = path.join(process.env.HOME, '.codex', 'sessions', ...at.slice(0,10).split('-'));
fs.mkdirSync(directory, {recursive:true});
const rollout = path.join(directory, 'rollout-' + at.replaceAll(':','-') + '-' + native + '.jsonl');
fs.writeFileSync(rollout, JSON.stringify({timestamp:at,type:'session_meta',payload:{id:native,timestamp:at,cwd:process.cwd(),originator:'codex_cli_rs',cli_version:'0.116.0',source:'cli',model_provider:'openai'}}) + '\\n');
fs.appendFileSync(${JSON.stringify(argvLog)}, JSON.stringify({pid:process.pid,argv:args,cwd:process.cwd(),gwt_session_id:process.env.GWT_SESSION_ID ?? null,provider_session_id:native,session_id_argument:requested,resume_session_id:resumed,at}) + '\\n');
// Like the real provider, report the native conversation to gwt through the
// SessionStart hooks materialized in the worktree; this is how gwt learns the
// exact resume handle (it never derives it from rollout files).
${startupRecorder}
startupEvent('session_start_begin');
try {
  const hooks = JSON.parse(fs.readFileSync(path.join(process.cwd(), '.codex', 'hooks.json'), 'utf8'));
  const input = JSON.stringify({session_id:native,hook_event_name:'SessionStart',source:resumed ? 'resume' : 'startup',cwd:process.cwd(),transcript_path:rollout,model:option('--model')});
  for (const group of hooks.hooks?.SessionStart ?? []) for (const hook of group.hooks ?? []) {
    if (hook.type !== 'command') continue;
    // Claude interprets managed hooks through a POSIX shell on every platform.
    const windows = process.platform === 'win32' && hookProvider === 'codex';
    const posixShell = process.platform === 'win32'
      ? path.join(process.env.ProgramFiles, 'Git', 'bin', 'bash.exe') : '/bin/sh';
    startupEvent('session_start_hook_begin');
    const result = require('node:child_process').spawnSync(windows ? (process.env.ComSpec || 'cmd.exe') : posixShell,
      windows ? ['/d','/s','/c',hook.command] : ['-c',hook.command],
      {input, stdio:['pipe','ignore','inherit'], timeout:60000, windowsHide:true, windowsVerbatimArguments:windows});
    startupEvent('session_start_hook_returned',{exit_status:result.status,signal:result.signal,error_code:result.error?.code ?? null});
    // A hook may end before it has read its input (EPIPE). How it ended counts.
    if (result.status !== 0) throw new Error('SessionStart hook failed: ' + (result.status ?? result.error?.message));
  }
} catch (error) { startupEvent('session_start_failed'); console.error('GWT_FAKE_PROVIDER_HOOK_ERROR ' + error.message); process.exit(1); }
startupEvent('session_start_returned');
${switchActor}
${terminalActor}
console.log('GWT_FAKE_PROVIDER_READY ' + native);
${setup.switching?.resumeCondition && process.platform === "darwin" ? "process.stdin.setRawMode(true);" : ""}
readline.createInterface({input:process.stdin}).on('line', line => {
  ${setup.switching?.resumeCondition ? "if (line.trim() === 'GWT_PM_FIXTURE_RETURN') { try { pmSwitchRequest(); } catch(error) { actorEvent('actor_failed',{message:error.message}); } return; }" : ""}
  ${setup.switching ? "if (line.trim() === 'GWT_RAW_MONITOR_PROBE') { rawMonitorProbe().catch(error=>actorEvent('actor_failed',{message:error.message})); return; }" : ""}
  ${setup.switching ? "if (line.includes('GWT checkpoint request ')) { checkpoint(line).catch(error=>actorEvent('actor_failed',{message:error.message})); return; }" : ""}
  if (line.trim() === 'GWT_FIXTURE_EXIT') {
    ${setup.exitNotice ? `process.stdout.write(${JSON.stringify(setup.exitNotice)}, () => process.exit(0));` : "process.exit(0);"}
    return;
  }
  ${setup.terminalConvergence ? "if (line.trim() === 'GWT_FIXTURE_PREPARE_TERMINAL_WARNING') { try { prepareTerminalWarning(); } catch (error) { terminalActorFailure(error); } return; }" : ""}
  ${setup.terminalConvergence ? "if (line.trim() === 'GWT_FIXTURE_TERMINAL_WARNING') { try { completeTerminalWarning(); } catch (error) { terminalActorFailure(error); } return; }" : ""}
  if (line.trim() === 'GWT_FIXTURE_DONE') {
    const result = require('node:child_process').spawnSync(process.env.GWT_BIN_PATH, [], {
      cwd:process.cwd(), env:{...process.env,CODEX_THREAD_ID:native}, encoding:'utf8', timeout:30000, windowsHide:true,
      input:JSON.stringify({schema_version:1,operation:'workspace.update',params:{status:'done'}}),
    });
    let done = false;
    try { done = result.status === 0 && JSON.parse(result.stdout).ok; } catch {}
    console.log(done ? 'GWT_FAKE_PROVIDER_DONE' : 'GWT_FAKE_PROVIDER_DONE_FAILED');
    return;
  }
  if (line.trim() === 'GWT_FIXTURE_BLOCK') {
    // Exercise the provider's real authenticated execution boundary. Never
    // copy its launch capability into the test runner or print the envelope.
    const result = require('node:child_process').spawnSync(process.env.GWT_BIN_PATH, [], {
      cwd:process.cwd(), env:process.env, encoding:'utf8', timeout:30000, windowsHide:true,
      input:JSON.stringify({schema_version:1,operation:'execution.blocked',params:{reason:'Fixture execution intentionally blocked'}}),
    });
    let blocked = false;
    try { blocked = result.status === 0 && JSON.parse(result.stdout).ok; } catch {}
    console.log(blocked ? 'GWT_FAKE_PROVIDER_BLOCKED' : 'GWT_FAKE_PROVIDER_BLOCK_FAILED');
    return;
  }
  console.log('GWT_FAKE_PROVIDER_READY ' + native);
});
`;
  await writeFixtureNodeCommand(bin, "codex", provider);
  // Hooks resolve `gwtd` through PATH when GWT_BIN_PATH is absent; it must be
  // the checkout build under test, never an installed binary.
  if (windows) await copyFile(gwtd, join(bin, `gwtd${suffix}`));
  else await symlink(gwtd, join(bin, "gwtd"));
  // An accidentally selected package runner must never contact a registry or
  // bypass the fixture's provider. Installed Codex is the intended test route.
  for (const runner of ["bunx", "npx", "npm"]) {
    await writeFixtureNodeCommand(bin, runner,
      `#!${process.execPath}\nconsole.error('Exact relaunch fixture requires installed Codex');process.exit(64);\n`);
  }
  try {
    const runtime = join(homedir(), ".gwt/runtime");
    await access(runtime);
    await symlink(runtime, join(state, "runtime"), windows ? "junction" : "dir");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
  }
  await setup.prepare?.({ home, bin, project, env });
  const status = spawnSync(gwtd, [], {
    cwd: project, env, encoding: "utf8", timeout: 30_000, windowsHide: true,
    input: JSON.stringify({ schema_version: 1, operation: "issue.monitor.status", params: {} }),
  });
  if (status.status !== 0) throw new Error(`Fixture project lookup failed: ${status.stderr}`);
  const envelope = JSON.parse(status.stdout);
  if (!envelope.ok) throw new Error("Fixture issue.monitor.status refused");
  // The envelope reports the operation's project store beside `output`.
  const hash = envelope.project_store?.hash;
  if (typeof hash !== "string" || !/^[a-zA-Z0-9_-]+$/.test(hash)) throw new Error("Missing canonical project_store.hash");
  const preferences = join(state, "projects", hash, "project-state");
  await mkdir(preferences, { recursive: true });
  seedFixturePm(preferences);
  await writeFile(join(preferences, "issue-monitor.json"), JSON.stringify({ enabled: false, max_active_agents: 1, priority_order: [], ...setup.monitorPreferences }));
  await writeFile(join(state, "session.json"), JSON.stringify({
    tabs: [{ id: "exact-relaunch", title: "exact-relaunch", project_root: project, kind: "git" }],
    active_tab_id: "exact-relaunch", recent_projects: [],
  }));

  const capacityExecutable = join(root, `target/debug/examples/exact_relaunch_capacity${suffix}`);
  let reapProcesses: (() => Promise<void>) | undefined;
  async function armProcessCleanup() {
    // Native Windows verification already contains the worker and descendants
    // in a kill-on-close Job Object. The POSIX launcher uses process groups.
    if (!windows) reapProcesses ??= await watchExactRelaunchProcesses(home, capacityExecutable);
  }
  let child: ChildProcess | undefined;
  let capacityChild: ChildProcess | undefined;
  async function startCapacityFixture() {
    if (!setup.fixedMachineCapacity || capacityChild) return;
    await access(capacityExecutable);
    const current = spawn(capacityExecutable, [project], {
      cwd: project, env, windowsHide: true, stdio: ["pipe", "pipe", "pipe"],
    });
    capacityChild = current;
    const log = createWriteStream(join(home, "capacity-fixture.log"), { flags: "a" });
    current.stdout?.pipe(log, { end: false });
    current.stderr?.pipe(log, { end: false });
    current.on("close", () => log.end());
    let failure: Error | undefined, output = "";
    current.on("error", error => { failure = error; });
    current.stdout?.on("data", chunk => { output += chunk.toString(); });
    const deadline = Date.now() + 30_000;
    while (!output.includes("GWT_CAPACITY_FIXTURE_READY\n")) {
      if (failure) throw failure;
      if (current.exitCode !== null || current.signalCode !== null || Date.now() >= deadline)
        throw new Error("Fixed hardware capacity fixture did not become ready; see capacity-fixture.log");
      await delay(100);
    }
    await testInfo.attach("fixture-capacity-source", { body: JSON.stringify({
      pid: current.pid, source: "fixed hardware inputs with native Session/process census",
      performance_cores: 6, gui_cpu_millicores: 1000, machine_budget: 5, snapshot_ttl_secs: 30,
      snapshot: join(state, "machine-state/agent-capacity.json"),
    }), contentType: "application/json" });
  }
  async function stopCapacityFixture() {
    const current = capacityChild;
    if (!current) return;
    if (!current.pid) { capacityChild = undefined; return; }
    if (current.exitCode === null && current.signalCode === null) current.stdin?.end();
    const deadline = Date.now() + 8_000;
    while (current.exitCode === null && current.signalCode === null && Date.now() < deadline) await delay(100);
    const forced = current.exitCode === null && current.signalCode === null;
    if (forced) {
      current.kill("SIGKILL");
      const killDeadline = Date.now() + 8_000;
      while (current.exitCode === null && current.signalCode === null && Date.now() < killDeadline) await delay(100);
    }
    await testInfo.attach("fixture-capacity-cleanup", { body: JSON.stringify({
      pid: current.pid, exit_code: current.exitCode, signal: current.signalCode, forced,
    }), contentType: "application/json" });
    if (current.exitCode !== null || current.signalCode !== null) capacityChild = undefined;
    if (forced || current.exitCode !== 0 || current.signalCode !== null)
      throw new Error("Fixed hardware capacity fixture did not exit normally after stdin EOF");
  }
  let coldCleanupFailed = false, protectGuiOwner = false;
  let incarnation = 0;
  let url = "";
  type ShutdownOptions = { signalFree?: boolean; disconnectBrowser?: () => Promise<unknown> };
  let logFinished: Promise<Error | undefined> = Promise.resolve(undefined);
  async function shutdownEvents() {
    const directory = join(state, "logs");
    const names = await readdir(directory).catch((error: NodeJS.ErrnoException) => {
      if (error.code === "ENOENT") return [];
      throw error;
    });
    const records = [];
    for (const name of names.filter(name => name.startsWith("gwt.log.")).sort()) {
      for (const line of (await readFile(join(directory, name), "utf8")).split("\n").filter(Boolean)) {
        const event = JSON.parse(line);
        if (event.target === "gwt::shutdown") records.push(event);
      }
    }
    return records;
  }
  async function proveGuiShutdown(current: ChildProcess | undefined, shutdownOffset: number) {
    const events = (await shutdownEvents()).slice(shutdownOffset);
    const proof = {
      pid: current?.pid, exit_code: current?.exitCode, signal: current?.signalCode,
      shutdown_requested: events.some(event => event.fields?.message === "gui shutdown requested"
        && event.fields?.reason === "quit app"),
      cleanup_completed: events.some(event => event.fields?.message === "gui shutdown cleanup completed"
        && event.fields?.reason === "quit app"),
      backstop: events.some(event => event.fields?.message === "gui shutdown timed out; forcing process exit"),
      events,
    };
    await testInfo.attach("fixture-cold-gui-shutdown", { body: JSON.stringify(proof), contentType: "application/json" });
    if (proof.exit_code !== 0 || proof.signal !== null || !proof.shutdown_requested
      || !proof.cleanup_completed || proof.backstop) throw new Error("Fixture cold GUI shutdown lacks normal-exit proof");
  }
  async function disconnectFixtureBrowser(options: ShutdownOptions) {
    let failed = false;
    try { await options.disconnectBrowser?.(); } catch { failed = true; }
    if (setup.page && url) {
      try {
        const origin = new URL(url).origin;
        const pages = setup.page.context().pages().filter(page => !page.isClosed() && new URL(page.url()).origin === origin);
        const unloaded = await Promise.allSettled(pages.map(page => page.goto("about:blank")));
        if (unloaded.some(result => result.status === "rejected")) failed = true;
      } catch { failed = true; }
    }
    if (failed) throw new Error("Fixture browser unload failed");
  }
  async function launches(): Promise<ExactRelaunchInvocation[]> {
    return (await readFile(argvLog, "utf8")).split("\n").filter(Boolean).map(line => JSON.parse(line));
  }
  async function attachRestoreState(phase: string, coldOwnerDrain: boolean) {
    // Only identities launched by this fixture; never persist a full Session,
    // environment, hook payload, or provider transcript in these diagnostics.
    const sessions = [];
    for (const id of new Set((await launches()).map(launch => launch.gwt_session_id).filter(Boolean))) {
      const path = join(state, "sessions", `${id}.toml`);
      try {
        const record = await readFile(path, "utf8");
        // Nested session_history entries can repeat agent_session_id; they
        // must never replace the current top-level native handle.
        const topLevel = record.split(/^\[/m)[0];
        const fields = Object.fromEntries([...topLevel.matchAll(
          /^(id|status|worktree_path|project_state_root|repo_hash|agent_id|agent_session_id|restore_window_on_startup|last_activity_at|updated_at|launch_origin|restore_source_session_id|linked_issue_number|consecutive_interruptions|last_hook_event|last_hook_event_at|last_completed_stop_at)\s*=\s*(.+)$/gm,
        )].map(([, key, value]) => [key, value]));
        sessions.push({ id, path, state: "present", fields,
          agent_type: record.match(/^\[agent_id\]\r?\n\s*type\s*=\s*"([^"]+)"/m)?.[1] ?? null });
      } catch (error) {
        sessions.push({ id, path, state: (error as NodeJS.ErrnoException).code === "ENOENT" ? "missing" : "unreadable",
          error_code: (error as NodeJS.ErrnoException).code ?? "unknown" });
      }
    }
    let pm;
    const path = join(preferences, "agents.json");
    try {
      const prefs = JSON.parse(await readFile(path, "utf8"));
      const registration = prefs.registration;
      const machine = JSON.parse(await readFile(join(home, ".gwt/machine-state/pm-settings.json"), "utf8"));
      pm = { path, state: "present", auto_start: machine.settings.auto_start,
        registration: registration ? {
          session_id: registration.session_id, agent_id: registration.agent_id,
          worktree_path: registration.worktree_path, consecutive_crashes: registration.consecutive_crashes,
          next_not_before: registration.next_not_before,
        } : null, start_block: prefs.start_block ?? null };
    } catch (error) {
      pm = { path, state: (error as NodeJS.ErrnoException).code === "ENOENT" ? "missing" : "unreadable",
        error_code: (error as NodeJS.ErrnoException).code ?? "invalid_json" };
    }
    await testInfo.attach("fixture-restore-state", { body: JSON.stringify({
      incarnation, phase, cold_owner_drain: coldOwnerDrain, sessions, pm,
    }), contentType: "application/json" });
  }
  async function attachRestoreLogs() {
    const failures: unknown[] = [];
    async function attach(name: string, path: string, contentType: string) {
      try { await testInfo.attach(name, { body: await readFile(path), contentType }); }
      catch (error) { failures.push(error); }
    }
    // Process exit precedes WriteStream.finish. Retain the final bytes too.
    if (child && (child.exitCode !== null || child.signalCode !== null)) {
      const error = await logFinished;
      if (error) failures.push(error);
    }
    await attach(`fixture-gui-${incarnation}-log`, join(home, `gwt-${incarnation}.log`), "text/plain");
    // A fixture may run several projects under this HOME; each keeps its own logs.
    const projects = join(state, "projects");
    const keys = await readdir(projects, { withFileTypes: true })
      .then(entries => entries.filter(entry => entry.isDirectory()).map(entry => entry.name))
      .catch(error => {
        if ((error as NodeJS.ErrnoException).code !== "ENOENT") failures.push(error);
        return [] as string[];
      });
    for (const [directory, prefix, label, pattern, contentType] of [
      [join(state, "logs"), "owner", "", /^gwt\.log\./, "application/x-ndjson"],
      ...keys.sort().flatMap(key => [
        [join(projects, key, "logs"), "project", `${key}-`, /^gwt\.log\./, "application/x-ndjson"],
        [join(projects, key, "runtime", "daemon"), "daemon", `${key}-`, /\.daemon-stderr\.log$/, "text/plain"],
      ] as const),
    ] as const) {
      try {
        for (const name of (await readdir(directory)).filter(name => pattern.test(name)).sort()) {
          await attach(`fixture-${prefix}-${incarnation}-${label}${name}`, join(directory, name), contentType);
        }
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== "ENOENT") failures.push(error);
      }
    }
    if (failures.length === 1) throw failures[0];
    if (failures.length) throw new AggregateError(failures, failures.map(String).join("; "));
  }
  function processCommand(pid: number) {
    return inspectLiveFixtureProcess(pid, () => {
      const result = windows
        ? queryWindowsProcess(
          `[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); (Get-CimInstance Win32_Process -Filter 'ProcessId = ${pid}').CommandLine`)
        : spawnSync("ps", ["-p", String(pid), "-o", "command="], { encoding: "utf8" });
      if (result.error) throw result.error;
      if (result.status !== 0 && (windows || result.status !== 1)) throw new Error(`Cannot inspect owned fixture PID ${pid}: ${result.stderr}`);
      return result.stdout.trim();
    });
  }
  const processCwd = async (pid: number) => {
    if (process.platform === "linux") return realpath(`/proc/${pid}/cwd`);
    const result = spawnSync("lsof", ["-a", "-p", String(pid), "-d", "cwd", "-Fn"], { encoding: "utf8", timeout: 5_000 });
    if (result.error) throw result.error;
    const paths = result.stdout.split("\n").filter(line => line.startsWith("n")).map(line => line.slice(1));
    if (result.status !== 0 || paths.length !== 1 || !paths[0]) throw new Error(`Unknown PID ${pid} cwd`);
    return realpath(paths[0]);
  };
  function processBirth(pid: number) {
    return inspectLiveFixtureProcess(pid, () => {
      const result = windows
        ? queryWindowsProcess(
          `$p = Get-CimInstance Win32_Process -Filter 'ProcessId = ${pid}' -ErrorAction Stop; if ($p) { $p.CreationDate.ToUniversalTime().Ticks }`)
        : spawnSync("ps", ["-o", "stat=", "-o", "lstart=", "-p", String(pid)], { encoding: "utf8" });
      if (result.error) throw result.error;
      const output = result.stdout.trim();
      if (!windows && result.status === 1 && !output && !result.stderr.trim()) return "";
      if (result.status !== 0) throw new Error(`Cannot read creation time for fixture PID ${pid}: ${result.stderr}`);
      if (windows) return output;
      const [state, ...birth] = output.split(/\s+/);
      return /^[ZX]/.test(state) ? "" : birth.join(" ");
    });
  }
  function providerProcessBirth(pid: number) {
    const birth = processBirth(pid);
    const provider = join(bin, windows ? "codex.cjs" : "codex");
    // Ensure the observed process is our recorder, then check that the PID did
    // not change hands between reading its creation time and command line.
    return birth && processCommand(pid).includes(provider) && processBirth(pid) === birth ? birth : "";
  }
  async function captureGuiOwner() {
    const directory = join(state, "projects", hash, "runtime/daemon");
    for (const name of await readdir(directory)) {
      if (!name.endsWith(".json")) continue;
      const endpointFile = join(directory, name), bytes = await readFile(endpointFile, "utf8");
      const endpoint = JSON.parse(bytes);
      if (endpoint.scope?.repo_hash !== hash || !endpoint.project_transport_url
        || await realpath(endpoint.scope.project_root) !== await realpath(project)) continue;
      if (!Number.isInteger(endpoint.pid) || endpoint.pid <= 0) throw new Error("Invalid fixture owner PID");
      if (endpoint.pid === child?.pid) {
        protectGuiOwner = true;
        throw new Error("Fixture owner identity overlaps GUI");
      }
      const birth = processBirth(endpoint.pid);
      const transport = new URL(endpoint.project_transport_url);
      if (transport.protocol !== "http:" || !["127.0.0.1", "[::1]"].includes(transport.hostname)
        || transport.username || transport.password || transport.pathname !== "/" || transport.search || transport.hash
        || typeof endpoint.auth_token !== "string" || !endpoint.auth_token)
        throw new Error("Fixture owner private transport unavailable");
      const response = await fetch(new URL("/private/project/command", transport), {
        method: "POST", redirect: "error", signal: AbortSignal.timeout(15_000),
        headers: { Authorization: `Bearer ${endpoint.auth_token}`, "Content-Type": "application/json" },
        body: JSON.stringify({ project_key: hash, command: { type: "health" } }),
      });
      const health = await response.json();
      if (!response.ok || !birth || processBirth(endpoint.pid) !== birth
        || health.pid !== endpoint.pid || health.project_key !== hash
        || health.startup_intent !== "gui_managed" || !(health.gui_presence_count >= 1)
        || !(health.host_started_at > 0) || typeof health.host_instance_id !== "string" || !health.host_instance_id || health.draining
        || await readFile(endpointFile, "utf8") !== bytes) throw new Error("Fixture GUI owner identity changed before restart");
      return { pid: endpoint.pid as number, birth, host_started_at: health.host_started_at,
        host_instance_id: health.host_instance_id, project_key: hash,
        startup_intent: health.startup_intent, gui_presence_count: health.gui_presence_count };
    }
    throw new Error("Fixture has no authenticated GUI-managed owner to drain");
  }
  async function stopGui(signalFree = false) {
    let timedOut = false;
    if (!protectGuiOwner && child?.pid && child.exitCode === null && child.signalCode === null) {
      const current = child;
      if (!signalFree) current.kill("SIGTERM");
      // A signal-free stop waits for the browser-disconnect QuitApp, which only
      // starts after the 5 s reconnect grace; 8 s would leave ~3 s for cleanup.
      const deadline = Date.now() + (signalFree ? 15_000 : 8_000);
      while (current.exitCode === null && current.signalCode === null && Date.now() < deadline) await delay(100);
      if (current.exitCode === null && current.signalCode === null) {
        timedOut = true;
        current.kill("SIGKILL");
        const forcedDeadline = Date.now() + 8_000;
        while (current.exitCode === null && current.signalCode === null && Date.now() < forcedDeadline) await delay(100);
      }
    }
    if (child?.pid && processCommand(child.pid)) {
      throw new Error(`Fixture gwt process ${child.pid} remained after shutdown`);
    }
    if (signalFree && timedOut) throw new Error("Fixture signal-free GUI shutdown timed out");
  }
  async function stop(afterGuiStop?: () => Promise<void>, options: ShutdownOptions = {}) {
    const failures: unknown[] = [];
    try { await stopGuiAndProviders(afterGuiStop, options); } catch (error) { failures.push(error); }
    try { await stopCapacityFixture(); } catch (error) { failures.push(error); }
    // Let the existing graceful shutdown assertions run before enforcing fixture
    // cleanup, even when an assertion, callback or evidence attachment failed.
    const reap = reapProcesses;
    reapProcesses = undefined;
    try { await reap?.(); } catch (error) { failures.push(error); }
    if (failures.length === 1) throw failures[0];
    if (failures.length) throw new AggregateError(failures, "Fixture cleanup failed");
  }
  async function stopGuiAndProviders(afterGuiStop?: () => Promise<void>, options: ShutdownOptions = {}) {
    let browserError: Error | undefined;
    let afterGuiStopError: Error | undefined;
    const guiErrors: unknown[] = [];
    const ownedGui = child;
    const ownedPid = ownedGui?.pid;
    const captureRestore = setup.restoreDiagnostics && ownedPid;
    if (captureRestore) {
      try { await attachRestoreState("before-stop", !!options.signalFree); } catch (error) { guiErrors.push(error); }
    }
    let shutdownOffset: number | undefined;
    let windowsOwner: Awaited<ReturnType<typeof captureGuiOwner>> | undefined;
    const ownerObservationSupported = process.platform === "darwin" || process.platform === "linux";
    const providerPaths = [join(bin, windows ? "codex.cjs" : "codex"), join(bin, windows ? "claude.cjs" : "claude")];
    let owner: { pid: number; birth: number; instance: string; startup_intent: "gui_managed" | "standalone"; natural: boolean | null } | null = null;
    let ownerCaptureFailed = false;
    let ownerCaptureCause: string | undefined;
    let ownerError: Error | undefined;
    const ownerHealthObservations: Record<string, unknown>[] = [];
    const ownerHealthFields = (health: Record<string, unknown>) => {
      const count = (value: unknown) => typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : null;
      const flag = (value: unknown) => typeof value === "boolean" ? value : null;
      return { gui_presence_count: count(health.gui_presence_count), panes: count(health.panes),
        pending_transport: count(health.pending_transport), draining: flag(health.draining),
        reconciliation_required: flag(health.reconciliation_required),
        reconciliation_retry_pending: flag(health.reconciliation_retry_pending),
        reconciliation_needs_human: flag(health.reconciliation_needs_human) };
    };
    let sampleOwnerHealth: ((signal: AbortSignal) => Promise<Record<string, unknown>>) | undefined;
    if (ownedPid && ownerObservationSupported && !coldCleanupFailed && !protectGuiOwner) {
      try {
        const descriptorDirectory = join(state, "projects", hash, "runtime", "daemon");
        const projectRoot = await realpath(project);
        let descriptorFiles: string[] = [];
        try {
          descriptorFiles = await readdir(descriptorDirectory);
        } catch (error) {
          if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
        }
        let descriptor, descriptorFile: string | undefined;
        for (const file of descriptorFiles.filter(file => file.endsWith(".json"))) {
          const candidate = JSON.parse(await readFile(join(descriptorDirectory, file), "utf8"));
          if (typeof candidate?.scope?.project_root !== "string") throw new Error("Fixture owner descriptor scope unavailable");
          if (await realpath(candidate.scope.project_root) !== projectRoot) continue;
          if (descriptor !== undefined) throw new Error("Fixture owner descriptor is ambiguous");
          descriptor = candidate;
          descriptorFile = file;
        }
        if (descriptor === undefined
          && (await launches()).some(launch => providerPaths.some(path => processCommand(launch.pid).includes(path))))
          throw new Error("Fixture owner descriptor unavailable while owned recorder remains");
        if (descriptor !== undefined) {
          if (!Number.isSafeInteger(descriptor.pid) || descriptor.pid <= 0
            || !["gui_managed", "standalone"].includes(descriptor.startup_intent) || descriptor.scope?.repo_hash !== hash
            || typeof descriptor.scope.worktree_hash !== "string"
            || descriptorFile !== `${descriptor.scope.worktree_hash}.json` || descriptor.scope.target !== "host")
            throw new Error("Fixture owner descriptor identity mismatch");
          if (descriptor.pid === ownedPid) {
            protectGuiOwner = true;
            throw new Error("Fixture owner identity overlaps GUI");
          }
          const observed = await readProcessState(descriptor.pid);
          if (observed) {
            const executable = process.platform === "linux"
              ? await realpath(`/proc/${descriptor.pid}/exe`)
              : spawnSync("ps", ["-p", String(descriptor.pid), "-o", "comm="], { encoding: "utf8", timeout: 5_000 });
            const executablePath = typeof executable === "string" ? executable
              : !executable.error && executable.status === 0 ? await realpath(executable.stdout.trim()) : null;
            if (executablePath !== await realpath(gwtd) || await processCwd(descriptor.pid) !== await realpath(project))
              throw new Error("Fixture owner executable or cwd mismatch");
            const transport = new URL(descriptor.project_transport_url);
            if (transport.protocol !== "http:" || !["127.0.0.1", "[::1]"].includes(transport.hostname)
              || transport.username || transport.password || transport.pathname !== "/" || transport.search || transport.hash
              || typeof descriptor.auth_token !== "string" || !descriptor.auth_token)
              throw new Error("Fixture owner private transport unavailable");
            const response = await fetch(new URL("/private/project/command", transport), {
              method: "POST", redirect: "error", signal: AbortSignal.timeout(5_000),
              headers: { Authorization: `Bearer ${descriptor.auth_token}`, "Content-Type": "application/json" },
              body: JSON.stringify({ project_key: hash, command: { type: "health" } }),
            });
            if (!response.ok) throw new Error("Fixture owner health unavailable");
            const health = await response.json();
            if (health.pid !== descriptor.pid || health.project_key !== hash || !["gui_managed", "standalone"].includes(health.startup_intent)
              || health.host_started_at !== observed.birth || typeof health.host_instance_id !== "string" || !health.host_instance_id
              || (await readProcessState(descriptor.pid))?.birth !== observed.birth)
              throw new Error("Fixture owner physical identity changed");
            owner = { pid: descriptor.pid, birth: observed.birth, instance: health.host_instance_id,
              startup_intent: health.startup_intent, natural: health.startup_intent === "gui_managed" ? false : null };
            ownerHealthObservations.push({ at: new Date().toISOString(), phase: "before_gui_stop",
              status: "observed", ...ownerHealthFields(health) });
            const capturedOwner = owner;
            const authToken: string = descriptor.auth_token;
            sampleOwnerHealth = async signal => {
              const response = await fetch(new URL("/private/project/command", transport), {
                method: "POST", redirect: "error", signal,
                headers: { Authorization: `Bearer ${authToken}`, "Content-Type": "application/json" },
                body: JSON.stringify({ project_key: hash, command: { type: "health" } }),
              });
              if (!response.ok) return { status: "unavailable" };
              const health = await response.json();
              if (health?.pid !== capturedOwner.pid || health.project_key !== hash
                || health.host_started_at !== capturedOwner.birth || health.host_instance_id !== capturedOwner.instance
                || health.startup_intent !== capturedOwner.startup_intent) return { status: "identity_changed" };
              return { status: "observed", ...ownerHealthFields(health) };
            };
          }
        }
      } catch {
        // Never include descriptor or HTTP error content: it can contain the private bearer.
        ownerCaptureFailed = true;
        ownerError = new Error("Fixture owner capture failed");
      }
    }
    if (ownedPid && windows && options.signalFree && !coldCleanupFailed && !protectGuiOwner) {
      try { windowsOwner = await captureGuiOwner(); }
      catch (error) {
        ownerCaptureFailed = true;
        // Only the system error code or error class: messages can carry endpoint details.
        const code = (error as NodeJS.ErrnoException)?.code;
        ownerCaptureCause = typeof code === "string" ? code : error instanceof Error ? error.name : "unknown";
        ownerError = new Error("Fixture owner capture failed");
      }
    }
    if (options.signalFree) {
      try { shutdownOffset = (await shutdownEvents()).length; }
      catch (error) { guiErrors.push(error); }
    }
    // Capture the owner before the last browser document can start its drain.
    try { await disconnectFixtureBrowser(options); }
    catch { browserError = new Error("Fixture browser unload failed"); }
    try {
      try { await stopGui(options.signalFree); } catch (error) { guiErrors.push(error); }
      if (options.signalFree && shutdownOffset !== undefined) {
        try { await proveGuiShutdown(ownedGui, shutdownOffset); } catch (error) { guiErrors.push(error); }
      }
      if (afterGuiStop) {
        try {
          if (!ownedGui?.pid || child !== ownedGui || (ownedGui.exitCode === null && ownedGui.signalCode === null))
            throw new Error("Fixture GUI exit is unconfirmed before Host drain");
          await afterGuiStop();
        } catch (error) {
          afterGuiStopError = error instanceof Error ? error : new Error("Fixture post-GUI shutdown callback failed");
        }
      }
      if (windowsOwner) {
        let exited = false;
        try {
          const deadline = Date.now() + 45_000;
          while (processBirth(windowsOwner.pid) === windowsOwner.birth && Date.now() < deadline) await delay(100);
          exited = processBirth(windowsOwner.pid) !== windowsOwner.birth;
          if (!exited) throw new Error("Fixture owner natural reap not observed before deadline");
        } catch { ownerError = new Error("Fixture owner natural reap not observed before deadline"); }
        try {
          await testInfo.attach("fixture-cold-owner-drain", {
            body: JSON.stringify({ ...windowsOwner, exited }), contentType: "application/json",
          });
        } catch (error) { guiErrors.push(error); }
      }
      if (owner?.startup_intent === "gui_managed") {
        const waitStarted = performance.now();
        let healthSamples = 0, healthStopped = false;
        let healthRequest: AbortController | undefined;
        let healthPending: Promise<void> | undefined;
        const sampleHealth = () => {
          if (!sampleOwnerHealth || healthPending || healthSamples >= 30 || healthStopped) return;
          healthSamples += 1;
          const request = new AbortController();
          healthRequest = request;
          const timeout = setTimeout(() => request.abort(), 500);
          const at = new Date().toISOString(), elapsed_ms = Math.round(performance.now() - waitStarted);
          // Diagnostics must not serialize the private endpoint, bearer, or raw errors.
          healthPending = sampleOwnerHealth(request.signal).catch(() => ({ status: "unavailable" })).then(observation => {
            if (!healthStopped) ownerHealthObservations.push({ at, phase: "waiting_for_owner_exit", elapsed_ms, ...observation });
          }).finally(() => { clearTimeout(timeout); healthRequest = undefined; healthPending = undefined; });
        };
        const healthTimer = setInterval(sampleHealth, 1_000);
        try {
          const deadline = performance.now() + 30_000;
          sampleHealth();
          while (performance.now() < deadline) {
            const current = await readProcessState(owner.pid);
            if (performance.now() >= deadline) break;
            if (!current || current.birth !== owner.birth) {
              owner.natural = true;
              ownerHealthObservations.push({ at: new Date().toISOString(), phase: "waiting_for_owner_exit",
                elapsed_ms: Math.round(performance.now() - waitStarted), status: current ? "process_identity_changed" : "process_absent" });
              break;
            }
            await delay(100);
          }
          if (!owner.natural) {
            ownerError = new Error("Fixture owner natural reap not observed before deadline");
          }
        } catch (error) {
          // A probe failure is not a missed deadline. Record only the error
          // code or class: messages are never serialized into diagnostics.
          const code = (error as NodeJS.ErrnoException)?.code;
          const cause = typeof code === "string" ? code : error instanceof Error ? error.name : "unknown";
          ownerHealthObservations.push({ at: new Date().toISOString(), phase: "waiting_for_owner_exit",
            elapsed_ms: Math.round(performance.now() - waitStarted), status: "process_probe_failed", cause });
          ownerError = new Error(`Fixture owner process probe failed (${cause})`);
        } finally {
          healthStopped = true;
          clearInterval(healthTimer);
          healthRequest?.abort();
          await healthPending;
        }
      }
      if (captureRestore) {
        try { await attachRestoreState("after-drain", !!options.signalFree); } catch (error) { guiErrors.push(error); }
        try { await attachRestoreLogs(); } catch (error) { guiErrors.push(error); }
      }
      // PTYs can create their own process groups; clean only recorded fixture
      // providers still carrying our unique argv-recorder path in their command.
      const providerPids: number[] = [];
      const providerPreFallback: unknown[] = [];
      for (const launch of coldCleanupFailed ? [] : await launches()) {
        const command = processCommand(launch.pid);
        const privatePathMatch = providerPaths.some(path => command.includes(path));
        // Diagnostic only: inspection failure is UNKNOWN and never changes the
        // existing exact-provider fallback or its cleanup authority.
        if (!windows) {
          try {
            const result = spawnSync("ps", ["-p", String(launch.pid), "-o", "lstart=", "-o", "ppid="], { encoding: "utf8" });
            const match = result.status === 0 && !result.error ? result.stdout.trim().match(/^(.*?)\s+(\d+)$/) : null;
            providerPreFallback.push({ at: new Date().toISOString(), pid: launch.pid, session_id: launch.gwt_session_id,
              private_path_match: privatePathMatch, birth: match?.[1] ?? null, parent_pid: match ? Number(match[2]) : null,
              state: match ? "observed" : result.status === 1 && !result.error && !result.stdout.trim() && !result.stderr.trim() ? "absent" : "unknown" });
          } catch { providerPreFallback.push({ at: new Date().toISOString(), pid: launch.pid, state: "unknown" }); }
        } else providerPreFallback.push({ at: new Date().toISOString(), pid: launch.pid, state: "unknown_unsupported" });
        if (privatePathMatch) {
          providerPids.push(launch.pid);
          try { process.kill(launch.pid, "SIGTERM"); } catch { /* exited */ }
        }
      }
      await Promise.all(providerPids.map(async pid => {
        const deadline = Date.now() + 5_000;
        while (Date.now() < deadline) {
          const command = processCommand(pid);
          if (!providerPaths.some(path => command.includes(path))) return;
          await delay(100);
        }
        throw new Error(`Fixture provider ${pid} remained after shutdown`);
      }));
      // Cleanup only descendants recorded by this actor and carrying its unique HOME.
      const actorEvents = (await readFile(join(home, "switch-actor.jsonl"), "utf8").catch(() => ""))
        .split("\n").filter(Boolean).map(line => JSON.parse(line));
      for (const event of actorEvents) {
        if (!event.tree_child_pid) continue;
        const command = spawnSync("ps", ["-p", String(event.tree_child_pid), "-o", "command="], { encoding: "utf8" });
        if (command.stdout.includes("GWT_SWITCH_TREE_CHILD") && command.stdout.includes(home)) {
          try { process.kill(event.tree_child_pid, "SIGTERM"); } catch { /* exited */ }
        }
      }
      if (ownedPid) {
        const remaining = processCommand(ownedPid);
        await testInfo.attach("fixture-process-cleanup", { body: JSON.stringify({ pid: ownedPid, exited: !remaining,
          owner, owner_health_observations: ownerHealthObservations,
          ...(ownerObservationSupported || windowsOwner ? {} : { owner_observation: { status: "unsupported_platform", platform: process.platform, natural: null } }),
          ...(ownerCaptureFailed ? { owner_capture_failed: true } : {}),
          ...(ownerCaptureCause ? { owner_capture_cause: ownerCaptureCause } : {}), provider_pre_fallback: providerPreFallback }), contentType: "application/json" });
        if (remaining) throw new Error(`Fixture gwt process ${ownedPid} remained after shutdown`);
      }
      child = undefined;
    } catch (error) {
      const errors = [browserError, ownerError, afterGuiStopError, ...guiErrors].filter(failure => failure !== undefined);
      if (!errors.length) throw error;
      throw new AggregateError([...errors, new Error("Fixture physical cleanup failed")], "Fixture cleanup failed");
    }
    const errors = [browserError, ownerError, afterGuiStopError, ...guiErrors].filter(failure => failure !== undefined);
    if (errors.length === 1) throw errors[0];
    if (errors.length) throw new AggregateError(errors, "Fixture cleanup failed");
  }
  type ColdCensus = { project_key: string; host_id: string; observed_at: string;
    agents: { window_id: string; session_id: string; runtime_incarnation: number }[] };
  type ColdWitness = { session: string; childPid: number; childBirth: number; hostPid: number; hostBirth: number; incarnation: number; identity: string; window: string; cwd: string; providerPath: string };
  async function coldRestart(census: ColdCensus, options: ShutdownOptions) {
    if (!["darwin", "linux"].includes(process.platform)) throw new Error("Cold owner observation unsupported on this platform");
    const errors: unknown[] = [], witnesses: ColdWitness[] = [];
    const ownedGui = child;
    const ownedPid = child?.pid;
    const captureRestore = setup.restoreDiagnostics && ownedPid;
    const diagnosticErrors: unknown[] = [];
    if (captureRestore) {
      try { await attachRestoreState("before-stop", true); } catch (error) { diagnosticErrors.push(error); }
    }
    let shutdownOffset: number | undefined;
    const providerPaths = [join(bin, "codex"), join(bin, "claude")];
    const privateChild = async (witness: ColdWitness) => {
      const current = await readProcessState(witness.childPid);
      if (!current || current.birth !== witness.childBirth) return false;
      if (!processCommand(witness.childPid).includes(witness.providerPath))
        throw new Error(`Owned recorder ${witness.childPid} path changed`);
      return true;
    };
    let natural = false;
    const qualifyCohort = async (capture: boolean): Promise<ColdWitness[]> => {
      const qualified: ColdWitness[] = [];
      if (!ownedPid || !census || !Array.isArray(census.agents) || !census.agents.length || !Number.isFinite(Date.parse(census.observed_at)))
        throw new Error("Cold owner census unavailable");
      const host = /^(\d+):(\d+)$/.exec(census.host_id || "");
      if (!host || census.project_key !== hash) throw new Error("Cold owner host identity unavailable");
      const hostPid = Number(host[1]), hostBirth = Number(host[2]);
      if (!Number.isSafeInteger(hostPid) || hostPid <= 0 || !Number.isSafeInteger(hostBirth) || hostBirth <= 0)
        throw new Error("Cold owner host identity invalid");
      if (hostPid === ownedPid) {
        protectGuiOwner = true;
        throw new Error("Cold owner identity overlaps GUI; refusing to signal it");
      }
      const actualHost = await readProcessState(hostPid);
      if (!actualHost || actualHost.birth !== hostBirth) throw new Error("Cold owner birth changed");
      for (const launch of await launches()) {
        const matches = census.agents.filter(agent => agent.session_id === launch.gwt_session_id);
        const actualChild = await readProcessState(launch.pid);
        if (!actualChild) {
          if (matches.length) throw new Error("Current census recorder child is absent or unknown");
          continue;
        }
        const command = processCommand(launch.pid);
        const providerPath = providerPaths.find(path => command.includes(path));
        if (!providerPath) throw new Error("Live recorded child lacks private recorder path");
        if (matches.length !== 1 || !matches[0].window_id || !Number.isSafeInteger(matches[0].runtime_incarnation) || matches[0].runtime_incarnation <= 0)
          throw new Error("Live recorded child lacks exact current census");
        const session = launch.gwt_session_id;
        if (!session || !/^[0-9a-f-]{36}$/i.test(session)) throw new Error("Invalid owned Session id");
        const sidecar = JSON.parse(await readFile(join(home, ".gwt", "sessions", "runtime", String(hostPid), `${session}.json`), "utf8"));
        if (sidecar.child_pid !== launch.pid || sidecar.child_started_at !== actualChild.birth || sidecar.host_started_at !== hostBirth
          || sidecar.runtime_incarnation !== matches[0].runtime_incarnation || actualChild.parent !== hostPid)
          throw new Error("Cold owner runtime identity mismatch");
        if (Object.hasOwn(sidecar, "execution_identity")
          && (!sidecar.execution_identity || sidecar.execution_identity.session_id !== session
            || sidecar.execution_identity.execution_binding?.session_id !== session))
          throw new Error("Cold owner execution identity mismatch");
        const cwd = await processCwd(launch.pid), expectedCwd = await realpath(launch.cwd);
        if (cwd !== expectedCwd || !(cwd === home || cwd.startsWith(home + "/"))) throw new Error("Cold owner child cwd mismatch");
        if (qualified.some(witness => witness.session === session || witness.childPid === launch.pid))
          throw new Error("Duplicate cold owner recorder identity");
        const witness = { session, childPid: launch.pid, childBirth: actualChild.birth, hostPid, hostBirth,
          incarnation: matches[0].runtime_incarnation, identity: JSON.stringify(sidecar.execution_identity ?? null),
          window: matches[0].window_id, cwd, providerPath };
        qualified.push(witness);
        if (capture) witnesses.push(witness);
      }
      if (!qualified.length) throw new Error("Cold owner has no qualified live witness");
      return qualified;
    };
    try {
      await qualifyCohort(true);
      const current = await qualifyCohort(false);
      if (JSON.stringify(current) !== JSON.stringify(witnesses)) throw new Error("Cold owner cohort changed before GUI shutdown");
    } catch (error) { errors.push(error); }
    if (options.signalFree) {
      try { shutdownOffset = (await shutdownEvents()).length; }
      catch (error) { errors.push(error); }
    }

    // Always attempt each cleanup independently; no observer failure may skip
    // the GUI receipt or leave the handle assigned to this fixture.
    try { await disconnectFixtureBrowser(options); } catch (error) { errors.push(error); }
    try { await stopGui(options.signalFree); } catch (error) { errors.push(error); }
    if (options.signalFree && shutdownOffset !== undefined) {
      try { await proveGuiShutdown(ownedGui, shutdownOffset); } catch (error) { errors.push(error); }
    }
    if (!errors.length) {
      try {
        const deadline = performance.now() + 30_000;
        while (performance.now() < deadline) {
          const observations = await Promise.all(witnesses.map(async witness => ({ host: await readProcessState(witness.hostPid), child: await readProcessState(witness.childPid), witness })));
          if (performance.now() >= deadline) throw new Error("Cold owner natural reap not observed before deadline");
          if (observations.every(({ host, child, witness }) => (!host || host.birth !== witness.hostBirth)
            && (!child || child.birth !== witness.childBirth))) { natural = true; break; }
          await delay(100);
        }
        if (!natural) throw new Error("Cold owner natural reap not observed before deadline");
      } catch (error) { errors.push(error); }
    }
    if (captureRestore) {
      try { await attachRestoreState("after-drain", true); } catch (error) { diagnosticErrors.push(error); }
      try { await attachRestoreLogs(); } catch (error) { diagnosticErrors.push(error); }
    }
    errors.push(...diagnosticErrors);
    const providerPreFallback: unknown[] = [];
    for (const witness of witnesses) {
      try {
        const current = await readProcessState(witness.childPid);
        const same = current?.birth === witness.childBirth;
        providerPreFallback.push({ at: new Date().toISOString(), pid: witness.childPid, session_id: witness.session,
          state: !current ? "absent" : same ? "observed" : "replaced", birth: current?.birth ?? null,
          parent_pid: current?.parent ?? null, private_path_match: same ? await privateChild(witness) : false });
      } catch (error) {
        providerPreFallback.push({ at: new Date().toISOString(), pid: witness.childPid, state: "unknown" });
        errors.push(error);
      }
    }
    if (!natural) {
      for (const witness of witnesses) {
        try {
          if (await privateChild(witness)) {
            process.kill(witness.childPid, "SIGTERM");
            const deadline = performance.now() + 5_000;
            while (performance.now() < deadline && await privateChild(witness)) await delay(100);
            if (await privateChild(witness)) throw new Error(`Owned recorder ${witness.childPid} remained after cleanup`);
          }
        } catch (error) { errors.push(error); }
      }
    }
    try {
      const actorEvents = (await readFile(join(home, "switch-actor.jsonl"), "utf8").catch(() => ""))
        .split("\n").filter(Boolean).map(line => JSON.parse(line));
      for (const event of actorEvents) {
        if (!event.tree_child_pid) continue;
        try {
          const command = spawnSync("ps", ["-p", String(event.tree_child_pid), "-o", "command="], { encoding: "utf8" });
          if (command.error) throw command.error;
          if (command.stdout.includes("GWT_SWITCH_TREE_CHILD") && command.stdout.includes(home)) {
            try { process.kill(event.tree_child_pid, "SIGTERM"); } catch { /* exited */ }
          }
        } catch (error) { errors.push(error); }
      }
    } catch (error) { errors.push(error); }
    try {
      if (ownedPid) {
        let exited = false;
        try {
          exited = !processCommand(ownedPid);
          if (!exited) errors.push(new Error(`Fixture gwt process ${ownedPid} remained after shutdown`));
        } catch (error) { errors.push(error); }
        try {
          await testInfo.attach("fixture-process-cleanup", { body: JSON.stringify({ pid: ownedPid, exited,
            provider_pre_fallback: providerPreFallback, cold_owner: { natural, witnesses: witnesses.map(({ identity: _identity, window: _window, cwd: _cwd, providerPath: _providerPath, ...witness }) => witness) } }), contentType: "application/json" });
        } catch (error) { errors.push(error); }
      } else errors.push(new Error("Cold GUI PID unavailable"));
    } finally {
      if (child && (child.exitCode !== null || child.signalCode !== null)) child = undefined;
    }
    if (errors.length) {
      // A later ordinary finally must not signal an unqualified old child.
      coldCleanupFailed = true;
      throw new AggregateError(errors, "Cold owner restart or cleanup failed");
    }
    return start();
  }
  async function start() {
    const urlFile = join(home, `url-${++incarnation}.txt`);
    const logFile = join(home, `gwt-${incarnation}.log`);
    const stream = createWriteStream(logFile);
    logFinished = new Promise(resolve => {
      stream.once("finish", () => resolve(undefined));
      stream.once("error", resolve);
    });
    try {
      await armProcessCleanup();
      await startCapacityFixture();
      child = spawn(gwt, ["--no-tray", "--no-open"], {
        cwd: project, windowsHide: true, stdio: ["ignore", "pipe", "pipe"],
        // Keep executing checkout binaries and identify this fixture even when
        // verify.run has already removed its temporary cwd.
        argv0: windows ? undefined : join(bin, "gwt"),
        env: { ...env, GWT_BROWSER_URL_FILE: urlFile, ...(windows ? {} : { GWT_BIN_PATH: join(bin, "gwtd") }) },
      });
      const current = child;
      let failure: Error | undefined;
      current.on("error", error => { failure = error; });
      current.stdout?.pipe(stream, { end: false });
      current.stderr?.pipe(stream, { end: false });
      current.on("close", () => stream.end());
      const deadline = Date.now() + 60_000;
      while (Date.now() < deadline) {
        if (failure) throw failure;
        if (current.exitCode !== null || current.signalCode !== null) throw new Error(`Fresh gwt exited; see ${logFile}`);
        let readyUrl: string | undefined;
        try {
          const candidate = (await readFile(urlFile, "utf8")).trim();
          if (candidate && (await fetch(candidate, { method: "HEAD", signal: AbortSignal.timeout(2_000) })).ok) {
            readyUrl = candidate;
          }
        } catch { /* Fresh process has not published its URL yet. */ }
        if (readyUrl) {
          url = readyUrl;
          await testInfo.attach("exact-relaunch-fixture", {
            body: JSON.stringify({ home, argvLog, checkout: root, project, url, pid: current.pid }), contentType: "application/json",
          });
          return url;
        }
        await delay(100);
      }
      throw new Error(`Fresh gwt readiness timed out; see ${logFile}`);
    } catch (error) {
      if (!child?.pid) stream.end();
      await stop();
      throw error;
    }
  }
  await armProcessCleanup();
  try { await setup.beforeStart?.({ home, project, env, preferences }); }
  catch (error) {
    await stop();
    throw error;
  }
  await start();
  return { get url() { return url; }, get ownedPid() { return child?.pid; }, home, project, branch, preferences, argvLog, launches,
    processBirth, providerProcessBirth, start, stopGui, stop,
    async restart(options: ShutdownOptions & { coldOwner?: ColdCensus } = {}) {
      if (options.coldOwner) return coldRestart(options.coldOwner, options);
      await stop(undefined, options); return start();
    } };
}
