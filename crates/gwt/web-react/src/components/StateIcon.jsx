// Line icons of the notification surfaces. The shape carries the meaning; the
// color comes from the element around it.
const line = { fill: "none", stroke: "currentColor", strokeWidth: 1.6, strokeLinecap: "round", strokeLinejoin: "round" };

const SHAPES = {
  error: <><circle cx="8" cy="8" r="6.5" fill="currentColor" /><path className="state-icon__cut" d="M5.9 5.9l4.2 4.2m0-4.2l-4.2 4.2" /></>,
  warning: <path {...line} d="M8 2.4l6 10.8H2L8 2.4zm0 4v3.2m0 1.7v.1" />,
  decision: <><circle {...line} cx="8" cy="8" r="6" /><path {...line} d="M5.4 8h5.2" /></>,
  done: <><circle cx="8" cy="8" r="6.5" fill="currentColor" /><path className="state-icon__cut" d="M5.2 8.2l2 2 3.7-4" /></>,
  activity: <path {...line} d="M1.5 8h2.8l1.9-4.6 3.4 9.2L11.6 8h2.9" />,
  bell: <path {...line} d="M4 7a4 4 0 018 0c0 3.4 1.4 4.4 1.4 4.4H2.6S4 10.4 4 7zm2.8 6.6a1.4 1.4 0 002.4 0" />,
  close: <path {...line} d="M4 4l8 8m0-8l-8 8" />,
  down: <path {...line} d="M4 6l4 4 4-4" />,
  up: <path {...line} d="M4 10l4-4 4 4" />,
};

export function StateIcon({ name }) {
  return <svg className="state-icon" viewBox="0 0 16 16" width="16" height="16" aria-hidden="true" focusable="false">{SHAPES[name]}</svg>;
}
