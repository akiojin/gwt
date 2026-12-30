import { test } from "node:test";
import assert from "node:assert/strict";
import { placeOf } from "../store.js";
import { Losses, Together } from "../together.js";

const settle = () => new Promise(resolve => setImmediate(resolve));
/// No test waits for real time.
const clock = t => {
  t.mock.timers.enable({ apis: ["setTimeout", "Date"], now: 1_000_000 });
  return async seconds => {
    await settle();
    t.mock.timers.tick(seconds * 1_000);
    await settle();
  };
};
const computer = (hostId, lastUsedAt = 0) => ({ hostId, hostFingerprint: hostId, project: "gwt", lastUsedAt });

/// `tries` holds every connection that was asked for: the test says what comes
/// of it.
function open(computers) {
  const tries = [], ended = [], failed = [];
  const together = new Together({
    connect: (computer, { signal, onStage }) => new Promise((resolve, reject) => {
      signal.addEventListener("abort", () => reject(new Error("aborted")));
      const connection = { of: computer.hostId, close: () => ended.push(computer.hostId) };
      tries.push({ of: computer.hostId, signal, onStage, answer: () => resolve({ connection }), refuse: () => reject(new Error("no answer")) });
    }),
    link: computer => ({ computer, place: placeOf(computer) }),
    start: (link, connection) => (link.connection = connection),
    end: link => {
      link.connection?.close();
      link.connection = null;
    },
    failed: ({ computer }) => failed.push(computer.hostId),
    changed() {},
    computers: () => computers,
  });
  const names = () => tries.map(({ of }) => of);
  const get = hostId => together.get(placeOf(computer(hostId)));
  const lose = hostId => {
    const link = get(hostId);
    link.connection = null;
    together.lost(link);
  };
  return { together, tries, ended, failed, names, get, lose };
}

// mobile-remote-access FR-045, AC-045
test("the four computers used last are connected, and one that fails makes room", async () => {
  const { together, tries, failed, names, get } = open([1, 2, 3, 4, 5, 6].map(day => computer(`pc${day}`, day)));
  together.look();
  assert.deepEqual(names(), ["pc6", "pc5", "pc4", "pc3"]);
  tries[0].answer();
  tries[1].refuse();
  await settle();
  assert.equal(get("pc6").connection.of, "pc6");
  assert.deepEqual(names().slice(4), ["pc2"]);
  assert.deepEqual(failed, ["pc5"]);
  tries[4].refuse();
  await settle();
  tries[5].refuse();
  await settle();
  together.look();
  assert.equal(tries.length, 6, "a computer that did not answer is left alone for a while");
});

test("they end soon after the person looks elsewhere, and not when they are back at once", async t => {
  const pass = clock(t);
  const { together, tries, ended, names, get } = open([computer("6th", 2), computer("7th", 1)]);
  together.look();
  tries[0].answer();
  await settle();
  together.rest();
  await pass(5);
  together.look();
  await pass(31);
  assert.deepEqual(ended, []);
  assert.equal(tries.length, 2, "nothing is asked for again");
  together.rest();
  await pass(31);
  assert.deepEqual(ended, ["6th"]);
  assert.equal(tries[1].signal.aborted, true, "one on its way is given up");
  assert.equal(get("7th"), undefined);
  together.look();
  assert.deepEqual(names().slice(2), ["6th", "7th"], "neither did anything wrong");
});

test("an answer that is on its way gets through before its connection ends", async () => {
  const { together, tries, ended, get } = open([computer("6th", 2), computer("7th", 1)]);
  together.look();
  for (const each of tries) each.answer();
  await settle();
  const asks = (get("6th").asks = { waiting: new Set([1]) });
  together.close();
  assert.deepEqual(ended, ["7th"]);
  asks.waiting.clear();
  asks.onIdle();
  assert.deepEqual(ended, ["7th", "6th"]);
});

test("the one the person opens goes on, connected or on its way", async () => {
  const { together, tries, ended, get } = open([computer("6th", 2), computer("7th", 1)]);
  together.look();
  tries[0].answer();
  await settle();
  const [there, coming] = ["6th", "7th"].map(get);
  assert.equal(together.take(there.place), there);
  assert.equal(together.take(coming.place), coming);
  together.close();
  tries[1].answer();
  const { connection } = await coming.ready;
  await settle();
  assert.equal(connection.of, "7th");
  assert.equal(coming.connection, undefined, "whoever took it lets it work");
  assert.deepEqual(ended, []);

  there.computer = computer("6th", 3);
  together.keep(there);
  together.look();
  assert.equal(get("6th"), there);
  assert.deepEqual(tries.slice(2).map(({ of }) => of), ["7th"], "it is not connected twice");
});

test("a lost connection is made anew with the same screens, but not again and again", async t => {
  const pass = clock(t);
  const { together, tries, lose, get } = open([computer("6th")]);
  together.look();
  tries[0].answer();
  await pass(61);
  const link = get("6th");
  lose("6th");
  assert.equal(tries.length, 2);
  tries[1].answer();
  await settle();
  assert.equal(get("6th"), link);
  lose("6th");
  assert.equal(tries.length, 2, "it broke at once");
  await pass(61);
  assert.equal(tries.length, 3);
  together.rest();
  tries[2].answer();
  await settle();
  lose("6th");
  assert.equal(get("6th"), undefined, "nobody looks");
});

test("a computer that does not answer is asked less and less often while the person looks", async t => {
  const pass = clock(t);
  const { together, tries, names } = open([computer("6th")]);
  together.look();
  tries[0].refuse();
  await pass(55);
  assert.equal(tries.length, 1);
  await pass(10);
  assert.equal(tries.length, 2);
  tries[1].refuse();
  await pass(110);
  assert.equal(tries.length, 2, "twice as long");
  await pass(15);
  assert.deepEqual(names(), ["6th", "6th", "6th"]);
  tries[2].refuse();
  await settle();
  together.close();
  await pass(2_000);
  assert.equal(tries.length, 3, "nobody looks");
});

test("many computers that do not answer are each left alone longer and longer", async t => {
  const pass = clock(t);
  const { together, tries, names } = open(Array.from({ length: 10 }, (_, day) => computer(`pc${day}`, day)));
  together.look();
  let answered = 0;
  const refuse = async () => {
    for (; answered < tries.length; await settle()) tries[answered++].refuse();
  };
  for (let second = 0; second < 3_600; second += 20) {
    await refuse();
    await pass(20);
  }
  const each = names().filter(name => name === "pc0").length;
  assert.ok(each >= 5 && each <= 7, `${each} times in an hour`);
  assert.ok(tries.length <= 70, `${tries.length} in all`);

  await refuse();
  await pass(61);
  await refuse();
  together.rest();
  await pass(61);
  const before = tries.length;
  together.look();
  await refuse();
  assert.equal(tries.length, before + 10, "looking again is a reason to ask again");
});

// mobile-remote-access FR-042
test("one that is lost again and again waits longer each time, and one that stayed starts anew", () => {
  const losses = new Losses();
  const pauses = (place, ...lasted) => lasted.map(ms => losses.pauseAfter(place, ms) / 1_000);
  assert.deepEqual(pauses("a", 0, 100, 0, 59_999, 0, 0, 0, 0), [0, 0, 2, 5, 15, 30, 60, 60]);
  assert.deepEqual(pauses("b", 0, 0), [0, 0], "nothing of one counts for another");
  assert.deepEqual(pauses("a", 60_000, 0, 0), [0, 0, 2]);
});
