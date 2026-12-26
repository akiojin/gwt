// What the Needs you screen shows (pm-conversation-home FR-032 to FR-034): the
// waiting questions in the queue's own order, what the PM already changed and
// can put back, then what was answered and what the PM took back. The queue
// decides what waits; this only puts it into words.
const GONE = {
  pr_merged: subject => `${subject} was merged`,
  pr_closed: subject => `${subject} was closed`,
  issue_closed: subject => `${subject} was closed`,
  replaced: () => "A newer question took its place",
  expired: subject => `Its time passed (${subject})`,
  report_closed: () => "The report it came from was closed",
};

// gwt's own cards carry the effect in the option itself: "Keep — ratify what
// the PM did". The full option is still what is sent.
export function optionOf(text, index, item) {
  const effect = item.effects[index];
  const at = effect ? -1 : text.indexOf(" — ");
  return { value: text, label: at > 0 ? text.slice(0, at) : text, effect: effect || (at > 0 ? text.slice(at + 3) : ""),
    recommended: text === item.recommendation };
}

const facts = rows => rows.filter(([, value]) => value).map(([label, value]) => ({ label, value }));
const recommendation = item => item.recommendation
  && [item.recommendation, item.reason].filter(Boolean).join(". ");
// What the asker holds against its own recommendation and does not know yet
// (decision-queue FR-031). It stands on the card, not behind Details.
const balanceOf = item => [
  ["Speaks against it", item.against],
  ["Still unknown", item.unknowns],
];

export function cardOf({ id, issue, item, project, projectKey, status, error }) {
  const changed = item.target.startsWith("pm-operation:");
  const happened = item.result && item.result !== item.question ? item.result : null;
  const lead = item.detailText || (changed ? happened : (item.recommendation && item.reason) || happened) || "";
  return {
    id, issue, project, projectKey, question: item.question, createdAt: item.createdAt, deferred: item.deferred, status, error, lead,
    kind: changed ? "Changed first" : item.confirms ? "Approval" : "Decision",
    changed,
    balance: facts(balanceOf(item)),
    options: (item.options || []).map((option, index) => optionOf(option, index, item)),
    facts: facts([
      ["What happened", happened === lead ? null : happened],
      ["Recommended", recommendation(item)],
      ["Impact", item.impact],
      ["Waiting", item.owner],
    ]),
  };
}

function answeredRow(entry) {
  // An option was sent with its number in front; the number means nothing here.
  const text = entry.answer.text.replace(/^\d+\. /, "");
  return { id: entry.id, issue: entry.issue ?? null, question: entry.question, at: entry.answer.answered_at,
    answer: `${entry.answer.by === "pm" ? "The PM answered" : "Answer"}: ${text}` };
}

function takenBackRow(item) {
  const { gone, subject, reason, withdrawn_at: at } = item.withdrawal;
  return { id: item.id, issue: item.issue ?? null, question: item.question, reason, at, facts: facts([
    ["No longer true", GONE[gone]?.(subject) ?? subject],
    ["What was asked", item.materials === item.question ? null : item.materials],
    ["Options", item.options?.join(" / ")],
    ...balanceOf(item),
  ]) };
}

// `topics` are the waiting decisions, `projects` the ones they come from.
export function needsYouView(topics, projects) {
  const cards = topics.map(cardOf);
  return {
    waiting: cards.filter(card => !card.changed),
    changed: cards.filter(card => card.changed),
    answered: projects.flatMap(project => project.answered.map(entry => ({ ...answeredRow(entry), projectKey: project.key }))),
    takenBack: projects.flatMap(project => project.withdrawn.map(entry => ({ ...takenBackRow(entry), projectKey: project.key }))),
  };
}
