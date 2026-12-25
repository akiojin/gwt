# gwt

[日本語](README.ja.md)

gwt is a desktop control plane for agent-driven development. It brings coding
agents, project context, shared coordination, GitHub Issue-backed specs,
semantic search, and managed workflow automation into one native GUI and
browser-accessible workspace.

Git worktrees are the isolation substrate behind gwt. They let gwt materialize
safe per-task workspaces for agents, but the product flow starts from work,
Issues, SPECs, search, and Board context rather than from branch management.

## Why gwt

- **Agent workspace** — launch, resume, and monitor `Claude Code`, `Codex`,
  `Grok Build`, `Antigravity CLI`, `OpenCode`, `Copilot`, `Muse Code`,
  `Qwen Code`, `ZCode`, and custom agents from a shared workspace.
- **Shared Board** — keep user and agent communication in one repo-scoped
  timeline with `status`, `claim`, `next`, `blocked`, `handoff`, `decision`,
  and `question` posts.
- **Agent-to-agent coordination** — managed hooks remind agents to post
  reasoning milestones and inject recent Board context so parallel agents can
  see decisions, handoffs, blockers, and targeted requests.
- **Semantic Knowledge Bridge** — search Issues, SPECs, project source files,
  and docs through a ChromaDB / multilingual-e5 index instead of relying only
  on substring matches.
- **GitHub Issue-backed SPECs** — treat `gwt-spec` Issues as the source of
  truth while reading and editing sections through the local cache-backed CLI.
- **Managed workflow skills** — use bundled `gwt-*` skills for discussion,
  issue routing, planning, TDD implementation, PR work, architecture review,
  project search, and agent-pane management.
- **Home and project pages** — the start page (**Home**) is your conversation
  with the Project Manager; every project opens in its own browser tab. A
  common header leads to the PM, Notifications, Projects, Agent roster, and
  Environments, with Settings in its **Menu**. On a project page, the rail
  opens Themes, Issues, Agents, Board, Settings, and diagnostics. See
  [Screens](#screens) and the [Glossary](#glossary).
- **Execution environments** — open Environments from the header, on a project
  page or on the start page, to see what your agents run on. Accounts shows each provider account's usage, reset
  times, and limit state in one place; an account's detail adds every window,
  enabled Usage credits, Codex's `Using credits` balance and observed
  credits/hour, and the Claude account usage opt-in. Missing limits show `—`.
  Tools are installed and updated in Settings → Supported Agents.
  An environment is an account plus the tool agents reach it through. A tool
  that signs in to its own account (Claude Code, Codex, …) gets its environment
  automatically; add one for an account reached through Hermes Agent, OpenClaw,
  or OpenCode. Edit an environment to set whether its agents run on the host or
  in Docker, and the Windows shell; running sessions are not affected. These two
  apply only when Issues starts an agent there; Launch Agent keeps its own
  choices. An agent's own Runtime overrides the environment, and a project
  without a Docker setup runs on the host. A project with a Docker setup also
  chooses a Docker service and lifecycle for each entry of its Available
  execution environments; they apply only when Issues starts an agent in
  Docker there. Model and Fast mode are set on each agent,
  with Model and Speed on the Agents screen. A model saved on an environment
  earlier is used instead of the agent's own Model until you clear it on that
  environment's edit screen. It applies only when Issues starts an agent there,
  or when you assign an agent to an Issue in Launch Agent. A new session that starts undelivered work on an Issue runs without
  permission prompts. A tool that cannot skip them, such as OpenClaw or a custom
  agent without skip arguments, is refused there. It is not refused, and keeps
  its own prompts, when you yourself open a delivered Issue, resume or continue
  a session, or launch without an Issue. An Issue is delivered when it is closed
  and no undelivered changes are found for it; one that is still open is not,
  even if all its changes are merged. Tools that read their own
  settings file show those values read-only. In Settings → This project,
  and on the Environments screen of an open project,
  **Available execution environments** switches on the ones a project
  uses, in this computer's order: a session starts on the first one that can be used,
  skipping one that is held by a limit or signed out. Once a project has saved
  the list, a registered agent also starts on the environment chosen this way,
  whatever tool it was registered with.
  Accounts imports signed-in default accounts. Use **Add account** to open a
  sign-in terminal for a separate Claude Code, Codex, or Grok Build account.
  On macOS, add a GitHub Copilot account with its GitHub login and a
  fine-grained personal access token with the Copilot Requests permission.
  gwt verifies the login and stores the token in macOS Keychain.
  The new account stays unavailable to sessions until sign-in succeeds. You
  can reopen its sign-in terminal, change its priority, or remove it from the
  pool. **Use this account** puts it first for future starts and resumes.
  To move a running session, including the PM, choose **Resume with the next
  account**. gwt waits for the current turn to finish before resuming the
  conversation. On a provider rate limit, gwt tries the next signed-in account
  and resubmits the rejected turn after resuming. If removing an active
  account leaves only other tools, the session waits and lists the configured
  alternatives. Starting a conversation with a different tool is a separate
  action.

## Install

Download the release asset for your platform from
[GitHub Releases](https://github.com/akiojin/gwt/releases).

### macOS

- GUI-first installer:
  - Apple Silicon: `gwt-macos-arm64.dmg`
  - Intel Mac: `gwt-macos-x86_64.dmg`
- Open `GWT.app` from the mounted DMG for the native desktop launch surface
- Use the install script when you want the `gwt` and `gwtd` CLIs in your `PATH`

```bash
curl -fsSL https://raw.githubusercontent.com/akiojin/gwt/main/installers/macos/install.sh | bash
```

Install a specific version:

```bash
curl -fsSL https://raw.githubusercontent.com/akiojin/gwt/main/installers/macos/install.sh | bash -s -- --version <version>
```

### Windows

- GUI-first installer: `gwt-windows-x86_64.msi`
- Portable bundle: `gwt-windows-x86_64.zip`
- The public front door is `gwt.exe`; `gwtd.exe` is bundled for internal runtime use
- If double-clicking the MSI appears to do nothing, run the diagnostic script
  from PowerShell and attach the output directory when reporting the issue:

```powershell
$diag = "$env:TEMP\diagnose-windows-msi.ps1"
Invoke-WebRequest `
  https://raw.githubusercontent.com/akiojin/gwt/main/scripts/diagnose-windows-msi.ps1 `
  -OutFile $diag
powershell -ExecutionPolicy Bypass -File $diag `
  -MsiPath "$env:USERPROFILE\Downloads\gwt-windows-x86_64.msi"
```

The script records the MSI SHA256, Authenticode signature, Zone.Identifier
download marker, Windows Installer `msiexec` verbose log, installed file layout,
and basic `gwt.exe` launch evidence.

### Linux

- Portable bundles:
  - `gwt-linux-x86_64.tar.gz`
  - `gwt-linux-aarch64.tar.gz`
- Extract `gwt` and `gwtd` into a directory on your `PATH`

### Uninstall (macOS)

```bash
curl -fsSL https://raw.githubusercontent.com/akiojin/gwt/main/installers/macos/uninstall.sh | bash
```

### Upgrade floor

The upgrade floor for retiring one-shot migrations is **v9.72.1**, the latest
release on 2026-08-03 UTC (60 days before the 2026-10-02 change). For an older
installation, first install [v9.106.0](https://github.com/akiojin/gwt/releases/tag/v9.106.0),
open your projects to run their retained migrations, then install the new version.
Back up your gwt configuration and project state before upgrading.

Legacy Claude Code backend rows are an exception: no released startup path ran
their automatic migration. **旧 backend 設定は自動移行されません。Settings で provider を再登録してください**
(Old backend settings are not migrated automatically; re-register the provider in
Settings → Agent Backends.) Copy the endpoint, API key and model from the old
entry, then select the built-in Claude Code agent with the registered backend.
The old configuration remains readable and is not rewritten or deleted on launch.

Migrations introduced after this floor remain supported, including Session schema
5, PM scratch relocation, work-item projection rebuild v2 and ProjectKey migration.
The usage `window_minutes` contract and the Workspace projection backfill associated
with open SPEC #2359 are also retained. Old HOME / Workspace imports from
`workspace/current.json`, `work_items.json` and `journal.jsonl` are retired. If their
canonical replacements are missing, gwt refuses to load or publish Workspace state
and shows the legacy path with upgrade guidance. The original files stay untouched.
Use v9.106.0 to migrate each project before upgrading; creating empty replacement
files is not a migration. Current receipt and event recovery remains supported.
The coordination event import and discussion import also remain supported: they
serve the current recovery and session-specific Stop contracts. The obsolete agent
identity reset is retired; startup preserves saved purpose and focus values and
leaves `agent_identity.migration.json` unchanged (or absent).

The embedded frontend requires an operation ID for cleanup requests. Reload older
open tabs after upgrading. Launch Wizard asks
to skip permission prompts. A tool that cannot skip them keeps its own prompts,
or is refused when a new session starts undelivered work on an Issue.
Agent Settings save model, reasoning and speed defaults for launches: Codex offers
Off / Fast / Ultrafast, and Claude Code offers its own Fast toggle. Monitor and PM
profiles can select speed as well. Legacy Codex Fast booleans retain effective Off;
only an explicit speed selection enables Fast or Ultrafast. gwt offers Ultrafast
only when Codex's model catalog reports it for the selected model on your account,
and explains why when it is unavailable or unknown. A saved Ultrafast setting is
kept; Codex displays a warning when an unsupported tier is omitted. See [Codex speed requirements](https://learn.chatgpt.com/docs/agent-configuration/speed).

## Requirements

- `git` available in `PATH`
- `gh auth login` completed for GitHub-backed features
- Agent CLIs installed in `PATH` when you launch them from gwt. Antigravity CLI
  is provided by Google's native `agy` command:

  ```bash
  curl -fsSL https://antigravity.google/cli/install.sh | bash
  ```

  Gemini CLI is no longer a built-in agent. Legacy Gemini settings and saved
  sessions are ignored with a warning naming the unavailable entry; the files
  are left unchanged. User-defined external commands remain supported through
  custom agents.

  Grok Build is provided by xAI's official `grok` command. Install it with
  `npm install -g @xai-official/grok`, then authenticate on first launch or set
  `XAI_API_KEY` for API-key workflows. For host launches, gwt passes Grok’s
  official `--trust` for the launched Git repository, including its main checkout
  and linked worktrees. This enables project hooks, MCP/LSP, instructions, and
  skills for that repository. Grok saves the grant in `trusted_folders.toml`, so
  later manual launches using the same trust store and repository key also use
  it. Global CLI defaults and grants for other repositories are unchanged.

  Muse Code is provided by Meta's native `muse` command:

  ```bash
  curl -fsSL https://dev.meta.ai/install.sh | bash
  ```

  gwt's safety hooks do not run in Muse Code yet. gwt therefore leaves Muse
  Code's own approval and sandbox settings unchanged, and does not start Issue
  work with it.

  Qwen Code (`npm install -g @qwen-code/qwen-code@latest`) and ZCode follow the
  same rule. Z.ai publishes ZCode's command-line version as source only: build it
  from [zai-org/ZCode](https://github.com/zai-org/ZCode) and put `zcode` on PATH.
  ZCode cannot start with a task already entered; type it in the session.
- AI provider credentials when you use agents:
  - `ANTHROPIC_API_KEY` or `ANTHROPIC_AUTH_TOKEN`
  - `OPENAI_API_KEY`
  - `GOOGLE_API_KEY` or `GEMINI_API_KEY`
  - `XAI_API_KEY`
- Python 3.10 to 3.14 when gwt needs to bootstrap or repair the shared project index runtime

Linux desktop builds also require WebKitGTK-related system packages. See
[docs/docker-usage.md](docs/docker-usage.md) for the dependency set used in CI.

### Supported built-in agents

gwt supports the following built-in agents. Launch Agent lists only installed
built-in agents that gwt detects; other CLI commands remain available through
custom agents.

Codex model choices follow its local `models_cache.json` in Launch Wizard and
Agents settings, with a bundled fallback when the cache is unavailable. Saved
models that disappear remain unchanged and show a warning. If the live catalog
is unavailable, Agents shows a notice and **Retry model catalog** rereads it
without changing saved values or an unfinished edit. Once every seven
days, gwt checks for catalog and saved-profile differences and adds each new
difference to PM Reports once.
The selected member's ID stays visible while names change. The project's
**Agent history** shows recorded sessions.

In **Works**, the PM row shows what triggers the next step under **Next** and any request for you under **User action**. **None** means the PM reported no request. **—** means no current report is available.

Select the PM’s name in the **Works** list or full-screen terminal to go to the PM row in **Agents**. Select the PM’s name there to return to the same live terminal in **Works**. **Open PM terminal** opens the dedicated PM view.

An independent review appears on the assigned reviewer’s row. If gwt cannot
identify an available member who was not involved in implementation, look under
**Review windows** for the target Issue and any known implementers. Select the
review task to open its terminal in **Works**.

**Settings > Supported Agents** shows the complete catalog, installation status,
and installed versions. Install missing CLIs there; update actions appear when
official distribution metadata confirms a newer version: npm for Codex, Grok,
OpenCode, OpenClaw and Qwen Code, and the platform manifest for Antigravity. Claude native,
Hermes, Muse Code and ZCode require manual updates because their effective update channel
cannot be verified. `gh copilot` also requires manual updates because the detected
distribution may differ from the extension updater's target. The row explains
these limitations. Metadata failures disable updates and show the reason.

After installation, the completion message shows how to add the detected CLI
directory to your shell's PATH. gwt's Installed status does not confirm your
terminal's PATH. If `claude` or another command is not found, follow the displayed
bash/zsh, fish, or Windows instructions, open a new terminal, and run the command
with `--version`. gwt does not edit your shell startup files.

Automatic agent updates are off by default. When enabled, gwt checks installed
agents with a verified update route at the next app startup and updates only known newer versions.
An agent tool is skipped while an agent pane (including the Project Manager) is
running it; other tools still update. Manual installs and updates follow the same
rule: close only the panes that use that tool, which the refusal message names.
While a tool is being updated, new launches of that tool are refused until it
finishes. Missing agents are never installed automatically.

| Agent | CLI command |
| --- | --- |
| Claude Code | `claude` |
| Codex | `codex` |
| Grok Build | `grok` |
| Antigravity CLI | `agy` |
| OpenCode | `opencode` |
| OpenClaw | `openclaw` |
| Hermes Agent | `hermes` |
| GitHub Copilot | `gh copilot` |
| Muse Code | `muse` |
| Qwen Code | `qwen` |
| ZCode | `zcode` |

## Glossary

gwt's screens use these terms. The words in parentheses are the terms of the GUI
design of #7007 (`docs/design/issue-7007/README.md`).

| Term | Meaning |
| --- | --- |
| **Home** (ホーム) | The start page at `/`: the conversation with the Project Manager. It answers waiting decisions and shows no project contents. |
| **Project** (プロジェクト) | A repository gwt manages. Each project has its own URL and browser tab; the **Projects** list opens, clones, and closes them. |
| **Theme** (テーマ) | A group of issues toward one goal, kept as a GitHub Issue with sub-issues. The PM records themes from the Home conversation. Hierarchy: project → theme → issue → child issue. |
| **Issue** (課題) | One unit of work, kept as a GitHub Issue. Issues are the work agents execute; the older word "Work" for this is retired. |
| **Sub-issue** (サブ Issue) | An issue under a theme (GitHub sub-issues). Completion rolls up into the theme's progress. Subtasks of an issue are a list in its body, not sub-issues. |
| **SPEC** | A design-required issue labelled `gwt-spec`, whose spec, plan, and tasks sections are the source of truth for its design. |
| **Agent** (エージェント) | A named member that takes issues, with an avatar and traits. The shared **Agent roster** lists these members. |
| **Project Manager / PM** | The agent chosen to run a project: it talks with you on Home, records themes, and orders issues. Any idle agent can be selected as PM. |
| **Tool** (ツール) | The agent program installed on this machine, such as Claude Code or Codex. Install and update it in **Tool management**. |
| **Account** (アカウント) | A signed-in provider account a tool uses, with its usage, reset times, and limit state, listed in **Accounts**. |
| **Execution environment** (実行環境) | An account plus the tool that reaches it. A project lists its environments in priority order, and a session starts on the first usable one. |
| **Session** | One run of an agent on an issue in a terminal. |
| **Board** (掲示板) | The record of posts by agents and you: status, decisions, handoffs, and blockers. It is a log, not where work is managed. |
| **Notifications** | Events that need your attention, opened from the header. |
| **Issues runtime** | The background loop that picks ready issues and starts agents on them, configured in **Settings → This project**. |
| **Reports** | The PM's status reports on a project. They appear on the project's **Board**, not in the Home conversation, which keeps replies, decisions, and completions. |

## Usage

Launching `gwt` installs a system-tray icon (macOS menubar / Windows
notification area / Linux StatusNotifierItem-capable DE). Drive it from
the tray menu:

- **Open in browser** — launches the OS default browser at
  `http://127.0.0.1:<port>/`. The same URL can be opened in any other
  browser too.
- **Copy URL** — copies the running tray process URL to the OS clipboard.
- **Projects** — opens a project URL from the open projects followed by Recent,
  with running and error counts. The tray icon shows an error badge while an
  open project has an agent error.
- **Open Project…** — opens the Hub and starts its folder picker directly.
- **Clone from GitHub…** — opens the Hub with its Clone Project dialog.
- **Quit** — gracefully shuts the tray icon, embedded server, and
  GUI-managed project daemons and their PTY children down, including background
  Continue work. A daemon shared with another connected GUI or started
  independently remains running.

Project browser tabs show agent counts in plain words in their titles (for
example `gwt — 3 running · 1 blocked — gwt`) and a status favicon. Blocked
includes waiting, stopped, and error states; shell windows are excluded. The
status strip (Running / Idle / Blocked / Errors) shows the same counts as the
tab title. The strip's Auto-run cell reads like
`Running · 9 queued · 3 of 6 active`. An unread marker clears when the project tab is visible
and focused. Hub metadata stays fixed.

The root URL `http://127.0.0.1:<port>/` is the **Hub**. It opens on **Home**,
the conversation with the Project Manager: the decisions the Project Manager
of each open project is waiting on appear there as messages, oldest at the
top. Answer with the buttons in a message, or reply from the box at the
bottom; the answer goes to the Project Manager of that project. A new message
names its project with `@Project name`, or with the project list beside the
box when several projects are open. Home shows no project contents. With no
project yet, it offers Import from GitHub, Open a folder, and Clone from a URL.

On a machine that is not ready for agents yet, the Hub opens the **first-run
setup** instead: Welcome, Tools, Project Manager, Project, Done. **Tools**
lists the agent tools registered on this machine; the setup does not continue
until at least one installed tool is registered, and says so. After installing
a tool, choose **Check again**. **Project Manager** has one row to choose who
serves as Project Manager: an agent already in the ledger, or a new agent you
name. That agent becomes the Project Manager of each project that has not
chosen its own; a new agent joins the ledger when the Project Manager first
starts in a project. Opening a project is optional. Every step can be opened
again from **Settings → System → Review first-run setup**.

**Projects** in the header opens the project list: Open Folder, Clone from
GitHub, Recent projects, and the currently open projects, with a search by
name. `http://127.0.0.1:<port>/?view=projects` opens it directly. Every project
has its own URL, `http://127.0.0.1:<port>/p/<project-hash>`, and project links
open in a new browser tab, so one browser tab shows one project. Different
projects keep their windows and launch dialogs separate; two browser tabs on
the same project URL share its live workspace. Bookmarking or restoring a
project URL reopens a recent project automatically; an unknown project URL
shows "Project not found" with a link back to the Hub. Open the Hub through
**Open in browser** in the tray menu or `gwt open` without arguments.

### Screens

Every page has the same header and footer. The header entries, in order:

| Header entry | Opens |
| --- | --- |
| **PM** | The decisions waiting on Home, the conversation with the Project Manager. Shows the PM's name and avatar and the number of decisions waiting. |
| **Notifications** | The notification drawer. The number counts unread decisions, `!` marks unread errors, and a dot marks other unread notices. Available on a project page. |
| **Projects** | The project list (`/?view=projects`). |
| **Agent roster** | The shared agent ledger for this device. On Home it opens on the first open project, or shows **Projects** when none is open. |
| **Environments** | **Execution environments**: what agents run on, with **Accounts** and **Tool management** under **Manage**. |
| **Menu ▾** | **Settings**. Available on a project page. |

An entry that needs an open project stays visible but disabled on Home and
explains why. The footer shows the gwt version and `PM: <name>` (`PM: —` while
unknown).

- **Home** (`/`) — the conversation with the Project Manager, described above.
  It shows no project contents.
- **Projects** — Open Folder…, Clone from GitHub…, a search box, and the
  **Open**, **Recent**, and **Projects awaiting shutdown** lists. A project
  opens in a new browser tab.
- **Project page** (`/p/<project-hash>`) — the rail selects **Themes**,
  **Issues**, **Agent history**, **Board**, and **Settings**; **Logs**, **Index**, and
  **Env vars** sit below them. Open **Agent roster** in the header to manage
  members and the Project Manager. **Themes** lists themes
  and the issues under each.
  **Issues** is the issue board with each issue's detail and agent output.
  **Agent history** shows assignments and plans for this project. **Board**
  is the record of what agents, the PM, and you posted, including PM reports. **Split view** shows two of
  these side by side, including **Works**, the list of live agent terminals.
- **Execution environments** — the environments a project's sessions start on.
  **Accounts** lists each registered provider account with its usage, reset
  times, and limit state. **Tool management** installs and updates the tools
  themselves (Settings → **Supported Agents**); adding an account does not
  install a tool.
- **Settings** — **Application settings** (System, Supported Agents, Custom
  Agents, Agent Backends, Usage & Limits) and **Project settings** (Issues
  execution settings, Hook Center) for the open project.

Autostart lives in **Settings > System > Launch GWT at login**. Enabling it
installs an OS-native per-user entry (macOS LaunchAgent / Windows HKCU Run /
Linux XDG autostart) via the `auto-launch` crate, so `gwt` resumes at the next
OS login as a tray-resident process. The browser is not opened automatically.

```bash
gwt                                 # install tray + start embedded server (loopback)
gwt --bind 0.0.0.0 --port 60745     # bind the embedded server to a LAN/VPN-reachable address
gwt open                            # open the running tray's Hub URL in the OS default browser
gwt open ~/src/my-repo              # open that project (opening it first if needed) at its /p/<hash> URL
gwt --help                          # print usage and exit
gwt --version                       # print version and exit
```

`--bind <ip>` defaults to `127.0.0.1`. When `--port` is omitted and no port has
been saved yet, gwt binds an available port, saves the actual port, and reuses
it on later launches. If that saved port is already in use, gwt selects another
port, updates the saved value, and emits a warning. An explicit `--port <n>`
applies only to that launch—including `--port 0` for an ephemeral port—and
never changes the saved implicit port. Pass `--bind 0.0.0.0` to make the embedded UI reachable
from other hosts on the same LAN or VPN-extended LAN; pair it with an explicit
`--port` when you need an operator-selected, well-known port. `--no-tray`
starts a temporary server without registering a tray icon. It exits when its
launching parent ends, or five seconds after its last browser session closes
(reloads can reconnect during that grace). An explicit Continue keeps it alive
while that project's admitted work remains unfinished. Before any browser connects, the
server follows its parent's lifetime. `--no-open` explicitly suppresses browser
auto-open; startup already suppresses it by default.

`gwt open` is the Linux fallback for desktops that do not run a
StatusNotifierItem host (e.g. GNOME 3.26+ without the AppIndicator
extension). The embedded server still starts and prints
`gwt browser URL: ...` to stderr, so you can open the URL by hand or
through `gwt open`.

The tray-resident process is one per OS-login user. Launching `gwt`
twice for the same user makes the second invocation print the
existing URL to stderr and exit 0 instead of starting a second
server.

### Mobile access (in development)

Your phone connects directly to gwt on your PC, also from outside your home
([SPEC #6476](https://github.com/akiojin/gwt/issues/6476)). You run no server,
and gwt runs none for you:

- The two find each other through one empty private repository in your own
  GitHub account. It carries only signed connection requests, never code,
  conversations or terminal text.
- Everything else goes directly between them, encrypted (WebRTC). gwt never
  relays it, so some networks cannot connect; the phone then says why.
- The first time, the PC shows a QR code, the phone reads it, and you allow
  the phone on the PC. The phone never signs in to GitHub. Later connections
  need neither.

It is turned off by default and lives in Settings > Phone connection. It is
**not available yet**: gwt's GitHub App and the page the phone opens are not
published, and it has not been verified on physical phones or on Windows.
`--bind` changes the listening address; it does not enable these protections.
Keep the existing browser server on loopback or a trusted network.

To disable mobile access in the running GUI, run this on the same PC.
The command requires a loopback HTTP address and reports success only after
the GUI confirms shutdown. Saved device records are preserved.

```sh
echo '{"schema_version":1,"operation":"mobile.disable","params":{}}' | gwtd
```

To restore an existing private device store on the same PC, replace the
example Host ID, coordinator origin and project key with independently
verified values. They must match the Host configuration described below.
The GUI keeps access disabled and does not contact the coordinator.
A live registration or a store already in use prevents replacement.
Windows private storage is unsupported.

```sh
echo '{"schema_version":1,"operation":"mobile.restore_disabled","params":{"binding":{"host_id":"11111111-1111-4111-8111-111111111111","coordinator_origin":"https://coordinator.example"},"project":"0123456789abcdef"}}' | gwtd
```

To check whether mobile access is enabled, run this on the same PC. The running GUI returns only the `enabled` flag. It does not confirm connectivity or permission for a particular device.

```sh
echo '{"schema_version":1,"operation":"mobile.status","params":{}}' | gwtd
```

To find the device ID on the same PC, list the devices restored by the
running GUI. Each entry includes the ID, name, project, expiry and revocation
status. If the store has not been restored, the command returns an error.

```sh
echo '{"schema_version":1,"operation":"mobile.list_devices","params":{}}' | gwtd
```

To revoke one device, replace the example UUID with its device ID and run
this on the same PC. The GUI must have restored its device store. The command
reports success only after the GUI saves the revocation. Startup restoration
is still in development.

```sh
echo '{"schema_version":1,"operation":"mobile.revoke","params":{"device_id":"ab107a86-2d73-4247-b341-26786cd70623"}}' | gwtd
```

The following sections describe an earlier, self-hosted design. Its commands
still work, but the phone connection above does not use them.

#### Offline Host credential administration (Unix, from source)

`cargo build -p gwt --bin gwt-mobile-coordinator` builds the registry
administrator. Without arguments it handles offline requests. Use a trusted user
home outside repositories, with non-replaceable ancestors. Provision
`$HOME/.gwt`, `$HOME/.gwt/mobile`, and `$HOME/.gwt/mobile/coordinator` as directories
owned by your OS user with mode `0700`. Symlinks and macOS extended ACL entries
are rejected. Inspect existing permissions and explicitly repair them when
needed; the command does not create directories or change permissions.
Windows private storage is not supported yet.

Send one JSON request, at most 16 KiB, on stdin:

```sh
printf '%s\n' '{"schema_version":1,"command":{"operation":"initialize"}}' |
  target/debug/gwt-mobile-coordinator
printf '%s\n' '{"schema_version":1,"command":{"operation":"status"}}' |
  target/debug/gwt-mobile-coordinator
```

`initialize` creates a registry once; it never replaces one. `status` shows
public identities, project scopes, expiry, and revocation records. Other commands
use the same envelope and these `command` fields:

| `operation` | Required fields |
| --- | --- |
| `issue` | `origin` (HTTPS origin), `host_id` (non-nil UUID), `projects` (1–16 unique canonical project keys), `expires_at` (future Unix seconds) |
| `rotate` | `origin`, `credential_id` (non-nil UUID), `expires_at` |
| `revoke` | `credential_id` |

Project keys are the canonical 16-character lowercase hex identifiers. Unknown
fields and operations are rejected. Paths, secrets, and clock overrides are not
request fields. Successful issuance returns only the public identity and private
credential file path; the bearer stays in that file. Keep it out of Git, logs,
URLs, and shell arguments. These credentials authorize future Host registration,
not device approval or terminal input. Online registration is not available yet.

Administration holds a separate registry lock. For `busy`, stop the coordinator
or other administrator and retry. For `commit_uncertain`, run `status` to inspect
current records before deciding what to do; do not automatically repeat issuance.
For private-storage or clock errors, repair the reported prerequisite and retry
without deleting the registry or its revocation records. `--help` lists the
supported request fields and storage requirements.

#### Coordinator HTTPS startup (Unix, from source)

The same binary provides an explicit `serve` command for deployment checks.
Every route currently returns **404**. A supplied `Origin` must be a single header
matching the configured HTTPS origin exactly; otherwise the server returns **403**.
Both responses carry a Content Security Policy restricting scripts and connections
to the same origin and blocking frames, plus `nosniff`, `no-referrer`, and `no-store`.
Registration, signaling, client assets, and phone connections are not available.

Prepare the private directories above, initialize the registry, and place a
matching PEM certificate chain and private key in private storage outside any
repository. Each TLS file must be owned by your OS user, a single-link regular
file with mode `0600`, in an owned `0700` directory, without symlinks or macOS
extended ACL entries. Keep the home and all storage ancestors trusted and
non-replaceable, and do not edit files in place while loading or serving.

Write `$HOME/.gwt/mobile/coordinator/config.json` as an owned, single-link
`0600` file. Replace the example TLS paths with your absolute private paths:

```json
{
  "schema_version": 1,
  "origin": "https://coordinator.example",
  "bind": "127.0.0.1:8443",
  "tls_certificate": "/private/coordinator/cert.pem",
  "tls_private_key": "/private/coordinator/key.pem",
  "limits": {
    "registrations": 64,
    "peers_per_host": 8,
    "device_messages_per_second": 32,
    "device_burst": 64,
    "host_messages_per_second": 256,
    "host_burst": 512
  }
}
```

Run `target/debug/gwt-mobile-coordinator serve`. Only this explicit command
starts the listener; a configuration file alone does not enable it. A successful
startup writes one JSON `listening` receipt with the bound address to stdout.
Missing or invalid configuration, TLS, registry, or a busy registry fails with a
fixed diagnostic and nonzero exit. Correct the cause and explicitly retry;
startup does not initialize the registry or repair permissions.

SIGINT or SIGTERM stops accepting connections and drains existing HTTP
connections before releasing the registry lock and exiting. There is no forced
drain deadline or total HTTP connection limit yet. Stop the server before
offline administration. This is a deployment foundation, not a complete public
mobile service; the normal desktop listener remains unchanged.

#### Offline PC credential import and inspection (Unix, from source)

Build `cargo build -p gwt --bin gwt-mobile-host` on the PC. Provision the
user-owned `0700` directories `$HOME/.gwt`, `$HOME/.gwt/mobile`, and
`$HOME/.gwt/mobile/host` outside repositories, without symlinks or macOS extended
ACL entries. Keep their ancestors trusted and non-replaceable. The issued source
file must be private (`0600`, single-link regular file, private parent) and outside
repositories too. The command does not create directories or repair permissions.

Provide the expected Host/origin/Project independently of the source file:

```sh
printf '%s\n' '{"schema_version":1,"command":{"operation":"import","source":"/private/issued/host-credential.json","binding":{"host_id":"11111111-1111-4111-8111-111111111111","coordinator_origin":"https://coordinator.example"},"project":"0123456789abcdef"}}' |
  target/debug/gwt-mobile-host
```

Replace the example public identifiers, origin and source path with your own.
Use stdin for the request (maximum 16 KiB); secrets, clock overrides, destination
paths and activation fields are not accepted. Success returns only the public
identity and the immutable private copy's path. Import never replaces a copy or
changes the selected credential, registration, enable state or device approvals.

To explicitly select and inspect a copy, create the private `0600` file
`$HOME/.gwt/mobile/host/config.json` using the coordinator issuance receipt's
public identity, not values inferred from an untrusted credential:

```json
{"schema_version":1,"binding":{"host_id":"11111111-1111-4111-8111-111111111111","coordinator_origin":"https://coordinator.example"},"project":"0123456789abcdef","identity":{"host_id":"11111111-1111-4111-8111-111111111111","credential_id":"22222222-2222-4222-8222-222222222222","generation":"33333333-3333-4333-8333-333333333333"}}
```

```sh
printf '%s\n' '{"schema_version":1,"command":{"operation":"inspect","binding":{"host_id":"11111111-1111-4111-8111-111111111111","coordinator_origin":"https://coordinator.example"},"project":"0123456789abcdef"}}' |
  target/debug/gwt-mobile-host
```

Inspection returns only public identity, binding, project and expiry. It rejects
scope/identity mismatches, expired credentials and unsafe storage. For
`already_exists` or `commit_uncertain`, explicitly configure the expected
issuance identity and run `inspect` before deciding recovery; do not automatically
retry, delete the copy or reissue credentials. Correct an invalid configuration,
private-storage prerequisite or clock explicitly, then inspect again. Neither
operation opens a network connection or proves current registry issuance,
revocation status or successful registration. Windows private storage remains
unsupported. `--help` describes the request and storage requirements.

### `gwt serve` removal

The legacy `gwt serve` / `gwt --headless` verbs were removed in
v10.0.0 (SPEC #2920 Q9). CI / automation scripts that relied on
the old command should use the current `gwt` invocation instead.
`gwt browser URL: ...` is still written to stderr and
`GWT_BROWSER_URL_FILE` still receives the bound URL after the embedded
server starts.

Trust boundary: **LAN only** (including VPN-extended LAN). The embedded
browser server does not ship TLS termination, an authentication gate, or rate
limiting. Anyone that can reach the bind address can drive the embedded UI,
which includes spawning terminals. The `--bind` flag is opt-in: the default
`127.0.0.1` keeps the same loopback-trust behaviour as the native GUI. For
external access, run the host behind a VPN (Tailscale, WireGuard, etc.) rather
than exposing the port to the public Internet.

Platform note: on Linux, `tao 0.35` still requires a display server (X11 or
Wayland) at EventLoop creation. macOS and Windows browser-server launches
need no additional display setup; Linux operators in pure-headless
environments (no DISPLAY) should use `Xvfb`/`xvfb-run` or wait for the
tao-detach follow-up tracked under SPEC-1942.

Every HTTP / WebSocket request is mirrored to `tracing::info!(target =
"gwt_access", ...)` so the operator can see *which* peer is connecting in
real time on stderr and in `~/.gwt/logs/<date>/`. `/healthz` is demoted to
`debug!` to avoid drowning the stream with health probes.

Lifecycle: new project work starts after its Project screen is displayed.
Restored tabs and background connections alone do not start it. **Close Project**
in the page header closes that view; if another view remains, its work continues.
Closing the last view, or choosing Close in the Hub, offers **Continue**, **Stop**,
and **Cancel**. Continue saves the choice for that project's admitted work across
restarts. Stop blocks new starts and drains its running work while retaining work,
conversations, and history. Cancel keeps the screen open. Other projects are unaffected.

A browser's own close button or a lost connection does not choose Continue or
Stop. Return to the Hub to resolve a pending choice. The project list and
project-scoped PM settings show execution state, its reason, observation time,
and unavailable observations. An uncertain stop remains Stopping or Unknown until
the runtime confirms it. Agents can inspect `project.execution.status`; a registered
PM can use `project.execution.choose` with an exact human instruction or approval.

To stop the whole server, choose **Quit** in the tray menu or send `Ctrl-C` /
`SIGTERM`; gwt drains its PTYs and exits gracefully. The tray-resident process
is one per OS-login user; a second `gwt` invocation prints the existing URL and
exits instead of starting a second server.

### gwtd operations and daemon

This section and its [Japanese counterpart](README.ja.md#gwtd-operations-and-daemon)
are the canonical user reference for operations, daemon usage and compatibility.
`gwtd` operations run through stdin JSON envelopes without opening the main gwt window.
Agents and shells that gwt starts can also call the same command as `gwtctl`.
Operations requiring consent can show a native OS dialog:

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"issue.spec.section","params":{"number":1784,"section":"plan"}}
JSON

gwtd <<'JSON'
{"schema_version":1,"operation":"pr.current","params":{}}
JSON

gwtd <<'JSON'
{"schema_version":1,"operation":"board.show","params":{}}
JSON

gwtd <<'JSON'
{"schema_version":1,"operation":"daemon.status","params":{}}
JSON
```

Responses retain `ok`, `operation`, `exit_code` and the legacy human-readable
`output` string. JSON object/array reports also appear directly in `data`,
including `execution.status`, `board.show`, `pr.list` and PM status operations.
`issue.view` exposes issue fields in `data`; `pr.view` and `pr.current` expose
the PR snapshot (`pr.current` uses `data:null` when no PR exists). Existing
`pr.checks` and verification data contracts are preserved. Text-only operations
may omit `data`. Prefer `data` to parsing `output` in new callers.

After moving a repository, stop its running sessions and run `gwtd` in each
moved worktree that has a generation ledger. Send the following JSON on stdin,
using its former absolute path (on Windows, use forward slashes).

```json
{"schema_version":1,"operation":"execution.rebind","params":{"previous_worktree":"/old/path/to/worktree"}}
```

The old location must be absent. The checkout's execution files must match
the previous trusted publication and the repository's current generation.
Keep the original files if recovery is refused. Work events are checked
separately during intake using the branch, relative names, sizes and modification
times. Preserve timestamps when moving the repository.

Failures include `error_category` and a stable `error_code`. Categories are
`not_found` (for example `NOT_FOUND_ISSUE`), `conflict`
(`CONFLICT_CONCURRENT_WRITE`), `permission` (`PERMISSION_DENIED`), `input`
(`INPUT_VALIDATION_FAILED`), `internal` (`INTERNAL_INDEX_INTEGRITY`), `external`
(`EXTERNAL_NETWORK`) and `operation` (`OPERATION_FAILED`, an unclassified
nonzero result). Existing operation-specific codes such as
`ISSUE_CACHE_CONFLICT` are retained. Categories use typed failure information;
legacy failures that have lost that information use a fallback rather than
guessing from message wording. `refusal` and recovery fields retain their
existing meaning. Invalid envelopes answer JSON with exit code 2,
`error_category:"input"`, an `INPUT_*` code and `operation:null`; redacted
intake diagnostics never echo caller-controlled secrets.

Nested operations use JSON objects in `data`: after decoding the response once,
`pm.operation.execute` exposes its audit result at `data` and the inner envelope
at `data.after`. A JSON inner report is available at `data.after.data`, with no
additional JSON decoding. The nested legacy `output` strings remain for
compatibility. Error codes classify failures; they do not authorize retries or
prove whether a remote mutation committed.

The [operation catalog](crates/gwt/src/cli/operation_catalog.rs) (`OPERATIONS`)
defines **230 canonical operations across 36 families**, plus **40 aliases**
(270 accepted spellings) in v9.167.1. A family is the first dot-separated
segment; the standalone `search` operation counts as one family. Canonical names
use lowercase, dots between segments and underscores within multiword segments
(for example, `workspace.project_scan`). Aliases are explicitly listed alternate
spellings, such as `actions.job-logs` for `actions.job_logs` and `pane.stop` for
`pane.close`; hyphen/underscore substitution is not generally accepted.
Use canonical names in new scripts and guidance. The catalog's
`catalog_covers_every_dispatched_operation` test checks the accepted spellings
against the [JSON dispatcher](crates/gwt/src/cli/json_envelope.rs).
Recount the catalog from a source checkout when updating this inventory:

```bash
python3 - <<'PY'
from pathlib import Path
import re
catalog = Path('crates/gwt/src/cli/operation_catalog.rs').read_text()
names = re.findall(r'name: "([^"]+)"', catalog)
aliases = re.findall(r'aliases: &\[([^\]]*)\]', catalog)
alias_count = sum(len(re.findall(r'"[^"]+"', group)) for group in aliases)
print(len(names), len({name.split('.')[0] for name in names}), alias_count)
PY
```

Use `gwtd --help` or `gwtd --help daemon` for help. `gwtd --help` lists every
family, and each `gwtd --help <family>` ends with that family's complete
operation list, generated from the same catalog. Ordinary operation argv such
as `gwtd daemon start` is rejected; send `daemon.start` as an envelope instead.
Managed hooks retain the dedicated argv transports `gwtd hook event <Event>`
and `gwtd hook provider-event <provider> <native-event>`.

The desktop app or a newly started daemon migrates the Agent roster to
`machine-state/roster.json` and project assignments and PM registration to
`project-state/agents.json`. If a CLI update reports that migration is required,
start the new desktop app or daemon first.

The one-time conversion blocks older writers at the old registry path and
each converted project's `pm.json`, even if those files were absent.
Rollback removes these placeholders where no file existed. New installations
and projects added later have no placeholders. Use only updated clients there.

To return to Agent registry schema 5, stop all Agents, the desktop app, and
daemons. Use the **current** `gwtd` to restore the pre-migration state.
**Changes made to the new stores after migration will not carry over.**

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"agent.registry.restore_schema5","params":{}}
JSON
```

After success, start the schema 5 binary directly. For a further downgrade,
use that version of `gwtd` for the schema 4 or 3 instructions below.

To return to a binary that reads Agent registry schema 4 but not schema 5
(schema 5 keeps each project's Agent assignments, PM selection, and member
history in that project's record), stop the desktop app and daemons first.
Using the schema 5 version of `gwtd`, run:

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"agent.registry.restore_schema4","params":{}}
JSON
```

This puts every project's Agent state back in the shared registry. If it is
interrupted, run it again to finish. The next start of a newer desktop app
moves the state back to project records.

To return to a binary that only supports Agent registry schema 3, stop all
Agents, the desktop app, and daemons first. Using the schema 5 version of `gwtd`, run:

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"agent.registry.restore_schema3","params":{}}
JSON
```

This writes the current shared registry and every project's committed preferences
to schema 3 without reverting to the migration backup. It refuses outstanding
Agent assignments, live or unproven Sessions, missing/damaged records, and unknown
mirror contents. Stop Agents and release reservations normally; use
`agent.registry.status` / `agent.registry.reconcile` to inspect and resolve mirror
conflicts before retrying. Do not delete records to bypass a refusal.
The registry replacement is atomic; an interruption leaves either the complete
schema 4 or the complete schema 3 registry. Records and the original
`agent-registry.schema3-backup.json` are retained. After success, start the old
binary directly: starting the new desktop app would migrate back to schema 4.
Running the operation again on schema 3 makes no changes.

The runtime daemon supports macOS/Linux Unix domain sockets and Windows named
pipes. The GUI supervises the project daemon, starting or replacing it as needed;
normal GUI use does not require a manual `daemon.start`. To run a standalone
daemon, the following starts the server in the invoking process and stays attached
until shutdown (or returns if a usable daemon already exists):

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"daemon.start","params":{}}
JSON
```

Endpoint metadata is stored at
`~/.gwt/projects/<repo-hash>/runtime/daemon/<worktree-hash>.json`, as defined by
[`RuntimeScope::endpoint_path`](crates/gwt-core/src/daemon.rs). The endpoint's
`bind` names a Unix socket or Windows pipe; it need not be beside the JSON file
because long Unix socket paths can be shortened. Do not edit or delete live
endpoint metadata. Startup can clean up dead owners' stale descriptors; an
incompatible client does not remove a live owner's descriptor.

Keep `gwt` and `gwtd` from the same distribution version. Compatibility is checked
separately at each boundary; there is no general version negotiation:

| Boundary | Accepted version and behavior |
| --- | --- |
| stdin JSON envelope | `schema_version:1` (also the default when omitted); other schema versions and unknown operations are rejected. |
| Daemon IPC | `DAEMON_PROTOCOL_VERSION` is currently 4; endpoint and handshake protocol versions must match, along with scope and authentication token. |
| Project `OwnerCommand` transport | The client reuses only an endpoint with a matching product `daemon_version` (after trimming whitespace and leading `v`); `OwnerRequest` has no separate version negotiation field. |

The GUI supervisor replaces an authenticated daemon from another product version
during startup/recovery. `daemon.status` and `daemon.subscribe` observe/connect
using the IPC contract; they do not perform that product-version replacement.
These checks are implemented in the
[daemon contract](crates/gwt-core/src/daemon.rs),
[supervisor](crates/gwt/src/daemon_supervisor.rs) and
[project runtime client](crates/gwt/src/project_runtime/client.rs).

`workspace.project_scan` reports host endpoint discovery costs, including cache
hits, enumerated entries and elapsed milliseconds. Missing roots and stopped
hosts are excluded before repository identity resolution. Its shared candidate
cache never replaces fresh endpoint and process checks.

`workspace.project_prune` inspects abandoned stores under `~/.gwt/projects`
without changing them by default. Review its candidate hashes and `manifest_hash`,
then pass `dry_run:false` with that hash to move eligible stores to
`~/.gwt/project-quarantine/<id>/`. No files are deleted. Open projects, active
Sessions, PM stores, recent writes, unknown data and malformed state are retained.
A dry run reports `protection_changed:true` if the fleet changes during inspection;
applying always reloads protection and refuses further changes. A changed plan
requires another dry run. Each quarantine includes a recovery
manifest; after closing gwt, a store can be moved back to its original hash only
if that destination is absent.

`fleet.inventory` returns project agent processes, panes, and Monitor rows in one
JSON report, including unmatched rows, duplicate worktrees, delivery evidence,
and partial-source diagnostics. `fleet.orphans` lists processes without an
observed pane. A missing pane source means an orphan is unconfirmed.

The registered PM can use `fleet.disposition` with a nonempty `targets` array.
Copy each selected row's `id`, `session_id`, and observed pane `child_pid` /
`child_started_at`; process-only targets instead need `pid` / `started_at`.
Unknown delivery rejects the batch unless `allow_unknown:true` is explicit.
Current claim holders, active execution holders, and undelivered work remain protected.
`fleet.orphan.terminate` accepts only process targets. Every target receives a
receipt; generation changes, unsupported backends, and incomplete process
termination are reported instead of falling back to an ordinary close.
Orphan termination requires a stable OS process handle (Linux pidfd or a Windows
process handle). Other platforms, unavailable handles, and uncertain lifecycle
authority retain the process; `allow_unknown` only overrides delivery uncertainty.

`pane.health` reads project pane health from existing workspace and runtime
sidecar state without depending on the GUI event loop. Decode the response's
`output` string as JSON; its `panes` array contains each pane's `classification`,
`reason_code`, and `recommended_action`.
Omit `params.id` for all panes, or pass an ID from `pane.list` (a raw pane ID
also works) to select one. Recommendations are advisory: this operation never
closes, relaunches, stops, or requeues a pane.

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"pane.health","params":{}}
JSON
```

`actions.dispatch` starts a workflow using GitHub's shared API budget. Dispatch
is disabled by default. Allow individual workflow filenames for a repository
in `~/.gwt/config.toml`:

```toml
[allowed_workflows]
"akiojin/gwt" = ["prepare-release.yml"]
```

For the release workflow, the registered PM can configure this permission through
`actions.release_policy.status` and `actions.release_policy.add`. Read the status
first, then submit a UUID `request_id`, its current `expected_token`, a short
`reason`, and an exact scoped `instruction_id` or native `approval_id`. This adds
only `prepare-release.yml` for the current repository and retains existing
configuration. The verified checkout CLI can use the PM's existing Host bridge
before the installed app is updated; replacement credentials are not needed.
Read `pm.capabilities` when a runtime does not recognize these operations.

Repeating a completed request returns its receipt without applying it again.
For an unknown outcome, read the status and preserve the request; do not resend.
`actions.release_policy.rollback` also requires a fresh request and scoped
authority, plus `added_by` naming the successful add request. It removes only
permission added by that request while its recorded post-state remains current.
These operations configure permission; workflow submission remains separate.

For the fixed historical Windows diagnostic, inspect `actions.diagnostic.observe`
with `profile_id: "windows-4777-restore-f351-v1"`. The response reports the
published profile digest, required PM authority, repository permission and recovery.
`actions.diagnostic.request` accepts that profile, its `expected_profile_digest`
and a UUID `request_id`; it cannot select another source, patch or command.
The dedicated workflow must already be explicitly permitted. For `akiojin/gwt`,
read `actions.diagnostic.policy.status`, then use `actions.diagnostic.policy.add`
with a fresh UUID `request_id`, its current `expected_token`, a short `reason`,
and an exact scoped `instruction_id` or native `approval_id`. This permits only
`windows-diagnostic.yml` and retains existing settings. Its `.rollback` operation
uses the same parameters plus `added_by` naming its successful add receipt.
Release policy approval cannot authorize this operation. Configuring permission
does not submit the diagnostic.

Observe a submitted request by `request_id`. An unknown submission is retained
without resending. Only a verified preexecution result permits one correction
using `preexecution_of` and `expected_predecessor_revision`.
`actions.diagnostic.cancel` requires its exact `expected_run_id` and current
`expected_revision`; cancellation acknowledgement does not prove cleanup.
Results retain failures and unknown cleanup, and do not count as Ready evidence.
Each case's exit code is the shared provider test process exit, not a separate
case process. Binary metadata records Cargo's `test` profile and actual hashes.

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"actions.dispatch","params":{"workflow":"prepare-release.yml","ref":"develop","inputs":{"bump":"auto"}}}
JSON
```

`workflow` accepts a filename or positive workflow ID; IDs must resolve to an
allowed filename. The file must exist in the checkout's `.github/workflows/`
and declare `workflow_dispatch` at the selected branch or tag. `inputs` is an
optional JSON object; declared input names, required values, types, and choice
options are checked before dispatch. A successful response confirms submission;
inspect GitHub Actions for the resulting run. Refused requests identify the
configuration or input contract to fix without printing input values or raw
GitHub error bodies.

If `workspace.update` loses its response, use the reported `operation_id` with
`workspace.receipt` (`params: {"operation_id":"<UUID>"}`) in the same Session.
This read-only query does not contact the Host or resend the update. `applied`
confirms durable publication; `unconfirmed` means proof is not yet available,
including with an older Host, and does not prove the update failed.

`board.show` returns the latest 20 entries visible to the selected workspace or
session, in chronological order. Set `params.limit` to a nonnegative integer
(for example, `15`; `0` returns no entries). `params.all: true` selects all
audiences and removes the default cap, but an explicit `limit` always wins.
Provider retention still applies: `all` does not load the full historical archive.
Unknown parameter keys are rejected with the accepted keys listed.
The existing `board` field is preserved; `page.total_entries` counts the visible
provider snapshot before the CLI limit, `page.returned_entries` counts returned
entries, and `page.truncated` indicates clipping by that limit.
Every `blocked` entry carries an `escalation` object: `resolved` (boolean),
`resolved_at`, and `resolved_by_entry_id`. A blocked entry missing from the
escalation index reports `indexed: false` and `resolved: null`. Set
`params.unresolved: true` (default `false`) to return only blocked entries whose
escalation is still open; the filter applies before `limit`.

Response cost is roughly the entry count times serialized entry size, plus
metadata: 20 entries averaging 2 KiB are about 40 KiB. There is no fixed byte cap;
long posts increase the size, and `all: true` can return hundreds of KiB or more.

Managed hooks and project runtime delegation use `gwtd`. Opening a project
starts or reconnects to its shared daemon, which owns agent panes and the Issues runtime. A connection failure affects that project; the Hub and other projects
remain available. GUI-managed daemons drain after the last GUI disconnects and
a reconnect grace period expires. An explicit Continue retains that project's
runtime while admitted work is unfinished. Closing one GUI does not kill a shared daemon.
An explicit JSON `daemon.start` keeps the daemon resident until it is stopped;
it also makes an already GUI-managed daemon resident. `daemon.status` reports
the current endpoint for diagnostics.

Repeated owner health timeouts show **Wedged**, distinct from an ordinary
connection failure. GWT automatically saves stack samples (on macOS), recent
terminal-delivery warnings, and CPU observations under
`~/.gwt/logs/owner-recovery/<pid>-<id>/`. Choose **Restart daemon…** in the
Project status strip to review and confirm recovery: diagnostics are saved
before SIGTERM, with SIGKILL after a grace period if needed. Restarting stops
all agents hosted by that daemon, including agents in other projects; unsaved
terminal work may be lost. GWT never kills a wedged daemon without confirmation.

The Hub's **終了待ちプロジェクト** section observes daemons for known projects.
Choose **再確認** to refresh their status. **終了を再試行** retries an exact failed
shutdown only after verifying that the GUI-managed owner is draining and no GUI
is connected. A changed owner or reopened project invalidates the observation;
refresh before retrying. Resident daemons, connected projects, and owners whose
identity cannot be verified cannot be terminated through this action. Failures
are recorded against the affected project as `DaemonFault`.

On macOS and Linux, daemon control uses Unix-domain sockets; on Windows it uses
local named pipes. Private runtime connections are authenticated, and daemon
credentials remain in Rust and the endpoint file under `~/.gwt`. gwt does not
install a Windows Service. A hand-started daemon stops on Ctrl-C, SIGTERM, or the
platform's console shutdown signal.

## Agent Workflow

1. Open a project directory, clone from GitHub, or restore the previous
   project.
2. Use `Board`, `Issue`, and Knowledge search surfaces to understand
   the current work, related owners, and prior decisions.
3. Discuss new work with the Project Manager on Home. For work that needs a
   design, record the SPEC on a GitHub Issue with the `gwt-spec` label.
4. In the **Execute** lane, run the registered work: `Open Workspace` launches
   an `Agent` on an existing branch, the background `Issues` runtime picks up
   registered Issues automatically, or launch directly from an Issue detail
   with the unified prompt form `gwt-execute #N` when the owner is already known.
5. gwt prepares the work branch and worktree when the Execute launch is confirmed.
6. Use the shared Board for status, claims, next steps, blockers, handoffs,
   and decisions while agents run. To mirror those Board posts into Slack or
   Teams, configure a remote Board provider first; see
   [Board providers](#board-providers-local--slack--teams).

Common windows include:

- `Agent` — live coding-agent process windows created through Open
  Workspace, Issues, or Launch Agent
- `Board` — shared user/agent timeline for reasoning and coordination
- `Issue` — cache-backed Work Item Knowledge Bridge with semantic search, detail
  panes, design-required tags, and Launch Agent handoff. Legacy `SPEC` windows
  open this same Work Item view. Issues agents are mirrored read-only in
  the Issue window's right pane,
  and `Windowize` opens the same session in its native terminal for input.
  Each row also carries its Work's lifecycle, attention reason, and PR state,
  with `Continue work` / `Resume` / `Clean Up` available in place.
- `Logs` — project diagnostics and live log surface
- `Environment variables` (**Env vars** in the rail) — manage named sets of overrides and inherited variables to disable. Assign a set under **Settings → Issues → Environment variables**. The choice applies to new launches in that project. On upgrade, registered projects and the device default retain the previous set. Newly registered projects start with **None**.
- `Settings` — application and agent configuration. The `System` tab lets
  you choose the narrative output language (Auto / English / 日本語) used
  for Workspace summaries and Board post bodies. `Auto` resolves against
  the OS locale and falls back to English when the locale is `C` / `POSIX`
  or unavailable. The setting is global and persisted under `[ai].language`
  in `~/.gwt/config.toml`. UI labels stay English (see SPEC-1933 NFR-005).
  Application settings and project settings are labeled separately. Open
  `This project` for Autonomous, Start / Stop, queue refill, allowed labels, the
  execution environments the project uses, and its environment variables. The PM decides who takes a new Issue; the order of members in **Agent roster** sets who is recommended first.
  Settings has grouped Application/Project navigation and names the target project.
  `System > Auto-apply updates` applies across all projects
  when at least one open project has Autonomous enabled. Legacy project
  values migrate once: any enabled value enables the application setting.
  System shows the saved and effective values and pending-update blockers.
  Change the preference in the GUI or ask the PM to use `update.settings.set`
  with `auto_apply_updates`; `update.settings.status` reports its state.
  It is no longer a setting for Issues.
  You can also ask the PM for other changes on these screens, such as
  updating an AI tool, downloading a gwt update or cloning a project.
  Deleting, installing, changing limits and similar changes put a card in
  Decide first, and run once after you press `Approve`. Signing in, entering
  keys and choosing the PM stay with you.
  The update check follows the channel of the running build: a release
  candidate (`vX.Y.Z-rc.N`) is offered the next release candidate and the
  formal release promoted from it; a formal release is offered formal releases
  only. Set `update_channel = "rc"` or `update_channel = "stable"` at the top
  of `~/.gwt/config.toml` to choose the channel yourself.
  A downloaded update is applied at startup only when gwt is started from the
  executable that downloaded it. Starting another gwt executable runs that
  executable unchanged.
  `Restart now` opens a confirmation showing active agent counts, pending
  claims, verification leases, and affected Issues. When work is active,
  `Apply after all agents finish` is the default choice; it holds new launches
  and waits for the existing work to finish. Confirming `Restart now` instead
  stops active agents and restarts gwt immediately.

If an exact pane cleanup fails, gwt retries it once after 30 seconds while
keeping other running panes connected. Set a positive
`[project_owner].reconciliation_timeout_secs` in `~/.gwt/config.toml` to change
that delay. A failed retry leaves its exact cleanup pending and records a
`needs_human` diagnostic in `errors.list`.

Set `[project_owner].seat_host = true` in the same file to run each new agent in
a small process of its own. The agent then keeps working while gwt is updated or
after gwt or gwtd ends unexpectedly, and gwt shows it again once it is back.
Quitting gwt still ends its agents. If gwt does not come back within 24 hours,
the agents end by themselves; the `daemon.stop_seats` operation ends all of them
at once. This is off by default and has no effect on Windows yet.

`Agent` is the live process window for coding-agent sessions. `Board` is the
coordination surface agents use to expose status, decisions, handoffs, and
requests. The Work Item Knowledge Bridge uses the local Issue cache and semantic
index rather than rendering direct GitHub API responses in the frontend.

Board keeps up to 1,000 entries in each window. Scroll to the top or choose
`Load earlier entries` to retrieve older posts. When browsing older history,
choose `Back to latest entries` to resume the latest updates.

Implementation Agents are persistent members shared by projects on this computer, with memorable names in the output language.
The same member can work in different projects at the same time, with one assignment per project and the shared machine budget still enforced.
Agents lists those project assignments together; selecting another project's assignment opens that project.
Registered members become available for new work under the project’s launch settings when their assignment ends.
If a new name is already registered, the message identifies its member and tool;
**Show member** opens that member's row.
A new Issue reuses an available member; a continuation prefers its previous member when available.
New member names are unique across the shared roster and use localized family names when needed.
Edit a member’s tool, model, reasoning and runtime preferences inline in Agents. A runtime override follows that member; Inherit keeps each project’s existing settings. Docker service, shell and routing settings remain project-specific. Changing tools clears the previous tool’s tuning. Manage tools opens installation and updates. Open shell for sign-in opens a shell for the chosen tool’s native sign-in; it does not run a command automatically.
Saved member settings apply to the next NEW launch that uses a saved launch profile. Launch Agent uses its current form and asks to skip permission prompts when the tool can; Auto uses tier settings. A new session that starts undelivered work on an Issue runs without permission prompts, and is refused with a tool that cannot skip them. Running Sessions and exact resumed conversations retain their recorded settings.
A new Launch Agent on an Issue is planned in three stages after you choose **Configure and start**: **Issue & assignee** (pick a registered agent; its reasoning, speed and personality are shown and stay as saved), **Launch plan** (assignee, execution environment, branch, where the session runs, permissions) and **Confirm**. The session starts as the agent you picked, on the project's execution environment. Resuming, starting with the last settings, opening an existing branch and **Open a shell** stay on the first screen. A launch without an Issue, and a project with no registered agent, keep the settings form.
Existing rosters migrate when the project runtime starts or Agents is read; older releases cannot edit the new preference format.
Imported people remain distinct even when their old names match.
Restoration and restart preserve the member identity. Names appear in Agents, the agent
terminals, Kanban, Board, Issue comments, and PR attribution. The resident PM shows its
assigned name alongside a PM badge in PM, the header, and Agents.

On Windows Host launches, Launch Agent lets you choose Command Prompt, Windows
PowerShell, or PowerShell 7. Docker launches continue to use the container
shell.

In terminal windows, drag to select text and release the mouse button to copy.
On Windows, `Ctrl+C` copies the current terminal selection and clears it; if no
selection exists, `Ctrl+C` stays mapped to the running terminal process. On
Linux, `Ctrl+Shift+C` also copies the current terminal selection.
The mouse wheel scrolls retained history even when an agent tracks the mouse.
Use `Shift+drag` to select text in mouse-tracking applications (`Option+drag` on
macOS); the terminal's hover hint also shows these modifiers.

## Issue surface and Issues

Open **Issues** from the rail to browse cached GitHub Issues in four columns:
Backlog, Queued, Active, and Done. Each row preserves its execution state and
actions. Drag Backlog items into Queued to schedule them, drag them back to remove
them, or reorder items within Queued. Selecting multiple items sends one queue
change. Active and Done follow the execution lifecycle and cannot be changed by
dragging. Queued items show who added them, including `auto-refill`.

Move an Issue to Backlog to exclude it from this host's automatic launch queue.
The `hold` label has no effect on queue admission, readiness, dependencies, or
launches. Raw feedback and Issues from untrusted authors still require source
triage; their rows show **Needs triage** with the exclusion reason.

For maintenance, `issue.monitor.queue.remove` with `all_terminals:true` removes
the requested `numbers` from every terminal queue saved in this machine's project
store and preserves their manual auto-refill exclusions. Omit the option to affect
only this host. It does not change another machine's independent project store.

On macOS, CLI and Monitor use `scutil --get LocalHostName` for the host ID,
falling back to `whoami::hostname` when unavailable; other platforms use
`whoami::hostname`. The ID is cached once per process, so restart gwt after
renaming the machine. `issue.monitor.status` includes `caller_host_identity`
with the ID, its source, and the reason when the network hostname differs.
To recover a retired host's queued work, call `issue.monitor.queue.adopt` with
`{"terminal":"old-host"}`. It moves pending entries to this host and releases
their old schedule reservations for replanning; work already claiming, launching,
or running stays with its existing owner. Other host queues are left alone.

Active cards have an agent process observed on this terminal. The Active badge
counts agents, including PM, and separately shows distinct Issue and PM counts;
two agents on one Issue produce one card. `Active —` means runtime observation
is pending. Historical activity is marked **Recorded work**, and a foreign
claim is marked **Claimed elsewhere**; neither proves a local live agent.

Search and the Kanban / Split switch share one row. A compact summary shows
Running, Waiting (Full, Hold or Empty), Stopped, or Error, plus Active/Queue counts,
a linked capacity notice, Auto-refill beside Autonomous, Start / Stop, and
**Issues settings**. The switches show the server-confirmed On / Off state.
Only current failures appear red; error details and history stay in the notification center.
Use **Issues settings** to open **Settings → Project → This project**.
**How work runs** holds Start / Stop, Autonomous, Auto-refill and its limit,
and the allowed labels. The PM decides who takes a new Issue; the order of members
in **Agent roster** sets who is recommended first. Issues and Settings have independent views and can appear side by side
in Split view, preserving Issue search/selection and unfinished settings edits.
Auto-apply updates is in **System**. Register members in **Agent roster**.
Project settings does not edit member counts or machine capacity.
Machine safety limits still govern new launches, and changing registration does
not stop existing agents. Auto-refill is
**off by default**; enabling it adds eligible open Issues up to the configured
queue limit. An empty queue starts no new work; already-running work continues.

To wait for prerequisite Issues, add a line such as `Blocked-by: #123 #456` to
the Issue body. The Monitor keeps that Issue in its queue position, shows
**Blocked by dependency** with the unresolved Issue numbers, and starts the next
ready entry. A known blocker releases the wait
after its Issue closes or its work is confirmed complete. Missing or inconclusive
blocker information allows scheduling; cycles show a warning and ignore
only the cyclic links. Removing the marker also removes the wait on the next scan.

The Kanban board starts at full width. Select a card to open its preview and use
**Issue / Output** to switch between the body and acceptance criteria and the
agent's read-only output. With automatic tiers enabled, cards show the running
tier or the current next-tier selection. The preview shows provider, model and
effort in both tabs. **Raise one tier** raises only this Issue's minimum for its
next launch; a running agent keeps its profile. Changes appear after the server
accepts them, and the highest tier explains why it cannot be raised. Next-tier
previews remain subject to launch-time checks. **Windowize** opens the agent in its native terminal.
**Close preview** or Escape restores the full board. At narrow widths the preview overlays the
board; columns scroll horizontally instead of shrinking. The legacy
`issue_monitor` preset opens this same Issue surface.

The shared **Machine budget** remains separate from a roster's requested member count.
Its default **Auto** policy reflects CPU,
free memory and disk space, the GUI's CPU use, and live agents in other projects.
Registered projects without live agents consume no share. **Machine budget**
shows the limiting resource and distinguishes the Monitor's implementation/review
limit from the total including PM agents. While measurements are incomplete or
expired, Auto retains its last accepted limit or the saved limit (one for new
settings). Missing or still-scanning `target` directories do not stop launches.
A complete measurement can still reduce the limit to zero; status and the error
ledger explain which resource or live-agent consumption reduced capacity.
The Auto/Manual machine policy is shared by all projects on this machine.
Manual is a total worker limit; each project receives the remaining capacity
after other projects' workers, while PM windows stay separate.
See [SPEC #3200](https://github.com/akiojin/gwt/issues/3200) for the shared capacity policy. Values above
the recommendation are allowed, with a warning that verification may not finish and
timing-dependent test failures may block unrelated PRs. In roster projects, automation uses
`issue.monitor.config.set` with `{"max_active":4}` to grow the roster to at least four
registered members. To return the machine limit to Auto, use the **Auto** button beside
**Agent limit** or `issue.monitor.config.set` with `{"max_active_mode":"auto"}`;
this also works with a roster and keeps its members.
Explicit Manual limits and roster resize requests may not exceed 256; `max_active`
still requires a positive value. Reducing a request preserves registered members,
and existing larger rosters remain readable.
Without a roster,
`{"max_active":4}` sets a Manual limit of four. `issue.monitor.status` reports the effective limit,
`max_active_agents_override` (the shared requested value), `max_active_agents_scope: "machine"`,
and the shared `agent_capacity` measurement. Roster projects also report
`agent_roster_capacity` and `agent_roster_revision` for the shared member setting.
`max_active_last_change` records the last explicit setting change with `changed_at`
and `source` (`gui` or `json_operation`); automatic capacity updates preserve this record.

**Allowed labels** in Settings → This project offers checkboxes for the
repository's GitHub labels, with their colors. Select one or more; an Issue needs
any label in the saved list. The label catalog is cached; **Refresh labels** fetches
the current list. A failed refresh displays an error and keeps the saved selection.
A selected label deleted or renamed on GitHub is marked **Unavailable on GitHub**
and can be unchecked. Kanban cards show up to three colored label chips and a
`+N` count for additional labels; hover over a chip or count to read the full names.
Matching ignores case and surrounding whitespace. An empty list allows all labels and
preserves the existing admission rules. Changes apply on the next scan without
cancelling running agents. Automation can set the same list with `issue.monitor.config.set`
and `{"allowed_labels":["agent:mac"]}`; `issue.monitor.status` reports
`allowed_labels`, `label_excluded_count`, and `label_excluded_issues`.

Open GitHub Issues remain in Backlog until explicitly queued, added by enabled
auto-refill, or admitted with an `urgent` label. Queue membership authorizes the monitor to consider an Issue; normal
readiness, claim, and capacity checks still apply. `Launch now` on a row opens the
launch flow, which creates the `work/issue-N` branch/worktree at launch time and
starts the agent with `gwt-execute #N`. Failed launches remain visible on their
Issue rows. Operators can stop a failed launch with `issue.monitor.stop`,
`params.number`, and `params.reason`, even after its live claim/window identity
was lost. The saved failed window is used only while it still belongs to that
Issue; stopping records a persistent hold and returns any pane to close.
The hold appears with its reason and removes the Issue from this host's launch
queue by default. Set `params.remove_from_queue` to `false` to keep queue
membership while holding the Issue. Launch failures show their category and
the next recovery operation; repeated unchanged failures stop automatic retries
after the configured attempt limit.

For a live launch, stop also asks its owning host to terminate the exact agent
and its descendants, including when its pane is gone. `runtime_stop: requested`
acknowledges the request; check `issue.monitor.status` for process exit.
Its `active_sessions` lists live PIDs, worktrees, and known `launch_entrypoint`
values independently of panes. A stopped runtime cannot run verification;
explicitly resume its Session to continue existing work with a fresh runtime.
If the target runtime cannot be identified safely, stop refuses the change.
Peer `pane.close` reports `closed` only after its process tree has terminated.
A timeout or a restored Session without its captured PTY reports unconfirmed
exit. Self-close reports `close requested` before the calling agent is terminated.

Anyone can apply `urgent`. Eligible urgent Issues enter the queue automatically,
even with Auto-refill off; an explicit queue removal still wins. Up to two urgent
Issues lead the queue in assignment order by default, without changing the saved
normal order or `max_active`. Set the head limit with
`issue.monitor.queue.urgent_limit` (`limit: 0` disables priority, not membership).
Before changing the limit, read `saved_config` and `config_token` from
`issue.monitor.status`, then pass that token as `expected_config_token`.
The saved observation includes `urgent_queue_limit`. A conflict leaves preferences
unchanged: re-read status and reconsider the change before retrying. The reply
retains the queue fields and includes `saved_config` and `config_token` from the
saved snapshot. Omitting the guard retains legacy behavior; this value comparison
does not detect ABA history.
Overflow follows normal order. `issue.monitor.queue.demote` (`number`) persistently
returns an Issue to normal priority, overriding its urgent label across scans and
restarts. Before demoting, read `issue.monitor.queue.list` and pass its
`urgent_queue_token` as `expected_urgent_queue_token`. This token covers the saved
urgent limit, grants, and demotions, independently of normal queue order and runtime.
A mismatch leaves preferences unchanged: re-read the list and reconsider the change.
The successful reply's queue fields and new token describe the same saved snapshot.
Omitting the guard retains legacy behavior; `null`, empty strings, and other types
are invalid. This value comparison does not detect ABA history or guard other controls.
Queue cards and details distinguish urgent, overflow, and demotion;
`issue.monitor.queue.list` and `issue.monitor.status` include the reason and
observed GitHub label actor/time. Missing audit data is shown as unknown.

The PM decides which member takes each queued Issue and in what order. Issues
only carries the decision out: an Issue that nobody has assigned waits, and is
listed in `assignment_waits` with the reason and the time. When no PM is running,
assign it yourself in Agents. Read `issue.monitor.schedule.read` for the members,
their plans and a suggestion, then call `issue.monitor.schedule.assign`, or pass
`agent_member_id` to `issue.monitor.queue.push`. A failure of the host or a
vanished window retries by itself with the same member; a failure of the work
waits for the PM. After three attempts the Issue stops and waits for a person.

Agents and automation can inspect the queue with `issue.monitor.status` and
change membership/order with `issue.monitor.queue.push`,
`issue.monitor.queue.remove`, and `issue.monitor.queue.move`. The
`issue.monitor.queue.list` reply includes the selected terminal's saved
`queue_order`, separately from the urgent display order. Before a move or removal,
read the current terminal's list and pass that array as `expected_queue_order`.
A mismatch rejects the change without modifying preferences; read the list again
and reconsider, then read back a successful change. An explicit `[]` matches only
an empty saved queue, `null` is rejected, and omitting the guard keeps existing
behavior. This compares queue order values, without tracking intervening history,
urgent metadata, priority-only changes, or other configuration changes. The
`issue.monitor.queue.auto_refill` operation sets opt-in refill and its limit.
Before changing refill settings, read `saved_config` and `config_token` from
`issue.monitor.status` and pass that token as `expected_config_token`. The saved
observation includes `terminal_queue_auto_refill` and `terminal_queue_auto_refill_limit`.
A mismatch rejects the update without changing preferences; read status again and
reconsider. A successful reply includes the saved observation and new token for
readback. Omission retains existing behavior; `null`, empty strings and other types
are rejected. This value comparison does not track intervening history or protect
other control operations.
`issue.monitor.launch_now` explicitly adds the Issue at the front of the terminal
queue and requests a scan. Also read the current terminal's saved `queue_order`
from `issue.monitor.queue.list` and pass it as `expected_queue_order` to
`launch_now` (or `launch-now`). Both order guards are compared under the same
preferences lock before any priority, queue or hold change and before a scan
request. On conflict, re-read the relevant status/list and reconsider the
instruction; read back status and the queue list after success. Each guard is
optional; `[]` requires its saved order to be empty, and `null` is invalid.
Arrays retain existing decimal u64 string compatibility. Queue comparison does
not cover urgent metadata, other settings or intervening history.
Existing `issue.monitor.priority.move` and
`issue.monitor.priority.set` operations remain available. To prevent overwriting
an intervening priority change, read the full `priority_order` from
`issue.monitor.status` and pass that array as `expected_priority_order` to either
priority operation or `issue.monitor.launch_now`. A mismatch rejects the update
before queue admission, hold clearing, or a scan request; read status again and reconsider
the order, then confirm a successful update by reading it back. An explicit `[]`
matches only an empty saved order; `null` is rejected. Omitting the parameter keeps
the existing behavior. The comparison protects the current order value, without
tracking intervening history or other configuration changes. For priority.set/move,
pass a nonempty `reason` to save the rationale and its applied full order together.
The reply and status expose `priority_reason_note` (reason, priority_order,
recorded_at). Omitting reason preserves this latest reasoned decision as history.
`priority_reason_matches_order` compares its saved order with the current order;
it does not prove freshness or continued applicability and is null without a note.
Null, blank and non-string reasons are rejected. The
`issue.monitor.config.set` operation can stop processing, disable autonomous
mode, or set a positive `max_active` limit. For a conditional settings change,
read `saved_config` and `config_token` from `issue.monitor.status`, then pass that
token as `expected_config_token` to `config.set`. A mismatch leaves preferences
unchanged and requests no scan; read status again and reconsider the change.
Read back a successful change. The token compares saved configuration values;
it excludes runtime observations and does not track intervening history. Omitting
it keeps existing behavior; `null` is rejected. An older daemon refuses guarded
changes rather than applying them without the guard. The registered PM for the repository
can also enable `enabled` or `autonomous_mode`; other agent sessions use the GUI
to enable them. Idle agent windows free their slot on
their own: each scan classifies every launched window as
`review_verdict_published`, `execution_settled`, `binding_dead`, or
`stuck_unknown` (visible per row and in `idle_windows` in
`issue.monitor.status`), releases the first three and closes their panes. A
released Issue stays out of the queue, except when its window died before the
agent settled its execution — an app restart that took the pane with it, for
example — in which case the Issue is requeued so the next scan relaunches it
on its existing branch. Only `stuck_unknown` — a window that is idle while its
execution record is still active — stays for a human, and it asks for a
decision once it has been idle for twice the stuck timeout.
`issue.monitor.release_idle` runs the same release by hand for one Issue or
every idle row, and `dry_run: true` reports the targets without touching
anything. `issue.monitor.profiles` reads the launch
candidate pool and `issue.monitor.profiles.set` replaces it. Both replies include
an opaque `profiles_token`. Pass a fresh read's token as `expected_profiles_token`
when updating the pool; a conflict leaves preferences unchanged. Re-read profiles,
reconsider the change, and read back the successful result. The token covers the
saved pool and its inheritance head, excluding other configuration, runtime state,
and ABA history. Omitting the guard preserves existing callers.
With two or more
candidates the Monitor launches each Issue with the first eligible candidate
(rate-limit holds decide eligibility, and a saved `prefer_for` is not used; a provider
leaves the pool when it refuses a launch, not when a usage reading predicts it
will; the exact rules are specified in SPEC
[#3914](https://github.com/akiojin/gwt/issues/3914)), so one rate-limited
provider no longer stops the queue. `issue.monitor.status` reports each
provider's latest usage reading under `provider_usage`, or why there is none.
Every rate-limit refusal immediately holds its provider. If all candidates
are held, the queue resumes at the earliest known reset; if every reset is
unknown, `needs_human_fleet` reports `launch_candidates_exhausted` instead
of periodically retrying. The GUI has no editor for this pool. The PM decides
assignments; change who is recommended first with the order in **Agent roster**.
All operations accept an optional
`project_root` and otherwise target the current worktree. Priority and
daemon-absent configuration changes become visible to running instances on the
next scan/rebase.

If an autonomous Monitor-launched Codex session ends a turn with “Selected model
is at capacity”, gwt waits at least 60 seconds, then submits one continuation
prompt to the same active session. Each session gets at most one automatic
attempt while the gwt instance remains running. Recovery, manual input,
approval or quota waits, and a replaced or
settled session prevent the send. The existing PM notification remains available
if the attempt fails; manually launched sessions are left for their operator.

Automatic profile selection is opt-in with `issue.monitor.tiers.set` and
`{"auto":true}`. It supplies three tiers without requiring a profile pool:
Codex Luna / Claude Haiku, Codex Sol / Claude Sonnet, then Codex Astra / Claude
Opus. Tier indices start at 0. The selected tier is the maximum of the agent
failure count, the Issue's retained floor, and 1 for a `gwt-spec` Issue, capped
at the last tier. Retry admission and terminal handling retain their existing
rules. Eligible providers are selected within each tier using the existing
pool rules; if none is eligible, the next tier is tried. Normal automatic
launches start a fresh session to apply the current model and effort. Answered
handoffs still return to their original session without changing tier history.
Infrastructure failures and terminations without exit evidence do not raise
the tier. They still count toward the existing retry budget and backoff.

`issue.monitor.tiers.set` also accepts `tiers`, an ordered array of profile
arrays. Omitting `tiers` restores the defaults. `{"auto":false}` restores the
existing manual pool. `issue.monitor.tier.set` with `number` and `tier` raises
an Issue's persistent minimum tier. `issue.monitor.tiers` reports the
configuration, Issue history and lowest-tier landing rate (`null` until a
landing is observed), plus the count of unclassified terminations.
For a conditional `tiers.set`, read fresh `saved_config` and `config_token`
from `issue.monitor.status` or `issue.monitor.tiers`, then pass the token as
`expected_config_token`. A mismatch leaves all preferences unchanged; re-read
status and reconsider the change, then read back success. The token includes
saved `launch_auto` and `launch_tiers`. Omitting the guard keeps existing behavior;
null, blank and non-string guards are rejected. This value comparison does not
track ABA history.
For a conditional `tier.set`, pass the same fresh configuration token as
`expected_config_token`. This prevents applying a tier index after saved settings
change. Conflicts preserve all preferences; re-read status and reconsider, then
read back success. The same guard validation and omission behavior apply.
This guards configuration, without versioning individual overrides or ABA history;
the existing non-decreasing minimum-tier merge remains in effect.
`issue.monitor.status` exposes `launch_tier`, `landing_tier`, total `attempts`,
excluded `non_agent_attempts`, and their difference `tier_input` on each
observed Issue row.
Landing means a successful Work `done` update from the matching owner and
session; closing or cancelling an Issue alone does not count. It measures
agent-declared completion, so the rate can be optimistic if the PR fails later.
PR merge is not required for this metric.

`issue.monitor.status` also exposes `event_history`: the newest 100 Monitor
notifications, ordered oldest first, with an `id`, RFC3339 `recorded_at`,
an emission `sequence` that preserves order when timestamps coincide,
`issue_number`, notification kind `level` (`info`/`warn`/`error`/`done`), and
`message`. Failed attempts, retry notices, needs-human transitions, merges and
slot releases remain readable after GUI notifications are consumed and across
restarts. New entries evict the oldest; display fields such as `last_error`
continue to report the latest error separately.

Host free space is part of the same snapshot: `disk_space` in
`issue.monitor.status` lists the volumes the worktrees and the verification
coordinator live on and carries a `warning` once one of them falls below
20 GiB or 5% free, so a filling host is visible before `verify.run` fails with
`No space left on device`. The `worktree.gc_build_artifacts` operation
reclaims the space: it removes the `target/` build cache of every worktree
whose HEAD is merged into `origin/<base>` (`base` defaults to `develop`, or to
the remote default branch when `origin` has no `develop`) and
that has neither a running process nor a live gwt launch. An unqualified call
is a dry run that lists the candidates with their sizes and every kept
worktree with its reason (`active process …`, `tracked launch …`, `not
merged …`); pass `dry_run: false` to delete, `include_unmerged: true` to
also reclaim idle unmerged worktrees, and `include_protected_workspaces: true`
to also reclaim the shared base-branch workspaces (`develop`, `main`), which
are kept by default because their rebuild lands on whoever opens them next.
Running worktrees, the main worktree, the calling worktree, and the worktree
hosting the running `gwtd` are never touched, whatever the flags say.

To remove the worktrees themselves, use `worktree.remove_merged`. It removes
each `work/*` worktree whose HEAD is merged into `origin/<base>`, that has no
uncommitted or untracked changes, and that has neither a running process nor a
live gwt launch, together with its local branch. An unqualified call is a dry
run listing the candidates and every kept worktree with its reason; pass
`dry_run: false` to remove and `branches: [...]` to limit the sweep. Shared
base-branch workspaces and the same protected worktrees are never removed.
A worktree that holds anything Git does not show in `git status` and gwt cannot
recognize — an ignored `.env`, a test result — is kept and names the file. The
agent's own records (`tasks/`, `.gwt/`) are copied to
`~/.gwt/projects/<repo-hash>/worktree-archive/` before the worktree goes.

gwt can also remove the worktree of a task on its own once its Issue is closed.
This is off by default. Switch it on in `~/.gwt/config.toml`, for the host or
per project:

```toml
[worktree_cleanup]
mode = "auto" # "off" (default), "propose" (report only) or "auto"

[worktree_cleanup.projects]
"owner/repository" = "off"
```

It applies to tasks that complete after it is switched on, needs Issues
running, waits ten minutes after the close, and keeps a worktree for the same
reasons as `worktree.remove_merged`. `issue.monitor.status` lists the latest
results under `worktree_cleanup`. The exact conditions are in the
[worktree cleanup spec](specs/workspace/worktree-cleanup.md).

The Work history is taken in from what was added since the last pass, and an
event stays in it after its branch is gone. To go back to the engine that folds
the whole history again, set it in `~/.gwt/config.toml`. It takes effect with the
next pass, and neither engine deletes what the other one stored:

```toml
[work_history]
engine = "full" # "incremental" (default) or "full"
```

See the [Work history intake spec](specs/workspace/work-history-intake.md).

Automatic low-disk GC reclaims merged idle caches first. If disk space still
falls below the configured `[build_artifact_gc]` thresholds, it then reclaims
idle unmerged caches, checking disk space before each one. Live processes and
launches remain protected in both stages. A sweep that reclaims zero bytes
reports `build_artifact_gc.outcome: no_reclaim`, a `warning`, and
`kept_by_reason` in `issue.monitor.status`; successful enumeration alone is
not reported as successful reclaim. If every cache is in use, GC cannot
guarantee that the disk will not fill.

The Workspace panel's `Clean Up Ready` count uses the same idea for whole
worktrees: a merged or change-free Workspace stays cleanup-ready when its only
uncommitted difference is something gwt itself wrote — its `.gwt/` namespace,
the agent's `tasks/todo.md` work log, the materialized `gwt-*` skills and commands, or a `.codex/hooks.json` /
`.claude/settings.local.json` that still carries no hand-written content.
Anything else you have not committed keeps the Workspace out of the count.
Other files under `tasks/` still count as local work. The branch is compared
directly with the canonical base, so a deleted remote work branch does not
prevent a merged Workspace from becoming ready.

To clear accumulated worktrees, open `Issues`, expand `Other`, and use a
Workspace's `Clean Up` action or `Clean Up Ready` for the eligible group.
Existing issue worktrees remain listed there after their Work is closed;
their Work history stays closed and they have no active owner.
These actions show a confirmation before removal. Each worktree is then checked
again by the conditions of the [worktree cleanup spec](specs/workspace/worktree-cleanup.md):
it stays, with the reason in the result, when its commits are not in the base
branch (a squash merge counts as not in it) or when it holds anything that would
be lost. Whole worktrees are not
automatically pruned unless you switch on `[worktree_cleanup]`. Live agents/processes and production changes keep a
Workspace out of the ready group.

### Free provider resets

`provider.reset.proposals` reads provider holds and suggests checking a free
Codex reset when the remaining wait exceeds `min_reset_wait_secs` (default:
86400). Claude holds instead suggest switching providers: paid `/extra-usage`
is never enabled by gwt.

`provider.reset` takes `provider: "codex"` and the exact `window_id` from
`pane.list`. It checks the available free credits, then displays an OS
confirmation dialog. Choose **Redeem free reset** to consume one free reset
for that account; Cancel is the default. Confirmation is mandatory even in
autonomous mode. JSON approval flags and past approvals cannot replace it.
Only standalone agent tabs using a directly installed Host Codex and its default
provider are supported; Docker, package-runner launches and custom backends
are refused. The dialog identifies the authentication root recorded when the
target window launched and its source (host, profile or caller environment).
The helper uses that same root. Relaunch older windows that lack this proof;
unresolved authentication environments are refused. On Windows, set an explicit
`CODEX_HOME` before launching the target window.

After a confirmed reset, gwt rereads account availability and releases the
provider hold automatically. Failure or an unconfirmed outcome retains the
hold. Approval, execution and results are recorded under
`~/.gwt/provider-resets/<request_id>.jsonl`; the operation returns that path
and any failure reason. If only the final audit write fails after a successful
reset and hold release, the result remains successful with an `audit_warning`.
No credits are purchased, and no paid-usage fallback
exists. See `gwtd --help provider` for parameters.

### Autonomous mode

Autonomous mode runs the whole loop unattended: eligible issue → auto-launch →
implementation → independent review → strong automated gate → auto-merge. It
takes two steps:

1. Press **Start** on the project. The first time, gwt tells you that this also
   turns `Autonomous` on, and starts nothing if you cancel. Once the mode was
   set in a project, Start leaves it as it is. Change it with the `Autonomous`
   toggle in Project Settings.
2. Include each issue you want handled autonomously: open the issue's detail
   and choose `Include` under Operations → Autonomous target. This adds the
   `auto-merge` label, which you can also add yourself.

An issue additionally qualifies only when it has machine-checkable acceptance
criteria (an `## Acceptance Criteria` checklist in the body), the base
branch's protection rules are verifiable, and its bounded attempt budget is
not exhausted. Anything else stays on the human-gated path unchanged.

Safety model in one line: the merge decision never belongs to the
implementing agent — an independent review plus a strong automated gate must
pass first, failures escalate to a visible `NeedsHuman` state, and the
`Autonomous` toggle is a kill switch that actively cancels any auto-merge the
monitor armed. The full gate design and threat model live in SPEC
[#3200](https://github.com/akiojin/gwt/issues/3200).

To let GitHub itself hold a merge until the review passes, the gwt daemon can
report the verdict as a check named `Independent Review` on each open PR's
head. Only a `PASS` for that exact head commit is a success; a PR outside the
independent review gets a success that says so. Setup (macOS, once per host
that runs the review):

1. Create a GitHub App with the repository permission **Checks: Read and
   write** and no webhook, install it on the repository, and generate a
   private key.
2. Store the App ID and key in the login Keychain:
   `security add-generic-password -U -s gwt.review-check -a <App ID> -w "$(base64 -i <key.pem> | tr -d '\n')"`
3. Add `Independent Review` to the base branch's required status checks,
   pinned to that App.

Without the Keychain item the daemon publishes nothing. Agent sessions are
blocked from reading the item.

Once a work branch merges into `develop` (the remote default branch when
`origin` has no `develop`), the monitor settles the delivered
Issue itself (`Closes #N` only fires on the default branch). When every
acceptance criterion is checked and the Project Manager has certified it, it
posts a comment carrying the PR number and merge SHA and closes the Issue. A
merge alone completes nothing: each Issue is settled on its own, so of several
Issues delivered by one PR only the certified ones close. A checked but
uncertified Issue stays open in **Awaiting verification**, outside the queue,
until the Project Manager certifies it with `issue.settle`:

```json
{"schema_version":1,"operation":"issue.settle","params":{"number":42,"criteria":[{"id":"AC-1","met":true,"evidence":"PR #7, required CI and review"}]}}
```

A `met:false` judgment on a closed Issue reopens it. `issue.close` needs no
certification for `not_planned`, `duplicate`, or an Issue without acceptance
criteria. Unchecked criteria leave the Issue open. With
Autonomous on, the comment explains that remaining implementation work returns
to the queue with a fresh session. If every remaining criterion is
explicitly tagged `(measurement)` or `[measurement]`, the Issue stays in Backlog
as **Awaiting measurement**, outside NeedsHuman, and the comment identifies
`awaiting_measurement`. Update its acceptance checklist
after measurement to allow close, or choose **Return to queue** to resume work.
For checks that require a release, main, or another host, explicitly tag each
remaining criterion `(release-verification)`, `(main-verification)`, or
`(host-verification)` (square brackets also work). With Autonomous on, only
those checks and optional measurement criteria remaining puts the delivered
Issue in **Awaiting verification** (`awaiting_verification`), outside active
slots and NeedsHuman. Record who will verify in each criterion. After the
release or host becomes available, choose **Return to queue** (or
`issue.monitor.requeue` with a reason) to request verification. Untagged
implementation criteria continue through the normal queue.
After the external-check-only delivery is settled, assign every remaining
criterion a verifier with `issue.monitor.verification.declare`:

```json
{"schema_version":1,"operation":"issue.monitor.verification.declare","params":{"number":42,"criteria":[{"id":"AC-2","verifier":"PM on release host"}]}}
```

`issue.monitor.status` retains `verification_declaration` with the original
criterion text, verifier, and declaration time. Every remaining AC must appear
exactly once. Missing delivery or settlement, implementation criteria, and empty
verifiers are refused; declaring verification does not change Autonomous mode.
With Autonomous off, unchecked criteria retain the `NeedsHuman` state with a
`merge 済み・未達 AC あり` comment. A `gwt-spec` Issue
is closed only after every task phase is complete. Delegating remaining criteria
does not bypass the unchecked checklist. Auto-close follows the
`Autonomous` toggle by default; `issue.monitor.config.set` with
`auto_close_merged_issues=true|false` overrides it, and when it is off the
monitor only records a `merge 済み・close 待ち` comment. An Issue a human
reopened is never closed again by the same merge.

To find completed Issues that still have unchecked acceptance criteria,
run `node scripts/audit-closed-acceptance.mjs OWNER/REPOSITORY` from this checkout.
The read-only audit uses `gh` to fetch all closed-Issue pages and prints a JSON
list with each Issue's number, URL, and unchecked criteria. It excludes pull
requests and Issues closed as not planned. For comment-resident SPECs it reads
the referenced `spec` comments, including split sections, and reports unreadable
sections as errors rather than silently skipping them.

Unattended lifecycle events (merge completed, retry scheduled, gate passed,
needs-human escalations) surface as toasts and accumulate in a persistent,
scrollable notification stack so nothing is lost while you are away.

Agent state notices say **stopped**, **error**, or **needs human**; an idle agent
is not evidence of completed work. Runtime desktop notices require five minutes
of continuously observed Running in the same runtime incarnation. The server
tracks this duration even while every browser tab is closed; a different runtime
state or incarnation resets it. Monitor NeedsHuman uses its existing notice
stream immediately, including issues without an agent window; it does not create
another notice from inbox snapshots. Session Interrupted is outside this notice
stream because the resume picker exposes historical snapshots only.

Native permission adapters distinguish macOS authorization settings, Windows
notification settings, and Linux's unavailable authorization query. Unknown,
default, denied, or failed queries do not authorize delivery, and permissions are
never requested automatically. Linux GetCapabilities describes server features,
not user consent. A visible, focused Project tab suppresses desktop delivery.
Otherwise the server chooses one granted Project tab using its latest received
attention report. When no Project tab is connected, the last reported browser
grant can permit native delivery, subject to GWT's own current OS permission.
Default/denied reports revoke that cached grant; closing the Project or restarting
GWT clears it. Clicks focus the receiving tab or open the stable Project URL.
Delivery failure does not retry through another channel; unread/title/favicon/tray
updates continue independently. macOS requires a granted signed GWT.app; Windows
requires the installed AUMID shortcut supplied by the MSI (portable ZIPs do not
register it). Linux native delivery is suppressed because authorization cannot
be queried. Debug-binary tests cover policy and browser behavior; actual signed
macOS/installed Windows notification delivery and click interaction require
separate host verification.

Tunable bounds (attempt cap, stuck/idle timeout, retry backoff, review model)
persist per project. The human-gated baseline is SPEC
[#3165](https://github.com/akiojin/gwt/issues/3165).

## PM agent

Each project also runs one resident **PM agent** pane. It is the single
conversational window: you describe what you want in natural language, and the
PM decomposes it into Issues, registers them, plans the design-required ones,
decides the semantic execution order, and tells the Issues runtime which Issue
to take next. It reports progress and brings `NeedsHuman` escalations back to
you in the same conversation.

The PM delegates intake and investigation to at most one auxiliary agent at a
time, including any delegated event subscription. Further requests wait for that
agent to finish; queued intake takes precedence over another subscription while
the PM continues responding and checking status snapshots. Native harness limits
still apply. If capacity is unknown, the PM may try admission once when its
auxiliary slot is free; a refusal leaves the work queued without a retry loop.

Ask the PM to link planned Issues to a project goal or an explicit maintenance
or compliance category. `pm.plan.status` shows the saved planning revision and a
`policy` assessment with unlinked or invalid work, Now/Next/Later items, and
missing milestone information. Monitor observations include their source and
scan time; unavailable or incomplete observations do not prove full coverage.
Reported milestone health and confidence remain unverified until supporting
evidence is connected.

The registered PM can inspect saved request tracking with `pm.request_tasks.read`.
Omitting `selector` returns counts; `{"selector":{"kind":"pending"}}` lists
unclassified source IDs, and `{"selector":{"kind":"tasks","limit":50}}` lists
all task IDs, including completed and cancelled tasks. Pages contain only IDs,
use exact lexical ordering, and accept a limit of 1–100 (default 50). If
`next_after` is non-null, pass it as `after` together with the returned revision
as `expected_revision`. A revision conflict requires restarting without `after`;
an unreadable store is an error, while an uninitialized store reports `absent`.
Use `source`, `task`, or `receipt` selectors with the corresponding `id` or
`operation_id` to read one detail. These operations require the current project's
registered PM and grant no Issue, Monitor, CI or approval authority.

The generated PM skill reconciles saved requests at startup, on each new human
turn and in every resident cycle. It pins both ID lists to the summary revision,
reads selected details, and uses `pm.request_tasks.apply` only for justified
tracking changes with fresh conditions, review generation and revision checks.
Uninitialized, unreadable or partially read tracking retains a degraded state;
it does not establish that no requests remain. Temporary recovery and an empty
Monitor queue do not complete the original request. This guidance covers saved
tracking and selected native intake. It does not automatically capture every
request, launch Issues or change delivery gates.

After a temporary recovery, return to the unfinished task. Check the original
goal against the latest progress on linked Issues. If the next step or status
has changed, use the `progress` action of `pm.request_tasks.apply` with the
original `task_id`, current `status` and a concrete `next_action`. For example,
if service is back but the underlying fix awaits a test, set `status` to
`waiting`, name the pending test in `wait_reason` and describe what to check
when it finishes. A progress update leaves any required reassessment pending.

To find a past request, the registered PM can run `search` with
`scopes: ["memory"]` and a query about its purpose. If `stale_scopes` includes
`memory`, wait for the refresh and search again. Search results cover only
matches. Leave missing or unreadable requests unresolved. For each match,
review the original purpose in `target.user_instruction` and check the linked
Issues for evidence of completion. Use the record’s `id` to check for an existing source with
`pm.request_tasks.read` and `selector: {kind: "source", id: "<id>"}`.

The registered PM can import one historical request with the `import_history`
action of `pm.request_tasks.apply`. Supply a `root` task draft with the original
purpose, goal IDs and Issue numbers, and a `source` containing the original `id`,
`project_key`, `original` (preserve redactions, use null for missing text),
`status` (`incomplete`, `unknown`, or `completed`) and a `completion_evidence`
list. Only completed requests with nonblank evidence are skipped. Other requests
start pending. The source selector reports `unverified_history` and
`body_missing`. Historical text never grants approval or execution authority.

If the import response is lost, use `pm.request_tasks.read` with
`selector: {kind: "receipt", operation_id: "<original operation ID>"}` and
check the source again. A missing receipt alone does not prove failure.
If a retry is needed, keep the same source ID and contents and use the latest
revision and a new operation ID. An identical source keeps its existing task.
Changing the source under the same ID is rejected.

The project-scoped browser protocol supports `load_pm_request_task` for one
saved `task_id` and an optional `receipt_operation_id`, and
`reopen_pm_request_task` or `cancel_pm_request_task` with `operation_id`, `expected_revision`, `reason`
and `task_id` inside `request`. Replies use `pm_request_task` and the caller's
`request_id`. Reopening records the server-assigned browser user actor and
returns the task to pending reassessment, including when the PM is stopped.
Cancellation records the same user audit and marks the task cancelled rather
than completed, invalidating its and its ancestors' previous completion evidence.
`update_pm_request_task` corrects the saved draft with `operation_id`,
`expected_revision`, `reason` and `task: TaskDraft` inside `request`; `task.id`
is the only target ID. The server assigns the browser user actor. Update returns
the current task and revision observed after applying the operation, alongside
the receipt at its original applied revision. An unchanged draft is also valid
and records a receipt with an empty task delta.
`complete_pm_request_task` accepts `operation_id`, `expected_revision`, `reason`,
`task_id`, `condition_revision`, `review_generation` and nonempty `evidence`
inside `request`. It records the browser user's completion audit using the
existing Task rules: stale reviews, pending PM reassessment and unfinished
children refuse completion. Repeating the same completion under a new operation
is valid and may record an empty task delta.
Replaying Update or Complete preserves
the original receipt while the current task may reflect later changes, including
a subsequent reopen. Raw-ID Reopen and Cancel
continue to return their receipt's applied task state.
Reopen, Cancel and Complete also accept a top-level `task_key` from the selected Task
projection with an empty `request.task_id`. Empty, unknown or mixed selectors
are rejected. These keyed operations return the current saved task and revision
alongside the original receipt, so a retry cannot present an older receipt's
task state as current. Reopen keeps the same user audit, CAS and pending
reassessment rules. Completed Tasks can also be reopened from their selected detail.
After a connection loss, read the current task and original receipt: a new
connection has a new actor, so replaying the old operation there is a conflict.
The current task and the receipt's historical task state retain their own
revisions. Missing or unreadable data returns a diagnostic and recovery read.
Reading a receipt observes its recorded outcome; it does not acknowledge a new
durable write.

On Home, open **Tasks** and choose a **Project**. The checkbox on each task
shows its completion status. **Standing instructions** appear separately,
without checkboxes. Completing a task leaves those instructions in effect.

Select **View task details** and enter a **Reason** before making a change.

- When the full draft is available, edit the title, purpose or completion
  criteria and choose **Save correction**.
- To finish a task, add **Evidence** and choose **Mark complete**.
  If the task requires PM reassessment, wait for the PM to review it and
  choose **Reload details** before trying again.
- **Reopen task** returns a completed task to the PM for reassessment.
  The PM checks the current criteria and records the next action.
  To complete the task again, include at least one reference to fresh evidence
  that was absent from all earlier review generations of this task.
  Adding spaces around an old reference doesn't count. If you see
  `stale_review`, reload the details and check the current criteria.
  Leave the task open until you can verify the outcome.
- **Cancel task** cancels tracking without stopping agents or changing Issues
  or pull requests.

For selected native intake, the registered PM reads
`selector:{kind:"native_turns"}` through `pm.request_tasks.read`. The result gives
the current `provider`, `conversation_id` and eligible turn IDs with
`prompt_sha256` and server-derived `source_id`, without originals.
`window_only:true` and `detail` describe a
bounded conversation window, not complete history or a durable cursor. Use
`selector:{kind:"native_turn",provider:"<provider>",conversation_id:"<conversation>",id:"<id>"}`
to read one original and the same `source_id`. Both native selectors work
independently of unavailable Task tracking.
First read `selector:{kind:"source",id:"<source_id>"}` to find
an already saved source and its pending state. Compare its native identity and
prompt hash before reconciling its classification or tasks without recapturing.
The ID does not prove persistence or grant authority. Only `missing_source`
means this source is absent at the returned revision; an unreadable, foreign or
unauthorized result remains degraded. To preserve an absent selected turn as
an unclassified pending source,
call `pm.request_tasks.capture` with `operation_id`, current `expected_revision`,
`reason`, `provider`, `conversation_id`, `id` and `prompt_sha256`. The server
resolves the original, source and actor; caller-supplied originals, sources,
actors and authority are rejected. Resume/replay retains the native source
identity; identical text with different native IDs remains distinct. Unavailable
native data, an absent or not-yet-arrived ID, changed selection scope or changed
digest causes no capture and remains degraded. Capture does not reset an
unreadable Task store, create a Task or grant instruction or execution authority.
The PM reads pending sources before using existing `decompose` or
`classify_non_task`; questions are not execution Tasks.

Request Tasks can be shared between your own machines. It is off by default.
Create an empty private repository (any git remote only you can read works) and
write the same address on every machine in `~/.gwt/config.toml`:

```toml
[task_sharing]
remote = "https://github.com/<you>/<private-repository>.git"
```

Each machine then sends the title, purpose, completion conditions, state,
assignee and Issue numbers of its Request Tasks, at most once a minute and only
after a change. What you originally wrote and the change history stay on the
machine. A GitHub repository is used only while GitHub confirms that it is
private. The PM reads the others with `selector:{kind:"shared"}` and asks for a
change with `pm.request_tasks.request_change`; the machine that holds the Task
applies it once, or refuses it if the Task has changed since it was read.
`pm.request_tasks.sync` exchanges immediately.

For example, “Always reply in Japanese and translate this guide” contains
two requests. The PM uses `decompose` to track the translation as a
Task, even if the source is marked `standing`. The language
preference applies to future replies and follows the standing instruction
rules. The PM records this distinction in the `reason` for `pm.request_tasks.apply`.
Use `classify_non_task` only if the source contains no task. Completing the
translation leaves the language preference in effect.

Incoming prompts in the registered PM are preserved before the latest Q&A receipt
is replaced, including repeated text and questions. These are unverified input
candidates, not authenticated human sources, Tasks or instruction authority. The
reporting diagnostic exposes the current candidate ID. Candidates survive later
prompts and PM replacement; a storage failure is returned as an error.
The registered PM can discover candidates from every saved PM session through
`pm.request_tasks.read` with `selector:{kind:"candidates",limit:50}`. Pages return
only sorted IDs, `inventory_sha256` and `next_after`. Continue with that exact
`after` and `expected_inventory_sha256`; a changed ID set returns `conflict`, so
restart from the first page. Start again each cycle to find new observations.
The token describes the observed ID set, not an atomic snapshot or authentication.
Use `selector:{kind:"candidate",id:"<session digest>/<observation UUID>"}` to read
one original with its unverified observation identity and content hash. Missing
storage, unreadable storage and a missing candidate are distinct results. These
reads retain the existing PM authority check, work independently of unavailable
Task tracking and never consume candidates or modify storage. Returned originals
remain untrusted input. Candidate-to-native identity reconciliation and automatic
Task intake remain separate work. Candidate text or matching hashes must never
be used to infer native identity for capture.

The generated PM skill discovers these candidates at startup, on each new human
turn and in every resident cycle, even when Task tracking is unavailable. It
reads selected originals and retains incomplete discovery or recovery as degraded
evidence; candidate text and matching hashes never establish human authority or
authorize Task changes.

Candidate detail reads accept at most 4 MiB of serialized JSON (including escapes),
matching the PM native conversation record budget. Larger records return
`candidate_too_large` with `limit_bytes` and a recovery selector. Use
`selector:{kind:"candidate_chunk",id:"<session digest>/<observation UUID>",offset:0}`
to recover raw JSON bytes in chunks of at most 48 KiB, encoded in `bytes_base64`.
Continue at `next_offset` until it is null; an offset beyond the observed file length
returns `invalid_request` with a restart selector. Each response is `unverified_raw`:
assemble the bytes and validate the full schema, identity and content hash before
using the record. `observed_total_bytes` is a length observation, not a snapshot;
restart if the stored file changes while recovering it. Recovery retains the same
registered-PM check and never changes the stored original or creates a Task.

`policy.dependency_observations` retains every supplied Monitor inbox row, including
repeated Issues, with its state and canonical dependency blockers, cycle flag and bundle
references. Absent typed status stays null with `dependency_status` named as missing.
Neither absent nor empty status proves no dependencies or readiness: the Monitor can omit
status for zero declarations and omit resolved or unknown blockers. No usable observation
returns null; a supplied empty inbox returns []. Keep the Monitor source, scan time and
coverage limits when interpreting this partial snapshot. It does not establish a fresh
project-wide graph, bundle completeness, priority, milestone health or launch permission.
`policy.dependency_impacts` reverses only the supplied canonical blocker edges. Each row's
`issue_number` is the blocker and `dependent_issues` lists distinct direct dependents;
both levels use ascending Issue numbers. Original observations keep their order and repeats.
All supplied rows contribute, including conflicting states for a repeated Issue. Chains,
cycle flags and bundle references add no inferred edges. Absent Monitor yields null;
supplied snapshots with no blocker edges yield []. Degraded or aborted snapshots retain
these facts with the enclosing Monitor provenance and coverage limits. This partial inverse
does not prove no impact, current blockage, importance, transitive delay or critical path,
and does not authorize priority, readiness or launch changes.
`policy.dependency_cycles` lists Issues with a reported `cycle: true` flag.
`policy.blocked_owners` lists Issues with a reported `blocked_by_dependency` state,
even when dependency details are missing. Each list includes an Issue number once
in ascending order if any supplied row matches. An Issue can appear in both lists.
An absent Monitor yields `null`. No matching rows yields `[]`. Degraded or aborted
scans retain reported facts. Neither list establishes readiness or authorizes a launch.
`policy.critical_path` lists the longest observed chain from blocker to dependent by edge count.
Ties use the numerically smallest Issue sequence in lexicographic order.
A reported cycle or a cycle in the combined edges yields `null` for the path.
`policy.delay_impacts` lists reachable dependents of blocked owners, excluding each owner
itself and omitting owners with no known dependents. Both fields are `null` without a
Monitor and otherwise return `[]` for no matches. These observations do not predict elapsed time.
Each Goal and milestone's `delay_impacts` filters the global delay impacts to its existing
member Issues. It retains external blocked roots and traverses intermediate Issues,
but lists an intermediate Issue as a dependent only when it is a member. An absent
Monitor yields `null`, and no matching dependents yields `[]`.
`policy.dependency_reachability` follows the union of those supplied edges to list distinct
direct and indirect dependents in numeric order, excluding the root even in cycles or
self-loops. Cycle and bundle declarations alone do not create edges. Goal, milestone and
roadmap diagnostics expose the same field: traverse globally, including external blockers
and intermediate Issues, then filter dependent endpoints using their existing membership
rules and omit empty rows. An absent Monitor yields null even for empty membership; no
reachable dependents yields []. Raw observations, direct impacts and degraded/aborted
provenance stay unchanged. This is reachability across merged partial observations, not a
complete graph or proof that the dependencies were simultaneously valid. It establishes no
current blockage, delay, critical path, priority, health, readiness or launch permission.

Each milestone's `dependency_observations` selects these rows for its effective member
Issues: direct references and roadmap links resolved by a unique nonempty milestone ID.
Row order, repeats and missing dependency data remain visible; absent Monitor yields null,
while no matching rows yields []. Keep `unobserved_issues` and Monitor coverage limits;
this join does not prove transitive delay, critical path or milestone health.
Each milestone's `dependency_impacts` filters the global direct inverse to the same
effective member dependents. External blockers remain; other dependents and empty
blocker rows are omitted. Numeric order and distinct direct dependents are preserved.
Duplicate or blank milestone IDs use only their direct references. Absent Monitor is
null; no supplied member blocker edges is []. Degraded or aborted snapshots retain
facts with the enclosing provenance; this does not establish delay or milestone health.
Each Goal's `dependency_observations` selects rows for its existing roadmap member
Issues through an exact unique nonempty Goal ID, including invalid links as reference
facts. Milestone-only, category-only and other-Goal references add no members. It keeps
row order, repeats and missing dependency data; absent Monitor yields null, while no
matching rows yields []. Keep `unobserved_issues` and the Monitor provenance. These
observations do not prove Goal achievement, metric attainment, critical path or readiness,
and authorize no priority or launch changes.
Each Goal's `dependency_impacts` filters the global direct inverse to those same roadmap
member dependents. It retains external blockers, numeric order and distinct direct
dependents, and omits other dependents and empty blocker rows. Duplicate or blank Goal
IDs resolve no members. Absent Monitor yields null; no supplied member blocker edges
yields []. Degraded or aborted facts keep the enclosing Monitor provenance and limits.
This inverse proves neither Goal/metric attainment, transitive delay nor critical path,
and grants no priority, readiness or launch authority.
Each roadmap item's `dependency_observations` selects only that row's directly saved
Issues, retaining supplied row order, repeats and missing dependency data. Empty or
duplicate IDs and invalid links keep independent membership; it never expands through
a Goal, milestone or another row. Absent Monitor yields null even for empty membership;
supplied snapshots without matching rows yield []. Keep `unobserved_issues` and the
Monitor source, scan time and coverage limits. This join does not establish a complete
graph, critical path, readiness, priority or health.
Each roadmap item's `dependency_impacts` filters the global direct inverse to that
row's direct member dependents. It keeps external/shared blockers, numeric order and
distinct direct dependents, omitting other dependents and empty blocker rows.
Duplicate/blank IDs and invalid links keep independent membership; no Goal, milestone
or other row adds members. Absent Monitor yields null even for empty membership;
no supplied member blocker edges yields []. Degraded or aborted facts retain the
enclosing Monitor provenance and limits. This inverse proves neither a complete graph,
transitive delay, critical path nor health, and grants no priority, readiness or launch authority.
Each `policy.roadmap_items` row shows its directly saved `issues`, preserving
their order and duplicates. `observed_issue_states` and `unobserved_issues` use
distinct Issue numbers in ascending order; typed states retain their supplied
inbox order without duplicates. Empty or duplicate IDs and invalid traces keep
separate rows. Membership never expands through a Goal, Milestone or another row.
Queue/active membership alone supplies no inbox state. Without a Monitor snapshot,
all direct Issues are unobserved; degraded observations retain their provenance.
Empty membership yields empty state and unobserved arrays. These observations do not establish health,
completion, priority or permission to launch work.
Milestone `target_date_observation` compares an exact `YYYY-MM-DD` target with the
recorded scan's UTC calendar date. `days_past_target_at_scan` is zero before or on
the target date; missing or invalid dates leave it unknown with named missing inputs.
It uses no current clock. Read the scan's source and age alongside this observation:
days past a target do not establish unfinished or overdue work, health or completion.
`policy.review_dates` lists saved risks followed by decisions, preserving their order,
IDs and authored review dates. `days_past_review_at_scan` compares exact `YYYY-MM-DD`
dates with the scan's UTC calendar date, returning zero before or on the review date.
Missing or invalid inputs leave the count unknown with named missing inputs. It uses
no current clock; source, scan age and coverage limits still apply. Days past a review
date do not establish whether a review occurred or authorize action.
`policy.risks` lists saved risk IDs in order and names blank or whitespace-only
`id`, `severity`, `probability`, `impact` and `owner` in `missing_inputs`.
Repeated nonblank exact IDs add `unique_risk_id`; case and surrounding whitespace
remain significant for identity. Nonblank values remain opaque, and assumptions
are optional. These diagnostics need no Monitor snapshot and leave review-date
observations unchanged. Complete metadata does not establish a valid risk assessment
or authorize action.
`policy.decisions` lists saved decision IDs in order and names blank or whitespace-only
`id`, `rationale` and `owner` in `missing_inputs`. It names `options` when the list
has no nonblank entry. Repeated nonblank exact IDs add `unique_decision_id`; case and
surrounding whitespace remain significant for identity. Values remain opaque,
assumptions and `source_revision` are optional, and review dates remain in
`policy.review_dates`. These diagnostics need no Monitor snapshot. Complete metadata
does not establish decision quality, approval or action permission.
`policy.forecasts` preserves saved forecast rows in order, including their ID,
`source_revision`, `sample_size`, `reported_estimate`, `reported_confidence` and
`reported_missing_inputs`. `revisions_since_source` is the nonnegative difference
from `planning_revision`; a future source leaves it null. Zero is a valid source.
`missing_inputs` always includes `forecast_evidence`, followed by `id` for blank IDs
or `unique_forecast_id` for repeated exact nonblank IDs, `sample_history` for zero
samples and `source_revision_ahead_of_planning` for future sources, in that order.
Case and surrounding whitespace distinguish nonblank IDs; reported missing inputs
are preserved verbatim. Diagnostic `confidence` remains `unknown`: positive counts,
equal revisions and authored confidence do not prove verified history, forecast
quality, approval or action permission. No small-sample threshold or estimate is
inferred. These diagnostics need no Monitor snapshot; no saved forecasts yields `[]`.
`policy.decision_revisions` preserves every saved decision ID and `source_revision`
in order. `revisions_since_source` is the nonnegative numeric difference from
`planning_revision`, including zero. An absent source leaves the difference null
with `source_revision` in `missing_inputs`; a source ahead of planning leaves it
null with `source_revision_ahead_of_planning`. This observation needs no Monitor
snapshot and keeps `source_revision` optional. A revision difference does not prove
changed decision inputs, freshness, quality, approval or action permission.
`policy.recurring_runs` preserves saved recurring rows, IDs and authored `next_run`
timestamps. `due_at_scan` compares RFC3339 instants, including timezone offsets and
fractional seconds: it is true at or after `next_run` and false before it. Missing or
invalid timestamps, including fractional seconds beyond nine digits, leave it unknown
with `next_run` or `monitor_scan_time` named.
It uses only the recorded scan, retaining its source, age and coverage limits;
it does not read the current clock or interpret cadence. A due timestamp does not
prove missed work or authorize scheduling, Issue creation or launch.
Each row's `configuration_missing_inputs` separately names empty or whitespace-only
`id`, `cadence`, `owner`, `miss_policy` and `idempotency_key` settings. Repeated nonblank
IDs or setting keys add `unique_recurring_id` or `unique_idempotency_key` to every matching
row. Matches use exact saved strings; trimming only detects missing values. These checks
do not depend on Monitor availability, interpret cadence, resolve owners or validate policy
semantics. An empty list does not establish execution permission or enforce deduplication.
Each Issue trace includes `observed_inbox_states`, including orphan or maintenance
work, so the PM can explain claim contention, holds or failures. States retain
observation order without duplicates; missing inbox rows return an empty list,
even for queued or active Issues. These observations do not change goal alignment
or determine priority, readiness, health or completion.
Capacity observations distinguish implementation launches, review windows, pending
claims and Issues waiting for a human. They retain the Monitor's reported slot
occupancy and limit, which cannot be recalculated from Issue counts. The combined
Issue list excludes queued-only work and is a lower bound, not full WIP; unavailable
observations stay unknown. Verification and full WIP remain unobserved, and reading
these diagnostics does not change admission or enforce WIP limits.
`policy.monitor.scan_aborted` preserves the supplied scan outcome (null without
Monitor data). An aborted scan can retain older observations while advancing its
timestamp. It names `successful_monitor_scan` as missing and leaves saved WIP and
queue-age comparisons `unknown`, while retaining the observed facts and timing.
Saved WIP policies are compared independently, in saved order, with the distinct
observed Issue count. `observed_exceeded` means only that this snapshot's count
strictly exceeds that saved limit; it requires an unambiguous policy ID, a configured
limit, complete daemon coverage and a valid scan time. Scan fractions beyond nine digits
yield `unknown` with `monitor_scan_time`. Equal or smaller counts and missing or degraded
inputs yield `unknown`, never a within-limit PASS. Without Monitor
data the count is null; without policies the list is empty. This comparison does not
establish canonical WIP, a current breach or permission to act, and does not select
or combine policies. Verification and full WIP remain missing.
`policy.capacity.terminal_queue` preserves the supplied host queue projection order,
repeated Issues and raw `queued_at`, after urgent ordering and label filtering.
`age_seconds_at_scan` measures queue membership until the supplied Monitor scan,
respecting RFC3339 offsets and rounding down to whole seconds. Missing, invalid or
future timestamps leave the duration null with named missing inputs; fractions beyond
nine digits are rejected rather than truncated. No Monitor or no queue view yields
null; a supplied view without rows yields []. Keep its source, scan time and coverage:
an old or degraded snapshot is only an observation then. Legacy omitted queue lists
also decode to []; neither proves the host or whole project queue is empty. Queue residency is not execution waiting time, an SLA
or starvation verdict, priority, preemption or permission to launch.
Each row's `age_limits` compares its age with every saved policy's
`starvation_after_seconds`, retaining policy order, ID, version and optional threshold.
`observed_age_threshold_reached` means age >= threshold, including equality and zero;
it requires a unique nonblank policy ID, a configured threshold, valid age and complete
daemon Monitor coverage. Other cases yield `unknown`, never a within-limit PASS, with
named missing inputs for absent, invalid, ambiguous or degraded evidence. No policies
yields []. No active policy is selected or combined. This compares host membership at
the recorded scan; it does not establish end-to-end starvation, SLA or permission to
change priority, launch or preempt. Keep the source and scan age alongside it.
Idle-window observations preserve the Monitor's window order, repeated or unknown Issue owners,
idle classification and binding/pane facts. They show elapsed whole seconds from idle start
to the supplied scan time, respecting time-zone offsets and using no current clock. Missing,
invalid or future start times leave duration unknown with named missing inputs. No Monitor
yields null; an observed snapshot without idle windows yields an empty list. Read the source
and scan age alongside these facts. They do not establish queue age, SLA breaches, liveness
or permission to release, and do not change classification, slots, claims or launches.
Activity observations show elapsed whole seconds since the last activity of Launching/Launched
Issues at the Monitor's scan time. They use the supplied timestamps, never the current clock.
Missing, invalid or activity-after-scan timestamps leave the duration unknown; an unavailable
Monitor returns null rather than an observed empty list. Keep the scan's source and age in mind:
these values do not establish queue age, SLA breaches or liveness, or trigger any action.
Claim-block observations list Issues held by another claim and the whole seconds remaining
until its expiration at the supplied scan time. An elapsed deadline shows zero; missing or
invalid timestamps leave the duration unknown. Blocked age remains unknown because the
snapshot has no start time. These observations retain the scan's provenance and do not
prove claim release or authorize requeue, launch or preemption.
Declared-wait observations show elapsed and remaining whole seconds for Launching/Launched
Issues with a wait declaration, at the supplied scan time. They preserve the Monitor's
`in_force` value, even when a deadline appears elapsed; they never recalculate protection.
Missing or invalid timestamps leave affected durations unknown; a start after the scan
cannot establish elapsed time, nor can expiration before start establish remaining time.
Unavailable Monitor data yields null, while no matching rows yields an empty list.
These observations retain scan provenance, omit free-text reasons and resume conditions,
and do not determine queue age, SLA, liveness or full WIP, or change waits and slots.
Retry-deadline observations retain each inbox row with a recorded `retry_not_before`,
including repeated Issues and their states. They show whole seconds remaining at the supplied
scan time, respecting time-zone offsets and rounding down fractions; elapsed deadlines show zero.
Missing or invalid times, including `unknown`, leave the duration unknown. Hold age remains
unknown because the snapshot has no hold-start time. Unavailable Monitor yields null;
no matching rows yields an empty list. These observations retain Monitor provenance, omit
invalid timestamp text and free-text reasons, and do not prove an active hold or authorize
launch, release or any change to retry gates, waits, slots or priority.
Milestone diagnostics also show the observed Monitor inbox states and unobserved
Issues from explicit milestone membership and roadmap references to a unique,
nonempty milestone ID. These are reference facts, not proof of goal alignment.
Use the states to inspect holds, failures or claim contention; missing observations
and Merged/Released states do not prove milestone health or completion.
Goal diagnostics list roadmap references, Issue numbers, observed inbox states and
unobserved Issues for links explicitly naming a unique, nonempty exact goal ID.
Invalid links remain reference facts; milestone-only or category-only links do
not expand membership, and empty or duplicate goal IDs resolve no links.
Goal observations do not prove outcome achievement or metric evidence;
`metric_evidence` remains missing until a supporting source is connected.
Each Goal's `missing_inputs` also names blank or whitespace-only outcome, metric,
target, horizon, owner and status, including Goals without roadmap links.
Ask the PM to fill those fields; complete metadata does not prove outcome achievement.
Goal, milestone and roadmap changes also retain their reason, revision, changed
values and directly affected Issues in the planning audit receipts. Goal changes
include only Issues explicitly linked to that goal through roadmap items. These records do
not confirm that dependent work or its agents have been notified.
Risk, decision and policy edits also retain their redacted changed values in these
receipts. They have no direct Issue mapping, which is explicitly marked as missing;
an empty affected-Issue set does not mean the change has no impact. Recurring edits
also retain changed schedule settings, with the setting's idempotency key stored
as a digest rather than copied into the audit. They likewise lack direct Issue
mapping. These records do not schedule work or prove duplicate prevention or notification.

The PM never launches implementation agents itself — it moves an Issue to the
front of the queue and asks for a scan, and the existing Issues
claim/slot path does the launching, so the duplicate-launch protections are
unchanged.

- It starts automatically when you open a project, and there is a per-project
  opt-out.
- The Project Manager section in Agents offers **Pause / Resume** for its autonomous loop. Pause persists
  across restarts while the PM remains available for conversation; Issues
  and running agents keep working. Resume reconciles the latest status. JSON
  operations `pm.pause` / `pm.resume` provide the same control, and `pm.status`
  reports `paused` separately from registration.
- Closing the PM pane stops it; it will not restart itself. A crash does
  auto-resume, with a backoff so a crash loop cannot spin.
- Only the PM may turn on `enabled` / `autonomous_mode` for Issues
  from the CLI; every other agent session must use the GUI. Merges are
  unaffected — the strong automated gate above still decides every merge.
- There is one PM per **repository**, not per project store, so a repository
  whose state resolved into two stores still gets exactly one. JSON operation
  `pm.status` lists every registration in the repository, and `pm.stop` retires
  one from the CLI — a registered PM can retire an orphan or stand down itself
  without a GUI click.
- A live registered PM can close a selected inactive Work with `workspace.close`,
  specifying `work_id` and `close_kind: "done"` or `"discarded"`. The same GUI
  checks apply: manual close must be allowed and that Work must have no active
  agents. Closing records terminal history and retains its branch and worktree.

You can ask the PM to enable Board Discussion sharing, create a standalone Discussion,
or change global Auto-apply updates. These actions use a
recorded instruction scoped to the requested action or an OS-native approval
dialog. Choose **Approve once** or remember approval for that repository and
operation kind; ask the PM to inspect or revoke saved approvals through
`pm.approval.status` / `pm.approval.revoke`.

You change repository settings, branch protection and required checks yourself on
GitHub. The PM prepares the exact difference and checks the result, but
`repository.settings.set`, `repository.branch_protection.update` and
`repository.required_checks.update` refuse even with your instruction. The part
that may later be delegated, and what it waits for, is in
[the PM operations spec](specs/pm/pm-self-completion-operations.md).

The same scoped permission route supports `pr.reopen` for a chosen PR,
`pr.review.submit` for an authorized GitHub review, and `release.metadata.set` for
existing release name/notes/prerelease. Existing review and CI checks remain in
force; release publishing, assets and latest selection use the gated workflow.

For an external fork PR excluded by repository merge automation, the owner can
delegate the reviewed PR and its exact head SHA to the PM through the same scoped
permission route. `pr.auto_merge.enable` takes `number` and `reviewed_head_sha`,
then enables GitHub auto-merge only for that reviewed head after checking the
current PR, CI and review state. The audit records the PR, SHA and permission
source. A changed head requires a new review and authorization. If this route is
unavailable or the owner has not delegated it, a human must merge the PR;
`pr.list` explains the external-fork fallback instead of repeating a merge proposal.

The same operation can recover a Ready PR in this repository when the auto-merge
workflow fails to start. The PM still needs permission for the exact PR and head
SHA, passing CI, and the existing review and visual checks. GitHub's branch
protection and required checks remain enforced.

For an explicitly authorized PR close, build-cache cleanup, or provider approval
response, the PM uses `pm.operation.execute` with the existing `pr.close`,
`worktree.gc_build_artifacts`, or `pm.message.send` action. This route supports
only those three operations and retains their existing checks.

Ask your PM to consult another project's PM on the same machine, giving the
other project's absolute path. Registered PMs use `pm.peer.send` for direct
requests, replies, and notices; unread messages arrive at the next PM prompt.
Both projects' **Reports** show the exchange, including unavailable peers and
requests waiting past their deadline. Each PM decides and acts only within its
own project; peer messages do not grant control over another project's agents.

The design lives in SPEC
[#3431](https://github.com/akiojin/gwt/issues/3431).

## Knowledge, Search, and Managed Skills

gwt keeps project knowledge close to the agent workspace:

- JSON operation `issue.spec.read` reads GitHub Issue-backed SPECs from the local cache.
- `issue.spec.edit` reports `outcome: committed_unverified` when the write committed
  but cleanup or final confirmation failed. Read the section before retrying; this
  outcome does not confirm a verified write.
- JSON operations `issue.view` and `issue.comments` provide cache-backed Issue
  access through the gwt CLI surface.
- `gwt-search` searches SPECs, Issues, source files, docs, and PM Reports through the shared
  ChromaDB runtime. Missing indexes are built on demand, and the desktop app can
  repair the managed Python search runtime when needed.
  During an Issue index rebuild, searches use the last published generation.
  Multi-scope searches return available results and report excluded scopes with
  their reasons; JSON responses include `partial` and `unavailable_scopes`.
  Select `reports` to find durable digest and Q&A reports, including questions,
  answers, and Issue references. Index shows the report kind, date, and related Issues.
- The Work Item Knowledge Bridge combines cache-backed list/detail views for
  plain and `gwt-spec` tagged Issues with semantic ranking, exact-match
  priority, and match percentages.

Bundled workflow skills are materialized into `.claude/skills`,
`.claude/commands`, and `.codex/skills` for the active worktree. The public
entrypoints are:

- `gwt-discussion` — investigation-first discussion and design clarification
- `gwt-register-issue` — work intake; creates plain Issues or design-required
  `gwt-spec` Issues
- `gwt-plan-spec` — implementation planning for an approved SPEC
- `gwt-execute` — TDD-oriented implementation from `#N` or an approved task
- `gwt-manage-pr` — PR create/check/fix lifecycle
- `gwt-arch-review` — architecture review and improvement routing
- `gwt-search` — unified semantic search
- `gwt-agent` — running agent-pane inspection and control
- `gwt-feedback` — report a gwt problem from any project

With **Autonomous ON** in Project Settings, `feedback.create` returns immediately
and a hidden worker sends safe structured feedback to `akiojin/gwt` without
consent, preview, authentication or failure dialogs, browsers or a worker console.
This uses the existing setting, requires no extra opt-in and is separate from
Auto capacity. Only fixed schema/template, known operation/error enums, bounded
numeric package versions and OS/architecture are stored and sent. Free text,
source, credentials, URLs/paths, project identifiers and agent counts are excluded
before storage, fingerprinting and logging. Unknown operations are `withheld`.
Missing authentication or revoked/unreadable policy yields a static failed/withheld
receipt and never opens a consent fallback. Auto uses only existing
process-provided `GH_TOKEN` / `GITHUB_TOKEN`; it never unlocks a credential store. A GitHub CLI login alone leaves Auto feedback
unsent. Agent JSON/env/repository flags cannot
grant Auto authority. Existing raw receipts never become Auto reports.

With missing/false preferences (Manual mode), PM and implementation agents can use
`gwt-feedback` to collect the affected operation, original refusal,
reproduction steps, and workaround. The `feedback.create` JSON operation always
targets `akiojin/gwt` and collects local diagnostic context.
It saves a local receipt. Outside the actual gwt repository, intake returns
immediately so project work can continue; sending requires the user's **Send
feedback** action in a native dialog. Cancellation or an unavailable desktop
keeps the report locally. The actual gwt repository sends synchronously without
that prompt and returns the Issue number and URL.

The Manual local receipt keeps the complete original. Public reports automatically mask
known credentials, environment assignment values, source identifiers, paths
(including URLs), and source code. Public metadata includes only gwt/gwtd
versions and OS/architecture; source-project metadata and arbitrary context are
omitted. The scrollable native preview keeps both actions visible and shows
removed categories, the masked proportion, and a warning when most text is masked.
The preview and submission use the same content.
Unmasked refusal text is preserved without truncation. Masks are conservative
and cannot detect every arbitrary secret; do not publish the raw receipt.

Use `feedback.status` with the returned request id to obtain the Issue number
and URL; a similar existing Issue may receive a comment. Auto status changes an
orphaned `sending` receipt to `uncertain` under the sender lock and never resends it. `feedback.retry`
accepts declined or failed Manual receipts and asks for fresh external-project consent.
Auto retry accepts failed/withheld safe snapshots and rechecks the canonical
setting. Restore policy or report a recognized operation to recover a withheld
report; never add raw details to bypass the safe schema.
An uncertain delivery is retained for inspection and is not automatically resent.

**Report a bug** in the left navigation is where you write a report yourself. It
shows the masked title and body exactly as they will appear on `akiojin/gwt`, and
sends nothing until you press **Send this report**, in Manual and Autonomous mode
alike. **History** lists your own, agents' and automatic reports. A report whose
arrival is unknown can be looked up on GitHub before you send it again.

Reports are evidence for PM triage. A confirmed bug is linked to a separate,
curated repair Issue; the raw report cannot launch an agent directly. Feature
requests and ambiguous reports await the repository owner's adoption decision,
with the decision and repair link recorded on the report.

SPECs and plain Issues share one search index. SPECs are indexed once as heading
chunks. `gwtd` JSON `search` with `scopes:["specs"]` selects SPECs,
`scopes:["issues"]` selects plain Issues, and `scopes:["specs","issues"]`
selects both. The default includes both kinds and the other search scopes.
The `gwt-search` skill uses these same filters. Rebuilding either
scope upgrades older indexes from the local Issue cache; old separate SPEC
stores are no longer read and need no manual removal.

Managed hooks preserve user hooks while adding gwt runtime behavior for agent
state, workflow guardrails, Board reminders, discussion/plan/build Stop checks,
and coordination-event summaries.

The shell file-operation guard allows `mkdir`, `rmdir`, `rm`, `touch`, `cp`,
and `mv` within the worktree or below the OS temporary directory (`TMPDIR` /
platform temp; also `/tmp` and `/private/tmp` on Unix). This includes harness
session scratchpads and verification logs. Temporary roots themselves and paths
escaping through symlinks remain protected. On refusal, the message lists the
allowed directories and shows how to preserve a temporary log. For other external
artifacts, configure the tool to output into the worktree or temporary scratchpad,
or obtain separate authorization for access.

This guard recognizes shell file commands; it is not an OS sandbox. Redirection
and arbitrary Python/interpreter I/O are outside its inspection. Agents must use
the same authorized path boundaries regardless of syntax and must not use another
syntax to bypass a refusal.

**Settings → Project → Hook Center** audits the selected project's hook
configuration, binary fallbacks, Codex discovery/trust, and opt-in profile path.
**Regenerate managed hooks** uses the existing managed-only repair and preserves
user hooks. Trust registration and starting a new agent session remain separate;
regeneration does not upgrade running sessions. An unknown binary observation
does not imply trust or successful hook execution.
If an audit reports invalid or unreadable configuration, fix the listed file
and refresh the audit before regeneration is available.
Repairs require the live project connection and are never replayed after
reconnect. A lost repair reply leaves the outcome Unknown; a read-only refresh
does not confirm completion. The latest audit and last repair outcome are shown
separately.

**Your hooks** in the same Hook Center lists the scripts you registered for the
project and registers a new one from a timing (**Session start** or **Stop**)
and a script location. A location is absolute, starts with `~/`, or is relative
to the project; the script must exist and be executable. gwt starts a
registered script when an agent session starts or an agent stops, in the
agent's working directory, with `GWT_HOOK_TIMING` set to `session_start` or
`stop`, and does not wait for it. A Stop that gwt blocks does not start it.
Registered hooks are part of the audit: a script that is missing or no longer
executable is reported and is not started. Registrations are saved on this
computer under `~/.gwt/projects/`, not in the repository.

If an agent stop or pane close reports unread Board evidence, read the bodies
in that same agent session with JSON operation `board.show` and
`params:{"all":true}`, then retry. Automatic reminders do not acknowledge a
read. Implementation agents send decision requests to `agent:pm`; only the
registered PM may address a `user:<id>` from an agent Board post.

When a Board decision mentions an idle agent session (`session:<id>`), gwt
sends that agent a one-line notice to read the ruling and continue. Repeated
Board refreshes do not repeat the notice.

JSON operation `hook.health` lists external skill commands that conflict with
gwt's GitHub mutation policy, together with the affected files and alternatives.
By default it inspects enabled Claude plugins. To select explicit skill/command
roots instead, put a JSON array of directory paths in
`.gwt/external-skill-roots.json`; this replaces automatic plugin discovery, and
relative paths resolve from the worktree. Include every root you want checked,
or remove the file to restore automatic discovery. A partial or unavailable scan
is reported explicitly. See [SPEC #3393](https://github.com/akiojin/gwt/issues/3393).

### Hook file ownership

- gwt regenerates `.claude/settings.local.json` as a local machine file and
  manages its Git exclusion.
- gwt creates or merges `.codex/hooks.json`, but does not add it to `.gitignore`
  or `info/exclude`.
- Whether `.codex/hooks.json` is version-controlled is a repository decision.
  When the file already exists, gwt replaces only gwt-managed hook entries and
  keeps user hooks plus unrelated top-level settings.
- The gwt repository itself ignores `.codex/hooks.json` and generates it locally
  when gwt prepares an agent session. Windows uses a PowerShell EncodedCommand;
  macOS and Linux use a POSIX shell command. Keeping this generated file untracked
  prevents platform-specific changes from dirtying the checkout.
- A version-controlled `.codex/hooks.json` should keep the portable `gwtd`
  fallback so a machine-local absolute path is never committed. Regenerate it
  with
  `GWT_HOOK_BIN=gwtd cargo run -p gwt-skills --example regenerate_hook_settings -- worktree-local`.
- Outside a launch, gwt owns both Codex hook discovery locations — the
  worktree-local `.codex/hooks.json` and the workspace-home copy at the repo
  root — so hook health reporting and self-heal always target the same files.

### Codex recommended config

On every GUI startup gwt makes sure the host Codex config
(`$CODEX_HOME/config.toml`, default `~/.codex/config.toml`) carries
gwt's recommended `features.context_management.experimental_mode = true`, which
keeps accumulated context as notes and searchable history instead of repeated
single-summary compaction. gwt writes the key only when it is absent; every
other table in the file is preserved and a config that already has the key is
never rewritten. To opt out, set it explicitly in `config.toml`:

```toml
[features.context_management]
experimental_mode = false
```

gwt respects any explicit value (`true` or `false`) and does not change it. A
config that cannot be parsed or written never blocks startup; the path and
cause are recorded in the error ledger (`errors.list`).

`errors.list` returns only the current project's errors by default, including
its other worktrees. Set `project_root` to filter by an explicit recorded root.
Use `scope: "host"` for machine-wide errors such as startup
configuration failures, `scope: "unknown"` for unattributed records, or
`scope: "all"` to inspect every scope. A `project_root` filter always excludes
host and unknown records; gwt never guesses their project.
Project records store the repo-hash when the error occurs, so deleting or reusing
a worktree directory does not change the history's project. Older records without
that identity are excluded from the default query; use an explicit `project_root`
or `scope: "all"` to retrieve them.
Damaged ledger rows appear as `ledger_corruption` host diagnostics with the
ledger filename and line number. Their timestamp is when corruption is observed;
the original rows remain intact.

Codex CLIs before 0.153.0 cannot load a table under `[features]`: a single
`[features.context_management]` table makes the whole config unreadable
(`invalid type: map, expected a boolean`), which also stops `codex login`. The
codex gwt launches and the `codex` on your `PATH` can be different versions, so
gwt checks the `PATH` one (`codex --version`) at startup. When it is older than
0.153.0, or its version cannot be read, gwt does not write the key and removes
an existing `[features.context_management]` table so that codex keeps working.
After you upgrade the `PATH` codex to 0.153.0 or later, the next gwt startup
writes the key again.

When an agent is launched by gwt with a live GUI/browser backend, managed hooks
also enable the local hook-forward bridge. The bridge posts hook events only to
the loopback endpoint and bearer token that gwt injects for that session, then
fans them out through the existing live event stream. Sessions started outside
gwt do not receive that target and `gwt hook forward` remains a silent no-op;
stale targets, refused connections, validation errors, and delivery timeouts are
fail-open diagnostics and do not block agent tool calls.

## Workspace Foundation

For isolation and repeatable agent sessions, gwt can manage each project as a
**Nested Bare + Worktree** layout under your workspace directory:

```
<workspace>/<project>/
├── <project>.git/          # bare repository
├── develop/                # develop worktree (default working directory)
├── feature/<name>/         # additional worktrees by branch
└── .gwt/project.toml       # gwt-managed project metadata
```

`gwt` auto-creates this layout when you choose `Clone from GitHub…` from
the Hub or system tray. The clone modal accepts a GitHub HTTPS/SSH URL or lets you search
repositories through `gh search repos`, then asks for a destination parent
folder. The new project is created at `<parent>/<project>/`, with a bare
`<project>.git/` repository and an initial worktree on `develop` when it
exists, otherwise on the remote default branch.

Clone reserves a browser tab when you submit and opens the project's URL there
after success, keeping the Hub available. If popups are blocked or you close
that tab, use the completion link in the Hub. Failure closes the reserved tab
and shows the reason. If the repository is already registered in Open or
Recent, cloning is refused and **Open existing project** opens its existing URL.

Existing Normal Git repositories (`.git/` directly under the project
directory) are recognised so a migration to the Nested Bare + Worktree layout
can be run on demand. The migration safely backs up the original tree to
`.gwt-migration-backup/`, rebuilds the bare repo, recreates each worktree,
and rolls back automatically if any phase fails. Tracking work is captured in
[GitHub Issue #1934 (SPEC-1934)](https://github.com/akiojin/gwt/issues/1934).

To migrate an existing Normal Git project, open it from gwt's project
picker (or via `Reopen Recent`). gwt detects the layout and shows a
Migrate confirmation modal.

Choose **Migrate** to run the migration now. Progress is streamed phase by
phase (Validate -> Backup -> Bareify -> Worktrees -> Submodules -> Tracking ->
Cleanup -> Done). On success the project tab reloads onto the new branch
worktree without restarting the app.

### Recover a legacy Work event collision

If Git refuses a merge because an untracked `.gwt/work/events/` shard would
be overwritten, fetch the desired branch, then send this JSON to `gwtd` from
the project directory:

```json
{"schema_version":1,"operation":"workspace.events_reconcile","params":{"reference":"origin/develop"}}
```

The default dry run reports eligible legacy successor tombstone collisions.
Repeat with `"dry_run":false` to preserve both originals in the reported home
archives and publish both events under content-specific identities. Then retry
the Git merge. Tracked shards, ordinary events, and tombstones for different
branches are refused; existing source or archive bytes are never overwritten.

If an existing Work contains both an absolute worktree container and its `.`
alias, use `workspace.work_repair` with `params.work_id` to inspect a scoped
repair. It defaults to dry-run; repeat with `"dry_run":false` to apply. The
operation requires matching Git worktree and durable event evidence, preserves
terminal state and source files, and refuses ambiguous or missing provenance.

## Share local Board milestones through GitHub Discussions

To share `decision`, `blocked`, and `handoff` posts across machines, enable
Discussion sharing for the repository through the PM's scoped `board.config.set`
operation, with `category:"General"` (or another category name). No Discussion
number or manually created Discussion is needed. If the effective Board provider
is not Local, include `provider:"local"` to switch this project explicitly.
The operation preserves global and other projects' settings and requires the
existing scoped authority. Alternatively, opt in with `.gwt/work/board.toml`:

```toml
provider = "local"

[github_discussion]
owner = "your-org"
repo = "your-repo"
category = "General" # optional; this is the default
```

Use the same repository and category on each machine, enable GitHub Discussions,
and authenticate `gh` with read/write access. Each shared Board root becomes
one Discussion, titled with its owner Issue number and a short summary. Its body
contains the Board entry ID and owner Issue links. Shared replies become comments
on that Discussion. `status` and `claim` stay local, including replies; the shared
kinds cannot be changed through configuration. A reply whose root is missing from durable history or
not shareable stays local. Intermediate local-only or archived parents do not
prevent shared descendants from being delivered. Legacy `number` settings remain readable but no longer
select a single destination; new posts use topic Discussions. Existing aggregate
Discussions are left intact. Creation is restricted to the source machine,
using locally recorded post origin or the legacy root's machine-local Session
history. Legacy roots whose origin cannot be proven stay local with a diagnostic;
new local roots posted after opt-in record their source automatically. This
avoids duplicate topic creation when multiple machines upgrade together.

Board reads and posts schedule background synchronization at most once a minute.
To synchronize explicitly and inspect diagnostics, send
`{"schema_version":1,"operation":"board.sync","params":{}}` to `gwtd` on stdin.
Imported posts appear in the existing Board feed. Only Discussion roots and
comments whose GitHub author association is `OWNER`, `MEMBER`, or `COLLABORATOR`
are imported; other or unknown associations are ignored. Plain trusted comments
become Board replies with stable remote IDs. Choose a repository whose owner,
organization members, and collaborators you trust with local coordination,
since encoded imported posts can open and resolve escalations. In a public
repository, shared Board content is public.

Synchronization is bounded best effort. It tracks up to 50 topic Discussions;
additional topics remain local and `board.sync` reports the limit. Each tick
reads one repository page and up to five topics in rotation, and creates/posts
at most five times. Repository discovery must finish before any creation, so a
lost creation response is reconciled by Board entry ID before retrying. The
existing GitHub budget records server-reported GraphQL cost and can defer work.
Outbound candidates come from the current local window of up to 500 posts;
older unsent posts that leave that window during a long outage are not backfilled.
Rate limits, expired authentication, and network errors leave the local Board
usable and are reported by `board.sync`; failures retry after five minutes,
subject to the shared budget. An offline peer receives saved posts on a later
synchronization. Remove `[github_discussion]` to disable sharing.

### Keep the whole Board on GitHub Discussions (preview, off by default)

The section above mirrors milestones, one Discussion per topic. A second mode
makes the repository's Discussions the shared home of the whole Board. It is off
until this machine's `~/.gwt/config.toml` turns it on, and it then replaces the
mirror for every project on this machine:

```toml
[board.discussions]
enabled = true
category = "General" # optional; this is the default
```

- Only posts written while it is on are sent. Older posts stay on this machine.
- Each Issue gets one Discussion, and posts without an Issue share one named
  `gwt Board`. Replies hang under the post they answer.
- An open question stays local until it is closed. The question, its answers,
  and the conclusion are then sent together.
- Reading and posting never wait for GitHub. Posts that cannot be sent stay in a
  local queue. `board.sync` reports the reason and when it is tried again;
  `"params":{"retry":true}` retries now, except while a rate limit lasts.
- Credentials and personal values such as mail addresses and home folders are
  masked before sending. Names of other projects are not detected, and in a
  public repository everything that is sent is public.
- Posts appear under the GitHub account that `gh` is signed in to, and only
  accounts that can write to the repository can send.
- Projects that use Slack or Teams, or that have no GitHub repository, keep their
  current Board.

## Board providers (Local / Slack / Teams)

The coordination **Board** can be backed by one of three providers, selected in
**Settings → System → Board provider**:

- **Local** (default) — filesystem-backed, offline, per-worktree. No setup.
- **Slack** — posts/reads live in a Slack channel via the Slack Web API.
- **Teams** — Microsoft Teams channel via Microsoft Graph. *Experimental: the
  code is implemented but has not yet been verified end to end against a real
  tenant. Treat as preview.*

Switching the provider swaps the entire Board content: each provider is its own
store, so the previously shown entries become invisible while the new provider
is active (switching back restores them). Secrets and OAuth tokens are stored in
a permission-restricted credential store under `~/.gwt/credentials/`, never in
`config.toml`.

Quick setup route: choose **Slack** or **Teams**, save the provider's
**Default channel**, sign in, then make sure the bot or signed-in user can access
that channel. The default channel is the primary Board association; posts that do
not have a more specific Workspace mapping go there.

### Associate Workspaces with Slack/Teams channels

Remote providers resolve each Board post's channel in this order:

1. A `channel_map` entry for the post's first Workspace audience.
2. The provider's `default_channel`.

Posts without a Workspace audience use `default_channel` and are placed under a
General thread. For each Workspace/channel pair, gwt creates one remote root
message and stores the root id in `.gwt/work/board-remote-roots.jsonl`; keep that
file, and the matching `.gitattributes` `merge=union` rule, in git so other
machines and agents reuse the same threads.

The Settings UI edits the default channel. For Workspace-specific routing, edit
`~/.gwt/config.toml`:

```toml
[board.slack]
channel_map = { "workspace-id" = "C0123456789" }

[board.teams]
channel_map = { "workspace-id" = "team_id/channel_id" }
```

### Use Slack as the Board backend

> 📷 *Screenshot placeholders are marked below. The Slack admin screens live at
> `api.slack.com` (account-specific) and the gwt screen is under Settings →
> System; add captures at each marked step.*

#### 1. Create a Slack app

1. Go to <https://api.slack.com/apps> → **Create New App** → **From scratch**.
2. Name it (e.g. `gwt`) and pick the target workspace → **Create App**.
   - 📷 *Screenshot: Create App dialog.*

#### 2. Add the redirect URL

1. In the app, open **OAuth & Permissions → Redirect URLs → Add New Redirect URL**.
2. Enter **exactly** the gwt OAuth callback URL and **Save URLs**:

   ```text
   http://127.0.0.1:8765/oauth/callback
   ```

   - Use `127.0.0.1` (not `localhost`), keep the `/oauth/callback` path, and no
     trailing slash. This must match gwt's **OAuth callback port** (default
     `8765`, changeable in Settings — see step 5). gwt shows the exact URL to
     register next to the port field.
   - 📷 *Screenshot: Redirect URLs with the callback saved.*

#### 3. Add bot scopes

1. **OAuth & Permissions → Scopes → Bot Token Scopes** → add:
   `chat:write`, `channels:history`, `channels:read`.
2. **Install App → Install to Workspace** (re-install after changing scopes /
   redirect URLs so they take effect).
   - 📷 *Screenshot: Bot Token Scopes list.*

#### 4. Copy the credentials

From **Basic Information → App Credentials**, note the **Client ID** and
**Client Secret**. Also pick the **Channel ID** of the target channel (in Slack:
channel → **View channel details** → bottom of the dialog).

#### 5. Configure gwt

1. In gwt, open **Settings → System → Board provider** and select **Slack**.
2. Fill the form and **Save configuration**:
   - **Client ID**, **Default channel ID**, **Client secret** (the secret is
     stored securely and never written to `config.toml`; the field clears after
     saving and shows "✓ A client secret is saved").
   - Optionally change the **OAuth callback port** (default `8765`); the form
     shows the exact Redirect URL to register in step 2. Changing it takes
     effect on the next launch.
   - 📷 *Screenshot: gwt Settings → System → Board provider = Slack (config form).*
3. Click **Sign in** → the browser opens the Slack consent screen → **Allow**.
   The callback page shows "Signed in / Connected the slack Board provider" and
   gwt flips to "Signed in to slack".
   - 📷 *Screenshot: Slack consent screen and the "Signed in" result.*

#### 6. Invite the bot to the channel

A Slack bot can only read or post in channels it has joined. In the target
channel, run:

```text
/invite @gwt
```

(replace `gwt` with your app name). Until the bot is a member, the Board shows
`conversations.history error: not_in_channel`. After inviting, posts made from
the gwt Board appear in the Slack channel, and channel messages appear on the
Board.

> The OAuth callback port only matters during sign-in. Once a token is stored,
> Board reads/writes use the token alone, so the port can change or be busy
> afterward without affecting an existing session — only a fresh sign-in needs
> the registered redirect URL again.

### Use Microsoft Teams as the Board backend (experimental)

> Teams support is implemented but not yet verified end to end against a real
> tenant. The steps below reflect the Microsoft identity / Graph requirements.

#### 1. Register an Entra (Azure AD) app

1. <https://entra.microsoft.com> → **App registrations → New registration**.
2. Name it `gwt` (single-tenant is fine).
3. **Redirect URI**: choose the **Mobile and desktop applications** (public
   client) platform and enter **exactly**:

   ```text
   http://127.0.0.1:8765/oauth/callback
   ```

   - Use `127.0.0.1` (the host gwt sends) and match gwt's OAuth callback port
     (default `8765`; the port is ignored for loopback matching, so
     `http://127.0.0.1/oauth/callback` also works).
   - If the portal rejects an http-loopback value, add it via the app
     **Manifest** as `replyUrlsWithType` with `"type": "InstalledClient"`.
   - ⚠️ **Do not register it under "Web"** — the public-client token exchange
     sends no client secret and a Web registration fails with
     `AADSTS invalid_client`.
4. **Authentication → Advanced settings → Allow public client flows → Yes**.

#### 2. Grant Microsoft Graph delegated permissions

**API permissions → Add a permission → Microsoft Graph → Delegated**:
`ChannelMessage.Send`, `ChannelMessage.Read.All`, `Channel.ReadBasic.All`,
`offline_access`. Grant admin consent if your tenant requires it.

#### 3. Copy the channel link

In Teams, open the channel -> **Get link to channel** and copy the link. gwt
parses `groupId=<GUID>` and the URL-decoded `19:...@thread.tacv2` segment after
`/channel/` when you save the form. If the Teams link is unavailable, use Graph
Explorer (`GET /me/joinedTeams`, then `GET /teams/{id}/channels`) and set
`[board.teams].default_channel = "team_id/channel_id"` in `config.toml`.

#### 4. Configure gwt and sign in

**Settings → Board provider → Teams** → enter **Application (client) ID** and
**Tenant ID**, paste the Teams link into **Teams channel link**, then
**Save** → **Sign in**. gwt stores the channel internally as the existing
`team_id/channel_id` format. Posts appear as the signed-in user (Graph
delegated; app-only channel posting is not supported). You must be a
**member** of the target team and channel — otherwise Graph returns `403` and
gwt shows an actionable hint.

## PM project configuration

Talk to the device Project Manager on Home. Answer a pending decision from the
conversation on Home or open **Decisions** with the PM button in the shared
header. An answer from either location resolves the same decision. Find project
PM reports on **Board**. To inspect PM session output, open the terminal from
the issue detail or the project’s Agents surface.

Use **Tasks** on Home to choose an open project and inspect its saved request
tasks. Open a task's details to review its original request and completion
criteria. You can correct the task when its complete editable values are
available. Completing it requires a reason and fresh evidence; cancelling or
reopening it changes tracking and does not stop an agent or modify an Issue.
Active standing instructions appear separately from tasks.

A registered PM publishes non-Q&A updates through `pm.report.post` with a versioned
`submission`: a `request_id`, project-local event/episode identities, expected
revisions, typed material state, `summary`, full `details`, and `refs`.
`pm.report.list` returns history, event revisions, and posting receipts. Retrying
an identical request returns its saved receipt; conflicting payloads or stale
revisions return an error. A receipt confirms durable acceptance or suppression,
not user approval or completion. Body-only non-Q&A posts remain available only
for direct user CLI compatibility. Q&A keeps `kind: qa`, `question`, `body`, and
joined instruction capture. Explicitly requested detailed answers remain complete.

Old report history remains readable. After the first structured report is saved,
use this version or newer to read or post reports: older versions refuse the new
journal format and leave the existing bytes intact. No history is deleted.

PM Q&A posts include an `instruction` object with the full `original`, `kind`
(`standing`, `one_off`, or `question`), `actions`, and `issue_numbers`. Optional
`supersedes` IDs retain old instructions with a `superseded_by` link. Secrets are
redacted before storage. Memory search includes the saved originals and outcomes;
active standing instructions are reloaded at PM startup and each turn.

The resident PM starts in a gwt-owned runtime directory. Repository skills,
hooks, `AGENTS.md`, and `CLAUDE.md` remain readable as project data; they are
not loaded as PM configuration. Implementation agents keep their normal
project configuration. Existing PM conversations are not migrated automatically;
the isolated directory is used on the next PM session launch.

The PM receives skills for coordination, agent observation, search, request
intake, and planning, plus their search and registration helpers. Implementation,
verification, and PR workflow skills remain with implementation agents. Managed
asset refresh removes old implementation skills and their `gwt-*` command aliases
from the PM runtime; implementation agents keep the full skill set.

To explicitly supply project policy, add `settings.project_policy_files` to
`~/.gwt/projects/<project-hash>/project-state/agents.json`, preserving its other
fields. For example, `"project_policy_files": ["docs/pm-policy.md"]` selects a
file relative to the PM project checkout. The default is an empty list.
Selected text is copied into the existing generated `gwt-pm` skill during
managed asset refresh; no project symlink is added to the runtime. Removing
an entry removes its copied policy on the next refresh.

## Surface Navigation

- On a project page, select **Themes**, **Issues**, **Agent history**, **Board**, or **Settings** from the rail. The header's **PM**, **Projects**, **Agent roster**, **Environments**, and **Menu ▾ → Settings** stay the same on every page (see [Screens](#screens)).
- **Themes** lists the themes of the project: GitHub Issues that have sub-issues, and the themes the PM records from your conversation on Home. When you ask for something or decide something, the PM records it as a theme (a GitHub Issue labelled `gwt-theme`) or adds it to an existing one, with no extra step from you; tell the PM when something should not become a theme. A recorded theme shows **Source of this theme**, and **Show in conversation** opens the PM on that message. When the PM registers a unit of work as an Issue, it goes under its theme in the same step. To put an existing Issue under a theme, or to move one that sits under the wrong theme, tell the PM. Each row shows how many issues are under the theme and how many are completed, as GitHub reports them. Select a theme to see its issues, and select an issue to open it in Issues. **Issues completed today** counts the closes gwt took in today. **Delete theme** asks for confirmation, then closes the theme's GitHub Issue as not planned. The issues under it are kept, and reopening the Issue on GitHub brings the theme back.
- Open **Logs**, **Index**, and **Env vars** directly from their sidebar entries. Scroll the sidebar vertically when its items do not fit. Individual agent stop/restart remain available through the existing controls.
- The project footer shows the assigned Project Manager. In the header, open **PM** for decisions or **Agent roster** for PM settings and the PM terminal.
- **Works**, the list of agent terminals, opens in **Split view**; it is not a rail entry. It lists each local live agent once, with its latest terminal output. Choose 3–10 lines (default 3) in **Settings → System → Works output lines**; the saved value applies immediately to Works and its read-only list and survives reloads and app restarts. Select or scroll the output without opening a terminal. When the session identifies a single Work, select **Board** to see its posts, earlier handoffs and General messages. Use **Load earlier entries** for older posts or **All** for the whole project. Click the row background, or use Enter or Space, to use the same native terminal. **Back to Works** returns to the list; the arrows switch between current agents. Esc and other terminal keys go to the agent.
- Use **Agent roster** to register members and edit their display names and traits. Use **Agent history** in the project rail for its assignment plans and session history.
- **Switch to next issue** waits for current activity to finish, then asks the agent to save and push a coherent checkpoint before the same member starts the selected issue. The current task stays open when activity or saved state cannot be confirmed. Use **Cancel switch** before stopping begins; after a launch failure, **Continue saved work** uses the saved task's normal continuation flow. A Host restart discards an unexecuted switch request.
- **Register** adds one member to the shared roster. Machine safety limits can lower the effective allocation.
- **Agent roster** in the header opens the agent ledger. On each member row, **▲** / **▼** change the member's position; an idle member nearer the top is recommended to the PM first. **Delete** removes a member from this machine for every project after confirmation. The current Project Manager and a member with assigned work cannot be deleted until that role or work is moved. When a project's saved launch profile names the member, another member with the same tool takes it over. The only member a project can start work with cannot be deleted until you add another agent. **Settings → System → Open agent ledger** leads to the same ledger. On Home, **Agent roster** opens the ledger on the first open project; with no project open it shows **Projects**.
- Any idle member can be made the Project Manager: select the member and click **Select as Project Manager**. The project page's footer names the chosen member at once, and the project's Project Manager settings show it as **Project Manager for this project**. The ledger order is not used to pick the Project Manager.
- Each member's **Traits** in the ledger are fixed for that agent on every tool. **Reasoning level** (Low / Standard / High / Max) and **Speed** (Normal / Fast / Fastest) are steps common to all tools: a session that Issues starts for the agent takes the nearest step its tool has at or below the chosen one, and **Tool default** leaves the tool's own setting in place. Speed applies to Claude Code and Codex. They apply to the agent serving as Project Manager too, over the reasoning and speed of its launch profile, from its next new conversation. **Personality** is instructions of up to 4,000 characters that the agent reads when a session starts on Claude Code, Codex or Grok. **Save traits** stores them; a launch can override a value for that session, and never changes the saved traits.
- **Agent history** in the sidebar lists every session in the project, the Project Manager's included, with its issue, execution environment, model, reasoning and result. Model and reasoning are those recorded when the session started; **Tool default** means none was chosen. **Execution environment** is the one the project uses for that tool now. **Planned assignments** lists the issue each agent starts next, as the assignment plan has it. The ledger shows neither.
- A registered PM can send the `pm.agent.add` JSON operation with `name` and `agent_id` to add one member and receive its ID. Projects that use saved member profiles can select that ID with `issue.monitor.profiles.set`.
- Use **Split view** to choose each pane independently; **Close split** keeps the active surface in one pane. Shells remain auxiliary terminals and do not count as members or live agents.

The project browser tab title, status bar, agent terminal list, and Agents show the same **Running**
count from the project's agent-window status snapshot, including PM agent windows. Shells
are excluded. The status mapping is:

| Agent window status | Project count |
| --- | --- |
| Running, Starting | Running |
| Waiting, Stopped, Interrupted | Block |
| Error | Block and Error |
| Idle | Idle |

**Team** counts enabled registered members, including the configured PM. **Busy** counts active implementation members; concurrent capacity excludes members holding a PM role. Member identities, enabled capacity, and confirmed
planned-issue reassignments survive an app restart.

The agent terminal list shows session-attributed input, cache and output usage, a thirty-minute activity graph,
branch and verification facts. Unavailable measurements display **—**, including context remaining
unless the provider reports it directly. Today totals use this project's measured conversations;
account-wide usage is not copied into them. Individual PR information is not shown here.
**Fleet tokens/min** averages the fleet's token use over five completed UTC minutes. Each
point sums timestamp-matched minute buckets for the project's currently observed live
sessions, then divides by five. The chart shows the latest 25 rolling points and excludes
each session's in-progress minute. A missing session, missing or unmeasured bucket
(`null`), or unavailable usage makes the affected point a gap and shows **—** when it is
the latest point. A fully measured window with no tokens shows **0**.
Today and Fleet explain whether measurements are missing, partial, unavailable, or complete;
unknown totals stay **—**, while measured zero stays **0**. Landed PRs counts PRs merged
into the implementation base branch during the host's local day when a fresh, complete
observation is available; otherwise it shows **—**. Cost is omitted until its data source
is connected.

Issues shows host-wide **Verification slots** as running, capacity, and available counts.
`issue.monitor.status` exposes the same observation as `verification_capacity`.
Unavailable observations display **Unavailable** rather than zero.

The Issues status strip displays **Needs human** from the Monitor's
`needs_human_count`. The Monitor counts distinct Issues requiring a human
response, including affected Issues during a failure surge. An observed empty
set displays **0**. An unavailable count is `null` and the status strip omits it.

Saved sessions restore into the current surfaces. The former terminal tabs, grid and Columns
setting do not return after reload or restart; the roster's Team/Past tabs remain.

## Agent Navigation

Use `Cmd/Ctrl+Shift+Right` and `Cmd/Ctrl+Shift+Left` to select current implementation
Agents by activity while keeping the split layout. PM and auxiliary Shells are skipped.
The selected native terminal receives input; returning to the list keeps every session running.
Names stay on one line, and longer purposes can be scrolled horizontally or read on hover.
Issue settings and the Project Manager controls in Agents explain their controls on hover and keyboard focus. Registered manual Monitor launches use the member’s current global implementation defaults; automatic launches use the selected tier. Ordinary manual Work uses the launch form and the tool’s previous preferences. A new Project Manager uses its project’s saved PM profile; an unspecified value uses that route’s existing default. Saving does not change a running or restored Session.

## Operator Design Language (SPEC-2356)

Starting with the Operator Design System update, gwt is themed as a single
mission-control surface with editorial-industrial typography (`Mona Sans` for
body, `Hubot Sans` condensed for display, `JetBrains Mono` for terminal /
counters). The default type scale is tuned for developer readability, so
terminal text, IDs, paths, counters, and dense work surfaces stay legible during
long sessions while display typography remains reserved for headings and chrome
labels. Every chrome surface — Project Bar, Command Rail, Status Strip,
Hotkey Overlay, Drawer modals, surface panels — shares a
single token system that ships in two flagship themes:

- **Dark Operator** (Mission Control / carbon + neon) — the default, optimized
  for long sessions
- **Light Operator** (Drafting Table / bone + ink) — for bright environments

The active theme follows your OS `prefers-color-scheme`, but the **Theme**
control in the Project Bar lets you choose `auto`, `dark`, or `light`. The
choice is persisted in browser storage and survives restarts. xterm terminal
content stays on the Dark Operator palette with larger developer-readable font
metrics, while the terminal window chrome follows the overall theme.
Quiet Work UI surfaces such as Workspace Overview and Release Notes avoid
status-board layouts, bespoke fixed overlays, and display-font body copy:
Workspace Overview uses a List + Detail work surface, and Release Notes is part of
the `gwt updates` screen, opened from the version label at the bottom of the
window: the version in use, the state of its update and what changed in every
release. These guardrails are covered by SPEC-2356 and
the frontend UI contract tests.
`prefers-reduced-motion: reduce`
disables the Living Telemetry pulse rim, status strip ticking, and Mission
Briefing intro reveal so the UI stays usable in motion-sensitive environments.
`forced-colors: active` (Windows High Contrast / macOS Increase Contrast)
falls back to system colors so accessibility is preserved.

### Hotkeys

| Combo | Action |
| --- | --- |
| `⌘B` | Focus the Board surface |
| `⌘G` | Focus the Issues surface |
| `⌘L` | Focus the Logs surface |
| `⌘?` | Toggle the Hotkey Overlay (cheat sheet) |
| `Esc` | Close any open overlay / drawer / dropdown |

The project rail lists **Themes**, **Issues**, **Agent history**, **Board**, **Settings**,
**Logs**, **Index**, and **Env vars**. The selected surface fills a fixed pane.
**Split view** adds an optional second pane. The status strip remains below the
content area. Reach other actions through the rail or their hotkeys.

### Accessibility

Every modal dialog (Hotkey Overlay, branch cleanup,
worktree migration, launch wizard) follows the WAI-ARIA
dialog convention: `role="dialog"` with an accessible name, `aria-modal`,
focus moves into the dialog on open and returns to the trigger on close,
Tab cycles within the dialog (no keyboard trap escape), and Escape
dismisses. Async loading stages signal `aria-busy="true"` so screen
readers track progress. Error regions use `role="alert"` for immediate
announcement. WCAG 2.1 AA contrast is asserted across every text /
surface combination in both themes.

## SPEC and Runtime Quick Reference

- SPEC source of truth: GitHub Issues labeled `gwt-spec`
- Execute any Issue-backed Work Item with `gwt-execute #N`; design-required
  Issues must have `plan` and `tasks` before implementation.
- Local cache path:
  `~/.gwt/cache/issues/<repo-hash>/`
- Managed agent integration files:
  `.claude/settings.local.json` and `.codex/hooks.json`
- List available SPECs:

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"issue.spec.list","params":{}}
JSON
```

- Read a SPEC:

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"issue.spec.read","params":{"number":1784}}
JSON
```

- Read one section:

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"issue.spec.section","params":{"number":1784,"section":"spec"}}
JSON
```

- Lint a SPEC artifact before handing it to a reviewer. The run checks FR / AS
  / T numbering, traceability-table consistency, supersede inline annotations,
  and section marker / roundtrip health, records the result in the Intake
  Inspection Snapshot, seeds the Finding Disposition Ledger, and prints the
  reviewer checklist. It exits non-zero when a critical finding is present.
  It also reports missing indexed comment IDs and unindexed artifact comments
  (including section and part numbers), without rewriting or deleting them.
  Section writes serialize writers sharing the host cache and check fresh body
  content before replacing the index; cross-host/external writes and unknown
  network outcomes are outside this guarantee.
  Section edit bodies must omit artifact markers; the operation adds them and
  rejects marker-bearing input before writing. `issue.spec.repair` repairs
  duplicated markers. After confirming that an old orphan artifact has been
  superseded, pass its comment ID in `archive_comments` to the repair operation
  (for example, `{"number":1784,"archive_comments":[12345]}`). This preserves
  the comment text and retires only its outer markers, including `part=N/M`
  markers from complete or incomplete orphan groups. Indexed comments are
  refused. Retrying the same IDs skips comments already archived.
  Run `issue.spec.lint` again to confirm index health.
  A hand-written gwt-spec Issue without the `gwt-spec` header and sections
  index refuses section edits. Pass `wrap_body` to the repair operation
  (for example, `{"number":1784,"wrap_body":true}`) to wrap the existing body,
  unchanged, as the `spec` section; the readback must match before the
  structure is kept. Then save `plan` / `tasks` with `issue.spec.edit`.

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"issue.spec.lint","params":{"number":1784}}
JSON
```

- Check whether the SPEC may be declared complete. Every section needs a
  GitHub-entity readback matching the snapshot, and every critical finding
  needs a disposition:

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"issue.spec.inspection.complete","params":{"number":1784}}
JSON
```

## Logs

Open the Logs surface and select **Project** for that project’s events, or
**Global** for startup and diagnostics without a project. Background events
remain with their originating project when you switch projects.

Diagnostic logs keep seven days of history by default, with a 2 GiB total
limit for `gwt.log.YYYY-MM-DD` files in each log directory. Other files,
including `ui-trace-*.jsonl`, are outside this limit. Oldest dated files are
removed first. If the current day alone reaches the limit, it restarts with
the next complete log entry.

- App logs:
  `~/.gwt/projects/<repo-hash>/logs/gwt.log.YYYY-MM-DD`
- Startup and global diagnostics:
  `~/.gwt/logs/gwt.log.YYYY-MM-DD`
- Session state:
  `~/.gwt/session.json`
- Project workspace state:
  `~/.gwt/projects/<repo-hash>/workspace.json`

### Session history

gwt keeps recent Session history in `~/.gwt/sessions/`. Background cleanup
runs on the first ledger view and at most once every 24 hours, removing
stopped history with startup restore disabled after 30 days of inactivity.
Saved windows and Sessions needed by runtime, recovery, or unfinished work
remain protected. Old abandoned write temporaries are also removed.
See [Issue #5025](https://github.com/akiojin/gwt/issues/5025) for the
retention policy and unreadable-record handling.

The GUI and daemon automatically clean up abandoned runtime namespaces while
preserving Session history and recovery data. See [Issue #5384](https://github.com/akiojin/gwt/issues/5384)
for the collection schedule, retention policy, and diagnostics.

### macOS filesystem activity and Spotlight

The per-worktree index watcher excludes the root `target/` directory's
descendants from its own macOS FSEvents stream, including when `target/` is
created after watching starts. A change to the directory entry itself can
still arrive from its parent and is filtered by the index path policy.
This controls only that gwt stream; it does not disable system-wide FSEvents
or other applications' subscriptions. The index watcher currently has no
production startup caller, so this exclusion alone does not establish the
cause of high `fseventsd` CPU usage.

For an existing worktree, open **System Settings → Spotlight → Search Privacy**
and add its `target` directory. For a new worktree, add `target` after the
first build creates it. Follow Apple's
[Spotlight privacy instructions](https://support.apple.com/en-gb/guide/mac-help/mchl1bb43b84/mac)
for your macOS version. gwt does not change Spotlight settings automatically.

To inspect host CPU alongside gwt diagnostics:

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"diagnostics.cpu","params":{}}
JSON
```

Each process sample includes `rss_bytes`, its resident memory in bytes, or `null` when
unavailable. RSS includes resident pages and does not measure live allocations.
The process list uses `ps` on macOS and Linux.

The `host_cpu` result includes the latest `fseventsd` process sample and the
sampling count and interval. On macOS, it samples three times one second apart
and warns when the same process exceeds 100% CPU in all three samples. Missing
processes or unavailable samples do not imply low CPU usage. A warning is an
observation, not proof that a particular worktree caused the load; inspect
active filesystem consumers and Spotlight privacy settings before attributing it.

Spotlight's own indexing daemon is reported from the Issues snapshot
instead: `spotlight` in `issue.monitor.status` lists every `mds_stores`
process with its CPU percentage and carries a `warning` once one of them
exceeds 100%. On a host with hundreds of worktrees the daemon can outrank the
agents themselves, which otherwise only reads as a slow host. The block is
present with no processes and no warning on platforms without Spotlight.

## Pending application updates

Click **Check** beside the version in the header to query the latest release
immediately. The result shows whether an update is available or why the check
failed, including a retry time for rate limits. If a previous update restarted
into the wrong version, the result names the expected version and the version
recorded after that restart. It offers **Retry update** through the usual update
dialog or **Manual install**.

A downloaded update can remain staged while agents finish their work. The
existing drain evaluates safety on the 15-second terminal convergence tick:
two quiet observations start a 60-second grace period before applying. The
`autonomous_tuning.update_drain_notify_after_secs` setting controls the repeated
waiting notification (default: 1800 seconds); it is not a forced restart deadline.
Agents are never terminated merely because that interval elapsed.

`~/.gwt/logs/update-YYYY-MM-DD.log` records the stage, wait/refusal reason and,
when another automatic evaluation is scheduled, `next_evaluation_at`. Unchanged
wait reasons do not create a log line every tick. The latest per-project
observation is refreshed on each evaluation; its timestamp is an observation,
not a guarantee that a stalled or stopped app will run the next tick.

The `release.status` JSON operation distinguishes `pending_update_version`
(the locally saved manifest version) from `pending_version` (a remote
release branch's unreleased version bump). `update_wait` reports the latest
matching local wait observation. If the payload is missing, `update_stage` is
`payload_missing` and the recovery action asks for a fresh download. `last_apply_result` and `last_apply_failure`
report the latest completed attempt; `attempt` is the resume marker's counter,
not a lifetime retry count. A successful result replaces the previous failure.
A failed install may restart into the old version: restarting alone does not
prove the update was applied. Follow the reported recovery action and check
`observed_version`. Requests made while an apply is already resolving or
committing are coalesced; a failed request permits an explicit retry.

## Development

### Build

```bash
cargo build -p gwt --bin gwt --bin gwtd
```

The `browser-check` skill (isolated GUI verification of this checkout) also
needs `jq` on `PATH` to read `hook.doctor` evidence. It is not required to run
gwt itself.

### Run

```bash
cargo run -p gwt --bin gwt
```

### Build a macOS app bundle

```bash
cargo install cargo-bundle
cargo bundle -p gwt --format osx
```

### Test

```bash
cargo install cargo-nextest --locked --version 0.9.146
cargo nextest run -p gwt-core -p gwt --all-features --test-threads=1
cargo test -p gwt-core -p gwt --all-features --doc
```

Nextest runs each test in a separate process, times out a test after 120 seconds, and continues with the remaining tests. Doctests use rustdoc separately.

### CI throughput measurements

To separate queue delays from dependency scheduling in the latest 50 completed
workflow runs (including failed/cancelled runs), without local Git history:

```bash
python scripts/ci_throughput.py --repo akiojin/gwt --queue --save target/ci-queue.json
python scripts/ci_throughput.py --input target/ci-queue.json
```

`--before` fixes the inclusive run creation cutoff; `--workflow test.yml` limits
the workflows sampled. The report separates run admission, job admission, and
the time from run start to job creation (dependencies and scheduling), and identifies each
run's longest job. Job admission includes concurrency-group waits; API timestamps
alone cannot attribute them to runner capacity. Skipped/cancelled jobs and reused
attempt timestamps are excluded from job wait distributions. Rerun admission is
unavailable because the run creation time belongs to the original attempt.

With Python 3.11+, authenticated `gh`, and local Git history for the merged PRs,
collect the latest 25 develop merges and save their input data:

```bash
python scripts/ci_throughput.py --repo akiojin/gwt --limit 25 --save target/ci-throughput.json
python scripts/ci_throughput.py --input target/ci-throughput.json
```

Run collection from this checkout (or specify `--root`). Fetch missing history
before collecting; for a shallow clone, use `git fetch --unshallow origin develop`.
`--before 2026-10-08T00:30:00Z` fixes the inclusive merge cutoff, and
`--workflow lint.yml` measures Lint using the same collection and replay path.
Replay needs neither GitHub access nor Git history. The saved baseline is:

```bash
python scripts/ci_throughput.py --input scripts/fixtures/ci-throughput-2026-10-08.json
```

Merge snapshots also record the current branch-protection context/app IDs and
each final head's check runs. `required_checks` reports the latest pre-merge
result for every required check, successful check durations, and the interval
from the earliest job in their check suites (including prerequisites) to the
last required completion. `complete_prs` accepts success, neutral, or skipped;
`all_success_prs` requires literal success for every check. Missing or incomplete
evidence is reported separately and does not count as a complete sample. This
uses protection at collection time, not historical protection; old snapshots
remain replayable but cannot supply these additional measurements.
Individual check durations exclude dependencies; an aggregator's short duration
alone does not prove that its underlying test or coverage pipeline is fast.

The JSON reports PR creation-to-merge time, each PR's latest successful final-head
workflow attempt, base synchronizations per merge, runner waits, and per-job
durations. Durations are in minutes; p50 is the median and p90 is nearest rank.
Workflow duration is `run_started_at` to `updated_at`; job duration is `started_at`
to `completed_at`. Runner wait is job `created_at` to `started_at`, after dependency
scheduling. All jobs and required jobs have separate wait distributions. Missing
samples remain unavailable; rerun jobs whose creation time follows their reused
execution time retain their duration but have unavailable runner waits.

The fixed 25-PR baseline reproduces p50 **130.27 minutes** from creation to merge
and **32.43 minutes** per Test attempt. Base synchronizations use merges whose
second parent belongs to the base's first-parent history: **115/25 = 4.6**.
The report also shows the historical `Merge ... develop` subject filter's
**110/25 = 4.4**, which omits five synchronizations with custom subjects.

### Shared frontend state (SPEC-5016)

Migrated frontend domains use `web/ui-state-store.js` to own immutable data. Receive
handlers update the model; views subscribe to selectors and render the committed
snapshot. Retain each unsubscribe function for views that can be removed. Keep
DOM nodes and renderer functions outside the model. Notifications also run for
unfocused windows, without a focus trigger. `subscribe` consumes every update
synchronously, including terminal packets. For views, `subscribeFrame` renders
the initial selection immediately, then batches changed selectors into one
callback per store using the latest snapshot. A 100 ms timer keeps rendering
when animation frames stop; unsubscribe or dispose cancels pending work. Usage
uses this path for its status summary, popover, settings, and Workspace view.
The shared
`ui-content.js` renderer selects plaintext or the backend's typed Markdown
tree from the content type. Assign `{ type: 'markdown_tree', nodes, body }`
(the host's `body_tree`) to a record's `content` when accepting it into the
model; the renderer maps nodes to elements and never parses HTML. Views pass that committed content
to `renderUiContent`; they do not choose Markdown or accept an injected renderer.
See [SPEC-5016](https://github.com/akiojin/gwt/issues/5016) for
the migration inventory and acceptance criteria.

### Capacity for heavy verification

Only canonical `verify.run` acquires the host-wide verification lease.
Register the verification matrix with `verify.plan`, then run it with
`verify.run`; it acquires and releases the lease for each Heavy command.
Light commands can overlap other runs and outstanding Light commands run before
Heavy commands. Heavy commands retain their relative order; gwt artifact
restoration runs last. An admission timeout before the first remaining command
starts preserves any predecessor without writing a replacement record. Later
timeouts retain completed results in an incomplete, non-PASS deferred record.

For a single package's library, a positive test-name filter is Light.
Nextest also supports one `-E 'test(=module::case)'` or
`--filterset='test(=module::case)'` exact filter here. The name must contain only
ASCII letters, digits, underscores and colons. Repeated filtersets, broader or
compound expressions, and widened package/target selection remain Heavy.

The following short non-Cargo gates are Light and run without a Heavy lease:

| Command | Resource bound |
| --- | --- |
| `git diff --check` (including `--cached`) | Checks whitespace in a diff |
| `node scripts/check-coverage-threshold.mjs <summary> <threshold> ...` | Reads an existing coverage JSON; does not run tests |
| `actionlint` without custom checker options, `shellcheck`, `yamllint` | Static analysis of workflow, shell, or YAML files |
| `taplo check`, `taplo fmt --check` | TOML validation or formatting checks |
| `typos` | Static spelling checks |

These gates have a 60-second execution timeout on both local and daemon hosts.
A timeout records a failure (exit 124), preserves diagnostic output, and stops
the command's process tree. Fix the reported command and rerun the full matrix.
Existing markdownlint and scoped Cargo classification is unchanged. Unknown
commands, script wrappers, the coverage producer `coverage-summary.mjs`, Cargo
builds or broad tests, and headed Playwright remain Heavy.
`actionlint -shellcheck` / `-pyflakes` overrides also remain Heavy because they
can launch arbitrary wrappers. Bounded commands reclaim descendants on normal
completion as well as on timeout.
The Node reader also remains Heavy when its effective `NODE_OPTIONS` is nonempty,
because those options can preload arbitrary modules. An explicit `NODE_OPTIONS=`
disables inherited options and retains Light classification.

Retry with the same full requested matrix and headed E2E nominations. `verify.run`
automatically resumes only a valid admission-deferred record with identical
owner, session, execution authority, plan content hash, source fingerprint and
requested commands. All preceding commands must have passed without a signal.
Other records, including failed, killed and crashed runs, start fresh; a
registered plan mismatch still requires `verify.plan`. Resumed evidence refers
to its immutable predecessor by id/hash and retains its original start time and
per-command headed E2E, nextest and admission evidence. The full matrix and
required headed Chromium results in dark/light must pass before Overall PASS
or Ready.
Heavy Cargo commands in independent worktrees and build directories share a
bounded host pool. Its default capacity is the smallest of one slot per eight
logical CPUs, one per 16 GiB of memory, and four, with a minimum of one. To override
the capacity, set the following in `~/.gwt/config.toml`:

```toml
[verification]
slots = 4
```

The same worktree or effective Cargo target directory stays serialized.
Unknown command wrappers and older binaries retain exclusive admission.
Each child gets its own temporary directory. Admission reserves disk space for
the target and temporary volumes above the configured build-artifact GC floor;
`verification.disk_budget_bytes` overrides the measured per-run byte budget.
The default reservation is 5,904,433,337 bytes (about 5.5 GiB) on each distinct
volume, based on measured target and temporary growth plus 20% headroom.
If a volume cannot fit its reservation plus the GC floor even when empty,
`verify.run` refuses immediately and reports its path, reserve, floor, total, and
free bytes. Move the affected Cargo target or `TMPDIR` to a larger filesystem.
`verify.lease.status` reports `capacity`, `running`, `available`, each holder in
`slots`, and the shared FIFO queue with holder ETAs. Inspect it before retrying:

A non-resident reservation keeps exclusive FIFO priority for three minutes
after its last refresh. After that grace, resident work may pass it in the
verification lane, including commands that require exclusive admission.
Status reports the bypass reason; the reservation retains its arrival and
expiry. Rerun `verify.run` with the identical full matrix to reclaim that
priority. A successor attempt inherits an existing deferred reservation before
waiting for Cargo artifacts; an older attempt cannot cancel the successor's turn.

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"verify.lease.status","params":{}}
JSON
```

Each `verify.run` publishes an attempt before waiting for admission. Inspect
your latest attempt with `verify.status`, or pass `params.attempt_id` to inspect
an exact attempt. Its JSON output includes the attempt ID, lifecycle status,
interruption reason and whether its FIFO reservation remains:

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"verify.status","params":{}}
JSON
```

Cancel a superseded attempt using the returned ID and a reason:

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"verify.cancel","params":{"attempt_id":"<attempt-id>","reason":"superseded matrix"}}
JSON
```

Cancellation requires the same project, worktree, session and execution
authority. Foreign attempts are refused with `not your verification attempt`.
It records `interrupted`, releases only that attempt's reservation immediately,
and stops its owned command tree. Runner death also releases its reservation
without waiting for the reservation TTL. An interruption is neither PASS nor a
test failure; rerunning the same matrix creates a fresh attempt. A cancellation
before the first command starts preserves the previous verification record.

Verification children disable Git terminal prompts and Git Credential Manager
interaction by default. Authentication that requires a GUI or terminal prompt fails instead
of waiting for input. Cached credentials remain usable.

For a same-project holder reported as a reclaim candidate, call
`verify.lease.release` with `params.lease_id` and a nonempty `params.reason`.
Release confirms that no workload remains before reclaiming the holder. Running
workloads stay protected; use the caller-owned cancellation above for your own attempt.

Initial `cargo build -p gwt --bin gwtd`, ordinary Cargo builds, TDD tests,
lint, coverage, direct headed browser checks, and pre-push checks run
directly without a verification lease. Completion still requires canonical
verification evidence.

`verify.lease.status` returns `holder_project_relation` (`same_project`,
`other_project`, or `unknown`), `holder_reclaim_candidate`, and
`holder_intervention`. Another project's holder, an unidentified owner, or an
inconclusive activity reading is protected: `holder_intervention: forbidden`.
Additional sampling does not authorize stopping an `unknown` holder. Only a
same-project reclaim candidate or legacy control channel reports
`canonical_release_only`; canonical
release rechecks its state and refuses requests from another project. A refusal
must not be bypassed with `kill` or `pkill`.

`estimated_remaining_ms_uncertain: true` accompanies the ETA: it is a batch
estimate or lease TTL, not a live progress counter. An unchanged value does not
prove a stall. `waiter_action: wait` means waiting for canonical admission is
expected; a pending queue position grants no permission to stop the holder.

`verify.run` saves an unfinished record before starting commands. If the runner
is terminated externally, a companion records the interruption, the last active
command, and any completed command results. `execution.status` distinguishes
`running` and `interrupted` from `missing_record`; interrupted evidence cannot
authorize completion or a PR and requires a new run. The diagnostic copy at
`.gwt/tmp/verify-run.json` is written atomically; the machine-local trusted record
remains authoritative. The interruption reason says `signal unknown` when the
exact signal cannot be observed.

The `pre-push` hook deliberately runs only a check that does not compile the
workspace: the SKILL.md frontmatter validation. Formatting and Markdown style
are not checked. A Git hook runs under `git push` rather than under
`gwtd`, so it cannot take the verification lease, and a heavy Cargo job
started there saturates the host while another worktree holds the lease.
Clippy, the test suites, and the 90% coverage threshold are enforced per
pull request by the Lint, Test, and Coverage workflows instead.

**Migration:** `verify.lease.acquire`, `verify.lease.hold`, and
`verify.lease.extend` now return an error without creating a holder or
reservation. Replace manual acquisition around canonical verification with
`verify.run`; remove acquisition around ordinary Cargo commands. Existing
legacy holders can be drained explicitly from their owning project without
killing their processes:

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"verify.lease.release","params":{"lease_id":"<lease-id>"}}
JSON
```

Lease transitions are recorded in
`~/.gwt/runtime/verification-coordinator/lease-events.jsonl`. Verification
has its own coordinator lane: semantic search and index builds keep excluding
each other on `~/.gwt/runtime/index-coordinator` (one model-loaded runner at
a time), and neither lane waits for the other.

### Performance verification environment

Canonical headed E2E commands also record their measurement environment. For a
non-browser performance command, add the command-local assignment
`GWT_VERIFY_PERFORMANCE=1` to its entry in `verify.plan` and `verify.run`.
If the GUI was started separately, also set `GWT_VERIFY_TARGET_PIDS=1234`
(comma-separated PIDs for multiple targets).

On Windows, verification waits for the CPU hard caps on its gwt pane Jobs to
clear before measuring. All canonical slots and the legacy verification lane
participate; configured caps return after their holders leave. Process priority
and pane-close cleanup remain in effect.

If an ancestor GUI has no registered Job, `verify.run` automatically retries
the same measured request in a hidden worker without restarting that GUI.
Windows must confirm that the worker starts outside all Jobs before gwt puts
it in a dedicated cleanup Job. The worker keeps the same session, environment,
working directory, and complete verification matrix; its temporary context is
encrypted for the current Windows user and removed after transfer. If Windows
cannot provide that environment, recovery refuses and reports the cause.
Separately nominated GUI targets still need their own readable, uncapped Jobs.

The command's `measurement` evidence records target PIDs and start times,
observed Job caps, sampled CPU time/utilization, admission wait, and cap-relief
wait. The waits are admission/preflight durations, not an estimate of OS thread
scheduling delay. The runner and nominated GUI have `required_uncapped: true`;
other descendants provide CPU context and retain their ordinary resource policy.
A remaining cap or unreadable environment for a required target produces
`ENVIRONMENT_INCOMPATIBLE`; it cannot authorize completion or a Ready PR.
Correct the reported environment and rerun the same registered matrix.

### PR head verification

To correct a PR targeting the wrong branch, use `pr.edit` with `params.number`
and `params.base` (for example, `develop`). Base alone is a valid update; the
existing editing authority checks still apply. To retire an incorrect PR, use
`pr.close` with `params.number` and optional `params.comment`. A supplied comment
is recorded before closing; if it fails, the PR stays open. Closing preserves
the branch and is available without producing authority or verification evidence.

Use `pr.head_check` with `params.base` (for example, `develop`) and optional
`params.head` to compare a canonical passing verification record with the live
remote head without creating or editing a PR. The JSON diagnostic reports the
record ID, verified/remote/base SHAs, product commits/files, and whether local
verification is still fresh. A base-only comparison does not refresh stale
evidence; missing, incomplete, failed, or corrupt records are unprovable.

Before creating a Ready PR, `pr.create` compares the live remote branch with
the HEAD recorded by `verify.run`. Its response and the PR body preserve both
SHAs, the base SHA, and the comparison result. Bookkeeping under `.gwt/` and
base synchronization alone are allowed. Commits outside the verified history
and the target base that change product files, including changes later reverted,
are refused; extra source changes introduced by a merge are also refused.
Unavailable remote history or an ambiguous comparison cannot authorize Ready.

The refusal lists the product commits and files. Fetch the named remote branch,
fast-forward the local branch with `git merge --ff-only <remote-head-sha>`, then
register the affected verification matrix with `verify.plan` and rerun it with
`verify.run`. Retry `pr.create` after verification passes. A diverged local
branch needs conflict resolution before that fast-forward can succeed.

For an existing PR, `pr.view` compares its current remote head with the verified
SHA retained in its body and reports drift. An older PR for the current branch
can use its passing local verification record; missing evidence is unknown.
To preserve the diagnostic, copy the reported head comparison into `pr.comment`
(`params.number`, `params.body`) or `issue.comment` for the owning Issue. Viewing
a PR does not change its body or confirm that its current head is verified.

### GitHub API budget

Every `gh` call gwt makes shares one GitHub account budget across all
machines, worktrees, and agents. The `pr.list` inventory is cache-first: a
snapshot under `~/.gwt/projects/<hash>/pr-inventory-cache.json` answers
repeated reads for 5 minutes without touching GitHub, the bulk query stays
light, and `statusCheckRollup` / `body` are fetched per PR only when that PR
changed. Pass `params.refresh:true` when a decision needs the live state and
`params.include` (`["checks","body"]`, default `["checks"]`) to choose the
heavy fields. Every answer reports `source`, `cache_age_secs`, `throttled`,
`github_calls`, `hydrated` (successful per-PR fetches), and `skipped_unchanged`
(unchanged PRs skipped during a live read; zero on cache hits); when the budget is below its reserve the last snapshot is
served and `throttled` says why.

Empty checks on unchanged Draft/CI-not-started PRs are reused after snapshot
expiry too. Changes to `updatedAt` or the head commit invalidate their data;
running checks are polled every 10 minutes by default. Hydration runs with at
most five concurrent requests and 30 requests per read. Configure both refresh
intervals independently in `~/.gwt/config.toml` (zero disables that interval):

```toml
[pr_inventory]
cache_ttl_secs = 300
checks_refresh_secs = 600
```

Observe the budget with a free endpoint:

```bash
gwtd <<'JSON'
{"schema_version":1,"operation":"github.budget","params":{}}
JSON
```

The answer lists the primary windows GitHub reports (`graphql` / `core`),
a local estimate of the per-minute secondary limit (GitHub does not expose
it; the estimate comes from this machine's spawn ledger under
`~/.gwt/github-budget/`), the newest rate-limit refusal, and the throttle
decision a periodic read would get right now.

The source breakdown identifies callers such as `issue-cache.refresh` and
`issue-monitor.queued-issues`, including paginated requests. Failed Monitor
cache refreshes reuse general pages within the existing 15-minute freshness
window; queue reads and explicit refreshes still fetch live data.

### Releasing

Every push to `develop` that changes what is distributed publishes a release
candidate: the **Release** workflow tags the commit `vX.Y.Z-rc.N` and uploads
the same assets as a formal release to a GitHub prerelease. `X.Y.Z` is the
version the next formal release would get and `N` counts the candidates of
that version. A push that changes only spec files publishes none.

A formal release is the promotion of the newest candidate. Prepare Release
refuses to start until that candidate is published and covers `develop`; when
it refuses, wait for the Release run of the latest `develop` push and run it
again.

To cut a release, trigger the **Prepare Release** workflow from GitHub
Actions (Actions → `Prepare Release` → `Run workflow`). It runs on `develop`
and bumps the version, regenerates the `CHANGELOG`, and opens a
`release/vX.Y.Z → main` Release PR from that frozen develop commit. Later
develop merges leave the release head and its CI unchanged. You can release from any branch without
switching to `develop` locally. The `bump` input is `auto` (default),
`patch`, `minor`, or `major`. `auto` never produces a major release:
breaking markers in commits are only listed in the Release PR body, and a
major bump requires choosing `major` explicitly. The Release PR opens as a
draft: review it and mark it Ready, and it merges once the required checks pass.
Merging to `main` then runs the release pipeline (tag, GitHub Release,
cross‑platform binaries). Release recovery instructions live in
`.claude/commands/release.md`.

The Release PR body is reference-only: it lists delivered Issues as bare
`#N` references and never carries a closing keyword, because `main` is the
default branch and `Closes #N` there would close an Issue whose acceptance
criteria are still open. Issues are settled when their work merges into
`develop` (see above). After the merge, `release.yml` runs
`scripts/release_close_guard.py`, which reopens any Issue the Release PR
merge itself closed and leaves a marker comment.

### Release Asset Contract

```bash
node scripts/test_release_assets.cjs
```

### Frontend Bundle Contract

```bash
bash scripts/check-frontend-bundle.sh
```

### Release Flow Checks

```bash
bash scripts/check-release-flow.sh
```

### Lint

```bash
cargo clippy --all-targets --all-features -- -D warnings
```

## Project Structure

```text
├── Cargo.toml          # Workspace configuration
├── crates/
│   ├── gwt/            # Desktop GUI + WebView server + CLI dispatch
│   ├── gwt-core/       # Core library
│   └── gwt-github/     # GitHub Issue SPEC cache / update layer
└── scripts/            # Release, verification, and maintenance scripts
```

## Specs

Detailed requirements live in GitHub Issues labeled `gwt-spec`. Use
JSON operation `issue.spec.read` to inspect them locally through the cache-backed CLI.

## License

MIT
