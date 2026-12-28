import { test } from "node:test";
import assert from "node:assert/strict";
import { phoneStorage } from "./phone-storage.mjs";
import { endComputer, forgetComputer, loadComputers, nameComputer, placeOf, saveComputer } from "../store.js";

const computer = (hostId, project, change = {}) => ({
  hostId, project, deviceId: `${hostId}-${project}`, expiresAt: 1_000, hostName: hostId,
  mailbox: { token: `token of ${hostId} ${project}` }, key: { privateKey: `key of ${hostId} ${project}` }, ...change,
});
const phone = (...entries) => {
  const storage = phoneStorage(entries);
  globalThis.indexedDB = storage.indexedDB;
  return storage;
};
const names = async () => (await loadComputers()).map(placeOf).sort();

// mobile-remote-access FR-043, AC-043
test("the computer an earlier page kept stays when another one is added", async () => {
  const old = computer("6th", "gwt");
  const storage = phone(["current", old]);
  assert.deepEqual(await loadComputers(), [old]);
  const added = computer("7th", "gwt");
  await saveComputer({ ...added, secret: "spent" });
  assert.deepEqual(await names(), [placeOf(old), placeOf(added)]);
  assert.deepEqual((await loadComputers()).find(({ hostId }) => hostId === "6th"), old);
  assert.ok(![...storage.kept.values()].some(value => "secret" in value), "the invitation is spent");
  // An earlier page opens the same version and goes on with the last one.
  assert.deepEqual(storage.kept.get("current"), added);
  assert.ok(storage.opened.every(([name, version]) => name === "gwt-mobile" && version === 1));
});

test("what an earlier page paired after that is the newer one", async () => {
  const storage = phone();
  await saveComputer(computer("6th", "gwt", { label: "Office" }));
  const again = computer("6th", "gwt", { deviceId: "again", expiresAt: 2_000 });
  storage.kept.set("current", again);
  assert.deepEqual(await loadComputers(), [{ ...again, label: "Office" }]);
  await saveComputer(computer("7th", "gwt"));
  assert.deepEqual((await loadComputers()).find(({ hostId }) => hostId === "6th").deviceId, "again");
});

test("removing or ending one leaves every other as it is", async () => {
  const storage = phone(["current", computer("6th", "gwt")]);
  await saveComputer(computer("6th", "shop"));
  await saveComputer(computer("7th", "gwt"));
  await forgetComputer(computer("6th", "gwt"));
  assert.deepEqual(await names(), [placeOf(computer("6th", "shop")), placeOf(computer("7th", "gwt"))]);
  await endComputer(computer("7th", "gwt"));
  const ended = (await loadComputers()).find(({ hostId }) => hostId === "7th");
  assert.equal(ended.ended, true);
  assert.ok(!("key" in ended) && !("mailbox" in ended), "nothing that opens a door is left");
  assert.equal(storage.kept.has("current"), false, "an earlier page does not try it either");
  assert.deepEqual((await loadComputers()).find(({ project }) => project === "shop"), computer("6th", "shop"));
});

test("a name of the person's own changes only that", async () => {
  const storage = phone();
  await saveComputer(computer("6th", "gwt"));
  await saveComputer(computer("7th", "gwt"));
  await nameComputer(computer("6th", "gwt", { label: "Office" }));
  assert.equal(storage.kept.get("current").hostId, "7th");
  assert.deepEqual((await loadComputers()).map(({ label }) => label).sort(), ["Office", undefined]);
});
