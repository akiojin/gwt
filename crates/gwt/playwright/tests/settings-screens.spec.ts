/* SPEC settings-and-profiles FR-024..FR-032, profile-window FR-024..FR-029 and
 * always-on-performance-measurement FR-023: the machine settings at every
 * width, with the embedded frontend and a stub backend. */
import { expect, test } from "@playwright/test";
import { APP_URL, installEmbeddedRoutes } from "./_helpers/embedded-frontend";
import { chooseInNavigation } from "./_helpers/navigation";
import { openSettingsTab } from "./_helpers/settings";

const WIDTHS = [[1440, 1000], [1024, 900], [390, 844], [360, 800]] as const;
const SECRET = "fixture-value-nobody-may-see";

test.describe("Machine settings", () => {
  test.use({ viewport: { width: 1440, height: 1000 } });
  let errors: string[] = [];

  test.beforeEach(async ({ page }, info) => {
    errors = [];
    page.on("pageerror", error => errors.push(String(error)));
    page.on("console", message => { if (message.type() === "error") errors.push(message.text()); });
    const theme = info.project.name.includes("light") ? "light" : "dark";
    await installEmbeddedRoutes(page);
    await page.addInitScript(({ theme, secret }) => {
      localStorage.setItem("gwt:ui:theme", theme);
      const sent: any[] = [];
      (window as any).__settingsSent = sent;
      const machine: any = { settings_directory: "~/.gwt", projects_folder: "/home/dev/Workspace", projects_folder_chosen: false, terminal_shell: null,
        terminal_shells: ["/bin/zsh", "/opt/homebrew/bin/fish"], measurement_enabled: true, measurement_retention_days: 30,
        worker_count: 3, lower_when_busy: true, worktree_cleanup: "off", earlier_personalities: [{ name: "Ren", text: "Writes tests first." }] };
      let notifications: any = { decision: true, report: true, info: true, sound: true,
        quiet_hours: { enabled: false, start: "22:00", end: "07:00" } };
      const profiles = [
        { name: "default", description: "", env_vars: [], disabled_env: [], is_default: true, is_active: true, assigned_project_count: 0 },
        { name: "review", description: "For reviews", env_vars: [{ key: "SERVICE_TOKEN", value: secret }], disabled_env: ["HTTP_PROXY"],
          is_default: false, is_active: false, assigned_project_count: 3, assigned_projects: ["Atelier", "Settings Fixture"] },
      ];
      const workspace = { kind: "workspace_state", workspace: {
        app_version: "playwright", active_tab_id: "tab-1", recent_projects: [],
        tabs: [{ id: "tab-1", title: "Settings Fixture", project_root: "/fixture", kind: "git", workspace: {
          viewport: { x: 0, y: 0, zoom: 1 },
          windows: [{ id: "settings-fixture", title: "Settings", preset: "settings", status: "running", persist: true,
            z_index: 1, geometry: { x: 40, y: 40, width: 900, height: 760 } }],
        } }],
      } };
      let chosen: string[] | null = null;
      let baseBranch: string | null = null;
      const tools = [["claude", "Claude Code"], ["codex", "Codex"]];
      const entry = (id: string) => ({ environment_id: id, tool: id, tool_name: tools.find(tool => tool[0] === id)![1],
        name: `${tools.find(tool => tool[0] === id)![1]} 1` });
      const environments = () => ({ kind: "execution_environments", view: {
        model_choices: {}, active_sessions: [], pool_providers: [],
        accounts: tools.map(([id, name]) => ({ id, tool: id, tool_name: name, name: `${name} 1`, sign_in: "signed_in" })),
        environments: tools.map(([id, name]) => ({ id, name: `${name} 1`, account_id: id, account_name: `${name} 1`,
          kind: "set", via_tool: id, via_tool_name: name, tool_installed: true, runtime: {}, projects: [] })),
        pm: { saved: true, entries: ["claude", "codex"].map(entry) },
        project: { project_root: "/fixture", saved: true, docker_services: [], entries: (chosen || ["claude", "codex"]).map(entry),
          same: !chosen, accounts: chosen || ["claude", "codex"], takes_later: !chosen },
      } });
      const developer: any = { enabled: false, capture_next_start: null, capture: null, recorded: 0,
        losses: { thinned: 0, busy: 0, log: { overflowed: 0, write_failed: 0 } }, kept_one_in: 1, cpu_percent_limit: 1 };
      const team: any = { repository: "octo/app", visibility: "PUBLIC", board_shared: true, share_progress: false,
        questions_stopped: false, reply_limit: 6, questions: [
          { id: "q1", issue: 7, from: "mio", to: "octo", to_this_person: true, asked_at: "2026-12-25T01:00:00Z",
            text: "Which port does the relay use, and may the phone page open a second connection while the first one closes?",
            replies: [], agent_replies_left: 6, waits_for_this_side: true, spent: { new: 3400, cached: 212000 } },
          { id: "q2", issue: 9, from: null, to: "sota", to_this_person: false, asked_at: "2026-12-25T01:02:00Z",
            text: "Does the guide say which port to open?",
            replies: [{ id: "q2-1", from: "sota", by_person: false, at: "2026-12-25T01:06:00Z", text: "Yes, in the setup guide.\nIt is the one in the example." },
              { id: "q2-2", from: null, by_person: false, at: "2026-12-25T01:08:00Z", text: "Is it the same on Windows?" }],
            agent_replies_left: 4, waits_for_this_side: false },
        ], people: [{ account: "mio", talk: "asked" }, { account: "sota", talk: "not_agreed" }],
        direct: { people: [], own: [{ id: "c3", name: "a Windows PC", number: "31027 75590 84416 20093", connected: false, unused: false, clocks_differ: false }] }, record: [
          { at: "2026-12-25T01:10:00Z", act: "answered", role: "pm", with: "mio", issue: 7, question: "q1", post: "r1", spent: { new: 3400, cached: 212000 } },
          { at: "2026-12-25T01:00:00Z", act: "offered", role: "pm", by: "mio", with: "octo", issue: 9 },
        ] };
      const people = { schema_version: 1, not_fresh: [], work: [
        { issue: 7, title: "Keep the relay open while the network changes", person: "mio", machine: "mio-mac", this_machine: false,
          work: { state: "working", tool: "claude-code", branch: "work/issue-7-keep-the-relay-open", pull_request: 12 },
          renewed_at: "2026-12-25T01:20:00Z", claimed_until: "2026-12-25T01:50:00Z" },
        { issue: 8, title: "Sign in again", person: "octo", machine: "desk", this_machine: true, work: null,
          renewed_at: "2026-12-25T01:21:00Z", claimed_until: "2026-12-25T01:51:00Z" },
      ], hand_overs: [{ issue: 9, title: "Write the guide", from: "mio", from_this_machine: false, to: "octo", branch: "work/issue-9",
        offered_at: "2026-12-25T01:00:00Z", reserved_until: "2026-12-26T01:00:00Z", declined: false }] };
      const computers: any = { address: null, this_computer: "desk", computers: [], unreadable: [], waiting: 0, last_success: null, last_error: null };
      const standing = (scope: string, items: any[]) => ({ scope, items });
      const said = (id: string, text: string, more = {}) => ({ id, text, added_at: "2026-12-25T01:00:00Z", in_settings: false, ...more });
      const instructions: any = [
        standing("every_project", [said("s1", "Report in Japanese.", { in_settings: true }),
          said("r1", "Anything that costs money, is published or cannot be undone", { rule: "ask_first" }),
          said("r2", "Close a pull request that somebody else opened", { rule: "never", stops: [{ operation: "pr.close", words: "close a pull request" }] }),
          said("r3", "Everything else", { rule: "go_ahead", in_settings: true })]),
        standing("overall_pm", [said("s2", "Ask before anything that costs money, and say how much it is and what it is for.")]),
        standing("project", [said("s3", "Start the tasks of the release first.", { issues: [7] })]),
      ];
      const containers: any = [
        { folder: "/fixture", branch: "develop", service: "db", state: "stopped", agents: [] },
        { folder: "/fixture/work/issue-7", branch: "work/issue-7-keep-the-relay-open", service: "app", state: "running", agents: ["Claude Code"] },
      ];
      const sharing: any = { enabled: false, category: "General", repository: "octo/app", url: "https://github.com/octo/app/discussions",
        visibility: "PUBLIC", unsent: 0, refused: 0 };
      const messagePlace = () => ({ kind: "project_board_config", project_root: "/fixture", resolved_provider: "local", resolved_source: "global",
        signed_in: false, sharing: structuredClone(sharing) });
      const answers: Record<string, (message: any) => object> = {
        load_containers: ({ request_id }) => ({ kind: "containers", request_id, uses_compose: true, containers: structuredClone(containers) }),
        change_container: ({ request_id, folder, service, action, agreed_agents }) => {
          const row = containers.find((one: any) => one.folder === folder && one.service === service);
          const asks = action === "recreate" || (action !== "start" && row.agents.length > 0);
          const confirm = asks && agreed_agents == null ? { folder, service, action, agents: row.agents } : undefined;
          if (!confirm) Object.assign(row, { state: action === "stop" ? "stopped" : "running", agents: [] });
          return { kind: "containers", request_id, uses_compose: true, containers: structuredClone(containers), confirm };
        },
        get_project_board_config: messagePlace,
        update_board_discussions: ({ enabled, category }) => {
          if (enabled !== undefined) sharing.enabled = enabled;
          if (category !== undefined) sharing.category = category || "General";
          Object.assign(sharing, sharing.enabled ? { problem: "discussions_disabled", retry_at: "2031-01-05T06:00:00Z", unsent: 3, refused: 1 }
            : { problem: undefined, retry_at: undefined });
          return messagePlace();
        },
        retry_board_sharing: () => {
          Object.assign(sharing, { problem: undefined, retry_at: undefined, unsent: 0, refused: 0, last_checked: "2026-12-26T01:00:00Z" });
          return messagePlace();
        },
        load_pm_overview: ({ request_id }) => ({ kind: "pm_overview", request_id, overall_on: true,
          overall: { project_key: "00000000000000aa", name: "Overall PM", state: "running" }, projects: [
            { project_key: location.pathname.split("/").filter(Boolean).at(-1), name: "Settings Fixture", state: "running" },
            { project_key: "00000000000000bb", name: "A project with a rather long name", state: "waiting", detail: "Do you trust the files in this folder?" },
            { project_key: "00000000000000cc", name: "Relay", state: "limit", returns_at: "2031-01-05T06:00:00Z" },
            { project_key: "00000000000000dd", name: "Docs", state: "blocked", detail: "the saved conversation cannot be resumed",
              next_step: "Use Restart Project Manager in Settings, under PM, to retry." },
          ] }),
        standing_instructions: ({ request_id, action, scope, text, id, rule }) => {
          const list = instructions.find((one: any) => one.scope === scope);
          if (action === "add") list.items.unshift(said(`s${list.items.length + 10}`, text, { in_settings: true }));
          if (action === "add_rule") list.items.unshift(said(`r${list.items.length + 10}`, text, { in_settings: true, rule }));
          if (action === "change_rule") Object.assign(list.items.find((one: any) => one.id === id), { id: `${id}-new`, text, rule, stops: [], in_settings: true });
          if (action === "withdraw") list.items = list.items.filter((one: any) => one.id !== id);
          return { kind: "standing_instructions", request_id, lists: structuredClone(instructions) };
        },
        own_machines: ({ request_id, action, address }) => {
          if (action === "connect") Object.assign(computers, { address, last_success: "2026-12-25T01:20:00Z", waiting: 1,
            computers: [{ name: "laptop-with-a-long-name.local", changed_at: "2026-12-25T01:10:00Z",
              requests: [
                { title: "Move the photos off the old laptop", goal: "Every photo is in one place, and the old laptop can be given away.", status: "in_progress", next: "Check that nothing is missing", change_waiting: false },
                { title: "Order the desk", goal: "A desk that fits under the window.", status: "waiting", next: "The size of the room", change_waiting: true },
                { title: "A-name-without-any-space-that-is-far-wider-than-a-phone-and-has-to-break-somewhere", goal: "", status: "completed", change_waiting: false },
              ],
              work: [{ issue: 412, title: "Sign-in fails after a restart", state: "working", doing: "Reading the log of the last start" }] }],
            unreadable: [{ machine: "m-2", reason: "The document was made by another version of gwt. Update gwt on both machines." }] });
          if (action === "turn_off") Object.assign(computers, { address: null, computers: [], unreadable: [], waiting: 0, last_success: null });
          return { kind: "own_machines", request_id, ...structuredClone(computers) };
        },
        team: ({ request_id, action, enabled, stopped, account, computer, issue, change }) => {
          if (action === "share_progress") team.share_progress = enabled;
          if (action === "stop_questions") team.questions_stopped = stopped;
          if (action === "stop_person") team.people.find((one: any) => one.account === account).talk = stopped ? "stopped" : "agreed";
          const direct = team.direct.people;
          const mac = (id: string, number: string) => ({ id, name: "a Mac", number, connected: id === "c1", unused: false, clocks_differ: false });
          if (action === "talk_directly") {
            direct.splice(0, 1, { account, wanted: enabled, told: true, computers: enabled ? [mac("c1", "48291 30475 11826 09353")] : [], offered: [mac("c2", "05736 41180 92247 60518")] });
            team.direct.number = enabled ? "77015 22964 03381 57720" : undefined;
          }
          if (action === "agree_to_computer") {
            const [person] = direct;
            person.computers.push(person.offered.find((one: any) => one.id === computer));
            person.offered = [];
          }
          if (action === "take_back_computer") team.direct.own = [];
          if (action === "stop_all_questions") team.all_questions_stopped = stopped;
          if (action === "change") {
            people.hand_overs = change.kind !== "hand_over" ? [] : [...people.hand_overs, { issue, title: "Offered here", from: "sota",
              from_this_machine: true, to: change.to, to_this_person: false, branch: change.branch ?? null, offered_at: "2026-12-25T01:00:00Z",
              reserved_until: "2026-12-26T01:00:00Z", declined: false }];
          }
          return { kind: "team", request_id, ...structuredClone(team), ...(action === "status" || action === "change" ? { team: structuredClone(people) } : {}) };
        },
        developer_mode: ({ request_id, action, enabled, scope, seconds }) => {
          let document;
          if (action === "set_enabled") developer.enabled = enabled;
          if (action === "reserve_next_start") developer.capture_next_start = scope;
          if (action === "start_capture") developer.capture = { scope, seconds, trigger: "user", started_at: new Date().toISOString(), ended: null, entries: 0 };
          if (action === "stop_capture") Object.assign(developer.capture, { ended: "stopped", entries: 1 });
          if (action === "discard_capture") developer.capture = null;
          if (action === "document") document = '{"kind":"gwt_developer_capture","count":1}\n{"source":"sent","name":"status","bytes":42}\n';
          return { kind: "developer_mode", request_id, status: structuredClone(developer), document };
        },
        frontend_ready: () => [workspace, { kind: "pm_status", project_key: location.pathname.split("/").filter(Boolean).at(-1),
          available: true, paused: false, auto_start: true, loop_interval_secs: 60, configured_agent_id: "claude", configured_model: "next-model",
          running_agent_id: "claude", running_model: "current-model", is_running: true, agent_options: [{ id: "claude", name: "Claude Code" }] }],
        get_system_settings: () => ({ kind: "system_settings", language: "auto", board_provider: "local",
          agent_resource: { enabled: true, preset: "automatic", priority: "below-normal" } }),
        update_system_settings: () => ({ kind: "system_settings_error", message: "The settings file is read-only." }),
        get_machine_settings: () => ({ kind: "machine_settings", ...machine }),
        update_machine_settings: ({ kind: _kind, ...change }) => {
          Object.assign(machine, change);
          machine.terminal_shell ||= null;
          return { kind: "machine_settings", ...machine };
        },
        get_setup_checks: () => ({ kind: "setup_checks", can_continue: false, checks: [
          { id: "claude", state: "ready" },
          { id: "github", state: "missing", reason: "permission_needed", account: "octo", missing: ["workflow"] },
          { id: "git", state: "ready", account: "Aoi", email: "aoi@example.test" },
          { id: "python", state: "missing", reason: "not_installed", versions: "Python 3.10 to 3.14", install_command: "brew install python@3.13" },
        ] }),
        get_project_base_branch: () => ({ kind: "project_base_branch", branch: baseBranch ?? "develop", automatic: "develop",
          branches: ["develop", "main", "release/next"] }),
        set_project_base_branch: ({ branch }) => {
          baseBranch = branch;
          return { kind: "project_base_branch", branch: branch ?? "develop", automatic: "develop", branches: ["develop", "main", "release/next"] };
        },
        get_notification_settings: () => ({ kind: "notification_settings", settings: notifications, error: null }),
        update_notification_settings: ({ settings }) => {
          notifications = settings;
          return { kind: "notification_settings", settings, error: null };
        },
        get_autostart_status: () => ({ kind: "autostart_status", enabled: true, mechanism: "LaunchAgent", install_path: "/fixture/gwt.plist" }),
        get_update_settings: () => ({ kind: "update_settings", project_root: "/fixture", status: {
          auto_apply_updates: false, auto_apply_updates_effective: false, update_drain: null } }),
        check_for_updates: () => ({ kind: "update_check_result", checking: false, offer_update: true, result: { state: "up_to_date" } }),
        get_execution_environments: () => environments(),
        set_project_accounts: ({ account_ids }) => { chosen = account_ids; return environments(); },
        agent_roster: ({ project_key, request_id }) => ({ kind: "agent_roster", request_id, roster: {
          project_key, revision: 1, revision_decimal: "1", capacity: 2, by_session: {}, error: null, members: [
            { agent_member_id: "pm", name: "Mio", traits: { dedicated_pm: true } },
            { agent_member_id: "m1", name: "Ren", traits: { speed: "fast", personality: "Writes tests first." } },
            { agent_member_id: "m2", name: "Sora", traits: {} },
          ] } }),
        github_apps: () => ({ kind: "github_apps", view: { repository: "octo/tool", identity: { kind: "login" },
          app: { account: "octo", repository: "octo/tool", status: "not_created" },
          mine: { account: "octo", repository: "octo", status: "not_created" }, leftovers: [] } }),
        load_profile: message => ({ kind: "profile_snapshot", id: message.id, snapshot: {
          active_profile: "default", selected_profile: "review", profiles,
          os_env: [{ key: "HTTP_PROXY", value: secret }, { key: "PATH", value: secret }], merged_preview: [] } }),
      };
      class FixtureWebSocket extends EventTarget {
        static CONNECTING = 0;
        static OPEN = 1;
        static CLOSING = 2;
        static CLOSED = 3;
        url: string;
        readyState = FixtureWebSocket.CONNECTING;
        constructor(url: string) {
          super();
          this.url = url;
          (window as any).__settingsEmit = (event: object) =>
            this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(event) }));
          setTimeout(() => { this.readyState = FixtureWebSocket.OPEN; this.dispatchEvent(new Event("open")); }, 0);
        }
        send(raw: string) {
          const message = JSON.parse(raw);
          sent.push(message);
          const answer = answers[message.kind]?.(message);
          for (const part of answer ? [answer].flat() : []) {
            setTimeout(() => this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(part) })), 0);
          }
        }
        close() { this.readyState = FixtureWebSocket.CLOSED; this.dispatchEvent(new CloseEvent("close")); }
      }
      Object.defineProperty(window, "WebSocket", { configurable: true, value: FixtureWebSocket });
    }, { theme, secret: SECRET });
    await page.goto(APP_URL);
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    await expect(page.locator('[data-settings-panel="general"]')).toBeVisible({ timeout: 10_000 });
  });
  test.afterEach(() => expect(errors, "zero console/page errors").toEqual([]));

  const sent = (page, kind: string) => page.evaluate(kind =>
    (window as any).__settingsSent.filter((message: any) => message.kind === kind), kind);

  test("each screen fits every width", async ({ page }, info) => {
    const settings = page.locator(".settings-root");
    for (const [width, height] of WIDTHS) {
      await page.setViewportSize({ width, height });
      for (const tab of ["general", "pm", "work", "environment", "board", "metrics", "system", "issues", "team"]) {
        await openSettingsTab(settings, tab);
        const panel = settings.locator(`[data-settings-panel="${tab}"]`);
        await expect(panel).toBeVisible();
        if (tab === "environment") {
          await expect(panel.getByText('Variables in "review"')).toBeVisible();
          await expect(panel.locator('[data-profile="review"] .profile-row-meta')).toContainText("Assigned to Atelier, Settings Fixture and 1 more");
        }
        if (tab === "pm") await expect(panel.getByText(/Claude Code/).first()).toBeVisible();
        if (tab === "work") await expect(panel.getByRole("spinbutton", { name: "Tasks at once", exact: true })).toHaveValue("3");
        if (tab === "board") await expect(panel.getByRole("switch", { name: "Quiet hours", exact: true })).toBeVisible();
        if (tab === "issues") await expect(panel.locator("[data-project-accounts]")).toContainText("Same as this computer · 2 accounts");
        if (tab === "team") await expect(panel.getByText("#7 Keep the relay open while the network changes")).toBeVisible();
        if (tab === "system") await expect(panel.getByRole("button", { name: "Connect my computers", exact: true })).toBeVisible();
        if (tab === "general") await expect(panel.getByText(/^Signed in as octo without/)).toBeVisible();
        expect(await page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth),
          `${tab} keeps the page still at ${width}px`).toBe(true);
        expect(await settings.locator(".settings-body").evaluate(node => node.scrollWidth <= node.clientWidth),
          `${tab} does not scroll sideways at ${width}px`).toBe(true);
        expect(await panel.locator(".settings-card .settings-row-title:visible").evaluateAll(titles => titles
          .filter(title => title.getBoundingClientRect().left < title.closest(".settings-card")!.getBoundingClientRect().left + 8)
          .map(title => title.textContent)), `${tab} keeps its text off the card's edge at ${width}px`).toEqual([]);
        const shot = info.outputPath(`settings-${tab}-${width}.png`);
        await page.screenshot({ path: shot });
        await info.attach(`settings-${tab}-${width}`, { path: shot, contentType: "image/png" });
      }
    }
  });

  // Issue #6476: the phone connection, turned off with a phone still allowed,
  // and while a new phone is being allowed.
  test("the phone connection fits every width", async ({ page }, info) => {
    const settings = page.locator(".settings-root"), phone = settings.locator(".phone-connection");
    const inAMinute = Math.floor(Date.now() / 1000) + 240;
    const base = {
      available: true, enabled: true, page: "https://phone.example", pairing: { stage: "none" } as object,
      devices: [{ device_id: "d1", name: "A phone with a rather long name", project: "p", expires_at: 1893456000, revoked: false }],
      link: { repository: "octo/gwt-mobile-link", github_problem: null, revocations_left: 0, last_failure: null },
    };
    const waiting = { stage: "waiting", request_id: "r1", name: "Pixel", check_code: "012345", expires_at: inAMinute };
    const states = {
      off: { ...base, enabled: false, link: { ...base.link, revocations_left: 1, keys_left: 1 } },
      waiting: { ...base, pairing: { ...waiting, asking: false, problem: null } },
      window: { ...base, pairing: { ...waiting, asking: true, problem: null } },
      problem: { ...base, pairing: { ...waiting, asking: false, problem: "The window closed without an answer." } },
      port: {
        ...base,
        link: { ...base.link, last_failure: "the phone and this PC could not reach each other directly on these networks (phone: IPv4 and IPv6; this computer: IPv4)",
          udp_port: 24817, udp_port_problem: "Another program on this computer uses this port." },
      },
      stopped: {
        ...base, enabled: false, devices: [],
        stopped: { unsaved: "ended_access", cause: "No space left on device (os error 28)" },
      },
    };
    let view: object = states.off;
    await page.route("**/internal/mobile/panel", route => route.fulfill({ json: view }));
    for (const [name, state] of Object.entries(states)) {
      view = state;
      await page.reload();
      for (const [width, height] of WIDTHS) {
        await page.setViewportSize({ width, height });
        await openSettingsTab(settings, "system");
        // Stopped, gwt cannot read its phones, so it lists none.
        await expect(phone.getByText(name === "stopped" ? "No space left on device (os error 28)" : "Allowed phones (1)")).toBeVisible();
        const turnOn = { off: "Turn on", port: "Stop using it: Fixed port: UDP 24817", stopped: "Turn on again" }[name];
        if (turnOn) await expect(phone.getByRole("button", { name: turnOn, exact: true })).toBeVisible();
        else await expect(phone.getByText("012 345", { exact: true })).toBeVisible();
        await expect(phone.getByRole("button", { name: "Allow", exact: true })).toHaveCount(["waiting", "problem"].includes(name) ? 1 : 0);
        expect(await settings.locator(".settings-body").evaluate(node => node.scrollWidth <= node.clientWidth),
          `${name} does not scroll sideways at ${width}px`).toBe(true);
        await phone.scrollIntoViewIfNeeded();
        const shot = info.outputPath(`phone-connection-${name}-${width}.png`);
        await page.screenshot({ path: shot });
        await info.attach(`phone-connection-${name}-${width}`, { path: shot, contentType: "image/png" });
      }
    }
  });

  // FR-038, AC-028 and AC-029.
  test("the settings of this computer and of the project are two screens", async ({ page }, info) => {
    const settings = page.locator(".settings-root"), scope = settings.locator(".settings-scope");
    const marked = (id: string) => expect(page.locator(`[data-destination="${id}"]`)).toHaveAttribute("aria-current", "page");
    await chooseInNavigation(page, '[data-destination="project-settings"]');
    await expect(settings.getByRole("heading", { name: "Project settings", exact: true })).toBeVisible();
    await expect(scope).toContainText("These apply only to Settings Fixture.");
    await expect(settings.getByRole("tab")).toHaveText(["This project", "Team"]);
    await marked("project-settings");
    await expect(page.locator('[data-destination="settings"]')).not.toHaveAttribute("aria-current", "page");
    await page.evaluate(() => Object.defineProperty(navigator, "clipboard", { configurable: true,
      value: { writeText: async (text: string) => { (window as any).__copied = text; } } }));
    const copy = settings.getByRole("button", { name: "Copy the folder of this project", exact: true });
    await copy.click();
    await expect(copy).toHaveText("Copied");
    expect(await page.evaluate(() => (window as any).__copied)).toBe("/fixture");
    await page.screenshot({ path: info.outputPath("settings-of-a-project.png") });

    await scope.getByRole("button", { name: "gwt settings", exact: true }).click();
    await expect(settings.getByRole("heading", { name: "gwt settings", exact: true })).toBeVisible();
    await expect(settings.getByRole("tab", { name: "This project", exact: true })).toHaveCount(0);
    await marked("settings");
    await page.screenshot({ path: info.outputPath("settings-of-this-computer.png") });
    await settings.locator('[data-settings-panel="general"]').getByRole("button", { name: "Project settings", exact: true }).click();
    await marked("project-settings");
  });

  // FR-042 and project-per-browser-tab FR-045.
  test("the mark of a project is chosen in its settings and follows everywhere", async ({ page }, info) => {
    const key = await page.evaluate(() => location.pathname.split("/").filter(Boolean).at(-1)!);
    const list = (mark?: string) => page.evaluate(({ key, mark }) => (window as any).__settingsEmit({ kind: "side_list", full: true, removed: [],
      projects: [["0", "game-server"], [key, "gwt", mark], ["2", "game-tools"], ["3", "browser-terminal"]].map(([id, title, mark]) => ({
        project_key: String(id).padStart(16, "0"), title, mark, running: 0, error: false, disconnected: false })),
      tasks: [{ id: "t1", project_key: key, title: "Keep the relay open", state: "running", issue_number: 7, window_id: null, started_at_ms: 1 }],
    }), { key, mark });
    await list();
    const icons = page.locator("[data-side-projects] .side-row__icon");
    await expect(icons).toHaveText(["GS", "GW", "GT", "B"]);
    await openSettingsTab(page.locator(".settings-root"), "issues");
    const row = page.locator("[data-settings-mark]"), field = row.getByLabel("Up to two letters, or one emoji", { exact: true });
    await row.getByRole("button", { name: "Change", exact: true }).click();
    await expect(field).toBeFocused();
    await field.fill("gs");
    await expect(row.getByRole("alert")).toHaveText("game-server has this mark now.");
    await expect(row.getByRole("button", { name: "Use this mark", exact: true })).toBeDisabled();
    await field.fill("x");
    for (const [width, height] of WIDTHS) {
      await page.setViewportSize({ width, height });
      await row.scrollIntoViewIfNeeded();
      expect(await page.locator(".settings-body").evaluate(node => node.scrollWidth <= node.clientWidth), `fits at ${width}px`).toBe(true);
      await page.screenshot({ path: info.outputPath(`settings-mark-${width}.png`) });
    }
    await page.setViewportSize({ width: 1440, height: 1000 });
    await field.press("Enter");
    expect(await sent(page, "set_project_mark")).toEqual([{ kind: "set_project_mark", mark: "X", picture: null }]);
    await page.evaluate(() => (window as any).__settingsEmit({ kind: "project_mark" }));
    await list("X");
    await expect(field).toHaveCount(0);
    await expect(row.getByRole("button", { name: "Change", exact: true })).toBeFocused();
    await expect(icons).toHaveText(["GS", "X", "GT", "B"]);
    await page.screenshot({ path: info.outputPath("settings-mark-chosen.png") });
  });

  // FR-044 and project-per-browser-tab FR-046. The browser draws the images, so
  // only here is it seen that every kind of them works and can be told apart.
  test("an image is the mark of a project in both themes", async ({ page }, info) => {
    const key = await page.evaluate(() => location.pathname.split("/").filter(Boolean).at(-1)!);
    const svg = (body: string) => `<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64" viewBox="0 0 64 64">${body}</svg>`;
    const lines = (colour: string) => svg(`<path d="M8 32h48M32 8v48" stroke="${colour}" stroke-width="8"/><script>window.__ran = true</script><image href="http://127.0.0.1:9/outside.png" width="1" height="1"/>`);
    const icons: Record<string, string> = {
      "assets/icon.svg": svg('<rect width="64" height="64" rx="14" fill="teal"/><circle cx="32" cy="32" r="16" fill="white"/>'),
      "docs/logo-dark.svg": lines("black"), "docs/logo-light.svg": lines("white"),
    };
    const address = (text: string) => `data:image/svg+xml;base64,${Buffer.from(text).toString("base64")}`;
    const kept = new Map<string, Buffer>();
    await page.route("**/project-pictures/*", route => route.fulfill({ contentType: "image/png", body: kept.get(new URL(route.request().url()).pathname) ?? "no image" }));
    const outside: string[] = [];
    page.on("request", request => { if (request.url().includes("outside.png")) outside.push(request.url()); });
    const list = (pictures: Record<string, string>) => page.evaluate(({ key, pictures }) => (window as any).__settingsEmit({ kind: "side_list", full: true, removed: [],
      projects: [["1", "game-server"], [key, "gwt"], ["2", "photo-tools"], ["3", "browser-terminal"]].map(([id, title]) => ({
        project_key: String(id).padStart(16, "0"), title, picture: pictures[title], running: 0, error: false, disconnected: false })),
      tasks: [{ id: "t1", project_key: key, title: "Keep the relay open", state: "running", issue_number: 7, window_id: null, started_at_ms: 1 }],
    }), { key, pictures });
    await list({});
    await openSettingsTab(page.locator(".settings-root"), "issues");
    const row = page.locator("[data-settings-mark]"), use = row.getByRole("button", { name: "Use this mark", exact: true });
    await row.getByRole("button", { name: "Change", exact: true }).click();
    expect(await sent(page, "list_project_pictures")).toHaveLength(1);
    await page.evaluate(pictures => (window as any).__settingsEmit({ kind: "project_pictures", pictures }),
      Object.entries(icons).map(([path, text]) => ({ path, data: address(text) })));
    const chosen = row.locator(".settings-mark-chosen img");
    const pick = async (path: string) => {
      await row.getByRole("button", { name: path, exact: true }).click();
      await expect(row.getByRole("button", { name: path, exact: true })).toHaveAttribute("aria-pressed", "true");
      const png = Buffer.from((await chosen.getAttribute("src"))!.split(",")[1], "base64");
      expect([png.readUInt32BE(16), png.readUInt32BE(20)]).toEqual([128, 128]);
      return png;
    };
    kept.set("/project-pictures/dark.png", await pick("docs/logo-dark.svg"));
    kept.set("/project-pictures/light.png", await pick("docs/logo-light.svg"));
    const file = row.locator("[data-mark-file]");
    await file.setInputFiles({ name: "notes.txt", mimeType: "text/plain", buffer: Buffer.from("no image") });
    await expect(row.getByRole("alert")).toHaveText("Choose a PNG, JPEG, SVG, WebP, GIF or ICO file.");
    await file.setInputFiles({ name: "broken.png", mimeType: "image/png", buffer: Buffer.from("no image") });
    await expect(row.getByRole("alert")).toHaveText("This file could not be read as an image. Choose another one.");
    await file.setInputFiles({ name: "my-icon.svg", mimeType: "image/svg+xml", buffer: Buffer.from(icons["assets/icon.svg"]) });
    await expect(row.locator(".settings-mark-chosen")).toHaveText("my-icon.svg");
    kept.set("/project-pictures/own.png", await pick("assets/icon.svg"));
    for (const [width, height] of WIDTHS) {
      await page.setViewportSize({ width, height });
      await use.scrollIntoViewIfNeeded();
      expect(await page.locator(".settings-body").evaluate(node => node.scrollWidth <= node.clientWidth), `fits at ${width}px`).toBe(true);
      await page.screenshot({ path: info.outputPath(`settings-mark-image-${width}.png`) });
    }
    await page.setViewportSize({ width: 1440, height: 1000 });
    await use.click();
    expect(await sent(page, "set_project_mark")).toEqual([{ kind: "set_project_mark", mark: null, picture: kept.get("/project-pictures/own.png")!.toString("base64") }]);
    await page.evaluate(() => (window as any).__settingsEmit({ kind: "project_mark" }));
    await list({ gwt: "/project-pictures/own.png", "game-server": "/project-pictures/dark.png", "photo-tools": "/project-pictures/light.png", "browser-terminal": "/project-pictures/gone.png" });
    const marks = page.locator("[data-side-projects] .side-row__icon");
    await expect(marks.locator("img")).toHaveCount(3);
    await expect(marks.nth(3), "an image that is gone leaves the letter").toHaveText("B");
    await expect(page.locator('[data-side-task="t1"] .side-row__icon img')).toHaveAttribute("src", "/project-pictures/own.png");
    expect(await marks.locator("img").evaluateAll(images => images.map(image => (image as HTMLImageElement).naturalWidth))).toEqual([128, 128, 128]);
    await expect(page.locator('link[rel="icon"]')).toHaveAttribute("href", /data%3Aimage%2Fpng/);
    await page.screenshot({ path: info.outputPath("settings-mark-image-chosen.png") });
    await page.locator("[data-side-projects]").screenshot({ path: info.outputPath("settings-mark-image-navigation.png") });
    expect(await page.evaluate(() => (window as any).__ran)).toBeUndefined();
    expect(outside).toEqual([]);
  });

  // workspace-initialization FR-070 and AC-057.
  test("the branch changes are merged into is chosen for the project", async ({ page }, info) => {
    await openSettingsTab(page.locator(".settings-root"), "issues");
    await page.evaluate(() => (window as any).__settingsEmit({
      kind: "issue_monitor_status", status: { enabled: false, autonomous_mode: false, active_count: 0, max_active_agents: 3 } }));
    const branch = page.getByRole("combobox", { name: "Merge changes into", exact: true });
    await expect(branch.locator("option")).toHaveText(["Automatic (develop)", "main", "release/next"]);
    await branch.selectOption("release/next");
    await expect(branch).toBeEnabled();
    await expect(branch).toHaveValue("release/next");
    expect(await sent(page, "set_project_base_branch")).toEqual([{ kind: "set_project_base_branch", branch: "release/next" }]);
    for (const [width, height] of WIDTHS) {
      await page.setViewportSize({ width, height });
      await branch.scrollIntoViewIfNeeded();
      expect(await page.locator(".settings-body").evaluate(node => node.scrollWidth <= node.clientWidth), `fits at ${width}px`).toBe(true);
      const shot = info.outputPath(`settings-base-branch-${width}.png`);
      await page.screenshot({ path: shot });
      await info.attach(`settings-base-branch-${width}`, { path: shot, contentType: "image/png" });
    }
  });

  // issue-monitor-autonomous-mode FR-177.
  test("how long gwt waits for a merge and how often it corrects are chosen for the project", async ({ page }, info) => {
    await openSettingsTab(page.locator(".settings-root"), "issues");
    const status = (merge_wait_minutes: number, fix_rounds: number) => page.evaluate(limits => (window as any).__settingsEmit({
      kind: "issue_monitor_status", status: { enabled: true, autonomous_mode: false, active_count: 0, max_active_agents: 3,
        delivery_limits: { ...limits, defaults: { merge_wait_minutes: 60, fix_rounds: 5 } } } }), { merge_wait_minutes, fix_rounds });
    await status(60, 5);
    const wait = page.getByRole("combobox", { name: "Wait for a merge", exact: true });
    const rounds = page.getByRole("spinbutton", { name: "Corrections of one pull request", exact: true });
    await expect(wait).toHaveValue("60");
    for (const [width, height] of WIDTHS) {
      await page.setViewportSize({ width, height });
      await rounds.scrollIntoViewIfNeeded();
      expect(await page.locator(".settings-body").evaluate(node => node.scrollWidth <= node.clientWidth), `fits at ${width}px`).toBe(true);
      const shot = info.outputPath(`settings-delivery-limits-${width}.png`);
      await page.screenshot({ path: shot });
      await info.attach(`settings-delivery-limits-${width}`, { path: shot, contentType: "image/png" });
    }
    await wait.selectOption("1440");
    await rounds.fill("2");
    await rounds.press("Enter");
    const kind = "set_issue_monitor_delivery_limits";
    expect(await sent(page, kind)).toEqual([{ kind, merge_wait_minutes: 1440 }, { kind, fix_rounds: 2 }]);
    await status(1440, 2);
    await expect(wait).toHaveValue("1440");
    await expect(rounds).toHaveValue("2");
  });

  // github-api-budget FR-007.
  test("what this computer asked GitHub in the last hour is told in General", async ({ page }, info) => {
    await openSettingsTab(page.locator(".settings-root"), "general");
    await page.evaluate(() => (window as any).__settingsEmit({ kind: "issue_monitor_status", status: { enabled: true, autonomous_mode: true, active_count: 0, max_active_agents: 3,
      github_budget: {
        core: { throttled: false, points_last_hour: 184, cost_last_hour_by_source: { "gwtd http api repos [queue]": 96, "gwt gh pr view": 52, "agent gh pr checks": 36 } },
        graphql: { throttled: true, backoff_until: "2030-01-02T05:30:00Z", points_last_hour: 4_620, cost_last_hour_by_source: { "agent gh issue list": 3_100, "gwtd gh api graphql": 1_400, "agent gh pr list": 90, "gwt gh repo view": 30 } },
      } } }));
    const row = page.locator("[data-github-use]");
    await expect(row).toContainText("REST: 184 points · GraphQL: 4,620 points");
    await expect(row).toContainText("gwt waits before it asks for more, until ");
    await row.getByText("What asked the most").click();
    await expect(row.getByRole("listitem")).toHaveText([/^Agents: issue list\s*3,100 points$/, /^gwt: api graphql\s*1,400 points$/,
      /^gwt: api repos\s*96 points$/, /^Agents: pr list\s*90 points$/, /^gwt: pr view\s*52 points$/, /^Everything else\s*66 points$/]);
    for (const [width, height] of WIDTHS) {
      await page.setViewportSize({ width, height });
      await row.scrollIntoViewIfNeeded();
      expect(await page.locator(".settings-body").evaluate(node => node.scrollWidth <= node.clientWidth), `fits at ${width}px`).toBe(true);
      const shot = info.outputPath(`settings-github-use-${width}.png`);
      await page.screenshot({ path: shot });
      await info.attach(`settings-github-use-${width}`, { path: shot, contentType: "image/png" });
    }
  });

  // issue-monitor-autonomous-mode AC-079 to AC-081, AC-123.
  test("a pressed switch keeps the confirmed state and waits for gwt", async ({ page }, info) => {
    await openSettingsTab(page.locator(".settings-root"), "issues");
    const status = (change = {}) => page.evaluate(change => (window as any).__settingsEmit({
      kind: "issue_monitor_status", status: { enabled: false, autonomous_mode: false, active_count: 0, max_active_agents: 3, ...change } }), change);
    await status();
    const asking = page.getByRole("switch", { name: "Work without asking", exact: true });
    const row = page.locator('[data-settings-launch-action="monitor-autonomous"]');
    await asking.click();
    expect(await sent(page, "set_issue_monitor_autonomous_mode")).toHaveLength(1);
    await expect(asking).not.toBeChecked();
    await expect(asking).toBeDisabled();
    await expect(row.locator(".switch-wait")).toHaveText("Changing…");
    for (const [width, height] of WIDTHS) {
      await page.setViewportSize({ width, height });
      await asking.scrollIntoViewIfNeeded();
      await expect(row.locator(".switch-wait")).toBeVisible();
      expect(await page.locator(".settings-body").evaluate(node => node.scrollWidth <= node.clientWidth), `fits at ${width}px`).toBe(true);
      const shot = info.outputPath(`settings-switch-waits-${width}.png`);
      await page.screenshot({ path: shot });
      await info.attach(`settings-switch-waits-${width}`, { path: shot, contentType: "image/png" });
    }
    // A refusal is the same state said again.
    await status();
    await expect(asking).toBeEnabled();
    await expect(asking).not.toBeChecked();
    await asking.click();
    await status({ autonomous_mode: true });
    await expect(asking).toBeChecked();
    await expect(row.locator(".switch-wait")).toHaveText("");
  });

  // settings-and-profiles FR-039, FR-040.
  test("the PM tab lists every Project Manager and what they always follow", async ({ page }, info) => {
    await openSettingsTab(page, "pm");
    const panel = page.locator('[data-settings-panel="pm"]');
    const row = (name: string) => panel.locator(".settings-row").filter({ has: page.getByText(name, { exact: true }) });
    await expect(row("Overall PM").getByRole("button", { name: "Open Home", exact: true })).toBeVisible();
    await expect(row("A project with a rather long name")).toContainText("Needs you in its terminal: Do you trust the files in this folder?");
    await expect(row("Relay")).toContainText("At its limit. It goes on Jan 5, 2031 at ");
    await expect(row("Docs").getByRole("button", { name: "Fix the PM of Docs", exact: true })).toBeVisible();
    const field = panel.getByLabel("New standing instruction");
    for (const [width, height] of WIDTHS) {
      await page.setViewportSize({ width, height });
      for (const [place, name] of [[row("Overall PM"), "managers"], [field, "standing"]] as const) {
        await place.scrollIntoViewIfNeeded();
        expect(await page.locator(".settings-body").evaluate(node => node.scrollWidth <= node.clientWidth), `${name} fits at ${width}px`).toBe(true);
        await page.screenshot({ path: info.outputPath(`settings-pm-${name}-${width}.png`) });
      }
    }
    await field.fill("Do not start new tasks on Friday evening.");
    await panel.getByRole("button", { name: "Add", exact: true }).click();
    await expect(row("Do not start new tasks on Friday evening.")).toBeVisible();
    await expect(field).toHaveValue("");
    await row("Report in Japanese.").getByRole("button").click();
    await expect(row("Report in Japanese.")).toHaveCount(0);

    await openSettingsTab(page, "issues");
    const own = page.locator('[data-standing-instructions="project"]');
    await expect(own).toContainText("2 more for every project are in gwt settings");
    await own.getByRole("button", { name: "Withdraw: Start the tasks of the release first.", exact: true }).click();
    const ask = own.getByRole("group", { name: "Withdraw this instruction?" });
    await expect(ask).toContainText("#7 may start by itself because of it");
    await ask.scrollIntoViewIfNeeded();
    await page.screenshot({ path: info.outputPath("settings-standing-withdraw.png") });
    await ask.getByRole("button", { name: "Withdraw", exact: true }).click();
    await expect(own).toContainText("None yet");
  });

  // settings-and-profiles FR-048, work-slots FR-002.
  test("the Project Manager gets a name and an icon on the PM tab, and loses them again", async ({ page }, info) => {
    const list = (look: object) => page.evaluate(look => {
      const emit = (window as any).__settingsEmit;
      emit({ kind: "pm_look" });
      emit({ kind: "side_list", full: true, removed: [], projects: [], tasks: [], pm: null, pm_look: look });
    }, look);
    await list({ name: "" });
    await openSettingsTab(page, "pm");
    const card = page.locator("[data-pm-look]"), now = card.locator(".pm-look__now"), name = card.getByRole("textbox", { name: "Name" });
    await expect(now).toHaveText("Project Manager");
    await expect(now.locator('.site-person[data-trade="foreman"]')).toBeVisible();
    await expect(card.getByRole("button", { name: "Remove name and icon" })).toHaveCount(0);
    await name.fill("Test Pilot");
    await name.press("Enter");
    await list({ name: "Test Pilot" });
    await expect(now).toHaveText("TTest PilotProject Manager");
    await card.getByRole("button", { name: "Change the icon", exact: true }).click();
    await card.getByRole("button", { name: "Fox", exact: true }).click();
    await list({ name: "Test Pilot", drawing: "fox" });
    await expect(card.getByRole("button", { name: "Fox", exact: true })).toHaveAttribute("aria-pressed", "true");
    const fits = async (shown: string) => {
      for (const [width, height] of WIDTHS) {
        await page.setViewportSize({ width, height });
        await now.scrollIntoViewIfNeeded();
        expect(await page.locator(".settings-body").evaluate(node => node.scrollWidth <= node.clientWidth), `${shown} fits at ${width}px`).toBe(true);
        await page.screenshot({ path: info.outputPath(`settings-pm-${shown}-${width}.png`) });
      }
      await page.setViewportSize({ width: 1440, height: 1000 });
    };
    await fits("icon");
    const file = card.locator("[data-pm-picture-file]"), problem = card.getByRole("alert");
    await file.setInputFiles({ name: "notes.txt", mimeType: "text/plain", buffer: Buffer.from("no image") });
    await expect(problem).toHaveText("Choose a PNG, JPEG, SVG, WebP, GIF or ICO file.");
    await file.setInputFiles({ name: "broken.png", mimeType: "image/png", buffer: Buffer.from("no image") });
    await expect(problem).toHaveText("This file could not be read as an image. Choose another one.");
    await file.setInputFiles({ name: "own.svg", mimeType: "image/svg+xml", buffer: Buffer.from('<svg xmlns="http://www.w3.org/2000/svg" width="300" height="200" viewBox="0 0 300 200">'
      + '<rect width="300" height="200" fill="teal"/><circle cx="80" cy="100" r="60" fill="gold"/><path d="M200 60h60v80h-60z" fill="white"/></svg>') });
    const stage = card.locator(".pm-crop__stage");
    await expect(card.locator("[data-pm-crop]")).toContainText("own.svg");
    await fits("crop");
    // The left end of the picture: from there it does not move any further.
    await stage.focus();
    for (let press = 0; press < 12; press += 1) await stage.press("ArrowLeft");
    await expect(stage.locator("img")).toHaveCSS("left", "0px");
    await card.getByRole("button", { name: "Use this picture", exact: true }).click();
    await expect.poll(async () => (await sent(page, "set_pm_look")).length).toBe(3);
    const saved = await sent(page, "set_pm_look");
    expect(saved.slice(0, 2)).toEqual([{ kind: "set_pm_look", name: "Test Pilot" }, { kind: "set_pm_look", icon: { kind: "drawing", id: "fox" } }]);
    const png = Buffer.from(saved[2].icon.png, "base64");
    expect([png.readUInt32BE(16), png.readUInt32BE(20)]).toEqual([128, 128]);
    await page.route("**/project-pictures/*", route => route.fulfill({ contentType: "image/png", body: png }));
    await list({ name: "Test Pilot", picture: "/project-pictures/own.png" });
    await expect(now.locator("img")).toBeVisible();
    await fits("picture");
    await card.getByRole("button", { name: "Remove name and icon", exact: true }).click();
    expect((await sent(page, "set_pm_look")).at(-1)).toEqual({ kind: "set_pm_look", name: "", icon: { kind: "initial" } });
    await list({ name: "" });
    await expect(now).toHaveText("Project Manager");
    await expect(now.locator('.site-person[data-trade="foreman"]')).toBeVisible();
  });

  // settings-and-profiles FR-047.
  test("the rules for what AI may do are added, changed and removed on the PM tab", async ({ page }, info) => {
    await openSettingsTab(page, "pm");
    const rules = page.locator('[data-rules="every_project"]');
    const group = (kind: string) => rules.locator(`[data-rule-group="${kind}"]`);
    await expect(group("never")).toContainText("gwt stops AI before it can: close a pull request");
    await expect(rules).not.toContainText("Report in Japanese.");
    await rules.getByRole("button", { name: "Change: Close a pull request that somebody else opened", exact: true }).click();
    for (const [width, height] of WIDTHS) {
      await page.setViewportSize({ width, height });
      await rules.scrollIntoViewIfNeeded();
      expect(await page.locator(".settings-body").evaluate(node => node.scrollWidth <= node.clientWidth), `the rules fit at ${width}px`).toBe(true);
      await page.screenshot({ path: info.outputPath(`settings-pm-rules-${width}.png`) });
    }
    const form = rules.locator(".rule-edit");
    await expect(form.getByRole("checkbox")).toBeChecked();
    await form.getByRole("button", { name: "Ask first", exact: true }).click();
    await form.getByRole("button", { name: "Save", exact: true }).click();
    await expect(group("never")).toHaveCount(0);
    await expect(group("ask_first")).toContainText("Close a pull request that somebody else opened");
    await rules.getByLabel("New rule").fill("Push to main");
    await rules.locator(".rule-add").getByRole("button", { name: "Never", exact: true }).click();
    await rules.getByRole("button", { name: "Add rule", exact: true }).click();
    await expect(group("never")).toContainText("Push to main");
    await expect(rules.getByLabel("New rule")).toHaveValue("");
    await rules.getByRole("button", { name: "Remove: Push to main", exact: true }).click();
    await expect(group("never")).toHaveCount(0);

    await openSettingsTab(page, "issues");
    await expect(page.locator('[data-rules="project"]')).toContainText("3 more for every project are in gwt settings");
  });

  // docker-devcontainer-ui AC-031, AC-032.
  test("the containers of the project are listed and a stop is asked first", async ({ page }, info) => {
    await openSettingsTab(page, "issues");
    const section = page.locator("[data-project-containers]");
    await expect(section.locator('[data-container="db"]')).toContainText("develop. Stopped.");
    await section.getByRole("button", { name: "Stop app in work/issue-7-keep-the-relay-open", exact: true }).click();
    const ask = section.getByRole("group", { name: "Stop this container?" });
    await expect(ask).toContainText("Claude Code works in it and stops too.");
    for (const [width, height] of WIDTHS) {
      await page.setViewportSize({ width, height });
      await ask.scrollIntoViewIfNeeded();
      expect(await page.locator(".settings-body").evaluate(node => node.scrollWidth <= node.clientWidth), `it fits at ${width}px`).toBe(true);
      await page.screenshot({ path: info.outputPath(`settings-containers-${width}.png`) });
    }
    await ask.getByRole("button", { name: "Stop", exact: true }).click();
    await expect(section.locator('[data-container="app"]')).toContainText("Stopped.");
    await expect(section.getByRole("button", { name: "Start app in work/issue-7-keep-the-relay-open", exact: true })).toBeVisible();
  });

  // worktree-cleanup FR-022.
  test("cleaning up finished tasks by itself is asked first", async ({ page }, info) => {
    await openSettingsTab(page, "work");
    const panel = page.locator('[data-settings-panel="work"]'), choice = panel.getByLabel("Folders of finished tasks", { exact: true });
    const ask = panel.getByRole("group", { name: "Clean up without asking each time?" });
    await expect(choice).toHaveValue("off");
    await choice.selectOption("auto");
    await expect(ask).toBeVisible();
    for (const [width, height] of WIDTHS) {
      await page.setViewportSize({ width, height });
      await ask.scrollIntoViewIfNeeded();
      expect(await page.locator(".settings-body").evaluate(node => node.scrollWidth <= node.clientWidth), `fits at ${width}px`).toBe(true);
      await page.screenshot({ path: info.outputPath(`settings-cleanup-${width}.png`) });
    }
    await ask.getByRole("button", { name: "Cancel", exact: true }).click();
    await expect(choice).toHaveValue("off");
    expect(await sent(page, "update_machine_settings")).toEqual([]);
    await choice.selectOption("auto");
    await ask.getByRole("button", { name: "Turn on", exact: true }).click();
    await expect(choice).toHaveValue("auto");
    expect(await sent(page, "update_machine_settings")).toEqual([{ kind: "update_machine_settings", worktree_cleanup: "auto" }]);
  });

  test("a refused save returns to the saved language and says why", async ({ page }, info) => {
    const language = page.getByLabel("Language agents write in", { exact: true });
    const status = page.locator('[data-role="system-settings-status"]');
    await expect(language).toHaveValue("auto");
    await language.selectOption("ja");
    await expect(status).toHaveText("The settings file is read-only.");
    await expect(status).toHaveAttribute("data-kind", "error");
    await expect(language).toHaveValue("auto");
    expect(await sent(page, "update_system_settings")).toEqual([{ kind: "update_system_settings", language: "ja" }]);
    await page.screenshot({ path: info.outputPath("settings-save-refused.png") });
  });

  test("a change is saved, and the row follows what the machine answers", async ({ page }, info) => {
    const status = page.locator('[data-role="system-settings-status"]');
    await page.getByLabel("Terminal shell").selectOption({ label: "fish" });
    await expect(status).toHaveText("Saved.");
    await page.screenshot({ path: info.outputPath("settings-saved.png") });
    expect(await sent(page, "update_machine_settings")).toEqual([
      { kind: "update_machine_settings", terminal_shell: "/opt/homebrew/bin/fish" }]);

    await page.getByRole("button", { name: "Check for updates", exact: true }).click();
    await expect(page.locator("[data-update-check-status]")).toHaveText("Up to date");

    const choice = page.locator(".settings-segment");
    const other = await page.locator("html").getAttribute("data-theme") === "light" ? "Dark" : "Light";
    await choice.getByRole("button", { name: other, exact: true }).click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", other.toLowerCase());
    await expect(page.locator(`#op-theme-toggle [data-theme-value="${other.toLowerCase()}"]`)).toHaveAttribute("aria-checked", "true");

    await openSettingsTab(page, "metrics");
    await expect(status).toHaveText("");
    const measurement = page.getByRole("switch", { name: "Always-on measurement", exact: true });
    await measurement.click();
    await expect(measurement).not.toBeChecked();
    await expect(page.getByLabel("Keep measurements for")).toBeDisabled();
    await expect(page.getByText("Unavailable while measurement is off.")).toBeVisible();
  });

  // Issue #9180 AC-3 and AC-4.
  test("answers that arrive while a field is used take nothing away from it", async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 600 });
    await openSettingsTab(page, "work");
    const panel = page.locator('[data-settings-panel="work"]'), scroller = page.locator(".settings-body");
    const tasks = panel.getByRole("spinbutton", { name: "Tasks at once", exact: true });
    const preset = panel.getByLabel("How tasks share this computer", { exact: true });
    await expect(tasks).toHaveValue("3");
    await tasks.selectText();
    await tasks.pressSequentially("12");
    await scroller.evaluate(node => { node.scrollTop = 40; });
    const mark = (field: typeof tasks) => field.evaluate(node => { (node as any).__kept = true; });
    const kept = (field: typeof tasks) => field.evaluate(node => (node as any).__kept === true && document.activeElement === node);
    const answer = (count: number) => page.evaluate(async count => {
      const emit = (window as any).__settingsEmit;
      emit({ kind: "machine_settings", settings_directory: "~/.gwt", terminal_shells: [], measurement_enabled: true,
        measurement_retention_days: 30, worker_count: count, lower_when_busy: true });
      emit({ kind: "system_settings", language: "en", board_provider: "local", codex_trust_managed_hooks: false,
        agent_resource: { enabled: true, preset: "automatic", priority: "below-normal" } });
      emit({ kind: "autostart_status", enabled: false, mechanism: "LaunchAgent", install_path: "/fixture/other.plist" });
      await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    }, count);
    await mark(tasks);
    const scrolled = await scroller.evaluate(node => node.scrollTop);
    await answer(5);
    await expect(tasks).toHaveValue("12");
    expect(await kept(tasks), "the field stays, with the keyboard in it").toBe(true);
    expect(await scroller.evaluate(node => node.scrollTop)).toBe(scrolled);
    await expect(panel.getByRole("switch", { name: "Let Codex run gwt's checks", exact: true })).not.toBeChecked();
    await tasks.press("Enter");
    await expect.poll(() => sent(page, "update_machine_settings")).toEqual([{ kind: "update_machine_settings", worker_count: 12 }]);
    await expect(tasks).toHaveValue("12");
    // The answer to this change has to be in before the next one is sent, or it would come last.
    await expect(page.locator('[data-role="system-settings-status"]')).toHaveText("Saved.");

    await preset.focus();
    await mark(preset);
    await answer(6);
    expect(await kept(preset), "a list that is open is not replaced").toBe(true);
    await expect(tasks).toHaveValue("6");
    expect(await sent(page, "update_machine_settings"), "leaving the field saves nothing again").toHaveLength(1);
  });

  test("the team is read when its tab opens, and the questions stop from there", async ({ page }, info) => {
    // The mark beside the project's name reads what is shared from this computer.
    const read = async () => (await sent(page, "team")).filter((message: any) => message.action !== "sharing");
    expect(await read()).toEqual([]);
    await openSettingsTab(page, "team");
    const panel = page.locator('[data-settings-panel="team"]');
    await expect(panel.getByText(/everybody can read it/)).toBeVisible();
    await expect(panel.getByText(/^mio asks octo, about #7.*used about 3,400 tokens/)).toBeVisible();
    await expect(panel.getByText("mio's PM offered #9 to octo", { exact: true })).toBeVisible();
    const stop = panel.getByRole("switch", { name: "Stop the questions", exact: true });
    await stop.click();
    await expect(stop).toBeChecked();
    await expect(panel.getByText(/^Stopped\./)).toBeVisible();
    await expect(panel.getByText("#8 Sign in again")).toBeVisible();
    // team-work-on-github FR-036 (AC-025).
    const everywhere = panel.getByRole("switch", { name: "Stop them in every project", exact: true });
    await everywhere.click();
    await expect(everywhere).toBeChecked();
    await expect(panel.getByText(/in any project until you turn this off/)).toBeVisible();
    expect((await read()).map((message: any) => message.action)).toEqual(["status", "stop_questions", "stop_all_questions"]);
    await everywhere.scrollIntoViewIfNeeded();
    const path = info.outputPath("team-stop-everywhere.png");
    await page.screenshot({ path });
    await info.attach("team-stop-everywhere", { path, contentType: "image/png" });
  });

  // team-work-on-github FR-037 to FR-039 (AC-029).
  test("another person's PM is let in and stopped with one press each", async ({ page }, info) => {
    await openSettingsTab(page, "team");
    const panel = page.locator('[data-settings-panel="team"]');
    await expect(panel.getByText("mio's PM asks yours something", { exact: true })).toBeVisible();
    await panel.getByText("What was said", { exact: true }).click();
    await expect(panel.getByText(/in the setup guide\.\nIt is the one/)).toBeVisible();
    const talk = panel.getByRole("button", { name: "Let our PMs talk: mio", exact: true });
    await talk.scrollIntoViewIfNeeded();
    const path = info.outputPath("team-people.png");
    await page.screenshot({ path });
    await info.attach("team-people", { path, contentType: "image/png" });
    await talk.click();
    await expect(panel.getByText("mio: the PMs talk", { exact: true })).toBeVisible();
    await panel.getByRole("button", { name: "Stop: mio", exact: true }).click();
    await expect(panel.getByText("mio: stopped", { exact: true })).toBeVisible();
  });

  // direct-pm-talk (AC-012).
  test("the PMs talk directly after a press for the person and for each new computer", async ({ page }, info) => {
    await openSettingsTab(page, "team");
    const panel = page.locator('[data-settings-panel="team"]');
    await panel.getByRole("button", { name: "Let our PMs talk: mio", exact: true }).click();
    const picture = async (name: string) => {
      const path = info.outputPath(`${name}.png`);
      await page.screenshot({ path });
      await info.attach(name, { path, contentType: "image/png" });
    };
    const start = panel.getByRole("button", { name: "Talk directly: mio", exact: true });
    await start.scrollIntoViewIfNeeded();
    await expect(panel.getByText(/sees the addresses of yours/)).toBeVisible();
    await picture("team-direct-before");
    await start.click();
    await expect(panel.getByText("mio: the PMs talk directly", { exact: true })).toBeVisible();
    await expect(panel.getByText("Their computer is a Mac, number 48291 30475 11826 09353: connected now.", { exact: true })).toBeVisible();
    await picture("team-direct-new-computer");
    await panel.getByRole("button", { name: "Talk directly: mio, 05736 41180 92247 60518", exact: true }).click();
    await expect(panel.getByText(/mio offers a computer/)).toHaveCount(0);
    await panel.getByRole("button", { name: "Take back: 31027 75590 84416 20093", exact: true }).click();
    await expect(panel.getByText(/This cannot be undone/)).toBeVisible();
    await picture("team-direct-take-back");
    await panel.getByRole("button", { name: "Take it back for good", exact: true }).click();
    await expect(panel.getByText(/Your other computer/)).toHaveCount(0);
    await panel.getByRole("button", { name: "End direct talk: mio", exact: true }).click();
    await expect(panel.getByText("mio: questions go through GitHub", { exact: true })).toBeVisible();
  });

  test("work that is stopped here is offered to a person and taken back", async ({ page }) => {
    await openSettingsTab(page, "team");
    const panel = page.locator('[data-settings-panel="team"]');
    await panel.getByLabel("Issue number", { exact: true }).fill("12");
    await panel.getByLabel("GitHub account", { exact: true }).fill("mio");
    await panel.getByRole("button", { name: "Offer", exact: true }).click();
    await expect(panel.getByText(/^You offered this to mio/)).toBeVisible();
    await expect(panel.getByLabel("Issue number", { exact: true })).toHaveValue("");
    await panel.getByRole("button", { name: "Take back", exact: true }).click();
    await expect(panel.getByText(/^You offered this to mio/)).toHaveCount(0);
    expect((await sent(page, "team")).filter((message: any) => message.change).map((message: any) => [message.issue, message.change.kind])).toEqual([[12, "hand_over"], [12, "withdraw"]]);
  });

  test("the person's own computers share through an address that is entered here", async ({ page }, info) => {
    expect(await sent(page, "own_machines")).toEqual([]);
    await openSettingsTab(page, "system");
    const card = page.locator("[data-settings-own-computers]");
    await expect(card.getByRole("button", { name: "Connect my computers", exact: true })).toBeEnabled();
    await expect(card.getByLabel("Repository address")).toBeHidden();
    await card.getByText("Use another git repository", { exact: true }).click();
    const connect = card.getByRole("button", { name: "Connect", exact: true });
    await expect(connect).toBeDisabled();
    const address = "https://github.com/octo/a-private-repository-for-my-own-computers.git";
    await card.getByLabel("Repository address").fill(address);
    await connect.click();
    await expect(card.getByText(address)).toBeVisible();
    await expect(card.getByText("Order the desk")).toBeHidden();
    await card.getByText("Requests and work", { exact: true }).click();
    await expect(card.getByText("Order the desk")).toBeVisible();
    await expect(card.getByText("#412 Sign-in fails after a restart")).toBeVisible();
    for (const [width, height] of WIDTHS) {
      await page.setViewportSize({ width, height });
      await card.getByText("Requests and work", { exact: true }).scrollIntoViewIfNeeded();
      expect(await page.locator(".settings-body").evaluate(node => node.scrollWidth <= node.clientWidth),
        `the address does not push the card wider at ${width}px`).toBe(true);
      const shot = info.outputPath(`settings-own-computers-${width}.png`);
      await page.screenshot({ path: shot });
      await info.attach(`settings-own-computers-${width}`, { path: shot, contentType: "image/png" });
    }
    await card.getByRole("button", { name: "Turn off", exact: true }).click();
    await expect(card.getByRole("button", { name: "Connect my computers", exact: true })).toBeVisible();
    expect((await sent(page, "own_machines")).map((message: any) => message.action)).toEqual(["status", "connect", "turn_off"]);
  });

  test("detailed records are turned on, read in full and only then saved", async ({ page }, info) => {
    expect(await sent(page, "developer_mode")).toEqual([]);
    await openSettingsTab(page, "metrics");
    const panel = page.locator('[data-settings-panel="metrics"]');
    const mode = panel.getByRole("switch", { name: "Developer Mode", exact: true });
    await expect(mode).not.toBeChecked();
    await mode.click();
    await expect(mode).toBeChecked();

    await panel.getByLabel("What to record").selectOption("sent");
    await panel.getByRole("button", { name: "Record", exact: true }).click();
    await expect(panel.getByText(/^Recording until/)).toBeVisible();
    await panel.getByRole("button", { name: "Stop", exact: true }).click();
    await expect(panel.getByRole("link", { name: "Save file", exact: true })).toBeHidden();
    await panel.getByRole("button", { name: "Review", exact: true }).click();
    await expect(panel.getByLabel("Recorded data")).toContainText('"bytes":42');
    for (const [width, height] of WIDTHS) {
      await page.setViewportSize({ width, height });
      await panel.getByRole("link", { name: "Save file", exact: true }).scrollIntoViewIfNeeded();
      expect(await page.locator(".settings-root .settings-body").evaluate(node => node.scrollWidth <= node.clientWidth),
        `the recorded data does not widen the screen at ${width}px`).toBe(true);
      const shot = info.outputPath(`settings-developer-mode-${width}.png`);
      await page.screenshot({ path: shot });
      await info.attach(`settings-developer-mode-${width}`, { path: shot, contentType: "image/png" });
    }
    const download = page.waitForEvent("download");
    await panel.getByRole("link", { name: "Save file", exact: true }).click();
    expect((await download).suggestedFilename()).toMatch(/^gwt-developer-mode-.*\.jsonl$/);
    await panel.getByRole("button", { name: "Discard", exact: true }).click();
    await expect(panel.getByRole("button", { name: "Record", exact: true })).toBeVisible();
  });

  test("the notifications of this computer are read once their tab opens, and saved from there", async ({ page }) => {
    expect(await sent(page, "native_notification_permission")).toEqual([]);
    expect(await sent(page, "get_notification_settings")).toEqual([]);
    await openSettingsTab(page, "board");
    const panel = page.locator('[data-settings-panel="board"]');
    await panel.getByRole("switch", { name: "Quiet hours", exact: true }).check();
    expect((await sent(page, "update_notification_settings")).at(-1).settings.quiet_hours)
      .toEqual({ enabled: true, start: "22:00", end: "07:00" });
    expect(await sent(page, "native_notification_permission"), "opening the tab never asks")
      .toEqual([{ kind: "native_notification_permission", ask: false }]);
    await expect(panel.getByText("All messages are kept on this computer. Sharing adds a copy on GitHub.", { exact: true })).toBeVisible();
  });

  test("board-remote-discussion-sync AC-030: messages are shared only after the page said who can read them", async ({ page }, info) => {
    await openSettingsTab(page, "board");
    const panel = page.locator('[data-settings-panel="board"]');
    const share = panel.getByRole("switch", { name: "Share on GitHub Discussions", exact: true });
    await expect(share).not.toBeChecked();
    await expect(panel.getByText("Kept on this computer.", { exact: true })).toBeVisible();
    const pictures = async (name: string, shown: any) => {
      for (const [width, height] of WIDTHS) {
        await page.setViewportSize({ width, height });
        await shown.scrollIntoViewIfNeeded();
        expect(await page.locator(".settings-body").evaluate(node => node.scrollWidth <= node.clientWidth), `${name} fits ${width}px`).toBe(true);
        const shot = info.outputPath(`${name}-${width}.png`);
        await page.screenshot({ path: shot });
        await info.attach(`${name}-${width}`, { path: shot, contentType: "image/png" });
      }
    };
    await share.click();
    const ask = panel.getByRole("group", { name: "Other people will be able to read these messages" });
    await expect(ask).toContainText("octo/app is public: everybody on the internet can read them.");
    await expect(share).not.toBeChecked();
    await pictures("settings-share-ask", ask.getByRole("button", { name: "Share them", exact: true }));
    await ask.getByRole("button", { name: "Do not share", exact: true }).click();
    await expect(ask).toBeHidden();
    expect(await sent(page, "update_board_discussions")).toEqual([]);

    await share.click();
    await ask.getByRole("button", { name: "Share them", exact: true }).click();
    await expect(share).toBeChecked();
    await expect(panel.getByRole("alert")).toContainText("Discussions are off in octo/app.");
    await expect(panel.getByText("3 messages not on GitHub yet.")).toBeVisible();
    await pictures("settings-shared", panel.getByRole("alert"));
    await panel.getByRole("button", { name: "Try again", exact: true }).click();
    await expect(panel.getByText(/^Last checked /)).toBeVisible();
    const category = panel.getByLabel("Discussions category");
    await category.fill("Ideas");
    await category.press("Enter");
    await share.click();
    await expect(panel.getByText("Kept on this computer.", { exact: true })).toBeVisible();
    expect((await sent(page, "update_board_discussions")).map(({ enabled, category: name }: any) => enabled ?? name)).toEqual([true, "Ideas", false]);
  });

  test("tools-and-accounts FR-031: this project uses the same accounts, or chooses its own", async ({ page }, info) => {
    await openSettingsTab(page, "issues");
    const panel = page.locator("[data-project-accounts]");
    const picture = async (name: string) => {
      await panel.scrollIntoViewIfNeeded();
      const shot = info.outputPath(`${name}.png`);
      await page.screenshot({ path: shot });
      await info.attach(name, { path: shot, contentType: "image/png" });
    };
    await expect(panel).toContainText("Same as this computer · 2 accounts");
    await picture("project-accounts-same");
    await panel.getByRole("radio", { name: /^Choose for this project/ }).click();
    await expect(panel).toContainText("2 chosen");
    const claude = panel.getByRole("checkbox", { name: /Claude/ });
    const codex = panel.getByRole("checkbox", { name: /ChatGPT|Codex/ });
    await codex.click();
    await expect(claude).toBeDisabled();
    await expect(codex).not.toBeChecked();
    await picture("project-accounts-chosen");
    await panel.getByRole("radio", { name: /^Same as this computer/ }).click();
    await expect(panel.getByRole("checkbox")).toHaveCount(0);
    await panel.getByRole("radio", { name: /^Choose for this project/ }).click();
    await expect(panel).toContainText("1 chosen");
    await expect(codex, "the earlier choice is back").not.toBeChecked();
    expect((await sent(page, "set_project_accounts")).map((message: any) => message.account_ids)).toEqual([
      ["claude", "codex"], ["claude"], null, ["claude"]]);
    expect(await page.locator(".settings-root .settings-body").evaluate(node => node.scrollWidth <= node.clientWidth)).toBe(true);
  });

  test("environment values stay hidden, and are read only once their tab opens", async ({ page }) => {
    expect(await sent(page, "load_profile")).toEqual([]);
    await openSettingsTab(page, "environment");
    const panel = page.locator('[data-settings-panel="environment"]');
    const token = panel.getByLabel("Set value for SERVICE_TOKEN");
    await expect(token).toHaveAttribute("type", "password");
    await panel.locator(".profile-computer summary").click();
    await expect(panel.locator('[data-env-key="PATH"]')).toBeVisible();
    expect(await panel.innerText()).not.toContain(SECRET);
    await panel.getByRole("button", { name: "Show the value of SERVICE_TOKEN" }).click();
    await expect(token).toHaveAttribute("type", "text");
    await expect(token).toHaveValue(SECRET);
    await panel.getByRole("button", { name: "Hide the value of SERVICE_TOKEN" }).click();
    await expect(token).toHaveAttribute("type", "password");
  });
});
