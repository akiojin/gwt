/* pm-conversation-home AC-077: the chat shows the answers of a PM, and not what
 * it says while it works, for both tools and at both sizes of the page. */
import { expect, test } from "@playwright/test";
import { mkdirSync, realpathSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join } from "node:path";
import { gotoLiveGwt, withLiveGwtBackendLock } from "./_helpers/live-gwt";
import { seedFixturePm } from "./_helpers/pm-state.cjs";

const BASE = process.env.GWT_PLAYWRIGHT_BASE_URL ?? "";
const HOME = process.env.GWT_PLAYWRIGHT_CHECK_HOME ?? "";
const PROJECT = process.env.GWT_PLAYWRIGHT_PROJECT_ROOT ?? "";
const STATE = process.env.GWT_PLAYWRIGHT_PROJECT_STATE ?? "";
const KEY = process.env.GWT_PLAYWRIGHT_PROJECT_KEY ?? "";

// Each tool has words of its own, so that the talk of one cannot pass for the other.
const shown = (tool: string) => [`Is the release out, ${tool}?`, `The release failed, says ${tool}. I check it.`, "1. Wait for the fix (Recommended)"];
const WORKING = "Comparing the records now";

type Said = { role: "user" | "assistant"; text: string; goesOn?: boolean };
const talk = (tool: string): Said[] => [
  { role: "user", text: shown(tool)[0] },
  { role: "assistant", text: WORKING, goesOn: true },
  { role: "assistant", text: `${shown(tool)[1]}\n\n${shown(tool)[2]}\n2. Ship it today` },
  // A round of its own without news.
  { role: "assistant", text: WORKING, goesOn: true },
  { role: "assistant", text: "[gwt] Reports only" },
];

function seed(tool: "ClaudeCode" | "Codex") {
  const id = `talk-${tool.toLowerCase()}`, at = new Date().toISOString(), TALK = talk(tool);
  const records = tool === "Codex"
    ? [{ type: "session_meta", payload: { id, cwd: PROJECT } }, ...TALK.map(({ role, text, goesOn }, index) => ({ type: "response_item",
      payload: { type: "message", id: `${id}-${index}`, role, phase: goesOn ? "commentary" : "final_answer",
        content: [{ type: role === "user" ? "input_text" : "output_text", text }] } }))]
    : TALK.map(({ role, text, goesOn }, index) => ({ type: role, uuid: `${id}-${index}`, sessionId: id, cwd: PROJECT,
      message: { role, stop_reason: goesOn ? "tool_use" : "end_turn", content: [{ type: "text", text }] } }));
  const file = tool === "Codex" ? join(HOME, `.codex/sessions/2026/12/31/rollout-2026-12-31T00-00-00-${id}.jsonl`)
    : join(HOME, `.claude/projects/project/${id}.jsonl`);
  mkdirSync(dirname(file), { recursive: true });
  writeFileSync(file, records.map(record => `${JSON.stringify(record)}\n`).join(""));
  const sessions = join(HOME, ".gwt/sessions"), session = `pm-${id}`;
  mkdirSync(sessions, { recursive: true });
  writeFileSync(join(sessions, `${session}.toml`), `id = "${session}"\nworktree_path = ${JSON.stringify(PROJECT)}\nbranch = "develop"\n`
    + `agent_id = { type = "${tool}" }\nstatus = "Stopped"\ncreated_at = "${at}"\nupdated_at = "${at}"\n`
    + `last_activity_at = "${at}"\nagent_session_id = "${id}"\ndisplay_name = "PM"\n`);
  seedFixturePm(STATE, { registration: { session_id: session, agent_id: tool === "Codex" ? "codex" : "claude",
    worktree_path: PROJECT, created_at: at } });
}

test.describe("the chat with a PM (live backend)", () => {
  test.skip(!BASE, "requires browser-check's isolated checkout instance");
  test.skip(process.platform === "win32", "the PM's session record uses POSIX paths");
  test.setTimeout(120_000);

  test("shows its answers and not what it says while it works", async ({ page }, info) => {
    await withLiveGwtBackendLock(BASE, info, async () => {
      expect(realpathSync(HOME)).not.toBe(realpathSync(homedir()));
      const theme = info.project.name.includes("light") ? "light" : "dark";
      const errors: string[] = [];
      page.on("pageerror", error => errors.push(error.message));
      page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
      await page.addInitScript(value => localStorage.setItem("gwt:ui:theme", value), theme);
      for (const tool of ["ClaudeCode", "Codex"] as const) {
        seed(tool);
        await gotoLiveGwt(page, BASE, { enableTestBridge: true, projectKey: KEY });
        await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
        for (const [size, width, height] of [["computer", 1440, 900], ["phone", 390, 844]] as const) {
          await page.setViewportSize({ width, height });
          await page.goto(new URL(`/p/${KEY}?view=chat`, BASE).toString());
          const chat = page.getByRole("log", { name: /^Conversation with/ });
          for (const text of shown(tool)) await expect(chat).toContainText(text.replace(/^1\. /, ""));
          await expect(chat).not.toContainText(WORKING);
          await expect(chat).not.toContainText("Reports only");
          await page.screenshot({ path: info.outputPath(`${tool}-${size}-${theme}.png`) });
        }
      }
      expect(errors, "console / page errors").toEqual([]);
    });
  });
});
