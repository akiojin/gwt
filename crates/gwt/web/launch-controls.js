import { say, said } from "./say.js";

// The speeds Codex offers for the chosen model. The backend sends null when
// Codex reports Ultrafast for it. A missing value is unknown, which must not
// offer the choice.
export function ultrafastUnavailableReason(reported) {
  if (reported === null) return "";
  return said(reported) || say`Ultrafast availability is unknown because Codex has not reported it for this model.`;
}
