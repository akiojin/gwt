// When a limit is likely reached, in the words of the screen
// (provider-usage-and-rate-limits FR-055). It is an estimate, so it never
// names a moment more exactly than it can be known.
import { dateAndClock } from "../../../web/time-format.js";
import { lang, say } from "../../../web/say.js";

const MINUTE = 60_000, HOUR = 60 * MINUTE, DAY = 24 * HOUR;

// Within a week, the year goes without saying: "Dec 31, 14:20".
const withoutYear = at => dateAndClock(at, new Date(at));

// "Dec 31 evening"
function partOfDay(at) {
  const date = new Date(at), hour = date.getHours();
  const day = new Intl.DateTimeFormat(lang === "en" ? "en-US" : lang, { month: "short", day: "numeric" }).format(date);
  return hour < 5 ? say`early ${day}` : hour < 12 ? say`${day} morning` : hour < 17 ? say`${day} afternoon` : say`${day} evening`;
}

function aroundWhen(at, left) {
  if (left > DAY) return partOfDay(at);
  const step = left > 5 * HOUR ? HOUR : 10 * MINUTE;
  return withoutYear(new Date(Math.floor(at / step) * step));
}

export function forecastText(forecast, now = Date.now()) {
  switch (forecast?.kind) {
    case "lasts": return say`Lasts until the reset at this pace`;
    case "close": return say`Close to the limit by the reset at this pace`;
    case "early": return say`Too early to tell how long it lasts`;
    case "idle": return say`Not used lately, so no estimate`;
    case "limit": {
      const at = Date.parse(forecast.at), left = at - now;
      if (!(left > 0)) return "";
      return left < 10 * MINUTE ? say`Limit within minutes at this pace` : say`Limit around ${aroundWhen(at, left)} at this pace`;
    }
    default: return "";
  }
}
