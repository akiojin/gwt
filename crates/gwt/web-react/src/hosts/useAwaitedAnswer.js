import { useEffect, useState } from "react";

// How long a press waits for an answer that never comes.
const GIVE_UP_MS = 10_000;

// A press that gwt has not answered yet (issue-monitor-autonomous-mode AC-079
// and AC-081). `snapshot` is the state as gwt sent it: whatever it sends next
// is the answer, so what is shown stays the confirmed state until then. Give
// `press` what sending came to; nothing is waited for that was not sent.
export function useAwaitedAnswer(snapshot) {
  const [asked, setAsked] = useState(null);
  const waiting = asked !== null && asked.snapshot === snapshot;
  useEffect(() => {
    if (!waiting) return undefined;
    const timer = setTimeout(() => setAsked(null), GIVE_UP_MS);
    return () => clearTimeout(timer);
  }, [waiting, asked]);
  return [waiting, sent => { if (sent !== "unavailable") setAsked({ snapshot }); }];
}
