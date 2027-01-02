import { PixelIcon } from "./Pixel.jsx";
import { say } from "../../../web/say.js";

// The × at the top right of a sheet (mock v4 "sheet-h"). It does what Escape
// and a press beside the sheet do, for a hand that has no Escape key.
export function SheetClose({ onClose, disabled = false, label = say`Close` }) {
  return (
    <button type="button" className="sheet-close" data-sheet-close aria-label={label} title={label} disabled={disabled} onClick={onClose}>
      <PixelIcon name="close" />
    </button>
  );
}
