import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const here = dirname(fileURLToPath(import.meta.url));
const tokensPath = resolve(here, "../styles/tokens.css");

const tokensCss = readFileSync(tokensPath, "utf8");
const dark = extractTokens(tokensCss, "dark");
const light = extractTokens(tokensCss, "light");

const NORMAL_AA = 4.5;
const LARGE_AA = 3.0;

const REQUIRED_PAIRS = [
  ["--color-text", "--px-mine", NORMAL_AA, "the words of the person"],
  ["--color-text-strong", "--px-lift", NORMAL_AA, "the words on a plank"],
  ["--px-tape-dark", "--px-tape", NORMAL_AA, "a count on the tape"],
  ["--px-night-text", "--px-sky-night", NORMAL_AA, "the words above a site at night, in both themes"],
  ["--px-night-muted", "--px-sky-night", NORMAL_AA, "the second line above a site at night"],
  ["--px-off", "--px-card", LARGE_AA, "a switch that is off, on its card"],
  ["--px-knob", "--px-off", LARGE_AA, "the knob of a switch that is off"],
  ["--color-text", "--color-canvas", NORMAL_AA, "body text on canvas"],
  ["--color-text", "--color-surface", NORMAL_AA, "body text on surface"],
  ["--color-text", "--color-surface-elevated", NORMAL_AA, "body text on surface-elevated"],
  ["--color-text-muted", "--color-canvas", NORMAL_AA, "muted text on canvas"],
  ["--color-text-muted", "--color-surface", NORMAL_AA, "muted text on surface"],
  ["--color-text-muted", "--color-surface-elevated", NORMAL_AA, "muted text on surface-elevated (palette placeholder etc)"],
  ["--color-text", "--color-rail", NORMAL_AA, "body text on the navigation"],
  ["--color-text-muted", "--color-rail", NORMAL_AA, "muted text on the navigation"],
  ["--color-text-strong", "--color-rail", NORMAL_AA, "strong text on the navigation"],
  ["--color-text-disabled", "--color-rail", NORMAL_AA, "the reason-carrying disabled entry on the navigation"],
  ["--color-link", "--color-rail", NORMAL_AA, "link on the navigation"],
  ["--color-text", "--color-raised", NORMAL_AA, "body text on what floats"],
  ["--color-text-muted", "--color-raised", NORMAL_AA, "muted text on what floats"],
  ["--color-text-strong", "--color-raised", NORMAL_AA, "strong text on what floats"],
  ["--color-link", "--color-raised", NORMAL_AA, "link on what floats"],
  ["--color-text-strong", "--color-thumb", NORMAL_AA, "the chosen one of a few"],
  ["--color-link", "--color-thumb", NORMAL_AA, "the chosen theme"],
  ["--color-text-faint", "--color-canvas", NORMAL_AA, "faint text on the page"],
  ["--color-text-faint", "--color-rail", NORMAL_AA, "faint text on the rail"],
  ["--color-text-faint", "--color-surface", NORMAL_AA, "faint text on a card"],
  ["--color-text-faint", "--color-surface-elevated", NORMAL_AA, "faint text on a chosen row"],
  ["--color-text-faint", "--color-raised", NORMAL_AA, "faint text on what floats"],
  ["--color-text", "--color-field", NORMAL_AA, "text in a field"],
  ["--color-text-muted", "--color-field", NORMAL_AA, "placeholder in a field"],
  ["--color-text-strong", "--color-canvas", NORMAL_AA, "strong text on canvas"],
  ["--color-text-strong", "--color-surface", NORMAL_AA, "strong text on surface"],
  ["--color-text-strong", "--color-surface-elevated", NORMAL_AA, "strong text on surface-elevated"],
  ["--color-display-fg", "--color-canvas", LARGE_AA, "display text on canvas"],
  ["--color-display-fg", "--color-surface", LARGE_AA, "display text on surface"],
  ["--color-display-fg", "--color-surface-elevated", LARGE_AA, "display text on surface-elevated (drawer / palette / hotkey card titles)"],
  ["--color-status-strip-fg", "--color-status-strip-bg", NORMAL_AA, "status strip text"],
  ["--color-button-fg", "--color-button-bg", NORMAL_AA, "primary button label"],
  ["--color-state-active", "--color-accent-soft", NORMAL_AA, "active badge label"],
  ["--color-state-needs-input", "--color-warning-soft", NORMAL_AA, "waiting badge label"],
  ["--color-state-blocked", "--color-danger-soft", NORMAL_AA, "blocked badge label"],
  ["--color-state-idle", "--color-neutral-soft", NORMAL_AA, "idle badge label"],
  ["--color-text", "--color-info-soft", NORMAL_AA, "information badge label"],
  ["--color-button-fg", "--color-button-bg-hover", NORMAL_AA, "primary button label on hover"],
  ["--color-danger-button-fg", "--color-state-blocked", NORMAL_AA, "last button of a confirmation that cannot be taken back"],
  ["--color-danger-button-fg", "--color-danger-button-bg-hover", NORMAL_AA, "the same button on hover"],
  ["--color-link", "--color-canvas", NORMAL_AA, "link on canvas"],
  ["--color-link", "--color-surface", NORMAL_AA, "link on surface"],
  ["--color-link", "--color-surface-elevated", NORMAL_AA, "link on surface-elevated"],
  ["--color-link-hover", "--color-canvas", NORMAL_AA, "link on canvas (hover)"],
  ["--color-link-hover", "--color-surface", NORMAL_AA, "link on surface (hover)"],
  ["--color-link-hover", "--color-surface-elevated", NORMAL_AA, "link on surface-elevated (hover)"],
  ["--agent-claude", "--color-canvas", LARGE_AA, "agent claude indicator"],
  ["--agent-codex", "--color-canvas", LARGE_AA, "agent codex indicator"],
  ["--agent-hermes", "--color-canvas", LARGE_AA, "agent hermes indicator"],
  ["--agent-opencode", "--color-canvas", LARGE_AA, "agent opencode indicator"],
  ["--agent-copilot", "--color-canvas", LARGE_AA, "agent copilot indicator"],
  // Agent colors are also used as TEXT (e.g. .op-agent-kind chip foreground
  // for codex). Lock in NORMAL_AA on surface bg for every agent so future
  // surfaces that route agent colors to text don't introduce contrast
  // regressions.
  ["--agent-claude", "--color-surface", NORMAL_AA, "agent claude as text on surface"],
  ["--agent-codex", "--color-surface", NORMAL_AA, "agent codex as text on surface"],
  ["--agent-hermes", "--color-surface", NORMAL_AA, "agent hermes as text on surface"],
  ["--agent-opencode", "--color-surface", NORMAL_AA, "agent opencode as text on surface"],
  ["--agent-copilot", "--color-surface", NORMAL_AA, "agent copilot as text on surface"],
];

for (const themeName of ["dark", "light"]) {
  const theme = themeName === "dark" ? dark : light;
  for (const [fgName, bgName, threshold, label] of REQUIRED_PAIRS) {
    test(`[${themeName}] WCAG AA >= ${threshold}: ${label} (${fgName} on ${bgName})`, () => {
      const fg = theme[fgName];
      const bg = theme[bgName];
      assert.ok(fg, `token ${fgName} missing in ${themeName}`);
      assert.ok(bg, `token ${bgName} missing in ${themeName}`);
      const ratio = contrastRatio(fg, bg);
      assert.ok(
        ratio >= threshold,
        `${label}: contrast ${ratio.toFixed(2)} < ${threshold} (fg=${fg} on bg=${bg})`,
      );
    });
  }
}

// The v3 status bar uses the same state palette as the rest of the page.
for (const [themeName, theme] of Object.entries({ dark, light })) {
  for (const state of ["active", "idle", "blocked", "needs-input"]) {
    test(`[${themeName}] WCAG AA: status strip ${state} on strip bg`, () => {
      const ratio = contrastRatio(theme[`--color-state-${state}`], theme["--color-status-strip-bg"]);
      assert.ok(ratio >= NORMAL_AA, `strip ${state}: ${ratio.toFixed(2)} < ${NORMAL_AA}`);
    });
  }
}

// SPEC-2356 — State colors render as TEXT inside agent cards (chip foreground)
// and status chips (.ready / .error etc), so each state token must clear
// WCAG AA against --color-surface AND --color-surface-elevated in both
// themes. Memory #2026-05-04: missed this for idle in dark theme — fixed.
const STATE_TEXT_TOKENS = [
  "--color-state-active",
  "--color-state-idle",
  "--color-state-blocked",
  "--color-state-done",
  "--color-state-needs-input",
  // Issue #3979 — the notification-center triage marker renders the "good"
  // severity glyph as text in this color.
  "--color-state-success",
];
// State colors are text inside cards and chips, on the page itself, in the
// navigation and in what floats.
const SURFACE_BACKGROUNDS = [
  "--color-canvas",
  "--color-rail",
  "--color-surface",
  "--color-surface-elevated",
  "--color-raised",
];

for (const themeName of ["dark", "light"]) {
  const theme = themeName === "dark" ? dark : light;
  for (const stateToken of STATE_TEXT_TOKENS) {
    for (const bgToken of SURFACE_BACKGROUNDS) {
      test(`[${themeName}] WCAG AA: ${stateToken} text on ${bgToken}`, () => {
        const fg = theme[stateToken];
        const bg = theme[bgToken];
        assert.ok(fg, `${stateToken} missing in ${themeName}`);
        assert.ok(bg, `${bgToken} missing in ${themeName}`);
        const ratio = contrastRatio(fg, bg);
        assert.ok(
          ratio >= NORMAL_AA,
          `${stateToken} on ${bgToken}: ${ratio.toFixed(2)} < ${NORMAL_AA} (fg=${fg}, bg=${bg})`,
        );
      });
    }
  }
}

test("v3 chrome uses a plain canvas and the shared state palette", () => {
  const css = readFileSync(resolve(here, "../styles/components.css"), "utf8");
  assert.doesNotMatch(css, /--bg-(?:scan-grid|grain|depth-glow)/);
  assert.doesNotMatch(css, /op-rim-(?:pulse|alert)|op-briefing-sweep|\.project-bar::after/);
  const stripBlock = css.match(/\.op-status-strip\s*\{([\s\S]*?)\n\}/);
  assert.ok(stripBlock, "expected .op-status-strip block");
  assert.doesNotMatch(stripBlock[1], /--color-state-[\w-]+:/);
});

test("v3 surface styles resolve colors through tokens", () => {
  for (const sheet of ["app.css", "components.css", "works-agents.css", "typography.css"]) {
    const css = readFileSync(resolve(here, "../styles", sheet), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
    const literalColors = css.match(/(?<=[\s:(,])#[0-9a-f]{3,8}(?=[\s,;)]|$)|\brgba?\(/gi) ?? [];
    assert.deepEqual(literalColors, [], sheet);
    assert.doesNotMatch(css, /text-transform:\s*uppercase/, sheet);
  }
});

// operator-design-system FR-054: a page, what stands beside it, a card and what
// floats are told apart by the same steps as in the mock, in both themes.
test("the page, the navigation, cards and floating parts take their own grounds", () => {
  const ground = (sheet, selector) => {
    const css = readFileSync(resolve(here, "../styles", sheet), "utf8");
    const rules = [...css.matchAll(new RegExp(`(?:^|\\n)${selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")} \\{([^}]*)\\}`, "g"))].map(match => match[1]);
    return rules.map(rule => rule.match(/background: var\((--color-[\w-]+)\)/)?.[1]).filter(Boolean).at(-1);
  };
  for (const [sheet, selector, token] of [
    ["components.css", ".split-pane", "canvas"], ["app.css", ".gwt-updates", "canvas"], ["app.css", ".repo-screen", "canvas"], ["components.css", ".app-head", "canvas"],
    ["components.css", ".workspace-tools", "rail"], ["app.css", ".modal-shell", "raised"], ["components.css", ".project-screens__menu", "raised"], ["app.css", ".toast-alerts__item", "raised"],
  ]) assert.equal(ground(sheet, selector), `--color-${token}`, selector);
  for (const [name, theme] of [["dark", dark], ["light", light]]) {
    assert.equal(theme["--color-status-strip-bg"], theme["--color-rail"], `${name}: the bar at the foot belongs to the navigation`);
    assert.notEqual(theme["--color-surface"], theme["--color-canvas"], `${name}: a card stands out from the page`);
  }
});

test("action and state colors stay readable on their soft fills", () => {
  for (const [name, theme] of [["dark", dark], ["light", light]]) {
    for (const [fg, soft] of [["accent", "accent-soft"], ["state-active", "success-soft"]]) {
      const surface = parseColor(theme["--color-surface"]);
      const ratio = contrastRatioRgb(parseColor(theme[`--color-${fg}`]), compositeColor(parseColor(theme[`--color-${soft}`]), surface));
      assert.ok(ratio >= 4.5, `[${name}] ${fg} on ${soft}: ${ratio.toFixed(2)}`);
    }
  }
});

// SPEC-2356 — Focus ring is a UI component, so WCAG 2.2 SC 1.4.11
// applies (non-text contrast minimum 3:1). The focus ring must stand
// out against canvas, surface, and surface-elevated.
const FOCUS_RING_BACKGROUNDS = [
  "--color-canvas",
  "--color-rail",
  "--color-surface",
  "--color-surface-elevated",
  "--color-raised",
];

for (const themeName of ["dark", "light"]) {
  const theme = themeName === "dark" ? dark : light;
  for (const bgToken of FOCUS_RING_BACKGROUNDS) {
    test(`[${themeName}] WCAG 2.2 SC 1.4.11 (3:1): focus ring on ${bgToken}`, () => {
      const fg = theme["--color-focus-ring"];
      const bg = theme[bgToken];
      assert.ok(fg, `--color-focus-ring missing in ${themeName}`);
      assert.ok(bg, `${bgToken} missing in ${themeName}`);
      const ratio = contrastRatio(fg, bg);
      assert.ok(
        ratio >= LARGE_AA,
        `focus ring on ${bgToken}: ${ratio.toFixed(2)} < ${LARGE_AA} (fg=${fg}, bg=${bg})`,
      );
    });
  }
}

// SPEC-2356 follow-up — Light Operator must be readable beyond the bare
// WCAG text pairs. The previous light palette technically passed text
// contrast, but white / bone surfaces and very faint borders made controls
// difficult to distinguish. Lock the surface stack and chrome separators to
// minimum practical visual separation so the regression is caught by unit
// tests instead of only by manual review.
test("[light] surface stack has visible separation between canvas, elevated, and surface", () => {
  const surfaceOnCanvas = contrastRatio(light["--color-surface"], light["--color-canvas"]);
  const elevatedOnSurface = contrastRatio(light["--color-surface-elevated"], light["--color-surface"]);
  const elevatedOnCanvas = contrastRatio(light["--color-surface-elevated"], light["--color-canvas"]);

  assert.ok(
    surfaceOnCanvas >= 1.10,
    `surface on canvas separation ${surfaceOnCanvas.toFixed(2)} < 1.10`,
  );
  assert.ok(
    elevatedOnSurface >= 1.08,
    `surface-elevated on surface separation ${elevatedOnSurface.toFixed(2)} < 1.08`,
  );
  assert.ok(
    elevatedOnCanvas >= 1.07,
    `surface-elevated on canvas separation ${elevatedOnCanvas.toFixed(2)} < 1.07`,
  );
});

test("[light] chrome borders remain visible on light surfaces", () => {
  const bgTokens = ["--color-surface", "--color-surface-elevated"];
  for (const bgToken of bgTokens) {
    const bg = parseColor(light[bgToken]);
    const border = compositeColor(parseColor(light["--color-border"]), bg);
    const strong = compositeColor(parseColor(light["--color-border-strong"]), bg);
    const borderRatio = contrastRatioRgb(border, bg);
    const strongRatio = contrastRatioRgb(strong, bg);

    assert.ok(
      borderRatio >= 1.15,
      `regular border on ${bgToken}: ${borderRatio.toFixed(2)} < 1.15`,
    );
    assert.ok(
      strongRatio >= 1.35,
      `strong border on ${bgToken}: ${strongRatio.toFixed(2)} < 1.35`,
    );
  }
});

test("[light] active tint is visible on light surfaces", () => {
  for (const bgToken of ["--color-surface", "--color-surface-elevated"]) {
    const bg = parseColor(light[bgToken]);
    const tint = mixRgb(parseColor(light["--color-state-active"]), bg, 0.14);
    const ratio = contrastRatioRgb(tint, bg);
    assert.ok(
      ratio >= 1.16,
      `active tint on ${bgToken}: ${ratio.toFixed(2)} < 1.16`,
    );
  }
});

// Active-state indicators retain non-text contrast in both themes.
for (const themeName of ["dark", "light"]) {
  const theme = themeName === "dark" ? dark : light;
  for (const bgToken of ["--color-surface", "--color-surface-elevated"]) {
    test(`[${themeName}] WCAG SC 1.4.11 (3:1): active-state accent on ${bgToken}`, () => {
      const fg = theme["--color-state-active"];
      const bg = theme[bgToken];
      assert.ok(fg, `--color-state-active missing in ${themeName}`);
      assert.ok(bg, `${bgToken} missing in ${themeName}`);
      const ratio = contrastRatio(fg, bg);
      assert.ok(
        ratio >= LARGE_AA,
        `active-state accent on ${bgToken}: ${ratio.toFixed(2)} < ${LARGE_AA} (fg=${fg}, bg=${bg})`,
      );
    });
  }
}

test("dark and light token sets define identical semantic keys", () => {
  const darkKeys = Object.keys(dark).sort();
  const lightKeys = Object.keys(light).sort();
  assert.deepEqual(
    darkKeys,
    lightKeys,
    "dark and light token sets must define the same semantic keys",
  );
});

test("every color token has a forced-colors fallback for high-contrast mode", () => {
  // forced-colors: active mode requires every --color-* token used by the
  // chrome to fall back to a system color (Canvas / CanvasText / Highlight
  // / GrayText / etc) so Windows High Contrast and macOS Increase Contrast
  // render correctly. Without this, custom tokens leak through and the
  // user sees the design system colors instead of system colors.
  //
  // Memory 2 (.gwt/work/memory.md 2026-05-04): naive regex `[\s\S]*?\n\}`
  // undercaptures @media bodies because nested rules have their own
  // closing braces. Use brace-depth tracking instead.
  const forcedColorsBody = extractMediaBlock(tokensCss, "forced-colors: active");
  assert.ok(forcedColorsBody, "tokens.css must contain a forced-colors media query");
  const fallbackKeys = new Set();
  for (const line of forcedColorsBody.split("\n")) {
    const m = line.match(/^\s*(--[a-z][a-z0-9-]*)\s*:/);
    if (m) fallbackKeys.add(m[1]);
  }
  // Every --color-* token defined in the base dark theme must have a
  // forced-colors fallback (other token families like --space-*, --type-*
  // are layout/typography and don't need system-color overrides).
  for (const key of Object.keys(dark)) {
    if (!key.startsWith("--color-")) continue;
    assert.ok(
      fallbackKeys.has(key),
      `${key} has no forced-colors fallback — high-contrast mode will leak the design token`,
    );
  }
});

// SPEC-2356 Memory 2 — extract a single @media block body using brace-
// depth tracking instead of a naive regex. The naive
// /@media\s*\(...\)\s*\{[\s\S]*?\n\}/ truncates at the first nested `}`
// when the @media body contains rules with their own closing braces,
// which causes coverage assertions to silently miss bugs.
function extractMediaBlock(css, condition) {
  const marker = "@media";
  let cursor = 0;
  while (true) {
    const at = css.indexOf(marker, cursor);
    if (at < 0) return null;
    const headerEnd = css.indexOf("{", at);
    if (headerEnd < 0) return null;
    if (!css.slice(at, headerEnd).includes(condition)) {
      cursor = headerEnd + 1;
      continue;
    }
    let depth = 1;
    let i = headerEnd + 1;
    while (i < css.length && depth > 0) {
      if (css[i] === "{") depth += 1;
      else if (css[i] === "}") depth -= 1;
      i += 1;
    }
    return css.slice(headerEnd + 1, i - 1);
  }
}

test("token names are kebab-case CSS custom properties", () => {
  const all = new Set([...Object.keys(dark), ...Object.keys(light)]);
  for (const name of all) {
    assert.match(name, /^--[a-z][a-z0-9-]*$/, `invalid token name: ${name}`);
  }
});

function extractTokens(css, themeName) {
  const blockRegex = themeName === "dark"
    ? /:root\[data-theme="dark"\]\s*\{([\s\S]*?)\}/
    : /:root\[data-theme="light"\]\s*\{([\s\S]*?)\}/;
  const match = css.match(blockRegex);
  assert.ok(match, `tokens.css must contain a :root[data-theme="${themeName}"] block`);
  const tokens = {};
  for (const line of match[1].split("\n")) {
    const m = line.match(/^\s*(--[a-z][a-z0-9-]*)\s*:\s*([^;]+);/);
    if (!m) continue;
    tokens[m[1]] = m[2].trim();
  }
  return tokens;
}

function parseColor(value) {
  const v = value.trim();
  let m;
  if ((m = v.match(/^#([0-9a-fA-F]{6})$/))) {
    const n = parseInt(m[1], 16);
    return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
  }
  if ((m = v.match(/^#([0-9a-fA-F]{3})$/))) {
    const r = parseInt(m[1][0] + m[1][0], 16);
    const g = parseInt(m[1][1] + m[1][1], 16);
    const b = parseInt(m[1][2] + m[1][2], 16);
    return [r, g, b];
  }
  if ((m = v.match(/^rgb\(\s*(\d+)\s*[\s,]\s*(\d+)\s*[\s,]\s*(\d+)\s*\)$/))) {
    return [Number(m[1]), Number(m[2]), Number(m[3])];
  }
  if ((m = v.match(/^rgba\(\s*(\d+)\s*[\s,]\s*(\d+)\s*[\s,]\s*(\d+)\s*[\s,]\s*([\d.]+)\s*\)$/))) {
    return [Number(m[1]), Number(m[2]), Number(m[3]), Number(m[4])];
  }
  if ((m = v.match(/^hsl\(\s*([\d.]+)(?:deg)?\s*[\s,]\s*([\d.]+)%\s*[\s,]\s*([\d.]+)%\s*\)$/))) {
    return hslToRgb(Number(m[1]), Number(m[2]), Number(m[3]));
  }
  if ((m = v.match(/^oklch\(\s*([\d.]+%?)\s+([\d.]+)\s+([\d.]+)\s*\)$/))) {
    const l = m[1].endsWith("%") ? Number(m[1].slice(0, -1)) / 100 : Number(m[1]);
    return oklchToRgb(l, Number(m[2]), Number(m[3]));
  }
  throw new Error(`unsupported color literal: ${value}`);
}

function hslToRgb(h, s, l) {
  s /= 100; l /= 100;
  const c = (1 - Math.abs(2 * l - 1)) * s;
  const hp = h / 60;
  const x = c * (1 - Math.abs((hp % 2) - 1));
  let r1 = 0, g1 = 0, b1 = 0;
  if (hp < 1) { r1 = c; g1 = x; }
  else if (hp < 2) { r1 = x; g1 = c; }
  else if (hp < 3) { g1 = c; b1 = x; }
  else if (hp < 4) { g1 = x; b1 = c; }
  else if (hp < 5) { r1 = x; b1 = c; }
  else { r1 = c; b1 = x; }
  const k = l - c / 2;
  return [Math.round((r1 + k) * 255), Math.round((g1 + k) * 255), Math.round((b1 + k) * 255)];
}

function oklchToRgb(L, C, h) {
  const a = C * Math.cos((h * Math.PI) / 180);
  const b = C * Math.sin((h * Math.PI) / 180);
  const l_ = L + 0.3963377774 * a + 0.2158037573 * b;
  const m_ = L - 0.1055613458 * a - 0.0638541728 * b;
  const s_ = L - 0.0894841775 * a - 1.2914855480 * b;
  const l = l_ ** 3;
  const m = m_ ** 3;
  const s = s_ ** 3;
  const lr = +4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s;
  const lg = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s;
  const lb = -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s;
  const toSrgb = (x) => {
    const xc = Math.max(0, Math.min(1, x));
    return xc <= 0.0031308 ? 12.92 * xc : 1.055 * xc ** (1 / 2.4) - 0.055;
  };
  return [Math.round(toSrgb(lr) * 255), Math.round(toSrgb(lg) * 255), Math.round(toSrgb(lb) * 255)];
}

function compositeColor(fg, bg) {
  const alpha = fg.length > 3 ? fg[3] : 1;
  return [
    Math.round(fg[0] * alpha + bg[0] * (1 - alpha)),
    Math.round(fg[1] * alpha + bg[1] * (1 - alpha)),
    Math.round(fg[2] * alpha + bg[2] * (1 - alpha)),
  ];
}

function mixRgb(fg, bg, fgWeight) {
  return [
    Math.round(fg[0] * fgWeight + bg[0] * (1 - fgWeight)),
    Math.round(fg[1] * fgWeight + bg[1] * (1 - fgWeight)),
    Math.round(fg[2] * fgWeight + bg[2] * (1 - fgWeight)),
  ];
}

function relativeLuminance([r, g, b]) {
  const lin = (c) => {
    const cs = c / 255;
    return cs <= 0.03928 ? cs / 12.92 : ((cs + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
}

function contrastRatioRgb(fg, bg) {
  const L1 = relativeLuminance(fg);
  const L2 = relativeLuminance(bg);
  const a = Math.max(L1, L2);
  const b = Math.min(L1, L2);
  return (a + 0.05) / (b + 0.05);
}

function contrastRatio(fg, bg) {
  return contrastRatioRgb(parseColor(fg), parseColor(bg));
}

// operator-design-system FR-088: every box one types in has the same ground.
test("a rule that styles a text field gives it the field ground", () => {
  const wrong = [];
  for (const file of ["components.css", "task-conversation.css", "works-agents.css", "app.css"]) {
    const css = readFileSync(resolve(here, "../styles", file), "utf8").replace(/\/\*[\s\S]*?\*\//g, "");
    for (const [, head, body] of css.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
      if (!/(?:^|[\s>(,])textarea\s*(?:$|[,)])/.test(head.trim()) || /:(?:hover|disabled|read-only)/.test(head)) continue;
      const ground = body.match(/(?:^|[;\s])background(?:-color)?:\s*([^;]+)/)?.[1].trim();
      if (ground && !["var(--color-field)", "transparent", "none"].includes(ground)) wrong.push(`${file} ${head.trim()}: ${ground}`);
    }
  }
  assert.deepEqual(wrong, []);
});

// operator-design-system FR-097: the frames are painted, and the system's own
// colours take painted grounds out of nobody's way by themselves.
test("the frames of dots become one plain line in the system's own colours", () => {
  const css = readFileSync(resolve(here, "../styles/app.css"), "utf8");
  const forced = css.slice(css.indexOf("/* The system's own colours: one plain line"));
  const framed = css.match(/:root\[data-theme\] :is\(([^{]*)\) \{\n  --line: var\(--px-line\)/)[1].split(", ").filter(name => !name.includes("notifications"));
  assert.ok(framed.length > 8);
  for (const name of [...framed, ".task-run"]) assert.ok(forced.includes(name), name);
  assert.match(forced, /border: 2px solid CanvasText !important; background: Canvas !important;/);
});
