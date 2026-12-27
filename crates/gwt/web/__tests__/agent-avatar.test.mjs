/* Issue #7635 (SPEC #7007 T-017) — the one avatar part every Agent display
 * uses. A member without an avatar, or with one this build cannot draw,
 * shows its initial so the display never breaks (AC-1 / AC-4).
 */
import { test } from "node:test";
import assert from "node:assert/strict";

import { agentAvatar } from "../agent-avatar.js";

test("a preset draws its glyph and anything else draws the initial", () => {
  assert.deepEqual(agentAvatar({ name: "Birch", avatar: { kind: "preset", preset_id: "cat" } }),
    { kind: "preset", presetId: "cat", glyph: "🐱", label: "Cat" });
  for (const member of [{ name: "Birch" }, { name: "Birch", avatar: null }, { name: "Birch", avatar: { kind: "default" } },
    { name: "Birch", avatar: { kind: "preset", preset_id: "unicorn" } }, { name: "Birch", avatar: { kind: "upload" } }]) {
    assert.deepEqual(agentAvatar(member), { kind: "default", presetId: null, glyph: "B", label: "Initial" });
  }
  assert.equal(agentAvatar({ name: "" }).glyph, "?");
  assert.equal(agentAvatar({ name: "notes" }).glyph, "N", "as the project's own mark");
  assert.equal(agentAvatar(null).glyph, "?");
  assert.equal(agentAvatar({ name: "小田 洋平" }).glyph, "小");
});

const PNG = "data:image/png;base64,iVBORw0KGgo=";

test("an uploaded image is drawn, and a malformed one falls back to the initial", () => {
  assert.deepEqual(agentAvatar({ name: "Birch", avatar: { kind: "upload", image: PNG } }),
    { kind: "upload", presetId: null, glyph: "B", imageUrl: PNG, label: "Uploaded image" });
  for (const image of [undefined, "", "https://example.com/a.png", "data:image/jpeg;base64,AAAA"]) {
    assert.equal(agentAvatar({ name: "Birch", avatar: { kind: "upload", image } }).kind, "default");
  }
});
