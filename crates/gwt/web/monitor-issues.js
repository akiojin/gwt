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
