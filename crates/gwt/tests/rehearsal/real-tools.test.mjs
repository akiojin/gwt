// The person talks to the Project Manager with the real gwt and the real Claude
// Code and Codex. Only the model behind them is a stand-in (`model.mjs`), so
// nobody signs in, nothing is paid, and nothing leaves this machine.
//
//   cargo build -p gwt --bin gwt --bin gwtd
//   GWT_REAL_CLAUDE=<claude> GWT_REAL_CODEX=<codex> node --test crates/gwt/tests/rehearsal/real-tools.test.mjs
//
// The other flows use stand-ins for the tools, which draw what we know of them.
// When Codex got a new input line, all of those passed, and no short message
// reached its Project Manager any more.
import assert from "node:assert/strict";
import { after, before, describe, test } from "node:test";
import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { cpus } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { lines, open, sleep } from "./rig.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const TOOLS = { claude: process.env.GWT_REAL_CLAUDE, codex: process.env.GWT_REAL_CODEX };
const WALKS = [["claude", "claude"], ["codex", "codex"], ["codex, whose terminal told no colors in time", "codex", true]];
const LOOK = JSON.parse(readFileSync(join(here, "../looks/texts.json"), "utf8"));
const RICH = "It is ready to look at: [the page](https://example.com/settings).\n\n- first\n- second\n\n| Task | State |\n| --- | --- |\n| #2 | merged |\n\n```sh\nnpm test\n```";

async function walk(name, tool, noColors, body) {
  // Codex keeps its helpers out of /tmp. On a Mac /var is a link, and Codex
  // knows a folder, and the hooks gwt trusted in it, by its real name only.
  const home = realpathSync(mkdtempSync("/var/tmp/gwt-rehearsal-")), at = name => join(home, name), passed = [];
  const model = spawn(process.execPath, [join(here, "model.mjs"), home], { stdio: "inherit" });
  while (!existsSync(at("model-url"))) { assert.equal(model.exitCode, null, "the stand-in for the model ended"); await sleep(20); }
  const url = readFileSync(at("model-url"), "utf8");
  const provider = ['model = "gpt-6-astra"', 'model_provider = "stand_in"', "check_for_update_on_startup = false", "[analytics]", "enabled = false",
    "[model_providers.stand_in]", 'name = "Stand-in"', `base_url = "${url}/v1"`, 'wire_api = "responses"', "requires_openai_auth = false", ""].join("\n");
  const rig = await open({ home, codex: () => provider }).catch(error => { model.kill(); throw error; });
  const script = (name, body) => writeFileSync(at(`bin/${name}`), `#!/bin/sh\n${body}\n`, { mode: 0o755 });
  // Who is signed in is the one thing that the real ones can't say here.
  script("claude", `export ANTHROPIC_BASE_URL='${url}' CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 DISABLE_AUTOUPDATER=1 IS_SANDBOX=1\n[ "$1" = auth ] && exec '${process.execPath}' '${at("parts/claude.cjs")}' "$@"\nexec '${TOOLS.claude}' "$@"`);
  script("codex", `[ "$1" = login ] && { echo "Logged in using ChatGPT"; exit 0; }\n${noColors ? `[ -t 0 ] && [ -t 1 ] && [ "$1" != --version ] && exec python3 '${at("parts/no-colors.py")}' '${TOOLS.codex}' "$@"\n` : ""}exec '${TOOLS.codex}' "$@"`);
  const step = async (name, work) => { const from = Date.now(), value = await work(); passed.push(`${name} (${((Date.now() - from) / 1000).toFixed(1)}s)`); return value; };
  Object.assign(rig, {
    model: rule => writeFileSync(at("model.json"), JSON.stringify(rule)),
    // Claude Code tells the model of a long text that it was pasted.
    asked: words => lines(at("model.jsonl")).filter(row => row.words.includes(words) && !/hook/.test(row.words)),
    chat: async () => (await rig.ask({ kind: "load_home_conversation", request_id: 9 }, "home_conversation")).projects.find(project => project.project_key === rig.key).conversation.messages,
    // The person writes, and what they wrote reaches the PM, once.
    async says(words) {
      const sent = await rig.tell(words);
      assert.ok(sent.ok, `gwt did not send ${JSON.stringify(words.slice(0, 40))}: ${sent.error}`);
    },
    async gets(words, answer) {
      await rig.until(`the PM reads ${JSON.stringify(words.slice(0, 40))}`, () => rig.asked(words).length, 30_000);
      const row = await rig.until("its answer is in the chat", async () => {
        const chat = await rig.chat(), from = chat.findLastIndex(row => row.role === "user" && row.text.includes(words));
        return from >= 0 && chat.slice(from).find(row => row.role === "assistant" && row.text.includes(answer));
      }, 30_000, 500);
      const mine = (await rig.chat()).filter(row => row.role === "user" && row.text.includes(words));
      assert.equal(mine.length, 1, "it stands in the chat once");
      // Claude Code wraps a long paste in tags of its own.
      assert.equal(mine[0].text.trim(), words.trim(), "the chat shows what the person wrote");
      return row;
    },
  });
  try {
    await step("gwt starts, and its PM runs on this tool", async () => {
      await rig.start();
      const other = tool === "codex" ? "claude" : "codex";
      await rig.until("the other tool is off", async () => {
        const from = rig.messages.length;
        rig.send({ kind: "set_account_used", account_id: other, on: false }); await sleep(500);
        return rig.messages.slice(from).some(row => row.kind === "execution_environments");
      });
      const key = await rig.openProject(), found = await rig.until("the project is looked at", () => rig.latest("migration_detected", key));
      rig.sendPage({ kind: "start_migration", tab_id: found.tab_id });
      await rig.until("the project is ready", () => rig.latest("migration_done", key), 120_000);
      const first = await rig.until("the PM begins", () => lines(at("model.jsonl")).find(row => row.words.includes("gwt-pm")), 90_000);
      assert.equal(first.tool, tool);
      await rig.until("the PM rests", () => rig.latest("terminal_status", key)?.status === "idle", 60_000);
    });
    await body(rig, step);
    console.log([name, ...passed].join("\n  "));
  } catch (error) {
    console.log([`${name}: STOPPED: ${error.message}`, ...passed, `kept in ${home}`, "--- what the model was asked", ...lines(at("model.jsonl")).slice(-8).map(row => `${row.at} ${JSON.stringify(row.words.slice(0, 100))}`),
      "--- what gwt said of the terminal", ...rig.messages.filter(said => ["terminal_status", "pane_send_result"].includes(said.kind)).slice(-8).map(said => JSON.stringify(said).slice(0, 300))].join("\n"));
    writeFileSync(at("messages.jsonl"), rig.messages.map(said => JSON.stringify(said)).join("\n"));
    throw error;
  } finally { if (process.env.KEEP) writeFileSync(at("messages.jsonl"), rig.messages.map(said => JSON.stringify(said)).join("\n")); await rig.close(); model.kill(); }
  rmSync(home, { recursive: true, force: true, maxRetries: 20, retryDelay: 500 });
}

// What a person does with a PM on one day.
const DAY = async (rig, step) => {
  for (const [kind, words] of Object.entries(LOOK)) await step(`a text (${kind}) gets there, and its answer comes back`, async () => {
    rig.model({ answers: [[words.slice(-30), `Read: ${kind}`]] });
    await rig.says(words);
    await rig.gets(words, `Read: ${kind}`);
  });
  await step("two short ones while it works get there too", async () => {
    rig.model({ wait: 12 });
    await rig.says("Look around");
    // Its model has it before gwt hears of it, on a busy PC by seconds.
    await rig.until("the PM works", () => rig.asked("Look around").length && rig.latest("terminal_status", rig.key).status === "running", 60_000);
    // The next one works on, too, so that the last comes in between again.
    rig.model({ wait: 5, answers: [["And this", "Read: the last"]] });
    await rig.says("急ぎです");
    await rig.says("And this");
    await rig.until("the PM reads both", () => {
      const read = lines(rig.at("model.jsonl")).flatMap(row => row.fresh).join("\n");
      return ["急ぎです", "And this"].every(words => read.includes(words));
    }, 60_000);
    await rig.until("the last is answered", async () => (await rig.chat()).some(row => row.role === "assistant" && row.text === "Read: the last"), 60_000, 500);
    const chat = await rig.until("both are in the chat", async () => { const chat = await rig.chat(); return ["急ぎです", "And this"].every(words => chat.some(row => row.role === "user" && row.text.includes(words))) && chat; }, 30_000, 500);
    for (const words of ["急ぎです", "And this"]) assert.equal(chat.filter(row => row.role === "user").map(row => row.text).join("\n").split(words).length - 1, 1, `${words} was typed once`);
  });
  // On a PC words can stand there that a person has not sent. Once nothing but
  // these could be sent from a phone any more, whatever it was.
  await step("a draft in the PM's terminal keeps nothing back once it is cleared", async () => {
    const terminal = await rig.until("the PM rests", () => { const now = rig.latest("terminal_status", rig.key); return now.status === "idle" && now; }, 30_000);
    const type = data => rig.sendPage({ kind: "terminal_input", id: terminal.id, data });
    type("A draft"); await sleep(1000);
    const sent = await rig.tell("Behind it");
    assert.ok(!sent.ok && /holds text that was not sent|is not in the agent's input line/.test(JSON.stringify(sent)), `the person hears why it did not go: ${JSON.stringify(sent)}`);
    await sleep(1000); assert.equal(rig.asked("Behind it").length, 0, "refused, so the PM must not get it");
    // As the phone clears it.
    type("\x7f".repeat(1000)); await sleep(1000);
    rig.model({ answers: [["Next one", "Read: next"]] });
    await rig.says("Next one");
    await rig.gets("Next one", "Read: next");
  });
  await step("a link, a list, a table and code come back as what they are", async () => {
    rig.model({ answers: [["Show me", RICH]] });
    await rig.says("Show me");
    const tree = JSON.stringify((await rig.gets("Show me", "It is ready")).text_tree);
    for (const part of ['"https://example.com/settings"', '"list"', '"table"', '"code']) assert.ok(tree.includes(part), `${part} in ${tree}`);
  });
  await step("gwt starts again: the chat is there, and the PM still answers", async () => {
    await rig.kill(); await sleep(500);
    await rig.start(); await rig.openProject();
    await rig.until("the chat is back", async () => (await rig.chat()).some(row => row.text.includes("It is ready")), 90_000, 1000);
    rig.model({ answers: [["Still there?", "Yes, still here"]] });
    await rig.until("gwt takes it", async () => (await rig.tell("Still there?")).ok, 60_000, 1000);
    await rig.gets("Still there?", "Yes, still here");
  });
};

describe("the person and the PM, with the real tools", { concurrency: 3, timeout: 450_000 }, () => {
  for (const [name, tool, noColors] of WALKS) test(name, { skip: !TOOLS[tool] && "GWT_REAL_CLAUDE and GWT_REAL_CODEX name the tools" }, () => walk(name, tool, noColors, DAY));
});

// What a tool draws comes in pieces, and they end anywhere on a PC with more to
// do than it can. One such end once stopped the terminal of the PM for good.
describe("three at once, on a busy PC", { concurrency: 3, timeout: 450_000 }, () => {
  const loops = [];
  before(() => { if (TOOLS.claude) for (const _ of cpus()) loops.push(spawn(process.execPath, ["-e", "for (const end = Date.now() + 450_000; Date.now() < end;);"])); });
  after(() => loops.forEach(loop => loop.kill()));
  for (const nth of ["first", "second", "third"]) test(`claude, the ${nth}`, { skip: !TOOLS.claude && "GWT_REAL_CLAUDE names the tool" }, () => walk(`claude, the ${nth}`, "claude", false, DAY));
});
