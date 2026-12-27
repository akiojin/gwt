// Starts the gwt of this checkout in a home of its own, with a stand-in GitHub
// and a stand-in `claude`, and talks to it as the browser does.
import { spawn, execFileSync } from "node:child_process";
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, existsSync, appendFileSync, rmSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
export const sleep = ms => new Promise(done => setTimeout(done, ms));
export const lines = file => existsSync(file) ? readFileSync(file, "utf8").split("\n").filter(Boolean).map(line => JSON.parse(line)) : [];

let sent = 0;
export async function open({ bin = process.env.GWT_REHEARSAL_BIN ?? resolve(here, "../../../../target/debug"), home = mkdtempSync(join(tmpdir(), "gwt-rehearsal-")), files = {}, base = "develop", pace = 0 } = {}) {
  const at = name => join(home, name), owned = [];
  const project = at("work/rehearsal"), origin = at("origin.git");
  // Nothing of the person who runs this comes along: no keys, no settings.
  const env = Object.fromEntries(Object.entries(process.env).filter(([name]) => !/^(GWT_|CODEX_|CLAUDE|ANTHROPIC|OPENAI|GIT_|GH_|GITHUB_|SSH_|XDG_)|TOKEN|SECRET|API_KEY|_proxy$|_PROXY$/i.test(name)));
  Object.assign(env, {
    HOME: home, USERPROFILE: home, REHEARSAL_HOME: home, PATH: `${at("bin")}:${env.PATH}`, SHELL: "/bin/bash", LANG: "C.UTF-8", TERM: "xterm-256color",
    // Whatever still tries to leave this machine meets a closed door.
    HTTPS_PROXY: "http://127.0.0.1:9", HTTP_PROXY: "http://127.0.0.1:9", https_proxy: "http://127.0.0.1:9", http_proxy: "http://127.0.0.1:9", NO_PROXY: "127.0.0.1,localhost", no_proxy: "127.0.0.1,localhost",
    GIT_TERMINAL_PROMPT: "0", GH_PROMPT_DISABLED: "1", GWT_TEST_GH: at("bin/gh"), GWT_OWNER_GITHUB_TEST_MODE: "loopback-v1", GWT_OWNER_GITHUB_TOKEN: "fixture-only", GWT_BROWSER_URL_FILE: at("url"), NODE_NO_WARNINGS: "1",
  });
  const git = (cwd, ...args) => execFileSync("git", args, { cwd, env, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim();
  const start = (file, args, name) => {
    const child = spawn(file, args, { cwd: project, env, stdio: ["ignore", "pipe", "pipe"] });
    child.stdout.on("data", d => appendFileSync(at(`${name}.log`), d)); child.stderr.on("data", d => appendFileSync(at(`${name}.log`), d));
    const row = { child, name, over: new Promise(done => child.once("close", code => { row.code = code ?? "signal"; done(code); })) };
    owned.push(row); return row;
  };
  const until = async (what, test, timeout = 60_000, every = 250) => {
    const end = Date.now() + timeout;
    for (;;) { const value = await test(); if (value) return value; if (Date.now() > end) throw new Error(`waited ${timeout / 1000}s: ${what}`); await sleep(every); }
  };
  for (const dir of ["bin", ".claude", ".gwt", "work"]) mkdirSync(at(dir), { recursive: true });
  // Started from inside this home, so that its processes are told from others.
  if (!existsSync(at("parts"))) symlinkSync(here, at("parts"));
  for (const [name, script] of [["gh", "github.cjs' --gh"], ["claude", "claude.cjs'"]]) writeFileSync(at(`bin/${name}`), `#!/bin/sh\nREHEARSAL_HOME='${home}' exec '${process.execPath}' '${at(`parts/${script}`)} "$@"\n`, { mode: 0o755 });
  writeFileSync(at("bin/gwtd"), `#!/bin/sh\nexec '${join(bin, "gwtd")}' "$@"\n`, { mode: 0o755 });
  writeFileSync(at(".gitconfig"), `[user]\n  name = Rehearsal\n  email = rehearsal@example.invalid\n[init]\n  defaultBranch = ${base}\n`);
  // Another gwt of this machine may hold the usual port.
  if (!existsSync(at(".gwt/config.toml"))) writeFileSync(at(".gwt/config.toml"), "[board]\noauth_redirect_port = 0\n");
  if (!existsSync(at("rehearsal.json"))) writeFileSync(at("rehearsal.json"), JSON.stringify({ base, pace }));
  // Git keeps saying "github.com", and only what travels goes to the local copy.
  // A setting would also change the address gwt reads from the project.
  const real = execFileSync("/bin/sh", ["-c", "command -v git"], { encoding: "utf8" }).trim();
  writeFileSync(at("bin/git"), `#!/bin/sh\nfor word in "$@"; do case "$word" in fetch|push|pull|clone|ls-remote|update) exec '${real}' -c 'url.${origin}.insteadOf=https://github.com/fixture/rehearsal.git' -c 'url.${origin}.insteadOf=https://github.com/fixture/rehearsal' "$@";; esac; done\nexec '${real}' "$@"\n`, { mode: 0o755 });
  const signIn = () => writeFileSync(at(".claude/.credentials.json"), JSON.stringify({ claudeAiOauth: { accessToken: "fixture-only", refreshToken: "fixture-only", expiresAt: 4102444800000, subscriptionType: "max", scopes: ["user:inference"] } }));
  signIn();
  writeFileSync(at(".claude.json"), JSON.stringify({ hasCompletedOnboarding: true, oauthAccount: { accountUuid: "00000000-0000-4000-8000-000000000001", emailAddress: "person@example.invalid", organizationUuid: "00000000-0000-4000-8000-000000000002" } }));
  if (!existsSync(origin)) {
    git(home, "init", "-q", "--bare", origin);
    mkdirSync(at("seed")); git(at("seed"), "init", "-q");
    const seed = { "README.md": "# Rehearsal\n\nA greeting program.\n", "greet.sh": "#!/bin/sh\necho hello\n", "test.sh": "#!/bin/sh\nset -e\n[ -n \"$(sh greet.sh)\" ]\necho ok\n", "package.json": `${JSON.stringify({ name: "rehearsal", private: true, scripts: { test: "sh test.sh" } }, null, 2)}\n`, ...files };
    for (const [name, text] of Object.entries(seed)) { mkdirSync(dirname(at(`seed/${name}`)), { recursive: true }); writeFileSync(at(`seed/${name}`), text); }
    git(at("seed"), "add", "-A"); git(at("seed"), "commit", "-qm", "chore: start"); git(at("seed"), "push", "-q", origin, base);
    git(home, "clone", "-q", "https://github.com/fixture/rehearsal.git", project);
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

  const rig = {
    home, project, env, at, until, lines: name => lines(at(name)),
    github: change => fetch(`${github}/__state`, change ? { method: "POST", body: JSON.stringify(change) } : {}).then(r => r.json()),
    weather: now => writeFileSync(at("weather.json"), JSON.stringify(now)),
    // As `/login` does: the maker takes it again, and the sign-in is written anew.
    signIn: () => { rig.weather({}); signIn(); },
    messages: [], socket: null, gwt: null,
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
      rig.gwt = start(join(bin, "gwt"), ["--no-tray", "--no-open"], "gwt");
      rig.url = await rig.until("gwt's address", () => { if (rig.gwt.code !== undefined) throw new Error("gwt ended at its start"); return existsSync(at("url")) && readFileSync(at("url"), "utf8").trim(); }, 120_000);
      await rig.connect();
    },
    // Without a key the page of all projects, with one the page of a project.
    async connect(key = null) {
      const socket = new WebSocket(`${rig.url.replace(/^http/, "ws").replace(/\/?(\?.*)?$/, "")}/ws${key ? `?repo_hash=${key}` : ""}`);
      socket.addEventListener("message", event => {
        const said = JSON.parse(event.data); Object.assign(said, { received: Date.now(), page: key }); rig.messages.push(said);
        if (said.kind === "project_view_challenge") socket.send(JSON.stringify({ kind: "project_view_ready", generation: said.generation, nonce: said.nonce, view_id: "rehearsal" }));
      });
      await new Promise((done, fail) => { socket.addEventListener("open", done, { once: true }); socket.addEventListener("error", () => fail(new Error("no connection to gwt")), { once: true }); });
      if (key) rig.page = socket; else rig.socket = socket;
      socket.send(JSON.stringify({ kind: "frontend_ready" }));
      if (key) socket.send(JSON.stringify({ kind: "startup_auto_resume_ready", navigation_ms: 100 }));
    },
    // Add the project, and look at its page.
    async openProject() {
      const { project_key: key } = await rig.ask({ kind: "reopen_recent_project", path: rig.project }, "project_opened");
      rig.key = key; await rig.connect(key); return key;
    },
    send: event => rig.socket.send(JSON.stringify(event)),
    sendPage: event => rig.page.send(JSON.stringify(event)),
    latest: kind => rig.messages.findLast(row => row.kind === kind),
    // One question to gwt and the first answer of that kind after it.
    async ask(event, kind, timeout = 60_000, page = false) { const from = rig.messages.length; (page ? rig.sendPage : rig.send)(event); return rig.until(`${event.kind} → ${kind}`, () => rig.messages.slice(from).find(row => row.kind === kind), timeout); },
    // What the person writes to the Project Manager on Home.
    tell: text => rig.ask({ kind: "home_pm_send", project_key: rig.key, text: `${text}\r`, request_id: ++sent }, "pane_send_result"),
    // gwt disappears, as when the machine kills it. The agents' fate is gwt's.
    async kill() { rig.socket?.close(); rig.page?.close(); rig.gwt.child.kill("SIGKILL"); await rig.gwt.over; },
    async close() {
      rig.socket?.close(); rig.page?.close();
      for (const row of owned.toReversed()) if (row.code === undefined) row.child.kill("SIGTERM");
      await Promise.race([Promise.all(owned.map(row => row.over)), sleep(10_000)]);
      for (const row of owned) if (row.code === undefined) row.child.kill("SIGKILL");
      // The stand-in agents and the daemons of this home, and nothing else.
      // A daemon names no home on its command line, only in its surroundings.
      const own = pid => { try { return readFileSync(`/proc/${pid}/environ`, "utf8").split("\0").includes(`REHEARSAL_HOME=${home}`); } catch { return false; } };
      const mine = () => execFileSync("ps", ["-eo", "pid=,args="], { encoding: "utf8" }).split("\n").map(row => row.trim()).filter(Boolean)
        .map(row => ({ pid: Number(row.split(/\s+/)[0]), row })).filter(({ pid, row }) => pid !== process.pid && (row.includes(home) || own(pid)));
      for (let look = 0; look < 20; look++) {
        const left = mine(); if (!left.length) break;
        for (const { pid } of left) try { process.kill(pid, look < 10 ? "SIGTERM" : "SIGKILL"); } catch { /* it has ended */ }
        await sleep(500);
      }
    },
  };
  return rig;
}
