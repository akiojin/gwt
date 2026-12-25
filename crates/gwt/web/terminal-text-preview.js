import { createIslandContainer, mountIsland, removeIslandContainer } from "./react/islands.js";

// Issue #4777 T-4: mirror the parsed screen without moving its live terminal.
export function createTerminalTextPreview({ terminal, container, tailLines = null }) {
  function screenText() {
    const buffer = terminal.buffer.active;
    const lines = [];
    for (let row = 0; row < terminal.rows; row += 1) {
      lines.push(buffer.getLine(buffer.baseY + row)?.translateToString(true) ?? "");
    }
    if (tailLines === null) return lines.join("\n");
    while (lines.length && !lines.at(-1).trim()) lines.pop();
    return lines.slice(-tailLines).join("\n");
  }

  let text = screenText();
  const host = createIslandContainer(container);
  const island = mountIsland("terminal-text-preview", host, { text });
  function follow() {
    const next = screenText();
    if (next === text) return;
    text = next;
    island.update({ text });
  }
  const subscriptions = [terminal.onWriteParsed(follow), terminal.onResize(follow)];
  return () => {
    for (const subscription of subscriptions) subscription.dispose();
    island.unmount();
    removeIslandContainer(host);
  };
}
