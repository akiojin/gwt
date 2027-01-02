#!/usr/bin/env node
// Writes crates/gwt/web/styles/site-motions.css: how the people of the building site
// move (task-site). Everything changes on one beat, so that the page is
// drawn at most once for all of them, however many there are.
//
//   node scripts/site-motions.mjs         writes the style sheet
//   node scripts/site-motions.mjs check   says when it does not match
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const STYLE = fileURLToPath(new URL("../crates/gwt/web/styles/site-motions.css", import.meta.url));
const BEAT = 130;
// Columns of people.png.
const WALK = [4, 5, 6, 7, 8, 9], WORK = [10, 11, 12, 13, 14, 15], WAIT = [16, 17, 18, 19], REST = [20, 21, 22, 23], TROUBLE = [24, 25, 26, 27], JOY = [28, 29, 30, 31];
const held = (frames, beats) => frames.flatMap(frame => Array(beats).fill(frame));
const still = (frames, more = {}) => frames.map(frame => ({ frame, x: 0, ...more }));
// On foot from one place to another, in dots, one step on each beat.
const walk = (from, to, step, more = {}) => Array.from({ length: Math.round(Math.abs(to - from) / step) }, (_, i) => ({ frame: WALK[i % 6], x: from + Math.sign(to - from) * step * i, back: to < from, ...more }));
const FAR = -200, hidden = beats => Array(beats).fill({ frame: WALK[0], x: FAR, hidden: true });
// The carrier sets a crate down and takes up another.
const down = [13, 12, 12, 14, 14, 11, 11, 10, 10, 10, 10], up = [11, 11, 12, 12, 13, 13];

const MOTIONS = {
  works: still(WORK), "works-slowly": still(held(WORK, 2)), walks: still(WALK),
  waits: still(held(WAIT, 4)), rests: still(held(REST, 5)), troubled: still(held(TROUBLE, 3)), joy: still([28, 29, 30, 30, 31]),
  arrives: walk(-60, 0, 4),
  comes: [...hidden(10), ...walk(FAR, 0, 4), ...still(down), ...still(up), ...walk(0, FAR, 4)],
  carries: [...walk(FAR, 0, 8), ...still(down), ...still(up), ...walk(0, FAR, 5)],
  "looks-over": [...still(held(WORK, 2)), ...still(held(WORK, 2)), ...walk(0, 15, 3), ...still(held(WORK, 2), { x: 15 }), ...still(held(WORK, 2), { x: 15 }), ...walk(15, 0, 3)],
  "looks-round": [...still(held(WORK, 2)), ...still(held(WORK, 2)), ...walk(0, -12, 3), ...still(held(WORK, 2), { x: -12 }), ...walk(-12, 0, 3)],
  leads: [...still(held(WAIT, 6)), ...still(held(WORK, 2)), ...walk(0, -24, 3), ...still(held(WAIT, 6), { x: -24 }), ...walk(-24, 0, 3)],
};
const ONCE = new Set(["arrives", "carries", "joy"]);

function keyframes(name, beats, frameProperty = "background-position-x") {
  const moves = beats.some(({ x, back }) => x || back), hides = beats.some(beat => beat.hidden), lines = [];
  let last = "";
  beats.forEach(({ frame, x, back, hidden: away }, index) => {
    const says = [`${frameProperty}: calc(${-frame} * var(--cell));`, ...(moves ? [`translate: calc(${x} * var(--dot));`, `scale: ${back ? "-1 1" : "none"};`] : []), ...(hides || ONCE.has(name) && name === "carries" ? [`visibility: ${away ? "hidden" : "visible"};`] : [])].join(" ");
    if (says !== last) lines.push(`  ${Number((index / beats.length * 100).toFixed(3))}% { ${says} }`);
    last = says;
  });
  return `@keyframes site-${name} {\n${lines.join("\n")}\n}`;
}

function stripMotions() {
  // Standing figures can move the full strip behind a fixed one-cell clip.
  const strips = ["walks", "works", "waits"].flatMap(name => {
    const beats = MOTIONS[name];
    return [
      keyframes(`${name}-strip`, beats, "translate"),
      `.site-person { --${name}-strip: site-${name}-strip ${beats.length * BEAT}ms step-end; }`,
    ];
  });
  const carrier = WALK.flatMap((frame, index) => {
    const name = `town-walk-${index + 1}`;
    const lines = [`  0% { opacity: ${index === 0 ? 1 : 0}; }`];
    const at = beat => Number((beat / WALK.length * 100).toFixed(3));
    if (index > 0) lines.push(`  ${at(index)}% { opacity: 1; }`);
    lines.push(`  ${at(index + 1)}% { opacity: 0; }`);
    return [
      `@keyframes site-${name} {\n${lines.join("\n")}\n}`,
      `.site-pose:nth-child(${index + 1}) { --pose-frame: ${frame}; --walk-pose: site-${name} ${WALK.length * BEAT}ms step-end; }`,
    ];
  });
  return [...strips, ...carrier].join("\n");
}

export function styleOf() {
  return `/* Made by \`node scripts/site-motions.mjs\`. Do not edit it here. */
:root { --site-beat: ${BEAT}ms; }
${Object.entries(MOTIONS).map(([name, beats]) => keyframes(name, beats)).join("\n")}
${Object.entries(MOTIONS).map(([name, beats]) => `.site-person { --${name}: site-${name} ${beats.length * BEAT}ms step-end; --${name}-long: ${beats.length * BEAT}ms; }`).join("\n")}
${stripMotions()}
`;
}
if (process.argv[1] === fileURLToPath(import.meta.url)) {
  if (process.argv[2] === "check") { if (readFileSync(STYLE, "utf8") !== styleOf()) { console.error("site-motions.css is out of date. Run `node scripts/site-motions.mjs`."); process.exitCode = 1; } } else writeFileSync(STYLE, styleOf());
}
