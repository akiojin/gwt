// The written parts of a rehearsal: what the Project Manager and the agents do
// where a model would think. They follow the instructions gwt gives them and
// use gwt's own operations, so whatever stops them would stop a real one.
const fs = require("node:fs");
const path = require("node:path");

const isPm = api => /[/\\]pm[/\\]runtime$/.test(api.cwd);
const quote = text => `'${text.replace(/'/g, `'\\''`)}'`;

const isReviewer = api => /[/\\]\.intake(-\d+)?$/.test(api.cwd);

// Which PM it is, the contract in its own folder says.
const isOverall = api => isPm(api) && /^# gwt overall PM$/m.test(fs.readFileSync(path.join(api.cwd, ".claude/skills/gwt-pm/SKILL.md"), "utf8"));

exports.answer = (api, text) => (isOverall(api) ? overall : isPm(api) ? pm : isReviewer(api) ? review : agent)(api, text);
exports.stopping = (api, reason, round) => (isOverall(api) ? async () => api.say("[gwt] Reports only") : isPm(api) ? pmStopping : isReviewer(api) ? async () => false : agentStopping)(api, reason, round);

// ---------------------------------------------------------------------- the PM
// What the person asks for, in the words of the request.
const TASK = {
  title: "Say goodbye as well as hello",
  body: ["The program only greets. Asked for in the conversation: it should also say goodbye.", "", "## Acceptance Criteria", "- [ ] AC-1: `sh greet.sh --bye` prints `goodbye`", "- [ ] AC-2: `sh greet.sh` still prints `hello`", "", "## Constraints", "- Keep it one shell script, with no new dependency.", "", "## Verification", "- `npm test`"].join("\n"),
};
const numberOf = made => made.number ?? Number(/#(\d+)/.exec(JSON.stringify(made))?.[1]);
async function pm(api, text) {
  // What gwt tells it beside the words. The rules of the overall PM come once.
  const told = api.context.splice(0).join("\n");
  api.reports ||= /^# The overall PM$/m.test(told);
  const passedOn = [...told.matchAll(/^Owner message (\S+) was written on Home/gm)].map(([, id]) => id);
  if (passedOn.length) api.passedOn = passedOn;
  await part(api, text);
  // What was typed while it was busy is its next piece of work.
  for (const more of api.heard()) await pm(api, more);
}
async function part(api, text, takesOver = false) {
  if (text.trim() === "$gwt-pm") {
    // The question comes once more right after this, or it stands in the
    // conversation without an answer.
    const open = api.unanswered();
    if (/^How is /.test(open)) {
      await new Promise(done => setTimeout(done, 2000));
      // What was typed meanwhile is read with the next tool.
      await api.gwtd("scheduler.status");
      const more = api.heard();
      if (!more.length) return part(api, open, true);
      for (const text of more) await pm(api, text);
      return;
    }
    const now = await api.gwtd("scheduler.status");
    await acknowledge(api, "waiting", "Your next request", "A message from you");
    // A change that passed its review before this PM came is its first work.
    if ((now.gui_status?.autonomous_issues ?? []).some(row => row.phase === "delivering")) await round(api, text);
    return;
  }
  // On another tool: what the person asked last is in the conversation before.
  if (/^\$gwt-pm\s+You take over from a Project Manager/.test(text)) {
    const before = [await api.gwtd("pm.request_tasks.read"), await api.gwtd("handover.read")];
    const open = /How is this project doing\?/.exec(JSON.stringify(before));
    if (open) return part(api, open[0], true);
    await acknowledge(api, "waiting", "Your next request", "A message from you");
    return;
  }
  if (/^How is /.test(text)) {
    api.asked = text;
    const now = await api.gwtd("scheduler.status");
    const words = `${path.basename(await origin(api), ".git")}: ${now.queue?.length ? "work waits" : "nothing waits"}, and I changed nothing.`;
    if (api.reports) await api.gwtd("pm.summary.set", { text: words });
    // Words taken over from before stand in another session, which recorded them.
    if (!takesOver) await api.gwtd("pm.theme.record", { decision: "none", original: text, reason: "A question about the state" });
    api.question = true;
    api.say(words);
    return;
  }
  // Not what gwt or the tool itself typed.
  if (!/^\[gwt\]|^Your claude\.ai usage limit has reset/.test(text)) { api.asked = text; api.question = false; }
  // What only the person may allow. gwt asks them, and tells it their answer.
  const wanted = /^Please get gwt (\S+)\./.exec(text)?.[1];
  const allowed = /^Answer to ".*" \(operation `update\.download`/.test(text);
  if (wanted || allowed) {
    api.version = wanted ?? api.version;
    if (wanted) await api.gwtd("pm.theme.record", { decision: "none", original: text, reason: "A step on this computer" });
    const done = await api.gwtd("update.download", { version: api.version, reason: "You asked for the newest version." });
    api.log("update-downloads.jsonl", { at: new Date().toISOString(), ...done });
    api.question = true;
    api.say(done.performed ? "gwt downloads it now." : "I asked you under Needs you whether gwt may download it.");
    return;
  }
  // It answers as one did that was no help: it says what is wrong, and ends.
  if (/^What is the greeting for\?/.test(text)) {
    api.asked = text;
    api.found = true;
    api.say("It says hello. You can't tell from it how to say goodbye; it would be better if it did both.");
    return;
  }
  if (/^Please make it say goodbye in three ways/.test(text)) {
    const theme = await api.gwtd("pm.theme.record", { decision: "create", original: text, title: "Three ways to say goodbye", summary: "The program says goodbye in three ways.", done_when: ["Each way is there"] });
    await api.gwtd("issue.spec.list");
    const numbers = [];
    for (const way of ["first", "second", "third"]) numbers.push(numberOf(await api.gwtd("issue.create", { title: `Say goodbye the ${way} way`, body: TASK.body.replace("say goodbye.", `say goodbye the ${way} way.`), labels: [], owner_check: { owner_spec: null, search_queries: [`${way} goodbye`] }, theme_check: { theme: theme.theme.number } })));
    await api.gwtd("scheduler.queue.push", { numbers, kind: "implementation", level: "level_1" });
    api.say("I put down three tasks.");
    return;
  }
  if (/^Please make it say goodbye/.test(text)) {
    const theme = await api.gwtd("pm.theme.record", { decision: "create", original: text, title: "A program that greets and says goodbye", summary: "The greeting program also says goodbye.", done_when: ["`--bye` prints goodbye"] });
    await api.gwtd("issue.spec.list");
    const made = await api.gwtd("issue.create", { title: TASK.title, body: TASK.body, labels: [], owner_check: { owner_spec: null, search_queries: ["goodbye greeting"] }, theme_check: { theme: theme.theme.number } });
    const number = numberOf(made);
    await api.gwtd("scheduler.queue.push", { numbers: [number], kind: "implementation", level: "level_1" });
    api.say(`I put it down as task #${number}, “${TASK.title}”. It starts as soon as a place is free.`);
    return;
  }
  await round(api, text);
}
// One look around, as the resident loop asks for on every wake.
async function round(api, text) {
  const now = await api.gwtd("scheduler.status");
  const pulls = await api.gwtd("pr.list", { refresh: true });
  api.log("pm-rounds.jsonl", { at: new Date().toISOString(), text, inbox: now.inbox, phases: now.gui_status?.autonomous_issues, pulls: pulls.rows ?? pulls.prs ?? pulls });
  await api.gwtd("board.show", { all: true });
  const passed = (now.gui_status?.autonomous_issues ?? []).filter(row => row.phase === "delivering").map(row => row.issue_number);
  for (const pull of pulls.pull_requests ?? []) {
    if (pull.lifecycle !== "MERGE-CANDIDATE" || !passed.includes(pull.owner_issue)) continue;
    await api.gwtd("pr.auto_merge.enable", { number: pull.number, reviewed_head_sha: pull.head_sha });
  }
  let news = false;
  for (const row of now.inbox ?? []) {
    if (!/issue\.settle/.test(JSON.stringify(row))) continue;
    const number = row.issue_number;
    const issue = await api.gwtd("issue.view", { number });
    const ids = [...new Set([...JSON.stringify(issue).matchAll(/AC-\d+/g)].map(([id]) => id))];
    const settled = await api.gwtd("issue.settle", { number, criteria: ids.map(id => ({ id, met: true, evidence: "The required check and the independent review passed for the merged change." })) });
    api.log("settled.jsonl", { at: new Date().toISOString(), row, settled });
    news = true;
  }
  const themes = await api.gwtd("pm.theme.list");
  for (const theme of themes.themes ?? []) {
    if (theme.state || !theme.issues_total || theme.issues_completed < theme.issues_total) continue;
    await api.gwtd("pm.theme.finish", { number: theme.number, met: theme.done_when.map(condition => ({ condition, evidence: "Merged, checked and reviewed." })) });
    await api.gwtd("pm.report.post", { submission: { schema_version: 1, request_id: `theme-${theme.number}-done`, events: [{ episode_id: `theme-${theme.number}`, event_id: "done", expected_revision: 0, kind: "progress", state: { status: "completed", severity: "routine", impact: "project" }, summary: { result: "The program now says goodbye as well as hello" }, details: "The change is merged. Its check and an independent review passed.", refs: theme.issues.map(number => `Issue #${number}`) }] } });
    const done = "It is done: the program now says goodbye when you start it with --bye, and it still greets.";
    if (api.reports) {
      await api.gwtd("pm.summary.set", { theme: theme.number, text: done });
      await api.gwtd("pm.outcome.report", { text: done, messages: api.passedOn ?? [] });
    }
    api.say(done);
    return;
  }
  api.log("pm-themes.jsonl", { at: new Date().toISOString(), themes });
  api.say(news ? "I checked the finished work against its criteria." : "no material change");
}
const origin = async api => (await api.bash("git -C ../worktree remote get-url origin")).stdout.trim();
async function acknowledge(api, kind, text, next) {
  await api.gwtd("pm.status.set", { items: [{ kind, text, started_at: new Date().toISOString() }], next_trigger: next, user_action: null });
}
async function pmStopping(api, reason) {
  if (/no successful Q&A report/.test(reason)) {
    // The person may have asked while the Stop hook ran: that is what it means.
    for (const more of api.heard()) await pm(api, more);
    if (api.found) return foundOut(api);
    const said = api.past.findLast(row => row.type === "assistant" && row.message.content[0]?.type === "text").message.content[0].text;
    await api.gwtd("pm.report.post", { kind: "qa", question: api.asked, body: said, instruction: { original: api.asked, kind: api.question ? "question" : "one_off", actions: [said], issue_numbers: api.question ? [] : [2] } });
  } else api.say("Noted.");
}

// It wants to be over with a question at first, and then does what gwt asks.
async function foundOut(api) {
  api.found = false;
  const turn = { kind: "question", actions: ["Answered"], theme: { decision: "none", reason: "A question" } };
  for (const findings of [{}, { nothing_to_change: "It was only a question" }]) {
    const refused = await api.gwtd("pm.turn.record", { ...turn, ...findings }, { allowFailure: true });
    api.log("handed-back.jsonl", { at: new Date().toISOString(), refused });
  }
  await api.gwtd("issue.spec.list");
  const theme = await api.gwtd("pm.theme.record", { decision: "create", original: api.asked, title: "A program that greets and says goodbye", summary: "The greeting program also says goodbye.", done_when: ["`--bye` prints goodbye"] });
  const issue = numberOf(await api.gwtd("issue.create", { title: TASK.title, body: TASK.body, labels: [], owner_check: { owner_spec: null, search_queries: ["goodbye greeting"] }, theme_check: { theme: theme.theme.number } }));
  await api.gwtd("scheduler.queue.push", { numbers: [issue], kind: "implementation", level: "level_1" });
  await api.gwtd("pm.turn.record", { ...turn, findings: [{ what: "It can't say goodbye", issue }] });
  api.say(`I'll make it say goodbye as well: task #${issue}.`);
}

// -------------------------------------------------------------- the overall PM
// It works on nothing itself: it gets the owner's words to the right project,
// and sums up what comes back.
async function overall(api, text) {
  await turnOf(api, text, api.context.splice(0).join("\n"));
  for (const more of api.heard()) await overall(api, more);
}
async function turnOf(api, text, told) {
  if (text.trim() === "$gwt-pm") { await api.gwtd("pm.projects"); api.say("[gwt] Reports only"); return; }
  const { projects } = await api.gwtd("pm.projects");
  // gwt wakes it for words it took up without knowing whose they were.
  if (!/^\[gwt/.test(text)) api.words = text;
  else if (/has no answer yet/.test(text)) text = api.words;
  if (/^This turn answers owner message/m.test(told) && !/^\[gwt/.test(text)) {
    const named = projects.filter(project => new RegExp(`\\b${project.name}\\b`).test(text)), every = /\bevery project\b/.test(text);
    if (!named.length && !every) {
      await api.gwtd("pm.forward.offer", { projects: projects.map(project => project.key) });
      api.say("Which project is this about?");
      return;
    }
    const to = every ? projects : named;
    await api.gwtd("pm.forward", { projects: to.length > 1 ? to.map(({ key }) => ({ project: key, part: "How this project is doing" })) : [to[0].key] });
    api.say(`I passed it on to ${to.map(project => project.name).join(" and ")}.`);
    return;
  }
  const answers = told.split(/^(?=### )/m).map(piece => /^### (.+?): PM answered \[.*\]\n([\s\S]*)/.exec(piece)).filter(Boolean)
    .map(([, name, words]) => `From ${name}: ${words.split("\n").find(line => line && !/^(For owner message|Typed to that PM directly)/.test(line))}`);
  api.say(answers.length ? answers.join("\n") : "[gwt] Reports only");
}

// ---------------------------------------------------------- the second opinion
async function review(api, text) {
  const file = /`([^`]+initial-prompt[^`]*)`/.exec([...api.past.map(row => row.message?.content).filter(c => typeof c === "string"), ...api.context].join("\n"))?.[1];
  const task = file ? fs.readFileSync(file, "utf8") : text;
  await api.gwtd("pane.name");
  const pr = /gh pr checks (\d+)/.exec(task)[1], sha = /Reviewed commit SHA: (\w+)/.exec(task)[1], number = Number(/"issue_number": (\d+)/.exec(task)[1]);
  const criteria = [...task.split("=== BEGIN DIFF")[0].matchAll(/^- (AC-\d+): (.*)$/gm)].map(([, id, words]) => ({ id, verdict: "pass", evidence: `The change does what it says: ${words}` }));
  await api.bash(`gh pr checks ${pr} --required --watch`);
  await api.gwtd("scheduler.review_verdict", { issue_number: number, reviewed_sha: sha, verdict_raw: JSON.stringify({ schema: "gwt-autonomous-review/v1", overall: "pass", criteria, findings: [] }) });
  api.say("The review is handed in: pass.");
}

// ------------------------------------------------------------------- an agent
// The agent looks at where its work stands and takes the next step, so the
// same part serves a first start, an answer, "go on" and a restart.
const notes = api => path.join(api.home, `agent-${path.basename(api.cwd)}.json`);
const read = api => { try { return JSON.parse(fs.readFileSync(notes(api), "utf8")); } catch { return {}; } };
const keep = (api, more) => fs.writeFileSync(notes(api), JSON.stringify({ ...read(api), ...more }));

// gwt refuses an update while others write the same list of work, and says what
// to do first.
async function update(api, params) {
  try { await api.gwtd("workspace.update", params); }
  catch (error) {
    // gwt starts again, for an update for example. It says not to send the note
    // once more, and the work does not hang on it.
    if (/workspace bridge is unreachable/.test(error.message)) { api.log("notes-not-taken.jsonl", { at: new Date().toISOString(), params, error: error.message }); return; }
    if (!/run workspace\.ensure before retrying/.test(error.message)) throw error;
    await api.gwtd("workspace.ensure", { purpose: "Say goodbye as well as hello" });
    await api.gwtd("workspace.update", params);
  }
}

async function agent(api, text) {
  const number = Number(/issue-(\d+)$/.exec(api.cwd)?.[1]);
  const at = read(api);
  // A new session on the same work names itself again before it goes on.
  if (at.named !== api.session()) {
    await api.gwtd("pane.name");
    await update(api, { purpose: "Say goodbye as well as hello", current_focus: "Read the task" });
    keep(api, { named: api.session() });
  }
  await api.gwtd("execution.status");
  await api.gwtd("issue.view", { number });
  if (!at.asked) {
    // Stopped right after it asked, by a limit for example, it does not ask twice.
    at.asked = (await decisions(api, number))[0]?.id;
    if (at.asked) keep(api, { asked: at.asked });
  }
  if (!at.asked) {
    const asked = await api.gwtd("decision.register", {
      issue: number, kind: "product", target: "goodbye wording", question: "Which word should it say goodbye with?", materials: "The task says goodbye; the greeting is the informal hello.",
      options: ["goodbye", "bye"], option_effects: ["It prints goodbye, as the task says", "It prints the shorter bye"], recommendation: "goodbye", reason: "The task uses that word", against: "bye is closer to hello", unknowns: "Looked and found nothing.",
    });
    keep(api, { asked: asked.id ?? asked.decision?.id ?? true });
    api.say("I asked which word to use, and wait for the answer.");
    return;
  }
  if (!at.answer) {
    const mine = (await decisions(api, number)).find(row => row.id === at.asked);
    if (!mine?.answer) { api.say("Still waiting for the answer."); return; }
    keep(api, { answer: mine.answer.text });
    await api.gwtd("decision.record", { id: mine.id, unneeded: "The task already names the word." });
  }
  if (!read(api).built) {
    const word = String(read(api).answer).match(/goodbye|bye/)[0];
    // Slow enough for the person to stop it half-way.
    fs.writeFileSync(path.join(api.cwd, "greet.sh"), `#!/bin/sh\nif [ "$1" = "--bye" ]; then echo ${word}; exit 0; fi\necho hello\n`);
    fs.writeFileSync(path.join(api.cwd, "test.sh"), `#!/bin/sh\nset -e\n[ "$(sh greet.sh)" = hello ]\n[ "$(sh greet.sh --bye)" = ${word} ]\necho ok\n`);
    await api.bash("npm test");
    for (let i = 0; i < api.rehearsal.pace; i++) { await api.bash("git diff --stat"); await api.sleep(1000); }
    await api.bash("git add -A && git commit -qm 'feat: say goodbye as well as hello'");
    await update(api, { current_focus: "Check the change", progress_summary: "greet.sh prints the goodbye with --bye, and its test covers both.", summary: "Written, being checked" });
    keep(api, { built: true });
  }
  if (!read(api).verified) {
    await api.gwtd("verify.plan", { commands: ["npm test"] });
    await api.gwtd("verify.run", { commands: ["npm test"] }, { timeout: 300_000 });
    keep(api, { verified: true });
  }
  if (!read(api).pr) {
    for (const id of ["AC-1", "AC-2"]) {
      // Stopped right after it ticked one, it does not tick it again.
      const seen = await api.gwtd("issue.view", { number });
      if (!JSON.stringify(seen).includes(`- [ ] ${id}`)) continue;
      await api.gwtd("issue.edit", { number, body_replace: { old: `- [ ] ${id}`, new: `- [x] ${id}` }, expected_body_version: versionOf(seen) });
    }
    await api.bash("git push -q -u origin HEAD");
    const made = await api.gwtd("pr.create", { base: api.rehearsal.base, title: "feat: say goodbye as well as hello", body: PULL.replaceAll("{number}", number) });
    keep(api, { pr: made.number ?? Number(/(?:pull\/|#)(\d+)/.exec(JSON.stringify(made))?.[1]) });
    api.say(`The change is in pull request #${read(api).pr}. I wait for the checks and the review.`);
  }
  // Watch it to the merge, as the delivery flow asks, then hand the work over.
  for (let look = 0; look < 90 && !read(api).merged; look++) {
    const seen = JSON.stringify(await api.gwtd("pr.view", { number: read(api).pr }));
    if (/\[MERGED\]/.test(seen)) keep(api, { merged: true });
    else await api.sleep(10_000);
  }
  if (!read(api).merged) { api.say("It is not merged yet."); return; }
  if (!read(api).done) {
    await api.gwtd("execution.complete", {});
    keep(api, { done: true });
  }
  api.say("The change is merged, and my part is done.");
}
async function decisions(api, number) {
  const listed = await api.gwtd("decision.list", { issue: number });
  return [...listed.decisions, ...(listed.not_recorded ?? [])];
}
function versionOf(seen) {
  return seen.body_version ?? /body_version["']?\s*[:=]\s*["']?([\w:.-]+)/.exec(JSON.stringify(seen))?.[1];
}
const PULL = ["## Summary", "", "- `greet.sh` says goodbye with `--bye`, because the task asks for it.", "", "## Changes", "", "- `greet.sh`: the new option", "- `test.sh`: both greetings", "", "## Testing", "", "- [x] `npm test` — ok", "", "User Verification Result: n/a (autonomous)", "Agent Visual Check: n/a (no UI surface)", "", "## PR Readiness", "", "- State: Ready for review", "- Releaseable slice: yes, the option works by itself", "- Known blockers: None", "- Remaining acceptance: None", "", "## Closing Issues", "", "- Closes #{number}", "", "## Related Issues / Links", "", "- None", "", "## Checklist", "", "- [x] Tests added/updated", "- [x] Lint/format passed", "- [x] CHANGELOG impact considered", ""].join("\n");
async function agentStopping(api, reason, round) {
  // Told to go on while it waits for the person: it can only say so again.
  if (!read(api).answer) { api.say("The answer is still open, so I wait."); return; }
  api.say("I wait for the checks, the review and the merge.");
}
