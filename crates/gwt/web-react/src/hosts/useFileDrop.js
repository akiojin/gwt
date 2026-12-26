import { useState } from "react";

const hasFiles = event => Array.from(event.dataTransfer?.types ?? []).includes("Files");

// Files dropped anywhere on a conversation go to the message being written.
// `take` receives them. The mark tells the terminal's own drop, which watches
// the whole page, to leave them to this conversation; without `take` it is off.
export function useFileDrop(take) {
  const [over, setOver] = useState(false);
  if (!take) return {};
  return {
    "data-takes-files": "",
    "data-files-over": over ? "" : undefined,
    onDragOver(event) {
      if (!hasFiles(event)) return;
      event.preventDefault();
      event.dataTransfer.dropEffect = "copy";
      setOver(true);
    },
    onDragLeave(event) {
      if (!event.relatedTarget || !event.currentTarget.contains(event.relatedTarget)) setOver(false);
    },
    onDrop(event) {
      setOver(false);
      const files = Array.from(event.dataTransfer?.files ?? []);
      if (!files.length) return;
      event.preventDefault();
      take(files);
    },
  };
}
