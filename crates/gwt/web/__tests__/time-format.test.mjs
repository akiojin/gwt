// Issue #8515: times read as relative + local time, never as raw ISO text.
import { test } from "node:test";
import assert from "node:assert/strict";
import { formatObservedTime, formatClockTime, formatElapsed, shortIdentifier } from "../time-format.js";

const now = new Date("2026-12-11T09:30:00Z");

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
  assert.deepEqual(at("2026-12-11T14:00:00Z"), { text: "today 14:00", title: "2026-12-11T14:00:00Z" });
  assert.equal(at("2026-12-12T02:00:00Z").text, "tomorrow 02:00");
  assert.equal(at("2026-12-14T02:00:00Z").text, "Dec 14, 02:00");
  assert.equal(at("soon").text, "when it resets");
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
