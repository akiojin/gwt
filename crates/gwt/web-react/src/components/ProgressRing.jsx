import { useShownChange } from "../hosts/useShownChange.js";

// How far something is, as a ring that fills (operator-design-system FR-090).
// The words beside it say the same, so it is quiet unless it gets a role.
const R = 7, AROUND = 2 * Math.PI * R;

export function ProgressRing({ percent, className = "", ...rest }) {
  const done = Math.max(0, Math.min(100, percent || 0));
  const moves = useShownChange(done);
  return (
    <span className={`progress-ring ${className}`.trim()} data-done={done === 100 || undefined} data-at-once={!moves || undefined} {...(rest.role ? rest : { "aria-hidden": true, ...rest })}>
      <svg viewBox="0 0 18 18" aria-hidden="true" focusable="false">
        <circle className="progress-ring__track" cx="9" cy="9" r={R} />
        <circle className="progress-ring__fill" cx="9" cy="9" r={R} data-empty={done === 0 || undefined}
          style={{ strokeDasharray: AROUND, strokeDashoffset: AROUND * (1 - done / 100) }} />
      </svg>
    </span>
  );
}
