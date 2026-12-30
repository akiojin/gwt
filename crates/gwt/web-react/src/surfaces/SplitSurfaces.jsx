import { useRef, useLayoutEffect } from "react";
import { TerminalKeys } from "../components/TerminalKeys.jsx";
import { say } from "../../../web/say.js";

// The one pane that shows a screen, and the place where the windows that are
// not on it wait, still connected. The windows themselves are live views that
// the page moves between the two, so nothing is drawn inside either place.
export function SplitSurfaces({ surface, message, catalogVersion, onPlaces, onTouched, onKey }) {
  const parking = useRef(null), body = useRef(null);
  useLayoutEffect(() => { onPlaces({ parking: parking.current, body: body.current }); }, [onPlaces]);
  return (
    <>
      <section ref={parking} className="surface-cache" hidden inert aria-hidden="true" />
      <section className="split-pane" aria-label={say`Main pane`} data-surface={surface || undefined} data-catalog-version={catalogVersion}
        onPointerDown={onTouched} onFocus={onTouched}>
        <div ref={body} className="split-pane__body" />
        {/* Shown under a window's terminal while it is typed into by touch. */}
        <div className="split-pane__keys" role="group" aria-label={say`Keys`}><TerminalKeys onKey={onKey} /></div>
        <p className="split-pane__empty" hidden={!message}>{message}</p>
      </section>
    </>
  );
}
