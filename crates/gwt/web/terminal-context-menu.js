import { createIslandContainer, mountIsland, removeIslandContainer } from "./react/islands.js";

const DEFAULT_IMAGE_MIME_TYPES = new Set(["image/png", "image/jpeg", "image/webp"]);

export function createTerminalContextMenuController({
  document,
  window,
  terminalRoot,
  hasSelection = () => false,
  copySelection = async () => false,
  readClipboardText = async () => "",
  readClipboardItems = async () => [],
  pasteText = () => {},
  pasteImage = () => {},
  beforePaste,
  focusTerminal = () => {},
  supportedImageTypes = DEFAULT_IMAGE_MIME_TYPES,
} = {}) {
  if (!document || !window || !terminalRoot) {
    throw new Error("terminal context menu requires document, window, and terminalRoot");
  }

  // The open menu. A closed one leaves nothing in the page.
  let menu = null;

  function show(event) {
    event.preventDefault();
    event.stopPropagation();
    hide();
    const container = createIslandContainer(document.body);
    const island = mountIsland("terminal-context-menu", container, {
      x: event.clientX || 0,
      y: event.clientY || 0,
      canCopy: hasSelection(),
      onCopy: copyFromTerminal,
      onPaste: () => { void pasteFromClipboard(); },
    });
    menu = { container, island };
  }

  function hide() {
    if (!menu) return;
    const { container, island } = menu;
    menu = null;
    island.unmount();
    removeIslandContainer(container);
  }

  async function pasteFromClipboard() {
    hide();
    try {
      const hasPasteContext = typeof beforePaste === "function";
      const pasteContext = hasPasteContext ? beforePaste() : undefined;
      const image = await readClipboardImage({
        readClipboardItems,
        supportedImageTypes,
      });
      if (image) {
        if (hasPasteContext) await pasteImage(image, pasteContext);
        else await pasteImage(image);
        return true;
      }

      const text = await readClipboardText();
      if (!text) {
        return false;
      }
      await pasteText(text);
      return true;
    } catch (_error) {
      return false;
    } finally {
      focusTerminal();
    }
  }

  async function copyFromTerminal() {
    hide();
    try {
      if (hasSelection()) await copySelection();
    } finally {
      focusTerminal();
    }
  }

  const handlePointerDown = (event) => {
    if (menu?.container.contains(event.target)) {
      return;
    }
    hide();
  };

  const handleKeyDown = (event) => {
    if (event.key === "Escape") {
      hide();
    }
  };

  const handleDismiss = () => {
    hide();
  };

  terminalRoot.addEventListener("contextmenu", show);
  document.addEventListener("pointerdown", handlePointerDown, true);
  document.addEventListener("keydown", handleKeyDown, true);
  document.addEventListener("wheel", handleDismiss, true);
  window.addEventListener("blur", handleDismiss);

  return {
    hide,
    pasteFromClipboard,
    dispose() {
      terminalRoot.removeEventListener("contextmenu", show);
      document.removeEventListener("pointerdown", handlePointerDown, true);
      document.removeEventListener("keydown", handleKeyDown, true);
      document.removeEventListener("wheel", handleDismiss, true);
      window.removeEventListener("blur", handleDismiss);
      hide();
    },
  };
}

async function readClipboardImage({
  readClipboardItems,
  supportedImageTypes,
}) {
  let items = [];
  try {
    items = await readClipboardItems();
  } catch (_error) {
    return null;
  }
  for (const item of Array.from(items || [])) {
    for (const mimeType of item?.types || []) {
      if (!supportedImageTypes.has(mimeType)) {
        continue;
      }
      const blob = await item.getType?.(mimeType);
      if (!blob) {
        continue;
      }
      return {
        blob,
        mimeType,
        filename: null,
      };
    }
  }
  return null;
}
