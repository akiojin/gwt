import { useLayoutEffect, useState } from "react";

// The time of day, once a second on the second. A hidden page keeps no timer.
export function useClock(view) {
  const [time, setTime] = useState(null);
  useLayoutEffect(() => {
    const { document } = view;
    let timer = null;
    const tick = () => {
      if (timer !== null) view.clearTimeout(timer);
      timer = null;
      if (document.hidden) return;
      const now = new view.Date();
      setTime([now.getHours(), now.getMinutes(), now.getSeconds()]);
      // Aligned again on every tick, also after one that a busy page delayed.
      timer = view.setTimeout(tick, 1000 - now.getMilliseconds());
    };
    document.addEventListener("visibilitychange", tick);
    tick();
    return () => {
      document.removeEventListener("visibilitychange", tick);
      if (timer !== null) view.clearTimeout(timer);
    };
  }, [view]);
  return time;
}
