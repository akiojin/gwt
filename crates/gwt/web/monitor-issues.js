const NEXT_LIMIT = 5;
const text = value => typeof value === "string" ? value.trim() : "";

// "14:30", or with the date when it is another day; "" when it is not a time.
export function clockTime(value) {
  const at = new Date(Date.parse(value));
  if (!value || Number.isNaN(at.getTime())) return "";
  const pad = part => String(part).padStart(2, "0");
  const time = `${pad(at.getHours())}:${pad(at.getMinutes())}`;
  return at.toDateString() === new Date().toDateString() ? time
    : `${at.getFullYear()}-${pad(at.getMonth() + 1)}-${pad(at.getDate())} ${time}`;
}

const STOPPING = { key: "drain", title: "The project is stopping", detail: "Running agents finish first. Nothing new starts." };

// Why nothing new starts in this project at all. Every line comes from the
// status the server already publishes; nothing is guessed from silence.
export function startHolds(status) {
  if (!status) return [];
  // GitHub is read for more than new work, so its limit is said even when stopped.
  const budget = status.github_budget;
  const github = budget && typeof budget === "object" && !Array.isArray(budget)
    ? Object.entries(budget).filter(([, resource]) => resource?.throttled === true).map(([name, resource]) => {
      const at = clockTime(resource.backoff_until);
      return { key: `github:${name}`, title: "GitHub limit reached",
        detail: `${text(resource.reason) || "GitHub is limiting requests"} (${name}).`,
        resume: at ? `Reads continue at ${at}.` : "GitHub gave no time to continue.", limit: true };
    }) : [];
  if (status.enabled === false) {
    if (status.drain && status.active_count > 0) return [...github, STOPPING];
    return [...github, { key: "stopped", title: "The project is stopped", detail: "Start it to run the issues in the queue." }];
  }
  const holds = [...github];
  if (status.drain) holds.push(STOPPING);
  if (status.update_drain) holds.push({ key: "update", title: "Waiting for an update", detail: "Nothing new starts until the update is installed." });
  if (status.quota_hold?.provider) {
    const at = clockTime(status.quota_hold.reset_at);
    holds.push({ key: "quota", title: `${status.quota_hold.provider} is at its limit`, detail: "Its agents wait for the limit to reset.",
      resume: at ? `Starts continue at ${at}.` : "", limit: true });
  }
  if (status.state === "auth_required") holds.push({ key: "auth", title: "GitHub sign-in needed", detail: text(status.last_error) || "Sign in to GitHub to read issues." });
  if (status.state === "settings_required") holds.push({ key: "settings", title: "No agent settings saved", detail: "Save Agent settings, then start the project." });
  if (status.state === "error" || status.agent_blackout) {
    holds.push({ key: "error", title: "Issues cannot start", detail: text(status.agent_blackout) || text(status.last_error) || "The last scan failed." });
  }
  if (!holds.length && status.max_active_agents > 0 && status.active_count >= status.max_active_agents) {
    holds.push({ key: "full", title: "All places are in use", detail: `${status.active_count} of ${status.max_active_agents} agents are working. The next issue starts when one is free.` });
  }
  return holds;
}

// Why this one issue has not started, when it is more than the project's hold.
// `waitingReason` is the words of the issue's row in Issues.
export function issueStartReason(item, attention = null, waitingReason = () => "") {
  if (!item) return "";
  if (item.dependency?.cycle) return "Its dependencies wait for each other.";
  const blockers = (item.dependency?.blocked_by || []).map(blocker => blocker?.number).filter(Number.isFinite);
  if (item.state === "blocked_by_dependency" || (blockers.length && item.state === "queued")) {
    return blockers.length ? `Waits for ${blockers.map(number => `#${number}`).join(", ")}` : "Waits for another issue";
  }
  if (item.state === "blocked_by_claim") return "Another computer is working on it.";
  if (item.state === "launching") return "Starting now";
  return waitingReason({ ...item, state: item.issue?.state, monitor_state: item.state, human_attention: attention })
    || (item.state === "not_ready" ? "Its plan or tasks are missing." : "");
}

// What automatic work recorded about one issue: how often it was tried, and
// what keeps its finished work from being merged.
export function issueRecord(status, number) {
  const record = (status?.autonomous_issues || []).find(item => item?.issue_number === number);
  if (!record) return null;
  const hold = record.gate_hold, since = clockTime(hold?.since);
  return { attempts: Number.isInteger(record.attempts) ? record.attempts : 0,
    gate: text(hold?.reason) && `${text(hold.reason)}${since ? ` (since ${since})` : ""}`,
    review: (record.review_failure?.findings || []).map(text).filter(Boolean).join("; ")
      || (record.review_failure?.criteria?.length ? `${record.review_failure.criteria.length} criteria not met` : "") || text(record.review_dispatch_hold?.reason) };
}

// What the Monitor says about issues no agent works on yet.
export function monitorIssuePanels(model, waitingReason) {
  const { status = {}, inboxByIssue = {}, statusObserved, humanAttention } = model || {};
  const title = number => text(inboxByIssue[number]?.issue?.title);
  const reason = number => issueStartReason(inboxByIssue[number], humanAttention?.byIssue?.[number], waitingReason);
  const queue = (Array.isArray(status.terminal_queue) ? status.terminal_queue : []).filter(entry => Number.isFinite(entry?.number));
  return {
    holds: statusObserved ? startHolds(status) : [],
    failures: Object.values(inboxByIssue).filter(item => item.state === "launch_failed" && item.issue?.state !== "closed")
      .map(item => ({ number: item.issue.number, title: text(item.issue.title), reason: reason(item.issue.number) })),
    next: queue.slice(0, NEXT_LIMIT).map(entry => ({ number: entry.number, title: title(entry.number), reason: reason(entry.number) })),
    waiting: queue.length,
    verification: status.verification_capacity && Number.isInteger(status.verification_capacity.capacity)
      ? { running: status.verification_capacity.running, capacity: status.verification_capacity.capacity } : null,
  };
}
