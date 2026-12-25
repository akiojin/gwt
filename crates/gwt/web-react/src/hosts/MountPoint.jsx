import { useLayoutEffect, useRef } from "react";

// Where another surface puts itself. `mount` gets the element and answers what
// takes the surface away again. It stands here while `active` holds; with
// `keep`, from the first time that `active` holds.
export function MountPoint({ mount, active = true, keep = false, ...rest }) {
  const host = useRef(null);
  const opened = useRef(false);
  opened.current ||= active;
  const mounted = keep ? opened.current : active;
  useLayoutEffect(() => {
    if (!mounted || !mount) return undefined;
    const release = mount(host.current);
    return typeof release === "function" ? release : undefined;
  }, [mount, mounted]);
  return <div ref={host} {...rest} />;
}

// Where another surface draws what `value` says. `start` gets the element and
// answers `{ update(value), unmount }`.
export function DrawnBy({ start, value, ...rest }) {
  const host = useRef(null), drawn = useRef(null);
  useLayoutEffect(() => {
    drawn.current = start(host.current);
    return () => drawn.current.unmount?.();
  }, [start]);
  useLayoutEffect(() => { drawn.current.update(value); }, [start, value]);
  return <div ref={host} {...rest} />;
}
