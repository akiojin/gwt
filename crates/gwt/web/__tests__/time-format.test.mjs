// Issue #8515: times read as relative + local time, never as raw ISO text.
import { test } from "node:test";
import assert from "node:assert/strict";
import { clockOf, dateAndClock, dateOf, formatObservedTime, formatClockTime, formatElapsed, shortIdentifier, waitInWords } from "../time-format.js";

const now = new Date("2026-12-11T09:30:00Z");

test("a moment is written one way, whatever language the browser is in", () => {
  const at = new Date(2026, 11, 8, 0, 5);
  assert.deepEqual([clockOf(at), dateAndClock(at, now), dateAndClock(at, new Date(2027, 1, 1)), dateOf(at)],
    ["00:05", "Dec 8, 00:05", "Dec 8, 2026, 00:05", "Dec 8, 2026"]);
  assert.deepEqual([clockOf("x"), dateAndClock(null), dateOf(undefined)], ["", "", ""]);
});

test("formatObservedTime reads today, yesterday and older times in the given time zone", () => {
  assert.equal(formatObservedTime("2026-12-11T09:29:40Z", { now, timeZone: "UTC" }).text, "just now (today 09:29)");
  assert.equal(formatObservedTime("2026-12-11T07:59:00Z", { now, timeZone: "UTC" }).text, "1 h ago (today 07:59)");
  assert.equal(formatObservedTime("2026-12-10T22:05:00Z", { now, timeZone: "UTC" }).text, "11 h ago (yesterday 22:05)");
  assert.equal(formatObservedTime("2026-12-08T09:00:00Z", { now, timeZone: "UTC" }).text, "3 days ago (Dec 8, 09:00)");
  assert.equal(formatObservedTime("2025-12-08T09:00:00Z", { now, timeZone: "UTC" }).text, "368 days ago (Dec 8, 2025, 09:00)");
  // The same instant is "today" in Tokyo once the local date has turned.
  assert.equal(formatObservedTime("2026-12-10T22:05:00Z", { now, timeZone: "Asia/Tokyo" }).text, "11 h ago (today 07:05)");
  const minutes = formatObservedTime("2026-12-11T09:05:00Z", { now, timeZone: "UTC" });
  assert.equal(minutes.text, "25 min ago (today 09:05)");
  assert.equal(minutes.title, "2026-12-11T09:05:00Z", "the exact time stays available on hover");
  assert.doesNotMatch(minutes.text, /\d{4}-\d{2}-\d{2}T/);
});

test("formatClockTime tells a moment ahead by the clock alone", () => {
  const at = value => formatClockTime(value, { now, timeZone: "UTC" });
  assert.deepEqual(at("2026-12-11T14:00:00Z"), { text: "today at 14:00", title: "2026-12-11T14:00:00Z" });
  assert.equal(at("2026-12-12T02:00:00Z").text, "tomorrow at 02:00");
  assert.equal(at("2026-12-14T02:00:00Z").text, "Dec 14 at 02:00");
  assert.equal(at("soon").text, "when it resets");
});

test("waitInWords says in words why an agent waits, and leaves everything else alone", () => {
  const said = value => waitInWords(value, { now, timeZone: "UTC" });
  assert.equal(said("claude usage limit reached — resumes after 2026-12-11T14:00:00Z"), "The usage limit of Claude is reached. It goes on today at 14:00.");
  assert.equal(said("Codex usage limit reached — reset time unknown"), "The usage limit of Codex is reached. It goes on when it resets.");
  assert.equal(said("Waiting to resume (account resets at 2026-12-11T14:00:00+00:00)"), "Every account it can use is at its limit. It goes on today at 14:00.");
  assert.equal(said("Waiting to resume (account reset time unknown)"), "Every account it can use is at its limit. It goes on when it resets.");
  assert.equal(said("Waiting to resume (no signed-in account for this tool)"), "It cannot go on: no signed-in account for this tool.");
  assert.equal(said("Waiting to resume (other tools only). Start a new conversation to use: Codex."), "It cannot go on: other tools only. Start a new conversation to use: Codex.");
  assert.equal(said("Resuming with another account"), "It goes on with another account.");
  assert.deepEqual(["Which format?", "Claude usage limit reached. Your limit will reset at 3pm.", "", undefined].map(said), ["", "", "", ""]);
});

test("formatElapsed tells how long something has lasted in its largest unit", () => {
  const lasted = value => formatElapsed(value, now);
  assert.deepEqual(["2026-12-11T09:29:30Z", "2026-12-11T08:45:00Z", "2026-12-11T06:00:00Z", "2026-12-10T09:00:00Z", "2026-12-08T09:00:00Z", "soon"].map(lasted),
    ["under 1 min", "45 min", "3 h", "1 day", "3 days", ""]);
});

test("formatObservedTime and shortIdentifier fall back without exposing raw values", () => {
  assert.equal(formatObservedTime("", { now }).text, "Not observed");
  assert.equal(formatObservedTime("not a time", { now }).text, "Not observed");
  const revision = shortIdentifier("manual-profile-v1:" + "a".repeat(64));
  assert.equal(revision.text, "aaaaaaaa");
  assert.equal(revision.title, "manual-profile-v1:" + "a".repeat(64));
  assert.equal(shortIdentifier("0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0").text, "0f1e2d3c");
  assert.equal(shortIdentifier("pm").text, "pm");
});
