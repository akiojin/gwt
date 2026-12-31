import { test } from "node:test";
import assert from "node:assert/strict";
import { touchScroll } from "../touch-scroll.js";

function finger(move) {
  const listeners = {};
  const frames = [];
  globalThis.requestAnimationFrame = step => frames.push(step);
  globalThis.cancelAnimationFrame = () => (frames.length = 0);
  touchScroll({ addEventListener: (kind, take) => (listeners[kind] = take) }, move);
  let time = 0;
  const event = (kind, ...touches) => {
    const sent = { touches: touches.map(([clientX, clientY]) => ({ clientX, clientY })), timeStamp: (time += 16), cancelable: true, prevented: false, preventDefault() { this.prevented = true; } };
    listeners[kind](sent);
    return sent.prevented;
  };
  const glide = () => {
    let now = performance.now(), steps = 0;
    while (frames.length && steps < 1_000) {
      steps++;
      frames.shift()((now += 16));
    }
    return steps;
  };
  return { event, glide };
}

test("a finger moves the lines, and they glide on until they stand still", () => {
  const moves = [];
  const { event, glide } = finger(by => (moves.push(by), true));
  event("touchstart", [100, 100]);
  assert.equal(event("touchmove", [100, 103]), false, "a tap that slipped");
  assert.equal(event("touchmove", [100, 120]), true, "the page does not move with it");
  event("touchmove", [101, 160]);
  event("touchmove", [101, 200]);
  assert.deepEqual(moves.filter(Boolean), [-40, -40]);
  event("touchend");
  moves.length = 0;
  const steps = glide();
  assert.ok(steps > 10 && steps < 200, `${steps} steps`);
  assert.ok(moves.every(by => by < 0) && Math.abs(moves[0]) > Math.abs(moves.at(-1)), "slower and slower");
});

test("a finger that rests, moves sideways or is not alone glides nothing", () => {
  const moves = [];
  const { event, glide } = finger(by => (moves.push(by), true));
  event("touchstart", [100, 100]);
  event("touchmove", [140, 104]);
  assert.equal(event("touchmove", [180, 140]), false, "the browser moves it sideways");
  event("touchend");
  event("touchstart", [100, 100]);
  event("touchmove", [100, 140]);
  event("touchmove", [100, 140]);
  for (let rest = 0; rest < 10; rest++) event("touchmove", [100, 140]);
  event("touchend");
  event("touchstart", [100, 100], [200, 100]);
  event("touchmove", [100, 200], [200, 200]);
  event("touchend");
  assert.equal(glide(), 0);
  assert.deepEqual(moves.filter(Boolean), []);
});

test("the end of the lines ends the glide", () => {
  let left = 3;
  const { event, glide } = finger(() => left-- > 0);
  event("touchstart", [100, 300]);
  event("touchmove", [100, 250]);
  event("touchmove", [100, 200]);
  event("touchend");
  assert.ok(glide() <= 3);
});
