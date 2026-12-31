import { useLayoutEffect, useRef } from "react";

// The saved snapshot resets these fields only on a complete PM status.
// A patrol tick, roster change or invalid response must preserve a draft.
export function usePmSettingsFields(state, onInterval, onAutoStart) {
  const interval = useRef(null);
  const autoStart = useRef(null);
  useLayoutEffect(() => {
    if (!state.available) return;
    interval.current.value = state.loopIntervalSecs;
    autoStart.current.checked = state.autoStart;
  }, [state]);

  // Native change commits the number on blur, unlike React's per-key onChange.
  useLayoutEffect(() => {
    const field = interval.current;
    const toggle = autoStart.current;
    const commit = () => onInterval(field.value);
    const change = () => onAutoStart(toggle.checked);
    field.addEventListener("change", commit);
    toggle.addEventListener("change", change);
    return () => {
      field.removeEventListener("change", commit);
      toggle.removeEventListener("change", change);
    };
  }, [onInterval, onAutoStart]);
  return { interval, autoStart };
}

export function useDrainControl(element) {
  const host = useRef(null);
  useLayoutEffect(() => {
    if (!element) return;
    host.current.appendChild(element);
    return () => element.remove();
  }, [element]);
  return host;
}
