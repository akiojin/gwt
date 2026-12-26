import type { Page } from "@playwright/test";

// What keeps somebody from using a screen, found in the page itself: a control
// without a name, a control under something else, words cut off or on top of
// each other, words too faint to read. Each line names the control.
export function findProblems(): string[] {
  const problems: string[] = [];
  const clean = (text: string | null | undefined) => (text ?? "").replace(/\s+/g, " ").trim();
  const shown = (node: Element) => {
    const { width, height } = node.getBoundingClientRect();
    return width > 2 && height > 2 && node.checkVisibility({ opacityProperty: true, visibilityProperty: true });
  };
  const where = (node: Element) => `${node.localName}${node.id ? `#${node.id}` : ""}${typeof node.className === "string" && node.className ? `.${node.className.trim().split(/\s+/)[0]}` : ""} "${clean(node.getAttribute("aria-label") ?? node.textContent).slice(0, 40)}"`;
  const add = (kind: string, node: Element, more = "") => problems.push(`${kind}: ${where(node)}${more && ` ${more}`}`);

  const words = (node: Node): string => [...node.childNodes].map(child => {
    if (child.nodeType === 3) return child.nodeValue;
    if (!(child instanceof Element) || child.getAttribute("aria-hidden") === "true") return "";
    return child.getAttribute("aria-label") ?? (child instanceof HTMLImageElement ? child.alt : words(child));
  }).join(" ");
  const name = (node: Element) => clean((node.getAttribute("aria-labelledby") ?? "").split(/\s+/).map(id => id && document.getElementById(id)?.textContent).join(" "))
    || clean(node.getAttribute("aria-label")) || clean([...((node as HTMLInputElement).labels ?? [])].map(words).join(" "))
    || (node.matches("input, select, textarea") ? "" : clean(words(node)));

  // Colours as the canvas paints them, whatever notation the style uses.
  const canvas = document.createElement("canvas").getContext("2d", { willReadFrequently: true })!;
  const paint = (colors: string[]) => {
    canvas.clearRect(0, 0, 1, 1);
    for (const color of colors) { canvas.fillStyle = color; canvas.fillRect(0, 0, 1, 1); }
    const channels = [...canvas.getImageData(0, 0, 1, 1).data].slice(0, 3).map(value => value / 255)
      .map(value => value <= 0.03928 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4);
    return 0.2126 * channels[0] + 0.7152 * channels[1] + 0.0722 * channels[2];
  };
  const contrast = (node: Element) => {
    const grounds: string[] = [];
    let faded = 1;
    for (let at: Element | null = node; at; at = at.parentElement) {
      const style = getComputedStyle(at);
      if (style.backgroundImage !== "none") return Infinity;
      faded *= Number(style.opacity);
      grounds.unshift(style.backgroundColor);
    }
    const ground = paint(["white", ...grounds]);
    canvas.globalAlpha = 1;
    paint(["white", ...grounds]);
    canvas.globalAlpha = faded;
    canvas.fillStyle = getComputedStyle(node).color;
    canvas.fillRect(0, 0, 1, 1);
    canvas.globalAlpha = 1;
    const pixel = `rgb(${[...canvas.getImageData(0, 0, 1, 1).data].slice(0, 3).join(" ")})`;
    const text = paint([pixel]);
    return (Math.max(text, ground) + 0.05) / (Math.min(text, ground) + 0.05);
  };

  const dialogs = [...document.querySelectorAll('[role="dialog"][aria-modal="true"], [role="alertdialog"]')].filter(shown);
  const root = dialogs.at(-1) ?? document.body;
  const controls = [...root.querySelectorAll("a[href], button, input, select, textarea, summary")].filter(shown);
  if (document.documentElement.scrollWidth > innerWidth) problems.push(`the page is ${document.documentElement.scrollWidth}px wide in ${innerWidth}px`);
  for (const node of controls) {
    if (!name(node)) add("no name", node);
    node.scrollIntoView({ block: "center", inline: "nearest" });
    const box = node.getBoundingClientRect();
    const owns = (at: Element | null) => Boolean(at && (node.contains(at) || at.contains(node) || [...((node as HTMLInputElement).labels ?? [])].some(label => label.contains(at))));
    for (const part of [0.15, 0.5, 0.85]) {
      const at = document.elementFromPoint(box.left + box.width * part, box.top + box.height / 2);
      if (!owns(at)) { add("covered", node, at ? `by ${where(at)}` : "or outside the window"); break; }
    }
    if (node.matches("button, summary, a")) {
      const now = node.getBoundingClientRect(), texts = document.createTreeWalker(node, NodeFilter.SHOW_TEXT);
      while (getComputedStyle(node).display !== "inline" && texts.nextNode()) {
        // Words for a screen reader alone take no room.
        if (!clean(texts.currentNode.nodeValue) || !shown(texts.currentNode.parentElement!)) continue;
        const range = document.createRange();
        range.selectNodeContents(texts.currentNode);
        const { top, bottom } = range.getBoundingClientRect();
        if (bottom > now.bottom + 3 || top < now.top - 3) { add("words leave the control", node); break; }
      }
    }
  }
  // One colour on one ground is asked once.
  const asked = new Set<string>();
  for (const node of root.querySelectorAll("*")) {
    if (node.closest(".xterm, :disabled, [aria-disabled='true']") || ![...node.childNodes].some(child => child.nodeType === 3 && clean(child.nodeValue)) || !shown(node)) continue;
    const { color, fontSize, fontWeight } = getComputedStyle(node), key = `${color} ${fontSize} ${node.parentElement?.className} ${node.className}`;
    if (asked.has(key)) continue;
    asked.add(key);
    const large = parseFloat(fontSize) >= 24 || parseFloat(fontSize) >= 18.66 && Number(fontWeight) >= 700;
    const ratio = contrast(node);
    if (ratio < (large ? 3 : 4.5)) add("faint", node, ratio.toFixed(2));
  }
  return [...new Set(problems)];
}

export const problemsOf = (page: Page) => page.evaluate(findProblems);
