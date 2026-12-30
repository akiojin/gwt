// What this page runs on. The same page serves a phone and a browser on
// another computer, and only the words and the keyboard differ.

import { say } from "./say.js";

/// A mouse and a keyboard are at hand: the page is open in a browser on a
/// computer, which is another one than the computers it connects to.
export const atDesk = Boolean(globalThis.matchMedia?.("(hover: hover) and (pointer: fine)").matches);
/// What the page calls what it runs on, and the computer it is about.
export const HERE = atDesk ? "browser" : "phone";
export const THERE = atDesk ? "the other computer" : "your computer";
export const There = THERE[0].toUpperCase() + THERE.slice(1);

export const isApple = () =>
  /iPhone|iPad|iPod/.test(navigator.userAgent) ||
  (navigator.platform === "MacIntel" && navigator.maxTouchPoints > 1);
export const isInstalled = () =>
  navigator.standalone === true || matchMedia("(display-mode: standalone)").matches;

/// The first name whose sign is in the browser's own words about itself. Each
/// browser also carries the signs of the ones after it.
const firstOf = (names, agent) => names.find(([sign]) => sign.test(agent))?.[1];
const BROWSERS = [[/Edg\//, say`Edge`], [/OPR\//, say`Opera`], [/Firefox\//, say`Firefox`], [/Chrome\//, "Chrome"], [/Safari\//, "Safari"]];
const SYSTEMS = [[/Mac OS X|Macintosh/, say`Mac`], [/Windows/, "Windows"], [/CrOS/, "ChromeOS"], [/Linux|X11/, "Linux"]];
export const browserName = agent => firstOf(BROWSERS, agent) ?? say`Browser`;
/// Safari erases what a page keeps after a week without use, unless the page is
/// an app of its own.
export const forgetsSoon = () => atDesk && browserName(navigator.userAgent) === "Safari" && !isInstalled();

/// How the computer lists what this page runs on.
export async function deviceName() {
  const agent = navigator.userAgent;
  if (/iPad/.test(agent)) return "iPad";
  if (isApple()) return navigator.maxTouchPoints > 1 && !/iPhone/.test(agent) ? "iPad" : "iPhone";
  if (atDesk) return [browserName(agent), firstOf(SYSTEMS, agent)].filter(Boolean).join(" on ");
  const { model } =
    (await navigator.userAgentData?.getHighEntropyValues?.(["model"]).catch(() => null)) ?? {};
  return model?.trim() || (/Android/.test(agent) ? say`Android phone` : say`Phone`);
}
