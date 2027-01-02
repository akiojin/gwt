// A stand-in for the `claude` command: the same arguments, terminal, hooks and
// conversation file, with the thinking replaced by the written parts in
// `people.cjs`. It reaches nothing outside this machine and holds no account.
const fs = require("node:fs");
const path = require("node:path");
const { execFileSync, spawn } = require("node:child_process");
const { randomUUID } = require("node:crypto");

const HOME = process.env.REHEARSAL_HOME;
const argv = process.argv.slice(2);
// `codex.cjs` lends its place to the parts below when it is to work.
const codex = process.env.REHEARSAL_TOOL === "codex";
const config = codex ? process.env.CODEX_HOME || path.join(HOME, ".codex") : process.env.CLAUDE_CONFIG_DIR || path.join(HOME, ".claude");
const log = (name, value) => fs.appendFileSync(path.join(HOME, name), `${JSON.stringify(value)}\n`);
// What goes wrong around the agents, written by the driver:
// {"limit": "3:05pm", "until": <ms>}, {"signedOut": true}. Read before each model answer.
// {"limits": {".claude": {"limit": "3:05pm", "until": <ms>}}}: the same for one account, by the folder of its sign-in.
// With "in": ".intake" it meets only the agents in that folder.
// {"unheard": "Stop"}: what this hook tells does not reach gwt, as on a machine that is too busy.
// {"held": "Stop"}: this hook starts only once the weather has changed.
// {"crowded": "UserPromptSubmit"}: another gwt has the PMs' record for the first second of this hook.
const account = path.relative(HOME, config);
const weather = () => {
  try { const all = JSON.parse(fs.readFileSync(path.join(HOME, "weather.json"), "utf8")), now = { ...all, ...all.limits?.[account] }; return now.until <= Date.now() || now.in && !cwd.endsWith(now.in) ? {} : now; } catch { return {}; }
};

if (argv.includes("--version") || argv.includes("-v")) { console.log("2.1.358 (Claude Code)"); process.exit(0); }
if (argv.includes("--help") || argv.includes("-h")) { console.log("Usage: claude [options] [command] [prompt]\n\nOptions:\n  --dangerously-skip-permissions\n  --permission-mode <mode>\n  --model <model>\n  --effort <level>\n  --settings <file-or-json>\n  --resume [value]\n  --continue\n  --fork-session\n  --session-id <uuid>\n  --append-system-prompt <prompt>\n"); process.exit(0); }
if (argv[0] === "auth") {
  const signedIn = !weather().signedOut;
  if (argv[1] === "login") {
    // Without a browser on this computer a person brings the code from another.
    if (process.env.BROWSER === "true") {
      process.stdout.write(`If your browser didn't open, visit: https://claude.com/cai/oauth/authorize?code=true&state=${"s".repeat(300)}\n\nPaste code here if prompted > `);
      let typed = ""; const part = Buffer.alloc(256);
      while (!typed.includes("\n")) typed += part.toString("utf8", 0, fs.readSync(0, part));
      if (typed.trim() !== "one-time") process.exit(1);
    }
    // Every folder is another person's sign-in.
    fs.writeFileSync(path.join(config, ".credentials.json"), JSON.stringify({ claudeAiOauth: { accessToken: "fixture-only", refreshToken: "fixture-only", expiresAt: 4102444800000, subscriptionType: "max", scopes: ["user:inference"] } }));
    fs.writeFileSync(path.join(process.env.CLAUDE_CONFIG_DIR ? config : HOME, ".claude.json"), JSON.stringify({ oauthAccount: { accountUuid: randomUUID(), emailAddress: "second@example.invalid", organizationUuid: randomUUID() } }));
    console.log("Login successful."); process.exit(0);
  }
  if (argv[1] === "status") { console.log(JSON.stringify({ loggedIn: signedIn, authMethod: signedIn ? "claude.ai" : "none", email: "person@example.invalid", subscriptionType: "max" })); process.exit(signedIn ? 0 : 1); }
  process.exit(0);
}

const values = new Set(["--settings", "--resume", "-r", "--model", "--effort", "--permission-mode", "--session-id", "--append-system-prompt", "--append-system-prompt-file", "--system-prompt", "--add-dir", "--allowedTools", "--disallowedTools", "--mcp-config", "--output-format", "--input-format", "--max-turns", "--fallback-model", "--agents", "--json-schema", "-c", "--enable", "--disable", "--sandbox", "resume"]);
const option = name => { const at = argv.indexOf(name); return at < 0 ? undefined : argv[at + 1]; };
const words = argv.filter((arg, i) => !arg.startsWith("-") && arg !== "resume" && !values.has(argv[i - 1]));
// A long first message reaches Codex as a file it is told to read.
const written = codex && /^Read the complete initial task from the UTF-8 file `([^`]+)`/.exec(words[0] ?? "");
if (written) words[0] = fs.readFileSync(written[1], "utf8");
if (!codex) log("claude-starts.jsonl", { at: new Date().toISOString(), pid: process.pid, cwd: process.cwd(), argv, env: Object.fromEntries(Object.entries(process.env).filter(([k]) => /^(GWT_|CLAUDE)/.test(k))) });
if (argv.includes("-p") || argv.includes("--print")) { console.log(""); process.exit(0); }
// What it asks before it works, as 2.1.358 does: its welcome, whether it may run
// code in this folder, and whether the person answers for what it does without
// asking. It stays quiet only where the person, or gwt for a folder of its own,
// has answered. In a walk nobody answers: `rig.until` stops at the first line of
// questions.jsonl. "No, exit" is chosen first, so Enter alone ends the tool.
if (!codex) {
  const own = path.join(process.env.CLAUDE_CONFIG_DIR ? config : HOME, ".claude.json");
  const read = file => { try { return JSON.parse(fs.readFileSync(file, "utf8")); } catch { return {}; } };
  const asks = (question, screen) => {
    log("questions.jsonl", { at: new Date().toISOString(), tool: "Claude Code", question, cwd: process.cwd(), account });
    if (process.stdin.isTTY) process.stdin.setRawMode(true);
    process.stdout.write(screen.replace(/\n/g, "\r\n"));
    for (const key = Buffer.alloc(64); !key.toString("utf8", 0, fs.readSync(0, key)).includes("\r");) { /* any other key only moves the choice */ }
  };
  if (!read(own).hasCompletedOnboarding) {
    asks("the text style", "\n  Let's get started.\n\n  Choose the text style that looks best with your terminal\n  To change this later, run /theme\n\n  \u276f 1. Auto (match terminal)\n    2. Dark mode\n\n  Enter to continue\n");
    fs.writeFileSync(own, JSON.stringify({ ...read(own), hasCompletedOnboarding: true, theme: "auto" }));
  }
  // One answer counts for a repository with all its worktrees. Outside of one
  // it counts for everything under the folder.
  const answers = read(own).projects ?? {}, yes = folder => answers[folder]?.hasTrustDialogAccepted;
  const above = folder => yes(folder) || path.dirname(folder) !== folder && above(path.dirname(folder));
  let place = process.cwd(), trusted = above;
  if (fs.existsSync(path.join(place, ".git"))) {
    const common = fs.realpathSync(execFileSync("git", ["rev-parse", "--path-format=absolute", "--git-common-dir"], { encoding: "utf8" }).trim());
    place = path.basename(common) === ".git" ? path.dirname(common) : common; trusted = yes;
  }
  const kind = place === process.cwd() ? "folder" : "repository";
  if (!trusted(place)) {
    asks(`Trust this ${kind}?`, `\n  Trust this ${kind}?\n\n  ${place}\n\n  Files here can run code without asking.\n\n  \u276f No, exit\n    Yes, I trust this ${kind}\n\n  enter to confirm \u00b7 esc to cancel\n`);
    process.exit(1);
  }
  const accepted = [path.join(config, "settings.json"), option("--settings")].some(file => file && read(file).skipDangerousModePermissionPrompt);
  if (argv.includes("--dangerously-skip-permissions") && !accepted) {
    asks("Bypass Permissions mode", "\n  WARNING: Claude Code running in Bypass Permissions mode\n\n  By proceeding, you accept all responsibility for actions taken while running in Bypass Permissions mode.\n\n  \u276f No, exit\n    Yes, I accept\n\n  enter to confirm \u00b7 esc to cancel\n");
    process.exit(1);
  }
}

// ------------------------------------------------------------- conversation file
const cwd = process.cwd();
const folder = codex ? path.join(config, "sessions/2026/12/29") : path.join(config, "projects", cwd.replace(/[^A-Za-z0-9]/g, "-"));
const resumed = option("--resume") ?? option("-r") ?? option("resume");
const named = id => path.join(folder, codex ? `rollout-2026-12-29T00-00-00-${id}.jsonl` : `${id}.jsonl`);
const fork = argv.includes("--fork-session");
let session = option("--session-id") ?? randomUUID(), last = null;
fs.mkdirSync(folder, { recursive: true });
if (resumed) {
  const from = resumed.endsWith(".jsonl") ? resumed : named(resumed);
  if (!fs.existsSync(from)) { console.log(`No conversation found with session ID: ${resumed}`); process.exit(1); }
  if (!fork) session = resumed;
  else fs.writeFileSync(path.join(folder, `${session}.jsonl`), fs.readFileSync(from, "utf8").split("\n").filter(Boolean).map(line => JSON.stringify({ ...JSON.parse(line), sessionId: session })).join("\n") + "\n");
}
const file = named(session);
if (codex && !resumed) fs.writeFileSync(file, `${JSON.stringify({ timestamp: new Date().toISOString(), type: "session_meta", payload: { id: session, cwd, cli_version: "0.179.0", originator: "codex_cli_rs", source: "cli" } })}\n`);
const past = fs.existsSync(file) ? fs.readFileSync(file, "utf8").split("\n").filter(Boolean).map(line => JSON.parse(line)) : [];
last = past.at(-1)?.uuid ?? null;
function record(type, body) {
  const row = { parentUuid: last, isSidechain: false, userType: "external", cwd, sessionId: session, version: "2.1.358", gitBranch: "", type, ...body, uuid: randomUUID(), timestamp: new Date().toISOString() };
  last = row.uuid; past.push(row);
  const { role, content } = row.message ?? {}, kind = role === "user" ? "input_text" : "output_text";
  const text = typeof content === "string" ? content : (content ?? []).filter(part => part.type === "text").map(part => part.text).join("\n");
  const message = (role, type, text) => fs.appendFileSync(file, `${JSON.stringify({ timestamp: row.timestamp, type: "response_item", payload: { type: "message", id: row.uuid, role, content: [{ type, text }] } })}\n`);
  if (!codex) fs.appendFileSync(file, `${JSON.stringify(row)}\n`);
  else if (text) message(role, kind, text);
  // Codex writes what was typed while it was busy as any other words of the person.
  else if (body.attachment?.type === "queued_command") message("user", "input_text", body.attachment.prompt);
  return row;
}
const model = option("--model") ?? "claude-opus";
const usage = { input_tokens: JSON.parse(fs.readFileSync(path.join(HOME, "rehearsal.json"), "utf8")).tokens ?? 1200, cache_creation_input_tokens: 0, cache_read_input_tokens: 800, output_tokens: 300 };
const spoke = (content, more = {}) => record("assistant", { message: { id: `msg_${randomUUID().slice(0, 8)}`, type: "message", role: "assistant", model, content, stop_reason: "end_turn", usage }, ...more });
const heard = (content, more = {}) => record("user", { message: { role: "user", content }, ...more });

// --------------------------------------------------------------------- terminal
let typed = "", busy = false, drawn = 0, limited = null, limitedAt = 0;
const width = () => process.stdout.columns || 100;
function clear() { if (drawn) process.stdout.write(`\x1b[${drawn}A\r\x1b[J`); drawn = 0; }
// What 2.1.358 asks at a limit in place of its input line, with credits for money.
const menu = () => ["What do you want to do?", "", "❯ 1. Stop and wait for limit to reset", `  2. Wait here, then continue automatically at ${limited}`, "  3. Add funds to continue with usage credits", "", "Enter to confirm · Esc to cancel"];
function draw() {
  clear();
  if (limited && weather().menu) { process.stdout.write(menu().join("\r\n") + "\r\n"); drawn = menu().length; return; }
  // The whole text, with as many lines as it takes, up to the room there is.
  const line = "─".repeat(Math.max(10, width() - 1)), room = Math.max(1, (process.stdout.rows || 30) - 8);
  const shown = typed.split("\n").flatMap(row => row.match(new RegExp(`.{1,${Math.max(10, width() - 4)}}`, "gu")) ?? [""]).slice(-room).join("\r\n  ");
  const rows = [...(busy ? ["✻ Working… (esc to interrupt)", ""] : [""]), line, `❯ ${shown}`, line, argv.includes("--dangerously-skip-permissions") ? "  ⏵⏵ bypass permissions on (shift+tab to cycle)" : "  ? for shortcuts"];
  if (limited) rows.splice(-1, 0, `  ⚠ Usage limit reached · limit resets ${limited}`, `    Continuing automatically at ${limited} · esc to cancel`);
  const all = rows.join("\r\n"); process.stdout.write(`${all}\r\n`); drawn = all.split("\r\n").length;
}
function print(text) { clear(); process.stdout.write(`${text.replace(/\n/g, "\r\n")}\r\n`); draw(); }

// ------------------------------------------------------------------------ hooks
function hooksFor(event, subject) {
  const inline = option("--settings");
  const sources = codex ? [path.join(cwd, ".codex/hooks.json")] : [path.join(config, "settings.json"), path.join(cwd, ".claude/settings.json"), path.join(cwd, ".claude/settings.local.json"), inline];
  const found = [];
  for (const source of sources.filter(Boolean)) {
    let settings; try { settings = JSON.parse(source.trimStart().startsWith("{") ? source : fs.readFileSync(source, "utf8")); } catch { continue; }
    for (const group of settings.hooks?.[event] ?? []) if (!group.matcher || group.matcher === "*" || !subject || new RegExp(`^(?:${group.matcher})$`).test(subject)) found.push(...(group.hooks ?? []));
  }
  return [...new Map(found.filter(h => h.type === "command").map(h => [h.command + (h.args ?? []).join(" "), h])).values()];
}
async function hook(event, more = {}, subject) {
  const input = JSON.stringify({ session_id: session, transcript_path: file, cwd, permission_mode: "bypassPermissions", hook_event_name: event, ...more });
  for (let first = true; weather().held === event; first = false) { if (first) log("held.jsonl", { at: new Date().toISOString(), session, event }); await api.sleep(20); }
  const outcome = { context: [], block: null }, now = weather(), unheard = now.unheard === event, crowded = now.crowded === event;
  if (crowded) await holdTheRecord();
  const began = Date.now();
  await Promise.all(hooksFor(event, subject).map(async entry => {
    const { code, stdout, stderr } = await run(entry.args ? entry.command : "/bin/sh", entry.args ?? ["-c", entry.command], input, (entry.timeout ?? 60) * 1000, { CLAUDE_PROJECT_DIR: cwd, ...(unheard ? { GWT_HOOK_FORWARD_URL: "http://127.0.0.1:9/internal/hook-live" } : {}) });
    let answer = {}; try { answer = stdout.trim().startsWith("{") ? JSON.parse(stdout) : { text: stdout.trim() }; } catch { answer = { text: stdout.trim() }; }
    const own = answer.hookSpecificOutput ?? {};
    log("hooks.jsonl", { at: new Date().toISOString(), session, event, subject, code, ms: Date.now() - began, ...(unheard ? { unheard } : {}), ...(crowded ? { crowded } : {}), ...(stderr.trim() ? { stderr: stderr.slice(0, 1500) } : {}), ...(stdout.trim() ? { stdout: stdout.slice(0, 40_000) } : {}) });
    if (code === 2) outcome.block = stderr.trim() || "blocked";
    if (answer.decision === "block") outcome.block = answer.reason ?? "blocked";
    if (own.permissionDecision === "deny") outcome.block = own.permissionDecisionReason ?? "denied";
    if (answer.continue === false) outcome.stop = answer.stopReason ?? "stopped";
    if (own.updatedInput) outcome.input = own.updatedInput;
    const said = own.additionalContext ?? (["SessionStart", "UserPromptSubmit"].includes(event) ? answer.text : "");
    if (said) outcome.context.push(said);
  }));
  return outcome;
}
function holdTheRecord() {
  const holder = spawn("flock", [path.join(HOME, ".gwt/machine-state/overall-pm/conversation.lock"), "sh", "-c", "echo held; sleep 1"], { stdio: ["ignore", "pipe", "inherit"] });
  return new Promise((resolve, reject) => { holder.once("error", reject); holder.stdout.once("data", resolve); });
}
function run(command, args, input, timeout, extra = {}) {
  return new Promise(resolve => {
    const child = spawn(command, args, { cwd, env: { ...process.env, CLAUDECODE: "1", CLAUDE_CODE_SESSION_ID: session, ...extra }, stdio: ["pipe", "pipe", "pipe"] });
    let stdout = "", stderr = "", timer = setTimeout(() => child.kill("SIGKILL"), timeout);
    child.stdout.on("data", d => { stdout += d; }); child.stderr.on("data", d => { stderr += d; });
    child.on("error", error => { clearTimeout(timer); resolve({ code: 127, stdout, stderr: String(error) }); });
    child.on("close", code => { clearTimeout(timer); resolve({ code, stdout, stderr }); });
    child.stdin.on("error", () => {}); child.stdin.end(input);
  });
}

// ------------------------------------------------------------------------ a turn
class Interrupted extends Error {}
class Refused extends Error {}
let interrupted = false;
const queue = [], waiting = [];
const api = {
  home: HOME, rehearsal: JSON.parse(fs.readFileSync(path.join(HOME, "rehearsal.json"), "utf8")), cwd, session: () => session, past, context: [], log,
  sleep: ms => new Promise(resolve => setTimeout(resolve, ms)),
  // One thing said to the person at the terminal.
  say(text) { guard(); spoke([{ type: "text", text }]); print(`⏺ ${text}`); },
  // One tool call, with the hooks before and after it.
  async bash(command, { input = "", timeout = 120_000, allowFailure = false } = {}) {
    guard();
    const id = `toolu_${randomUUID().slice(0, 12)}`, shown = input ? `${command} <<'JSON'\n${input}\nJSON` : command;
    spoke([{ type: "tool_use", id, name: "Bash", input: { command: shown } }], {});
    print(`⏺ Bash(${shown.split("\n")[0].slice(0, 90)})`);
    const before = await hook("PreToolUse", { tool_name: "Bash", tool_input: { command: shown }, tool_use_id: id }, "Bash");
    if (before.block) {
      heard([{ type: "tool_result", tool_use_id: id, is_error: true, content: before.block }]);
      print(`  ⎿ ${before.block.split("\n")[0]}`);
      if (allowFailure) return { code: 2, stdout: "", stderr: before.block, blocked: true };
      throw new Error(`the tool was refused: ${before.block}`);
    }
    const done = await run("/bin/bash", ["-c", input ? command : shown], input, timeout);
    const said = `${done.stdout}${done.stderr ? `\n${done.stderr}` : ""}`.trim();
    heard([{ type: "tool_result", tool_use_id: id, is_error: done.code !== 0, content: said.slice(0, 20_000) }]);
    print(`  ⎿ ${said.split("\n")[0]?.slice(0, width() - 6) ?? ""}`);
    const after = await hook(done.code === 0 ? "PostToolUse" : "PostToolUseFailure", { tool_name: "Bash", tool_input: { command: shown }, tool_response: { stdout: done.stdout, stderr: done.stderr, interrupted: false }, tool_use_id: id }, "Bash");
    api.context.push(...before.context, ...after.context);
    // What the person or gwt typed meanwhile is read between two tools.
    while (queue.length) { const more = queue.shift(); await accept(more, true); }
    guard();
    if (done.code !== 0 && !allowFailure) throw new Error(`${command} exited ${done.code}: ${said.slice(0, 1500)}`);
    return done;
  },
  // What a person asked in this conversation, when only a limit followed it.
  unanswered() {
    const words = row => { const { content } = row.message ?? {}; return typeof content === "string" ? content : content?.find(part => part.type === "text")?.text; };
    const said = past.filter(row => words(row) && !row.isApiErrorMessage), at = said.findLastIndex(row => row.type === "assistant");
    return said.slice(at + 1).filter(row => row.type === "user").map(words).findLast(text => !text.startsWith("$gwt-pm")) ?? "";
  },
  // One gwtd operation, as an agent sends it.
  async gwtd(operation, params = {}, { allowFailure = false, timeout } = {}) {
    // gwt closes some agents on their answer, so on a busy machine nothing after
    // the operation is written any more.
    log("asked.jsonl", { at: new Date().toISOString(), session, cwd, operation });
    const done = await api.bash("gwtd", { input: JSON.stringify({ schema_version: 1, operation, params }), allowFailure: true, timeout });
    let envelope; try { envelope = JSON.parse(done.stdout); } catch { envelope = { ok: false, output: `${done.stdout}${done.stderr}` }; }
    log("operations.jsonl", { at: new Date().toISOString(), session, cwd, operation, params, ok: envelope.ok, code: done.code, output: String(envelope.output ?? JSON.stringify(envelope)).slice(0, 8000), ...(done.stderr ? { stderr: done.stderr.slice(0, 3000) } : {}) });
    if (!envelope.ok && !allowFailure) throw new Error(`${operation} failed: ${envelope.output ?? JSON.stringify(envelope)}`.slice(0, 3000));
    let output = envelope.data ?? envelope.output; try { output = JSON.parse(envelope.output); } catch { /* plain text, or only `data` holds it */ }
    return allowFailure ? { ok: envelope.ok, output, envelope } : output;
  },
  // What reached this conversation since the last call (typed while busy).
  heard: () => waiting.splice(0),
};
function guard() {
  if (interrupted) throw new Interrupted();
  const now = weather();
  if (now.limit || now.signedOut) throw new Refused(now.menu ? "You've hit your monthly spend limit · raise it at clau.de/usage-credits" : now.limit ? `You've hit your 5-hour limit · resets ${now.limit} (UTC)` : "Please run /login · API Error: 401 OAuth token has expired. Please obtain a new token or refresh your existing token.");
}
async function accept(text, midTurn = false) {
  const said = await hook("UserPromptSubmit", { prompt: text });
  if (said.block) { print(`UserPromptSubmit operation blocked by hook:\n${said.block}`); return false; }
  if (midTurn) { record("attachment", { attachment: { type: "queued_command", prompt: text, commandMode: "prompt", humanTurn: true, origin: { kind: "human" }, timestamp: new Date().toISOString() } }); waiting.push(text); }
  else heard(text);
  print(`❯ ${text.split("\n")[0].slice(0, width() - 3)}`);
  for (const context of said.context) record("attachment", { attachment: { type: "hook_additional_context", content: [context], hookEvent: "UserPromptSubmit" } });
  api.context.push(...said.context);
  return true;
}
async function turn(text) {
  limited = null; busy = true; interrupted = false; draw();
  // Read again each time, so that a part can be rewritten while it runs.
  delete require.cache[require.resolve("./people.cjs")];
  const { answer, stopping } = require("./people.cjs");
  try {
    if (await accept(text)) {
      guard();
      await answer(api, text);
      // The Stop hook may send the turn back to work, as in the real command.
      for (let round = 0; ; round++) {
        // Typed while it worked on what the last Stop asked for: it reads that too.
        for (const more of api.heard()) await answer(api, more);
        const end = await hook("Stop", { stop_hook_active: round > 0, last_assistant_message: past.findLast?.(r => r.type === "assistant")?.message.content.find(c => c.type === "text")?.text });
        if (!end.block) break;
        heard(`Stop hook feedback:\n${end.block}`, { isMeta: true });
        print(`⏺ Stop hook: ${end.block.split("\n")[0].slice(0, 120)}`);
        api.log("stop-blocks.jsonl", { at: new Date().toISOString(), session, cwd, round, reason: end.block });
        if (round >= 6) break;
        await stopping(api, end.block, round);
      }
    }
  } catch (error) {
    if (error instanceof Interrupted) { heard("[Request interrupted by user]"); print("  ⎿ Interrupted · What should Claude do instead?"); await hook("Interrupt", { source: "user", reason: "stop" }, "user"); }
    else if (error instanceof Refused) {
      // As 2.1.358 writes both on its screen.
      const { limit, until } = weather();
      if (codex) {
        // It names the end of the limit, tells no hook, and does not go on by itself.
        print(`■ You've hit your usage limit. Upgrade to Pro or try again at ${limit.replace(/([ap]m)$/, " $1").toUpperCase()}.`);
        busy = false; draw(); return;
      }
      spoke([{ type: "text", text: error.message }], { isApiErrorMessage: true, error: limit ? "rate_limit" : "authentication_failed", ...(limit ? {} : { apiErrorStatus: 401 }) });
      limited = limit ?? null; limitedAt = Date.now();
      print(limit && weather().menu ? `  ⎿  ${error.message}` : limit ? `  ⎿  ${error.message}\n\n✻ Usage limit reached · set to continue automatically at ${limit}` : `⏺ ${error.message}`);
      if (limit && until) setTimeout(goOn, until - Date.now()).unref();
      const cause = limit ? "rate_limit" : "authentication_failed";
      await hook("StopFailure", { error: cause, last_assistant_message: error.message }, cause);
    } else {
      log("mistakes.jsonl", { at: new Date().toISOString(), session, cwd, error: String(error.stack).slice(0, 5000) });
      spoke([{ type: "text", text: `Rehearsal: ${error.message}` }]); print(`⏺ Rehearsal: ${error.message}`);
      await hook("Stop", { stop_hook_active: true });
    }
  }
  busy = false; draw();
  if (queue.length) await turn(queue.shift());
}

// It goes on by itself once the limit has ended, with these very words.
function goOn() {
  if (!limited || busy) return;
  print("✻ Usage limit reset · Continuing automatically");
  void turn("Your claude.ai usage limit has reset. Continue the task you were working on when the limit was reached; do not repeat work that is already complete.");
}

// ----------------------------------------------------------------------- typing
// What it was started with comes first, and nothing that is typed gets ahead of it.
let starting = words.length > 0;
function submit() {
  const text = typed.trim(); typed = "";
  if (!text) { draw(); return; }
  if (text === "/exit" || text === "/quit") return leave(0);
  log("typed.jsonl", { at: new Date().toISOString(), session, cwd, busy, text: text.slice(0, 6000) });
  if (busy || starting) { queue.push(text); draw(); } else void turn(text);
}
async function leave(code) { await hook("SessionEnd", { reason: "prompt_input_exit" }); process.stdout.write("\x1b[?2004l"); process.exit(code); }
let pasting = false, held = "";
function input(chunk) {
  if (limited && weather().menu) {
    // The real menu (2.1.358) takes keys and drops a paste, digits and all. One
    // can meet it in the moment before gwt has read that the menu is open. Any
    // later one is typed into an open menu, which gwt never does.
    const crossed = Date.now() - limitedAt < 2000;
    const keys = crossed ? chunk.replace(/\x1b\[200~[^]*?\x1b\[201~/g, "") : chunk;
    return log(keys ? "chosen.jsonl" : "dropped.jsonl", { at: new Date().toISOString(), session, cwd, chunk });
  }
  let text = held + chunk; held = "";
  while (text) {
    if (pasting) {
      const end = text.indexOf("\x1b[201~");
      if (end >= 0) { typed += text.slice(0, end); text = text.slice(end + 6); pasting = false; continue; }
      // A terminal hands over a long paste in parts (a Mac after 1022 bytes),
      // and the mark that ends it can be cut in two.
      held = /\x1b(\[(2(0(1)?)?)?)?$/.exec(text)?.[0] ?? "";
      typed += text.slice(0, text.length - held.length);
      break;
    }
    if (text.startsWith("\x1b[200~")) { pasting = true; text = text.slice(6); continue; }
    if ("\x1b[200~".startsWith(text) && text.length > 1) { held = text; break; }
    const c = text[0];
    if (c === "\x1b") {
      const sequence = /^\x1b(\[[0-9;?<>]*[A-Za-z~]|O[A-Z])/.exec(text);
      if (sequence) { text = text.slice(sequence[0].length); continue; }
      text = text.slice(1); if (busy) interrupted = true; else typed = ""; continue;
    }
    text = text.slice(1);
    if (c === "\r") submit();
    else if (c === "\x03") { if (busy) interrupted = true; else if (typed) typed = ""; else { void leave(0); return; } }
    else if (c === "\x04") { void leave(0); return; }
    else if (c === "\x15") typed = "";
    else if (c === "\x7f") typed = typed.slice(0, -1);
    else if (c >= " " || c === "\n") typed += c;
  }
  draw();
}

(async () => {
  // Until it has started it reads nothing, and what was typed is gone.
  await api.sleep(api.rehearsal.boot ?? 0);
  if (process.stdin.isTTY) process.stdin.setRawMode(true);
  process.stdin.setEncoding("utf8"); process.stdin.on("data", input);
  process.stdout.write("\x1b[?2004h");
  process.stdout.write(codex ? `>_ OpenAI Codex (v0.179.0)\r\n\r\ndirectory: ${cwd}\r\n\r\n` : ` ▐▛███▜▌   Claude Code v2.1.358\r\n▝▜█████▛▘  ${model}\r\n  ▘▘ ▝▝    ${cwd}\r\n\r\n`);
  for (const signal of ["SIGTERM", "SIGHUP"]) process.once(signal, () => void leave(0));
  const start = await hook("SessionStart", { source: resumed ? "resume" : "startup", model }, resumed ? "resume" : "startup");
  api.context.push(...start.context);
  draw();
  if (words.length) { log("typed.jsonl", { at: new Date().toISOString(), session, cwd, busy, first: true, text: words[0].slice(0, 6000) }); starting = false; await turn(words[0]); }
})();
