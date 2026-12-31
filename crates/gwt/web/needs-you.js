import { cardWords, changeLines } from "./pm-chat.js";
import { say, said } from "./say.js";

// What the Needs you screen shows (pm-conversation-home FR-032 to FR-034): the
// waiting questions in the queue's own order, what the PM already changed and
// can put back, then what was answered and what the PM took back. The queue
// decides what waits; this only puts it into words.
const GONE = {
  pr_merged: subject => say`${subject} was merged`,
  pr_closed: subject => say`${subject} was closed`,
  issue_closed: subject => say`${subject} was closed`,
  replaced: () => say`A newer question took its place`,
  expired: subject => say`Its time passed (${subject})`,
  report_closed: () => say`The report it came from was closed`,
};

// gwt's own cards carry the effect in the option itself: "Keep — ratify what
// the PM did". The full option is still what is sent.
export function optionOf(text, index, item) {
  const words = cardWords(item), shown = words(text), effect = words(item.effects[index]);
  const at = effect ? -1 : shown.search(shown === text ? / — / : / ?— ?/);
  return { value: text, label: at > 0 ? shown.slice(0, at) : shown, effect: effect || (at > 0 ? shown.slice(at).replace(/^ ?— ?/, "") : ""),
    recommended: text === item.recommendation };
}

const facts = rows => rows.filter(([, value]) => value).map(([label, value]) => ({ label, value }));
const recommendation = item => item.recommendation
  && [cardWords(item)(item.recommendation), item.reason].filter(Boolean).join(". ");
// What the asker holds against its own recommendation and does not know yet
// (decision-queue FR-031). It stands on the card, not behind Details.
const balanceOf = item => [
  // Without a recommendation it is what the answer brings with it, so nobody
  // may say yes without having seen it.
  [say`Good to know`, item.recommendation || item.changed ? null : item.reason],
  [say`Speaks against it`, item.against],
  [say`Still unknown`, item.unknowns],
];

// What was said before the user took it back, so it is not asked out of nowhere.
function earlierFact({ earlier = [], ...item }) {
  const end = earlier.at(-1);
  if (!end) return null;
  const words = cardWords(item);
  return end.answer ? [say`Answer you took back`, words(answerOf(end.answer))] : [say`The PM had taken it back`, end.withdrawal?.reason];
}

// An option was sent with its number in front; the number means nothing here.
const answerOf = answer => answer.text.replace(/^\d+\. /, "");

// What a PM operation changed, as rows of words (decision-queue FR-033). The
// card's text keeps the exact record: runs that are not among the changes are
// read from there.
function changesOf(item) {
  if (!item.changed) return null;
  const { place, effect, older = 0, changes = [] } = item.changed;
  const told = line => changes.some(({ attempt_id: id }) => id && line.includes(id));
  return {
    place: said(place), times: changes.length + older, lead: said(effect) || "",
    list: changes.map(({ at, attempt_id: id, reason, rows }, index) => ({ id: id || String(index), at: item.confirms ? null : at, reason,
      rows: rows.map(({ label, before = null, after }) => ({ label: said(label), before: before === after ? null : said(before), after: before === after ? say`${said(after)} (no change)` : said(after) })) })),
    record: item.confirms ? [say`Exact request`, item.result]
      : [older === 1 ? say`1 older change` : say`${older} older changes`, older && ((item.result || "").split("\n").filter(line => !told(line)).join("\n") || say`The PM has them on record.`)],
  };
}

const RULE_ASKS = { add: say`Add this rule?`, change: say`Change this rule?`, end: say`Remove this rule?` };
const HOLDS_FOR = { project: say`The PM and the agents of this project`, every_project: say`The PMs and agents of every project` };

// What gwt holds back, one after the other. Some of them have a comma of their
// own ("start, stop or rebuild a container").
function actsOf(text) {
  const pieces = text.split(", "), acts = [];
  while (pieces.length) {
    const known = pieces.findLastIndex((_, at) => { const act = pieces.slice(0, at + 1).join(", "); return said(act) !== act; });
    acts.push(said(pieces.splice(0, Math.max(known, 0) + 1).join(", ")));
  }
  return acts;
}

// A rule about what AI may do, with the one it takes the place of. gwt's own
// words for what it holds back come with the card's rows.
function ruleOf({ rule: asked, changed }) {
  if (!asked) return null;
  const old = asked.replaces?.rule ?? null, now = asked.rule ?? null;
  // The names the backend gives these rows (pm_change.rs), not words to show.
  const row = name => (changed?.changes[0]?.rows ?? []).find(({ label }) => label === name)?.after;
  const held = row("gwt stops AI before it can"), freed = row("gwt no longer stops AI before it can");
  return {
    asks: RULE_ASKS[now ? (old ? "change" : "add") : "end"],
    old: now && old ? { kind: old.kind, text: old.text } : null,
    now: { kind: (now ?? old).kind, text: (now ?? old).text }, ends: !now,
    stops: now && held ? actsOf(held) : [], freed: freed ? actsOf(freed) : [], beside: said(row("Where both fit")), holdsFor: HOLDS_FOR[asked.scope], said: asked.original,
  };
}

export function cardOf({ id, issue, item, project, projectKey, status, error }) {
  const changed = item.target.startsWith("pm-operation:");
  const rule = ruleOf(item);
  const changes = rule ? null : changesOf(item);
  const happened = !changes && item.result && item.result !== item.question ? item.result : null;
  const lead = rule ? "" : changes ? changes.lead : item.detailText || (changed ? happened : (item.recommendation && item.reason) || happened) || "";
  return {
    id, issue, project, projectKey, rule, question: rule ? rule.asks : item.question, createdAt: item.createdAt, deferred: item.deferred, askedDaysAgo: item.askedDaysAgo, status, error, lead,
    kind: changed ? say`Changed first` : item.confirms ? say`Approval` : rule ? say`Rule` : say`Decision##kind`,
    changed, changes, approval: !changed && Boolean(item.confirms),
    balance: facts(balanceOf(item)),
    options: (item.options || []).map((option, index) => optionOf(option, index, item)),
    facts: facts([
      ...[earlierFact(item)].filter(Boolean),
      [say`What happened`, rule || happened === lead ? null : happened],
      ...(changes ? [changes.record] : []),
      [say`Recommended`, recommendation(item)],
      [say`Impact`, item.impact],
      [say`Waiting`, item.owner],
    ]),
  };
}

// Where the answer stands for whoever works later. Nothing on answers from
// before gwt asked for it.
function recordOf({ record, waits_for_record: waits }) {
  if (waits) return { waits, text: say`Not written down yet` };
  return record ? { waits: false, text: record.place ? say`Written in ${record.place}` : say`Nothing to write: ${record.unneeded}` } : null;
}

function answeredRow(entry) {
  return { id: entry.id, issue: entry.issue ?? null, question: entry.question, at: entry.answer.answered_at,
    answer: entry.answer.by === "pm" ? say`The PM answered: ${answerOf(entry.answer)}` : say`Answer: ${answerOf(entry.answer)}`,
    record: recordOf(entry), canReopen: Boolean(entry.can_take_back) };
}

function takenBackRow(item) {
  const { gone, subject, reason, withdrawn_at: at } = item.withdrawal;
  const words = cardWords(item);
  return { id: item.id, issue: item.issue ?? null, question: words(item.question), reason: words(reason), at,
    // A newer question took its place, or it asked for one exact step.
    canReopen: gone !== "replaced" && item.confirms == null, facts: facts([
    [say`No longer true`, GONE[gone]?.(subject) ?? subject],
    [say`What was asked##question`, item.changed ? changeLines(item.changed).join("\n") : item.materials === item.question ? null : item.materials],
    [say`Options`, item.options?.map(words).join(" / ")],
    ...balanceOf(item),
  ]) };
}

const checksOf = (project, named) => (project.checks || []).map(({ issue_number: issue, title, count }) => ({
  id: `${project.key}:${issue}`, issue, projectKey: project.key, question: title,
  note: [count === 1 ? say`Merged. One thing is left for you to check` : say`Merged. ${count} things are left for you to check`, named ? project.title : ""].filter(Boolean).join(" · "),
}));

// Agents that wait in their terminal for the person (decision-queue FR-019).
const askingOf = (project, named) => project.asking.map(({ window_id: windowId, issue_number: issue, title, detail }) => ({
  id: windowId, windowId, issue: issue ?? null, projectKey: project.key, question: title,
  note: [said(detail) || say`Asks in its terminal`, named ? project.title : ""].filter(Boolean).join(" · "),
}));

// `topics` are the waiting decisions, `projects` the ones they come from, and
// `progress` says what became of putting an ended question back.
export function needsYouView(topics, projects, progress = {}, words = "") {
  const cards = topics.map(cardOf);
  const row = project => entry => {
    const topic = `${project.key}:${entry.id}`;
    return { ...entry, projectKey: project.key, status: progress.status?.[topic] || "", error: progress.errors?.[topic] || "" };
  };
  const total = key => projects.reduce((sum, project) => sum + (project[key] ?? 0), 0);
  return {
    // `count` is what the words find, of which `answered` has the newest.
    find: { words, count: total("answeredCount"), unrecorded: total("unrecorded") },
    waiting: cards.filter(card => !card.changed),
    changed: cards.filter(card => card.changed),
    asking: projects.flatMap(project => askingOf(project, projects.length > 1)),
    // Merged tasks with a check that only the person makes
    // (issue-completion-settlement FR-034).
    checks: projects.flatMap(project => checksOf(project, projects.length > 1)),
    answered: projects.flatMap(project => project.answered.map(answeredRow).map(row(project))),
    takenBack: projects.flatMap(project => project.withdrawn.map(takenBackRow).map(row(project))),
  };
}
