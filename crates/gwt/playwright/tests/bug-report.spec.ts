// SPEC bug-report-sheet: a person reads every character that will be public,
// and nothing leaves before the press. No request here reaches GitHub: the
// project socket is a fixture.
import { test, expect } from "@playwright/test";
import { APP_PROJECT_KEY, APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";

type Message = Record<string, any>;

const REPORT_ID = "67e44d8a-7903-4457-9e2d-517000000001";
const at = "2026-12-23T01:00:00Z";
const upstream = (number: number) => ({ issue_number: number, issue_url: `https://github.com/akiojin/gwt/issues/${number}` });
const none = { issue_number: null, issue_url: null };

function publicText(text: string, error: string) {
  const what = text.trim().replaceAll("Report Fixture", "[REDACTED PROJECT]");
  return {
    report_id: REPORT_ID, title: what.split("\n")[0].slice(0, 99), what, error, gwt_version: "9.61.0", os: "macos-aarch64",
    body: `<!-- gwt-feedback:${REPORT_ID} -->\n\n## What happened\n\n\`\`\`text\n${what}\n\`\`\`\n\n## Error recorded by gwt\n\n\`\`\`text\n${error}\n\`\`\`\n`,
    digest: `digest-${what.length}`, removed: what === text.trim() ? [] : ["project and repository identifiers"],
    masked_percent: 12, unreadable: false,
  };
}

async function openSheet(page: any, theme: string) {
  const errors: string[] = [];
  page.on("console", (message: any) => { if (message.type() === "error") errors.push(message.text()); });
  page.on("pageerror", (error: Error) => errors.push(error.message));
  await page.addInitScript((value: string) => localStorage.setItem("gwt:ui:theme", value), theme);
  await installEmbeddedRoutes(page);
  const requests: Message[] = [];
  let reports: Message[] = [
    { id: "11111111-0000-4000-8000-000000000001", title: "The board does not scroll after a reply", created_at: at, author: "user", state: "uncertain", reason: "The connection ended before GitHub answered.", ...none },
    { id: "11111111-0000-4000-8000-000000000002", title: "gwt automatic feedback: verify_run", created_at: at, author: "automatic", state: "sent", reason: null, ...upstream(9102) },
  ];
  const answer = (message: Message): Message => {
    switch (message.action) {
      case "open": return { result: "opened", automatic: true, reports, last_error: { record_id: "e1", message: "openpty: Device not configured", recorded_at: at } };
      case "preview": return { result: "preview", changed: false, text: publicText(message.draft.text, "openpty: Device not configured") };
      case "send":
        reports = [{ id: REPORT_ID, title: "The list stays empty", created_at: at, author: "user", state: "sent", reason: null, ...upstream(9120) }, ...reports];
        return { result: "finished", report_id: REPORT_ID, reports };
      case "check":
        reports = reports.map(report => report.id === message.report_id ? { ...report, state: "sent", reason: null, ...upstream(9119) } : report);
        return { result: "finished", report_id: message.report_id, reports };
      case "follow":
        reports = reports.map(report => report.id === message.report_id
          ? { ...report, outcome: { stage: "released", owner: 9110, version: "9.62.0", checked_at: new Date().toISOString(), installed: false } } : report);
        return { result: "finished", report_id: message.report_id, reports };
      default: return { result: "failed", reason: `unexpected ${message.action}` };
    }
  };
  await page.routeWebSocket(/\/ws(?:\?|$)/, (socket: any) => {
    if (!new URL(socket.url()).searchParams.has("repo_hash")) return;
    const send = (event: Message) => socket.send(JSON.stringify(event));
    socket.onMessage((raw: unknown) => {
      const message = typeof raw === "string" ? JSON.parse(raw) : {};
      if (message.kind !== "bug_report") return;
      requests.push(message);
      send({ kind: "bug_report", request_id: message.request_id, ...answer(message) });
    });
    send({ kind: "workspace_state", workspace: {
      app_version: "9.61.0",
      tabs: [{ id: "tab-1", title: "Report Fixture", project_key: APP_PROJECT_KEY, project_root: "/fixture", kind: "git",
        workspace: { viewport: { x: 0, y: 0, zoom: 1 }, windows: [] } }],
      active_tab_id: "tab-1", recent_projects: [],
    } });
  });
  await page.goto(APP_URL);
  await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
  await page.locator('[data-destination="bug"]').click();
  const sheet = page.getByRole("dialog", { name: "Report a gwt bug" });
  await expect(sheet.getByLabel("What happened")).toBeFocused();
  return { errors, sheet, asked: (action: string) => requests.filter(message => message.action === action) };
}

test("the public text is shown in full, fits every width, and leaves only on the press", async ({ page }, info) => {
  const theme = info.project.name.includes("light") ? "light" : "dark";
  const { errors, sheet, asked } = await openSheet(page, theme);
  const send = sheet.getByRole("button", { name: "Send this report" });
  await expect(send).toBeDisabled();
  // SPEC gwt-feedback-reporting-path AC-28: a long report keeps the buttons in view.
  const text = `The list of Report Fixture stays empty after I add a card\n${"I added three cards and reloaded the page. ".repeat(120)}`;
  await sheet.getByLabel("What happened").fill(text);
  await expect(send).toBeEnabled();
  await sheet.getByText("Show the exact text").click();
  const expected = publicText(text, "openpty: Device not configured");
  expect(await sheet.locator(".bug-report__exact").evaluate((node: HTMLElement) => node.textContent)).toBe(`${expected.title}\n\n${expected.body}`);
  await expect(sheet.locator("[data-bug-removed]")).toContainText("project and repository identifiers");

  for (const [width, height] of [[1440, 1000], [1366, 768], [1024, 900], [390, 844], [360, 800]]) {
    await page.setViewportSize({ width, height });
    await expect(send).toBeInViewport({ ratio: 1 });
    await expect(sheet.getByRole("button", { name: "Cancel" })).toBeInViewport({ ratio: 1 });
    const overflow = await sheet.evaluate((node: HTMLElement) => {
      const body = node.querySelector(".bug-report__body")!;
      return Math.max(node.scrollWidth - node.clientWidth, body.scrollWidth - body.clientWidth, document.documentElement.scrollWidth - window.innerWidth);
    });
    expect(overflow, `nothing scrolls sideways at ${width}px`).toBeLessThanOrEqual(0);
    await sheet.locator(".bug-report__body").evaluate((node: HTMLElement) => { node.scrollTop = 0; });
    const path = info.outputPath(`bug-report-${width}.png`);
    await page.screenshot({ path });
    await info.attach(`bug-report-${width}`, { path, contentType: "image/png" });
  }

  expect(asked("send")).toEqual([]);
  await send.click();
  await expect(sheet.locator("[data-bug-notice]")).toHaveText("Sent as #9120. Thank you.");
  expect(asked("send")).toHaveLength(1);
  expect(asked("send")[0].digest).toBe(expected.digest);
  expect(errors).toEqual([]);
});

test("the history separates automatic reports and checks an unknown arrival", async ({ page }, info) => {
  const theme = info.project.name.includes("light") ? "light" : "dark";
  const { errors, sheet, asked } = await openSheet(page, theme);
  await sheet.getByRole("button", { name: /^History/ }).click();
  await expect(sheet.locator(".bug-report__tag")).toHaveText(["You", "Automatic"]);
  await expect(sheet.locator(".bug-report__automatic")).toContainText("without asking you");
  for (const [width, height] of [[1440, 1000], [390, 844]]) {
    await page.setViewportSize({ width, height });
    const path = info.outputPath(`bug-report-history-${width}.png`);
    await page.screenshot({ path });
    await info.attach(`bug-report-history-${width}`, { path, contentType: "image/png" });
  }
  await sheet.getByRole("button", { name: "Check whether it arrived" }).click();
  await expect(sheet.locator("[data-bug-notice]")).toHaveText("The report arrived as #9119.");
  // FR-017 (AC-16): what became of a report that arrived.
  expect(asked("follow")).toEqual([]);
  const automatic = sheet.locator('[data-report="11111111-0000-4000-8000-000000000002"]');
  await automatic.locator("[data-bug-follow]").click();
  await expect(automatic.locator("[data-bug-outcome]")).toContainText("gwt 9.62.0 has a change for it. Update gwt to get it.");
  for (const [width, height] of [[1440, 1000], [390, 844]]) {
    await page.setViewportSize({ width, height });
    expect(await sheet.evaluate((node: HTMLElement) => node.scrollWidth <= node.clientWidth)).toBe(true);
    const path = info.outputPath(`bug-report-outcome-${width}.png`);
    await page.screenshot({ path });
    await info.attach(`bug-report-outcome-${width}`, { path, contentType: "image/png" });
  }
  await page.keyboard.press("Escape");
  await expect(sheet).toHaveCount(0);
  expect(asked("send")).toEqual([]);
  expect(errors).toEqual([]);
});
