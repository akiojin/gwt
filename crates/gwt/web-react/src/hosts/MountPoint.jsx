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

// Where another surface draws, again for every new `value`.
export function DrawnBy({ draw, value, ...rest }) {
  const host = useRef(null);
  useLayoutEffect(() => { draw(host.current, value); }, [draw, value]);
  return <div ref={host} {...rest} />;
}
