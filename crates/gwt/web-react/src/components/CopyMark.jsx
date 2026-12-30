// The picture on a button that copies: two sheets, and a check that draws
// itself once the text is on the clipboard.
export const CopyMark = ({ copied }) => (
  <svg className="copy-mark" viewBox="0 0 24 24" aria-hidden="true" focusable="false">
    {copied ? <path className="copy-mark__done" pathLength="1" d="M5 12.5l4.5 4.5L19 7.5" /> : <><path d="M9 9h11v11H9z" /><path d="M5 15H4V4h11v1" /></>}
  </svg>
);
