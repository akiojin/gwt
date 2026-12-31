import { say } from "../../../web/say.js";

// What a theme is told apart by, wherever one is named: its shape and its word.
export const ThemeKind = () => (
  <span className="theme-kind"><svg viewBox="0 0 16 16" aria-hidden="true" focusable="false"><path d="M8 2 2 5l6 3 6-3-6-3ZM2 8l6 3 6-3M2 11l6 3 6-3" /></svg>{say`Theme`}</span>
);
