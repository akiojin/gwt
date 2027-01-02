// Stands in for the model behind the real Claude Code and the real Codex, so
// that they work without a sign-in and without a word leaving this machine.
//
//   node crates/gwt/tests/rehearsal/model.mjs <folder>
//
// It writes its address to `<folder>/model-url`, and reads `<folder>/model.json`
// before each answer:
//   {"wait": <seconds>}      it thinks that long
//   {"limit": true}          the account is at its limit for two hours
//   {"use": {"claude": [<tool>, <input>], "codex": [<tool>, <input>]}}
//                            it uses this tool, once
//   {"says": "…"}            its answer, "All is well." without it
//   {"answers": [["<part of the last words>", "…"], …]}
//                            its answer to those words
// `<folder>/model.jsonl` tells what it was asked last (`words`), all that was new
// (`fresh`), and by which tool.
import { appendFileSync, existsSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { randomUUID } from "node:crypto";

const [folder] = process.argv.slice(2), at = name => join(folder, name);
const now = () => (existsSync(at("model.json")) ? JSON.parse(readFileSync(at("model.json"), "utf8")) : {});
const id = kind => `${kind}_${randomUUID().replaceAll("-", "").slice(0, 16)}`;
const sleep = seconds => new Promise(done => setTimeout(done, seconds * 1000));
const HOURS = 2 * 60 * 60;

// The last words that a person, gwt or a hook put into the conversation.
const text = content => (typeof content === "string" ? content : (content ?? []).map(part => part.text ?? "").filter(Boolean).at(-1) ?? "");
const last = rows => rows?.findLast(row => row.role === "user" && text(row.content)) ?? {};
// All that came since the model spoke last, as a tool may hand on two at once.
const fresh = rows => (rows ?? []).slice((rows ?? []).findLastIndex(row => row.role === "assistant") + 1).filter(row => row.role === "user")
  .flatMap(row => (typeof row.content === "string" ? [row.content] : (row.content ?? []).map(part => part.text ?? ""))).filter(Boolean);

const server = createServer(async (request, response) => {
  let body = ""; for await (const part of request) body += part;
  const json = (code, said, headers = {}) => response.writeHead(code, { "content-type": "application/json", ...headers }).end(JSON.stringify(said));
  const codex = request.url.includes("/responses"), claude = /^\/v1\/messages(\?|$)/.test(request.url);
  if (request.url.includes("count_tokens")) return json(200, { input_tokens: 10 });
  if (request.method !== "POST" || !(codex || claude)) return json(404, {});
  const asked = JSON.parse(body), rule = now(), ends = Math.floor(Date.now() / 1000) + HOURS;
  // Beside its turns Claude Code asks for a title and the like, with no tools.
  const isTurn = codex || asked.tools?.length > 0, words = text(last(codex ? asked.input : asked.messages).content);
  if (isTurn) appendFileSync(at("model.jsonl"), `${JSON.stringify({ at: new Date().toISOString(), tool: codex ? "codex" : "claude", words: words.slice(0, 4000), fresh: fresh(codex ? asked.input : asked.messages).map(said => said.slice(0, 4000)) })}\n`);
  if (rule.limit && codex) return json(429, { error: { type: "usage_limit_reached", message: "The usage limit has been reached", plan_type: "pro", resets_at: ends } });
  if (rule.limit) {
    const name = "anthropic-ratelimit-unified";
    return json(429, { type: "error", error: { type: "rate_limit_error", message: "This request would exceed your account's rate limit." } },
      { [`${name}-status`]: "rejected", [`${name}-representative-claim`]: "five_hour", [`${name}-reset`]: ends, [`${name}-5h-status`]: "rejected", [`${name}-5h-reset`]: ends });
  }
  const use = isTurn ? rule.use?.[codex ? "codex" : "claude"] : null;
  if (use) { writeFileSync(at("model.json.new"), JSON.stringify({ ...rule, use: undefined })); renameSync(at("model.json.new"), at("model.json")); }
  const says = !isTurn ? "ok" : rule.answers?.find(([part]) => words.includes(part))?.[1] ?? rule.says ?? "All is well.";
  if (claude && !asked.stream) return json(200, { ...message(asked), content: [{ type: "text", text: says }], stop_reason: "end_turn" });
  response.writeHead(200, { "content-type": "text/event-stream" });
  const event = (type, more = {}) => response.write(`event: ${type}\ndata: ${JSON.stringify({ type, ...more })}\n\n`);
  await (codex ? asCodex : asClaude)({ event, says, use, message: message(asked), think: () => sleep(isTurn ? rule.wait ?? 0 : 0) });
  response.end();
});

const message = asked => ({ id: id("msg"), type: "message", role: "assistant", model: asked.model, content: [], stop_reason: null, stop_sequence: null, usage: { input_tokens: 10, output_tokens: 1 } });

async function asClaude({ event, says, use, message, think }) {
  event("message_start", { message }); await think();
  if (use) {
    event("content_block_start", { index: 0, content_block: { type: "tool_use", id: id("toolu"), name: use[0], input: {} } });
    event("content_block_delta", { index: 0, delta: { type: "input_json_delta", partial_json: JSON.stringify(use[1]) } });
  } else {
    event("content_block_start", { index: 0, content_block: { type: "text", text: "" } });
    event("content_block_delta", { index: 0, delta: { type: "text_delta", text: says } });
  }
  event("content_block_stop", { index: 0 });
  event("message_delta", { delta: { stop_reason: use ? "tool_use" : "end_turn", stop_sequence: null }, usage: { output_tokens: 5 } });
  event("message_stop");
}

async function asCodex({ event, says, use, think }) {
  const answer = id("resp");
  event("response.created", { response: { id: answer } }); await think();
  if (use) {
    const call = id("call"), given = typeof use[1] === "string" ? { type: "custom_tool_call", input: use[1] } : { type: "function_call", arguments: JSON.stringify(use[1]) };
    event("response.output_item.done", { output_index: 0, item: { id: id("fc"), call_id: call, name: use[0], ...given } });
  } else {
    const item = { type: "message", id: id("msg"), role: "assistant" };
    event("response.output_item.added", { output_index: 0, item: { ...item, content: [] } });
    event("response.output_text.delta", { output_index: 0, content_index: 0, item_id: item.id, delta: says });
    event("response.output_item.done", { output_index: 0, item: { ...item, content: [{ type: "output_text", text: says, annotations: [] }] } });
  }
  event("response.completed", { response: { id: answer, usage: { input_tokens: 10, output_tokens: 5, total_tokens: 15, input_tokens_details: { cached_tokens: 0 }, output_tokens_details: { reasoning_tokens: 0 } } } });
}

server.listen(0, "127.0.0.1", () => writeFileSync(at("model-url"), `http://127.0.0.1:${server.address().port}`));
