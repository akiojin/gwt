// Before every module: the words of the language this page is shown in. That is
// the one of the computer it was connected to last, as `[ai].language` there
// says, and before that the phone's own. English needs none.
(() => {
  let language = navigator.language;
  try {
    language = localStorage.getItem("language") ?? language;
  } catch {}
  if (/^ja\b/i.test(language ?? "")) document.write(`<script src="${new URL("words-ja.js", document.currentScript.src)}"></${"script"}>`);
})();
