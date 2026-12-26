import { useEffect, useRef, useState } from "react";

const MARGIN = 8, WIDTH = 420, MIN_HEIGHT = 220, HIDE_DELAY = 120;

// A detail that opens above what is pointed at or focused, and stays while the
// pointer or the focus is in either of the two. A press opens it as well: a
// finger does not point, and Safari does not focus a button that is pressed.
export function useHoverDetail() {
  const anchor = useRef(null), timer = useRef(null);
  const [place, setPlace] = useState(null);
  const keep = () => { clearTimeout(timer.current); timer.current = null; };
  const show = () => {
    keep();
    const rect = anchor.current.getBoundingClientRect?.();
    if (!rect) { setPlace({}); return; }
    const view = anchor.current.ownerDocument.defaultView ?? {};
    const width = Number(view.innerWidth) || 1024, height = Number(view.innerHeight) || 768;
    const wide = Math.min(WIDTH, Math.max(0, width - MARGIN * 2));
    setPlace({
      left: `${Math.max(MARGIN, Math.min(rect.left, width - wide - MARGIN))}px`,
      bottom: `${Math.max(MARGIN, height - rect.top + MARGIN)}px`,
      maxHeight: `${Math.max(MIN_HEIGHT, Math.floor(rect.top - MARGIN * 2))}px`,
    });
  };
  const hide = () => { keep(); timer.current = setTimeout(() => setPlace(null), HIDE_DELAY); };
  useEffect(() => keep, []);
  return {
    place,
    anchorProps: { ref: anchor, onMouseEnter: show, onFocus: show, onClick: show, onMouseLeave: hide, onBlur: hide },
    detailProps: { onMouseEnter: keep, onFocus: keep, onMouseLeave: hide, onBlur: hide },
  };
}
