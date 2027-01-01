import { PixelIcon } from "./Pixel.jsx";

// The picture on a button that copies: two sheets, and a check once the text is
// on the clipboard.
export const CopyMark = ({ copied }) => <PixelIcon name={copied ? "check" : "copy"} className={copied ? "copy-mark copy-mark__done" : "copy-mark"} />;
