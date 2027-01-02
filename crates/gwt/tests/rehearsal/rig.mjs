// Starts the gwt of this checkout in a home of its own, with a stand-in GitHub
// and a stand-in `claude`, and talks to it as the browser does.
import { spawn, execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, readdirSync, copyFileSync, existsSync, appendFileSync, realpathSync, rmSync, symlinkSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { gunzipSync } from "node:zlib";
import { Connection } from "../../web-mobile/link.js";
import { Asks } from "../../web-mobile/project.js";

const here = dirname(fileURLToPath(import.meta.url));
export const sleep = ms => new Promise(done => setTimeout(done, ms));
// Its clock ends with the wait: node stays for as long as one still runs, and
// ten minutes of that are more than the whole step has in CI.
const inTime = (over, ms, late) => {
  let clock;
  return Promise.race([over, new Promise((_, fail) => { clock = setTimeout(() => fail(new Error(late)), ms); })]).finally(() => clearTimeout(clock));
};
// A stand-in may be writing its last line. It counts once it has its end.
export const lines = file => existsSync(file) ? readFileSync(file, "utf8").split("\n").slice(0, -1).filter(Boolean).map(line => JSON.parse(line)) : [];

let sent = 0;
// On a Mac the folder for temporary files is a link, and a tool that gwt starts
// tells its real name.
const newHome = () => realpathSync(mkdtempSync(join(tmpdir(), "gwt-rehearsal-")));
export async function open({ bin = process.env.GWT_REHEARSAL_BIN ?? resolve(here, "../../../../target/debug"), home = newHome(), files = {}, base = "develop", pace = 0, boot = 0, projects = ["rehearsal"], config = "", codex = null, updates = false, phone = false, tokens, codexWorks, asks = () => false } = {}) {
  const at = (...names) => join(home, ...names), owned = [];
  // Each project is a clone of a repository of the stand-in GitHub.
  const folder = name => at(`work/${name}`), origin = name => at(`origins/${name}.git`), project = folder(projects[0]);
  // Nothing of the person who runs this comes along: no keys, no settings. And
  // no CI: there gwt looks for no new version by itself, unlike on a PC.
  const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => !/^(CI$|GWT_|CODEX_|CLAUDE|ANTHROPIC|OPENAI|GIT_|GH_|GITHUB_|SSH_|XDG_)|TOKEN|SECRET|API_KEY|_proxy$|_PROXY$/i.test(name)));
  Object.assign(env, {
    // The stand-ins tell in UTC when a limit ends, and gwt reads it by its clock.
    TZ: "UTC",
    HOME: home, USERPROFILE: home, REHEARSAL_HOME: home, PATH: `${at("bin")}:${env.PATH}`, SHELL: "/bin/bash", LANG: "C.UTF-8", TERM: "xterm-256color",
    // Whatever still tries to leave this machine meets a closed door.
    HTTPS_PROXY: "http://127.0.0.1:9", HTTP_PROXY: "http://127.0.0.1:9", https_proxy: "http://127.0.0.1:9", http_proxy: "http://127.0.0.1:9", NO_PROXY: "127.0.0.1,localhost", no_proxy: "127.0.0.1,localhost",
    GIT_TERMINAL_PROMPT: "0", GH_PROMPT_DISABLED: "1", GWT_TEST_GH: at("bin/gh"), GWT_OWNER_GITHUB_TEST_MODE: "loopback-v1", GWT_OWNER_GITHUB_TOKEN: "fixture-only", GWT_BROWSER_URL_FILE: at("url"), GWT_MOBILE_TEST_ENDPOINTS: "http://127.0.0.1:9,http://127.0.0.1:9", NODE_NO_WARNINGS: "1",
  });
  // A phone, and the GitHub through which it and gwt find each other.
  if (phone) { phone = await startPhone(join(bin, "examples/rehearsal_phone"), home, env, at); owned.push(phone.row); }
  if (updates) {
    // An update replaces the programs, so this home gets its own.
    mkdirSync(at("app"));
    for (const name of ["gwt", "gwtd"]) execFileSync("strip", ["-o", at(`app/${name}`), join(bin, name)]);
    bin = at("app");
    const releases = await releaseServer(at); owned.push(releases.row);
    env.GWT_UPDATE_API_BASE_URL = releases.url; updates = releases;
  }
  const git = (cwd, ...args) => execFileSync("git", args, { cwd, env, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim();
  const start = (file, args, name) => {
    const child = spawn(file, args, { cwd: project, env, stdio: ["ignore", "pipe", "pipe"] });
    child.stdout.on("data", d => appendFileSync(at(`${name}.log`), d)); child.stderr.on("data", d => appendFileSync(at(`${name}.log`), d));
    const row = { child, name, over: new Promise(done => child.once("exit", code => { row.code = code ?? "signal"; done(code); })) };
    owned.push(row); return row;
  };
  const until = async (what, test, timeout = 60_000, every = 250) => {
    const end = Date.now() + timeout;
    for (;;) {
      // Nobody sits at the tools' terminals: what one asks there stays open.
      const asked = lines(at("questions.jsonl")).find(row => !asks(row.cwd));
      if (asked) throw new Error(`${asked.tool} asks "${asked.question}" in ${asked.cwd.replace(home, "~")}, and nobody is there to answer`);
      const value = await test(); if (value) return value;
      if (Date.now() > end) throw new Error(`waited ${timeout / 1000}s: ${what}`);
      await sleep(every);
    }
  };
  for (const dir of ["bin", ".claude", ".gwt", "work"]) mkdirSync(at(dir), { recursive: true });
  // Started from inside this home, so that its processes are told from others.
  if (!existsSync(at("parts"))) symlinkSync(here, at("parts"));
  for (const [name, script] of [["gh", "github.cjs' --gh"], ["claude", "claude.cjs'"]]) writeFileSync(at(`bin/${name}`), `#!/bin/sh\nREHEARSAL_HOME='${home}' exec '${process.execPath}' '${at(`parts/${script}`)} "$@"\n`, { mode: 0o755 });
  if (codex) {
    mkdirSync(at(".codex"), { recursive: true }); if (!existsSync(at(".codex/config.toml"))) writeFileSync(at(".codex/config.toml"), codex(folder));
    writeFileSync(at("bin/codex"), `#!/bin/sh\nREHEARSAL_HOME='${home}' exec '${process.execPath}' '${at("parts/codex.cjs")}' "$@"\n`, { mode: 0o755 });
  }
  writeFileSync(at("bin/gwtd"), `#!/bin/sh\nexec '${join(bin, "gwtd")}' "$@"\n`, { mode: 0o755 });
  writeFileSync(at(".gitconfig"), `[user]\n  name = Rehearsal\n  email = rehearsal@example.invalid\n[init]\n  defaultBranch = ${base}\n`);
  // Another gwt of this machine may hold the usual port.
  if (!existsSync(at(".gwt/config.toml"))) writeFileSync(at(".gwt/config.toml"), `[board]\noauth_redirect_port = 0\n${config}`);
  if (!existsSync(at("rehearsal.json"))) writeFileSync(at("rehearsal.json"), JSON.stringify({ base, pace, boot, projects, tokens, codexWorks }));
  // Git keeps saying "github.com", and only what travels goes to the local copy.
  // A setting would also change the address gwt reads from the project.
  const real = execFileSync("/bin/sh", ["-c", "command -v git"], { encoding: "utf8" }).trim();
  writeFileSync(at("bin/git"), `#!/bin/sh\nfor word in "$@"; do case "$word" in fetch|push|pull|clone|ls-remote|update) exec '${real}' ${projects.map(name => `-c 'url.${origin(name)}.insteadOf=https://github.com/fixture/${name}.git' -c 'url.${origin(name)}.insteadOf=https://github.com/fixture/${name}'`).join(" ")} "$@";; esac; done\nexec '${real}' "$@"\n`, { mode: 0o755 });
  const signIn = () => writeFileSync(at(".claude/.credentials.json"), JSON.stringify({ claudeAiOauth: { accessToken: "fixture-only", refreshToken: "fixture-only", expiresAt: 4102444800000, subscriptionType: "max", scopes: ["user:inference"] } }));
  signIn();
  // The person has worked with Claude Code in their own projects, and has agreed
  // once that it asks for nothing. About a folder that gwt made nobody was asked.
  if (!existsSync(at(".claude.json"))) writeFileSync(at(".claude.json"), JSON.stringify({ hasCompletedOnboarding: true, oauthAccount: { accountUuid: "00000000-0000-4000-8000-000000000001", emailAddress: "person@example.invalid", organizationUuid: "00000000-0000-4000-8000-000000000002" }, projects: Object.fromEntries(projects.map(name => [folder(name), { hasTrustDialogAccepted: true }])) }));
  if (!existsSync(at(".claude/settings.json"))) writeFileSync(at(".claude/settings.json"), JSON.stringify({ skipDangerousModePermissionPrompt: true }));
  for (const name of projects.filter(name => !existsSync(origin(name)))) {
    const from = `seed-${name}`;
    git(home, "init", "-q", "--bare", origin(name));
    mkdirSync(at(from)); git(at(from), "init", "-q");
    const seed = { "README.md": "# Rehearsal\n\nA greeting program.\n", "greet.sh": "#!/bin/sh\necho hello\n", "test.sh": "#!/bin/sh\nset -e\n[ -n \"$(sh greet.sh)\" ]\necho ok\n", "package.json": `${JSON.stringify({ name, private: true, scripts: { test: "sh test.sh" } }, null, 2)}\n`, ...files };
    for (const [file, text] of Object.entries(seed)) { mkdirSync(dirname(at(`${from}/${file}`)), { recursive: true }); writeFileSync(at(`${from}/${file}`), text); }
    git(at(from), "add", "-A"); git(at(from), "commit", "-qm", "chore: start"); git(at(from), "push", "-q", origin(name), base);
    git(home, "clone", "-q", `https://github.com/fixture/${name}.git`, folder(name));
  }
  // gwt's own event loop wants a screen to stand on, even with no window.
  if (process.platform === "linux" && !env.DISPLAY) {
    const screen = spawn("Xvfb", ["-displayfd", "3", "-screen", "0", "1280x800x24", "-nolisten", "tcp"], { env, stdio: ["ignore", "ignore", "ignore", "pipe"] });
    const row = { child: screen, name: "screen", over: new Promise(done => screen.once("close", code => { row.code = code ?? "signal"; done(code); })) };
    owned.push(row);
    env.DISPLAY = `:${await new Promise((done, fail) => { screen.once("error", fail); screen.stdio[3].once("data", d => done(String(d).trim())); })}`;
  }
  rmSync(at("github-url"), { force: true });
  start(process.execPath, [join(here, "github.cjs")], "github");
  const github = await until("the stand-in GitHub", () => existsSync(at("github-url")) && readFileSync(at("github-url"), "utf8"));
  Object.assign(env, { GWT_OWNER_GITHUB_REST_BASE: github, GWT_OWNER_GITHUB_GRAPHQL_URL: `${github}/graphql` });

  // The stand-in agents and the daemons of this home, and nothing else.
  // A daemon names no home on its command line, only in its surroundings.
  const own = pid => { try { return readFileSync(`/proc/${pid}/environ`, "utf8").split("\0").includes(`REHEARSAL_HOME=${home}`); } catch { return false; } };
  // A Mac has no /proc. Its `ps -E` writes the environment behind the arguments.
  // Those of other programs are in it too, so a failure tells nothing of what it read.
  const surroundings = () => { try { return execFileSync("ps", ["-E", "-ww", "-axo", "pid=,args="], { encoding: "utf8", maxBuffer: 1 << 28 }); } catch { throw new Error("`ps -E` failed"); } };
  const ownOnMac = () => new Set(surroundings().split("\n").filter(row => `${row} `.includes(` REHEARSAL_HOME=${home} `)).map(row => parseInt(row, 10)));
  const mine = (onMac = process.platform === "darwin" ? ownOnMac() : null) => execFileSync("ps", ["-ww", "-eo", "pid=,ppid=,args="], { encoding: "utf8" }).split("\n").map(row => row.trim()).filter(Boolean)
    .map(row => /^(\d+)\s+(\d+)\s+(.*)$/.exec(row)).filter(Boolean).map(([, pid, parent, row]) => ({ pid: Number(pid), parent: Number(parent), row })).filter(({ pid, row }) => pid !== process.pid && (row.includes(home) || (onMac ? onMac.has(pid) : own(pid))));

  const ends = async () => { rig.startedAgain = true; rig.socket?.close(); for (const page of Object.values(rig.pages)) page.close(); rig.gwt.child.kill("SIGKILL"); await rig.gwt.over; };
  // What gwt had written down by now. The next gwt writes over it, and only this
  // shows between which two records the last one ended.
  let kept = 0;
  const keepRecords = when => {
    const projects = at(".gwt/projects"), to = at(`records/${String(++kept).padStart(2, "0")}-${when}`);
    for (const project of existsSync(projects) ? readdirSync(projects) : []) for (const part of ["", "project-state"]) {
      const from = join(projects, project, part);
      for (const file of existsSync(from) ? readdirSync(from, { withFileTypes: true }) : []) {
        if (!file.isFile() || !file.name.endsWith(".json")) continue;
        mkdirSync(join(to, project, part), { recursive: true });
        try { copyFileSync(join(from, file.name), join(to, project, part, file.name)); } catch { /* gwt was replacing it */ }
      }
    }
  };

  const rig = {
    home, project, env, at, until, lines: name => lines(at(name)),
    // A look that is cut off changed nothing, so it is taken once more. The log
    // keeps why, as nobody knows yet what cuts it off.
    github: async (change, name = projects[0]) => {
      const url = `${github}/__state/${name}`;
      if (change) return (await fetch(url, { method: "POST", body: JSON.stringify(change) })).json();
      const look = async () => (await fetch(url)).json();
      return look().catch(error => { console.log(`# a look at the stand-in GitHub was cut off: ${error.cause ?? error}`); return look(); });
    },
    weather: now => writeFileSync(at("weather.json"), JSON.stringify(now)),
    // As `/login` does: the maker takes it again, and the sign-in is written anew.
    signIn: () => { rig.weather({}); signIn(); },
    // The person adds one more account of Claude Code and signs in to it.
    async addAccount() {
      const { account_id: id, login_id } = await rig.ask({ kind: "add_pool_account", tool: "claude" }, "pool_account_login_started");
      await rig.until("the sign-in ends", () => rig.messages.some(row => row.kind === "pool_account_login_finished" && row.login_id === login_id));
      // A view that was read just before the end may still come first.
      rig.sendPage({ kind: "get_execution_environments" });
      const accounts = () => rig.messages.findLast(row => row.kind === "execution_environments")?.view.accounts ?? [];
      await rig.until("the new account is signed in", () => accounts().find(row => row.id === id)?.sign_in === "signed_in", 15_000);
      return id;
    },
    messages: [], socket: null, gwt: null, pages: {}, updates,
    async operation(operation, params = {}, { cwd = project, raw = false } = {}) {
      const child = spawn(join(bin, "gwtd"), [], { cwd, env, stdio: ["pipe", "pipe", "pipe"] });
      let out = "", err = ""; child.stdout.on("data", d => { out += d; }); child.stderr.on("data", d => { err += d; });
      child.stdin.end(JSON.stringify({ schema_version: 1, operation, params }));
      await new Promise(done => child.once("close", done));
      const envelope = JSON.parse(out); if (raw) return envelope;
      if (!envelope.ok) throw new Error(`${operation}: ${out}${err}`);
      try { return JSON.parse(envelope.output); } catch { return envelope.output; }
    },
    async start() {
      rmSync(at("url"), { force: true });
      // A gwt without a tray ends with the program that started it, and after an
      // update that is the updater. So the one that updates is an ordinary gwt.
      rig.gwt = start(join(bin, "gwt"), updates ? ["--no-open"] : ["--no-tray", "--no-open"], "gwt");
      await rig.arrives();
    },
    // gwt is up: started by this rig, or by the update that replaced it.
    async arrives(isOver = () => rig.gwt.code !== undefined) {
      rig.url = await rig.until("gwt's address", () => { if (isOver()) throw new Error("gwt ended at its start"); return existsSync(at("url")) && readFileSync(at("url"), "utf8").trim(); }, 120_000);
      await rig.connect();
    },
    // Update to this very build under the next version number, as the person
    // does it on the screen. Answers what gwt said a restart would interrupt.
    // `gone` runs once the old gwt has ended, and before the new one is there.
    async update(gone = () => {}) {
      rig.startedAgain = true;
      const version = updates.offer();
      const found = await rig.ask({ kind: "check_for_updates" }, "update_check_result", 60_000);
      const state = found.result ?? (await rig.until("the update is found", () => rig.messages.findLast(row => row.kind === "update_check_result" && row.result))).result;
      if (state.latest !== version) throw new Error(`no update to ${version}: ${JSON.stringify(state)}`);
      await rig.ask({ kind: "apply_update_start" }, "update_ready", 120_000);
      const impact = await rig.ask({ kind: "get_update_restart_impact", request_id: "impact" }, "update_restart_impact");
      await rig.replaced(() => rig.send({ kind: "apply_update_restart_now" }), gone);
      return impact;
    },
    // gwt goes for the version it downloaded, and the next one is there.
    async replaced(restart, gone = () => {}) {
      rig.startedAgain = true;
      rmSync(at("url"), { force: true });
      restart();
      await inTime(rig.gwt.over, 60_000, "gwt did not leave for the update");
      gone();
      await rig.arrives(() => false);
    },
    // An update is found while nobody is there: every page is closed, and only
    // gwt itself can go on. Answers once the next gwt is up. `known` runs before
    // that, once gwt has said that there is a new version.
    async updateWithNobodyThere(known) {
      rig.startedAgain = true;
      const version = updates.offer();
      // gwt looks for one as it starts, and then not for minutes.
      rig.quit(); await rig.until("gwt has ended", () => rig.gwt.code !== undefined, 60_000);
      await rig.start();
      if (known) { await rig.until("gwt says that there is a new version", () => rig.latest("update_state")?.latest === version); await known(); }
      rmSync(at("url"), { force: true });
      rig.socket.close(); for (const page of Object.values(rig.pages)) page.close();
      await inTime(rig.gwt.over, 240_000, "gwt did not update by itself");
      await rig.arrives(() => false);
      return version;
    },
    // The settings of phone connections, as the screen on this PC asks for them.
    async phones(action) {
      const { origin } = new URL(rig.url);
      const response = await fetch(`${origin}/internal/mobile/panel`, { method: "POST", headers: { origin, "content-type": "application/json" }, body: JSON.stringify(action) });
      const view = await response.json();
      if (!response.ok) throw new Error(`${action.action}: ${JSON.stringify(view)}`);
      return view;
    },
    // The person lets their phone in and opens this project on it. Answers what
    // the phone has: the newest view of the project, and a way to ask.
    async connectPhone() {
      await phone.does({ pair: rig.key }, "paired");
      await rig.phones({ action: "enable" });
      return rig.phoneAgain();
    },
    // The same phone comes back, as its page does by itself: nobody lets it in
    // and nobody turns anything on.
    async phoneAgain() {
      await rig.until("phone connections are on", async () => { const { enabled, link } = await rig.phones({ action: "status" }); return enabled && link && !link.github_problem; }, 60_000);
      await phone.does({ dial: true }, "connected");
      return phone.opens();
    },
    // What runs in this home: the programs, and what each was started with.
    processes: () => mine().map(({ pid, parent, row }) => ({ pid, parent, args: row })),
    // Without a key the page of all projects, with one the page of a project.
    async connect(key = null) {
      const socket = new WebSocket(`${rig.url.replace(/^http/, "ws").replace(/\/?(\?.*)?$/, "")}/ws${key ? `?repo_hash=${key}` : ""}`);
      socket.addEventListener("message", event => {
        const said = JSON.parse(event.data); Object.assign(said, { received: Date.now(), page: key }); rig.messages.push(said);
        if (said.kind === "project_view_challenge") socket.send(JSON.stringify({ kind: "project_view_ready", generation: said.generation, nonce: said.nonce, view_id: "rehearsal" }));
      });
      await new Promise((done, fail) => { socket.addEventListener("open", done, { once: true }); socket.addEventListener("error", () => fail(new Error("no connection to gwt")), { once: true }); });
      if (key) rig.page = rig.pages[key] = socket; else rig.socket = socket;
      socket.send(JSON.stringify({ kind: "frontend_ready" }));
      if (key) socket.send(JSON.stringify({ kind: "startup_auto_resume_ready", navigation_ms: 100 }));
    },
    // Add a project, and look at its page.
    async openProject(name = projects[0]) {
      const { project_key: key } = await rig.ask({ kind: "reopen_recent_project", path: folder(name) }, "project_opened");
      rig.key = key; await rig.connect(key); return key;
    },
    send: event => rig.socket.send(JSON.stringify(event)),
    sendPage: event => rig.page.send(JSON.stringify(event)),
    // The last of its kind, on any page or on the one of this project.
    latest: (kind, key) => rig.messages.findLast(row => row.kind === kind && (key === undefined || row.page === key)),
    // One question to gwt and the first answer of that kind after it.
    async ask(event, kind, timeout = 60_000, page = false) { const from = rig.messages.length; (page ? rig.sendPage : rig.send)(event); return rig.until(`${event.kind} → ${kind}`, () => rig.messages.slice(from).find(row => row.kind === kind), timeout); },
    // What the person writes to the Project Manager on Home; without a project
    // it is for the overall one.
    tell: (text, key = rig.key) => rig.ask({ kind: "home_pm_send", project_key: key, text: `${text}\r`, request_id: ++sent }, "pane_send_result"),
    // The person quits gwt.
    quit() { for (const { pid } of rig.processes().filter(({ args }) => args.startsWith(`${join(bin, "gwt")} `))) process.kill(pid, "SIGTERM"); },
    // gwt disappears, as when the machine kills it. The agents' fate is gwt's.
    async kill() { await ends(); keepRecords("killed"); },
    // The machine goes down: nothing of gwt or of the tools lives on.
    async powerCut() { await ends(); const servers = owned.map(row => row.child.pid); for (const { pid } of mine()) if (!servers.includes(pid)) try { process.kill(pid, "SIGKILL"); } catch { /* it has ended */ } keepRecords("power-cut"); },
    keepRecords,
    async close() {
      rig.socket?.close(); for (const page of Object.values(rig.pages)) page.close();
      for (const row of owned.toReversed()) if (row.code === undefined) row.child.kill("SIGTERM");
      await Promise.race([Promise.all(owned.map(row => row.over)), sleep(10_000)]);
      for (const row of owned) if (row.code === undefined) row.child.kill("SIGKILL");
      for (let look = 0; look < 20; look++) {
        const left = mine(); if (!left.length) break;
        for (const { pid } of left) try { process.kill(pid, look < 10 ? "SIGTERM" : "SIGKILL"); } catch { /* it has ended */ }
        await sleep(500);
      }
    },
  };
  return rig;
}

// The phone is a program of its own (examples/rehearsal_phone.rs), as node makes
// no direct connection. What it gets and asks goes through the page's own code.
async function startPhone(file, home, env, at) {
  if (!existsSync(file)) throw new Error(`build the phone first: cargo build -p gwt --example rehearsal_phone (${file})`);
  const child = spawn(file, [home], { env, stdio: ["pipe", "pipe", "pipe"] }), said = [], waits = new Set();
  const row = { child, name: "phone", over: new Promise(done => child.once("exit", code => { row.code = code ?? "signal"; done(code); })) };
  child.stderr.on("data", d => appendFileSync(at("phone.log"), d));
  let follow = () => {};
  createInterface({ input: child.stdout }).on("line", line => {
    const told = JSON.parse(line);
    if (told.frame !== undefined) return follow(told.frame);
    said.push(told); for (const look of waits) look();
  });
  const hears = name => inTime(new Promise((done, fail) => {
    const look = () => { const found = said.findIndex(told => name in told); if (found >= 0) { waits.delete(look); done(said.splice(found, 1)[0]); } };
    waits.add(look); look();
    void row.over.then(() => fail(new Error(`the phone ended, see ${at("phone.log")}`)));
  }), 60_000, `the phone never said "${name}"`);
  const tell = ask => child.stdin.write(`${JSON.stringify(ask)}\n`);
  const { github, app } = await hears("github");
  Object.assign(env, { GWT_MOBILE_TEST_ENDPOINTS: `${github},${github}`, GWT_MOBILE_GITHUB_APP: app });
  return { row, does: (ask, until) => { tell(ask); return hears(until); }, opens() {
    const channel = { readyState: "open", send: text => tell({ send: JSON.parse(text) }) };
    const connection = new Connection({ addEventListener() {}, close() {} }, channel, { follow: ({ frame }) => { follow = frame; } });
    const asks = new Asks(frame => connection.send(frame));
    // `screen` is what a page of the computer hears on this phone, and what the
    // computer did not take from it.
    const view = { now: null, screen: [], ask: ask => asks.ask(ask),
      async openScreens() {
        await inTime(new Promise(done => { opened = done; connection.send({ type: "screen", on: true }); }), 30_000, "the computer did not open its screens");
        view.askScreen({ kind: "frontend_ready" });
      },
      askScreen: event => connection.send({ type: "screen_ask", part: JSON.stringify(event), more: false }) };
    let parts = [], opened = () => {};
    connection.onEvent = event => {
      if (event.kind === "mobile_ask_result") asks.receive(event);
      else if (event.kind === "mobile_project") view.now = event;
      else if (event.type === "screen_opened") opened();
      else if (event.type === "screen_refused") view.screen.push(event);
      else if (event.type === "screen_chunk" && event.id !== "files") {
        if (event.index === 0) parts = [];
        parts.push(Buffer.from(event.data_base64, "base64"));
        if (parts.length < event.count) return;
        const whole = Buffer.concat(parts);
        view.screen.push(JSON.parse(event.gzip ? gunzipSync(whole) : whole));
      }
    };
    connection.start();
    connection.send({ type: "terminals", on: false }); connection.send({ type: "project_open" });
    return view;
  } };
}

// The page of gwt's releases: nothing until `offer`, then one newer version.
async function releaseServer(at) {
  let release = null, archive = null, fetched = 0;
  const server = createServer((request, response) => {
    if (request.url.startsWith("/file/") && archive) { fetched++; return void response.writeHead(200, { "content-length": archive.length }).end(archive); }
    const answer = /\/releases\/(latest|tags\/)/.test(request.url) ? release : /\/releases(\?|$)/.test(request.url) ? [release].filter(Boolean) : null;
    response.writeHead(answer ? 200 : 404, { "content-type": "application/json" }).end(JSON.stringify(answer ?? { message: "Not Found" }));
  });
  await new Promise(done => server.listen(0, "127.0.0.1", done));
  const url = `http://127.0.0.1:${server.address().port}`, row = { name: "releases", over: Promise.resolve(), code: 0 };
  server.unref();
  return { url, row, fetched: () => fetched, offer() {
    const now = /^version = "(\d+\.\d+\.\d+)"/m.exec(readFileSync(resolve(here, "../../../../Cargo.toml"), "utf8"))[1];
    // The same length, so that the number can be put into the program itself.
    const [major, minor, patch] = now.split(".").map(Number), folder = at("release");
    const next = [[major, minor, patch + 1], [major, minor + 1, patch], [major + 1, minor, patch]].map(parts => parts.join(".")).find(version => version.length === now.length);
    if (!next) throw new Error(`no version of the same length after ${now}`);
    mkdirSync(folder);
    for (const name of ["gwt", "gwtd"]) {
      const program = readFileSync(at(`app/${name}`));
      for (let from = 0, found; (found = program.indexOf(now, from)) >= 0; from = found + now.length) program.write(next, found, "latin1");
      writeFileSync(join(folder, name), program, { mode: 0o755 });
    }
    const name = `gwt-${process.platform === "darwin" ? "macos" : "linux"}-${process.arch === "arm64" ? (process.platform === "darwin" ? "arm64" : "aarch64") : "x86_64"}.tar.gz`;
    execFileSync("tar", ["-czf", at(name), "-C", at("."), "release"], { env: { ...process.env, GZIP: "-1" } });
    archive = readFileSync(at(name));
    release = { tag_name: `v${next}`, name: `v${next}`, html_url: `https://github.com/akiojin/gwt/releases/tag/v${next}`, body: "- A newer version", draft: false, prerelease: false,
      assets: [{ name, browser_download_url: `${url}/file/${name}`, digest: `sha256:${createHash("sha256").update(archive).digest("hex")}`, size: archive.length }] };
    return next;
  } };
}
