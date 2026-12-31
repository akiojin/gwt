import { lang, locale, say } from "../../../web/say.js";

// What index.html says before any module runs: its English words, and here the
// same in the language of the page.
const PAGE = [
  ["#close-project-button", "textContent", say`Close Project`],
  ["#app-side-main", "ariaLabel", say`Projects and tasks`],
  [".app-tools", "ariaLabel", say`This computer`],
  [".app-tools > .side-heading", "textContent", say`This computer`],
  ["#app-side-tabs", "ariaLabel", say`App`],
  ["#branch-cleanup-modal > [role=dialog]", "ariaLabel", say`Branch cleanup`],
  ["#migration-modal > [role=dialog]", "ariaLabel", say`Layout of the folder`],
  ["#update-check-detail", "ariaLabel", say`Update check details`],
];

export function sayPage(document) {
  if (lang === "en") return;
  document.documentElement.lang = locale;
  for (const [selector, name, text] of PAGE) {
    const node = document.querySelector(selector);
    if (node) name === "ariaLabel" ? node.setAttribute("aria-label", text) : node.textContent = text;
  }
}
