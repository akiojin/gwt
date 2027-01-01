import { PixelIcon } from "./Pixel.jsx";

// The icons of the notification surfaces. The shape carries the meaning; the
// color comes from the element around it.
const NAMES = { done: "check", activity: "info", bell: "notifications" };

export const StateIcon = ({ name }) => <PixelIcon name={NAMES[name] ?? name} className="state-icon" />;
