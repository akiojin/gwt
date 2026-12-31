// Before every module: the words of the language this page is shown in. That is
// the one of the computer it was connected to last, as `[ai].language` there
// says, and before that the phone's own. English needs none.
(() => {
  let language = navigator.language;
  try {
    language = localStorage.getItem("language") ?? language;
  } catch {}
  const parts = (language ?? "").toLowerCase().split("-");
  // Only the simplified script, as gwt itself reads the name of a language.
  const simplified = parts[0] === "zh" && (parts.includes("hans") || !["hant", "tw", "hk", "mo"].some(name => parts.includes(name)));
  const table = parts[0] === "ja" ? "ja" : simplified ? "zh" : "";
  if (table) document.write(`<script src="${new URL(`words-${table}.js`, document.currentScript.src)}"></${"script"}>`);
})();
