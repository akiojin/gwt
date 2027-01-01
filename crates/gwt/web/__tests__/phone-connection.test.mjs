import { test } from "node:test";
import assert from "node:assert/strict";
import { parseHTML } from "linkedom";
import { createPhoneConnection } from "../phone-connection.js";
import { qrModules } from "../qr-code.js";

const LINK = { repository: null, github_problem: null, revocations_left: 0, last_failure: null };
const state = (change = {}) => ({
  available: true,
  enabled: true,
  page: "https://phone.example",
  pairing: { stage: "none" },
  devices: [],
  ...change,
  link: { ...LINK, ...change.link },
});
const soon = () => Math.floor(Date.now() / 1000) + 300;

function setUp(first, { project = "0123456789abcdef" } = {}) {
  const { document, window } = parseHTML("<html><body><main id=panel></main></body></html>");
  Object.assign(globalThis, { document, window, HTMLElement: window.HTMLElement, HTMLIFrameElement: window.HTMLIFrameElement ?? class {} });
  const asked = [];
  let next = first;
  let refusal = null;
  const timers = [];
  const waits = [];
  const page = Object.assign(new EventTarget(), {
    fetch: async (url, init) => {
      asked.push(JSON.parse(init.body));
      assert.equal(url, "/internal/mobile/panel");
      return refusal
        ? { ok: false, json: async () => ({ error: refusal }) }
        : { ok: true, json: async () => structuredClone(next) };
    },
    setTimeout: (act, wait) => {
      waits.push(wait);
      return timers.push(act);
    },
    document: Object.assign(new EventTarget(), { hidden: false }),
    clearTimeout: () => timers.splice(0),
    navigator: { clipboard: { writeText: async text => asked.push(text) } },
  });
  const container = document.getElementById("panel");
  const phone = createPhoneConnection({ window: page, project: () => project });
  let release;
  const settle = () => new Promise(resolve => setTimeout(resolve, 5));
  return {
    window,
    page,
    asked,
    timers,
    waits,
    container,
    open: async () => {
      release = phone.mount(container);
      await settle();
    },
    leave: () => release(),
    model: phone.model,
    settle,
    answer: value => (next = value),
    refuse: value => (refusal = value),
    press: async label => {
      const found = [...container.querySelectorAll("button")].find(node => node.textContent === label);
      assert.ok(found, `no “${label}” in: ${container.textContent}`);
      found.click();
      await settle();
    },
  };
}

test("starts turned off, and being off costs no request", async () => {
  const screen = setUp(state({ enabled: false }));
  await screen.open();
  assert.match(screen.container.textContent, /Off\./);
  assert.equal(screen.timers.length, 0);
  screen.answer(state());
  await screen.press("Turn on");
  assert.deepEqual(screen.asked, [{ action: "status" }, { action: "enable" }]);
  assert.match(screen.container.textContent, /None yet/);
});

test("says by itself why a phone could not connect, while somebody looks", async () => {
  const screen = setUp(state());
  await screen.open();
  assert.equal(screen.waits.at(-1), 5_000);
  screen.answer(state({ link: { last_failure: "no way (phone: IPv6; this computer: IPv4)" } }));
  screen.timers.at(-1)();
  await screen.settle();
  assert.match(screen.container.textContent, /did not work: no way \(phone: IPv6; this computer: IPv4\)\./);
  // Behind another window it asks nothing, and asks once on coming back.
  screen.page.document.hidden = true;
  screen.timers.at(-1)();
  await screen.settle();
  assert.equal(screen.timers.length, 0);
  const asked = screen.asked.length;
  screen.page.document.hidden = false;
  screen.page.document.dispatchEvent(new Event("visibilitychange"));
  await screen.settle();
  assert.equal(screen.asked.length, asked + 1);
});

test("uses one port only when asked, and says what is left to do", async () => {
  const screen = setUp(state());
  await screen.open();
  screen.answer(state({ link: { udp_port: 24817 } }));
  await screen.press("Use a fixed port");
  assert.deepEqual(screen.asked.at(-1), { action: "fixed_port", on: true });
  assert.match(screen.container.textContent, /forward UDP port 24817 to this computer/);
  await screen.press("Stop using it");
  assert.match(screen.container.textContent, /Remove it from your router too/);
  screen.answer(state());
  await screen.press("Stop using it");
  assert.deepEqual(screen.asked.at(-1), { action: "fixed_port", on: false });
});

test("says so where this gwt has no phone connection yet", async () => {
  const screen = setUp(state({ available: false, enabled: false }));
  await screen.open();
  assert.match(screen.container.textContent, /Not available/);
  assert.equal(screen.container.querySelectorAll("button").length, 0);
});

test("creates the repository only after the person agreed", async () => {
  const screen = setUp(state());
  await screen.open();
  screen.answer(state({ pairing: { stage: "ask_repository", name: "gwt-mobile-link" } }));
  await screen.press("Show QR code");
  assert.deepEqual(screen.asked.at(-1), { action: "pair", project: "0123456789abcdef", create_repository: false });
  assert.match(screen.container.textContent, /Only you can see it/);
  await screen.press("Create and continue");
  assert.equal(screen.asked.at(-1).create_repository, true);
});

test("shows the code, keeps it out of the text, and withdraws it when left", async () => {
  const code = `gwt1:${JSON.stringify(["owner/gwt-mobile-link", 1, 2, "key-of-the-phone"])}`;
  const screen = setUp(state({ pairing: { stage: "scan", code, expires_at: soon() } }));
  await screen.open();
  assert.ok(screen.container.querySelector("svg path"));
  assert.match(screen.container.textContent, /Expires in\s*[45]:\d\d/);
  assert.ok(!screen.container.innerHTML.includes("key-of-the-phone"));
  assert.ok(!JSON.stringify(screen.model.read()).includes("key-of-the-phone"));
  assert.equal(screen.timers.length, 1, "watches while the code is shown");
  await screen.press("Copy code");
  assert.equal(screen.asked.at(-1), code);
  screen.leave();
  assert.deepEqual(screen.asked.at(-1), { action: "cancel_pairing" });
});

test("asks before allowing a phone, with the number both screens show", async () => {
  const waiting = { stage: "waiting", request_id: "r1", name: "<b>My phone</b>", check_code: "012345", expires_at: soon() };
  const screen = setUp(state({ pairing: waiting }));
  await screen.open();
  assert.match(screen.container.textContent, /Allow “<b>My phone<\/b>”\?/);
  assert.match(screen.container.textContent, /012 345/);
  await screen.press("Allow");
  assert.deepEqual(screen.asked.at(-1), { action: "approve", request_id: "r1" });
});

test("withdraws the code when the tab is closed", async () => {
  const code = `gwt1:${JSON.stringify(["owner/gwt-mobile-link", 1, 2, "key"])}`;
  const screen = setUp(state({ pairing: { stage: "scan", code, expires_at: soon() } }));
  await screen.open();
  screen.page.dispatchEvent(new Event("pagehide"));
  assert.deepEqual(screen.asked.at(-1), { action: "cancel_pairing" });
});

test("says where to answer once the phone is being allowed", async () => {
  const waiting = { stage: "waiting", request_id: "r1", name: "iPhone", check_code: "012345", expires_at: soon() };
  const screen = setUp(state({ pairing: { ...waiting, asking: false, problem: "no display" } }));
  await screen.open();
  assert.equal(screen.container.querySelector("[role=alert]").textContent, "no display");
  screen.answer(state({ pairing: { ...waiting, asking: true, problem: null } }));
  await screen.press("Allow");
  assert.match(screen.container.textContent, /one more window.*Allow this phone.*taskbar/);
  assert.ok(![...screen.container.querySelectorAll("button")].some(node => node.textContent === "Allow"));
});

test("lists the phones while turned off, so that their access can be ended", async () => {
  const device = { device_id: "d1", name: "iPhone", project: "p", expires_at: soon(), revoked: false };
  const screen = setUp(state({ enabled: false, devices: [device] }));
  await screen.open();
  assert.match(screen.container.textContent, /Allowed phones \(1\)/);
  await screen.press("End access");
  await screen.press("End access");
  assert.deepEqual(screen.asked.at(-1), { action: "revoke", device_id: "d1" });
});

test("ends one phone's access after a second press", async () => {
  const device = { device_id: "d1", name: "iPhone", project: "p", expires_at: soon(), revoked: false };
  const screen = setUp(state({ devices: [device, { ...device, device_id: "d0", name: "Old one", revoked: true }] }));
  await screen.open();
  assert.match(screen.container.textContent, /Allowed phones \(1\)/);
  assert.ok(!screen.container.textContent.includes("Old one"));
  await screen.press("End access");
  assert.equal(screen.asked.length, 1);
  screen.answer(state({ link: { revocations_left: 1, keys_left: 1 } }));
  await screen.press("End access");
  assert.deepEqual(screen.asked.at(-1), { action: "revoke", device_id: "d1" });
  assert.match(screen.container.textContent, /still withdrawing its key/);
});

test("asks to look at GitHub for a key it refused to withdraw, until that is done", async () => {
  for (const enabled of [true, false]) {
    const screen = setUp(state({ enabled, link: { keys_unconfirmed: 1 } }));
    await screen.open();
    const text = () => screen.container.textContent;
    assert.match(text(), /GitHub refused to withdraw a key/);
    assert.equal([...screen.container.querySelectorAll("a")].find(link => link.textContent === "Open on GitHub").href,
      "https://github.com/settings/apps/authorizations");
    screen.answer(state({ enabled, link: { keys_unconfirmed: 0 } }));
    await screen.press("Done");
    assert.deepEqual(screen.asked.at(-1), { action: "keys_checked" });
    assert.ok(!text().includes("refused to withdraw"));
  }
});

test("removes the keys of all phones after a second press, also when only a resting one is left", async () => {
  const device = { device_id: "d1", name: "iPhone", project: "p", expires_at: soon(), revoked: false };
  const none = setUp(state());
  await none.open();
  assert.doesNotMatch(none.container.textContent, /Lost a phone/);
  for (const view of [{ devices: [device] }, { link: { keys_resting: 1 } }, { enabled: false, link: { keys_resting: 1 } }]) {
    const screen = setUp(state(view));
    await screen.open();
    assert.match(screen.container.textContent, view.devices ? /Its key, or one from a code that somebody saw, still works/ : /No phone is allowed here now, but a key still works/);
    assert.doesNotMatch(screen.container.textContent, /still withdrawing/);
    await screen.press("Remove all keys");
    assert.equal(screen.asked.length, 1);
    assert.match(screen.container.textContent, /each phone needs a new code on each of your computers/);
    screen.answer(state({ enabled: false, stopped: { unsaved: "removed_keys", cause: "No space left on device" } }));
    await screen.press("Remove all keys");
    assert.deepEqual(screen.asked.at(-1), { action: "remove_keys" });
    assert.match(screen.container.textContent, /Their keys still work at GitHub\..*press “Remove all keys” once more/);
  }
});

test("shows a key still to withdraw although no phone was ever allowed", async () => {
  const screen = setUp(state({ enabled: false, link: { revocations_left: 1, keys_left: 1 } }));
  await screen.open();
  assert.match(screen.container.textContent, /still withdrawing its key.*needs this computer’s own GitHub account/);
});

test("shows gwt's reason and keeps the last state when something fails", async () => {
  const screen = setUp(state({ link: { github_problem: "GitHub could not be reached" } }));
  await screen.open();
  assert.match(screen.container.textContent, /already connected keep working/);
  screen.refuse("mobile access is not enabled");
  await screen.press("Show QR code");
  assert.equal(screen.container.querySelector("[role=alert]").textContent, "mobile access is not enabled");
  assert.match(screen.container.textContent, /Add a phone/);
});

test("shows which phone is connected, and when the others last were", async () => {
  const now = Math.floor(Date.now() / 1000);
  const device = { device_id: "d1", name: "iPhone", project: "p", expires_at: soon(), revoked: false };
  const old = { ...device, device_id: "d2", name: "Old phone" };
  const quiet = { ...device, device_id: "d3", name: "New phone" };
  const presence = { d1: { connected: 1, last: now }, d2: { connected: 0, last: now - 3 * 86_400 } };
  const screen = setUp(state({ devices: [device, old, quiet], presence }));
  await screen.open();
  const line = name => [...screen.container.querySelectorAll(".settings-row")].find(row => row.textContent.includes(name)).textContent;
  assert.match(line("iPhone"), /Connected since \d+:\d\d [AP]M\. Access ends on/);
  assert.match(line("Old phone"), /Last connected \w+ \d+, \d{4}, \d+:\d\d [AP]M\. Access ends on/);
  assert.doesNotMatch(line("New phone"), /onnected/);
  // Turned off, the times stay.
  screen.answer(state({ enabled: false, devices: [old], presence }));
  screen.timers.at(-1)();
  await screen.settle();
  assert.match(line("Old phone"), /Last connected/);
});

// mobile-remote-access FR-060: the same phone, added twice.
test("tells two phones of one name apart, and ends the access of the one that was chosen", async () => {
  const now = Math.floor(Date.now() / 1000);
  const device = { name: "iPhone", project: "p", expires_at: soon(), revoked: false };
  const old = { ...device, device_id: "old", added_at: now - 5 * 86_400 }, used = { ...device, device_id: "used", added_at: now - 2 * 86_400 };
  const presence = { old: { connected: 0, last: now - 3 * 86_400 }, used: { connected: 1, last: now } };
  const screen = setUp(state({ devices: [old, used], presence }));
  await screen.open();
  const rows = () => [...screen.container.querySelectorAll(".settings-row")].filter(row => row.textContent.includes("iPhone"));
  assert.deepEqual(rows().map(row => Boolean(row.querySelector(".phone-now"))), [true, false], "the newest is first");
  for (const row of rows()) assert.match(row.textContent, /Added \w+ \d+, \d{4}, \d+:\d\d [AP]M\. /);
  assert.match(screen.container.textContent, /here once for each time you added it/);
  const names = rows().map(row => row.querySelector("button").getAttribute("aria-label"));
  assert.equal(new Set(names).size, 2);
  rows()[1].querySelector("button").click();
  await screen.settle();
  assert.match(rows()[1].textContent, /End the access of the iPhone you added on \w+ \d+/);
  assert.deepEqual(screen.asked.length, 1, "nothing ended yet");
  [...rows()[1].querySelectorAll("button")].at(-1).click();
  await screen.settle();
  assert.deepEqual(screen.asked.at(-1), { action: "revoke", device_id: "old" });
});

// mobile-remote-access AC-083
test("offers every project to a phone from before, in gwt's own window only", async () => {
  const old = { device_id: "old", name: "iPhone", expires_at: soon(), added_at: 1, revoked: false };
  const screen = setUp(state({ devices: [old, { ...old, device_id: "new", name: "iPad", all_projects: true }] }));
  await screen.open();
  const words = () => screen.container.textContent;
  assert.equal(words().split("One project only").length, 2, "only the one that has one");
  screen.answer(state({ devices: [old], widening: { device_id: "old", asking: true, problem: null } }));
  await screen.press("Allow all projects");
  assert.deepEqual(screen.asked.at(-1), { action: "allow_all_projects", device_id: "old" });
  assert.match(words(), /opened one more window on this computer.*Press Allow all projects in it/);
  assert.ok(![...screen.container.querySelectorAll("button")].some(button => button.textContent === "Allow all projects"), "asked once");
  assert.equal(screen.waits.at(-1), 1_000, "the answer shows soon");
  screen.answer(state({ devices: [old], widening: { device_id: "old", asking: false, problem: "no display" } }));
  screen.timers.at(-1)();
  await screen.settle();
  assert.match(words(), /no display/);
  screen.answer(state({ devices: [{ ...old, all_projects: true }] }));
  await screen.press("Allow all projects");
  assert.doesNotMatch(words(), /One project only/);

  // Turned off, gwt has no list that it could change.
  const off = setUp(state({ enabled: false, devices: [old] }));
  await off.open();
  assert.match(off.container.textContent, /Turn this on to allow it every project/);
});

test("asks GitHub again at a press, but not before the time GitHub set", async () => {
  const problem = { github_problem: "GitHub could not be reached" };
  const screen = setUp(state({ link: problem }));
  await screen.open();
  screen.answer(state({ link: { ...problem, looking_again: true } }));
  await screen.press("Try again now");
  assert.deepEqual(screen.asked.at(-1), { action: "look_again" });
  assert.equal(screen.waits.at(-1), 1_000, "the answer shows soon");
  assert.ok([...screen.container.querySelectorAll("button")].some(node => node.textContent === "Trying…"));
  screen.answer(state({ link: { github_problem: "GitHub asked gwt to wait 900 seconds", github_wait_until: soon() + 600 } }));
  screen.timers.at(-1)();
  await screen.settle();
  assert.match(screen.container.textContent, /gwt asks again at .*\d+:\d\d [AP]M\./);
  assert.doesNotMatch(screen.container.textContent, /Try again now|Trying/);
  screen.answer(state());
  screen.timers.at(-1)();
  await screen.settle();
  assert.equal(screen.container.querySelector(".phone-problem"), null);
});

test("says when a code can be shown again, and what is left of an ended access", async () => {
  const until = soon();
  const then = new Date(Math.ceil(until / 60) * 60_000);
  const day = date => date.toLocaleDateString("en-US", { year: "numeric", month: "short", day: "numeric" });
  const clock = then.toLocaleTimeString("en-US", { hour: "numeric", minute: "2-digit" });
  // Shortly before midnight the time is tomorrow's, and the day stands before it.
  const at = day(then) === day(new Date()) ? clock : `${day(then)}, ${clock}`;
  const text = () => screen.container.textContent;
  const has = label => [...screen.container.querySelectorAll("button")].some(node => node.textContent === label);
  const screen = setUp(state({ link: { pairing_wait_until: until } }));
  await screen.open();
  assert.ok(text().includes(`You can show a code at ${at}.`), text());
  assert.ok(!has("Show QR code"));

  screen.answer(state({ pairing: { stage: "failed", reason: "GitHub asked gwt to wait." }, link: { pairing_wait_until: until } }));
  screen.timers.pop()();
  await screen.settle();
  assert.ok(text().includes(`You can try again at ${at}.`), text());
  assert.ok(!has("Try again"));

  // Over, although nobody read a new answer: the time alone decides.
  screen.answer(state({ link: { pairing_wait_until: until - 400, revocations_left: 1, keys_left: 1, withdrawal_wait_until: until } }));
  screen.timers.pop()();
  await screen.settle();
  assert.ok(has("Show QR code"));
  assert.ok(text().includes(`still withdrawing its key at GitHub, and goes on at ${at}`), text());

  screen.answer(state({ link: { revocations_left: 1, keys_left: 0, withdrawal_wait_until: null } }));
  screen.timers.pop()();
  await screen.settle();
  assert.match(text(), /gwt still has to tidy up at GitHub and tries again by itself/);

  // Turned off, nothing goes on until somebody looks again.
  screen.answer(state({ enabled: false, devices: [{ device_id: "a", name: "Phone", project: "p", expires_at: until, revoked: true }],
    link: { revocations_left: 1, keys_left: 1, withdrawal_wait_until: until } }));
  screen.timers.pop()();
  await screen.settle();
  assert.ok(text().includes(`Open this again after ${at}`), text());
});

test("says why gwt cut every phone off, and offers to turn it on again", async () => {
  const screen = setUp(state());
  await screen.open();
  const cause = "No space left on device (os error 28)";
  screen.answer(state({ enabled: false, stopped: { unsaved: "ended_access", cause } }));
  await screen.press("Show QR code");
  const text = () => screen.container.textContent;
  assert.match(text(), /could not save that you ended a phone’s access/);
  assert.ok(text().includes(cause));
  assert.match(text(), /If you quit gwt before that, the phone is allowed again/);
  assert.doesNotMatch(text(), /Allowed phones|Off\./);
  screen.refuse("could not persist mobile device authorization: " + cause);
  await screen.press("Turn on again");
  assert.match(text(), /could not persist/);
  assert.ok(text().includes("Turn on again"), "it can be tried once more");
  screen.refuse(null);
  screen.answer(state({ stopped: null }));
  await screen.press("Turn on again");
  assert.deepEqual(screen.asked.at(-1), { action: "enable" });
  assert.match(text(), /Allowed phones/);
});

// mobile-remote-access FR-063
test("comes back after a restart, says why when it cannot, and can be kept off", async () => {
  const off = change => state({ enabled: false, ...change });
  const screen = setUp(off({ resuming: { problem: null, again: true } }));
  const text = () => screen.container.textContent;
  await screen.open();
  assert.match(text(), /Turning on again…/);
  screen.answer(off({ resuming: { problem: "Another gwt on this computer still uses the phone connection.", again: true } }));
  screen.timers.at(-1)();
  await screen.settle();
  assert.match(text(), /was on before gwt restarted, but it could not turn on again\.Another gwt/);
  screen.answer(off({ resuming: { problem: "Another gwt on this computer still uses the phone connection.", again: false } }));
  screen.timers.at(-1)();
  await screen.settle();
  assert.match(text(), /cannot connect until you turn it on again/);
  assert.equal(screen.timers.length, 0, "nothing more happens by itself");
  screen.answer(off({ unsaved_choice: "Read-only file system" }));
  await screen.press("Keep off");
  assert.deepEqual(screen.asked.at(-1), { action: "disable" });
  assert.match(text(), /may turn on again when gwt restarts\.Read-only file system/);
  screen.answer(state());
  await screen.press("Turn on");
  assert.match(text(), /On, also after gwt restarts or updates, until you turn it off\./);
  assert.equal(screen.container.querySelector("[role=alert]"), null);
});

test("draws codes of the known size and refuses a text that does not fit", () => {
  // 230 characters: version 9 (53 modules a side) at level L.
  const rows = qrModules("x".repeat(230));
  assert.equal(rows.length, 53);
  const finder = [0, 1, 2, 3, 4, 5, 6].map(x => rows[3][x]);
  assert.deepEqual(finder, [true, false, true, true, true, false, true]);
  assert.throws(() => qrModules("x".repeat(900)), RangeError);
});
