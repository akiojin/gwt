import { useEffect, useRef, useState } from "react";

const SHOWN_MS = 2000;

// What copying came to, said for two seconds: "copied", "failed" or null. Where
// nothing else says that it failed, `failureStays` until the next press.
export function useCopied(copy, { failureStays = false } = {}) {
  const [said, setSaid] = useState(null);
  const timer = useRef(null), gone = useRef(false);
  useEffect(() => { gone.current = false; return () => { gone.current = true; clearTimeout(timer.current); }; }, []);
  return [said, async () => {
    const copied = await Promise.resolve(copy()).catch(() => false);
    if (gone.current) return;
    clearTimeout(timer.current);
    setSaid(copied ? "copied" : "failed");
    if (copied || !failureStays) timer.current = setTimeout(() => setSaid(null), SHOWN_MS);
  }];
}
