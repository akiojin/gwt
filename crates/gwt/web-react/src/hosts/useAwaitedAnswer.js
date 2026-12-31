import { useEffect, useState } from "react";

// How long a press waits for an answer that never comes.
const GIVE_UP_MS = 10_000;

// A press that gwt has not answered yet (issue-monitor-autonomous-mode FR-064
// and FR-066). `snapshot` is the message of gwt that `state` was read from: the
// next one is the answer. Until then the state at the press is what is drawn.
// Returns what to draw, whether a press waits, and what to call with what
// sending came to; nothing is waited for that was not sent. `halfway` tells of
// a newer state that it is not the answer yet.
export function useAwaitedAnswer(state, snapshot = state) {
  const [asked, setAsked] = useState(null);
  const waiting = asked !== null && (asked.snapshot === snapshot || Boolean(asked.halfway?.(state)));
  useEffect(() => {
    if (!asked) return undefined;
    if (!waiting) { setAsked(null); return undefined; }
    const timer = setTimeout(() => setAsked(null), GIVE_UP_MS);
    return () => clearTimeout(timer);
  }, [waiting, asked]);
  const press = (sent, halfway) => { if (sent !== "unavailable") setAsked({ state, snapshot, halfway }); };
  return [waiting ? asked.state : state, waiting, press];
}
