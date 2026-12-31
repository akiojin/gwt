import assert from "node:assert/strict";
import test from "node:test";
import { createWords } from "../say.js";

const ja = createWords({ lang: "ja", words: {
  "Save": "保存",
  "Open {0}": "{0}を開く",
  "{0} of {1} done": "{1}件のうち{0}件が完了",
  "Theme##screen": "画面の色",
  "Theme": "テーマ",
}, sent: {
  "{0} waits: {1}": "{0}は待っています: {1!}",
  "Task {0} waits: {1}": "タスク{0}は待っています: {1!}",
  "It stopped: {0}.": "止まりました: {0!}。",
  "{0} days": "{0}日",
  "gwt could not reach GitHub.": "GitHubに接続できませんでした。",
  "Try again.": "もう一度試してください。",
  "The usage limit of {0} is reached.": "{0}の使用量が上限に達しました。",
  "{0}: {1}": "{0}：{1}",
} });
const en = createWords();

test("a sentence of the page is shown in its language, and in English without one", () => {
  const name = "Save", { say } = ja;
  assert.equal(say`Save`, "保存");
  assert.equal(say`Open ${name}`, "Saveを開く", "what a person named stays as they wrote it");
  assert.equal(say`${3} of ${5} done`, "5件のうち3件が完了");
  assert.equal(say`Not translated ${1}`, "Not translated 1");
  assert.equal(en.say`Open ${name}`, "Open Save");
  assert.equal(en.lang, "en");
});

test("one English word can have two meanings", () => {
  assert.equal(ja.say`Theme`, "テーマ");
  assert.equal(ja.say`Theme##screen`, "画面の色");
  assert.equal(en.say`Theme##screen`, "Theme");
});

test("an element inside a sentence makes it a list of children", () => {
  const link = { type: "a" };
  assert.deepEqual(ja.say`Open ${link}`, [link, "を開く"]);
  assert.deepEqual(en.say`Open ${link}`, ["Open ", link]);
});

test("a sentence that gwt sent is found by its form", () => {
  const { said } = ja;
  assert.equal(said("The usage limit of Claude Code is reached."), "Claude Codeの使用量が上限に達しました。");
  assert.equal(said("Task 5 waits: gwt could not reach GitHub."), "タスク5は待っています: GitHubに接続できませんでした。");
  assert.equal(said("gwt could not reach GitHub. Try again."), "GitHubに接続できませんでした。もう一度試してください。");
  assert.equal(said("gwt could not reach GitHub. fatal: no route"), "GitHubに接続できませんでした。 fatal: no route");
});

test("the last value of a sentence does not take the sentences after it", () => {
  assert.equal(ja.said("It stopped: no route. Try again."), "止まりました: no route。もう一度試してください。");
  assert.equal(ja.said("It stopped: no route. See the log."), "止まりました: no route. See the log。");
});

test("a short sentence fits only numbers", () => {
  assert.equal(ja.said("3 days"), "3日");
  assert.equal(ja.said("Two sunny days"), "Two sunny days");
});

test("what gwt does not know stays as it came", () => {
  // "Open {0}" is a sentence of the page, and never what gwt sent.
  for (const text of ["fatal: no route", "Open the door first", "note: this fits a form that is nearly all slots", "", null, undefined, 3]) {
    assert.equal(ja.said(text), text);
    assert.equal(en.said(text), text);
  }
});
