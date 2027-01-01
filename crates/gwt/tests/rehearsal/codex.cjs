// A stand-in for the `codex` command, as far as a start goes: it asks about
// the folder, as 0.179 does, unless its settings trust it. Then it rests at its
// prompt, or works like the other stand-in. It reaches nothing outside this
// machine.
const { execFileSync } = require("node:child_process");
const fs = require("node:fs");
const path = require("node:path");

const HOME = process.env.REHEARSAL_HOME, argv = process.argv.slice(2), cwd = process.cwd();
const settings = path.join(process.env.CODEX_HOME || path.join(HOME, ".codex"), "config.toml");
const log = (name, value) => fs.appendFileSync(path.join(HOME, name), `${JSON.stringify(value)}\n`);

if (argv[0] === "--version") { console.log("codex-cli 0.179.0"); process.exit(0); }
if (argv[0] === "login") { console.log("Logged in using ChatGPT"); process.exit(0); }
if (argv.includes("features")) process.exit(0);
if (["app-server", "exec", "mcp"].includes(argv[0])) { log("codex-refused.jsonl", { argv }); process.exit(2); }

// `[projects."<folder>"]` and the level under it: the folder itself, or else the
// project whose working tree it is, as Codex looks it up.
const parts = fs.readFileSync(settings, "utf8").split(/^(?=\[)/m);
const saved = folder => /^trust_level\s*=\s*"(\w+)"/m.exec(parts.find(part => part.startsWith(`[projects.${JSON.stringify(folder)}]`)) ?? "")?.[1];
let project;
try { project = path.dirname(execFileSync("git", ["rev-parse", "--path-format=absolute", "--git-common-dir"], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).trim()); } catch { /* not in a repository: only the folder itself counts */ }
const level = saved(cwd) ?? (project && saved(project));
log("codex-starts.jsonl", { at: new Date().toISOString(), cwd, settings, level: level ?? null, argv });
// Where it is to work, the parts of the other stand-in do that under its name.
const mayWork = JSON.parse(fs.readFileSync(path.join(HOME, "rehearsal.json"), "utf8")).codexWorks;
const work = () => { process.env.REHEARSAL_TOOL = "codex"; require("./claude.cjs"); };
if (level === "trusted" && mayWork) { work(); return; }
const show = text => process.stdout.write(text.replace(/\n/g, "\r\n"));
const prompt = `\x1b[2J\x1b[H>_ OpenAI Codex (v0.179.0)\n\ndirectory: ${cwd}\n\n› Ask Codex to do anything\n\n  ? for shortcuts\n`;
if (process.stdin.isTTY) process.stdin.setRawMode(true);
process.stdin.on("data", function answer(key) {
  if (String(key).includes("\x03")) process.exit(0);
  if (level === "trusted" || !String(key).includes("\r")) return;
  if (level || !mayWork) { show(prompt); return; }
  // The answer is kept, and the work begins.
  fs.appendFileSync(settings, `\n[projects.${JSON.stringify(cwd)}]\ntrust_level = "trusted"\n`);
  process.stdin.off("data", answer);
  work();
});
for (const signal of ["SIGTERM", "SIGHUP"]) process.once(signal, () => process.exit(0));
// A folder the person marked as untrusted opens without its settings.
const [says, choice] = level === "untrusted"
  ? ["Config, hooks, and exec policies from untrusted folders stay disabled.", "Open restricted"]
  : ["Trust this folder? Codex can read, edit, and run files here.", "Trust and continue"];
if (level !== "trusted") log("questions.jsonl", { at: new Date().toISOString(), tool: "Codex", question: level ? says : "Trust this folder?", cwd });
show(level === "trusted" ? prompt : `\n  Folder access\n  ${cwd}\n\n  ${says}\n\n› 1. ${choice}\n  2. Quit\n\n  enter continue · esc quit\n`);
