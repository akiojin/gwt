import { PixelIcon } from "./Pixel.jsx";
import { say } from "../../../web/say.js";

// What a theme is told apart by, wherever one is named: its shape and its word.
export const ThemeKind = () => (
  <span className="theme-kind"><PixelIcon name="theme" />{say`Theme`}</span>
);
