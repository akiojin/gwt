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

function keyframes(name, beats) {
  const moves = beats.some(({ x, back }) => x || back), hides = beats.some(beat => beat.hidden), lines = [];
  let last = "";
  beats.forEach(({ frame, x, back, hidden: away }, index) => {
    const says = [`background-position-x: calc(${-frame} * var(--cell));`, ...(moves ? [`translate: calc(${x} * var(--dot));`, `scale: ${back ? "-1 1" : "none"};`] : []), ...(hides || ONCE.has(name) && name === "carries" ? [`visibility: ${away ? "hidden" : "visible"};`] : [])].join(" ");
    if (says !== last) lines.push(`  ${Number((index / beats.length * 100).toFixed(3))}% { ${says} }`);
    last = says;
  });
  return `@keyframes site-${name} {\n${lines.join("\n")}\n}`;
}

// A figure that goes on and on is not drawn again for each pose (task-site
// NF-004): a cell for each pose lies where its picture would be, and the one in
// turn is shown when the page is put together. The first cell is the pose of a
// figure that stands still. Who only changes pose does so in a round of 48 beats
// or more, because the page is woken once at the end of every round.
const CELLS = 16, ROUND = 48;
const STANDS = ["works", "works-slowly", "walks", "waits", "rests", "troubled"];
// Who walks about the site, and the pose in which each of them stands still.
const ROAMS = { comes: WALK[0], "looks-over": WORK[0], "looks-round": WORK[0], leads: WORK[0] };
// The moments of `keyframes`, to the same thousandth of a round.
const moment = (index, length, rounds) => Number(((Math.floor(index / length) * 100 + Number((index % length / length * 100).toFixed(3))) / rounds).toFixed(6));

function cells(name, beats, first = beats[0].frame) {
  const rounds = name in ROAMS ? 1 : Math.ceil(ROUND / beats.length), long = beats.length * rounds * BEAT;
  const frames = [first, ...new Set(beats.map(({ frame }) => frame).filter(frame => frame !== first))];
  if (frames.length > CELLS) throw new Error(`site-${name} has ${frames.length} poses, and a figure has ${CELLS} cells`);
  return frames.map((frame, cell) => {
    // When it comes into sight, and when it goes.
    const moments = [[], []];
    let last = null;
    for (let index = 0; index < beats.length * rounds; index += 1) {
      const shown = beats[index % beats.length].frame === frame ? 1 : 0;
      if (shown !== last) moments[shown].push(`${moment(index, beats.length, rounds)}%`);
      last = shown;
    }
    const lines = [1, 0].filter(shown => moments[shown].length).map(shown => `  ${moments[shown].join(", ")} { opacity: ${shown}; }`);
    return { cell: cell + 1, says: `--${name}-frame: ${frame}; --${name}-pose: site-${name}-pose-${cell + 1} ${long}ms step-end;`, keyframes: `@keyframes site-${name}-pose-${cell + 1} {\n${lines.join("\n")}\n}` };
  });
}

// Where a figure of the site is and whether it is there, and which way it looks:
// both are done when the page is put together, each by a part of its own.
function path(name, beats) {
  const hides = beats.some(beat => beat.hidden);
  const lines = says => {
    const out = [];
    let last = "";
    beats.forEach((beat, index) => {
      const said = says(beat);
      if (said !== last) out.push(`  ${moment(index, beats.length, 1)}% { ${said} }`);
      last = said;
    });
    return out.join("\n");
  };
  const long = `${beats.length * BEAT}ms step-end`;
  return `@keyframes site-${name}-path {\n${lines(({ x, hidden: away }) => [`translate: calc(${x} * var(--dot));`, ...(hides ? [`opacity: ${away ? 0 : 1};`] : [])].join(" "))}\n}
@keyframes site-${name}-turn {\n${lines(({ back }) => `scale: ${back ? "-1 1" : "none"};`)}\n}
.site-person { --${name}-path: site-${name}-path ${long}; --${name}-turn: site-${name}-turn ${long}; }`;
}

function cellMotions() {
  const all = [...STANDS.map(name => cells(name, MOTIONS[name])), ...Object.entries(ROAMS).map(([name, first]) => cells(name, MOTIONS[name], first))].flat();
  const said = Array.from({ length: CELLS }, (_, index) => all.filter(({ cell }) => cell === index + 1).map(({ says }) => says).join(" "));
  return [...all.map(({ keyframes: lines }) => lines), ...Object.keys(ROAMS).map(name => path(name, MOTIONS[name])),
    ...said.map((says, index) => `.site-pose:nth-child(${index + 1}) { ${says} }`)].join("\n");
}

export function styleOf() {
  return `/* Made by \`node scripts/site-motions.mjs\`. Do not edit it here. */
:root { --site-beat: ${BEAT}ms; }
${Object.entries(MOTIONS).map(([name, beats]) => keyframes(name, beats)).join("\n")}
${Object.entries(MOTIONS).map(([name, beats]) => `.site-person { --${name}: site-${name} ${beats.length * BEAT}ms step-end; --${name}-long: ${beats.length * BEAT}ms; }`).join("\n")}
${cellMotions()}
`;
}
if (process.argv[1] === fileURLToPath(import.meta.url)) {
  if (process.argv[2] === "check") { if (readFileSync(STYLE, "utf8") !== styleOf()) { console.error("site-motions.css is out of date. Run `node scripts/site-motions.mjs`."); process.exitCode = 1; } } else writeFileSync(STYLE, styleOf());
}
