// A stand-in for the `codex` command, as far as a start goes: it asks whether
// the folder is to be trusted, as 0.179 does, unless its settings say so. Then
// it rests at its prompt. It reaches nothing outside this machine.
const fs = require("node:fs");
const path = require("node:path");

const HOME = process.env.REHEARSAL_HOME, argv = process.argv.slice(2), cwd = process.cwd();
const settings = path.join(process.env.CODEX_HOME || path.join(HOME, ".codex"), "config.toml");
const log = (name, value) => fs.appendFileSync(path.join(HOME, name), `${JSON.stringify(value)}\n`);

if (argv[0] === "--version") { console.log("codex-cli 0.179.0"); process.exit(0); }
if (argv[0] === "login") { console.log("Logged in using ChatGPT"); process.exit(0); }
if (argv.includes("features")) process.exit(0);
if (["app-server", "exec", "mcp"].includes(argv[0])) { log("codex-refused.jsonl", { argv }); process.exit(2); }

// `[projects."<folder>"]` and the level under it.
const level = /^trust_level\s*=\s*"(\w+)"/m.exec(fs.readFileSync(settings, "utf8").split(/^(?=\[)/m).find(part => part.startsWith(`[projects.${JSON.stringify(cwd)}]`)) ?? "")?.[1];
log("codex-starts.jsonl", { at: new Date().toISOString(), cwd, settings, level: level ?? null, argv });
const show = text => process.stdout.write(text.replace(/\n/g, "\r\n"));
const prompt = `\x1b[2J\x1b[H>_ OpenAI Codex (v0.179.0)\n\ndirectory: ${cwd}\n\n› Ask Codex to do anything\n\n  ? for shortcuts\n`;
if (process.stdin.isTTY) process.stdin.setRawMode(true);
process.stdin.on("data", key => {
  if (String(key).includes("\x03")) process.exit(0);
  if (level !== "trusted" && String(key).includes("\r")) show(prompt);
});
for (const signal of ["SIGTERM", "SIGHUP"]) process.once(signal, () => process.exit(0));
show(level === "trusted" ? prompt
  : `\n  Folder access\n  ${cwd}\n\n  Trust this folder? Codex can read, edit, and run files here.\n\n› 1. Trust and continue\n  2. Quit\n\n  Press enter to continue\n`);
