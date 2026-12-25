// Which control a launch setting gets, and how reasoning levels lie on the
// slider. The drawn controls are tested in launch-wizard-surface.test.mjs.
import { test } from "node:test";
import assert from "node:assert/strict";
import { chooseLaunchControlKind, reasoningSliderModel } from "../../web-react/src/components/launch-controls.js";

// --- fixtures (mirror the Rust DTO values served to the frontend) ----------

const CODEX_REASONING = [
  { value: "low", label: "Low", description: "Fast responses with lighter reasoning" },
  { value: "medium", label: "Medium", description: "Balances speed and reasoning depth" },
  { value: "high", label: "High", description: "Greater reasoning depth" },
  { value: "xhigh", label: "Extra high", description: "Maximum reasoning depth" },
];

// SPEC-1921 US-20 / FR-122 (+ Issue #4677 — 2026-09-23 snapshot) — Codex
// reasoning ladders scale per model. The backend sends 6 stops for
// gpt-6-astra / gpt-6-sol / gpt-5.6-sol / gpt-5.6-terra (low..ultra),
// 5 stops for gpt-6-luna / gpt-5.6-luna (low..max), and the existing
// 4 stops for gpt-5.5 (low..xhigh). There is NO Auto row for
// Codex — the whole ladder is ordinal, so no stop is lifted out of the slider.
const CODEX_REASONING_6 = [
  { value: "low", label: "Low", description: "Fast responses with lighter reasoning" },
  { value: "medium", label: "Medium", description: "Balances speed and reasoning depth" },
  { value: "high", label: "High", description: "Greater reasoning depth" },
  { value: "xhigh", label: "Extra high", description: "Maximum reasoning depth" },
  { value: "max", label: "Max", description: "Maximum reasoning depth for the hardest problems" },
  { value: "ultra", label: "Ultra", description: "Maximum reasoning with automatic task delegation" },
];

const CODEX_REASONING_5 = [
  { value: "low", label: "Low", description: "Fast responses with lighter reasoning" },
  { value: "medium", label: "Medium", description: "Balances speed and reasoning depth" },
  { value: "high", label: "High", description: "Greater reasoning depth" },
  { value: "xhigh", label: "Extra high", description: "Maximum reasoning depth" },
  { value: "max", label: "Max", description: "Maximum reasoning depth for the hardest problems" },
];

const CLAUDE_OPUS_REASONING = [
  { value: "auto", label: "Auto", description: "Let the model choose the effort" },
  { value: "low", label: "Low", description: "Fast responses for simple work" },
  { value: "medium", label: "Medium", description: "Balanced reasoning for everyday work" },
  { value: "high", label: "High", description: "Deeper reasoning for complex work" },
  { value: "xhigh", label: "xHigh", description: "Best results for most coding tasks" },
  { value: "max", label: "Max", description: "Deepest reasoning with no constraint" },
];

const TARGET_OPTIONS = [
  { value: "agent", label: "Agent" },
  { value: "shell", label: "Shell" },
];

const AGENT_OPTIONS_FEW = [
  { value: "claude", label: "Claude Code" },
  { value: "codex", label: "Codex" },
  { value: "agy", label: "Antigravity CLI" },
  { value: "hermes", label: "Hermes Agent" },
];

const AGENT_OPTIONS_MANY = [
  { value: "claude", label: "Claude Code" },
  { value: "codex", label: "Codex" },
  { value: "agy", label: "Antigravity CLI" },
  { value: "hermes", label: "Hermes Agent" },
  { value: "copilot", label: "GitHub Copilot" },
  { value: "custom-a", label: "My Custom Agent" },
];

// --- chooseLaunchControlKind ----------------------------------------------

test("chooseLaunchControlKind picks segmented for few short options", () => {
  assert.equal(chooseLaunchControlKind(TARGET_OPTIONS), "segmented");
});

test("chooseLaunchControlKind uses segmented for four short built-in agent labels", () => {
  assert.equal(chooseLaunchControlKind(AGENT_OPTIONS_FEW), "segmented");
});

test("chooseLaunchControlKind falls back to select past the count threshold", () => {
  // 6 options exceeds the default 4-option segmented budget (Agent w/ custom).
  assert.equal(chooseLaunchControlKind(AGENT_OPTIONS_MANY), "select");
});

test("chooseLaunchControlKind falls back to select for long labels", () => {
  const longLabel = [
    { value: "a", label: "A reasonably short one" },
    { value: "b", label: "B" },
  ];
  assert.equal(chooseLaunchControlKind(longLabel), "select");
});

test("chooseLaunchControlKind keeps a single/empty option on select", () => {
  assert.equal(chooseLaunchControlKind([{ value: "x", label: "X" }]), "select");
  assert.equal(chooseLaunchControlKind([]), "select");
});

// --- reasoningSliderModel --------------------------------------------------

test("reasoningSliderModel maps Codex options without Auto", () => {
  const model = reasoningSliderModel(CODEX_REASONING, "medium");
  assert.equal(model.hasAuto, false);
  assert.equal(model.stops.length, 4);
  assert.equal(model.ordinalIndex, 1);
  assert.equal(model.isAuto, false);
  assert.equal(model.activeValue, "medium");
  assert.equal(model.activeDescription, "Balances speed and reasoning depth");
});

test("reasoningSliderModel separates Auto from the Claude ordinal scale", () => {
  const model = reasoningSliderModel(CLAUDE_OPUS_REASONING, "xhigh");
  assert.equal(model.hasAuto, true);
  assert.equal(model.stops.length, 5);
  assert.equal(model.stops[0].value, "low", "Auto is removed from ordinal stops");
  assert.equal(model.ordinalIndex, 3);
  assert.equal(model.isAuto, false);
  assert.equal(model.activeValue, "xhigh");
});

test("reasoningSliderModel marks Auto selection and parks slider at a sane fallback", () => {
  const model = reasoningSliderModel(CLAUDE_OPUS_REASONING, "auto");
  assert.equal(model.isAuto, true);
  assert.equal(model.activeValue, "auto");
  assert.equal(model.activeDescription, "Let the model choose the effort");
  // 5 ordinal stops -> middle fallback index 2 (High) while Auto is active.
  assert.equal(model.ordinalIndex, 2);
});

test("reasoningSliderModel maps the 6-stop Codex ladder low->ultra with no Auto lift-out", () => {
  // SPEC-1921 US-20 / FR-122 / SC-030 — gpt-6-astra / gpt-5.6-sol /
  // gpt-5.6-terra send six ordinal Codex stops (low..ultra) and no Auto row, so
  // the whole ladder stays on the ordinal scale and ultra is the top stop.
  const model = reasoningSliderModel(CODEX_REASONING_6, "ultra");
  assert.equal(model.hasAuto, false, "Codex has no Auto row");
  assert.equal(model.stops.length, 6);
  assert.deepEqual(
    model.stops.map((stop) => stop.value),
    ["low", "medium", "high", "xhigh", "max", "ultra"],
    "six ordinal stops in ladder order",
  );
  assert.equal(model.ordinalIndex, 5, "ultra is the top stop");
  assert.equal(model.isAuto, false);
  assert.equal(model.activeValue, "ultra");
  assert.equal(model.activeDescription, "Maximum reasoning with automatic task delegation");
});

test("reasoningSliderModel maps the 5-stop Codex ladder low->max", () => {
  // SPEC-1921 US-20 / FR-122 / SC-030 — gpt-5.6-luna sends five ordinal stops
  // (low..max) with no Auto row, topping out at max.
  const model = reasoningSliderModel(CODEX_REASONING_5, "max");
  assert.equal(model.hasAuto, false, "Codex has no Auto row");
  assert.equal(model.stops.length, 5);
  assert.deepEqual(
    model.stops.map((stop) => stop.value),
    ["low", "medium", "high", "xhigh", "max"],
    "five ordinal stops in ladder order",
  );
  assert.equal(model.ordinalIndex, 4, "max is the top stop");
  assert.equal(model.isAuto, false);
  assert.equal(model.activeValue, "max");
});
