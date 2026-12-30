// Issue #2746 — regression test: Recent project rows in the project picker
// overlay must declare `user-select: none` so wry/WebKit does not promote
// pointerdown into a text-selection drag and swallow the click. This is the
// same root cause pattern Issue #2744 fixed for `.project-tab`.
//
// SPEC-2013 Phase 8: the Open Project split-button dropdown (and its mirrored
// `.split-button-menu-recent*` Recent rows) was retired in favor of the
// consolidated `Projects ▾` switcher, so the dropdown-specific assertions are
// gone. The picker overlay Recent rows remain and keep this protection.

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, resolve } from "node:path";

const here = dirname(fileURLToPath(import.meta.url));
const appCss = readFileSync(
  resolve(here, "..", "styles", "app.css"),
  "utf8",
);

function ruleBlock(selector) {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const pattern = new RegExp(`(^|\\s)${escaped}\\s*\\{([^}]*)\\}`, "m");
  const match = appCss.match(pattern);
  assert.ok(match, `expected CSS rule for ${selector} in app.css`);
  return match[2];
}

test(".recent-project-row declares user-select: none", () => {
  const body = ruleBlock(".recent-project-row");
  assert.match(
    body,
    /user-select\s*:\s*none\s*;/,
    "expected user-select: none on .recent-project-row "
      + "(see Issue #2746 — picker overlay Recent rows share the same "
      + "span-child pattern that would otherwise drag-select and swallow clicks)",
  );
});
