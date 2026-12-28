import { test } from "node:test";
import assert from "node:assert/strict";
import { phoneStorage } from "./phone-storage.mjs";
import { addComputer, endComputer, forgetComputer, loadComputers, noteComputer, placeOf, useComputer } from "../store.js";

const computer = (hostId, project, change = {}) => ({
  hostId, hostFingerprint: `print of ${hostId}`, project, deviceId: `${hostId}-${project}`, expiresAt: 1_000, hostName: hostId,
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
  await addComputer({ ...added, secret: "spent" });
  assert.deepEqual(await names(), [placeOf(old), placeOf(added)]);
  assert.deepEqual((await loadComputers()).find(({ hostId }) => hostId === "6th"), old);
  assert.ok(![...storage.kept.values()].some(value => "secret" in value), "the invitation is spent");
  // An earlier page opens the same version and goes on with the last one.
  assert.deepEqual(storage.kept.get("current"), added);
  assert.ok(storage.opened.every(([name, version]) => name === "gwt-mobile" && version === 1));
});

test("what an earlier page paired after that is the newer one", async () => {
  const storage = phone();
  await addComputer(computer("6th", "gwt", { label: "Office" }));
  const again = computer("6th", "gwt", { deviceId: "again", expiresAt: 2_000 });
  storage.kept.set("current", again);
  assert.deepEqual(await loadComputers(), [{ ...again, label: "Office" }]);
  await addComputer(computer("7th", "gwt"));
  assert.deepEqual((await loadComputers()).find(({ hostId }) => hostId === "6th").deviceId, "again");
});

test("removing or ending one leaves every other as it is", async () => {
  const storage = phone(["current", computer("6th", "gwt")]);
  await addComputer(computer("6th", "shop"));
  await addComputer(computer("7th", "gwt"));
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
  await addComputer(computer("6th", "gwt"));
  await addComputer(computer("7th", "gwt"));
  await noteComputer(computer("6th", "gwt"), { label: "Office" });
  assert.equal(storage.kept.get("current").hostId, "7th");
  assert.deepEqual((await loadComputers()).map(({ label }) => label).sort(), ["Office", undefined]);
});

test("a tab that knows less changes nothing of what another one did", async () => {
  const storage = phone();
  const known = computer("6th", "gwt");
  const find = async () => (await loadComputers())[0];
  await addComputer(known);
  await noteComputer(known, { label: "Office" });
  await useComputer(known, { lastUsedAt: 5 });
  assert.deepEqual(await find(), { ...known, label: "Office", lastUsedAt: 5 }, "the name stays when it is used");

  // Added again in another tab; this one learns that the first access is over.
  const again = computer("6th", "gwt", { deviceId: "again", expiresAt: 2_000 });
  await addComputer(again);
  await endComputer(known);
  await useComputer(known, { lastUsedAt: 6 });
  assert.deepEqual(await find(), again);
  assert.deepEqual(storage.kept.get("current"), again);

  // Taken away in another tab, while this one still connects.
  await forgetComputer(again);
  await useComputer(again, { lastUsedAt: 7 });
  await noteComputer(again, { label: "Lab" });
  assert.equal(storage.kept.size, 0);
});

test("computers are told apart by their keys", async () => {
  phone();
  await addComputer(computer("6th", "gwt", { label: "Office" }));
  await addComputer(computer("6th", "gwt", { hostFingerprint: "another", deviceId: "another" }));
  assert.equal((await loadComputers()).length, 2);
});
