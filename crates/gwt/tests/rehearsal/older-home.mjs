// The home of a person who has used an older gwt. `homes/<version>.json` holds
// it byte for byte, as many records name the content or the place of another.
// So it always goes into the folder that it was made in. Nothing of a real
// person is in it: no name, no key, no record.
//
// Made anew after each release, with the gwt of that release:
//   node crates/gwt/tests/rehearsal/older-home.mjs <folder with gwt and gwtd> <version>
import { execFileSync } from "node:child_process";
import { existsSync, lstatSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { hostname, userInfo } from "node:os";
import { dirname, join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { open, sleep } from "./rig.mjs";

const here = dirname(fileURLToPath(import.meta.url)), PROJECTS = ["greeter", "clock"];
const place = version => `/tmp/gwt-rehearsal-of-${version}`;
const git = (cwd, args, input) => execFileSync("git", args, { cwd, input, encoding: "utf8", maxBuffer: 1 << 26, env: { PATH: process.env.PATH, HOME: "/nonexistent" }, stdio: ["pipe", "pipe", "pipe"] });
// Locks, logs and caches, and the instructions that each gwt writes anew.
const LEFT_OUT = /\.lock$|\.sock$|^\.gwt\/(bin|cache\/(?!issue)|locks|logs|run|runtime|tmp|hook-ledgers|github-budget)\/|\/logs\/|\/pm\/(runtime|worktree)\/|\/runtime\/daemon\/|\.ansi$/;

const inUse = home => readdirSync("/proc").some(pid => { try { return /^\d+$/.test(pid) && readFileSync(`/proc/${pid}/environ`, "utf8").split("\0").includes(`REHEARSAL_HOME=${home}`); } catch { return false; } });

/** Puts down the home that `version` left, and names its folder. */
export function layOlderHome(version) {
  const home = place(version), { files, repositories } = JSON.parse(readFileSync(join(here, `homes/${version}.json`), "utf8"));
  if (inUse(home)) throw new Error(`another run works in ${home}`);
  rmSync(home, { recursive: true, force: true });
  for (const [name, said] of Object.entries(files)) {
    mkdirSync(dirname(join(home, name)), { recursive: true });
    writeFileSync(join(home, name), typeof said === "string" ? said : Buffer.from(said.bytes, "base64"));
  }
  for (const [name, { origin, clone, config, worktrees }] of Object.entries(repositories)) {
    const base = join(home, `work/${name}/${name}.git`);
    for (const [folder, stream] of [[join(home, `origins/${name}.git`), origin], [base, clone]]) {
      mkdirSync(folder, { recursive: true }); git(folder, ["init", "-q", "--bare"]); git(folder, ["fast-import", "--quiet", "--force"], stream);
    }
    writeFileSync(join(base, "config"), config);
    for (const [folder, branch] of Object.entries(worktrees)) git(base, ["worktree", "add", "-q", "--force", join(home, folder), branch]);
  }
  return home;
}

// ------------------------------------------------------------ how it is made
function kept(home, folder, files) {
  for (const name of readdirSync(join(home, folder))) {
    const file = join(folder, name), about = lstatSync(join(home, file));
    if (about.isDirectory()) { if (!LEFT_OUT.test(`${file}/`)) kept(home, file, files); continue; }
    if (!about.isFile() || !about.size || LEFT_OUT.test(file)) continue;
    const said = readFileSync(join(home, file));
    files[file] = said.includes(0) ? { bytes: said.toString("base64") } : said.toString("utf8");
  }
}

async function make(bin, version) {
  // The records name the machine and who is signed in to it.
  if (hostname() !== "vm" || userInfo().username !== "root") throw new Error("record this in a container only, as root on a host named vm: unshare --uts sh -c 'hostname vm; …'");
  if (inUse(place(version))) throw new Error(`another run works in ${place(version)}`);
  // The person answered Claude Code's questions before they come.
  rmSync(place(version), { recursive: true, force: true }); mkdirSync(place(version));
  const rig = await open({ bin, home: place(version), projects: PROJECTS, pace: 12, codex: () => 'model = "gpt-6-astra"\n', codexWorks: true, asks: () => true });
  const answered = readFileSync(rig.at(".claude.json"), "utf8"), own = JSON.parse(answered);
  own.projects["/"] = { hasTrustDialogAccepted: true };
  for (const name of PROJECTS) own.projects[rig.at(`work/${name}/${name}.git`)] = { hasTrustDialogAccepted: true };
  writeFileSync(rig.at(".claude.json"), JSON.stringify(own));
  const page = async () => (await rig.ask({ kind: "load_home_conversation", request_id: 9 }, "home_conversation")).projects.find(row => row.project_key === rig.key);
  const answers = async () => (await page()).conversation.messages.filter(row => row.role === "assistant" && /and I changed nothing\.$/.test(row.text)).length;
  const answer = question => rig.send({ kind: "home_answer_decision", project_key: rig.key, decision_id: question.id, answer: question.options[0], request_id: 10 });
  const says = async words => { await rig.until("the PM takes it", async () => (await rig.tell(words)).ok, 60_000, 1000); console.log(words); };
  try {
    await rig.start();
    for (const name of PROJECTS) {
      const key = await rig.openProject(name), found = await rig.until("the project is looked at", () => rig.latest("migration_detected", key));
      rig.sendPage({ kind: "start_migration", tab_id: found.tab_id });
      await rig.until("the project is ready", () => rig.latest("migration_done", key), 120_000);
      await rig.until("the PM runs", () => rig.latest("pm_status", key)?.is_running, 120_000);
      if (name === "clock") {
        const asks = await rig.until("Codex asks", () => rig.messages.findLast(said => said.kind === "terminal_status" && /Codex asks something/.test(said.detail)), 60_000);
        rig.sendPage({ kind: "terminal_input", id: asks.id, data: "\r" });
      }
      await says("How is this project doing?"); await rig.until("the answer", answers, 120_000, 1000);
      rig.sendPage({ kind: "set_project_autonomy", running: true, automatic: true });
      if (name === "clock") break;
      // The next Project Manager works on Codex.
      const now = rig.latest("pm_status", key);
      rig.sendPage({ kind: "set_pm_launch_profile", project_key: key, member_id: now.configured_member_id, request_id: "codex", expected_profile_revision: now.profile_revision, agent_id: "codex" });
      await rig.until("Codex is chosen", () => rig.latest("pm_status", key).profile_revision !== now.profile_revision);
    }
    [rig.key] = Object.keys(rig.pages); rig.page = rig.pages[rig.key];
    // One task that was done, and three that the person stopped at a question.
    await says("Please make it say goodbye as well as hello.");
    answer(await rig.until("the agent asks", async () => (await page()).decisions[0], 180_000, 1500));
    await rig.until("it is merged", async () => (await rig.github()).pulls.some(pull => pull.state === "MERGED" || pull.merged), 300_000, 2000);
    await rig.until("it is closed", async () => (await rig.github()).issues.every(issue => issue.state === "CLOSED"), 180_000, 2000);
    rig.sendPage({ kind: "set_issue_monitor_max_active_agents", max_active_agents: 3 });
    await says("Please make it say goodbye in three ways.");
    const open_ones = await rig.until("three questions", async () => { const { decisions } = await page(); return decisions.length === 3 && decisions; }, 240_000, 1500);
    for (const { issue } of open_ones) {
      rig.sendPage({ kind: "stop_task", request_id: 70 + issue, issue_number: issue, how: "now", next: "hold" });
      await rig.until(`#${issue} is stopped`, () => rig.latest("stop_task_result")?.request_id === 70 + issue, 60_000);
    }
    await sleep(5000);
    const github = {};
    for (const name of PROJECTS) github[name] = await rig.github(undefined, name);
    rig.quit(); await rig.gwt.over; await sleep(3000);
    const files = {}, repositories = {};
    for (const folder of [".gwt", ".claude/projects", ".codex"]) kept(rig.home, folder, files);
    files[".claude.json"] = answered;
    // About its own folders gwt did not answer for the person, and what the
    // person was asked there says nothing about a gwt that does.
    files[".codex/config.toml"] = files[".codex/config.toml"].split(/^(?=\[)/m).filter(part => !part.startsWith("[projects.")).join("");
    for (const name of PROJECTS) {
      files[`github-${name}.json`] = JSON.stringify(github[name]);
      const base = rig.at(`work/${name}/${name}.git`), plain = file => readFileSync(join(base, file), "utf8");
      for (const file of [`work/${name}/.gwt/project.toml`, `work/${name}/.codex/hooks.json`]) if (existsSync(rig.at(file))) files[file] = readFileSync(rig.at(file), "utf8");
      const worktrees = Object.fromEntries(git(base, ["worktree", "list", "--porcelain"]).split("\n\n").map(row => [/^worktree (.*)$/m.exec(row)?.[1], /^branch refs\/heads\/(.*)$/m.exec(row)?.[1]]).filter(([, branch]) => branch).map(([place, branch]) => [relative(rig.home, place), branch]));
      repositories[name] = { origin: git(rig.at(`origins/${name}.git`), ["fast-export", "--all"]), clone: git(base, ["fast-export", "--all"]), config: plain("config"), worktrees };
    }
    mkdirSync(join(here, "homes"), { recursive: true });
    writeFileSync(join(here, `homes/${version}.json`), `${JSON.stringify({ version, files, repositories }, null, 1)}\n`);
    console.log(`${Object.keys(files).length} files`);
  } catch (error) { console.log(`STOPPED: ${error.stack}`); writeFileSync(rig.at("messages.jsonl"), rig.messages.map(said => JSON.stringify(said)).join("\n")); console.log(rig.home); process.exitCode = 1; } finally { await rig.close(); }
}
if (process.argv[1] === fileURLToPath(import.meta.url)) { await make(process.argv[2], process.argv[3]); process.exit(); }
