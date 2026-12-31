---
id: agent-management
title: エージェント管理 — 検出・起動プロファイル・起動の再現・Resume／Continue の継続性
area: core
version: 17
revision: 1
status: current
depends_on: []
issues:
  - 1921
  - 8149
supersedes_issues:
  - 1921
---

# エージェント管理 — 検出・起動プロファイル・起動の再現・Resume／Continue の継続性

> 位置づけの確定（2026-12-10、オーナー裁定）：本ファイルは「移行元の記録」である。Issue #1921 の内容を原文どおりに残したもので、再設計（#8149）の正本は新しく起こす仕様の側に置く。本ファイルの中にある矛盾や古い契約（下の差異注記を含む）は、本ファイルの中では解決しない。必要なものは新仕様の側で別途起草する。実装や判断の根拠として本ファイルの条文を使う場合は、新仕様に同じ定めがあるかを先に確かめること。
>
> 転記注記：出典は Issue #1921（SPEC-3）のコメントに格納された SPEC 本体（`artifact:spec`、6 分割。issuecomment-6934745705・6934746071・6934746541・6934747177・6934747663・6934747995、2026-11-17 書き込み）。Issue 本文の index マップが指す版であり、これを現行形とした。それ以前の版（2026-11-13 の 5 分割ほか）は index から外れた旧版で、転記していない。原典は基底（Background〜Implementation Details）に約 70 の追補・配送記録が日付順に積まれた形で、全文は約 28 万字ある。
>
> 転記の方法：原典の `##` 節を 1 単位として保ち、節の中の項目を ID の種類で固定見出しへ機械的に振り分けた（FR → 機能要件、SC → 受け入れ基準、NFR → 非機能要件、それ以外 → 振る舞い）。文面は原文どおりで、原典の空でない行がすべて 1 回ずつ現れることを機械検査した。変えたのは見出しの階層（1 段下げ）と、連続する空行・行末の空白だけである。FR・SC・NFR の ID は原典のものを保持し、SC を AC へ振り直していない。原典には同じ番号が別の節で再利用されている FR がある（FR-088・FR-090・FR-091・FR-092・FR-194 ほか）。節の見出しと合わせて読むこと。
>
> 位置づけ（2026-12-07、#8149）：#1921 は未判定リストで「改訂の統合確定と #4734 との後継関係の確定が先」とされていた。照合の結果、#4734 は host_dead の世代引き継ぎのバグ修正（bug ラベル）で SPEC の後継ではなく、機能は現行コードに残っている（`crates/gwt-agent/src/` に 21 ファイル）。specs/ の 20 ファイルが #1921 を未判定の親として参照しており、本ファイルがその所有先になる。
>
> 差異注記（2026-12-07 の照合、develop `769b81f8689b`）：
> (1) 原典自身が古い記述の失効を宣言している。「2026-08-07 Current Baseline（normative）」が現行の範囲を定め、古いモデル名・スナップショットと、Normal 以外で skip-permission を落とす契約は Phase 77／79 に置き換えられた。基底の Background は ratatui のウィザードと Gemini・Copilot を前提に書かれており、現行の姿ではない。内容は原文どおり残した。
> (2) カスタムエージェント。基底と 2026-05-18 の追補はカスタムエージェント（External Agent）を扱うが、custom-agents-removal（#7026）が機能の廃止を定めている。コードには `crates/gwt-agent/src/custom.rs` がまだ残る。
> (3) Backend Override。2026-05-18 の追補が導入し、agent-backends-removal（#7505）が製品からの撤去を定めている。コードには `crates/gwt-agent/src/backend_store.rs` がまだ残る。
> (4) Gemini CLI は原典の「Issue #4660」節で退役済み。Launch Settings は原典の 2026-09-28 の追補で撤去済み。これらより前の節に残る Gemini・Launch Settings の記述は失効している。
> (5) 配布経路・セットアップは agent-distribution-routes-and-setup（#3864）、設定画面は settings-agent-management-surface（#5017）、起動ウィザードの画面は launch-wizard（#2014）、Hermes・OpenCode の個別契約は hermes-agent-alignment・opencode-agent-alignment が所有する。原典の該当記述との重なりは整理していない。
> (6) 個々の FR が現行コードで成り立つかは確認していない。原典には配送記録（「delivered」「reconciliation」などの節）が含まれ、仕様ではなく履歴である。

<!-- markdownlint-disable MD018 MD024 MD034 MD050 -->

## 目的と対象範囲

コーディングエージェントの検出、起動プロファイルと起動コマンドの組み立て、保存した起動内容の忠実な再現、Resume／Continue／再起動での継続性を定める。原典の「2026-08-07 Current Baseline（normative）」による所有範囲は次のとおり（原文は「振る舞い」の同名の節）。

- provider の検出・プロファイル・launch builder
- 保存された起動内容の忠実な再現（saved launch fidelity）
- 厳密な Resume／Continue／relaunch の継続性
- 解決済みの権限設定を Normal／Resume／Continue にわたって忠実に運ぶこと

## 対象外

原典の Current Baseline による。

- Monitor のキュー方針（#3165）
- 自律マージ（#3200）
- PM のライフサイクル（#3431）
- 共有の権限ポリシーそのもの（#3248）。ある入口が skip を強制するかどうかは、#3165／#3431 など呼び出し側の owner が決める。

## 用語

原典に独立した用語の節はない。用語の定義は各節の本文にある（External Agent と Backend Override の区別は「2026-05-18 Amendment」、Recovery Record は「2026-07-16 Amendment: Unified Agent Recovery v2」など）。

## 振る舞い

原典の本文のうち、要件・基準の ID を持たない部分（ユーザーストーリー、背景、エッジケース、設計メモ、配送記録）を、原典の節ごとに原文どおり置く。

### 2026-08-07 Current Baseline（normative）

- #1921 is the owner for provider detection/profile/launch builder、saved launch fidelity、exact Resume / Continue / relaunch continuity。It does not own Monitor queue policy（#3165）、autonomous merge（#3200）、or PM lifecycle（#3431）。

- Shared permission policy is #3248; #1921 transports the resolved setting faithfully across Normal / Resume / Continue。Whether an entrypoint forces skip is decided by #3165 / #3431 / other caller owners, not by a hidden #1921 default。

- Phase 71 T-364..368 references closed #3290 and unrelated SPEC #1924 and is stale; remove it from current backlog。Phase 74 verify-only work is absorbed by later recovery verification。

- Current backlog is Phase 75 T-429/T-430、Phase 76 T-433/T-434、Phase 77 T-435+、Phase 78 T-447/T-448、Phase 79 T-449+。

- Old model label/snapshot and any contract that drops skip-permission fidelity for non-Normal modes are superseded by Phase 77/79 exact launch continuity。

### Background

gwt detects and launches coding agents (Claude Code, Codex, Gemini,
OpenCode, Copilot) with a dynamic wizard. Agents are detected via PATH
lookup combined with `--version` invocation. Custom agents are configurable
via the Settings management tab. The current ratatui wizard now restores the
branch-first launch flow, old-TUI-aligned step machine and popup chrome,
version cache, session conversion, and Settings-backed custom-agent CRUD.
This SPEC covers the complete agent management domain including detection,
wizard flow, custom agents, version cache, launch resolution, and the
reviewer-facing acceptance contract for that restored UX.

### User Stories

#### US-1: Launch hook-parity agents (P1) -- IMPLEMENTED

As a developer, I want OpenCode, OpenClaw, and Hermes Agent to appear as first-class launch choices with managed hook parity, so that I can switch agents without losing gwt runtime state, policy, and coordination behavior.

**Acceptance Scenarios:**

1. Given OpenCode, OpenClaw, or Hermes Agent is selected in the Launch Wizard, when the agent is launched, then gwt uses the provider-specific command, session/model/reasoning controls, and worktree-local managed config path for that provider.
2. Given a worktree is refreshed with gwt managed assets, when OpenCode, OpenClaw, or Hermes Agent runs provider-native hooks, then the provider hook is normalized into the canonical gwt hook events and reaches runtime-state, workflow-policy, Board reminder, and skill stop-check handlers.
3. Given provider hooks emit a policy denial or prompt context result, when the native provider supports an equivalent response, then the managed bridge returns the provider-native block or context shape without requiring user-owned global config changes.

### Edge Cases

- Agent binary exists in PATH but is a broken symlink.

- Multiple versions of the same agent installed (e.g., via nvm, different PATH entries).

- Custom agent command contains spaces or special characters in the path.

- npm registry returns unexpected JSON format during version cache fetch.

- Version cache file is corrupted on disk.

- Network timeout during version fetch (should not block startup).

- Quick Start history file grows very large (hundreds of entries).

- Agent detection runs concurrently with user opening the wizard.

- Session conversion attempted while the session has active PTY I/O.

- Session conversion updates agent identity without reopening the current transcript buffer.

- Installed version also appears in the cached version list and must not be
  duplicated in the UI.

- User keeps the default model label selected; launch should omit an explicit
  `--model` override instead of passing the human-readable placeholder text.

- User selects Claude Code with an effort-capable model and then switches
  back to a non-effort-capable model before leaving `ModelSelect`; the
  wizard must drop any staged `ReasoningLevel` choice so launch does not
  export a stale `CLAUDE_CODE_EFFORT_LEVEL`.

- User picks Claude effort `max` on a non-Opus model; the wizard must
  either hide `max` or refuse the selection so launch never exports an
  unsupported combination.

- Upstream Codex CLI renames or removes one of the four reasoning levels;
  the launch builder mapping must be updated and the wizard contract
  reviewed before the next release. The wizard UI must never silently
  fall through to a label that no longer corresponds to a valid Codex
  value.

- `CLAUDE_CODE_EFFORT_LEVEL` already exists in the inherited profile
  environment; selecting `auto` in the wizard must not unset the inherited
  value via `env -u` tricks — gwt simply does not inject the var, and the
  child process inherits whatever the profile provided.

### Implementation Details

#### Agent-Specific Environment Variables

##### Claude Code

| Variable | Value | Purpose |
|----------|-------|---------|
| `CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS` | `1` | Enable agent teams |
| `CLAUDE_CODE_EFFORT_LEVEL` | `low` \| `medium` \| `high` \| `xhigh` \| `max` | Adaptive reasoning effort level for Claude `opus` / `sonnet` launches (Opus 4.7 / Opus 4.6 / Sonnet 4.6). Exported only when the wizard selects a non-`auto` level. `xhigh` is the Opus 4.7 default (Claude Code v2.1.111+) and clamps to `high` on Opus 4.6 / Sonnet 4.6. `max` is `opus` only and persists across sessions only through this env var. Takes precedence over `/effort`, `--effort`, `settings.json`, and skill/subagent frontmatter. |
| `CLAUDE_CODE_NO_FLICKER` | (not set by default) | Legacy no-flicker renderer override. gwt must not force this for Claude Code launches; users may opt in through profile or custom-agent env only when needed. |
| `DISABLE_TELEMETRY` | `1` | Disable Statsig metrics |
| `DISABLE_ERROR_REPORTING` | `1` | Disable Sentry error reporting |
| `DISABLE_FEEDBACK_COMMAND` | `1` | Disable feedback command |
| `CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY` | `1` | Disable session surveys |
| `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC` | `1` | Disable all non-essential traffic |
| `IS_SANDBOX` | `1` | Sandbox mode (Unix/macOS only) |

##### Codex

| Variable | Value | Purpose |
|----------|-------|---------|
| `OPENAI_API_KEY` | (from config) | Authentication |

##### Gemini

| Variable | Value | Purpose |
|----------|-------|---------|
| `GOOGLE_API_KEY` or `GEMINI_API_KEY` | (from config) | Authentication |

##### Common (All Agents)

| Variable | Value | Purpose |
|----------|-------|---------|
| `GWT_PROJECT_ROOT` | active worktree or repo root path | Launch target for agent context |
| `TERM` | `xterm-256color` | Terminal type |
| `COLORTERM` | `truecolor` | Color support |
| Profile env vars | (from profile) | User-defined environment overrides |

#### Agent CLI Flags

##### Claude Code

| Flag | Description |
|------|-------------|
| `--print` | Non-interactive mode (SDK mode) |
| `--dangerously-skip-permissions` | Skip permission prompts (legacy behavior) |
| `--permission-mode bypassPermissions` | Bypass all permission checks (alternate permission-mode form) |
| `--model <model>` | Model selection (alias: `sonnet`, `opus`, or full name) |
| `--allowedTools <tools>` | Tools that execute without prompting (pattern matching supported) |
| `--disallowedTools <tools>` | Tools removed from context entirely |
| `--effort <level>` | Effort level: low/medium/high/xhigh/max on Opus 4.7 (requires Claude Code v2.1.111+); low/medium/high/max on Opus 4.6; low/medium/high on Sonnet 4.6. gwt does not use this flag; it exports `CLAUDE_CODE_EFFORT_LEVEL` instead so `xhigh` / `max` persist across sessions (see env var table). |
| `--continue`, `-c` | Continue most recent conversation |
| `--resume <id>`, `-r` | Resume specific session by ID or name |
| `--name <name>`, `-n` | Set session display name |
| `--append-system-prompt <text>` | Append to system prompt |
| `--max-turns <n>` | Limit agentic turns (print mode) |
| `--max-budget-usd <amount>` | Limit API spend (print mode) |
| `--worktree <name>`, `-w` | Run in isolated git worktree |
| `--bare` | Minimal mode (skip auto-discovery) |
| `--verbose` | Verbose logging |

##### Codex

Model list snapshot: **2026-09-05** (Issue #3962). This supersedes the
2026-07-10 list, which superseded the 2026-04-06 list and the Phase 46
`Default (Auto)` Codex model-row contract. The wizard mirrors the current
Codex picker and selects `gpt-6-astra` explicitly.

| Flag | Description |
|------|-------------|
| `resume [SESSION_ID]` | Resume a specific Codex interactive session by session/thread ID |
| `resume --last` | Continue the most recent Codex interactive session |
| `--model <model>` | Picker order: `gpt-6-astra`, `gpt-5.6-sol`, `gpt-5.6-terra`, `gpt-5.6-luna`, `gpt-5.5`, `gpt-5.4-mini`, `gpt-5.3-codex-spark` |
| `-c model_reasoning_effort=<level>` | Slider values are `low`, `medium`, `high`, `xhigh`, `max`, and `ultra`, limited by model capability. |
| `-c service_tier=fast` | Fast mode (Codex-only speed tier). Independent from skip-permission settings |
| `--full-auto` | Approval/sandbox automation convenience alias (not a Fast mode toggle) |
| `--yolo` | Skip permissions (Codex legacy flag) |
| `--enable web_search` | Enable web search (v0.90.0+) |
| `--enable collaboration_modes` | Enable collaboration (v0.91.0+) |
| `-c shell_environment_policy=inherit` | Shell policy |

##### Gemini

| Flag | Description |
|------|-------------|
| `--non-interactive` | Non-interactive mode |
| `--yolo` | Skip permissions (Gemini legacy flag) |

##### GitHub Copilot

| Flag | Description |
|------|-------------|
| `--yolo` | Skip permissions (Copilot legacy flag) |

#### Session File Schema (`~/.gwt/sessions/{base64_path}.toml`)

```toml
[session]
id = "uuid-v4"
worktree_path = "/absolute/path"
branch = "feature/foo"
agent = "claude"  # agent identifier
agent_label = "Claude Code"
agent_session_id = "session-xxx"  # for resume
tool_version = "1.0.0"
model = "claude-sonnet-4-5"
skip_permissions = false
codex_fast_mode = false
launch_command = "bunx"
launch_args = ["@openai/codex@latest", "--no-alt-screen", "resume", "--last"]
created_at = "2026-01-01T00:00:00Z"
updated_at = "2026-01-01T00:00:00Z"
last_activity_at = "2026-01-01T00:00:00Z"
status = "running"  # unknown | running | waiting_input | stopped
display_name = "My Session"
```

- File path: Base64 URL-safe no-pad encoding of worktree path

- Idle timeout: 60 seconds → status changes to `stopped`

#### Custom Agent Schema (`~/.gwt/config.toml`)

```toml
[tools.customCodingAgents.my-agent]
id = "my-agent"
displayName = "My Agent"
agentType = "command"  # command | path | bunx
command = "my-agent-cli"
defaultArgs = ["--flag"]
skipPermissionsArgs = ["--yolo"]

[tools.customCodingAgents.my-agent.modeArgs]
normal = []
continue = ["--continue"]
resume = ["--resume"]

[tools.customCodingAgents.my-agent.models]
default = { id = "default", label = "Default", arg = "" }

[tools.customCodingAgents.my-agent.env]
MY_AGENT_TOKEN = "xxx"
MY_AGENT_BASE_URL = "https://example.internal"
```

The `[tools.customCodingAgents.<id>.env]` sub-table is optional. Missing entries deserialize as an empty map so existing custom agent rows remain valid without migration. Values that match secret name patterns (see FR-063) are masked in agent launch audit logs.

#### Claude Code (OpenAI-compat backend) Preset

The preset seeds a custom agent that routes Claude Code's Anthropic Messages API traffic through an OpenAI-compatible upstream (local LLM runtime, self-hosted gateway, etc.). The preset form captures `base_url`, `api_key`, and a single `default_model` (discovered from `GET {base_url}/v1/models`); all four model-role variables receive the same ID. Save is gated by a successful `/v1/models` probe (FR-061).

```toml
[tools.customCodingAgents.claude-code-openai]
id = "claude-code-openai"
displayName = "Claude Code (OpenAI-compat)"
agentType = "bunx"
command = "@anthropic-ai/claude-code@latest"
defaultArgs = []
skipPermissionsArgs = ["--dangerously-skip-permissions"]

[tools.customCodingAgents.claude-code-openai.env]
ANTHROPIC_API_KEY = "sk_..."
ANTHROPIC_BASE_URL = "http://192.168.100.166:32768"
ANTHROPIC_DEFAULT_HAIKU_MODEL = "openai/gpt-oss-20b"
ANTHROPIC_DEFAULT_OPUS_MODEL = "openai/gpt-oss-20b"
ANTHROPIC_DEFAULT_SONNET_MODEL = "openai/gpt-oss-20b"
CLAUDE_CODE_SUBAGENT_MODEL = "openai/gpt-oss-20b"
CLAUDE_CODE_ATTRIBUTION_HEADER = "0"
DISABLE_TELEMETRY = "1"
DISABLE_ERROR_REPORTING = "1"
DISABLE_FEEDBACK_COMMAND = "1"
CLAUDE_CODE_DISABLE_FEEDBACK_SURVEY = "1"
CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC = "1"
```

Notes:

- `CLAUDE_CODE_ENTRYPOINT`, `CLAUDE_CODE_EXECPATH`, and `CLAUDECODE` are deliberately NOT seeded; Claude Code sets them for itself and manual overrides risk drift.

- `CLAUDE_CODE_NO_FLICKER` is deliberately NOT seeded by built-in Claude Code launches or the OpenAI-compatible preset. Current Claude Code fullscreen rendering is owned by Claude Code itself; users who need the legacy override can add it through profile or custom-agent env.

- The telemetry-disable group mirrors the built-in Claude Code agent (see `Agent-Specific Environment Variables -> Claude Code`) so outbound calls to Anthropic's telemetry endpoints are suppressed when the inference path is routed to a non-Anthropic upstream.

- Users can remove or override any entry in `Settings > Custom Agents > Edit` after save without the preset being re-validated.

- Launch time does NOT preflight `/v1/models`; Claude Code's own error output surfaces any upstream failure after spawn.

- On Host runtime, gwt probes `bunx @anthropic-ai/claude-code@latest --version` before spawn. If that probe fails, launch falls back to `npx --yes @anthropic-ai/claude-code@latest` while leaving the saved preset definition untouched.

#### Version Cache Schema (`~/.gwt/cache/agent-versions.json`)

```json
{
  "claude": {
    "versions": ["1.0.54", "1.0.53", ...],
    "fetched_at": "2026-01-01T00:00:00Z"
  },
  "codex": { ... }
}
```

- TTL: 24 hours from `fetched_at`

- Max 10 versions per agent

### 2026-04-15 Frontend Migration Note

- #2008 が native/browser GUI における Agent/Claude/Codex window surface と generic wizard chrome の owner になる。

- #2009 が Branches window から Launch Agent Wizard を開く entry presentation の owner になる。

- 本 SPEC は agent launch semantics、runtime state、process lifecycle、session metadata、skill/profile 適用 contract の owner として維持する。

- ratatui modal や TUI 固有の interaction language は legacy surface reference とし、frontend は同じ domain contract を再利用して実装する。

#### US-14: PresetId-Based Custom Agent Preset Dispatch (P1) -- IMPLEMENTED

As a developer extending Custom Agent presets, I want the Settings preset
registration path to dispatch by stable preset id and opaque payload so that a
new built-in preset can be added without creating a new frontend event variant,
main dispatch arm, service wrapper, or preset-specific WebSocket handler.

**Acceptance Scenarios**

1. Given the Settings UI saves the existing Claude Code OpenAI-compatible preset, when it sends the add-from-preset request, then the request contains the stable preset id and a payload object rather than a preset-specific top-level input field.
2. Given the backend receives that request, when the preset id is recognized and the payload matches that preset schema, then the backend seeds the same CustomCodingAgent shape and TOML/env output as the existing Claude Code OpenAI-compatible path.
3. Given the backend receives a recognized preset id with an invalid payload, when dispatch runs, then it returns the existing custom-agent invalid-input error surface without partially persisting a custom agent.
4. Given a future preset is added, when its factory and payload schema are registered in the preset catalog, then protocol, main WebSocket dispatch, and custom-agent service code do not need a new preset-specific branch.

#### Success Criteria

- Existing Settings UI MVP can register the Claude Code OpenAI-compatible preset through the new generic event shape.

- Focused tests prove generic payload deserialization, preset factory dispatch, invalid payload handling, duplicate rejection, and current seeded env output.

- `cargo test -p gwt -p gwt-agent` passes after the refactor.

#### US-15: Developer sees agent runtime state at a glance (P1) -- IMPLEMENTED

As a developer running multiple agents in parallel, I want to see whether each
agent is thinking, waiting for my input, or errored, so that I can route my
attention to the agent that is ready for my next turn without opening every
window.

**Acceptance Scenarios**

1. Given an agent window has just been spawned, When the PTY is still starting, Then the reported WindowState is `Running`.
2. Given an agent window receives a Claude Code / Codex `UserPromptSubmit`, `PreToolUse`, or `PostToolUse` hook, When the hook payload is processed, Then the WindowState is `Running`.
3. Given an agent window receives a `Stop` hook (turn complete), When the hook payload is processed, Then the WindowState transitions to `Waiting`.
4. Given an agent window crashes or exits with a non-zero code, When the PTY status is captured, Then the WindowState is `Error`.
5. Given an agent window exits with code 0, When auto-close runs, Then the window is removed and no `Stopped` state is reported for the agent surface.
6. Given a non-agent (shell) window, When its PTY exits with code 0, Then the reported WindowState is `Stopped` and the window remains visible.
7. Given an agent window exists but no hook events have been received yet, When a consumer reads the WindowState, Then it falls back to the PTY-derived `Running` as a backwards-compatible default.

#### US-16: Codex goal command is available after launch (P1)

As a developer launching Codex from gwt, I want the upstream `/goal` command to
be available immediately so that I can set or inspect a long-running task goal
inside the Codex session without editing `~/.codex/config.toml` by hand.

**Acceptance Scenarios**

1. Given I launch Codex through the Launch Wizard or Quick Start, when the
   spawned Codex CLI starts, then its argv includes `--enable goals`.
2. Given I resume or continue a Codex session through gwt, when the spawned
   Codex CLI starts, then its argv still includes `--enable goals` without
   changing the resume subcommand ordering.
3. Given I launch any non-Codex built-in or custom agent, when launch argv is
   built, then no `goals` feature flag is injected.
4. Given the canvas Codex preset path reads canonical default args, when it
   resolves the preset, then the canonical default args remain limited to
   agent-neutral defaults such as `--no-alt-screen`; the `/goal` flag stays in
   the Codex-specific launch builder path.

#### US-15 Follow-up: Aggregate agent surfaces show WindowState runtime labels (P1)

As a developer monitoring multiple agents from aggregate surfaces, I want the
same runtime state shown everywhere an agent is listed so that an agent waiting
for my next prompt is never mislabeled as still running.

**Acceptance Scenarios**

1. Given an active agent window has composed WindowState `Waiting`, when the
   Active Work sidebar renders that agent, then its visible status label is
   `Waiting` even though its workspace coordination category remains `active`.
2. Given the Launch Wizard lists an existing live session for the selected
   branch, when that session's composed WindowState is `Waiting`, then the
   live-session row shows `Waiting window` instead of `Active window` or
   `Running window`.

**Functional Requirements (additional)**

**Success Criteria (additional)**

### 2026-05-18 Amendment: External Agent vs Backend Override 概念分離

このアメンドメントは、Custom Coding Agent が「ユーザー追加の外部 CLI
(External Agent)」と「built-in agent (Claude Code / Codex) の LLM バックエンド
差し替え (Backend Override)」という本来別概念のものを 1 つの汎用 schema
(`[tools.customCodingAgents.<id>]`) に押し込めていた抽象漏れを解消する。
SPEC-1921 FR-091 で表面化していた「Custom 扱いだが実体は Claude Code」用の
package-runner fallback 特例は、Backend Override を built-in agent の attached
profile として一級表現することで自然消失する。

#### US-17: Backend Override as built-in attribute (P1)

As a user, I want to redirect Claude Code or Codex traffic to a local
OpenAI-compatible runtime (LM Studio, llmlb, self-hosted proxy) without
having that redirection conflated with user-added external CLI agents, so
that Settings, Launch Wizard, and persisted-session relaunch all treat
"external agent" and "backend swap" as distinct primitives.

**Acceptance Scenarios:**

1. Given Settings exposes two distinct surfaces -- `Custom Agents` for
   external CLIs and `Agent Backends` grouped per built-in agent -- when the
   user adds a `LM Studio` backend for Claude Code, then the entry persists
   under `[builtinAgents.claudeCode.backends.<id>]` and never appears in
   `Custom Agents`.
2. Given a saved Claude Code backend named `lmstudio`, when the Launch
   Wizard selects Claude Code, then a Backend picker step shows
   `Default Anthropic | lmstudio` and the spawned process inherits the
   chosen profile's env (`ANTHROPIC_BASE_URL`, `ANTHROPIC_API_KEY`,
   `ANTHROPIC_DEFAULT_*_MODEL`, `CLAUDE_CODE_SUBAGENT_MODEL`).
3. Given a saved Codex backend named `llmlb`, when the Launch Wizard
   selects Codex, then a Backend picker step shows
   `Default OpenAI | llmlb` and the spawned process inherits the chosen
   profile's Codex-equivalent env (`OPENAI_BASE_URL` / `OPENAI_API_KEY` and
   any provider-specific model override required for `--enable goals`).
4. Given an existing user config has
   `[tools.customCodingAgents.claude-code-openai]` seeded by the legacy
   `ClaudeCodeOpenaiCompat` preset, when gwt starts, then the row is
   silently migrated to
   `[builtinAgents.claudeCode.backends.claude-code-openai]` and removed from
   `customCodingAgents` without any user prompt or UI notification.
5. Given a persisted session recorded
   `AgentId::Custom("claude-code-openai")` and the same migration has run,
   when relaunch is requested, then it resolves to
   `(AgentId::ClaudeCode, backend_id="claude-code-openai")` and reuses the
   migrated profile.
6. Given the user opens the Launch Wizard immediately after a fresh install
   (no saved backends, no legacy rows), when Claude Code or Codex is
   selected, then the Backend picker shows only `Default <Provider>` and
   launch proceeds with no env override -- preserving the regular Claude
   Code / Codex behavior as the zero-config default.

**Edge Cases (additional):**

- The migration scan finds two legacy rows whose ids collide after move
  (e.g., a user-renamed `claude-code-openai` plus an auto-seeded one). The
  scan MUST disambiguate deterministically (suffix `-N`) and MUST NOT
  abort startup.

- A backend profile referenced by a persisted session has been deleted
  from config. Relaunch MUST fall back to the agent's default backend
  (no env override) and surface a non-blocking notice in the relaunch
  flow.

- A legacy `customCodingAgents` row uses `command =
  "@anthropic-ai/claude-code@latest"` but has no `ANTHROPIC_BASE_URL` (a
  Claude Code launcher without a real backend override). The migration
  MUST NOT touch it; it stays in `customCodingAgents` and is rejected at
  save time once new External Agent validation rejects Claude Code's own
  package name (so external CLIs cannot impersonate built-in agents).

#### Schema (TOML)

```toml
# External CLI (user-added agent gwt has no built-in knowledge of)
[tools.customCodingAgents.aider]
id = "aider"
displayName = "Aider"
agentType = "command"
command = "aider"

# Backend Override for built-in Claude Code
[builtinAgents.claudeCode.backends.lmstudio]
id = "lmstudio"
displayName = "LM Studio"
baseUrl = "http://192.168.100.166:32768"
apiKey  = "sk-..."
model   = "openai/gpt-oss-20b"

# Backend Override for built-in Codex
[builtinAgents.codex.backends.llmlb]
id = "llmlb"
displayName = "llmlb"
baseUrl = "http://127.0.0.1:8080"
apiKey  = "sk-..."
model   = "local/qwen3-coder"
```

Backend profile schema is per-built-in. Common fields (`id`, `displayName`,
`baseUrl`, `apiKey`, `model`) MUST be honored by every supported built-in.
Built-in agents MAY add optional extension fields (e.g., Claude Code may
expose `haikuModel`, `opusModel`, `sonnetModel`, `subagentModel` overrides
to map all four `ANTHROPIC_DEFAULT_*_MODEL` / `CLAUDE_CODE_SUBAGENT_MODEL`
roles to distinct ids when needed; default is to fan out the single
`model` to all four roles, matching the legacy preset's behavior).

### 2026-05-20 Follow-up: Gemini CLI package and model snapshot

#### US-18: Gemini launches through the official npm package (P0)

As a developer launching Gemini from gwt, I want versioned Gemini launches to
use the official Gemini CLI npm package and current model picker snapshot, so
that `latest` launches do not fail before the Gemini CLI starts and the model
dropdown matches the installed CLI.

**Acceptance Scenarios**

1. Given Gemini is launched with version `latest`, when gwt resolves the
   package-runner command, then the package spec is
   `@google/gemini-cli@latest` and the spawned process can reach the Gemini
   CLI package instead of failing with npm 404.
2. Given Gemini is launched with an explicit semver version, when gwt resolves
   the package-runner command, then the same official package scope is used
   with that version.
3. Given the Launch Wizard renders Gemini model choices, when the user opens
   model selection, then `Default (Auto)` remains available followed by the
   current Gemini CLI picker snapshot: `gemini-3-flash-preview`,
   `gemini-3.1-flash-lite-preview`, `gemini-2.5-flash`,
   `gemini-2.5-flash-lite`, `gemma-4-31b-it`, and `gemma-4-26b-a4b-it`.
4. Given a user tries to register `@google/gemini-cli` as an External Agent,
   when validation runs, then gwt rejects it as built-in impersonation and
   keeps Gemini launches on the built-in path.

### 2026-05-27 Amendment: Exact Agent Session Restore

When a persisted Agent/Codex/Claude window was open at shutdown, workspace restore must restore the same provider conversation session, not just the window rectangle. The restore path may auto-spawn an Agent window only when the corresponding persisted session has a real provider session id that supports exact resume (`--resume <id>` / `resume <id>`) and matching lifecycle evidence. Missing, placeholder, stale, or duplicate provider ids must not fall back to Continue, latest session, or a new session; the restored placeholder must remain stopped with a visible diagnostic.

Additional acceptance scenarios:

1. Given a restored Agent/Codex/Claude window has a matching persisted session with an exact provider session id, when gwt startup completes and the canvas is ready, then gwt removes the stale stopped placeholder and launches that same provider session in resume mode with the restored geometry.
2. Given the provider session id is missing or placeholder-only, when workspace restore runs, then gwt does not launch Continue/latest/new-session fallback and shows a diagnostic explaining exact session restore is unavailable.
3. Given a Shell window is restored, when workspace restore runs, then it remains a paused/stopped placeholder under SPEC-2020 and is not auto-spawned.

> Supersession note (2026-07-10): scenario 3 was superseded by Issue #2942
> ("restore everything the user did not explicitly close") — non-agent
> process windows (e.g. Shell) now relaunch fresh at startup. The Open
> Project restore path introduced by the same issue deliberately relaunches
> agent windows without exact ids as fresh sessions; the exact-resume-only
> rule of this amendment is enforced on the startup auto-resume path
> (implemented in Phase 65, T335–T338). The post-failure UX for exact ids
> whose provider conversation no longer exists is tracked as Issue #3274.

### 2026-05-28 Amendment: Windows npm `_npx` cache self-repair

Windows Host launches for npm-packaged agents can fail before the agent starts when npm's `_npx` ephemeral install is corrupted. The observed signature is a generated `.bin\claude.cmd` invoking `...\npm-cache\_npx\<hash>\node_modules\@anthropic-ai\claude-code\bin\claude.exe` while the package directory contains only `claude.exe.old.<timestamp>`. gwt must treat this as a repairable package-runner preparation failure, not as a normal agent failure left for the user to clean up manually.

Additional functional requirements:

Acceptance scenarios:

1. Given Windows Host Claude Code launch falls back from `bunx` to `npx`, and the `npx --yes @anthropic-ai/claude-code@latest --version` probe fails because `bin\claude.exe` is missing while `claude.exe.old.<timestamp>` exists under the same `_npx` install, when the user launches Claude Code, then gwt removes only that `_npx\<hash>` directory, re-runs the probe once, and proceeds with `npx --yes @anthropic-ai/claude-code@latest ...` if the probe succeeds.
2. Given a failed `npx` probe references a path outside `%LOCALAPPDATA%\npm-cache\_npx`, when gwt inspects the error, then it does not remove anything and surfaces the original failure as actionable diagnostics.
3. Given the `_npx` repair attempt fails or the re-probe still fails, when the launch completes, then no agent process is spawned and the agent window shows a failure detail explaining cache repair failed and how to retry manually.
4. Given an unrelated `npx` failure that does not match the missing-binary plus `.old.<digits>` signature, when gwt inspects the output, then no repair is attempted.

### 2026-06-10 Amendment: Windows `npx` probe timeout should not block terminal launch

Windows Host launches still execute `npx --yes <package>@<version> --version` before spawning npm-packaged agents so gwt can detect and repair the broken `_npx` cache signature from FR-107..FR-112. That probe is useful when it returns a concrete missing-binary failure, but a timeout is only an inconclusive preparation signal: on a cold npm cache or slow package extraction, the same `npx` command may take longer than the bounded probe and then succeed on retry.

Additional functional requirements:

Acceptance scenarios:

1. Given Windows Host Claude Code launch falls back from `bunx` to `npx`, and the first `npx --yes @anthropic-ai/claude-code@latest --version` probe times out without a verified broken `_npx` signature, when the user launches Claude Code, then gwt proceeds with `npx --yes @anthropic-ai/claude-code@latest ...` and the npm/Claude Code output is visible in the terminal.
2. Given the same probe times out but has already emitted a verified missing-binary path under `%LOCALAPPDATA%\npm-cache\_npx`, when gwt inspects the output, then it keeps the existing repair/re-probe behavior and does not bypass repair.
3. Given the `npx` probe returns an immediate unrelated error such as a registry failure, when gwt inspects the output, then it fails before PTY spawn with the actionable diagnostic as before.

### 2026-06-19 Amendment: Antigravity CLI Built-in and Gemini Legacy

Google has announced that Gemini CLI support for Gemini Code Assist individuals is transitioning to Antigravity CLI. gwt must expose Antigravity CLI as a first-class built-in agent through the native `agy` binary while preserving Gemini CLI for eligible legacy, Enterprise, and API-key workflows.

#### US-19: Launch Antigravity CLI as a native built-in

As a developer affected by the Gemini CLI consumer transition, I want gwt to launch Antigravity CLI directly through Google's `agy` command so the Launch Wizard remains usable after Gemini CLI support changes.

Acceptance scenarios:

1. Given Antigravity CLI is installed in `PATH` as `agy`, when the Launch Wizard loads built-in agents, then `Antigravity CLI` appears before `Gemini CLI (legacy)` and uses command key `agy`.
2. Given Antigravity CLI is launched with an explicit model, skip-permissions mode, or a persisted conversation id, when gwt builds launch args, then it emits `--model <model>`, `--dangerously-skip-permissions`, and `--conversation <id>` respectively, and never emits Gemini/Codex `--yolo`.
3. Given Antigravity CLI is distributed as a native binary in this slice, when version options are rendered, then gwt hides npm version selection and launches the installed `agy` binary directly.
4. Given Gemini CLI is still selected, when gwt displays built-in agents, then it preserves the existing `gemini` id, command, official `@google/gemini-cli` npm package, and model picker, but labels it `Gemini CLI (legacy)`.

Additional functional requirements:

Additional success criteria:

### 2026-07-10 Amendment: Codex 5.6 Model and Reasoning Slider Snapshot

> Snapshot refreshed 2026-09-05 (Issue #3962): the model list below is the
> current one. `gpt-6-astra` is the new default row and the retired
> `gpt-5.4` was removed. The slider contract (FR-122..FR-124) is unchanged;
> the retired-model fallback is specified in the 2026-09-05 amendment.

#### US-20: Select current Codex models with model-specific reasoning (P1)

As a developer launching Codex from gwt, I want the model picker and existing
Reasoning slider to match the current Codex CLI capabilities, so every model
starts with a valid effort without adding another configuration surface.

Acceptance scenarios:

1. The picker shows, in order, `gpt-6-astra`, `gpt-5.6-sol`,
   `gpt-5.6-terra`, `gpt-5.6-luna`, `gpt-5.5`, `gpt-5.4-mini`,
   and `gpt-5.3-codex-spark`, with the current descriptions.
   `gpt-6-astra` is the default row selected without an explicit choice.
2. Astra, Sol and Terra render six slider stops through Ultra; Luna renders
   five through Max; the other three models render four through Extra high.
3. Sol initially selects Low, Spark initially selects High, and every other
   listed model initially selects Medium.
4. After an explicit reasoning choice, a model change preserves a supported
   value and clamps an unsupported value to the target model's highest stop
   without a warning or confirmation surface.
5. Quick Start and saved-profile restore apply the same normalization.
6. Max and Ultra launch through `model_reasoning_effort=max` and
   `model_reasoning_effort=ultra`; Ultra adds no separate launch flag.

Additional functional requirements:

Additional success criteria:

### 2026-09-05 Amendment: Codex Model Snapshot Refresh — gpt-6-astra (#3962)

The Codex CLI picker changed: `gpt-6-astra` became the default model and
`gpt-5.4` was retired. US-20's list is refreshed in place above so this SPEC
stays the source of truth for the fixed snapshot, and the slider contract
(FR-122..FR-124) is unchanged. This amendment adds the one behavior the earlier
snapshot never needed: what a saved profile does when it points at a model the
picker no longer offers.

Acceptance scenarios:

1. Given a saved launch profile or Quick Start entry whose Codex model is
   `gpt-5.4`, when the wizard opens, then the model falls back to the default
   row (`gpt-6-astra`), the reasoning stop follows that model's own default,
   and the launch still proceeds.
2. Given that fallback, when the Settings form renders, then a non-blocking
   notice names both the dropped model and its replacement, and an explicit
   model choice clears the notice.

### 2026-07-15 更新: #3290 Safe Agent Process Resolution

#### Agent detection と launch の共通 process plan 移行

**受け入れシナリオ**

1. Given built-in または custom agent の検出、version probe、launch prepare、package-runner、PTY launch が実行される、When executable を解決する、Then SPEC-1924 の resolved process plan を消費し、各 caller は Windows shim/Bun/package layout を再解釈しない。
2. Given safe target が存在しない、When detection probe が実行される、Then agent unavailable と診断し、When actual launch が実行される、Then actionable pre-spawn error を返す。どちらも OS native dialog を表示しない。
3. Given `_npx` repair、installed/latest selection、timeout、session metadata が既存経路で使われる、When migration 後に同じ操作を行う、Then既存の選択規則と実 argv を維持する。

Capability cache は SPEC-3170、Usage probe は SPEC-2970、host-shell serialization は SPEC-2014、共通 resolution invariant は SPEC-1924 が所有する。

### 2026-07-16 Amendment: Unified Agent Recovery v2

#### Background

Intake and normal Execution currently use separate, incomplete continuity paths. The persisted Session can remember a provider id, while ephemeral Intake lifecycle, launch base identity, semantic discussion state, Board milestones, and source-retirement readiness are not committed as one recoverable unit. A crash can therefore leave a provider conversation alive but make it undiscoverable from gwt, delete a clean Intake before it is reconciled, or recreate only a stopped window without the discussion that led to it.

This amendment makes one project-scoped Recovery Record the continuity source for agent sessions. Exact provider resume remains the preferred path. A definitive provider rejection automatically continues from the latest durable checkpoint in a new root conversation; it never silently starts fresh. Ambiguous legacy evidence remains a user decision in Recovery Center.

#### User Stories

##### US-21: Resume an interrupted Intake or Execution session exactly

As a user, I want gwt to resume the same provider conversation after a crash, so that Intake discussion and normal implementation work continue without reconstructing context manually.

##### US-22: Continue safely when exact provider history is unavailable

As a user, I want a definitive exact-resume rejection to continue from the latest durable semantic checkpoint, while preserving an audit link to the source, so that provider cleanup does not destroy the work already curated in gwt.

##### US-23: Review multiple or ambiguous recovery candidates

As a user with several Intake sessions, I want an attention-only Recovery Center that shows every unresolved candidate and its evidence, so that I can confirm an ambiguous legacy binding without blocking already verified exact restores.

##### US-24: Receive the same Codex recovery guarantees on Host and containers

As a Codex user, I want root binding and user-turn durability barriers on Host, Docker, and Podman, so that runtime choice does not change crash-recovery correctness or expose a capability endpoint.

#### Acceptance Scenarios

1. **AS-R01 — pre-spawn durability**: Given a new Intake or Execution launch, when gwt is killed immediately before or after provider spawn, then the Recovery Record still contains session kind, canonical worktree, launch base ref and OID, provider, initial prompt, and launch stage; a failed initial durable write prevents provider spawn.
2. **AS-R02 — authoritative exact auto-resume**: Given an interrupted agent session has an authoritative provider root binding and an unchanged provider/runtime contract, when gwt starts, then it resumes that exact root automatically, newest candidate first, without showing a blocking modal.
3. **AS-R03 — two-phase handoff**: Given an exact recovery starts, when PTY spawn, bridge initialization, root verification, or provider readiness fails, then the source Recovery Record and source worktree remain recoverable; they are retired only after the replacement reaches Ready and the durable handoff is committed.
4. **AS-R04 — exact rejection fallback**: Given the provider definitively reports that the exact root no longer exists, when recovery handles the rejection, then gwt automatically creates a new root from the latest durable checkpoint, records source and target identities plus the downgrade reason, and does not start an empty fresh session.
5. **AS-R05 — ambiguous legacy candidate**: Given an old Intake has multiple provider conversations matching only cwd/time evidence, when migration runs, then all candidates appear in Recovery Center with their evidence and none is automatically mixed into the recovery record; one user confirmation becomes an authoritative binding for later startup.
6. **AS-R06 — Intake base fidelity**: Given a legacy or current Intake was launched at commit A and origin/develop later advances to B, when it is recovered, then its worktree is recreated at recorded commit A, not B.
7. **AS-R07 — managed versus user dirty**: Given an Intake contains only gwt-managed reduced-skill deletions and `.gwt/session-kind.json`, when cleanup classifies it, then it is managed/disposable; any user-created or modified content makes it user-dirty and prevents silent deletion.
8. **AS-R08 — startup ordering**: Given recoverable Intake candidates exist, when startup reconciliation and pruning run, then recovery/import classification completes before any Intake worktree is removed.
9. **AS-R09 — root-only checkpoint**: Given Codex root and subagent threads share a session tree, when child events arrive, then they cannot bind or replace the root checkpoint; root input, completed visible assistant messages, and structured question/answer pairs remain isolated.
10. **AS-R10 — capture allowlist**: Given provider traffic contains system/developer instructions, reasoning, tool calls/results, command output, environment/auth data, approvals, and ANSI PTY bytes, when a checkpoint is persisted, then none of those values are stored; only approved root-visible discussion content is present.
11. **AS-R11 — Host durability barrier**: Given Codex Host emits root-binding or root-turn JSON-RPC traffic, when the bridge forwards it, then the Recovery Store fsync completes before the response/input crosses the bridge; unknown JSON-RPC methods and fields remain transparent.
12. **AS-R12 — container parity**: Given Codex runs in Docker or Podman, when the bridge launches, then app-server and remote TUI communicate only through the selected service container's loopback, durability requests use the attached versioned control channel, and no published port, host gateway, LAN/VPN bind, or token-bearing argv/URL/log is introduced.
13. **AS-R13 — version fail-closed**: Given Codex TUI, app-server, bridge schema, or resolved runner versions disagree, when launch validates them, then the Codex session enters recovery attention with an actionable diagnostic and does not fall back to the legacy direct TUI path.
14. **AS-R14 — recovery retention**: Given a recovery is unresolved, when retention runs, then its content remains. Given it is resolved or explicitly discarded, then checkpoint content is purged immediately, provider history is untouched, and only a minimal 30-day tombstone remains.
15. **AS-R15 — existing recovery compatibility**: Given an existing normal Execution exact-restore candidate, when unified recovery runs, then its exact resume and geometry are preserved. Non-agent process restoration owned by #2942 is not reclassified as agent recovery.

#### Edge Cases

- Multiple unresolved recoveries point to the same provider root.

- A provider root changes after an inferred legacy match but before confirmation.

- The crash occurs after Board append fsync and before Recovery Store acknowledgement.

- A snapshot is written but event compaction has not started or only partially completed.

- Windows cannot replace an existing destination atomically.

- The Intake worktree has disappeared while the provider root and checkpoint remain.

- A container is recreated between sidecar readiness and TUI connection.

- A Compose service resolves to zero or more than one running container.

- The Codex remote token manifest is a symlink, has unsafe permissions, expires, or is reused.

- A provider returns a successful resume response for a root other than the expected root.

### 2026-07-21 Amendment: legacy launch ledger migration and lane parity

#### Ubiquitous language

- **Close evidence**: durable evidence that the user explicitly stopped or closed one current Session. Absence of that evidence is not itself a close.

- **Legacy close state**: the close state of one logical launch read from the pre-ledger aggregate JSON. The legacy format has no close event, so this state is always unknown.

- **Logical legacy launch**: one historical agent launch reconstructed from the append-only start and provider-exit observations in one legacy JSON history.

- **Lane parity**: Intake and Execution use the same close/restore decision. Only Intake worktree retention or recreation is lane-specific.

#### Additional acceptance scenarios

1. **AS-R16 — explicit close parity**: Given an Intake or Execution Session has durable explicit Stop or Close evidence, when gwt starts, then it does not auto-resume that Session.
2. **AS-R17 — interrupted parity**: Given a current Intake or Execution Session is known to be unclosed after a crash or natural provider stop, when gwt starts, then it resumes the exact provider session. Intake preserves or recreates its recorded ephemeral worktree before launch; Execution uses its persistent worktree.
3. **AS-R18 — unknown legacy close**: Given a logical legacy launch has no close evidence, when migration and startup run, then it is visible in Quick Start but is not auto-launched. When the user selects it, the recorded provider session id is passed as the exact resume target.
4. **AS-R19 — logical launch conversion**: Given one legacy history contains paired start/exit observations and independent or ambiguous observations, when it is imported, then each logical launch becomes one deterministic current Session record; ambiguous observations remain separate and no unrelated provider histories are combined.
5. **AS-R20 — repeatable bounded import**: Given migration is run repeatedly with valid, malformed, colliding, or oversized inputs, then valid imports remain idempotent, malformed inputs are isolated with diagnostics, existing ledger files are never overwritten, and source JSON remains unchanged.

#### Ownership and scope

- SPEC #1921 is the Primary owner for Session ledger migration and restore policy.

- SPEC #3214 is bundled-required for Intake worktree lifecycle parity.

- Issue #1681 is bundled-required as the original legacy JSON reader request.

- Full checkpoint reconstruction, transcript ingestion, and wholesale import of the historical unified-recovery branch are out of scope for this amendment.

### 2026-07-26 Follow-up: Bounded startup Session writes

#### User Story

##### US-25: Open gwt without rewriting unchanged Session history

As a user with a large durable Session ledger, I want startup recovery to preserve unchanged Session files byte-for-byte, so that opening gwt remains responsive and does not create avoidable durability I/O.

#### Acceptance Scenario

1. **AS-R21 — no-op Session preservation**: Given startup scans valid unchanged, migration-required, transition-eligible, and malformed Session files, when recovery classification runs, then the latest value is read under the per-Session lock, unchanged current files remain byte-preserved, schema migrations and still-eligible lifecycle transitions are updated atomically, malformed files are isolated, and the resulting recovery candidate set and lifecycle decisions remain unchanged.

### 2026-08-01 Amendment: Windows versioned agent package-runner safety

Completeness revision: 2026-08-03.

#### Background and ubiquitous language

Windows versioned Host launches currently prefer Bun for built-in agents and
prove only that the package runner itself answers a version probe. Two distinct
startup failures show that this does not prove the selected agent package can
launch safely: Codex receives a spaced initial prompt as multiple positional
arguments, while Claude Code can reach a placeholder native executable instead
of the installed native binary. The current runner-only probe also makes the
existing targeted `_npx` repair branch practically unreachable and permits a
probe/spawn version drift when `latest` is used.

- **Targeted launch**: a Windows Host launch for built-in Codex or Claude Code
  that selects `latest` or a semantic version. A missing or unhealthy installed
  Codex or Claude Code launch that intentionally falls back to its npm package
  is also targeted.

- **Requested selector**: the user/profile-facing value (`latest`, an exact
  semantic version, or `installed`).

- **Resolved package plan**: one immutable, runtime-only launch decision that
  contains the resolved npx executable, official package, exact semantic
  version, and complete package prefix used by probe and spawn.

- **Tool runtime provenance**: the persisted, path-independent record of the
  package, requested selector, resolved exact version, runner, and resolution
  reason used by a Session.

- **Package-specific probe**: execution of the exact package prefix with
  `--version`; a runner-only `npx --version` result is not package health.

- **Semantic handoff**: the intended package runner receives the exact prompt
  or resume identity and the actual materialized SessionStart hook publishes an
  authenticated provider Session identity. `WindowProcessStatus::Ready` or
  process survival alone is not proof because Ready is currently an alias of
  Running.

- **Verified `_npx` corruption**: a failed package-specific probe identifies an
  expected native binary missing below exactly one
  `%LOCALAPPDATA%\npm-cache\_npx\<hash>` directory while the matching
  `<binary>.old.<digits>` sibling exists.

- **Fail closed**: gwt stops before provider spawn, terminates the failed probe
  process tree, shows actionable English recovery guidance, does not try bunx,
  and does not publish a false launch, Work, delivery, Running, or semantic-ready
  success.

#### User Story

##### US-26: Start versioned Codex and Claude Code reliably on Windows

As a Windows user, I want every supported Host launch, resume, continuation,
and restore entrypoint for versioned Codex and Claude Code to preserve its
semantic input and either reach the correct provider Session or fail before
spawn with useful recovery guidance, so package-runner defects cannot produce a
broken or falsely active agent window.

#### Acceptance Scenarios

1. **AS-WPR-01 — Codex prompt preservation**: Given a targeted Codex launch
   whose initial prompt contains whitespace and a hash-prefixed Issue number,
   when any spawning initial-launch route starts the provider, then the exact
   resolved npx package plan is recorded, the complete prompt reaches Codex as
   one optional prompt argument, and authenticated SessionStart identifies the
   provider Session without an unexpected positional-argument error.
2. **AS-WPR-02 — Claude native launch**: Given a targeted Claude Code launch on
   a machine where Bun would select a placeholder executable, when any spawning
   route starts the provider, then the exact npx package plan is used, the
   package's valid native executable starts, authenticated SessionStart succeeds,
   and no Bun remap, placeholder, or exit-255 failure occurs.
3. **AS-WPR-03 — exact plan and continuity fidelity**: Given a targeted fresh,
   resume, continue, Quick Start, Issue Monitor, Workspace/Branch/Board resume,
   durable Continue Work, or restore route, when it resolves and launches, then
   one immutable plan preserves the exact package version, prompt or provider
   Session identity, mode arguments, model, runtime, working directory,
   environment, and removal environment through probe, Session persistence, PTY
   spawn, and any later restore. A new explicit `latest` launch re-resolves;
   resume or restore reuses persisted exact provenance.
4. **AS-WPR-04 — canonical route coverage**: Given the canonical Phase 75 route
   manifest, when its 38 semantic route-state cases are evaluated, then all 32
   spawning cases prove semantic handoff for Codex and Claude Code with both
   `latest` and explicit semantic selectors, and all six no-spawn cases prove
   that they focus or reconcile existing state without resolving a package,
   spawning a provider, or publishing SessionStart.
5. **AS-WPR-05 — bounded repair and fail-closed errors**: Given npx is missing,
   metadata resolution fails or times out, the exact package probe fails or
   times out, or package installation is corrupt, when a targeted route prepares
   the launch, then gwt never invokes bunx. Only verified `_npx` corruption may
   delete exactly the identified hash directory once and retry the same probe
   once. Every other failure, and a failed repair retry, stops before provider
   spawn with actionable diagnostics and no false lifecycle outcome.
6. **AS-WPR-06 — compatibility and migration boundary**: Given a healthy
   installed direct launch, a direct Claude/Codex WindowPreset, an unmapped
   custom Bunx preset, Docker/Podman, a non-Windows launch, another npm-backed
   agent, or a legacy Session, when it is evaluated, then unrelated runner
   behavior is unchanged. Legacy exact/latest/installed provenance is migrated
   lazily on the next launch, and any migration failure leaves the old Session
   unchanged and retryable.

#### Edge Cases

- `npm view` returning malformed JSON, an array, a non-semantic value, a
  missing tag, or a version absent from package metadata is a metadata failure.

- Explicit semantic selectors do not query `latest`; their exact value remains
  immutable for probe, spawn, Session, and resume.

- A package-specific probe timeout is a targeted pre-spawn error even on a cold
  cache. It is never converted into a provider spawn for this Phase 75 scope.

- A corruption path outside the verified `_npx` root, a symlink/reparse escape,
  more than one candidate hash, or a missing `.old.<digits>` sibling is not
  repairable and must not be removed.

- Six canonical no-spawn variants do not depend on a version selector; package
  metadata and runner invocation must remain absent.

- Route 6 (`wizard.knowledge.spec-selected.configure`) remains a positive launch
  case while preserving the current Issue-kind collapse compatibility behavior.

- Existing Session files without provenance remain readable. Failed lazy
  migration must not partially rewrite selector or provenance fields.

- Future Codex app-server integration must consume the same immutable package
  plan as the TUI, but forward-porting the unmerged recovery/app-server branch is
  outside this amendment.

#### Ownership and scope

- **Primary Execution Owner**: SPEC #1921.

- **Reference-only**: SPEC #1924 for the shared resolved-process invariant;
  SPEC #2014 for Windows shell semantics; closed Issue #3290 for historical
  process-resolution evidence; Issue #3268 only as the prompt that exposed the
  Codex argument failure.

- **Bundled requirements**: Phase 66 FR-107 through FR-112 are retained and made
  reachable through the package-specific exact probe. Phase 67 FR-113/FR-116
  are superseded only for targeted Phase 75 launches as defined by FR-178.

- **Out of scope**: importing the unmerged Codex recovery/app-server branch;
  changing Docker/Podman or non-Windows runner order; changing unrelated agents;
  redesigning the launch-error UI; upgrading Bun; broad npm/Bun cache cleanup;
  or changing dormant launch surfaces into reachable product features.

### Phase 76 amendment: Codex Default-mode selection UI

#### User Story US-27 — Ask structured questions outside Plan mode

As a user running Codex from gwt, I want Codex to present its native structured
selection UI when a Default-mode turn genuinely needs my decision, so that I do
not have to switch collaboration modes only to answer a bounded question.

#### Acceptance Scenarios

1. **AS-DMRI-01 — all Codex launch routes**: Given a direct Codex preset, a
   wizard launch, Normal, Continue, Resume, Host, Docker, Backend Override, or a
   restored legacy Codex Session, when gwt constructs the provider command,
   then the canonical Default-mode request-user-input config override is present
   exactly once and supported Codex versions expose the native selection UI in
   Default mode.
2. **AS-DMRI-02 — compatibility and user authority**: Given a Codex version
   older than 0.106.0 or a user who explicitly disables the experimental
   request-user-input tool, when gwt launches Codex, then startup remains
   successful, the unsupported feature is ignored, and the explicit tool
   disable remains authoritative. gwt does not rewrite the user's Codex config.
3. **AS-DMRI-03 — mode boundary and response continuity**: Given a supported
   Codex version in Default mode, when the model requests a bounded choice and
   the user selects an option in the native overlay, then the answer reaches the
   turn and the session remains usable. Existing Plan-mode behavior and the
   gwt-discussion Plan-mode safety boundary remain unchanged.

#### Edge Cases

- Backend Override replaces `CODEX_HOME`, so relying only on the user's global
  Codex config cannot provide route parity.

- The CLI `--enable` form rejects an unknown feature on older Codex releases;
  the canonical override must use the tolerant config-override form instead.

- Existing unrelated config overrides must not cause the canonical override to
  be omitted or duplicated.

- Upstream Default-mode timeout or non-blocking behavior is version-dependent
  and is not part of this amendment's acceptance contract.

#### Ownership and scope

- **Primary Execution Owner**: SPEC #1921, independently deliverable from the
  open Phase 75 package-runner work.

- **Reference-only**: SPEC #1935 for selection-style skill guidance and SPEC
  #1933 for gwt application settings.

- **Out of scope**: changing Plan-mode semantics; relying on unreleased upstream
  non-blocking/auto-resolution timing; adding gwt-owned selection UI; mutating
  user Codex config; or implementing Phase 75 package-runner tasks.

### 2026-08-05 Amendment: Versionless Claude Model Rows

#### Background

The Claude picker in `crates/gwt/src/launch_wizard/options.rs` pins a model
generation in its display copy (`CLAUDE_DEFAULT_MODEL_LABEL`), so every Claude
Code model release makes the wizard stale. The Opus 5 release made the shipped
`Default (Opus 4.8)` row wrong again, repeating the churn already recorded in
SPEC #2014 (Opus 4.7 → Opus 4.8). The remaining coupling points are the
label-string comparison in `is_claude_opus_tier_model`, the version-bearing copy
in `CLAUDE_OPUS_REASONING_OPTIONS`, and the fixtures that pin the legacy default
label. `crates/gwt/web` hardcodes no model name; `options.rs` is the single
display source.

Claude Code owns model generations and exposes them through CLI aliases
(`default`, `best`, `fable`, `opus`, `sonnet`, `haiku`, the 1m context forms, and
`opusplan`). Curating the picker to five rows is a UI decision and does not
prevent a user from passing any other alias explicitly.

Provenance: this amendment formalizes the 2026-07-26 intake proposal recorded in
comment 5081616357, which could not be merged at the time. The identifiers it
reserved (US-25, FR-166–FR-169, SC-054–SC-055, Phase 74, T420–T425) were
consumed by later amendments before the merge happened, so they are reassigned
here.

#### User Story US-28 — Select Claude models without version-numbered labels

As a developer launching Claude Code from gwt, I want the Claude model picker to
show stable, versionless rows, so the wizard display does not go stale every time
Anthropic ships a new model generation.

#### Acceptance Scenarios

1. **AS-VCM-01 — picker contents**: Given the Launch Wizard model step for
   Claude, when the picker renders, then it shows Default, Opus, Fable, Sonnet,
   and Haiku in that order.
2. **AS-VCM-02 — versionless copy**: Given any Claude model row or effort row,
   when its label and description render, then no display string contains a model
   version number.
3. **AS-VCM-03 — alias launch**: Given a selected row, when gwt builds the Claude
   command, then Default launches without a model argument and the other four
   rows launch with the aliases `opus`, `fable`, `sonnet`, and `haiku`
   respectively.
4. **AS-VCM-04 — restore normalization**: Given a stored Claude model value
   outside the known identifier set, including the legacy version-numbered
   default label, when the wizard or Quick Start restores it, then it resolves to
   Default and launches without a model argument.
5. **AS-VCM-05 — identifier-based gating**: Given Fable or Opus, when effort
   gating is evaluated, then the opus-tier ladder applies from the stored
   identifier; Haiku still skips the effort step.

#### Edge Cases

- A user upgrades gwt while a profile still stores `Default (Opus 4.8)`; restore
  must normalize rather than render an unknown row.

- An alias unsupported by the installed Claude Code version must not be blocked
  by a gwt-side preflight; the CLI reports it.

- The 1m context variants, `opusplan`, and `best` remain valid arguments for
  users who pass them explicitly; this amendment governs only rendered rows.

#### Ownership and scope

- **Primary Execution Owner**: SPEC #1921 Phase 77, independently deliverable
  from the open Phase 75 package-runner work and Phase 76.

- **Supersedes**: Issue #3010 (`gate fable model option on Claude Code >=
  2.1.170`). FR-189 forbids gwt-side alias preflight, so version gating in the
  wizard is no longer the intended behavior.

- **Out of scope**: removing the 1m context variants, `opusplan`, or `best` as
  user-supplied arguments; changing Codex or Gemini model catalogs; changing the
  effort ladder itself.

### 2026-08-05 Amendment: Exact Relaunch Execution Continuity

#### Background

Issue #3457 proved that an exact provider relaunch can preserve the provider
conversation and linked Issue while losing the durable execution binding. Active
executions already recover in place through the #3423 `ReboundCurrent` path,
but terminal Blocked and Completed generations fall through the explicit
execution-continuation rules: Blocked is rejected and Completed may create a
successor. The resulting replacement Session cannot perform the same-Session
reverify/reopen or completed PR handoff required by the execution lifecycle.

Provider conversation resume and execution-generation continuation are distinct
operations. Relaunching the exact interrupted provider root must restore the
same durable Session identity without opening a successor generation, changing
the lifecycle status, or manufacturing authority for a legacy/unbound Session.

#### Root-cause refinement

The persisted evidence narrows the direct loss point to the Launch Wizard Quick
Start projection. The selected entry retains both the durable gwt Session id and
the provider resume id, but the launch request currently forwards only the
provider id. Consequently `LaunchConfig.predecessor_session_id` is empty, the
authority recovery coordinator is never called, Resume bypasses the Normal-only
genesis path, and a new unbound durable Session is saved. In the observed case
the omitted predecessor was already Blocked, so carrying the lineage alone is
insufficient: exact relaunch must also recover the same terminal Session without
invoking execution continuation.

#### User Story US-29 — Relaunch without losing execution authority

As a developer relaunching an agent after a model switch, app restart, or window
restore, I want the exact provider conversation to retain its durable execution
identity, so that Active work remains operable, Blocked work can follow its
same-Session reopen path, and Completed work can finish its PR handoff.

#### Acceptance Scenarios

1. **AS-ERC-01 - Active relaunch (revised 2026-09-28)**: The current
   authenticated Active owner reuses the durable Session and generation through
   `ReboundCurrent`. Continuation validation audit entries are allowed; this is
   not an assertion that the entire ledger remains byte-identical. Evidence:
   `execution_continuation_rebinds_current_generation_after_host_restart`.
2. **AS-ERC-02 - Blocked relaunch (revised 2026-09-28)**: The coordinator
   rejects continuation of a Blocked generation, which remains terminal.
   `prepare_resume_producing_authority` maps that refusal to `None`; the launch
   may proceed observation-only without producing authority. This does not
   promise that the replacement is the same bound Session or that it can reopen
   the predecessor. Explicit authenticated recovery retains its own contract.
3. **AS-ERC-03 — Completed automatic relaunch (revised 2026-09-28)**:
   Given the current owning durable Session has a Completed generation, when
   Automatic relaunch calls `prepare_resume_producing_authority`, then it
   preserves the durable Session id and installs the Active successor authority
   returned by `SuccessorCreated` before PTY/provider spawn. The completed
   predecessor remains historical; the live Session uses the successor generation
   and binding, rather than retaining the predecessor's terminal authority.
   Owner Issue **#4207** intentionally supersedes the original Phase 78 contract.
   Regression evidence: `automatic_resume_successor_created_installs_active_authority_before_pty_spawn`
   in `crates/gwt/src/app_runtime/tests.rs` (1 passed, 2026-09-28).
   Do not restore the obsolete terminal-generation gate.
4. **AS-ERC-04 - Rejected authority (revised 2026-09-28)**: Stale,
   tampered, foreign, owner-mismatched or repository-mismatched authority must
   not produce an authorized continuation. A coordinator refusal is mapped to
   `None` by the wrapper, allowing observation-only provider launch. Rejection
   is not a promise that provider spawn itself is prohibited. Evidence:
   `automatic_resume_with_stale_execution_binding_completes_without_genesis_authentication`.
5. **AS-ERC-05 - Unbound lineage (revised 2026-09-28)**: Unlinked sessions
   without authenticated producing linkage remain observation-only. An exact
   unbound Host identity eligible under the current coordinator may recover
   producing authority; this must not be confused with synthesizing authority
   from an arbitrary provider conversation id. Explicit continuation follows
   the same current coordinator's validation and lifecycle rules.

#### 2026-09-28 contract precedence and retained audit items

PM ruling: option A preserves the current #4207 coordinator. Revised AS-ERC-03
supersedes contradictory Completed-relaunch wording in this phase's background,
US-29, FR-190/FR-191/FR-193, SC-067/SC-068, historical implementation tasks and
plan, and later references to Phase 78 as always keeping the current generation.
Same durable Session identity does not imply the same execution generation:
Completed Automatic relaunch installs an Active successor before spawn. Other
lifecycle cases are not declared verified by this amendment, and old gate logic
must not be restored to make historical assertions pass.

- Active audit additions, Blocked observation-only fallback, and rejected-binding
  fallback are incorporated in revised AS-ERC-01/02/04 and recorded in the T447 audit (Issue #1921 comment
  5858701872); passing the Completed test does not establish these old scenarios.

- Quick Start lineage evidence: `quick_start_lineage_survives_model_and_reasoning_selection`
  and `quick_start_lineage_uses_the_durable_selection_after_step_cursor_changes`
  passed (2 tests, 2026-09-28). These tests do not prove FR-194.

#### Ownership and scope

- **Primary Execution Owner**: Issue #3457 under SPEC #1921 Phase 78.

- **Reference-only**: SPEC #3248 execution authority and same-Session
  reopen/completed-handoff contracts; Issues #3423 and #3425 as adjacent
  recovery evidence.

- **Out of scope**: weakening execution/verification/PR gates, changing
  `execution.reopen`, permitting terminal mutation, changing Session schema,
  arbitrary binding synthesis from provider ids, new legacy migration behavior,
  or redesigning provider resume UX. Existing authenticated exact-unbound Host
  recovery remains unchanged; this exclusion does not prohibit that recovery.

#### SC070 / Out of Scope clarification evidence (2026-09-28)

The PM approved the narrow lineage-preservation interpretation. The existing
`legacy_exact_unbound_session_migrates_and_binds_in_one_continuation` and
`execution_continuation_bootstraps_only_exact_unbound_host_identity` tests both
passed (1 each), demonstrating the allowed authenticated recovery boundary.
Together with `quick_start_resume_and_continue_launches_carry_durable_lineage`,
these preserve the original prohibition on a producer losing known predecessor
identity and owner, without prohibiting observation-only fallback.
Implementation has not been changed. FR-194 remains a separate, unreproduced
open audit item; this clarification neither waives it nor claims a reproduced bug.
Evidence logs: `/tmp/gwt-1921-t447-legacy-test.log`,
`/tmp/gwt-1921-t447-boundary-test.log`, `/tmp/gwt-1921-t447-producer-test.log`.

### Phase 79: Resume and Continue Skip Permission Fidelity (#3462)

#### Background and ubiquitous language

A saved **Skip Permission preference** is the user-selected boolean persisted in
Session, Quick Start, or previous-profile state. **Preference fidelity** means
that an enabled saved value remains enabled when gwt materializes a new provider
process. It is distinct from **forced permission readiness**, where an Execution
policy changes a false or unset source value to true; that broader policy remains
owned by SPEC #3248.

The obsolete Inspection Resume design suppressed Skip Permission whenever the
session mode was not Normal. Resume and Continue are now producing, interactive
launch modes, so that suppression creates route-dependent behavior: some
persisted-session helpers preserve the preference while Launch Wizard and legacy
Workspace Resume paths discard it.

#### User scenario and acceptance scenarios

As a developer resuming or continuing an agent session, I want the saved Skip
Permission choice to remain effective and editable, so every relaunch route
honors the permission policy I selected.

1. Given a built-in or custom-agent profile, Quick Start entry, or per-agent
   draft has `skip_permissions=true`, when Launch Wizard builds a Resume or
   Continue launch, then `LaunchConfig.skip_permissions` remains true and the
   provider-specific argument is present.
2. Given Resume or Continue manual setup is visible, when the settings section
   renders, then the existing accessible Skip Permissions toggle is shown with
   the restored effective value and the user can change it before launch.
3. Given legacy unlinked Workspace Resume rebuilds a config directly from a
   persisted Session, when the saved value is true, then the rebuilt config and
   provider argv preserve it.
4. Given the saved value is false, when any affected human-controlled route is
   materialized, then the value remains false; this phase does not force a
   permission bypass.
5. Given a live session is reattached without spawning a process, when focus is
   restored, then no permission argv assertion is required because no launch is
   materialized.

#### Out of scope and related artifacts

- Forced `false/unset -> true` permission readiness for linked or autonomous
  producing work is out of scope and remains the dependent follow-up in SPEC
  #3248 T-292 through T-304.

- No new frontend protocol, HTML control, CSS palette, modal primitive, Session
  schema, provider flag, or permission mode is introduced.

- Primary Execution Owner: Issue #3462. Canonical domain owner: SPEC #1921.
  Historical references: SPEC #3393 and Issue #3410.

### 2026-08-09 Amendment: Durable Board Delivery Recovery on current develop

Phase 72 の historical implementation は current Session / provider / worktree-form contract の証拠ではない。#1974 FR-063〜FR-069 を閉じる current implementation owner として、#1921 は次の限定された Recovery delivery slice を所有する。

#### Acceptance Scenarios

1. Agent が stable intent identity を持つ Board delivery を要求すると、sanitized exact payload と current project / Session authority を provider effect より先に durable Pending intent として保存する。
2. append 前後の crash、response loss、retry が発生しても、Local Board は同じ deterministic entry identity を一度だけ materialize し、同一 identity と異なる payload は Conflicted として拒否する。
3. acknowledgement は recovery identity、project、Session、provider、Board entry identity、payload digest、provider receipt がすべて一致するときだけ Pending を Acknowledged にする。foreign/stale/mismatched acknowledgement は zero-mutation で拒否する。
4. Recovery Center は Pending / Acknowledged / Conflicted と Ephemeral / Branch-backed / Unknown worktree form を public-safe projection で表示し、Acknowledged entry を既存 Board historyへ deep-linkする。Intake / Execution action lane は表示・分類に使用しない。
5. provider が deterministic caller identity と exact acknowledgement を保証できない場合、remote/local mutation より前に fail closed し、Pending を false acknowledgement や local fallback success に変換しない。

#### Scope Boundary

通常の human/GUI Board post と Slack/Teams通常投稿はこのsliceでdurable recoveryへ自動昇格しない。Slack/Teams exact delivery implementationはSPEC #2963に残す。旧Recovery v2全体、agent transcript/attachment recovery、Intake/Execution lane、別のSession ledgerは復元しない。

### 2026-08-13 Amendment: Manual Launch Generation Recovery (#3547)

#### Background and ubiquitous language

手動の **Manual Interactive Launch** は、人が Launch Agent wizard から明示的に要求する fresh linked-owner launch を指す。Issue Monitor delivery、Continue Work、persisted exact relaunch はそれぞれ独立した authority path であり、この amendment の対象ではない。

**Generation holder** は current execution generation の `initial_session_id` が指す durable Session である。holder の生存判定は次の三値を使う。

- **Live**: current binding と一致する local pane が gwt-owned PTY を保持していることを正証明できる。

- **Terminal**: Stopped / Interrupted、terminal window status、または dead/stopped runtime sidecar を正証明でき、genesis publication handshake が進行中でない。

- **Unknown**: remote runtime、読み取り不整合、launch handshake、または Live/Terminal のどちらも正証明できない状態。安全上 Live と同様に扱い、自動 takeover しない。

**Stop and start successor** は既存 holder を exact local pane 経由で停止し、観測済み generation/head を再検証して successor を準備する操作である。raw な二重 writer を許す "force" ではない。

#### User story

- **US-30**: 開発者として、以前の agent が停止または crash した Work で Launch Agent を一度押すだけで、安全な successor generation を開始したい。まだ生きている agent が holder なら、既存 pane へ移動するか、停止して successor を開始するか、何もしないかを明示的に選びたい。

#### Acceptance scenarios

1. current generation が存在しない linked owner で Manual Interactive Launch を要求すると、既存どおり genesis を一度だけ作成し、exact Session binding と producing capability を発行する。
2. current holder が Stopped / Interrupted、window Error / Stopped、dead PTY、または crashed runtime で Terminal と正証明されると、追加確認なしで successor を Prepared にする。authenticated Ready 前は predecessor が current のままで、Ready 後に exact owner + Session CAS の勝者だけが successor を Active にする。
3. current holder が exact local Live pane であると、Launch Wizard は `Move to existing pane`、`Stop and start successor`、`Cancel` を表示し、ユーザーが選ぶまで ledger、Session、capability、pane を変更しない。Cancel を安全な既定 action とする。
4. `Move to existing pane` は current generation、holder Session、worktree、ECR primary Session、local pane status がすべて一致するときだけ holder pane を focus し、successor を作らない。
5. `Stop and start successor` は観測した exact local holder pane を既存 stop primitive で停止し、owner lease 下で generation/head と Terminal evidence を再検証してから successor を準備する。holder が復活した、authority が変わった、または別操作が先に勝った場合は zero-additional-writer で fail closed する。
6. nonlocal / remote / Unknown holder では destructive action を有効化せず、Cancel と利用可能な非破壊 recovery route だけを示す。短い genesis-to-Session publication handshake を stale と誤認しない。
7. 同時 Manual Interactive Launch、再送、Prepared/aborted attempt があっても同じ predecessor から Active になる successor は一つだけで、敗者は exact rollback または actionable conflict になる。
8. Issue Monitor claim/delivery は Manual Interactive recovery policy を使用せず、terminal-looking holder でも既存の claim 排他・失敗・retry 契約を維持する。
9. persisted exact relaunch は Phase 78 の same-Session/current-generation continuity を維持し、この amendment の successor path に入らない。

#### Edge cases

- genesis binding が公開済みだが holder Session の final persistence が未完了な handshake window は Unknown とし、inflight/durable recovery evidence が消えて Terminal と再証明されるまで successor を準備しない。

- durable Session が Stopped でも exact local PTY が Running なら Live evidence を優先し、停止またはfocus以外のtakeoverをしない。

- window Error/Stopped、runtime sidecar、durable Sessionが矛盾する場合は、exact local terminalizationまたは全runtime terminalの正証明がない限りUnknownとする。

- client retry、二重click、wizard再open、別processからの同時launchは同じobserved fenceを複数writerへ昇格させない。

- old Prepared/Aborted attempt、owner kind/number mismatch、worktree replacement、generation head change、Session replacementは新しいmanual requestとfoldせずfail closedする。

- preparation後のwindow disappearance、capability failure、Ready timeout、activation lossはexisting exact rollback/reconciliationへ進み、predecessorをsettleしない。

#### Out of scope and related artifacts

- startup 時に全 Active generation を sweep/settle すること、remote holder を強制停止すること、raw parallel genesis を許可すること、Active を Blocked に偽装することは out of scope。

- Issue Monitor claim recovery、provider conversation resume policy、Phase 78 exact relaunch、provenance migration (#3527) は変更しない。

- Primary Execution Owner: Issue #3547. Canonical domain owner: SPEC #1921 Phase 81. Related safety contract: Issue #3415. Historical diagnostic-only fix: Issue #3426 / PR #3445. #3527 は observed Stopped case の provenance であり実装依存ではない。

### 2026-08-13 Amendment: Grok Build Built-in Agent (#3557)

#### Background and ubiquitous language

**Grok Build** は xAI が提供する terminal-native coding agent と、その公式 CLI `grok` を指す。gwt の **built-in agent** は、Agent descriptor registry を正本として identity、表示名、command、version probe、package metadata、capability を一体で提供し、Host PATH 上の検出結果に関係なく Launch Agent wizard から選択できる agent である。

**Continue latest** は current working directory に紐づく最新 Grok session を `--continue` で再開する操作、**Resume by ID** は既知の session identifier を `--resume <ID>` で再開する操作である。Grok Build CLI は引数なし `--resume` を latest resume として扱い、CLI picker を提供しないため、gwt の Resume picker capability には含めない。

#### User story

- **US-31**: 開発者として、Launch Agent wizard から Grok Build を他の built-in agent と同じ流れで選択し、installed version または package version を使って Normal / Continue / known-session Resume を起動したい。

#### Acceptance scenarios

1. Grok Build が Host PATH 上で検出されていない場合でも Launch Agent wizard の built-in list に `Grok Build` が表示され、検出有無は選択可否ではなく補助表示だけに影響する。
2. `grok` が利用可能な環境では descriptor 由来の version probe が `grok --version` を実行し、既存の非同期検出・version cache・wizard label pipeline に結果が反映される。
3. Normal launch は canonical `--no-alt-screen` を付け、Continue latest は `--continue`、known-session Resume は `--resume <ID>` を付けて既存 PTY pane 内で起動する。session ID の無い CLI picker は提示しない。
4. Skip Permissions を選択した launch は Grok Build の正式な `--always-approve` を付け、選択しない launch は permission flag を付けない。
5. package version を選択した launch は descriptor の `@xai-official/grok` metadata を既存 bunx/npx runner path に渡し、system/latest/semver の既存 version-selection contract を再利用する。
6. Agent identity の serialization、Launch Wizard の選択復元、pane/session config、running/stopped/error の PTY lifecycle は既存 built-in agent と同じ additive compatibility contract を満たす。
7. README.md と README.ja.md は対応 agent 一覧に Grok Build を同等の粒度で追加し、frontend の agent role label は canonical `Grok Build` 表記へ正規化する。

#### Edge cases

- `grok --version` の出力形式は固定文字列に依存せず、既存の version normalization/cache failure contract に従う。

- legacy session、unknown/custom agent、既存 built-in agent の serde と command mapping は変更しない。Grok variant の追加は additive に扱う。

- Resume session ID に空白または不正な値が渡る場合は既存 launch validationを維持し、shell command文字列へ連結せず引数単位で渡す。

- package runner の利用可否や install failure は既存の version-selection errorとして表示し、system `grok` へsilent fallbackしない。

- Grok project hook は project trust を必要とし、`--trust` は projectのMCP/LSP等にも影響するため、このphaseでは自動付与しない。

#### Out of scope and related artifacts

- Grok managed hooks、hook由来のWaiting/permission lifecycle、project trust automation、OAuth/API key設定UI、model/effort catalog、headless single-prompt modeはout of scope。hook parityが必要な場合はtrust境界を含むdedicated follow-up ownerで設計する。

- `--trust`、`--yolo`、Claude互換permission aliasは自動付与せず、公式の最小canonical flagだけを使用する。

- Primary Execution Owner: Issue #3557. Canonical domain owner: SPEC #1921 Phase 82. Official product/CLI/package contracts are the xAI Grok Build documentation, xai-org/grok-build repository, and `@xai-official/grok` package metadata.

### 2026-08-14 Amendment: Grok Build Launch Profile and PM Integration (#3557 / #3431)

This amendment supersedes the Phase 82 exclusions for Grok Build model/effort controls and PM eligibility. The original built-in-agent scope remains valid; the user-visible browser verification exposed that launch-time model selection was absent and that the Project Manager picker could not select Grok Build.

#### Background and ubiquitous language

**Grok launch profile** means the optional model identifier and reasoning effort applied when a Grok Build process starts. An empty value means “do not override the Grok CLI/config default”; it is not a human-readable placeholder passed to the child process. Grok model identifiers are account- and config-dependent, including custom models, so gwt does not own a fixed model catalog.

**Claude-compatible managed target** means the existing `.claude` skills/settings/hooks materialization path. Official Grok Build documentation states that Grok automatically reads Claude Code skills, hooks, instructions, permissions, plugins, agents, and MCP configuration alongside `.grok` without additional setup. gwt therefore reuses the existing Claude target rather than creating a duplicate `.grok` SOT.

#### User story

- **US-32**: 開発者として、Grok Build を Launch Wizard または Project Manager の agent として選び、必要な場合だけ model と reasoning effort を起動時に指定したい。これにより、custom/account-specific model を使いつつ、空欄では Grok の既定設定を維持できる。

#### Acceptance scenarios

1. Given Grok Build is selected in Launch Wizard, when manual launch settings are rendered, then a free-text Model field and a Reasoning effort control are shown; blank/Auto means no explicit CLI override.
2. Given a non-empty Grok model and/or effort is selected, when Normal, Continue, or Resume launch config is built, then the argument vector contains `--model <MODEL>` and/or `--effort <LEVEL>` exactly once without shell concatenation. Empty values emit neither flag.
3. Given Grok Build is installed or already configured for the project PM, when PM settings are opened, then `Grok Build` is selectable and Model/Effort are persisted in the same `PmLaunchProfile`. A running PM is not mutated until explicit restart.
4. Given a Grok PM starts or restarts, when managed assets are refreshed, then the existing Claude-compatible `.claude/skills/gwt-pm/SKILL.md`, coordination guidance, and hook settings are present and Grok can resolve `$gwt-pm` without `--trust` or a new `.grok` mirror.
5. Given an existing project/session/profile without Grok model or effort fields, when it is loaded after this change, then it retains CLI defaults with no migration and existing Claude/Codex/Gemini/OpenCode/Hermes behavior is unchanged.
6. Given a configured model or effort is rejected by Grok CLI, when the pane starts, then the CLI error remains visible; gwt does not silently substitute another model, effort, or agent.
7. Given a running PM profile differs by agent, model, or effort, when PM settings render, then the pending-restart indicator reflects the full profile difference and disappears after the restarted session reports the applied values.

#### Edge cases

- Model identifiers may contain provider-defined punctuation and are passed as one argument; whitespace-only input normalizes to absent.

- Effort `Auto` is persisted as absence and emits no flag. Supported common values follow the official CLI (`none`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`); provider/model-specific custom effort identifiers are not guessed by gwt.

- A configured Grok PM remains visible in the picker even if `grok` later disappears from PATH, matching the existing configured-agent preservation contract; launch failure is visible and no agent fallback occurs after an accepted profile.

- Existing tracked `.claude` assets retain the preserve-tracked policy. Grok selection must not overwrite user-managed tracked content.

- Continue and Resume must preserve the selected model/effort exactly as Normal launch does.

#### Out of scope and related artifacts

- Dynamic execution of `grok models`, account authentication, custom model endpoint setup, native `.grok` asset duplication, automatic project-hook trust, and provider-specific effort discovery are out of scope.

- Non-Grok expansion of `PM_SUPPORTED_AGENTS` remains the SPEC #3431 T-205 follow-up.

- Primary Execution Owner: Issue #3557. Canonical launch owner: SPEC #1921 Phase 82 addendum. Bundled PM owner: SPEC #3431 FR-026 addendum.

- Official evidence: <https://docs.x.ai/build/cli/reference>, <https://docs.x.ai/build/overview>, and <https://docs.x.ai/build/features/skills-plugins-marketplaces>.

### 2026-08-24 Amendment: Codex Goals Launch Compatibility

#### Background and ubiquitous language

Codex の **strict feature enable** は未知 feature 名を起動前エラーにする `--enable <name>` 形式を指す。**tolerant feature config** は未知 key を無害に保持できる単一 token の config override を指す。gwt は `/goal` availability を維持するが、installed runner が goals feature を実装していないことを理由に Codex 全体の起動を失敗させてはならない。

#### User story

- **US-33**: 開発者として、gwt が解決した Codex の世代にかかわらず agent を起動し、対応版では `/goal` を利用したい。goals 未実装の旧版でも未知 feature flag だけを理由に起動不能になってほしくない。

#### Acceptance scenarios

1. Given goals を知らない Codex 0.116.0 が Host PATH から解決される, when gwt が Normal / Continue / Resume launch argv を構築する, then strict `--enable goals` pair は含まれず、tolerant goals config を含むため CLI parsing は成功する。
2. Given goals が stable かつ既定有効の Codex 0.149.1 が解決される, when 同じ launch argv を構築する, then tolerant goals config は受理され、goal availability は維持される。
3. Given non-Codex built-in または custom agent が起動される, when launch argv を構築する, then Codex goals config は注入されない。
4. Given Codex Normal / Continue / Resume のいずれかを構築する, when runner prefix と session positional arguments を並べる, then goals config は独立した単一 token として一度だけ現れ、session routing と shell quoting を変更しない。

#### Edge cases

- Desktop gwt と terminal pane が異なる PATH snapshot を持ち、同じ端末上で Codex 0.116.0 と 0.149.1 を別々に解決する。

- `--version` は strict feature validation より先に終了するため、health probe が成功しても実 launch は未知 feature で失敗し得る。

- goals を実装しない版は tolerant key を無視して通常起動し、gwt は `/goal` の存在を偽装しない。

- 保存済み session、version cache、runner provenance、preset canonical args はこの変更で migration しない。

#### Supersession and scope boundary

This amendment supersedes Phase 58 US-16 acceptance 1-2, FR-093, and SC-018 only where they require the strict `--enable goals` transport. The goal-availability intent and non-Codex isolation remain normative. Phase 76 establishes the compatible single-token config precedent. No version-gated runner fallback, Codex upgrade, UI/CSS change, settings toggle, or session migration is in scope. Primary Execution Owner: SPEC #1921. Issue #3441 remains a separate owner-canonicalization work item.

### 2026-08-29 Amendment: Codex Managed Worktree Trust Preflight (#3729)

#### Background and ubiquitous language

Codex の **directory trust** は、effective `CODEX_HOME/config.toml` の exact project path に保存される `projects.<path>.trust_level` を指す。これは gwt-managed hook の content hash trust とは別の security boundary であり、permission bypass flag や親ディレクトリの trust では代替できない。

**Managed worktree proof** は、Issue Monitor の launch origin、linked Issue、canonical `work/issue-N` branch、project root、および authoritative Git worktree inventory の exact path が一致したときだけ成立する launch-scoped 証明である。単なる `working_dir`、automatic intent、Issue 番号、または boolean flag は managed proof ではない。

**Directory-trust prompt fallback** は、preflight の前提が provider drift などで破れた場合に、fully rendered Codex directory-trust prompt だけを識別して Issue Monitor の typed `NeedsHuman` へ移す安全網である。無活動時間による generic stall 判定ではない。

#### User story

- **US-34**: Issue Monitor を無人運用する開発者として、gwt が materialize した exact worktree へ Codex を起動するときは directory trust を process spawn 前に安全に登録し、登録不能または provider drift があれば無音の `launched` ではなく原因が分かる fail-closed 状態を得たい。

#### Acceptance scenarios

1. Given Issue Monitor が Codex の Normal または Resume launch を gwt-managed `work/issue-N` worktree へ解決した, when process spawn 前の preflight が走る, then effective Codex config の exact normalized worktree entry は `trusted` になり、directory-trust prompt を出さずに task 開始へ進む。
2. Given Issue metadata と branch 名だけを正しく見せた caller-supplied directory が authoritative worktree inventory に無い, when managed proof を検証する, then launch は config を変更せず fail closed し、任意 directory、親、sibling は trust されない。
3. Given exact entry が明示的に `untrusted`、Codex config が parse不能、lock/write が失敗、または provenance が不一致, when unattended launch を準備する, then process は生成されず、既存 Issue Monitor launch-failure 契約で exact Issue と原因を永続化し、slot を保持し続けない。
4. Given existing Codex config に model、provider、hooks、他 project の設定があり、hook trust と project trust が並行更新される, when registration が完了する, then unrelated settings と両方の更新を保持し、同じ sidecar lock によって lost update を起こさない。再実行は idempotent である。
5. Given Host launch に effective `CODEX_HOME` がある、または Docker launch に container-local cwd/Codex home がある, when project trust を登録する, then Host は effective host config、Docker は exact container config/path を使い、host path を container config へ書かない。
6. Given `codex_trust_managed_hooks=false`, when managed Issue Monitor Codex launch を準備する, then hook trust は既存 opt-out に従う一方、directory trust preflight は独立して実行される。manual/Quick Start、generic Continue Work、non-Codex launch は project trust を変更しない。
7. Given Issue Monitor が起動した Codex pane に fully rendered directory-trust prompt が現れた, when runtime screen classifier が観測する, then exact prompt だけが typed directory-trust failure として durable `NeedsHuman` に移り、active slot を解放する。通常 prose、partial frame、tool approval、unsupported provider は分類しない。
8. Given isolated fresh HOME/CODEX_HOME と実 Codex CLI, when managed worktree launch smoke を実行する, then prompt が現れず SessionStart と initial task progress を観測でき、parent/sibling/arbitrary directory は trust されない。

#### Edge cases

- Worktree path は child process cwd と同じ canonical/Windows normalization を用いる。Windows の device prefix 差だけで別 key を生成しない。

- Existing `trusted` は成功として扱い、existing `untrusted` は user security choice として上書きしない。unknown/non-string trust level は silent coercion せず失敗する。

- Config file が未作成なら parent directory と file を locked write path で作る。root が TOML table でない場合は fail closed する。

- Resume candidate の persisted worktree が消えて再 materialize された場合も、fresh authoritative inventory を再検証する。

- Issue Monitor には `Continue` strategy が無いため、generic Continue Work の separate provenance は本 amendment で自動 trust しない。

- Prompt fallback は directory-trust prompt の exact structure に限定し、時間閾値、一般的な `idle`、tool approval の Waiting semantics は変更しない。

#### Out of scope and related artifacts

- Generic inactivity timeout、unknown stall の自動 slot release、normal tool approval の lifecycle は Issue #3537/#3542 と SPEC #3165/#3431 の owner boundary に残す。

- Manual/Quick Start と generic Continue Work の自動 trust、Grok `--trust`、per-worktree CODEX_HOME、userのexplicit `untrusted` を自動解除する操作は out of scope。

- Primary Execution Owner: Issue #3729. Canonical launch owner: SPEC #1921 Phase 85. SPEC #3165/#3200/#3340/#3431 は既存 lifecycle primitive の reference-only ownerであり、generic semantics は変更しない。

- Official external contract: OpenAI Codex configuration reference の `projects.<path>.trust_level` と effective Codex config semantics。

### 2026-08-31 Amendment: Agent Process-Tree Resource Isolation (#3813)

#### Background and ubiquitous language

An **agent process tree** is the host PTY root launched as an AgentBootstrap process and every descendant it creates, including package runners, cargo, and rustc. A Shell pane and the gwt GUI process are not agent process trees.

A **start-gated resource policy** is a launch policy applied to the trusted PTY gate helper after its PID is known and before the real target is released. The target therefore cannot create an ungoverned descendant before priority and Job Object controls are active.

An **automatic per-agent budget** is derived from the repository's Issue Monitor `max_active` setting and the host logical-core count. It does not calculate or recommend the number of agents; that remains outside this amendment.

#### User story

- **US-35**: As a developer running several coding agents, I want every agent build tree to yield to the gwt GUI and stay within a predictable CPU and cargo-parallelism budget, while retaining explicit settings controls, so the application remains responsive during concurrent full builds.

#### Acceptance scenarios

1. Given an existing config with no resource section, when settings are loaded, then agent resource isolation is enabled with below-normal priority and automatic CPU/cargo limits; unrelated settings are preserved on save.
2. Given any direct or execution-bound AgentBootstrap launch, when the PTY target starts, then the trusted gate has already received the resource policy. Shell panes and the gwt process retain their existing priority and spawn path.
3. Given the default policy on Windows, macOS, or Linux, when an agent starts cargo and cargo starts a child process, then the descendants retain the lower scheduling priority. Windows uses BELOW_NORMAL, while Unix uses the configured nice mapping.
4. Given a Windows agent launch, when the Job Object is attached, then kill-on-close and a CPU hard cap are both configured for the whole tree. An explicit valid percentage is used as-is; automatic mode derives `max(1, 100 / max_active)`.
5. Given an agent launch with no explicit `CARGO_BUILD_JOBS`, when the environment is prepared, then gwt injects an explicit configured value or automatic `max(1, logical_cores / max_active)`. An existing explicit launch environment value wins. The value also reaches a Docker agent command environment, while container scheduling remains outside this amendment.
6. Given an invalid settings update or a failure to apply the process policy, when launch is attempted, then the update or launch fails before the real target runs and reports a diagnostic; it does not silently continue without isolation.
7. Given live gwt runs with zero, one, and three simultaneous agent full builds, when at least 30 post-warmup UI request/reply samples are collected in one run, then p50/p95/max plus UI Trace long-task and rAF-gap evidence is recorded. The N=3 p95 is at most 100ms and at most 3.0 times the N=1 p95.
8. Given Settings > System, when the user changes resource isolation, priority, CPU percentage, or cargo jobs, then the values validate, persist, reconcile from backend events, and affect subsequent agent launches. The controls use existing Operator settings primitives and remain usable in dark and light themes.

#### Edge cases

- `max_active` and logical-core inputs are clamped to at least one before division. Missing or unreadable Issue Monitor preferences fall back to one active agent.

- CPU percentages outside 1 through 100 and cargo job values below one are rejected at the settings boundary. Empty numeric controls select automatic mode.

- `normal` remains an explicit user choice even while isolation is enabled; disabling isolation removes all automatic priority, CPU-cap, and cargo-job changes.

- Agent launch policy failures are fail closed. Settings read failure continues to use the existing launch error path rather than silently manufacturing a partial policy.

- Windows CPU affinity is not added because Job Object hard-cap control satisfies the tree-wide CPU-limit requirement with less configuration surface.

- Host priority/Job controls cannot govern work executed by a container daemon. Docker receives the cargo limit only; container CPU governance requires a separate owner.

#### Out of scope and related artifacts

- Heavy-verification serialization remains Issue #3576. Recommended agent count remains Issue #3620. Disk growth and gwt-main-thread work retain their existing owners.

- Container-daemon CPU scheduling, dynamic feedback governors, affinity selection, and the always-on performance data platform are out of scope.

- Primary Execution Owner: Issue #3813. Canonical launch/config owner: SPEC #1921 Phase 86. SPEC #3700 supplies the reference-only 100ms/relative measurement budget. SPEC #3820 is the reference-only performance-program parent.

### 2026-09-11 Corrective Amendment: Codex Managed Worktree Trust Cleanup (#3729 / #4230)

#### Background and ubiquitous language

PM の 2026-09-10 実測（Issue #3729 comment 5621415227）では、shared Codex config に exact worktree の `projects.<path>.trust_level = trusted` がある3件は稼働し、未登録3件は directory-trust prompt で停止した。Phase 85 の launch-time registration はこの起動障害を扱う一方、gwt が worktree を削除した後も project trust が残る lifecycle gap をまだ扱っていない。

**Project trust revocation** は、gwt が削除権限を証明した exact managed worktree path について、shared Codex config から gwt が付与する `trusted` 値だけを削除し、同じ project table の unrelated fields、explicit `untrusted`、他 project、hook trust を保持する pre-delete operation を指す。

#### User story

- **US-36**: gwt-managed worktree を削除する開発者として、消滅した path が Codex から trusted のまま残らず、config failure 時は worktree を残した診断可能な状態にしたい。

#### Acceptance scenarios

1. Given process-stable/default shared Host Codex config に gwt-managed worktree の exact `trusted` project entry がある, when gwt がその worktree を削除する, then同じ config lock を exact revocation から filesystem removal 完了まで保持する。Concurrent registration は lock 内で worktree identity を再検証し、worktree と stale trust の両方が残らない。
2. Given target project table に unrelated fields がある、または config に他 project / hooks state がある, when revocation が走る, then unrelated values は保持され、空になった target project table だけが除去される。
3. Given target entry が explicit `untrusted`、unsupported value、または absent である, when revocation が走る, then user security choice は変更せず、absent は idempotent success とする。
4. Given config parse、lock、または atomic write が失敗する, when managed worktree cleanup を要求する, then filesystem deletion は始まらず、exact worktree/config contextを含む public-safe diagnostic を返す。
5. Given project registration、hook registration、project revocation が同時に同じ config を更新する, when 全操作が終了する, then同じ `config.toml.gwt-lock` により直列化され、unrelated update と最終 revocation outcome を失わない。
6. Given branch cleanup、ephemeral intake finalization、startup orphan prune、PM worktree refresh の各 gwt-owned deletion path, when worktree が実際に削除される, then同じ pre-delete revocation transactionを通る。削除対象でない retained/dirty worktree は変更しない。
7. Given final child environment が active profile 由来の arbitrary `CODEX_HOME` を指す, when managed Issue Monitor Codex launch を準備する, then project trust をその custom config に書き込まず、directory-trust prompt が表示され得る既知の制限として扱う。Hook trust の独立契約は変更しない。

#### Edge cases

- Revocation は削除前に実行するため canonical path がまだ解決できる。Windows alias は registration と同じ device-prefix、separator、case normalization を使う。

- Project trust の書込・回収対象は、gwt process の non-empty absolute `CODEX_HOME`、未設定時は OS user home の `.codex/config.toml` という process-stable/default shared Host config に限定する。Active profile が上書きする arbitrary `CODEX_HOME` には project trust を書かない。その結果 directory-trust prompt が表示され得ることは既知の制限であり、不可視な durable provenance を追加するより安全な境界とする。worktree-local Backend Override state は worktree 自体と共に削除され、Docker-local config は host config cleanup の対象にしない。

- Config file または `projects` table が存在しない場合は no-op success。config が存在するが malformed な場合は削除を進めない。

- Worktree removal が trust revocation 後に失敗した場合、次回 launch preflight が exact trust を再登録できるため安全側に倒れる。

- Git inventory に残る missing/prunable worktree は authoritative stored path を normalized identity として使い、既存の prune/branch cleanup recovery を妨げずに stale default-config trust を回収する。

#### Decision rationale

- Custom `CODEX_HOME` の no-write は directory-trust prompt という可視で境界の明確な失敗になる。Durable store は lifecycle 不整合を不可視にし、本日観測された lifecycle bookkeeping deadlock、`hooks.state` 肥大、ghost execution record と同じ事故クラスを増やすため採用しない。

- 本日同時停止した6件はすべて default shared config であり、process-stable/default scope の transaction cleanup で対象障害を完全に解消できる。Arbitrary `CODEX_HOME` は user-owned configuration であり、gwt が確実に回収できない場所へ project trust を書かない。

#### Out of scope and related artifacts

- Primary Execution Owner: Issue #3729. Canonical owner: SPEC #1921 Phase 85 corrective amendment.

- Issue #4230 is a dependent follow-up for broad `hooks.state` eager cleanup and orphan GC; this slice does not scan or remove stale hook entries.

- Issue #3967 is reference-only and continues to own hook trust pre-registration. Directory project trust and hook trust remain separate approvals and both are required.

- Claude Code directory trust, generic idle detection, and arbitrary user project cleanup remain outside this amendment.

### Issue #4597 — Codex unstable-feature warning suppression

Canonical launch arguments must pair the existing Default-mode request_user_input enablement with the top-level unstable-feature warning suppression override in every Codex entrypoint. Backend Override must inherit this via argv without changing generated config or user-owned config. The feature stays enabled and existing autonomous handoff/guard tests must remain green. A real Codex PTY startup must prove absence of the warning while the user config SHA256 is unchanged. Per the PM ruling of 2026-09-22, suppression is global and also hides warnings for user-enabled unstable features; the delivery PR must explicitly document this cost. Selective suppression and request_user_input behavior changes are out of scope. Acceptance: Issue #4597 AC-1 through AC-4.

### Issue #4660 — Retire the built-in Gemini CLI provider

This amendment supersedes earlier Gemini built-in detection, model, launch, and conversion requirements. Remove AgentId::Gemini and its descriptor and provider-specific behavior. Legacy settings naming gemini must load without panic or failure of the complete configuration; ignore the unavailable built-in and emit a diagnostic naming the disabled entry. Do not silently rewrite user files or substitute another provider. User-defined external commands, including gemini equivalents, remain supported through the existing custom-agent format. Claude, Codex, Grok Build, and Antigravity remain unchanged. Acceptance and regression scope: Issue #4660 AC-1 through AC-6, including isolated headed dark/light UI verification.

### 2026-09-23 Amendment: Codex visible model snapshot (#4677)

This amendment supersedes the 2026-09-05 model snapshot in US-20 / FR-121..FR-123. Preserve the fixed-table architecture and the existing retired-model fallback (FR-243). The source is ~/.codex/models_cache.json, client 0.156.1, fetched 2026-09-23; select only visibility=list in ascending priority.

| Model | Default effort | Maximum effort | Description |
|---|---|---|---|
| gpt-6-astra | medium | ultra | Frontier intelligence for the most demanding work. |
| gpt-6-sol | medium | ultra | Workhorse model for coding and everyday work. |
| gpt-6-luna | medium | max | Fast and affordable model for easier tasks. |
| gpt-5.6-sol | low | ultra | Older coding model for complex work. |
| gpt-5.6-terra | medium | ultra | Older balanced model for straightforward work. |
| gpt-5.6-luna | medium | max | Older fast and efficient model. |
| gpt-5.5 | medium | xhigh | Legacy coding model. |

Acceptance scenarios: the picker exposes exactly these seven rows, with gpt-6-astra still first/default; hidden gpt-reserve and codex-auto-review are absent; saved gpt-5.4-mini / gpt-5.3-codex-spark profiles fall back to the current default with the existing visible notice and remain launchable; issue.monitor.profiles.set accepts gpt-6-sol. Inventory retired references in the delivery PR. Runtime cache loading, Claude models, and changing the default model are out of scope.

Verification: existing focused Rust catalog/capability/state/profile tests, frontend tests, and checkout-isolated headed Chromium dark/light checks with no console/page errors must pass. Issue #4677 AC-1 through AC-6 own this delivery slice.

#### T447 audit evidence locations (2026-09-28)

Owner #1921; contract-change owner #4207. PM option-A ruling includes Active
rebind audit and Blocked/rejected-authority observation-only fallback. This is a
specification reconciliation, not a production-code change or full T447 PASS.
Local audit: `tasks/t447-audit.md`. Logs: `/tmp/gwt-1921-t447-current-contract-test.log`,
`/tmp/gwt-1921-t447-lineage-test.log`, `/tmp/gwt-1921-t447-active-test.log`, and
`/tmp/gwt-1921-t447-stale-test.log`. Durable investigation evidence is Issue #1921
comment 5858701872. FR-194 remains open and no reproduced bug is claimed.

### 2026-09-28 Amendment: Launch Settings の撤去 — 選択肢を既定値へ畳む（ユーザー裁定）

#### Background and ubiquitous language

ユーザー裁定により、Launch wizard の **Launch Settings ステップを撤去**する。現行は 3 つの選択肢を提示しているが、いずれも実運用で選ばれる値が 1 つに固定されている。

| 現行の選択肢 | 実装の所在 | 裁定後 |
|---|---|---|
| バージョン（`Installed` / `latest` / キャッシュ済み） | `crates/gwt-agent/src/version_cache.rs`（`Installed` を常に先頭に付与し、`latest` とキャッシュを続ける） | **`Installed` のみ。** 非 `Installed` の bunx/npx 実行経路ごと撤去する |
| Skip Permissions | `crates/gwt-agent/src/session.rs:384`（既定 `false`） | **既定で有効。選択させない** |
| Fast Mode | `crates/gwt-agent/src/session.rs:386,390`（`fast_mode` / `codex_fast_mode`、既定 `false`） | **常に無効。選択させない** |

3 つとも選択でなくなるため、**Launch Settings ステップは内容を失い、削除できる。**

さらにエージェント一覧は、**インストール済みのものだけを表示する**。対応エージェントの一覧は README に記載し、一覧の網羅性を UI ではなくドキュメントで担保する。

- **Installed 実行**: 解決済みの実行ファイルを直接起動する方式。撤去後はこれが唯一の起動方式になる。

- **非 Installed 実行**: `bunx` / `npx` 経由でバージョンを指定して起動する方式（`crates/gwt/src/app_runtime/launch_errors.rs:83` が案内している経路）。本 Amendment で撤去する。

#### User story

インストールしていないエージェントや、インストール済みと異なるバージョンを選べてしまうため、起動してから失敗する経路が残っている。利用者は「入っているものを選んで起動する」だけで済ませたい。

#### Acceptance scenarios

**AS-1921-A — バージョン選択が無い**

```
Given  Launch wizard を開く
When   エージェントを選ぶ
Then   バージョン選択は提示されず、解決済みの実行ファイルで起動する
And    bunx / npx 経由の起動経路は存在しない
```

**AS-1921-B — 一覧はインストール済みのみ**

```
Given  対応エージェントのうち一部だけがインストールされている
When   エージェント一覧を開く
Then   インストール済みのものだけが並ぶ
And    未インストールのものは一覧に現れない
```

**AS-1921-C — Launch Settings が存在しない**

```
Given  Launch wizard を開く
When   ステップを進める
Then   Launch Settings ステップは現れない
And    Skip Permissions は有効、Fast Mode は無効で起動する
```

**AS-1921-D — 既存の保存済みプロファイルが壊れない**

```
Given  version: latest または fast_mode: true を保存済みのプロファイルがある
When   撤去後のビルドで起動する
Then   Installed / Skip Permissions 有効 / Fast Mode 無効へ読み替えられ、起動が失敗しない
```

#### Success criteria

- Launch wizard から Launch Settings ステップが消え、ステップ遷移の E2E が更新されて PASS する。

- 未インストールのエージェントが一覧に現れないことを試験で固定する。

- 非 Installed 起動経路のコードとテストが削除され、`bunx` / `npx` 起動を再現できるコードパスが残っていない。

- 既存プロファイルの読み替えが試験で固定され、起動が失敗しない。

- README.md / README.ja.md に対応エージェント一覧がある。

#### Acceptance criteria

- AC-1921-L1: バージョン選択が撤去され、`Installed` のみで起動する。`latest` / キャッシュ列挙と bunx/npx 起動経路がコードから消えている（FR-1921-L1 / L2）

- AC-1921-L2: Skip Permissions が既定で有効、Fast Mode が常に無効で、どちらも選択 UI が存在しない（FR-1921-L3 / L4）

- AC-1921-L3: Launch Settings ステップが wizard から削除され、ステップ遷移の E2E が更新されて PASS する（FR-1921-L5）

- AC-1921-L4: エージェント一覧がインストール済みのみを返すことを試験で固定している（FR-1921-L6）

- AC-1921-L5: README.md と README.ja.md に対応エージェント一覧があり、両版が同等である（FR-1921-L7）

- AC-1921-L6: 既存の保存済みプロファイルの読み替えが試験で固定され、起動が失敗しない（FR-1921-L8）

#### Out of scope and related artifacts

- **カスタムエージェント登録そのもの**は本 Amendment の対象外。一覧の絞り込み（AC-1921-L4）だけが対象。

- **エージェントの検出ロジックの変更**は対象外。既存の検出結果をそのまま一覧の母集団に使う。

- **provider の候補プール（`issue.monitor.profiles`）** は別系統であり触らない。Launch wizard の UI 撤去が対象。

- 関連: SPEC-2014（Launch Wizard、CLOSED — ステップフローの前身）、`crates/gwt-agent/src/version_cache.rs`、`crates/gwt-agent/src/session.rs`、`crates/gwt/src/app_runtime/launch_errors.rs`

**PM default ruling (override available):** マイグレーション（FR-1921-L8）は「既存プロファイルを読み替える」を既定とした。「非対応の保存値があれば起動時に一度だけ通知する」も選べるが、撤去の目的が選択肢を減らすことなので通知なしの黙読み替えを既定に置いた。1 行で上書きできる。

#### 追補（2026-09-28、ユーザー提案）: 未インストールのエージェントを設定からインストールできるようにする

一覧をインストール済みのみに絞る（AC-1921-L4）と、**未インストールの対応エージェントへの導線が製品内から消える。** README（AC-1921-L5）は「何に対応しているか」には答えるが、「どうやって入れるか」には答えない。

そこで設定画面に、対応エージェントの一覧と**インストールボタン**を置く。

- AC-1921-L7: 設定画面に対応エージェント一覧があり、未インストールのものにインストール操作がある（FR-1921-L9）

- AC-1921-L8: インストールの進行と失敗が画面に出る。失敗時に gwt 本体の状態が壊れないことを試験で固定している（FR-1921-L10）

- AC-1921-L9: インストール直後に Launch wizard の一覧へ反映されることを試験で固定している（FR-1921-L11）

- AC-1921-L10: **設定画面の各エージェント行にインストール済みバージョンが出る。** 未インストールと「インストール済みだが版数を取得できない」が画面上で区別でき、後者が空欄にならないことを試験で固定している（FR-1921-L12）

- AC-1921-L11: **新しいバージョンがある行にアップデート操作が出る。** 現在版と利用可能版の両方が表示され、最新である行にはアップデート操作が出ないことを試験で固定している（FR-1921-L13）

- AC-1921-L12: **自動アップデートを有効／無効にでき、既定は無効である。** 有効時の更新契機が定義され、更新に失敗してもエージェントの起動が止まらないことを試験で固定している。gwt 本体の自動更新設定とは独立であることも固定する（FR-1921-L14）

**PM default ruling (override available):** ユーザーは README とインストールボタンを「もしくは」として提示したが、**両方を採用**することを既定とした。README は製品外からの発見（GitHub を見ている人）に、インストールボタンは製品内からの解決に効き、置き換え関係にないため。1 行で上書きできる。

**PM note:** AC-1921-L7〜L9 は UI 撤去（L1〜L6）と違って**新規機能**であり、ダウンロード経路・バージョン解決・プラットフォーム差・失敗時の後始末を伴う。L1〜L6 より明確に重い。実装時に規模が膨らむ場合は、**L7〜L9 を別 Issue へ分割してよい**。分割する場合も本 SPEC を owner のままにし、L1〜L6 の配送を待たせないこと。

### PM 追記（2026-09-30）— ユーザー裁定で Launch Settings 見直しの owner を本 SPEC に確定

**ユーザー（2026-09-30）:** 「Launch Settings の内容の見直しはどうなっていますか？優先度高めです。」
**ユーザー:** 「例えば、Latest を廃止して、事前にインストールする方法を導入するというもの。」
**ユーザー:** 「gwt で対応しているエージェントは今の内容で良いのですが、それらがインストールされていない場合は、
インストールボタンが表示されてインストールされる、インストールされているバージョンも表示する、
新しいバージョンがある場合はアップデートのボタンがある、自動アップデートにも対応する」

#### 既存 AC で足りていた部分

`Latest` 廃止と インストールボタンは **AC-1921-L1 / L7 / L8 / L9 に既に書かれていた。**
新たに書き起こす必要は無い。

```
AC-1921-L1  バージョン選択を撤去し Installed のみで起動。latest / bunx 経路をコードから消す
AC-1921-L7  設定画面に対応エージェント一覧。未インストールの行にインストール操作
AC-1921-L8  インストールの進行と失敗が画面に出る。失敗で gwt 本体を壊さない
AC-1921-L9  インストール直後に Launch wizard の一覧へ反映される
```

#### 足りていなかった部分 → AC-1921-L10 / L11 / L12 を追加した

```
版数の表示        L10   未インストールと「版数取得失敗」を区別する。空欄にしない
アップデート操作  L11   現在版と利用可能版の両方を出す。最新の行には出さない
自動アップデート  L12   既定は無効。失敗しても起動を止めない。gwt 本体の自動更新とは独立
```

**「対応エージェントの種類は今のままで良い」**というユーザー裁定を受け、
エージェントの追加（#3151 OpenCode ほか）は本 SPEC の範囲外とする。

#### #3894 との境界

#3894（`fix(launch)`: インストール済みバイナリで起動し `@latest` を使わない）は
**起動経路と版数の取得**に限る実装 Issue で、本 SPEC の AC-1921-L1 の一部を先行して落とす。
本 SPEC は **設定画面（Launch Settings）の項目そのもの**を扱う。両者を混ぜない。
#3894 が先に着地しても本 SPEC の L1 は「UI とコードから latest 経路が消えている」まで求める。

### #4832: Independent agent launch environment isolation

Parent Claude session markers must not disable transcript persistence for independently launched agents. Given a host environment containing `CLAUDE_CODE_CHILD_SESSION`, when gwt launches an independent agent, both the explicit child environment and inherited process environment exclude that marker, including case-insensitive Windows environment keys. Keep user configuration and authentication variables unchanged; `GWT_AUTONOMOUS_EXECUTION` and `GWT_PM_SCRATCH_DIR` remain outside this change.

- Acceptance: Issue #4832 AC-1 through AC-5 define regression tests, one real agent-window observation, an evidence-based provider-variable audit, and the required cargo test/clippy commands.

### Issue #4814: Long initial prompt transport

Initial prompts exceeding 4,096 Unicode characters must be stored byte-for-byte in a unique file under the resolved worktree .gwt/tmp directory, and the agent receives a short instruction to read it. Retain the file for the runtime lifetime and remove it on failure or session end. Short prompts keep existing behavior. Launch banners shorten arguments exceeding 200 characters using ...(N chars). Windows launch preflight rejects assembled command lines exceeding 32,767 UTF-16 units, including quoting and terminator, before process creation and reports the measured length. A native Windows regression delivers 40,000 characters including quotes and backslashes through the PowerShell wrapper and prompt file unchanged. This is generic launch behavior; Monitor retry policy is out of scope.

### 2026-09-30 Amendment: Codex v0.159.2 picker snapshot (#4795)

Supersede the 2026-09-23 snapshot in US-20 / FR-121..123 only for the model catalog. Insert gpt-6.1-sol first/default with description "Latest workhorse model for coding and everyday work.", default effort low and maximum ultra. Retain the other seven rows in their existing order. Change gpt-6-sol description to "Previous generation workhorse model." and gpt-5.6-sol to "Older generation workhorse model.". Existing Astra profiles remain Astra; retired models fall back to gpt-6.1-sol with the existing notice.
Evidence: Issue #4795 comment 5904409426 records an isolated real Codex v0.159.2 /model picker inspection on 2026-09-30, including Low (default), Max and Ultra. No effort values are inferred from another model.
Issue #4795 AC-1 through AC-5 define this delivery: exactly eight ordered rows, observed effort values, exact descriptions, dated snapshot test and saved-profile/fallback compatibility. Preserve fixed-table architecture; tier selection (#4774), Claude and runtime cache loading are outside scope.

### Issue #4798: Codex hook hash fidelity and exact stale trust cleanup

User story: a managed Codex launch must trust the actual hook identity on disk and diagnose any remaining mismatch before spawn. Issue #4798 AC-1 through AC-7 are the acceptance contract.

- Acceptance: isolated real Codex hooks/list confirms identity and immediate trusted status; CLI-free regressions cover metadata changes, exact cleanup, 10,000-entry configs and actionable mismatch diagnostics. Preserve explicit disabled hooks and existing config locking.

- Validation: cargo test -p gwt-skills --lib codex_hook_trust; affected library tests, formatting and clippy; isolated installed Codex app-server hooks/list without inference.

- Out of scope: other providers, generated command contents, UI, deleting unrelated user trust or global orphan GC.

### Issue #3894: Installed-first Claude Code and Codex launch

Issue #3894 AC-1 through AC-10 are the acceptance contract for this independently deliverable launch slice. For Host Claude Code and Codex, default and legacy latest selections prefer the installed executable resolved from the final launch environment. Reuse the existing checked package fallback and user-facing fallback messages when the direct executable is unavailable; explicit pinned packages and Docker semantics stay intact. Persist the actual probed version and keep restored/quick-start launches on the installed route rather than interpreting that observed version as a package pin. Capability checks must use the selected executable's observed version, including the final launch health check. Do not inject auto-update-disabling environment flags for Claude Code, including backend overrides and built-in legacy presets; preserve explicit user environment choices.

The existing Wizard setup affordance supplies install/update actions for these two agents and shows the detected version and installed/package fallback route before launch. This does not implement the broader Launch Settings redesign or automatic fleet update policy of L1-L12. Existing checked fallback notification and session command metadata are reused rather than duplicated. Verify both PATH-present and PATH-absent routes, observed version persistence and resume fidelity, updater environment and capability behavior. Measure installed versus package startup on the same host, reporting limitations honestly. Verify the existing Wizard surface in isolated headed Chromium, dark/light, without console/page errors.

#### #3894 version identity and Windows restore refinement

The requested selector and probed runtime version are separate values. Persist an optional selector alongside the observed version so cache optimization cannot erase installed/latest/pin intent; old records retain compatibility through their existing command/provenance metadata. On Windows, installed/latest restore tries the current installed executable first even when a previous run used an exact package fallback. This supersedes the previous unconditional persisted-fallback-before-direct behavior for these automatic selectors only. If direct succeeds discard stale package provenance; if direct fails keep the checked exact fallback. Explicit pinned package selections retain their exact provenance and bypass installed preference.

### 2026-10-02 Amendment: retired legacy backend migration (#4825)

This amendment supersedes FR-101 and the legacy ClaudeCodeOpenaiCompat remapping portion of the reworded FR-090. Primary Execution Owner: #4825; #1921 remains the reference owner for current backend and custom-agent contracts.

- The upgrade floor is v9.72.1 (latest published release on 2026-08-03 UTC, 60 days before this change). Migrations introduced after the floor remain supported.

- The legacy backend row migration was never called by the production startup paths in v9.72.1 or v9.106.0. No intermediate-release migration is promised for these rows.

- Remove the unused backend row migration, its opt-in loader wrapper, obsolete migration tests, and the legacy custom-ID to built-in backend remap.

- A Launch Wizard attempt using a legacy ClaudeCodeOpenaiCompat row must return: 旧 backend 設定は自動移行されません。Settings で provider を再登録してください

- Recovery is manual registration of the old endpoint, API key and model in Settings → Agent Backends, followed by selection of built-in Claude Code with that backend. Reading or refusing a legacy launch must not rewrite or delete the old row. Current custom agents and current built-in backend profiles remain supported.

- Acceptance: an old-config fixture remains byte-identical after the launch refusal; existing normal-custom-agent tests remain passing; real headed Chromium verifies the refusal and data retention in both dark/light themes with no console/page errors.

- Session schema migrations, including schema 5, are outside this retirement and remain intact.

### Issue #4918: Codex hook trust synchronization

Primary Execution Owner: #4918. The approved acceptance contract is its body AC-1 through AC-11 and the additional comment criteria. Preserve the existing cross-process Codex config lock and explicit disabled hooks. Recognize an existing exact reviewed hash without newly approving an unknown command. Verify trust entries from persisted config immediately after writing; a missing or changed entry fails before launch and cannot be reported as written. Refresh existing local and workspace-home managed hook files together when either discovery mode is selected, using the current shared generator. The doctor command inspects trust without registering it and identifies missing hashes versus generated-command mismatches, with expected/actual commands and canonical recovery operations.

Issue Monitor AC-3/4/5 remain a PM-owned execution boundary under AGENTS.md. Broad orphan hook-state collection (comment AC-N3) is pending PM ownership clarification against FR-4798-2 / #4230; this launch/trust slice does not silently broaden that policy.

- Doctor repair guarantee (comment 5971615376 AC-14): the Doctor JSON response explicitly states that repair regenerates managed hook configuration; trust registration and actual launch success require separate verification.

### Issue #4230: Missing managed Codex hook-state collection

Primary Execution Owner: #4230. The existing exact removed-worktree revocation and config lock remain unchanged. PM Board decision a6166f2a-3f9c-4b49-8830-8a1d1d87b678 approves event-specific generated trusted_hash as ownership evidence only when the referenced absolute .codex/hooks.json is NotFound while config.toml.gwt-lock is held. Existing files, unknown hashes, non-gwt hooks, malformed keys and other filesystem errors remain untouched. No persistent trust registry, heuristic path-name ownership or new daemon is added (NFR-017).

- Acceptance: Issue #4230 AC-1..AC-5 and comment AC-N1..AC-N3 apply within this recognition boundary. Test missing known state removal, live known and missing unknown state preservation, N=3 gwt create/delete cycles returning to a seeded baseline, and event-synchronized collection/registration ordering. Tests pin temporary CODEX_HOME and do not write the real home.

- Scope boundary: #4918 retains registration fidelity and diagnostics. Profile-only/relative CODEX_HOME and other providers remain outside the shared Host lifecycle.

### Issue #4984: Package runner health probe の環境優先順位

Delivery (2026-10-05): PR #5021 が develop に merge された（610d6b5d7e707679533ac43cf8e30412098874b8）。追加 production/test 変更なしで既存修正 f3ab1013c を配送。fresh canonical vrr-9679085691bf4d7d8fc5720de2bb0681 は 10/10 PASS、native Linux 実 npx 10.9.8 の focused1/full571、macOS570、Windows launch E2E 4 経路と全必須 CI が PASS。既存 fail-closed / 全 LaunchConfig 保持 assertion は変更していない。

Primary Execution Owner: #4984. Spec Status: IMPLEMENTED-VERIFIED / DELIVERY-BLOCKED (mandatory unchanged Windows core CI failed twice; PR #5022 not merged).

- Acceptance: Issue #4984 AC-1..AC-4。明示 PATH と PATH removal を同時指定した既存 Unix 回帰、および Windows launch 回帰で検証する。

- Success criteria: 実 npx が存在する Linux で cargo test -p gwt-agent prepare::tests::package_runner_availability_failure_preserves_the_entire_launch_config と gwt-agent 全テストが PASS、Windows gwt-agent launch 回帰が PASS。

- Out of Scope: PATH を削除して override もない場合の bare fallback 仕様変更、起動選択・PTY spawn の変更、probe 許可リストの拡大。

#### #4918 remaining registration criteria (2026-10-04)

The operator registration default inspects Both discovery locations when project_root identifies a linked worktree; explicit modes retain their scope. Trust recognizes exact generated wrappers using either the path-sanitized expected fallback or CANONICAL_HOOK_BIN, preserving the actual identity hash and refusing unknown binaries or modified wrappers. This completes AC-1/8/11 without changing generation, config locking, disabled hooks or Monitor ownership.

#### Issue #4984 AC-1 remaining criterion: mixed-case explicit keys

PR #5021 is the initial delivery, not proof that every AC is satisfied. Independent review ff3cc59c at a60f5f14c found that explicit Path/path plus remove_env PATH is honored by launch selection and Windows PTY but lost by the probe's uppercase-only lookup. FR-4984-1 requires the same case-insensitive lookup for allowlisted explicit keys. Preserve explicit empty values, the allowlist, and all existing fail-closed / whole LaunchConfig assertions. A focused regression for Path/path after PATH removal must fail before the change and pass afterward. Scope remains prepare.rs and Issue #4984; no new owner is required.

Issue #4984 残件の fresh 検証（2026-10-05）: source blob dc8a0d3d789ae8735f307a4a41fd2aa9cdf27e1d、canonical vrr-75f2a906a9494eecaefb6015bd74e2a5（HEAD f1e9ad241）で全12コマンド PASS。Windows agent544・実起動、Linux actual-npx focused・agent572、workspace coverage10442 PASS/19既存ignored/0FAIL、全体90.58%、core92.37%/domain92.03%、normal gwtd buildと実artifact復元SHA一致。元のfail-closed/全LaunchConfig assertionは不変。独立AC監査に是正指摘なし。追加実装はなく、Ready PRの配送・T-4984-Fの完了記録を残す。

#### Issue #4984 PR #5022 review correction: native key semantics

The earlier unconditional case-insensitive explicit-key requirement is superseded for Unix. Windows environment names are case-insensitive, so explicit Path/path must replace removed PATH. Unix environment names are distinct, so Path/path must not be promoted to PATH by the probe. Preserve explicit empty values, the allowlist, inherited-removal-before-explicit order and existing failure assertions. This corrects only the remaining AC-1 overlay in prepare.rs; launch/PTY selection and bare fallback remain outside this slice. CodeRabbit thread PRRT_kwDOPLof2M6o24f4 is validated against the actual PTY env_remove/explicit env application. Previous vrr-75f2a906a9494eecaefb6015bd74e2a5 remains historical evidence for the earlier source, not acceptance of this correction.

Issue #4984 fresh review-correction verification (2026-10-05): vrr-27dd606080ce4042912862370fed965c, verified/public HEAD4b438ddc256daa809f43fa0d84779f2c3afee85c, source blob bfd7549c1b595d362591e1988fd69363c0f2e19a. Full12/12 PASS; Windows agent544 and actual launch, Linuxactual-npx focused/full572, workspace10442 PASS/19 existing ignored/0FAIL, whole coverage90.5875%, configured core92.37%/domain92.02%, strict lint/doc and product/normal gwtd build. Driver naturally exited, actual artifact restored and matching SHA25680FFAE6498EAD855120C49B31E2D47407D37C5E14AEA2EFD034D8012C91427F2. Single platform regression proves Windows override and Unix non-promotion. Independent source/evidence audits found no further correction. Existing Ready#5022 is updated and auto-merge armed; delivery tasks stay open until actual merge. User Verification Result: n/a (autonomous); Agent Visual Check: n/a (no UI surface).

#### Issue #4984 current delivery gate (2026-10-05)

現在の状態: 追加 overlay 修正 HEAD4b438ddc256daa809f43fa0d84779f2c3afee85c / prepare.rs blob bfd7549c1b595d362591e1988fd69363c0f2e19a は fresh vrr-27dd606080ce4042912862370fed965c 全12 PASS（Windows544/実launch、Linux actual-npx focused/full572、whole coverage90.5875%、core92.37%/domain92.02%、strict lint/doc、product/normal gwtd build）で確認済み。全review thread resolved、同じReady PR #5022はauto-merge armed。初期#5021は履歴として保持します。

配送 blocker: 必須Test run37241232407 attempt1は unchanged core sustained_interactive_traffic...:1902 のWindows OS33、attempt2はwaiter_count helper:165 のOS5 Access is denied と waiter_departure_keeps_shared_job_running:645 のFAIL（29PASS/1FAIL）。Test (Rust, Windows)も依存FAIL。両ログとowner検索・#4969 source比較を保存。target waiter path の恒久修正は#4969のdurable予約同期からは証明できず、PMに正式owner裁定・実装修正を依頼しました（Board escalation dba1be3c-78f4-4c9e-a55b-42711c6253f6）。core/assertion/CI並列度/閾値変更は#4984に混ぜません。

Issue4984は初期配送後のCLOSEDからOPENへ訂正、追加AC-1は未配送としてunchecked。T-4984-E/Gは実装済み、T-4984-F/Hはopenのままです。再開は正式owner修正の配送後、既定base同期と必要なfresh full検証、同じWindows core通常並列5回・集約CI PASS、実#5022 merge、AC/SPEC closure、build/execution completionの順とします。#4959/#4964の既定依存順は維持。親SPEC1921は他scopeがありOPENを維持します。

User Verification Result: n/a (autonomous)
Agent Visual Check: n/a (no UI surface)

#### 2026-10-06 Phase L1 verification result

HEAD `50b40ff14fc72d28486bcebcd9526f5fe2bc852d`: canonical `vrr-352cc87276c04e9ebc14c29c41f0b03b`, Overall PASS, 17/17 exit 0 (16 requested plus automatic restoration). Nextest 10,335 PASS; coverage 92.44% / 92.48%; real headed Chromium dark 5 / light 5 PASS. User Verification Result: n/a (autonomous). Agent Visual Check: pass. Ready PR delivery tasks remain open until the PR is created. L2/L3 and #5017 remain outside this slice.

### 2026-10-06 Issue #5081: CLI updates preserve Agent Settings

- AC-5081-1: Saved Codex profile opens as Agent, updating completes in the same settings instance with the new detected version and no require-agent-target error; equivalent Claude update path is covered.

- AC-5081-2: Focused Rust/frontend regression and isolated live headed Chromium dark/light exercise actual update clicks, profile preservation and zero console/page errors. Root cause and verification are recorded in #5081.

Scope: #5081 primary execution; this SPEC is design/reference and required spec/tasks reflection. Hook-trust incident remains #4918-family investigation, not an implicit update-trust design change.

#### 2026-10-07 Phase L2 acceptance evidence

Committed/pushed source `ae37c1de92b6af2612fc1f0f99e5c2d66bc8b1fc` fixes ordinary wizard effective skip=true / Fast=false while retaining purpose-specific Monitor profile values and legacy schema/read compatibility. Retired selection controls and steps are removed. Canonical `vrr-9841e50bd05d4815823503efdf0c99e4` has 15 planned commands exit0, including real headed Chromium dark 6 / light 6 / failed 0 with console/page error assertions and both-theme image inspection. AC-1921-L2/L3/L6 are verified for this L2 slice. Final gwtd restoration and Ready PR/auto-merge/CI delivery remain pending; Overall is PENDING. User Verification Result: n/a (autonomous). Agent Visual Check: pass. Parent #1921 remains open for L3–L6.

#### 2026-10-07 Phase L2 recovered delivery - current status

PM ruling for escalation c76d8a94 lifted the previous reopen prohibition. Checkout CLI completed the exact same-session sequence verify.plan derive:true -> verify.run -> execution.reopen -> pr.create. Execution is Active; no adoption or fresh launch was needed. The preceding delivery BLOCKED and PENDING notes above are historical and superseded by this recovery.

Fresh derived receipt vrr-e246c56c103e4c53b8df85e69f525f31 (created 2026-10-06T21:39:58Z) verified committed/pushed clean source ae37c1de92b6af2612fc1f0f99e5c2d66bc8b1fc: Overall PASS, 8/8 exit0, all_passed=true, plan_covered=true, plan_derived=true. All five machine-derived requirements, product build, fresh headed Chromium dark6/light6/failed0 and final runner-added gwtd build passed. Zero console/page errors are asserted by E2E; both fresh theme images were inspected. Same-head full canonical vrr-a67d01513cb04b40aca225927c25d295 remains PASS for all17 commands, full nextest/frontend and scoped coverage gates (workspace line coverage 90.91466191678649%). No source change or command waiver.

User Verification Result: n/a (autonomous)
Agent Visual Check: pass

Ready PR #5104: https://github.com/akiojin/gwt/pull/5104 ; develop <- work/issue-1921 ; two commits. Actual GitHub snapshot: isDraft=false, autoMergeRequest enabled (MERGE, 2026-10-06T21:41:59Z), Enable auto-merge check SUCCESS, CI running, merge_state BEHIND. PM owns base synchronization after PR creation per the ruling; the implementation agent handed it off on Board and continues CI/review/merge observation. T-L203 remains open until CI landing. Parent #1921 remains OPEN for L3-L6; #5081 and other phases are unchanged.

#### 2026-10-07 Phase L2 CI delivery blocker - current status

Ready PR #5104 remains OPEN with auto-merge enabled. Required Test (Windows agent launch) job112515819200 failed for Claude/installed at the public Board direct Resume saved Session identity assertion; Codex/installed passed. https://github.com/akiojin/gwt/actions/runs/37535658657/job/112515819200 . Expected phase75-public-claude-installed, persisted source-phase75-public-claude-installed. No blind rerun. Merge_state BEHIND; actual develop merge queue is disabled. PM owns base synchronization and the common CI repair/owner ruling.

Read-only independent audit: OpenBoardOriginAgent -> board_origin_agent_resume_config -> AgentLaunchBuilder from raw Session -> spawn_agent_window bypasses L2 Wizard normalization. Hook wrapper fail-open or bounded Session metadata lease are candidates, not established causes: receipt hook stdout/stderr is absent from the log. Windows diagnosis/reverification is required; L2 source/fixture was not changed. This is a gwt launch-contract defect candidate, not a repository-only convention change.

Board escalation b6a26a50-cfa5-49d9-95dd-1a1bfed6d39c is mirrored to owner comment6026081591. Local source verification remains PASS (same-head full17 + fresh derived8, headed dark6/light6/failed0). User Verification Result: n/a (autonomous). Agent Visual Check: pass. Delivery is BLOCKED; T-L203 and actual merge remain incomplete, parent #1921 remains OPEN for L3-L6, and #5081 is unchanged. The earlier recovered-delivery CI-pending note is superseded by this known required CI failure.

### 2026-10-06 Phase L2 配送完了（PR #5104 MERGED）

PR #5104 https://github.com/akiojin/gwt/pull/5104 は 2026-10-06T22:30:56Z に MERGED。同期後 head 8918648a981a8ff69e11d40fad980a0881043aa1、develop merge commit 3aee6b79f6892f6fe173ced3e37f53721929f675。必須 Test (Windows agent launch) は run 37537408176 / job 112522235526 で SUCCESS（2026-10-06T22:02:35Z）。先行 CI BLOCKED の記述はこの着地結果で解消済み。PM 裁定では既知 #5102 の非決定的失敗であり L2 回帰ではない。

L2 / T-L201〜T-L203 は完了。source ae37c1de の full canonical 17/17 PASS（workspace line coverage 90.91466191678649%）と derived recovery vrr-e246c56c103e4c53b8df85e69f525f31 の 8/8 PASS、実 Chromium headed dark6 / light6 / failed0 を保存済み。User Verification Result: n/a (autonomous)。Agent Visual Check: pass。local receipt は ae37c1de に対する証跡であり PM 同期後 head 8918648a を locally verified と読み替えない。同期後の配送判定は実 CI の SUCCESS と MERGED に基づく。

L3〜L6 は未完了のまま維持し、親 SPEC #1921 は OPEN。続けて L3（T-L301/302、設定画面の一覧・検出状態・インストール済み版数）を独立 PR として実装する。AC-1921-L7〜L12 はこの L2 着地で完了にしない。#5081 と他フェーズの成果物は変更しない。

#### 2026-10-07 #5081 受け入れ確認

既存UpdateAgent実装を保持し、既存headed回帰へerror=nullと赤帯非表示の4 assertionを追加したHEAD1ff79e513をcommit/pushしました。fresh canonical vrr-a2b9e11cfef94e7fb650d979c25dcbb7は10/10 PASS（Rust231、frontend1490/focused58/smoke35、fmt/変更crate clippy、実Chromiumheaded dark3/light3/failed0）。同一formで新版数が表示され、saved Agent/profile/poolを維持しconsole/page errorゼロ。4 theme/provider画像を確認済みです。全体テスト・coverage90/80はrequired CIで判定し、PR配送は未完了です。親SPECは他phaseのためOPENを維持します。

User Verification Result: n/a (autonomous)
Agent Visual Check: pass

#### Issue #5081 — Final verification evidence (2026-10-07)

PR #5121 / HEAD 67ea8072c3c62c73672579ea834d85278e8e42c4。Canonical record vrr-c717d136196449369dc7ee47eaef44ad: derived/covered、10/10 PASS。Rust226+5、frontend1493/focused58/smoke35。fresh HOME・checkout buildで実Update Codex/Claudeを実行し、同じformと保存profile、TARGET Agent、進捗・新版数、エラーなしをassert。実 headed Chromium dark3/light3/failed0、console/page errorゼロ。同じrunの4画像を目視確認しました。

User Verification Result: n/a (autonomous)
Agent Visual Check: pass

承認済み pre-PR policy により全体Rust/workspace lint/rustdoc/Markdown/coverageは必須CIに委譲。ローカル全体実行とは主張しません。Ready auto-merge PRの残CIと実mergeを確認してからT-5081-4とowner配送を完了にします。親SPECは他phaseのためOPENを維持します。

#### Issue #5081 delivery confirmation (2026-10-07)

AC-5081-1/2 and owner AC-1..5 are fulfilled. Latest canonical proof: vrr-8fcafd12de894b2090f541170d910c5c at HEAD b0e9757b91daee313e1bb0ea895fafe0c2ee2a3f, derived/covered, 10/10 commands PASS. Rust226+5, complete frontend1493/focused58/smoke35, fmt/Clippy/build PASS. Isolated real headed Chromium dark3/light3/failed0 exercises Codex/Claude update clicks, inline progress/result/version, the same saved Agent profile and settings form, no red banner and zero console/page errors. Four images from that same run were inspected.

User Verification Result: n/a (autonomous)
Agent Visual Check: pass

PR #5121 was merged by enabled auto-merge into develop on 2026-10-07T05:00:30Z (merge 1962c74cf9c4257a7334ec904c5a0256db8413be). All 24 checks succeeded, including the 11 required checks and CI-backed full Rust/workspace/coverage gates. T-5081-1..4 are complete. These final receipts supersede earlier pending-delivery notes. Parent SPEC remains OPEN for its other phases.

The separately reviewed updater deadline and Host-wide update admission risks are disclosed in PR #5121 and handed to the PM as follow-up work outside this owner acceptance scope.

### Issue #5102: SessionStart identity commit before success

Primary Execution Owner: #5102. This is an implementation gap in FR-171 / FR-179, not a new launch policy. A managed SessionStart carrying a concrete provider conversation id must commit that exact id and Session history before publishing hook-live readiness or returning success. A preexisting resume handle does not prove that the new provider id was persisted. SessionStart identity is authoritative Session metadata, so it uses the existing locked durable Session transaction; latency-critical tool-use and UserPromptSubmit bookkeeping retain their existing bounded fail-open contract. Missing/unreadable Session metadata or a failed identity commit must reject this supplied identity before readiness emission. Diagnostics must compare the supplied provider id with the persisted id.

Acceptance: #5102 AC-1 through AC-4; deterministic persistence-failure / stale-id regressions; Codex and Claude installed public Board E2E repeated on one source tree with unchanged identity assertions and timeout budgets. Scope excludes frontend presentation, provider payloads without a concrete id, PM lifecycle, and other launch policy.

### Issue #5273: parallel Supported Agents metadata checks

Primary Execution Owner: #5273. This fixes an implementation gap in Supported Agents maintenance.

- AC-5273-1: Fake npm waits for another package's start marker, proving concurrent starts without elapsed-speed assertions.

- AC-5273-2: Existing runtime/settings tests, isolated real headed Chromium dark/light with zero console/page errors and mandatory CI pass before delivery.

Out of Scope: installer concurrency, admission redesign, new caches, frontend presentation.

#### Issue #5273 delivery evidence

Source f1ad3a79501fbcb9f494495515675e360f1eb63f was delivered by Ready auto-merge PR #5382 on 2026-10-14T04:45:02Z, merge 6bc93c5da2b944b328317dc65a331c0df15d305c. Fetch/ancestor proof confirms origin/develop contains the source. Canonical vrr-be1f730450094c56b38abda4d708047d is derived/covered, 10/10 PASS, real headed Chromium dark3/light3/failed0 with zero console/page errors and owned-PID cleanup. User Verification Result: n/a (autonomous). Agent Visual Check: pass.

All 12 mandatory CI contexts passed on that source HEAD. CI coverage, outer shell excluded: gwt-core + gwt 295703/319874 = 92.44% (90% gate); other domain crates 58058/62591 = 92.76% (80% gate).

An optional Frontend/WebView CI job failed unchanged Issue queue tests. Its four target tests pass on both the source HEAD and exact develop base 7b3c545a48db35f27e52cb5b64bf0985f1791955 snapshots. Final PM Board ruling 28a2f887-82d3-4df6-b554-9ea09370d2ec accepts this unrelated flake, waives any further rerun, and assigns it to separate Issue #5387. No queue product source was changed for this owner. Issue #5273 AC-1 through AC-4 are checked; durable closure evidence is comment 6161294065, and #5273 is CLOSED / COMPLETED. Parent SPEC #1921 remains OPEN for its other scopes.

### Issue #5268 — distribution-aware maintenance

Owner: #5268, extending FR-1921-L13/L14 and AC-1921-L11/L12.

The complete eight-entry catalog uses the following metadata/apply contracts before any manual or startup update:

| Catalog entries | Latest source and method | Apply / unavailable reason |
| --- | --- | --- |
| codex, grok, opencode, openclaw | bounded `npm view <catalog package> version --json`, stable registry metadata | existing exact `<package>@<checked version>` global install |
| gh copilot | no verified metadata contract for the detected distribution: modern gh may dispatch builtin Copilot; extension upgrade selects by name and may target another owner/host | display installed version plus explicit distribution/host ambiguity reason; manual/startup updates fail closed without querying a possibly unrelated release; preserve Install and never force/unpin or migrate distributions |
| agy | bounded curl GET of the official platform manifest version at https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/{platform}.json; platform matches target OS/architecture/libc | `agy update`; official installer and native payload use the same manifest base/path; validate semantic version and re-detect after update |
| hermes | no semantic release metadata guaranteed to match the installed stable/main/canary updater channel and commit | display installed version plus channel/commit mismatch reason and manual guidance; manual/startup updates fail closed |
| claude | native `claude update` follows stable/latest and installation settings, which npm latest does not prove | no npm metadata query or automatic/manual updater execution for either channel; show native-channel reason and `claude update` guidance; keep Install; never force a channel or switch installations |

Antigravity platform/network/malformed metadata failures disable updates and show an actionable row reason. Preserve profile environment, deadlines, redaction, installed-only startup selection, post-update fresh detection, and all existing live-agent/pending-launch admission. Newer/equal versions never downgrade. Installing or migrating a different Copilot distribution is outside this Issue. The public gh-copilot release endpoint does not prove that the detected gh copilot and installed updater share that distribution, so it is not used as a substitute.

Acceptance: each supported route displays installed and available versions before update; unsupported native routes display a reason instead of a fabricated available version; the same contracts govern startup and manual actions; fixture regressions cover Antigravity metadata success/failure/update and GitHub builtin/extension ambiguity refusing before mutation and both Claude channels refusing before mutation.

Primary references: https://cli.github.com/manual/gh_api ; https://cli.github.com/manual/gh_extension_upgrade ; https://github.com/cli/cli/blob/trunk/pkg/cmd/extension/http.go ; https://code.claude.com/docs/en/setup#configure-release-channel ; https://www.antigravity.google/docs/cli/install/ ; https://github.com/NousResearch/hermes-agent .

### 2026-10-16 FR-194 audit result and scoped acceptance

This addendum supersedes only historical statements that FR-194 is unreproduced. The completion worker sets a live Session restorable, then unconditionally retires the source; ReboundCurrent/SuccessorCreated may intentionally reuse that exact durable ID. The queued completion regression reproduced persisted Stopped instead of Running after successful PTY installation. The existing FR-194 contract is unchanged.

- AC-ERC194-1: Successful completion keeps a reused durable Session Running and restore_window_on_startup=true, while still retiring a distinct replaced source. The queued completion regression passes after the exact caller guard.

- AC-ERC194-2: Existing continuation/authority/restore regression tests and isolated headed exact provider window/app restart pass in dark/light, with live Session restore flags preserved and zero console/page errors. User Verification Result: n/a (autonomous); agent evidence is separate.

- AC-ERC194-3: Fresh derived pre-pr verification passes, the scoped Ready auto-merge PR passes mandatory CI and origin/develop contains its source. Parent SPEC stays OPEN for other phases.

Scope is launch.rs successful caller plus the existing queued completion and exact-relaunch-live tests. The unlinked observation-only E2E may legitimately create distinct durable Session IDs; same-ID persistence is proven at the queued completion boundary, without changing coordinator policy. Failure cleanup, PM rejection, provider argv, Monitor policy, and child-owned Settings work remain outside this slice.

FR-194 pre-PR evidence (2026-10-16): committed/pushed HEAD a0b45cf5e8b59274a62d7a27f6f35262c02f518d. Fresh derived pre-pr record vrr-191b231669cb4cb7b21759d950fbb20a: all 11 commands exit 0 (10 planned plus normal gwtd artifact restoration), Rust acceptance/hygiene 93 PASS plus 1 existing maintenance ignored, fmt/changed-crate Clippy -D warnings/build PASS; real headed Chromium dark2/light2/failed0 with zero console/page errors, exact native argv and user_restart/automatic_restore lineage, live restore flags, owned-process cleanup. Both final theme screenshots inspected. Independent static review: no blocking findings; QuickStart attachment is diagnostic only. Public restart_window protocol is covered; hidden legacy Restart-button visibility is not claimed.

User Verification Result: n/a (autonomous)
Agent Visual Check: pass

Coverage is not measured locally under the approved required-CI pre-pr delegation; mandatory coverage / Rust Coverage supplies the 90% gwt-core+gwt and 80% other-domain gates with outer-shell exclusions. AC-ERC194-3 and T-ERC194-4 remain unchecked until mandatory CI and actual merge/source ancestry. Parent SPEC remains OPEN; earlier failed/interrupted fixture evidence remains history.

### 2026-10-16 FR-194 delivered

Ready auto-merge PR #5602 https://github.com/akiojin/gwt/pull/5602 merged into develop at 2026-10-16T01:46:52Z; merge 0b087f0b79dd5578dacadea51165caf467e43598. Verified/pushed source a0b45cf5e8b59274a62d7a27f6f35262c02f518d is an ancestor of fresh origin/develop. Live required_status_checks strict=false has 13 contexts; all 13 SUCCESS for that exact head, including Test (Rust), Windows, Frontend + WebView E2E, flake detection, and coverage. No review threads/reviews or failed checks remain.

Fresh local canonical vrr-191b231669cb4cb7b21759d950fbb20a is derived/covered: 11/11 commands PASS, Rust93 plus existing maintenance ignored1, headed Chromium dark2/light2 with zero console/page errors and owned process cleanup, fmt/Clippy/build/artifact restoration PASS. Same-ID source stays Running/restorable; distinct source still retires. Earlier failed/interrupted obsolete-fixture runs remain historical and were not relabeled PASS.

CI coverage evidence for SHA a0b45cf5e8b59274a62d7a27f6f35262c02f518d, run38835714689/job116764262978:

- gate gwt-core + gwt, outer shell excluded: 311429/336420 = 92.57%, threshold90%.

- gate other domain crates, outer shell excluded: 60159/64843 = 92.78%, threshold80%.
No workspace-wide uniform90% claim is made; local coverage remains unmeasured under approved pre-pr CI delegation.

User Verification Result: n/a (autonomous)
Agent Visual Check: pass

Only the FR-194 slice is complete. Parent SPEC #1921 stays OPEN, and unrelated phases / child owners are unchanged. Current Agents-grid Restart affordance and old shared Work helper are separately reported to PM; this E2E covers the public restart protocol, not a visible Restart button. QuickStart attachment is diagnostic only.

### Issue #5594 — Supported Agents version presentation

Primary execution owner: Issue #5594. This is a presentation implementation gap in the existing agent management contract.

- User story: compare installed and available versions without vendor banners, updater explanations, or wrapping action labels distorting the table.

- Acceptance: Issue #5594 AC-1 through AC-5, including all five reported outputs, fixed table columns/consistent row heights, real headed dark/light Chromium with zero console/page errors, and screenshots recorded on the Issue.

- Success commands: node --test crates/gwt/web/__tests__/settings-system-tab.test.mjs (frontend unit acceptance) and node crates/gwt/playwright/verify-issue-5594.mjs (isolated live rendered UI acceptance).

- Out of scope / untouched: detection, cache contents, protocol, installers, update-route policy, launch flows. Normalize presentation only to preserve raw diagnostics and existing comparison behavior.

Screenshots for Issue #5594 are saved as assets/screenshots/issue-5594-dark.png and assets/screenshots/issue-5594-light.png and linked from its evidence comment.

#### Issue #5594 delivery evidence — 2026-10-17

Elvian delivered the scoped Settings presentation fix through Ready auto-merge PR #5682 (https://github.com/akiojin/gwt/pull/5682), merged at 2026-10-17T00:40:16Z as 69dff6262a513b0b79a581c4a6373cac9bad9c70. Pushed/verified source cf63b0396c95d867df428cf5d09d9b5a0b42bb88 is an ancestor of fresh origin/develop. Its Supported Agents version/renderer functions and Operator CSS are byte-identical to the verified acceptance surface; concurrent System Settings changes remain outside this slice.

Fresh derived pre-pr record vrr-e884f9fae8654f9b937bc4a80b9450b1: all 5 commands PASS (fmt, workspace Clippy -D warnings, unit35, real headed Chromium dark1/light1, console/page errors0, geometry/tooltips and owned PID cleanup). Screenshots are retained under assets/screenshots/issue-5594-{dark,light}.png and recorded in Issue comment6227170970. Issue #5594 AC-1 through AC-5 were checked only after merge/source proof, then read back successfully.

CI head cf63b0396c95d867df428cf5d09d9b5a0b42bb88: all41 checks completed with zero failures; mandatory contexts are12 SUCCESS plus the configured changed-test Flake detection SKIPPED. No reviews or unresolved threads remain. CI coverage run38986708521/job117259757692, outer shell excluded:

- gate gwt-core + gwt: 318129/343493 = 92.62%, threshold90%.

- gate other domain crates: 60597/65320 = 92.77%, threshold80%.
Local coverage is unmeasured under approved required-CI pre-pr delegation; no uniform workspace90% claim is made.

User Verification Result: n/a (autonomous)
Agent Visual Check: pass

Only Issue #5594's presentation slice is complete. Parent SPEC #1921 remains OPEN for its other scopes. Detection/cache/protocol/installers/update-route policy/launch flows were unchanged. The first pre-run source-HEAD diagnostic was resolved by rebuilding the checkout driver at the pushed SHA; it was not relabeled PASS.

### 2026-10-19 Phase L3 acceptance reconciliation

Only AC-1921-L10 is reconciled in this slice. Original Supported Agents source
was delivered by PR #5112 (merge a6551fc851ad0fd292acdb40aef43f8efc6a89c0).
Current pushed HEAD70ea57d6cfeefcaeb95a39bf2c9b63a0c47b7624 contains that source.
Fresh derived canonical vrr-93020403357f4b098598e443fa402592: Overall PASS,
all6 requested commands plus automatic gwtd restoration PASS. Runtime catalog
acceptance1 PASS; full frontend1659 PASS/0 FAIL/0 SKIP; fmt/diff/build PASS;
real headed Chromium dark1/light1 with console/page errors0. Both screenshots
were inspected at target/gwt-issue-5594-KrLHaV and all13 tracked owned processes
finished with cleanup.failures empty. The canonical daemon also reclaimed a
residual descendant process group; this is not a claim of runner-only descendant
cleanup.

The actual backend regression verifies the complete builtin catalog and known,
unknown and missing installed versions. The real browser test uses a deterministic
catalog frame and the checkout's actual Settings/assets/backend, verifying numeric
versions, Unknown versus Not installed, tooltips and row geometry. These are layered
backend/rendering evidence, not a single end-to-end real-detection claim.

Earlier vrr-7a5df5a571424feabfde4f41b33f3eb7 remains FAIL: the runner looked for
pinned Playwright under the canonical isolated TMPDIR. The existing supported
GWT_PLAYWRIGHT_NODE_MODULES setting was pointed at the actual pinned1.49.1 install,
then the identical complete matrix was rerun. Historical Knowledge failures are
also preserved; this PASS does not repair or close separate Issue #4740.

User Verification Result: n/a (autonomous)
Agent Visual Check: pass

No production code or tests changed. T-L301/302 are accepted; T-L302c's new
bookkeeping delivery remains pending this slice's Ready PR and merge. Parent
Issue #1921 remains OPEN. Child-owned L4-L6 and T453/T461 are unchanged.
Coverage: unmeasured locally (Work-event-only diff); no uniform workspace90% claim.

### 2026-10-19 Phase L3 reconciliation delivered

Ready auto-merge PR #5765 https://github.com/akiojin/gwt/pull/5765 merged into
develop at 2026-10-19T13:57:51Z as 8b0c2733fc440d8600b3e640e2ffe336ed51eab7.
Final pushed head d52410f131a34a15c0144fe290fea40cd6e41a28 and verified source
70ea57d6cfeefcaeb95a39bf2c9b63a0c47b7624 are ancestors of fresh origin/develop.
The final head adds only the PR receipt; canonical pr.head_check reports
bookkeeping_or_base_sync, product commits/files empty, local_verification_fresh=true.

Fresh derived canonical vrr-93020403357f4b098598e443fa402592: all7 commands
PASS (requested6 plus artifact restoration), actual runtime catalog1/fullfrontend1659,
real headed Chromium dark1/light1, zero console/page errors, fmt/diff/build PASS.
Both screenshots inspected. All13 tracked owned processes exited; cleanup had no
failure; the canonical daemon also reclaimed residual descendants. Browser catalog
is deterministic and paired with actual backend catalog/detection regression;
no claim of one real-detection-to-rendering E2E is made. Earlier tooling and
Knowledge FAIL receipts remain history and separate Issue #4740 stays unchanged.

Final head CI: all47 checks completed,42 SUCCESS/5 SKIPPED/0 failures. The13
mandatory contexts are12 SUCCESS plus changed-test Flake detection SKIPPED.
There are no reviews or unresolved threads.
CI coverage run39261507055/job118093969153 on d52410f131a34a15c0144fe290fea40cd6e41a28:

- gate gwt-core + gwt, outer shells excluded:319773/345104=92.66%, threshold90%.

- gate other domain crates, outer shells excluded:60998/65720=92.81%, threshold80%.
Local coverage was not measured; no uniform workspace90% claim is made.

User Verification Result: n/a (autonomous)
Agent Visual Check: pass

Only the L3 catalog/version acceptance reconciliation is complete. AC-1921-L10,
T-L301/T-L302 and T-L302c are proved. No production or test code changed; the PR
contains6 immutable Work shards in2 bookkeeping commits. Parent Issue #1921 remains
OPEN. Child-owned L4-L6, T453 Windows provenance and T461/Issue #4252 remain outside
this slice. The generation was already Active; no replay of historical blocked
recovery or authority repair was needed.

### 2026-10-19 Remaining backlog audit (ナル)

This is provenance/mirror bookkeeping, with no production or test changes.
Parent Issue #1921 remains OPEN; L3 delivery from PR #5765 is preserved.

| Parent item | Current owner and primary evidence | Reconciliation |
| --- | --- | --- |
| T453 | Phase 79 Windows verification infrastructure; PR #3518 contains only launch fix 2b62139ee and a base merge. Separate commit e415fea00386723c99ef40585eedbe596b4bb0f7 (Refs Issue #3426) repairs trusted-store short/long-path comparison and is in origin/develop. | Keep unchecked: this is partial repair provenance, not the four-category exact-failure rerun plus full Windows matrix chain required by T453. PR #3445 only delivered conflict diagnostics and is not proof of the Host PID repair. |
| T461 | PR #4190 explicitly retains Issue #4252 Store handle/read-only defects, real-Store-to-Board E2E and cross-acceptance. Issue #4252 is OPEN with AC-1..6 unchecked. | Keep unchecked; do not infer complete acceptance from the Recovery Center merge. Existing owner #4252 retains implementation. |
| T-L401/402/403, AC-L7/L8/L9 | CLOSED child Issue #5017, AC9/9 and tasks27/27; PR #5269 merged 2026-10-10T18:07:12Z (merge25558fa63747c002afa01f8642d25cb273f6fe7c, head8e8b27fbaeb65f2ca9244dd8ca8ac638409ffeb8). Settlement comment6100619449. | Mirror accepted installation, progress/failure/retry and immediate wizard detection. |
| T-L501/502, AC-L11 | Same child delivery; follow-ups PR #5452 (Issue #5268, comment6178640603, merge2bc4b426ba) and PR #5382 (Issue #5273, comment6161294065, merge6bc93c5da2) are also delivered. | Mirror accepted metadata failure isolation, current/available versions, exact update and no Update action when Latest. Preserve newer channel/distribution safety. |
| T-L602 | Child startup failure/live-PTY/restore-queue tests and PR #5269. | Mirror accepted startup trigger/installed targets and failure does not prevent later launch. |
| T-L601, AC-L12 | Existing independent-roundtrip test at crates/gwt-config/src/agent_config.rs:206 and runtime test at crates/gwt/src/app_runtime/tests/agent_maintenance_tests.rs:153 assert auto_install_deps, not Settings.auto_apply_updates (settings.rs:144). | Keep unchecked: separate fields in implementation do not prove the parent's explicit regression-test requirement. PM notified under existing child/parent owners; no duplicate implementation or new Issue. |

Historical child acceptance is canonical vrr-0929f925d36e40f7965e3876d39d632f,
12/12 PASS, frontend1529 and headed Chromium dark3/light3 with zero console/page
errors. These are historical child measurements, not fresh UI evidence in this
Session. All three PR merge/source pairs are ancestors of origin/develop.
Fresh local acceptance uses existing maintenance/backend and Settings frontend
tests; the initial wrong binary filter ran zero tests and is not counted.

User Verification Result: n/a (autonomous)
Agent Visual Check: n/a (no UI surface changed; evidence mapping only)
Coverage: unmeasured locally (bookkeeping-only diff); no new coverage claim.

Fresh canonical vrr-69b98e2b14b24828a89b7ef9206bd6f3 passed 6/6 commands
(maintenance lib16, runtime13, Settings frontend44, fmt/diff and gwtd restoration).
The initial lib run had one version-probe assertion failure at agent_maintenance.rs:739;
the exact test rerun passed and the complete canonical matrix passed unchanged.
Root cause was not established; the original FAIL is retained and is not a repair claim.
Independent read-only review found no P0-P2 issues and confirmed exactly six task
and four AC checkbox changes. Historical CRLF lines were preserved after its P3 note.

### 2026-10-20 T-L601 / AC-1921-L12 independence evidence

This scoped test-only supplement proves the missing Settings.auto_apply_updates
independence requirement. Pushed source 2c9770b18e165c4ed5923da0958511d7c6cdef27; fresh canonical derived pre-pr
vrr-08d633fb277a4f708c9a77424fe3dff5 is PASS, all6 commands (requested5 plus
gwtd restoration), runtime14/14, Settings frontend44/44, fmt and changed-crate
Clippy -D warnings. The new runtime regression automatic_agent_and_app_updates_are_saved_independently
uses ScopedGwtHome and queued workers with real global persistence/reload to prove
default-off and ON/OFF preservation in both directions. Both deliberate coupling
mutations fail as expected; all production bytes were restored. Independent review
identified and corrected a reverse-direction false-positive; re-review has no P0-P3 findings.
The startup trigger/installed-target/failure-does-not-block-launch requirements are
covered by the existing startup regressions in the same fresh14-test runtime suite.

Acceptance Surface: settings persistence regression only; no production/UI behavior
change or new rendered acceptance. No fresh headed result is claimed.
User Verification Result: n/a (autonomous)
Agent Visual Check: n/a (no UI surface)

The first ordinary commit hook failed the unchanged index_coordinator quiet-deadline
test at index_coordinator.rs:2786 (43PASS/1FAIL/1ignored). The exact rerun and complete
mandatory hook with RUST_TEST_THREADS=1 passed. Cause remains unconfirmed; original
FAIL is retained and reported to PM, not labeled fixed. No assertion/timeout/skip
was changed. Local coverage is unmeasured under approved CI-backed pre-pr; required
CI retains scoped90%/80% gates. Ready PR/merge settlement is pending at this note.
Only T-L601 and AC-1921-L12 are accepted here. Parent Issue #1921 remains OPEN;
T453, T461 / Issue #4252 and other unchecked tasks are untouched.

### 2026-10-20 Phase L7 T-L702 delivery-gate reconciliation

This evidence-only slice accepts T-L702 from the actual delivery gates for each
Launch Settings phase. No production/test/UI behavior changes. Parent Issue #1921
remains OPEN. T453, T461 / Issue #4252 and other unchecked tasks are preserved.

| Phase | Final delivered head | Primary CI evidence |
| --- | --- | --- |
| L1 | [PR #5067](https://github.com/akiojin/gwt/pull/5067), `00ab2875b08a4e1dc3ea1c3c577f851fa99a117b` | [Rust SUCCESS](https://github.com/akiojin/gwt/actions/runs/37396982323/job/112072398278), [workspace Clippy SUCCESS](https://github.com/akiojin/gwt/actions/runs/37396983697/job/112055168380) |
| L2 | [PR #5104](https://github.com/akiojin/gwt/pull/5104), `8918648a981a8ff69e11d40fad980a0881043aa1` | [Rust SUCCESS](https://github.com/akiojin/gwt/actions/runs/37537408176/job/112528242298), [workspace Clippy SUCCESS](https://github.com/akiojin/gwt/actions/runs/37537408676/job/112525272186) |
| L3 | [PR #5112](https://github.com/akiojin/gwt/pull/5112), `7859ffb29e463fc4a2039d770a35098df3e29543` | [Rust SUCCESS](https://github.com/akiojin/gwt/actions/runs/37564081249/job/112611995073), [workspace Clippy SUCCESS](https://github.com/akiojin/gwt/actions/runs/37564081462/job/112610409583) |
| L4-L6 | [PR #5269](https://github.com/akiojin/gwt/pull/5269), `8e8b27fbaeb65f2ca9244dd8ca8ac638409ffeb8` | [Rust SUCCESS](https://github.com/akiojin/gwt/actions/runs/38073493067/job/114278408667), [workspace Clippy SUCCESS](https://github.com/akiojin/gwt/actions/runs/38073493072/job/114275549710) |
| L5 follow-up | [PR #5382](https://github.com/akiojin/gwt/pull/5382), `f1ad3a79501fbcb9f494495515675e360f1eb63f` | [Rust SUCCESS](https://github.com/akiojin/gwt/actions/runs/38511414472/job/115686432468), [workspace Clippy SUCCESS](https://github.com/akiojin/gwt/actions/runs/38511414468/job/115680550138) |
| L5/L6 follow-up | [PR #5452](https://github.com/akiojin/gwt/pull/5452), `1c8993b1ff039f3f30ac2f30de47006b4a5d8fb3` | [Rust SUCCESS](https://github.com/akiojin/gwt/actions/runs/38635412201/job/116105993229), [workspace Clippy SUCCESS](https://github.com/akiojin/gwt/actions/runs/38635412204/job/116097171919) |
| L6 independence | [PR #5772](https://github.com/akiojin/gwt/pull/5772), `016a5a91a302872f9b7cbb27a442414329309952` | [Rust SUCCESS](https://github.com/akiojin/gwt/actions/runs/39277984553/job/118155822076), [workspace Clippy SUCCESS](https://github.com/akiojin/gwt/actions/runs/39277984571/job/118147356159) |

All listed final heads and their merge commits are ancestors of the fresh fetched
origin/develop. The workflows at those exact heads run workspace all-feature Rust
nextest (with doctests) and `cargo clippy --workspace --all-targets --all-features
-- -D warnings`. L1/L2 also retain historical full local canonical evidence:
vrr-352cc87276c04e9ebc14c29c41f0b03b (17/17, source50b40ff14) and
vrr-a67d01513cb04b40aca225927c25d295 (17/17, sourceae37c1de9). L3 onward
use the approved SPEC #5082 CI-backed pre-pr policy: local AC checks plus required
workspace CI. No current run is substituted for historical phase verification.
Historical source-specific headed receipts and failures remain unchanged.

PR #5772 merged at 2026-10-19T16:35:11Z, merge699e1686e98eca3f20419a5be6e6cb09f8144fbd.
This settles the earlier pending-delivery note for the T-L601 test supplement;
source2c9770b18e165c4ed5923da0958511d7c6cdef27 is also in origin/develop.
Its original pane-close coverage failure and diagnostic retry remain history under
Issue #5248; successful retry is not a permanent repair claim.

Acceptance Surface: non-user-facing (historical verification evidence only).
User Verification Result: n/a (autonomous)
Agent Visual Check: n/a (no UI surface)

Local workspace Rust/Clippy and coverage are not newly measured for this
bookkeeping-only slice. The new canonical run covers existing CI contract tests,
formatting and diff hygiene; required CI remains the delivery gate.

Fresh local verification for this reconciliation: source `c19f8896a9d7a04b503889bd1a39477165f0b78d`,
derived canonical `vrr-752a5a242dfa4e738b5b4d81e018734f`, Overall PASS,
4/4 commands (requested3 plus automatic gwtd restoration). Existing CI contract
tests5/5, fmt/diff and restoration build passed. Independent evidence review
found no P0-P3 issue and confirmed the single T-L702 checkbox change plus
append-only notes with historical CRLF preserved. Ready bookkeeping PR and its
mandatory CI/merge are the next delivery step; this is not parent completion.

### 2026-10-20 Phase L7 T-L702 reconciliation delivered

Ready auto-merge PR #5776 https://github.com/akiojin/gwt/pull/5776 merged into
develop at 2026-10-19T17:21:46Z as aa5f09567a14e914fe867302579f4d2e2dab2267.
Final pushed head27cc85895d9a73d788a7256fe74960447a59c907 and verified
sourcec19f8896a9d7a04b503889bd1a39477165f0b78d are ancestors of freshly
fetched origin/develop; origin/develop..HEAD has zero commits and the tree is
clean. The PR contains5 immutable Work shards in2 bookkeeping commits only.
All five steps of the dated Phase L7 reconciliation plan are complete.

Fresh derived canonical vrr-752a5a242dfa4e738b5b4d81e018734f passed4/4
commands: existing CI contract5/5, fmt/diff and automatic gwtd restoration.
The final head adds only the PR receipt; canonical pr.head_check reports
bookkeeping_or_base_sync, local_verification_fresh=true, product files empty.
Independent review found no P0-P3 issue. No production/test/UI code changed.

Final head CI: all47 checks completed,42 SUCCESS/5 SKIPPED/0 failures.
All13 live mandatory contexts are12 SUCCESS plus the configured changed-test
Flake detection SKIPPED; strict=false. No reviews or unresolved threads remain.
CI coverage run39289919728/job118195218241, exact SHA
27cc85895d9a73d788a7256fe74960447a59c907, outer shells excluded:

- gate gwt-core + gwt:320540/345900=92.67%, threshold90%.

- gate other domain crates:60990/65728=92.79%, threshold80%.
Local coverage was not measured for this bookkeeping-only slice. No uniform
workspace90% claim is made.

User Verification Result: n/a (autonomous)
Agent Visual Check: n/a (no UI surface)

Only T-L702's acceptance checkbox changed. Parent Issue #1921 remains OPEN;
T453's exact-failure-to-full-Windows evidence and T461 / Issue #4252 remain
unaccepted. T453's additional source provenance and the precise evidence gap
are preserved in Issue comment6272669535 and were handed to PM on the Board.
Historical failures, other owner tasks and the existing CRLF text are preserved.

### 2026-10-20 T453 Windows acceptance ruling

PM Board decision d43623d2-c29b-48c2-a340-998e1441d32e is normative for this verification slice. Existing develop ancestors a95b36c959, b71ccccad1 and e415fea003 are accepted delivered repair provenance; do not rewrite or duplicate them. Separate Conventional Commits apply only to new verification changes. The fourteen named tests in Issue comment6273784565 (seven original observations and seven repair regressions) are the finite acceptance set; no further original-log reconstruction is required.

Add dedicated exact steps to the existing Windows library/runtime jobs in .github/workflows/test.yml. At the pushed PR head SHA, each test must pass exactly once (zero tests, ignored tests and failures do not qualify). Preserve the existing independent job builds and protected Windows result propagation. Each slice runs its seven exact tests immediately after build, before its broader regressions; no new global job serialization is required. Canonical verification runs on this Mac for the same PR head; the native Windows component is supplied by Actions per PM ruling. User Verification Result: n/a (autonomous). Agent Visual Check: n/a (no UI surface). T453 stays unchecked until native CI and delivery are proven. T461 / Issue #4252 and other parent acceptance stay untouched.

### 2026-10-20 T453 accepted and delivered

アキ: T453 final acceptance / delivery

Independent acceptance verdict: PASS (reviewer /root/t453_review)
Final head: d0f7a0fdbfeeab29d439acfcd5826a719ae06fd6
Merge SHA:342fbbdccdf8ae2cb2886656d03f23763b79a40a
Ready auto-merge PR #5779, merged2026-10-19T18:35:15Z.

Both independent and primary review confirmed14 exact native Windows tests, each1passed/0failed/0ignored, actual checkout head and per-slice exact-before-broad ordering. Both SHA trees retain the reviewed finite set and two CI/contract files; no production changes/assertion weakening. Head->merge->origin/develop ancestry and zero unique head commits confirmed.
Canonical vrr-68763ffeb4d94981bcd746e0951e3f51 binds to final head,6/6PASS; independent reviewer verified saved output hashes. Required13/13SUCCESS; full47 checks43SUCCESS/4SKIPPED/0FAIL.
Coverage at final head, outer shell excluded: gwt-core+gwt320555/345915=92.67%,threshold90%; other domains60991/65729=92.79%,threshold80%. Local coverage unmeasured under approved CI-backed pre-pr.
User Verification Result: n/a (autonomous)
Agent Visual Check: n/a (no UI surface)
Parent Issue #1921 and T461 / Issue #4252 remain OPEN.

Primary evidence: [PR #5779](https://github.com/akiojin/gwt/pull/5779), [Windows runtime7](https://github.com/akiojin/gwt/actions/runs/39301507993/job/118229209295), [Windows library7](https://github.com/akiojin/gwt/actions/runs/39301507993/job/118229209598), [coverage](https://github.com/akiojin/gwt/actions/runs/39301507954/job/118231485136).

The PM ruling d43623d2 and all original failure history remain preserved. Only T453 and its CI3 delivery task are newly accepted; no other parent acceptance is inferred. The producer-owned PR metadata receipt remains local under the existing Issue #4669 contract and does not require another source commit or invalidate fresh evidence.

### Issue #4252: Store handle lifecycle and read-only discovery

This amendment belongs to Phase 80 of SPEC #1921 and the Recovery Center projection of SPEC #1974. Implementation and delivery owner: Issue #4252; parent cross-acceptance remains separate.

#### User scenarios and acceptance

- Reloading Recovery Center in one client/project invalidates only that client's previous handles. Another client's handles keep working. A handle replayed from a different client or project is refused.

- A closed or replaced project tab cannot authorize an old action. A stale generation or unknown handle returns an explicit error containing the supplied opaque action handle and the reason, without exposing private recovery/session identity or paths.

- After a worktree is deleted, saved Session repository identity addresses the same authority Store. A saved identity mismatch or malformed identity fails closed; no fallback silently selects a different Store.

- Missing authority storage is distinguishable as not_found. Reading never creates an authority directory, changes permissions, creates lock files, or repairs revision heads. Missing storage differs from unreadable/corrupt storage. The existing writer/recovery repair APIs retain their repair contract.

#### Acceptance criteria

- AC-4252-1: Issue #4252 AC-1 through AC-5 pass on the delivered source, including independent-client replay/refresh, closed-tab refusal, deleted-worktree discovery, and no-write not_found regressions.

#### Success criteria and related artifacts

Run the targeted recovery_store/runtime/controller regressions plus the approved CI-backed pre-pr verification matrix. UI behavior is verified with isolated checkout headed Chromium in dark/light themes and zero console/page errors. Required CI supplies broader Rust/clippy/coverage gates before delivery. Related: Issue #4252, SPEC #1921 Phase 80, SPEC #1974, SPEC #2013. No Store-format migration or Recovery Center layout redesign is included.

2026-10-20 配信後監査（クミコ）: PR #5789 の source は origin/develop a1292002803333fa5b7e3ea414502227b22b65d2 に配信済み。Issue #4252 AC-1〜6 を証跡付きで照合済み。監査証跡: https://github.com/akiojin/gwt/issues/4252#issuecomment-6281839595 。AC-4252-1 と本件 T4252-1〜4 のみを受け入れ、親 T461 の横断受入と他の未完了項目は独立して維持する。

### T461 positive live supplement 配送記録 (2026-10-21 JST)

ナナ: 有限のT461-E2E-1〜3をPR #5835 https://github.com/akiojin/gwt/pull/5835 で配送しました。head6d4ffa0d2cf97ceb34a39ecdc32c2d3ff824a47c、merge2d8170c3fde72bb7c378f786fc1322885c025f3e、2026-10-20T15:13:43Z。fresh origin/developに両SHAが含まれ、固有head commitは0件です。canonical vrr-4a1710c76ebc454e86d20e999459185cは10/10PASS、実headed dark5/light5、console/page errorゼロ、実3状態から対応Board記事のID/title/body/focusまで確認。独立レビュー残指摘なし、必須CI13/13SUCCESS、全47 checksは43SUCCESS/4SKIPPEDです。

CI coverageは同head、outer shell除外後、gwt-core+gwt322826/348346=92.67%（閾値90%）、他domain crates61301/66051=92.81%（閾値80%）。一次証跡: https://github.com/akiojin/gwt/actions/runs/39442167049/job/118699914627 。ローカルは未測定（CI委譲）。詳細なRED/FAIL保存、既存OS-root guard再利用と全matrix再実行、画像/cleanup証跡はtasks末尾の配送記録にあります。

User Verification Result: n/a (autonomous)
Agent Visual Check: pass

この受入はpositive live supplementのみです。FR-201/T461のBoard-facet解釈を変更せず、親T461とIssue #1974の横断受入、未裁定Board a8a00840は未受入、親Issue #1921はOPENのまま維持します。他のAC/checkboxと歴史的失敗は変更しません。

### Issue #5839: Codex Transcript overlay prompt-delivery safety

Scope: runtime prompt delivery through existing PTY reservations (watchdog/pane.send, PM messages, Monitor and initial/autonomous prompts). Existing Issue #4909 bracketed-paste semantics remain normative.

Acceptance: Issue #5839 AC-1 through AC-4. Focused parser/PTY and runtime acknowledgement regressions must prove blocked overlay refusal with zero prompt writes, normal-composer recovery, control-key refusal and unchanged safe prompt delivery. The acceptance surface is external Codex TUI input, not WebView layout; isolated real Codex/PTY reproduction and runtime integration tests are the appropriate runners. No browser UI files are in scope.

### 2026-10-21 T461 受入面の明確化（PM裁定A）

PM Board decision 8a042d22-ce46-4cde-b49b-7c01e2c057f7 により、FR-201/T460 と Issue #1974 FR-066/T-187 の受入面は Recovery Center の独立 recovery-state/worktree-form 2 facet、および Acknowledged から実 Board 記事の表示・focusへの deep-link とする。Board 本体への独立 facet 追加は範囲外。既存の質問 a8a00840 と escalation 3f7a2129 は同裁定で解決した。既存AC本文、privacy/authority/exact-delivery要件と過去のFAIL履歴は維持する。

Primary Execution Owner は Issue #1921、Issue #1974 T-186〜188 は同一配送で照合する bundled-required、Issue #3384 は語彙の reference-only。新規Issueや新規製品機能は追加しない。SC-071〜075のcurrent-commit横断検証を行い、配送確認までT461とT-186〜188は未完了を保持する。現行repositoryの承認済みCI-backed pre-pr方針とscoped coverage gates（outer shell除外後gwt-core+gwt90%、その他domain80%）を適用する。autonomous起動のため User Verification Result: n/a (autonomous)、UI受入はfresh実headed dark/lightと別行のAgent Visual Checkで証明する。

### 2026-10-21 T461 横断受入の配送確定

リツ: PM裁定Aで明確化したCenter独立2facet＋実Board記事表示/focusの受入と、durable Store/exact delivery/privacy/crash/legacyのSC-071〜075（#1974はSC-035〜038）を [PR #5846](https://github.com/akiojin/gwt/pull/5846) で最終照合・配送した。head 8b1a90fa0471ec7996d25c1084bf61cd2afc7274、merge c6e84ca759b624678a65d1dde7d3e651f1930ba5、2026-10-20T16:37:10Z。fresh origin/developが両SHAを含む。canonical vrr-b637ced92e2942df9b8466435680e7db はPR headで13/13PASS、実headed dark5/light5・errorゼロ、必須13は12SUCCESS＋許容SKIP1、CI scoped90%/80% gates成功。分子/分母・scope・除外・一次jobと旧履歴の扱いは同日tasks末尾の最終配送記録に記載。T461と#1974 T-186〜188のみを受け入れ、他の未完了項目とAC本文は保持する。User Verification Result: n/a (autonomous)。Agent Visual Check: pass。

### 2026-10-21 子配送と歴史的タスクの受入整理（キヨ）

既存の機能要件・AC本文は変更せず、配送済み子Issueの10ミラーを親tasks末尾の一次証跡と独立監査に基づき今回受け入れる。Issue #5839の4ミラーは子producerが先に受入済みであり、その完了状態を変更せず照合する。旧baselineで除外済みの6行と後続PM計画に置換された19行は歴史的本文・checkboxを保存し、現行の実装backlogとは区別する。実装・製品テストの追加や親Issueの一括closeは行わない。

Issue #5839はReady auto-merge PR #5849（head2d22d23c899827c862f6dc943aa1689f4da13494、merge1190e3cc441911be19824a19df3a6312038972c0）でdevelop配送済み。Ctrl+T/F3と既存overlayという実証済み経路、safe promptの維持、protected inputの明示拒否とpane/PM ack、rawキーによる復帰が受入境界である。過去事例の最初の送信元を特定したという主張はせず、普通のASCII通知を原因と断定しない。詳細な検証・CI・SHAsはtasksの同日照合表へ集約する。

User Verification Result: n/a (autonomous)
Agent Visual Check: n/a (no UI surface)

### 2026-10-22 Issue #3809: pane activity consistency

Implementation owner: Issue #3809. This amendment accepts the current delivered state vocabulary and hook/approval semantics; it does not restore the historical four-state UI or change provider launch, recovery, or slot-release policy.

User scenario: while monitoring Claude Code and Codex in the current Agents surface, the developer sees the canonical runtime state beside the agent title in both its tile header and its tab. State and title remain separate elements. A pushed Running, Waiting, Idle, Stopped, or Error state updates both labels and the fleet counters within one second. A stale Active Work projection must not override the state of a materialized pane.

- Success: Issue #3809 AC-1/2/4/6 and the GUI acceptance comment have passing native/runtime and headed evidence at the delivered source SHA. Existing process-exit Monitor reconciliation proves AC-3; the activity bridge is specified by SPEC #3200 below. No private provider transcript or external API call is required by the fixture.

### Issue #3744: pane teardown の遅延永続化

既存の非同期 teardown を維持したまま、PTY の終了証明後に exact な owner-generation lease と Session lease をこの順序で再取得する。Session identity と runtime incarnation の置換は後続を変更せず拒否する。persist の拒否・I/O error・待機期限経過は exact identity と incarnation を含む耐久 failure marker に記録する。期限は終了追跡を諦める条件にせず、lease 取得の一時的失敗後も既存 finalizer が再試行して実際の終了を反映する。実装 owner と受け入れ判定は Issue #3744 AC-1〜4 に保持する。

### Issue #4108: Astra launch parameter safety

Implementation owner: Issue #4108. This launch-only exception narrows FR-124 for exactly `gpt-6-astra`; it does not change the model catalog, slider values, skill assets, or AGENTS.md. The approved owner supplies the parameter policy; no new model capability is inferred.

- Acceptance: Issue #4108 AC-1 through AC-6, including launch-builder regressions, `cargo test -p gwt-agent --all-features`, and `cargo fmt --check`. The producing branch alone is not delivery; confirm the source on `origin/develop` after Ready PR/required CI/auto-merge.

Out of scope: model catalog/UI changes, skills/guidance rewrites, residency detection, context_limit (Issue #3986), and live authenticated Codex launch/hook trust (Issue #4071).

#### Issue #3744 terminal cleanup compatibility

Owner/Session fencing must preserve terminal persistence for the same exact current runtime after its execution generation becomes Completed or Blocked. Finishing the execution does not itself prove the PTY exited and must not prevent subsequent pane cleanup from recording the observed exit. This cleanup grants no new producing, PR, launch, or host mutation authority. Replacement generations, Session capabilities, and runtime incarnations remain fenced. Issue #3744 AC-1 through AC-4 retain acceptance ownership.

### Issue #6096: Monitor launch admission refresh

Goal: preserve timely sequential launches when host capacity observations renew during preparation. Acceptance remains owned by Issue #6096 AC-1 through AC-3. A changed capacity snapshot must still be revalidated on a worker before pane creation; latest resource reductions, authority, source, expiry, exact delivery identity and late-window cleanup remain enforced. Reuse already prepared launch facts and the reserved identity only when session, source, provider and selection inputs remain current. Record the admission refresh phase separately.

Non-goals / untouched: extending the 120-second deadline, changing queue admission, replacing the capacity sampler, weakening resource or authority checks, changing frontend presentation or unrelated providers.

#### Issue #6096: matching runtime daemon authority

The sequential isolated measurement exposed a second launch prerequisite: the runtime resolver selected the stable GWT_HOOK_BIN (9.138.0) ahead of the running checkout companion (9.138.1). The GUI version fence retires mismatched daemons; a following confirmed delivery can be persisted while scan publication sees a dead authority fence and returns pending crash recovery. Stable hook-generation fallback is distinct from the running GUI/CLI runtime.

FR-6096-5: Runtime daemon selection must prefer an explicit GWT_BIN_PATH, then the companion of the running gwt/gwtd, then the stable GWT_HOOK_BIN fallback, PATH, other installed candidates and development fallback. Preserve explicit launch overrides, valid stable hook generation, normal source/authority recovery and the 120-second deadline. An isolated headed run must assert that its actual authority daemon PID executes the checkout companion before measuring ten deliveries. Retain helper stderr and final isolated prefs on failure so fixture input failures are distinguishable from window timeouts.

### Issue #6933: Codex model cache and weekly comparison (2026-11-09)

Implementation and acceptance owner: Issue #6933 (AC-1 through AC-5). For Codex, this amendment supersedes historical fixed-catalog and automatic replacement requirements. Launch Wizard and Agents settings use visibility:list rows from the local Codex models_cache.json in priority order with display_name labels. Missing, unreadable or malformed cache falls back to the bundled 2026-11-09 snapshot, including gpt-6.1-terra and excluding gpt-5.5. Preserve a saved unavailable model and show its status before launch; never substitute another model automatically. On the existing background project tick, compare the effective catalog against the snapshot and all saved profile tiers after at least seven days. Publish one PM Report for each distinct difference; publish nothing for no difference and do not republish an already reported difference. Include added, removed, reordered and saved-unavailable models; hidden rows are never offered.

Non-goals: provider launch permissions, automatic provider changes, catalog network fetching, and other providers' model policies. Validate cache parsing/fallback, both picker projections, saved-value preservation, seven-day scheduling and durable report deduplication. Real headed Chromium must cover both Operator themes, actual checkout data, and zero console/page errors.

### Issue #7030: explicit Codex speed selection

Acceptance owner: Issue #7030 AC-1 through AC-7, including the PM correction to AC-3 (comment 6784445403). Explicit Codex Off / Fast / Ultrafast selections supersede earlier blanket omission of service_tier. Existing legacy boolean settings retain effective Off for Codex, without changing launch arguments. Claude retains its own Fast boolean and never displays Ultrafast. Save and restore speed alongside agent model and reasoning in Agent Settings and Monitor / PM profiles, and restore those defaults in Launch Wizard. Preserve provider error reasons when a plan, workspace or model rejects Ultrafast. Use official Codex configuration evidence, never infer a CLI value solely from API docs.

Non-goals: entitlement probing, paid inference during tests, automatic provider/model replacement, Hermes behavior changes (Issue #7025 owns Hermes). Existing permissions and runtime authority remain untouched.

### Issue #3706: Grok autonomous launch and exact PM delivery

The native Grok interactive positional prompt is the initial-task transport: preserve it as one argument, including the file-backed task transport, without racing PTY input readiness. Persist and install the Grok Session through the shared launch path. Admit a live Grok Agent pane to authenticated PM delivery only with the existing exact Session/window/runtime identity and accepted native-turn receipt acknowledgement; do not weaken caller, project, status, or receipt checks. Existing bounded startup monitoring must expose failure and release the slot if no task activity starts.

Acceptance owner: Issue #3706 AC-1 through AC-5. Add focused regression evidence for Grok Monitor launch, task exactly once, initial response, and PM reachability. The approved native CLI argv contract replaces delayed terminal typing; no new readiness timer is needed. Preserve FR-220: do not auto-grant folder trust or add --trust. Generic idle/quota policy and frontend presentation remain outside this repair.

#### Issue #3706: Grok delivery safety review

Grok UserPromptSubmit is a pre-acceptance event: a later user hook can still block the turn. Its PM delivery receipt must remain unverified until an exact native sessionId + promptId normal turn Stop event confirms the same protected prompt. Missing identity and unrelated turns must fail closed; keep same-operation late acknowledgement/readback. Store only opaque correlation identifiers in the existing receipt ledger, without changing other providers or auto-granting trust.

Before every Grok PM physical body/submit/recovery write, require positive evidence that the parsed terminal surface is the ordinary composer. A permission card or unknown input-owning surface must refuse with a diagnostic and no approval keystroke. Ordinary user input/recovery remains available. Add normal-composer acceptance and no-write permission-card tests, including a card that appears between body and Enter.

#### Issue #3706 accepted startup and real native hook evidence

FR-3706-STARTUP: A Grok UserPromptSubmit observation must not disarm the original bounded startup watchdog, because a subsequent hook can reject the initial task. Only exact-session PreToolUse/PostToolUse or a normal turn Stop carrying a nonempty native prompt ID proves startup progress. A session-end Stop without that ID is not turn acceptance. Preserve the single existing timer, exact-generation retirement, durable actionable timeout, queue recovery, and other providers' progress semantics.

FR-3706-NATIVE-WIRE: Pinned Grok emits promptId on UserPromptSubmit and normal turn Stop, but not on PreToolUse or session-end Stop. Keep one optional opaque native prompt ID in the existing internal runtime event to distinguish completion; omit it from public browser events. Use the existing receipt ledger to verify PM delivery only at matching normal Stop. A valid tool-running turn may remain Unconfirmed within the bounded PM call and become Verified on a later exact Stop; same-operation readback is authoritative. Never infer an exact ACK from a tool event lacking correlation identity.

Acceptance scenarios for existing Issue #3706 AC-1/3/4/5: SessionStart followed by pre-submit observation and a later blocking hook retains the startup deadline, which produces the existing bounded visible failure and frees/requeues its exact slot. Real accepted tool work and a model-only normal Stop cancel startup monitoring. Session-end Stop without promptId does not. Actual native PreToolUse without promptId leaves the PM receipt unverified; later matching normal Stop verifies it. A blocked or unrelated prompt never verifies the protected operation. Trust automation, one-line PM input, composer ownership guards, and unrelated providers remain unchanged.

### Issue #6474: Windows opaque cmd path spelling parity

Implementation and acceptance owner: Issue #6474 (AC-1 through AC-5). This is a narrow implementation gap in FR-125 through FR-128 / SC-031 and SC-032. The historical SPEC-1924 reference above is not used as ownership evidence: that Issue currently describes notifications/error-bus work.

For the same short drive-path .cmd executable, ordinary bare/absolute, Unicode ordinary absolute, verbatim cwd, verbatim absolute command, and verbatim PATH-head spellings must reach the same canonical executable with the same version argv and effective environment. Normalize the selected script path at the shared cmd expression boundary using the existing child-process path utility. Health and actual ConPTY launch must consume that shared repair, without caller-specific shim parsing. Preserve installed/latest behavior, environment overlay/removal/key semantics, native/placeholder safety and actionable missing-target diagnostics.

Non-goals: public API changes, installation or timeout policy, permissions, global environment mutation, new UNC/long-path guarantees, and unrelated parent tasks. Parent closure/acceptance and existing historical task states remain unchanged. The child owns a separate Ready PR, required CI and configured-base delivery.

#### Issue #6474 配信結果（サチコ、2026-11-13）

分類: gwt 共有 Windows process resolver の IMPLEMENTATION-GAP。build_cmd_command_expression の command token に既存 normalize_windows_child_process_path を適用する最小修復を配信した。argv・env・ComSpec/PE/placeholder の安全性と Posix 経路、public API、timeout、インストール、権限は維持。caller ごとの shim parsing は追加していない。

配送: Ready/auto-merge PR #7177 https://github.com/akiojin/gwt/pull/7177 は 2026-11-13T05:37:32Z に develop へ MERGED。最終 PR head=23ad0ed3813895002ecad9e690037064edc4acb2、merge commit/origin/develop=e9d58925cc2700bf6b9992e6b9171f1f71840c45。fetch 後に 23ad・製品検証head 56d4f9cf3eb67e0db051290785216ac48d7ceb6b・peer source e48802a13df65ea93e4a88aed6be1674967cbeb6 の origin/develop 包含を merge-base --is-ancestor で確認。resolver、adapter regression、Rust/Python probe の4ファイルは検証sourceと一致。未配信commitを受入達成の根拠にしていない。

AC-1/3 実測: 同じ現fixture、--version argv、同じ物理 .cmd 実体/Unicode hardlinkとcanonical resolved identityを用い、baseline 36248cbf10fe6d4acfbc0dc7150b6122627f8d92 を archive から再ビルド。通常bare/absolute・Unicode absolute・verbatim cwdは成功、verbatim command/PATHのみhealth exit1/ConPTY失敗のREDを再現（report SHA-256 8ea9aa1f6789b376499f009762a87597770cce3ceda13c8dc3e079689ac4c033）。現製品sourceは6条件すべてhealth exit0/ConPTY成功、欠損targetの既存診断も保持（local GREEN report SHA-256 e055c71cf3bfd37ac7a5b23ea6e2f4cf52e100d8cf423212ed3b3bb2eba0b06b）。本番 installed-runner health と既存 ConPTY launch consumer が同じ修復を使用し、FR-125〜128/SC-031/032 の既存契約を保持した。ConPTY fixtureの起動時DSR応答不足も実Windows watchdog REDで特定し、既存terminal契約に合わせて修復。

AC-2/4 正式検証: 製品head56dで derive:true の verify.plan → pushed sourceのfresh verify.run vrr-7a2bc58bfeb24d78a6e19d9c9394da70 が10/10 PASS、plan_covered=true。nextestはresolver/adapter/hygiene51、portable1、agent PATH overlay/removal/key semantics・Bun placeholder正常/拒否・installed runner保持5、CI contracts13の計70件PASS。workspace Clippy、fmt、standalone rustfmt、実probe、gwtd復旧buildもPASS。最終head23adとの差はWork PR関連付け1行のみで canonical bookkeeping_or_base_sync / local_verification_fresh=true。独立再レビューは23adを対象に実施し残指摘ゼロ、保存8streamおよびsource/input/rlib/binary hashesの一致を確認。

同じ最終head23adのWindows CIでもcompile-only=false、6条件health/ConPTY GREENと欠損診断PASSを実測。artifact https://github.com/akiojin/gwt/actions/runs/43369843791/artifacts/14011664765 のgreen.json SHA-256=60c3d963fc8ef6d1e23db83ed535393b1c50db317364cc40c54d98efa6c57376。source/consumer/input/Cargo.lock hashesはlocal実測と一致。必須13チェック全成功（PR全体43success/0failure）。non-Windows回帰もrequired Test (Rust)で成功。durable provenance: https://github.com/akiojin/gwt/issues/6474#issuecomment-6844637228 。

Coverage: 対象SHA23ad0ed3813895002ecad9e690037064edc4acb2、outer shell除外後、gate gwt-core+gwt 433609/469457=92.36%（閾値90%）、その他domain crates 66983/72108=92.89%（閾値80%）、両gate PASS。集約job https://github.com/akiojin/gwt/actions/runs/43369843768/job/131707155179 。workspace全体の一律90%判定ではない。

AC-5: このIssue専用blockへ実装・実測・develop配送結果を反映し、spec/plan/tasksごとにcanonical read→edit→readbackで保存一致を確認する。既存親契約・受入条件・他Issueの内容/checkboxは保持。T6474-3のdevelop配送部分は完了したが、別producerが同じ行へ追記した origin/main の未実証部分を誤って完了にしないため、その行は未チェックを維持する。現owner AC-4のconfigured-baseと今回の明示配送先はdevelopであり、main release操作は今回の範囲に追加しない。

User Verification Result: n/a (autonomous)
Agent Visual Check: n/a (no UI surface)。変更対象はnative process/health/ConPTYであり、GUI描画は変更していない。

#### Issue #6474 main 配送確認（姫野 大樹、2026-11-13）

Release PR #7182 (https://github.com/akiojin/gwt/pull/7182) が main に MERGED。fetch 後の origin/main=c2d8f88182ec5df772c73226fa18f19daa6f5b38 に最終検証head23ad0ed3813895002ecad9e690037064edc4acb2・修復e48802a13・ConPTY検証修復68e2daef7の包含を確認。resolver/adapter/Rust・Python probeの4ファイルは23adとmainで差分0。Windows全6条件と欠損診断、source/input/binary provenance、独立レビュー、必須13チェックの対象sourceはmainへ配信済みであり、未配信commitだけをAC根拠にしていない。

PR #7177は43 success / 0 failureでdevelopへ、Release PR #7182もCI SUCCESSでmainへ配送。Windows report SHA-256=60c3d963fc8ef6d1e23db83ed535393b1c50db317364cc40c54d98efa6c57376。coverage対象23ad、outer shell除外後、gwt-core+gwt433609/469457=92.36%（閾値90%）、その他domain66983/72108=92.89%（閾値80%）。main未確認として残していたT6474-3も完了。この追記と当該checkbox以外の親契約・受入条件・他Issueの履歴は保持する。

### Issue #7183: Grok startup diagnostics

Preserve the native initial-task transport and accepted-hook startup contract from Issue #3706. Diagnose observed prompt rejection, authentication/confirmation waits and unsubmitted task composers separately. A normal Terms/Privacy banner is not a confirmation prompt. Missing authenticated hooks do not prove that the initial task was never delivered; report the observed startup screen without claiming delivery success. Do not grant trust outside the approved exception below, send approval keystrokes or relax accepted-work evidence.

- AC-7183-1: The installed Grok receives the initial task without startup timeout; preserve real Issue launch evidence, not just a fixture.

- AC-7183-2: Regression tests prove actionable startup diagnostics without misclassifying ordinary banners or changing other providers.

#### Approved managed-worktree trust (2026-11-13, Issue #7183; historical, superseded by 18:14Z ruling)

The user-approved exception permits Grok's official `--trust` only for the actual gwt-managed worktree of an Issues Host launch. Reconcile the owner, project, branch and resolved cwd with Git's authoritative worktree inventory before adding the flag. Do not trust arbitrary directories, the main checkout, the user home, review checkouts or Docker paths through this exception. Do not disable folder trust globally or synthesize approval keystrokes. Preserve accepted-hook startup evidence and the existing diagnostics. Log the exact granted cwd; verify the real CLI's persisted trust scope and initial task acceptance within 180 seconds.

#### Issue #7183 live trust scope investigation (2026-11-14, Suzuki Kazuto; historical scope blocker resolved)

The approved exception remains cwd-only. It cannot be implemented with the installed Grok 1.0.77 (50ca579fa996) native --trust: the real CLI wrote the originating main checkout into trusted_folders.toml when launched in a linked gwt worktree. The real Monitor pipeline reached accepted native work, a response and a cleared startup watch, but the final exact-trust-scope assertion failed after 10.61 seconds. This does not satisfy AC-7183-1.

Official source at https://github.com/xai-org/grok-build/blob/2bdd1d6a6369de0e8c68132ea4539e9abd9e14a8/crates/codegen/xai-grok-permission-rules/src/trust.rs confirms that git_derived_workspace_key discovers the common Git directory and returns the main workdir for linked worktrees. Consumers also resolve workspace_key before trust lookup; writing a child-only entry does not make that entry apply. The CLI --trust option is boolean and folder_trust config is only on/off. No supported cwd-only grant was found.

The prototype was reverted before delivery; no production trust change is retained. The only test-created trust entry was deleted after checking it was the whole newly created store. No real gwt repository/home-wide grant was made. The rejected local patch has SHA256 fd049b4560f0c45146d9e4010e1917bc2f210bc910c611e8daf844df6ba81328. Further work requires an explicit scope decision allowing the shared main-repository trust key, or an upstream Grok mechanism for cwd-only trust. Never replace this boundary with approval keystrokes or global trust disabling. AC-1/AC-2 and main delivery remain uncompleted.

#### Issue #7183 delivery correction (2026-11-14)

The final explicit ancestor and file comparison corrected the earlier delivery assumption: origin/main=71c118866ee82eb4aa8337b1cf3e78ee68716ece (Release PR #7194) already contains diagnostic merge 10d737a2986bc99b1d632c2f84aef147df7dd4ea. project_runtime/monitor.rs and app_runtime/tests/issue_monitor_claim_tests.rs are byte-identical between that main and the restored source. Fresh verify.run vrr-b436344049e14b3eaa9cb631b33c049b passed the 3 diagnostic and 12 Grok regression tests plus format/build checks. AC-7183-2 / owner AC-2 is therefore delivered and satisfied. Earlier statements that diagnostic source was absent from main are superseded. Only AC-1 (a supported, explicitly authorized effective trust scope and real Issue startup acceptance) remains blocked. Work audit commit 8c319ca75f is not acceptance evidence.

#### Issue #7183 revised approval: repository-level trust (2026-11-13T18:14Z)

The user now authorizes repository-level Grok folder trust while using gwt, including the main checkout and all linked worktrees sharing Grok's native repository key. This supersedes the earlier cwd-only restriction and resolves its scope blocker. Apply the official --trust only in gwt's Grok launch path for the launched Git repository. Do not change manual Grok defaults, disable folder trust globally, or grant unrelated repositories. Log the resolved repository key and record it in Work evidence. Preserve native task transport and accepted-hook startup semantics. Acceptance requires a real Grok launch through the Issues pipeline with the initial task accepted inside 180 seconds and the correct repository-level trust key. AC-2 remains delivered on origin/main; complete AC-1 only with the newly approved scope and delivery evidence.

#### Issue #7183 repository-trust persistence clarification

Only gwt Host Grok launches add the official flag. The native repository grant is persisted in trusted_folders.toml and therefore also applies to later manual launches using that same store and repository key. Global CLI defaults and grants for unrelated repositories are unchanged. Trust lookup and the actual provider process use the same effective launch cwd, including when working_dir is omitted. Real smoke tests remove only their own temporary repository grant on success or unwinding, under Grok-compatible locking and atomic replacement.

#### Issue #7183 final develop delivery (2026-11-13T20:25Z)

The follow-up is delivered to develop by PR #7235, merged at 2026-11-13T20:24:40Z, merge SHA 20c0dc9a58958e8d7fc34c475bcd549cdea4582d. Fetch confirmed product head 366fa79753cdf8d287113a5982cce7b6f7796a8a is an ancestor of origin/develop. Canonical record vrr-068965c9bf0b46848ebaf7b9495ed643 passed 11 commands and 33 tests, including the full 12-test home-isolation contract added after CI identified two unpinned cleanup fixtures. Real Grok 1.0.77 accepted the initial task in 11.95195 seconds, emitted accepted native work and its response, and cleared the startup watch. The native key /private/var/folders/kr/t50vx92575l2vdrvh_7hyd080000gn/T/gwt-verify-M83qpv/.tmpUAInUh/grok-live-initial-task/repo was confirmed absent after the test cleanup. Final PR CI: 43 success, 0 failure, 4 skipped; no unresolved review threads. Coverage for head 366fa79753cdf8d287113a5982cce7b6f7796a8a, after outer-shell exclusions: gwt-core + gwt 435691/471758 = 92.35% (threshold 90%); other domain crates 66997/72123 = 92.89% (threshold 80%). Both gates passed; log https://github.com/akiojin/gwt/actions/runs/43496999550/job/132138953311. User Verification Result: n/a (autonomous). Agent Visual Check: n/a (no UI surface).

Issue #7183 configured-base acceptance reconciliation (2026-11-14, Momoka Watanabe): The current execution explicitly evaluates acceptance against origin/develop. At fetched HEAD/base 3e67d5b15187cc3dab7d4d00b6de3e0e2629fca8, PR #7188, PR #7229 and PR #7235 are merged and final product head 366fa79753cdf8d287113a5982cce7b6f7796a8a is contained. No undelivered source remains. Direct comparison confirms the Grok trust, startup diagnostics and live-test implementations are unchanged from the delivered verification source. PR #7235 preserves canonical vrr-068965c9bf0b46848ebaf7b9495ed643: 11 commands / 33 tests PASS, real Grok 1.0.77 initial task accepted in 11.95195 seconds with native accepted work, response, startup-watch removal and temporary trust-grant cleanup. Required CI passed. AC-7183-1 / owner AC-1 and AC-7183-2 / owner AC-2 are satisfied on the configured base. The earlier main-release wait is superseded for this owner by the current explicit develop acceptance instruction; no new release, trust grant, source implementation or duplicate PR is needed. Historical cwd-only alternatives remain superseded. Close the proven delivered owner and settle this non-producing generation through execution.no_action. This reconciliation reuses delivered evidence and does not claim a new live smoke or coverage measurement. User Verification Result: n/a (autonomous). Agent Visual Check: n/a (no UI surface).

### Issue #7496: Shell PATH guidance after agent installation

- AC-7496-1: Common install results provide the actual directory and shell setup/version-check instructions even when gwt detects the binary successfully.

- AC-7496-2: Focused maintenance regressions and isolated headed Chromium dark/light verify the result is visible with zero console/page errors.

- AC-7496-3: Fresh canonical verification passes and the source is merged into main; work-branch commits alone do not satisfy delivery.

## 機能要件

原典の節ごとに、FR の ID を持つ項目を原文どおり置く。ID は原典のものを保持する。

### Functional Requirements

- **FR-001**: Built-in agent identity, detection, version-cache keys, and Launch Wizard options must include OpenCode, OpenClaw, and Hermes Agent alongside Claude Code, Codex, Gemini, and GitHub Copilot.（2026-12-25 のオーナー決定で廃止：Hermes Agent、OpenClaw、OpenCode を対応ツールから外した。後継は specs/core/tools-and-accounts.md の FR-055）

- **FR-002**: OpenCode launch must scope its config to the active worktree via a gwt-managed OpenCode config directory and install a project-local plugin bridge for provider-native hook events.（2026-12-25 のオーナー決定で廃止：Hermes Agent、OpenClaw、OpenCode を対応ツールから外した。後継は specs/core/tools-and-accounts.md の FR-055）

- **FR-003**: OpenClaw launch must use local TUI mode, scope config to the active worktree through the gwt-managed OpenClaw config path, and load a gwt-managed plugin bridge from that config.（2026-12-25 のオーナー決定で廃止：Hermes Agent、OpenClaw、OpenCode を対応ツールから外した。後継は specs/core/tools-and-accounts.md の FR-055）

- **FR-004**: Hermes Agent launch must scope HERMES_HOME to the active worktree, accept managed shell hooks non-interactively, and route Hermes shell-hook payloads through the canonical gwt provider-event adapter.（2026-12-25 のオーナー決定で廃止：Hermes Agent、OpenClaw、OpenCode を対応ツールから外した。後継は specs/core/tools-and-accounts.md の FR-055）

- **FR-005**: The provider-event hook adapter must normalize OpenCode, OpenClaw, and Hermes Agent native hook event names into the existing canonical gwt events without duplicating runtime-state, workflow-policy, Board reminder, or skill stop-check logic.

### 2026-04-15 Frontend Migration Note

#### Functional Requirements

- FR-067: Add-from-preset frontend events MUST use `preset_id` plus an opaque payload object so preset-specific input structs are not part of the transport variant.

- FR-068: Built-in preset catalog, payload parsing, validation, and seed construction MUST be owned by the preset module rather than by one service wrapper per preset.

- FR-069: The custom-agent service MUST persist seeded agents through one generic add-from-preset function while preserving duplicate-id checks, redaction on wire responses, and existing TOML compatibility.

- FR-070: The existing Claude Code OpenAI-compatible preset MUST remain behaviorally identical after the dispatch-table refactor, subject to the current launch-env contract above.

#### Functional Requirements (additional)

- **FR-083**: The agent management domain MUST define a canonical `WindowState` enum with exactly four variants: `Running`, `Waiting`, `Stopped`, `Error`. Every agent launch consumer (workspace UI, Branches tab, Board) MUST use this enum as the single source of truth for a window's activity state. `Idle`, `Starting`, and `Ready` are NOT separate states -- they are absorbed into `Running`.

- **FR-084**: The Hook runtime-state mapping MUST be exactly: `SessionStart`, `UserPromptSubmit`, `PreToolUse`, `PostToolUse` -> `Running`; `Stop` -> `Waiting`. No Hook event maps directly to `Stopped` or `Error`. The mapping is applied inside `crates/gwt/src/cli/hook/runtime_state.rs::status_for_event()` and MUST remain JSON-compatible with the Branches tab poll against `GWT_SESSION_RUNTIME_PATH` (SPEC-2022).

- **FR-085**: The composed state rule MUST be: (1) if the PTY status is `Stopped` or `Error`, that PTY status wins regardless of hook history; (2) if the PTY is alive, the window has an agent preset, and at least one hook event has been received for this window, the hook-derived state (`Running` / `Waiting`) wins; (3) if the PTY is alive, the window has an agent preset, and no hook event has been received, fall back to `Running`; (4) if the window is a non-agent preset (shell, etc.), always use the PTY-derived state and never emit `Waiting`.

- **FR-086**: Auto-close on clean exit MUST remain the current behavior. An agent window whose PTY exits with code 0 AND has an active agent session entry MUST be scheduled for auto-close via the existing `should_auto_close_agent_window` helper. As a consequence, `Stopped` MUST NOT be emitted for agent windows to downstream consumers. `Error` (non-zero exit) MUST be emitted and the window MUST remain visible for the user to inspect.（一部置き換え、2026-12-27 に明記：自動で閉じるのは、応答を終えた後の正常終了だけにする。作業の途中で正常終了した担当は、Interrupted として窓を残す。正本は specs/core/agent-interruption-lifecycle.md の FR-075）

- **FR-087**: The WindowState propagation path from hook receipt to UI broadcast MUST reuse the existing `daemon_runtime::emit_live_event` / `GWT_HOOK_FORWARD_URL_ENV` transport defined by SPEC-2022. The gwt backend MUST consume the forwarded `RuntimeHookEvent`, recompute the composed WindowState via FR-085, and broadcast the single resulting value through the existing WebSocket `BackendEvent` surface (new `WindowState` variant plus the existing `TerminalStatus` payload) so any UI consumer (Canvas workspace, Branches tab, Board) receives one coherent state value without implementing its own composition logic.

- **FR-088**: Every GUI launch entrypoint that renders agent candidates MUST hydrate the list from the built-in agent registry plus every valid `CustomCodingAgent` stored in `~/.gwt/config.toml`. Built-ins remain first; custom agents are appended afterward and render `display_name` before falling back to `id`.

- **FR-089**: Custom agents whose runner cannot currently be resolved MUST remain visible in the candidate list, render as unavailable with the gray custom-agent color, and be rejected before launch submission instead of being silently filtered out.

- **FR-090**: Quick Start restoration, persisted-session relaunch, and launch-config reconstruction MUST preserve `AgentId::Custom(<id>)` and re-resolve the current config-backed custom definition so `command/path/bunx`, default args, mode args, skip-permissions args, env, and display name match the latest stored custom agent configuration.

- **FR-091**: On Host runtime, the `Claude Code (OpenAI-compat backend)` custom-agent path MUST reuse the existing package-runner fallback contract even though it launches as `AgentId::Custom(_)`. gwt MUST derive the effective package spec from the finalized `bunx` / `npx` argv, probe `bunx <package> --version`, and when that probe fails switch the spawned process to `npx --yes <package>` without mutating the saved custom-agent config in `~/.gwt/config.toml`.

- **FR-092**: When FR-091 host fallback triggers, persisted session metadata (`launch_command`, `launch_args`) and any launch-detail UI derived from it MUST record the actual fallback runner/argv (`npx --yes ...`) rather than the pre-fallback `bunx ...` attempt.

#### Functional Requirements (additional)

- **FR-093**: Codex launch argv produced by `AgentLaunchBuilder::build` MUST
  include `--enable goals` for every Codex session mode (`Normal`, `Continue`,
  and `Resume`). This enables the upstream Codex `/goal` command, whose feature
  flag remains disabled by default in Codex 0.128.0.

- **FR-094**: The `/goal` enablement flag MUST be scoped to built-in Codex
  launches only. It MUST NOT be added to Claude Code, Gemini, OpenCode,
  Copilot, or `AgentId::Custom(_)` launch argv.

- **FR-095**: `--enable goals` MUST NOT be part of the agent-neutral
  `canonical_launch_args` contract. Preset spawn and legacy session migration
  continue to depend on `canonical_launch_args` only for default args that are
  safe across Codex invocation modes and independent of experimental feature
  toggles.

#### US-15 Follow-up: Aggregate agent surfaces show WindowState runtime labels (P1)

- **FR-096**: Aggregate agent surfaces MUST treat `WorkspaceStatusCategory`
  as coordination state only. They MUST derive visible runtime labels from
  the canonical `WindowState` for the agent window and fall back to workspace
  category labels only when no live window status is available.

- **FR-097**: Launch Wizard live-session views MUST expose the composed
  runtime status as wire data using the same lowercase `WindowState` spelling
  as workspace window payloads (`running`, `waiting`, `stopped`, `error`).

### 2026-05-18 Amendment: External Agent vs Backend Override 概念分離

#### Functional Requirements (additional)

- **FR-098**: A new TOML section family `[builtinAgents.<agent>.backends.<id>]`
  MUST be introduced. The `<agent>` key MUST be a stable identifier matching
  the built-in agent registry (`claudeCode`, `codex` in this amendment;
  extensible to other built-ins). Common fields `id`, `displayName`,
  `baseUrl`, `apiKey`, `model` MUST be honored by every supporting built-in.
  Optional extension fields are scoped to the owning built-in and MUST be
  ignored by other built-ins.

- **FR-099**: Settings UI MUST expose two distinct surfaces: `Custom Agents`
  for `[tools.customCodingAgents.*]` and `Agent Backends` for
  `[builtinAgents.*.backends.*]`. The Agent Backends surface MUST be
  grouped per built-in agent and MUST present an explicit
  `Default <Provider>` row that maps to "no env override".

- **FR-100**: Launch Wizard MUST add a Backend selection step immediately
  after a built-in agent that supports backend override is selected. The
  step MUST list the agent's `Default <Provider>` row plus every saved
  backend under `[builtinAgents.<agent>.backends.*]`. Selecting `Default`
  MUST inject no backend-override env vars. Selecting a saved backend MUST
  inject the corresponding env vars at spawn time. Built-in agents that do
  not have backend override support (Gemini, OpenCode, OpenClaw, Hermes,
  Copilot in this amendment) MUST skip this step.

- **FR-101**: gwt startup MUST run an idempotent silent migration of
  legacy backend-override rows. The scan MUST detect every
  `[tools.customCodingAgents.<id>]` whose `command` equals
  `@anthropic-ai/claude-code@latest` AND whose env contains
  `ANTHROPIC_BASE_URL`. Each detected row MUST be moved to
  `[builtinAgents.claudeCode.backends.<id>]` (preserving the original id;
  disambiguating with `-N` suffix on collision) and removed from
  `customCodingAgents`. The migration MUST be safe to run repeatedly and
  MUST NOT emit user-visible UI notifications when no legacy rows are
  present.

- **FR-102**: Persisted session schema MUST gain an optional `backend_id`
  field. Relaunch MUST treat `AgentId::Custom("<id>")` references whose
  id matches a migrated backend as `(AgentId::ClaudeCode,
  backend_id="<id>")`. When the referenced `backend_id` has been deleted
  from config, relaunch MUST fall back to the agent's default backend
  (no env override) and emit a non-blocking notice; it MUST NOT block
  the relaunch.

- **FR-103**: Codex backend override env mapping MUST be confirmed against
  the current Codex CLI release before implementation. The implementation
  MUST cover `OPENAI_BASE_URL` and `OPENAI_API_KEY` at minimum, plus any
  model-selection env vars the Codex CLI requires to honor a non-OpenAI
  upstream while keeping `--enable goals` (FR-093) functional.

#### Reworded Requirements

- **FR-088 (reworded)**: Every GUI launch entrypoint that renders agent
  candidates MUST hydrate the candidate list from two distinct sources:
  (1) the built-in agent registry (including, for built-ins that support
  backend override, each saved backend rendered as a sub-option), and
  (2) every valid External Agent stored under
  `[tools.customCodingAgents.*]` in `~/.gwt/config.toml`. Built-ins MUST
  remain first; External Agents MUST be appended afterward and render
  `display_name` before falling back to `id`. Backend Override entries
  MUST NOT appear in the External Agent list.

- **FR-090 (reworded)**: Quick Start restoration, persisted-session
  relaunch, and launch-config reconstruction MUST preserve the pair
  `(AgentId, Option<backend_id>)` and re-resolve the current
  config-backed definitions at relaunch time. For External Agents
  (`AgentId::Custom(<id>)`), gwt MUST re-resolve `command/path/bunx`,
  default args, mode args, skip-permissions args, env, and display name
  from `[tools.customCodingAgents.<id>]`. For built-in agents with a
  backend, gwt MUST re-resolve the backend profile from
  `[builtinAgents.<agent>.backends.<backend_id>]` and inject its env at
  spawn time.

#### Superseded Requirements

- **FR-091 (superseded by FR-098 + FR-100 + FR-103)**: The host package-runner
  fallback for the legacy `Claude Code (OpenAI-compat backend)` custom-agent
  path is no longer needed once Backend Override is a built-in attribute. On
  Host runtime, Claude Code launches -- with or without a saved backend
  profile -- MUST go through the regular built-in Claude Code package-runner
  fallback path. Existing tests pinning FR-091's `AgentId::Custom(_)` special
  case MUST be migrated to assert the new built-in path.

- **FR-092 (reworded under FR-091 supersession)**: When the regular Claude
  Code package-runner fallback triggers (whether the launch uses
  `Default Anthropic` or a saved backend), persisted session metadata
  (`launch_command`, `launch_args`) MUST record the actual fallback runner
  argv (`npx --yes ...`) rather than the pre-fallback `bunx ...` attempt.

### 2026-05-20 Follow-up: Gemini CLI package and model snapshot

#### Functional Requirements (additional)

- **FR-104**: The built-in Gemini descriptor MUST use `@google/gemini-cli` as
  its npm package name. No gwt-owned Gemini path may reference
  `@anthropic-ai/gemini-cli`.

- **FR-105**: Gemini `latest` and explicit-version package-runner resolution
  MUST derive from the descriptor package name, so Host and Docker launch
  paths use the same official package.

- **FR-106**: Launch Wizard Gemini model options MUST keep the gwt-specific
  `Default (Auto)` row for no explicit model override, followed by the current
  Gemini CLI picker snapshot in the order listed in US-18.

### 2026-05-28 Amendment: Windows npm `_npx` cache self-repair

- **FR-107**: On Windows Host runtime, npm package-runner fallback must inspect failed `npx --yes <package>@<version> --version` probes for the broken `_npx` cache signature before spawning the agent process.

- **FR-108**: Repair is allowed only when the resolved target is under `%LOCALAPPDATA%\npm-cache\_npx\<hash>`, the expected package binary is missing, and a sibling `<binary>.old.<digits>` file exists. Paths outside that `_npx` root must never be removed.

- **FR-109**: Repair deletes only the specific `_npx\<hash>` ephemeral install directory, then re-runs the same `npx --yes <package>@<version> --version` probe once. It must not run `npm cache clean --force`, reinstall global packages, or stop unrelated running processes.

- **FR-110**: If the repair re-probe succeeds, gwt proceeds with the original agent launch using the `npx --yes <package>@<version>` fallback argv and records that actual argv in session metadata.

- **FR-111**: If repair is not applicable or the re-probe still fails, gwt must fail before spawning the agent process with an actionable launch error that includes the affected `_npx` path when known and a manual recovery hint.

- **FR-112**: Repair progress and failures must be visible through LaunchProgress and agent process-console diagnostics, using English user-facing messages.

### 2026-06-10 Amendment: Windows `npx` probe timeout should not block terminal launch

- **FR-113**: On Windows Host runtime, if the fallback `npx --yes <package>@<version> --version` probe times out without producing the verified broken `_npx` missing-binary signature, gwt MUST treat the probe as inconclusive and continue to spawn the agent through the `npx --yes <package>@<version>` fallback argv.

- **FR-114**: Timeout-tolerant fallback MUST preserve the FR-107..FR-112 repair path: if captured probe output identifies the verified broken `_npx` cache signature, gwt MUST repair/re-probe before spawning; repair failure or failed repair re-probe remains a pre-spawn launch error.

- **FR-115**: Non-timeout `npx` probe failures that do not match the broken `_npx` signature MUST remain actionable pre-spawn launch errors so registry, permission, and executable-resolution failures are not hidden behind a later agent spawn.

- **FR-116**: When gwt continues after an inconclusive timeout, LaunchProgress MUST show a short English diagnostic indicating that the timeout was non-fatal and the terminal launch is continuing.

### 2026-06-19 Amendment: Antigravity CLI Built-in and Gemini Legacy

#### US-19: Launch Antigravity CLI as a native built-in

- **FR-117**: Built-in agent identity, detection, version-cache keys, and Launch Wizard options MUST include `Antigravity CLI` with stable command key `agy`, aliases `antigravity` and `antigravity-cli`, cache key `antigravity`, and no npm package.

- **FR-118**: Antigravity CLI launch MUST map `SessionMode::Continue` to `--continue`, explicit resume id to `--conversation <id>`, explicit model to `--model <model>`, and skip permissions to `--dangerously-skip-permissions`.

- **FR-119**: Launch Wizard MUST NOT expose Antigravity npm version selection or a static model picker in this v1 slice. Dynamic `agy models` integration remains a follow-up because the command requires signed-in state.

- **FR-120**: Gemini CLI MUST remain selectable as `Gemini CLI (legacy)` without changing persisted id, command, npm package, model picker, or versioned launch compatibility.

### 2026-07-10 Amendment: Codex 5.6 Model and Reasoning Slider Snapshot

#### US-20: Select current Codex models with model-specific reasoning (P1)

- **FR-121**: The picker MUST use the fixed, tested 2026-09-05 seven-model
  snapshot and order in US-20, whose first row is the default model. It
  MUST NOT depend on a local model cache, package version, or Host versus
  Docker runtime.

- **FR-122**: Astra, Sol and Terra MUST support `low`, `medium`, `high`,
  `xhigh`, `max`, and `ultra`; Luna MUST support the sequence through
  `max`; the remaining three models MUST support it through `xhigh`.

- **FR-123**: Initial reasoning MUST be `low` for Sol, `high` for Spark,
  and `medium` otherwise (Astra included). After explicit selection, model changes MUST
  preserve supported values and clamp unsupported values to the highest
  supported value. Quick Start and saved-profile restore MUST use the same
  normalization.

- **FR-124**: The launch builder MUST pass `max` and `ultra` as
  `model_reasoning_effort` values without another Ultra-specific flag. No
  new warning, modal, toggle, or settings surface is introduced.

### 2026-09-05 Amendment: Codex Model Snapshot Refresh — gpt-6-astra (#3962)

- **FR-243**: A restored model that the selected agent no longer offers MUST
  fall back to that agent's default model row instead of failing or blocking
  the launch, and the wizard MUST surface a non-blocking, non-error notice
  naming the dropped and the replacement model until the user chooses a model
  explicitly.

### 2026-07-15 更新: #3290 Safe Agent Process Resolution

#### Agent detection と launch の共通 process plan 移行

- **FR-125**: built-in/custom AgentDetector、version detection、launch prepare、package runner、および PTY agent adapter は SPEC-1924 の resolved process plan を使用する。

- **FR-126**: `gwt-agent` と `gwt-terminal` の consumer は Windows shim、Bun metadata、package placeholder の parsing または fallback を再実装しない。

- **FR-127**: 移行は FR-107〜116 の `_npx` repair/timeout、installed/latest、session metadata と実 argv の既存 contract を維持する。

- **FR-128**: detection の resolve failure は agent unavailable と diagnostic に写像し、actual launch failure は actionable pre-spawn error に写像する。非PE targetを OS loader へ渡さない。

### 2026-07-16 Amendment: Unified Agent Recovery v2

#### Functional Requirements

- **FR-129**: gwt MUST create a project-scoped Recovery Record for every recoverable Intake and agent Execution before provider spawn. It MUST persist recovery id, session kind, canonical worktree, launch base ref/OID, launch HEAD OID, provider/model/runtime, launch stage, root role, checkpoint revision, lease, and lifecycle timestamps.

- **FR-130**: Intake materialization MUST preserve both the selected base ref and resolved base OID through Launch Wizard state, LaunchConfig, Session, and Recovery Record. Recovery MUST use the recorded OID even when the remote ref has advanced, and MUST keep a gwt-owned pin while unresolved.

- **FR-131**: Automatic exact recovery MUST require an authoritative binding: a preassigned provider id, structured IPC acknowledgement, verified live provider identity, or a legacy candidate previously confirmed by the user. cwd/time similarity alone MUST remain inferred and manual.

- **FR-132**: Recovery handoff MUST be two-phase. The source remains active/recoverable until replacement PTY spawn, bridge initialization, expected-root verification, provider readiness, and durable handoff commit all succeed.

- **FR-133**: A definitive exact-resume rejection MUST automatically start checkpoint continuation in a new provider root. The record MUST retain source root, target root, checkpoint revision, rejection reason, and linkage. Timeout, auth failure, schema mismatch, and network failure are retryable attention states, not definitive rejection.

- **FR-134**: gwt MUST provide a session-scoped complete-replacement checkpoint update with compare-and-swap revision semantics. Only the root conversation may update it. A later root user turn marks previous semantic coverage stale until a new complete checkpoint is accepted.

- **FR-135**: The checkpoint allowlist MUST include immutable initial prompt, root user inputs, completed root-visible assistant messages/plans, structured user questions and submitted answers, explicit discussion summary, confirmed decisions, open questions, and next action. Raw PTY bytes, streaming reasoning, system/developer text, tool traffic, command output, environment/auth material, and approvals MUST be excluded.

- **FR-136**: Codex Host recovery MUST use a dedicated loopback-only bridge, separate from the public EmbeddedServer. A process-wide listener MAY route bearer-authenticated connections to per-window app-server actors, but token/window isolation, bounded backpressure, and lifecycle cleanup are mandatory.

- **FR-137**: The Codex bridge MUST transparently proxy JSON-RPC while durably observing initialize, thread start/resume/fork root binding, turn start/steer root input, completed visible items, and structured request/response pairs. Root-binding and outbound-input persistence MUST complete before forwarding across the corresponding boundary.

- **FR-138**: Docker and Podman Codex recovery MUST run a mounted-gwtd sidecar inside the selected service container. app-server and remote TUI MUST use container loopback only; Host durability MUST use an attached, versioned, checksummed, idempotent NDJSON control channel with acknowledgement timeout and heartbeat failure detection.

- **FR-139**: Host and container launches MUST resolve one exact Codex runner/version per launch and use it for app-server and TUI. `latest` MUST be resolved and pinned before either starts. Protocol major, runner, user-agent, client version, or required-schema mismatch MUST fail closed.

- **FR-140**: Legacy migration MUST import every discoverable Intake, persisted Session, and recoverable workspace placeholder idempotently. Strong evidence may auto-bind; ambiguous evidence MUST preserve all candidates for confirmation. A legacy Intake without a base record MUST use its current worktree HEAD OID rather than current origin/develop.

- **FR-141**: Startup MUST reconcile/import recoveries before Intake pruning. Cleanup MUST distinguish gwt-managed fingerprints from user changes, and MUST never silently remove a user-dirty worktree.

- **FR-142**: Recovery content MUST live outside ephemeral worktrees under the project-scoped gwt home. Unresolved content has no time-based expiry. Resolve or Discard MUST purge content immediately, retain only a minimal tombstone for 30 days, and MUST NOT delete provider history.

- **FR-143**: Recovery Store writes MUST be crash-consistent on Windows and Unix without delete-then-rename gaps: immutable uniquely named events/snapshots, file sync before publication, valid-generation replay, event-id deduplication, and safe handling of partial temporary files are required.

- **FR-144**: Project-external attachments needed for continuation MUST be copied to a content-addressed, project-scoped attachment store. Recovery metadata MUST not retain arbitrary absolute source paths.

- **FR-145**: Claude Code launches SHOULD preassign an exact session id when supported and persist it before spawn. Provider hooks and native transcript stores remain reconciliation inputs, not the primary durability barrier.

- **FR-146**: Exact startup recovery MUST run serially, newest first, to avoid simultaneous provider selection and UI focus races. Attention-only candidates MAY be discovered in parallel after their source records are durable.

- **FR-147**: Provider readiness MUST be published as one crash-atomic Recovery Store mutation that advances the launch stage to `Ready` and the lifecycle to `Running`. Replay and retry MUST expose either the complete transition or its prior state, never only one side of the readiness transition. Session metadata is a projection of this durable boundary, not its authority.

- **FR-148**: A cold-start recovery whose durable record already reached `Ready` MUST NOT be relaunched merely because the previous process disappeared. Relaunch requires durable supervisor-stop proof for the same Session, a bounded recovery claim, and a project-wide provider-root claim under the current generation. Claim loss, renewal failure, or Ready CAS rejection after spawn MUST stop the new provider and persist an interrupted attention state before another launch is allowed.

- **FR-149**: A source-to-successor decision MUST be durably prepared before target creation. Retry with the same semantic request MUST reuse the prepared target identity; startup MUST repair every one-sided source/target link and complete source resolution only after the successor is durably Ready. Tombstone publication and content purge MUST be independently retryable, and a discarded materialized successor MUST be cancelled before a new target identity is allocated.

- **FR-150**: Recovery replay, migration, provider metadata discovery, tombstone reconciliation, and attachment handling MUST use shared bounded limits for directory entries, files, bytes, and line sizes. Reads MUST be regular-file, no-follow operations with size validation before and during streaming. Provider discovery MAY use bounded identity metadata, filenames, and timestamps, but MUST NOT read or import private message/transcript content. Budget exhaustion or unsafe paths remain explicit attention evidence and MUST NOT create an authoritative binding.

- **FR-151**: Cold-start reconciliation of an Intake that reached `ProcessSpawned` or `ProviderBound` MUST require durable same-Session supervisor-stop proof before exact or checkpoint recovery. `SpawnRequested` without spawn proof MUST remain quarantined in Attention. A classified Attention record MAY gain supervisor-stop proof only through reason-and-generation compare-and-swap; unclassified Attention MUST remain unchanged.

- **FR-152**: A legacy Session whose persisted repository hash is stale MAY be repaired only from a measured canonical project root or its generated Intake target that resolves to the current project identity. A measured different repository MUST be rejected and MUST NOT be imported or recreated.

- **FR-153**: Claude checkpoint authorization MUST be a one-shot, operation-bound, recovery-bound, and Session-bound permit issued only from the official `PreToolUse` hook path. It MUST load the canonical Session/Recovery Store, require the hook Session to match `Session.agent_session_id`, require the current recovery environment to match exactly, and permit an absent recovery environment only for a deterministic `legacy-{session_id}` recovery. The permit MUST be TTL/replay safe and redacted from Debug/audit output. This is a workflow-integrity boundary that trusts official provider hook provenance; protection against a malicious process running as the same OS principal requires provider attestation or a separate OS/sandbox principal and is out of scope.

### 2026-07-17 Completion hardening: lane parity and bounded authorities

- **FR-154**: Durable supervisor-stop proof, interrupted-recovery claims, provider-root exclusion, and startup exact/checkpoint recovery guards MUST apply identically to managed Intake and Execution sessions. Intake-only worktree recreation remains limited to Intake. A natural provider stop keeps manual/startup recovery intent open; an explicit user Stop or Close disables startup window restoration without deleting the recoverable record.

- **FR-155**: A current-format Session that names a recovery but never crossed a durable provider/lifecycle boundary MUST remain Attention and MUST NOT auto-launch from a leftover provider id. Existing managed Recovery Store records remain authoritative. Stale legacy repository hashes MAY be repaired only after canonical current-project or generated-Intake path measurement succeeds.

- **FR-156**: Checkpoint authorization MUST treat one bounded structured root `operation` field as authoritative. Multiple operation fields, payload substrings, and unbounded shell-text inference MUST fail closed; only the documented compatibility comment marker may be accepted. Attachment limits MUST be enforced before temporary staging and again at Recovery Store publication.

- **FR-157**: Generated Docker/Podman recovery bridge artifacts MUST prove gwt ownership before replacement, preserve user compose overrides, and be invoked in deterministic base → user → managed order. Runtime-specific host aliases and the authenticated project+Session agent bridge MUST keep tokens out of argv, URLs, and logs.

### 2026-07-21 Amendment: legacy launch ledger migration and lane parity

#### Additional functional requirements

- **FR-158**: Intake and Execution MUST share one close/restore decision table. Durable explicit Stop or Close disables startup restoration; a known interrupted current Session remains recoverable. Lane-specific code MAY only decide how its worktree is retained or recreated.

- **FR-159**: Legacy aggregate JSON has no durable close event. Every imported logical launch MUST therefore have unknown close state, a non-running status, and startup restoration disabled. It MUST remain discoverable through Quick Start.

- **FR-160**: Migration MUST convert each logical legacy launch into one deterministic per-launch Session ledger record. Start and provider-exit observations MAY be paired only by unambiguous ordered evidence; ambiguous observations MUST remain separate.

- **FR-161**: A legacy provider session id MUST populate the current exact-resume identity and MUST be used when the user resumes from Quick Start. A launch without a provider session id MAY be relaunched from supported launch metadata but MUST NOT claim exact continuity.

- **FR-162**: Import MUST be bounded, no-follow, idempotent, and source-preserving. It MUST NOT overwrite an existing ledger record. A deterministic id collision with different content MUST fail closed for that entry while other valid entries continue.

- **FR-163**: Migration MUST map only launch metadata supported by the current launch contract. Unsupported legacy-only fields MUST be retained only as redacted diagnostics and MUST NOT be injected into provider arguments.

- **FR-164**: Startup MUST load or reconcile Session records before Intake orphan pruning. A current recoverable Intake worktree MUST be protected from prune; a true closed or unowned clean orphan MAY be pruned.

- **FR-165**: Current Session persistence MUST carry the lane and the minimum Intake base identity needed to apply FR-158 and FR-164 after process loss. Legacy records without lane evidence default to Execution unless a bounded canonical Intake path or managed marker proves Intake.

### 2026-07-26 Follow-up: Bounded startup Session writes

#### Functional Requirement

- **FR-166**: Startup Session recovery MUST load, migrate, and classify the latest value under the per-Session lock, then persist only when the normalized Session state differs from the durable bytes. It MUST revalidate lifecycle transition conditions inside that lock, preserve required schema migrations, avoid rewriting current no-op Sessions, and preserve malformed-entry isolation and existing recovery ordering.

### 2026-08-01 Amendment: Windows versioned agent package-runner safety

#### Functional Requirements

- **FR-167**: On Windows Host, targeted launches MUST select `npx.cmd`/npx and
  MUST NOT include bunx as a fallback candidate. The same policy applies to a
  missing or unhealthy installed built-in Codex or Claude Code launch that
  falls back to its official versioned package.

- **FR-168**: A targeted launch MUST fail before provider spawn when npx is
  missing or any required metadata/package health step fails after the one
  permitted repair retry. Diagnostics MUST be actionable and MUST identify the
  failed stage without exposing credentials or full environment values.

- **FR-169**: Targeted launch construction MUST preserve one structured
  command/argument boundary from the selected route through shell wrapping,
  Session persistence, PTY spawn, and the final provider child. Prompt text
  containing whitespace or a hash-prefixed Issue number MUST remain one provider
  argument under direct Windows process creation, PowerShell 7, and cmd.

- **FR-170**: Every reachable built-in versioned Host construction path in the
  canonical 23-route/38-state manifest MUST consume the same package-plan
  boundary. Dormant, backend-only, or unavailable launch senders MUST have
  negative source contracts proving they cannot bypass that boundary.

- **FR-171**: Pre-spawn failure MUST use each route's existing transaction
  rollback and failure projection. It MUST NOT publish provider SessionStart,
  successful delivery, Work Active, Running, semantic Ready, predecessor
  retirement, or migrated Session state. Semantic success requires an
  authenticated SessionStart whose launch nonce, provider identity, and provider
  Session identity match the pending launch; Running/Ready alone is insufficient.

- **FR-172**: Healthy installed direct launches, direct WindowPreset launches,
  unmapped custom Bunx presets, container runner selection, non-Windows
  selection order, unrelated agents, and current SPEC-kind collapse behavior
  MUST retain their existing behavior. Windows `.cmd` candidates MUST remain
  preferred over incompatible bare shims.

- **FR-173**: For requested `latest`, gwt MUST run
  `npm.cmd view <official-package>@latest version --json` with a 15-second
  deadline and accept exactly one valid semantic version. Explicit semantic
  selectors skip this lookup. Missing/unhealthy `installed` fallback resolves
  `latest` by the same rule. Timeout MUST terminate the full process tree.

- **FR-174**: gwt MUST create one runtime-only resolved package plan before the
  package probe. Probe, repair retry, provider spawn, Session persistence, and
  resume/restore MUST use its same exact official-package/version prefix. An
  absolute runner path MUST remain runtime-only and MUST NOT be persisted.

- **FR-175**: Session persistence MUST add optional versioned tool provenance
  containing a schema version, official package, requested selector, resolved
  exact semantic version, runner kind, and resolution reason. Existing
  `tool_version` remains the requested selector for UI/profile compatibility.
  New explicit launches use the requested selector; resume and restore use the
  persisted exact value.

- **FR-176**: Legacy Session migration MUST be lazy and atomic. An exact legacy
  selector maps requested and resolved to that exact version without querying
  `latest`; a legacy `latest` selector resolves on the next launch; healthy
  `installed` remains direct; unhealthy `installed` fallback records requested
  `installed`, the exact resolved version, and its fallback reason. Any failure
  leaves the previous Session bytes unchanged and retryable.

- **FR-177**: Package health MUST run
  `npx.cmd --yes <official-package>@<exact-version> --version` with a 120-second
  deadline. A runner-only version probe is insufficient. A timeout MUST
  terminate the full process tree and fail closed.

- **FR-178**: FR-107 through FR-112 remain authoritative for verified `_npx`
  corruption, limited to deleting exactly one verified hash directory and
  retrying the same exact package probe once. For targeted launches only,
  FR-173 and FR-177 supersede the timeout-continuation behavior in FR-113 and
  FR-116; no targeted timeout may continue to provider spawn. FR-114 and FR-115
  remain compatible with this stricter boundary.

- **FR-179**: The deterministic Windows integration harness MUST use a loopback
  npm registry, the installed `npx.cmd`, real gwt/gwtd binaries, public
  WebSocket routes, ConPTY, materialized provider hooks, and fake packages under
  the official Codex/Claude package names. It MUST prove registry packument and
  tarball access, exact argv/cwd/env/provenance, authenticated SessionStart,
  provider identity, and no bunx tripwire execution.

- **FR-180**: Ordinary CI MUST remain credential-free and shard the exhaustive
  deterministic spawning matrix by provider and selector. Four authenticated
  local pre-PR official-provider smokes (Codex/Claude Code × latest/exact) MUST
  each send a minimal no-tools prompt and then resume the same provider Session.
  Credentials and full secret values MUST never be recorded.

### Phase 76 amendment: Codex Default-mode selection UI

#### Functional Requirements

- **FR-181**: Every gwt-built Codex command MUST consume one canonical,
  entrypoint-independent Default-mode request-user-input override across direct
  presets, managed launches, runtime variants, session modes, Backend Override,
  and current Session runtime reconstruction plus schema-0 Session argument normalization.

- **FR-182**: The override MUST be emitted as the single argument
  `--config=features.default_mode_request_user_input=true`, exactly once. gwt
  MUST NOT use `--enable default_mode_request_user_input` because that form
  fails on Codex versions that do not recognize the feature.

- **FR-183**: gwt MUST NOT edit `~/.codex/config.toml`, add a gwt preference,
  or change generated Backend Override config for this capability. A user-set
  `tools.experimental_request_user_input.enabled=false` MUST remain effective.

- **FR-184**: Codex versions older than 0.106.0 MUST continue to start without
  this capability, and non-Codex agents MUST retain their existing arguments.

- **FR-185**: This amendment MUST NOT change collaboration mode selection,
  gwt-discussion's Plan-mode safety contract, or implement a second selection
  UI in gwt; Codex remains the owner of tool availability and overlay rendering.

### 2026-08-05 Amendment: Versionless Claude Model Rows

#### Functional Requirements

- **FR-186**: The Claude picker MUST use the five versionless rows and order in
  US-28. Claude model and effort display copy MUST NOT contain model version
  numbers. Model generations are owned by Claude Code, and gwt MUST address
  models only through CLI aliases.

- **FR-187**: Claude model rows MUST separate display label from stored
  identifier. Default MUST store no model value. The remaining rows MUST store
  `opus`, `fable`, `sonnet`, and `haiku`.

- **FR-188**: Claude opus-tier and effort-capability gating MUST key off the
  stored identifier instead of a display-label string comparison.

- **FR-189**: Restore paths MUST normalize an unknown stored Claude model value
  to Default. Launch MUST NOT preflight alias validity. An alias unsupported by
  the installed Claude Code version surfaces through the CLI's own error output.
  Reference: `fable` requires Claude Code v2.1.170 or later, Sonnet 5 requires
  v2.1.197, and Opus 5 requires v2.1.219.

### 2026-08-05 Amendment: Exact Relaunch Execution Continuity

#### 2026-09-28 contract precedence and retained audit items

- **FR-194 retained open audit item**: the `mark_auto_resume_source_completed`
  call in `launch.rs` and the Stopped write in `startup.rs` did not show a
  same-id retirement guard in the inspected path. This is a potential difference
  requiring targeted reproduction and ownership assessment; **a reproduced bug
  is not claimed**. FR-194 remains a requirement and is not waived or marked done.

#### Functional Requirements

- **FR-190**: Persisted relaunch MUST carry durable predecessor lineage into
  the current producing-authority coordinator. Active `ReboundCurrent` keeps
  the Session/generation; Completed `SuccessorCreated` keeps the durable Session
  and installs the new Active generation/binding before spawn (owner #4207).

- **FR-191**: Relaunch MUST honor the current coordinator's typed outcomes and
  validation audit. It MUST NOT restore the obsolete blanket prohibition on
  successor creation or continuation audit. Blocked continuation stays refused.

- **FR-192**: Rejected authority MUST NOT issue producing capability. The
  wrapper's `None` outcome permits observation-only launch; fail-closed authority
  validation does not require suppressing all provider spawn. Unbound recovery
  requires the coordinator's authenticated exact-identity checks.

- **FR-193**: Operation authority MUST follow the actual current binding and
  generation. A Completed predecessor's terminal authority MUST NOT be applied
  to its valid Active successor. Observation-only fallback MUST NOT gain
  producing authority or bypass authenticated recovery.

- **FR-194**: Relaunch completion MUST NOT retire or mark Stopped the source
  durable Session when the live relaunch intentionally reuses that same Session
  id.

- **FR-195**: Quick Start and every other persisted Resume/Continue producer MUST
  carry the selected durable gwt Session id as explicit predecessor lineage in
  addition to the provider resume id. The linked owner MUST be derived from the
  durable predecessor and an owner mismatch MUST fail closed; launch code MUST
  NOT infer lineage from provider ids or clone a binding onto a new Session id.

### Phase 79: Resume and Continue Skip Permission Fidelity (#3462)

#### Functional requirements

- **FR-SPF-01**: Session mode MUST NOT suppress an enabled saved Skip Permission
  preference for Normal, Resume, or Continue launches.

- **FR-SPF-02**: Resume and Continue manual setup MUST expose the existing
  editable Skip Permissions toggle and launch summary using the same effective
  value that builds the provider argv.

- **FR-SPF-03**: Every persisted-session route that materializes a new process,
  including legacy unlinked Workspace Resume, MUST copy an enabled saved value
  into `AgentLaunchBuilder` before `build()`.

- **FR-SPF-04**: Built-in and custom-agent provider-specific skip arguments MUST
  be verified together with the `LaunchConfig` boolean so a bool-only regression
  cannot pass.

### 2026-08-09 Amendment: Durable Board Delivery Recovery on current develop

#### Functional Requirements

- **FR-196**: Board entry は additiveな worktree-form origin と optional recovery identity を保持し、legacy entry は migrationなしで読み取れること。caller-supplied deterministic identity は exact-payload replayを一度だけ成功させ、same-id/different-payload と pre-existing duplicate identity を conflict にすること。

- **FR-197**: Recovery Store は current project / Session authority に束縛された immutable revision chainとして Pending / Acknowledged / Conflicted を保存し、operation replay、CAS acknowledgement、crash-safe atomic publicationを提供すること。

- **FR-198**: 保存、payload digest、provider append は同じ allowlist済み・sanitized Board payloadを使用し、raw path、environment、credential、provider response body、hidden reasoning、derived HTMLを永続化・frontend投影しないこと。

- **FR-199**: Recovery delivery orchestration は capability preflight、durable prepare、exact provider append、receipt validation、CAS settlement の順序を守ること。transport outcomeが不明な場合は Pendingを維持し、same identityでreplayすること。

- **FR-200**: Local providerだけが exact recovery delivery capabilityを提供すること。Slack、Teams、unconfigured providerは通常投稿を維持しつつ、recovery deliveryについてHTTP、thread-root、mapping、Local Board appendより前に unsupportedとして拒否すること。

- **FR-201**: Recovery Center は recovery state と worktree-form を独立した2つの filter facet として提供し、Acknowledged record から対応する実 Board 記事の表示・focusへ deep-link すること。Pending / Conflicted から架空の Board entry を生成せず、behavioral lane や private authority identifiers を投影しないこと。Board 本体の独立 facet 追加は今回の受け入れ範囲外とする（PM裁定 2026-10-21、Board 8a042d22）。

### 2026-08-13 Amendment: Manual Launch Generation Recovery (#3547)

#### Functional requirements

- **FR-202**: manual launch origin と Monitor / Continue / exact relaunch origin を backend-owned typed policy で区別し、frontend payload や diagnostic string から authority を推測してはならない。

- **FR-203**: Manual Interactive Launch は worktree 解決後、Session/ECR/capability/PTY materialization 前に no-generation / Live / Terminal / Unknown を分類し、final transaction でも同じ exact predecessor fence を再検証しなければならない。

- **FR-204**: Terminal holder は current generation を Blocked へ書き換えず、predecessor status と manual canonical source を記録した append-only successor transaction を使用しなければならない。

- **FR-205**: successor preparation は観測した owner kind/number、generation id、effective generation head、holder Session を owner lease 下で一致確認し、liveness guard と ledger CAS の間に takeover TOCTOU を残してはならない。

- **FR-206**: launch handshake、remote runtime、破損・読取不能・revived runtime は Unknown として fail closed し、durable recovery evidence または inflight launch を terminal absence と誤認してはならない。

- **FR-207**: Live conflict view は holder label/status と focus/stop availability の public-safe projectionだけを返し、generation id、head hash、binding、nonce、capability token を frontend に渡してはならない。authority fence は backend session 内に保持する。

- **FR-208**: `Move to existing pane` と `Stop and start successor` は exact local holder のみで有効にし、stop は既存 PTY/window/Session/Work projection primitive を再利用しなければならない。

- **FR-209**: Prepared candidate の Session persistence、capability issuance、Ready authentication、activation、または process spawn が失敗した場合、既存 exact rollback/reconciliation contract を使用し、current predecessor と unrelated Session を変更してはならない。

- **FR-210**: Issue Monitor delivery、Continue Work、Phase 78 exact relaunch、unlinked/ephemeral/suppressed launches の現行 authority semantics は変更してはならない。

### 2026-08-13 Amendment: Grok Build Built-in Agent (#3557)

#### Functional requirements

- **FR-211**: `AgentId` と canonical descriptor registry に Grok Build を additive variant として追加し、display name `Grok Build`、command `grok`、package `@xai-official/grok`、version flag `--version`、brand-neutral existing color tokenを一箇所から投影すること。

- **FR-212**: Host detection、version cache、wizard option、agent key parsing は descriptor-driven generic pathを再利用し、Grok専用の同期startup probeや重複built-in一覧を追加してはならない。

- **FR-213**: launch builder は Normal / Continue latest / Resume by ID をそれぞれ canonical Grok argsへ写像し、既定で `--no-alt-screen`、Skip Permissions時だけ `--always-approve` を付けること。

- **FR-214**: Grok capabilityは Continue latest と Resume by ID をsupportし、Resume pickerはsupportしないこと。wizard view/stateとdirect launch validationは同じcapability正本を参照し、unsupported pickerをsilent downgradeしてはならない。

- **FR-215**: system/latest/semver version selection、PTY pane creation、session persistence、running/stopped/error lifecycleは既存built-in pathを再利用し、既存agentとcustom-agentの動作を変更してはならない。

- **FR-216**: frontend agent role normalizationと英日READMEを`Grok Build`へ更新し、Operator tokens、既存UI primitive、対応言語間の同等性を維持すること。

### 2026-08-14 Amendment: Grok Build Launch Profile and PM Integration (#3557 / #3431)

#### Functional requirements

- **FR-217**: `AgentId::GrokBuild` MUST expose free-text model capability. Launch Wizard MUST render a Grok-specific free-text Model field whose empty value means CLI/config default and whose non-empty value reaches `LaunchConfig.model`.

- **FR-218**: Grok reasoning choices MUST include Auto plus the official common effort values. Auto MUST normalize to absence; a non-empty value MUST reach `LaunchConfig.reasoning_level`. `build_grok_build_args` MUST map non-empty model/reasoning to `--model` / `--effort` for Normal, Continue, and Resume.

- **FR-219**: `PM_SUPPORTED_AGENTS` and PM agent projection MUST admit `grok` only through a resolvable managed skill path. PM settings MUST persist and read back Grok agent/model/reasoning, apply them only at explicit restart, and project configured/running profile values needed for accurate pending state.

- **FR-220**: Grok managed assets MUST reuse the existing Claude-compatible target and PM guidance generation. The implementation MUST NOT create a second canonical skill body, auto-grant project trust, or add `--trust`.

- **FR-221**: Existing serialized profiles and sessions MUST remain backward-compatible. Blank overrides MUST omit flags, argument values MUST remain separate vector elements, and invalid provider-defined values MUST fail visibly in the child rather than trigger silent fallback.

### 2026-08-24 Amendment: Codex Goals Launch Compatibility

#### Functional requirements

- **FR-222**: Codex launch argv MUST NOT inject the strict `--enable goals` pair.

- **FR-223**: Codex Normal / Continue / Resume launch argv MUST include exactly one single-token tolerant goals config override.

- **FR-224**: The tolerant goals override MUST remain Codex-specific and MUST NOT enter agent-neutral canonical args or any non-Codex launch.

- **FR-225**: Runner selection, version health checks, session routing, persisted launch metadata, and unrelated Codex flags MUST remain unchanged.

### 2026-08-29 Amendment: Codex Managed Worktree Trust Preflight (#3729)

#### Functional requirements

- **FR-226**: Issue Monitor launch origin は issue number と project root を async launch worker まで保持し、worktree resolution 後に linked Issue、canonical branch、authoritative usable worktree entry、normalized exact working directory の全一致から private managed proof を発行しなければならない。

- **FR-227**: Project trust registration は raw caller path ではなく managed proof を要求する launch boundary を持ち、candidate が存在するのに proof を作れない場合は pre-spawn で fail closed しなければならない。

- **FR-228**: Codex config writer は exact normalized project entryだけを `trusted` にし、explicit `untrusted` と unsupported value を上書きせず、unrelated TOML state を保持しなければならない。

- **FR-229**: Hook trust と project trust の全 read-modify-write は同じ config-scoped sidecar lock と atomic replacement を使い、concurrent project/project および project/hook update を直列化しなければならない。

- **FR-230**: Host registration は effective `CODEX_HOME/config.toml`、Docker registration は container-local Codex home と exact container worktree path を使い、dedicated JSON operation は同じ writer contract を再利用しなければならない。

- **FR-231**: Directory trust は managed-hook opt-out と分離した fail-closed preflight とし、Codex process spawn より前に完了しなければならない。manual/Quick Start、generic Continue Work、non-Codex launch は no-op とする。

- **FR-232**: Fully rendered Codex directory-trust prompt は tool approval と区別した typed failureとして分類し、Issue Monitor に紐づく live windowだけを durable `NeedsHuman` へ移して slot を解放しなければならない。

- **FR-233**: Directory-trust classifier は title、affirmative/reject choices、footer が bottom-anchored に揃うことを要求し、partial/prose/history/tool-approval/non-Codex false positive を拒否しなければならない。

- **FR-234**: Preflight failure と prompt fallback は exact Issue、window、project/config contextを秘密を漏らさない診断へ投影し、既存 `issue.monitor.requeue` と dedicated trust registration operation による回復導線を維持しなければならない。

### 2026-08-31 Amendment: Agent Process-Tree Resource Isolation (#3813)

#### Functional requirements

- **FR-235**: Global Agent Settings MUST contain a backward-compatible resource policy with enabled, priority, optional CPU-limit percentage, and optional cargo-job fields. The default MUST be enabled and below-normal with both numeric values in automatic mode.

- **FR-236**: Priority MUST use the common values normal, below-normal, and idle. Windows MUST map them to the corresponding process priority classes; Unix MUST map them to nice 0, 10, and 19 without changing the gwt process.

- **FR-237**: Every AgentBootstrap launch, including direct preset/manual and execution-bound routes, MUST use the trusted PTY start gate. The resource policy MUST be applied before release; non-agent Shell panes MUST keep the direct route.

- **FR-238**: Windows agent trees MUST remain in the existing kill-on-close Job Object and, when isolation is enabled, MUST configure hard-cap CPU rate control for the whole job before target release.

- **FR-239**: Automatic CPU percentage MUST be `max(1, 100 / max_active)`. Automatic cargo jobs MUST be `max(1, logical_cores / max_active)`. `max_active` MUST come from the launch repository's persisted Issue Monitor preferences and be clamped to one.

- **FR-240**: Agent launch environment preparation MUST inject `CARGO_BUILD_JOBS` only when the effective launch environment does not already contain it. Explicit settings override automatic calculation; disabling isolation MUST inject nothing.

- **FR-241**: System Settings read/update events and the Settings > System UI MUST expose, validate, persist, and reconcile every resource-policy field. Numeric automatic mode MUST be represented without a magic persisted zero.

- **FR-242**: A live measurement flow MUST record N=0/1/3 UI request/reply p50/p95/max and existing UI Trace long-task/rAF-gap evidence. Regression passes only when N=3 p95 is at most 100ms and at most 3.0 times N=1 p95 in the same run.

### 2026-09-11 Corrective Amendment: Codex Managed Worktree Trust Cleanup (#3729 / #4230)

#### Functional requirements

- **FR-244**: Codex project trust adapter MUST provide exact pre-delete revocation that removes only `trust_level = trusted` for the normalized managed worktree identity, preserves explicit `untrusted` and unsupported values, preserves unrelated fields/tables, and removes the target project table only when empty.

- **FR-245**: Branch cleanup, ephemeral intake finalization, startup orphan prune, and PM worktree refresh MUST run revocation before filesystem removal. A revocation error MUST prevent that removal; a later removal error MAY leave an existing untrusted worktree that launch preflight can trust again.

- **FR-246**: Registration, hook trust, and revocation MUST share the config-scoped sidecar lock and atomic replacement contract. Default shared-config deletion MUST hold that same lock from exact revocation through filesystem removal, while registration MUST revalidate the worktree identity inside the lock. Concurrent same-path registration MUST NOT recreate trust after deletion, and unrelated updates MUST NOT be lost.

- **FR-247**: Project trust registration and cleanup MUST target only the process-stable/default shared Host Codex config whose path gwt can derive without durable provenance: a process-level non-empty absolute `CODEX_HOME`, otherwise the OS user home `.codex/config.toml`. A profile-supplied arbitrary `CODEX_HOME` MUST receive no project trust write. Worktree-local Backend Override and Docker-local state MUST retain their existing lifecycle boundaries. Issue #4230 owns broader stale `hooks.state` GC and MUST be able to reuse this lock/removal boundary without being bundled into #3729.

### 2026-09-28 Amendment: Launch Settings の撤去 — 選択肢を既定値へ畳む（ユーザー裁定）

#### Functional requirements

- **FR-1921-L1** バージョン選択 UI とその状態を撤去し、`Installed`（解決済み実行ファイルの直接起動）のみを起動方式とする。`version_cache` の `latest` / キャッシュ列挙とその UI 経路を削除する。（2026-12-29 追記：起動ごとに版を選ぶ画面は戻していない。不具合の時にツールの版を 1 つに固定する決まりは、tools-and-accounts の FR-040 にある。）

- **FR-1921-L2** bunx / npx 経由の起動経路と、それを案内する診断文言（`launch_errors.rs`）を削除する。

- **FR-1921-L3** Skip Permissions を既定で有効とし、選択 UI を撤去する。

- **FR-1921-L4** Fast Mode を常に無効とし、選択 UI と `fast_mode` / `codex_fast_mode` の分岐を撤去する。

- **FR-1921-L5** Launch Settings ステップを wizard から削除する。ステップ数とナビゲーションを整合させる。

- **FR-1921-L6** エージェント一覧は検出済み（インストール済み）のもののみを返す。

- **FR-1921-L7** 対応エージェントの一覧を README.md / README.ja.md に記載する。両版の内容を同等に保つ。

- **FR-1921-L8** 既存の保存済みプロファイル（`version` が非 Installed、`skip_permissions: false`、`fast_mode: true` を含むもの）を読み替えるマイグレーションを入れる。起動失敗にしない。

#### 追補（2026-09-28、ユーザー提案）: 未インストールのエージェントを設定からインストールできるようにする

- **FR-1921-L9** 設定画面に対応エージェントの一覧を置き、各行にインストール済みか否かを示す。未インストールの行にはインストール操作を置く。

- **FR-1921-L10** インストールの進行状況と失敗理由を画面に出す。失敗しても gwt 本体の状態を壊さない。

- **FR-1921-L11** インストール完了後、Launch wizard の一覧に追加の操作なしで現れる。

- **FR-1921-L12** 各エージェントの**インストール済みバージョンを画面に表示する。** 取得できない場合は空欄にせず「不明」と表示し、その理由（未インストール / 版数取得の失敗）を区別する。

- **FR-1921-L13** より新しいバージョンが利用可能な場合、その行に**アップデート操作**を置く。現在版と利用可能版の両方を表示し、どちらへ上げるのかが操作前に分かる。

- **FR-1921-L14** **自動アップデートに対応する。** 既定は無効。有効にした場合の更新契機・対象エージェント・失敗時の扱い（起動を止めない）を定める。gwt 本体の自動更新とは独立に設定できる。

### #4832: Independent agent launch environment isolation

- FR-4832-1: Remove inherited `CLAUDE_CODE_CHILD_SESSION` through the shared launch-environment removal contract. Add other parent-only provider markers only with concrete provider evidence.

### Issue #4798: Codex hook hash fidelity and exact stale trust cleanup

- FR-4798-1: Use Codex's event-specific identity including actual command-hook timeout and async metadata, retaining Codex defaults when omitted. Re-register changed identities and verify the persisted hash against the on-disk identity. Report the exact key, expected hash and stored actual hash when comparison fails. Never approve an unrecognized command.

- FR-4798-2: Extend the existing locked managed-worktree revocation transaction to remove hook-state keys for that exact worktree-local .codex/hooks.json, including recovery for a missing absolute worktree path. Preserve unrelated state and shared repository-root discovery hooks. This supersedes the earlier blanket hook-state preservation rule only for that exact removed worktree. Broad orphan GC remains #4230.

### Issue #4230: Missing managed Codex hook-state collection

- FR-4230-1: Reclaim missing-file state matching recognized generated gwt command identities, including temporary worktree paths, during GUI startup and the existing locked Codex trust-registration write. Keep unrelated config and valid live hook state.

- FR-4230-2: Use the existing config lock and atomic writer for the entire read/classify/prune/publish transaction. A concurrent unrelated launch update must survive collection. Unknown historical fingerprints remain user-owned until recognized; never delete them by worktree or temporary-directory naming alone.

### Issue #4984: Package runner health probe の環境優先順位

- FR-4984-1: 既存の probe 環境許可リストを維持し、継承環境から remove_env を適用した後で明示 env を overlay する。明示 PATH は remove_env にも指定されていても優先する。

- FR-4984-2: 非実行 bunx/npx fixture による health probe はホスト上の実 runner の有無に依存せず失敗し、失敗時に LaunchConfig の全フィールドを保持する。既存回帰 assertion を変更しない。

### 2026-10-06 Issue #5081: CLI updates preserve Agent Settings

- FR-5081-1: Update Codex / Claude Code executes the descriptor's Host CLI update independently of launch/profile-save completion. Show updating progress, failure or refreshed detected version in the existing Agent Settings surface; do not open/reopen Configure Issue Monitor or change the draft target/profile.

- FR-5081-2: Configure Issue Monitor opens with the saved pool head as an Agent target. CLI updates do not persist or reset saved profiles. Existing Install / interactive Configure behavior remains supported.

### Issue #5273: parallel Supported Agents metadata checks

- FR-5273-1: Query the fixed catalog metadata concurrently, preserving catalog order, each existing 15-second deadline and each row's success or failure reason.

- FR-5273-2: Keep installers serial and preserve maintenance busy / launch admission.

### Issue #5594 — Supported Agents version presentation

- FR-5594-1: Render the numeric version from Claude Code, Codex, Grok Build and OpenClaw CLI output, preserving prerelease suffixes; retain raw output in the installed-cell tooltip. An unparseable version is `Unknown`, with its reason in a tooltip.

- FR-5594-2: Available cells contain a version or `Unknown` only (plus the existing Latest indicator). Keep update-check explanations in tooltips, outside cell text. Actions use short Install/Update labels, equal width, no wrapping, with agent-specific accessible names.

### Issue #4252: Store handle lifecycle and read-only discovery

#### Functional requirements

- FR-4252-1: Bind process-local action handles to client, project incarnation, and load generation; preserve independent clients/projects and refuse stale actions with a reason.

- FR-4252-2: Open existing recovery authorities using a validated saved ProjectKey and Session authority. Legacy Sessions without a saved repository key may resolve their available repository path; an available saved key is authoritative and is never replaced by a path fallback.

- FR-4252-3: Recovery Center uses a non-materializing Store opener and read-only listing. Validate authority, revision chains and existing heads under the existing record lock without writing; unavailable locking/storage fails closed.

### Issue #5839: Codex Transcript overlay prompt-delivery safety

- FR-5839-1: Reproduce and record Ctrl+T then slash, or F3, opening Codex Transcript/Find and consuming a pasted notification as search text. Do not claim ordinary ASCII notifications generate these keys without evidence.

- FR-5839-2: Observe the current active-screen Transcript chrome from parsed PTY output, publish that state to protected prompt writers, and refuse protected injection before any body write while it is visible. Recheck at physical writes. Report an explicit failure through existing pane/PM acknowledgement paths; never report delivered for this refusal. Closing the overlay through ordinary user input restores delivery.

- FR-5839-3: Reject prompt bodies containing terminal control characters other than tab/newline/carriage return before writing any prompt bytes. Preserve printable UTF-8 and existing paste/submit ordering. Raw user keystroke forwarding remains byte-exact so the user can close an overlay.

### 2026-10-22 Issue #3809: pane activity consistency

- FR-3809-UI: Reuse the canonical frontend runtime-state normalization, labels, and descriptions for tile headers, tabs, previews, and counters. Keep existing tab selection, keyboard navigation, close/reopen, PM, and Shell behavior.

- FR-3809-TEST: Add a native Windows ConPTY regression using controlled local process output and the real runtime event handlers, including startup cursor-query response, running/approval/idle and natural exit. Use headed Chromium in dark and light themes to verify Claude Code/Codex header, tab, and fleet-count transitions, title separation, sub-second update, and zero console/page errors.

### Issue #4108: Astra launch parameter safety

- FR-4108-1: For explicit `gpt-6-astra`, launch maps saved `none` and `minimal` reasoning to `low`, preserves `low`/`medium`/`high`/`xhigh`/`max`, and omits the reasoning override for all other efforts, including `ultra` and `ultracode`.

- FR-4108-2: Astra launches do not emit `service_tier=fast`, even when fast mode was requested. Other models retain their current effort and fast behavior. The current base already omits this service-tier argument for every model; preserve that behavior rather than reintroducing it.

### Issue #7496: Shell PATH guidance after agent installation

- FR-7496-1: Successful catalog installations must explain that gwt's executable detection does not verify the user's terminal PATH. If the command is not found, show the detected executable directory and actionable persistent PATH setup for bash/zsh, fish, or Windows, plus a new-terminal version check. Reuse the existing maintenance result surface for all catalog agents.

- FR-7496-2: Preserve installation/version detection and update behavior. Do not edit user startup files, infer external-shell PATH from gwt's hydrated PATH, or run interactive startup files to probe availability. Quote the detected absolute installation directory safely, independently of the terminal HOME. Keep raw installer/version redaction unchanged, protect trusted path guidance with process-console patterns and secret-env classification, and omit runnable placeholders when the directory contains protected data.（一部置き換え、2026-12-26 に明記：ツールを入れた時は、足す行を入れる前に見せてから、利用者の起動ファイルへ PATH を 1 行足す。後継は specs/core/tools-and-accounts.md。画面の PATH から外のシェルの PATH を推し量らないことは変わらない。削除せず明記して残す）

### 2026-12-27 起動の前に端末が問いを出した時（#1921）

- **FR-248**: gwt が Codex を始める時は、新規、再開、保存済みの引数のどれでも、更新の案内を出さない設定（`check_for_update_on_startup=false`）を起動の引数で渡す。利用者の設定ファイルは書き換えない。この設定を知らない古い Codex は、その引数を無視して始まる。ツールの更新は「Tools and accounts」で行う。
- **FR-249**: 担当と PM が、始まった事を hook で知らせる前に、端末で選ぶ問い（更新、フォルダーの信頼、hook の確認など）を出したまま 20 秒たったら、状態を Starting から Waiting に変え、「〈ツール〉 asks something in its terminal. Answer it there; gwt does not answer it.」と出す。Codex のフォルダーの信頼の問いは、待たずにそう出す（課題のタスクは、FR-232 の通り人に渡す）。gwt は答えない。問いが端末から消えたら Starting に戻し、hook が届いたらその状態にする。始まった後の問いと、利用上限やサインインの問いは、これまでの決まりのままにする。（2026-12-29 追記：始まった後に担当が自分の道具で出す質問は FR-255）hook を持たないツールは始まった事を知らせないので、いつの問いでもこう出す。
- **FR-250**: Codex のフォルダーの信頼の問いは、Codex 0.156 からの文面（「Folder access」、フォルダー、「Trust this folder?」、「1. Trust and continue」「2. Quit」）でも見分ける。課題のタスクでの扱いは FR-232 と FR-233 のままで、文面だけが増える。（2026-12-29 追加：人が `untrusted` としたプロジェクトでの問い（「Config, hooks, and exec policies from untrusted folders stay disabled.」「1. Open restricted」）と、Codex 0.180 の2つ目の選択「2. Back to Agent Command Center」も、同じ問いとして見分ける。配布物の文字列から取った文面で、0.180 の画面では確かめていない）
- **FR-251**: Codex は最初の hook を最初の番と一緒に出す。そのため、することを渡さずに開いた会話（止めてあるプロジェクトの PM の再開など）は、始まった後も hook が届かない。Codex が入力欄で 20 秒休んでいて、作業も問いも出ていない時は、Starting ではなく Idle と出す。hook が届かないまま作業を始めたら、Starting に戻す。hook が届いたら、その状態にする。課題のタスクと、始まった事の確かめを待っている起動には使わない。
- **FR-252**: 手で始めた担当でも、gwt が名前を決めて作った作業フォルダーだけは、Codex を始める前にフォルダーの信頼を登録する。次の全部がそろった時だけである。gwt がその枝の名前を予約した記録がある。この開始が、その枝を新しく作る（元の枝の指定があり、手元にも、手元が知る GitHub にも、まだその枝が無い。作った後に見直しても、GitHub に同じ名前の枝が現れていない）。Git がその枝をその場所に知っている。その場所が、gwt がその枝を置く場所と同じである。Host で始める。人が選んだ枝、人が作ったフォルダー、プロジェクト自身、上のフォルダー、PM の部屋は対象にしない。前からある枝を開いた時も対象にしない。人が `untrusted` とした物は変えない。プロジェクト自身か、その上のフォルダーのどれかが `untrusted` なら、作ったフォルダーも登録しない。確かめられない時と、登録できない時は、始めるのを止めず、Codex の問いを人に見せる（FR-249）。信頼した Codex は、そのフォルダーの `.codex/` の設定と hook も読む。FR-231 の「manual は no-op」を、この範囲だけ置き換える。
- **FR-254**: Issues から始めた Codex の担当で、フォルダーの信頼を登録するのは、FR-227 の確かめを通り、かつ、gwt が作業フォルダーを置く場所（枝の名前の場所と、そこが埋まっている時の 2 からの番号付きの場所）にあるフォルダーと、検証用の使い捨てのフォルダーだけとする。それ以外の場所では、始めるのを止めずに登録だけしない。Codex の問いは FR-232 で人の番になる。前に登録された信頼は変えない。FR-227 の「証明を作れない時は始める前に止める」を、置き場所の違いについてだけ置き換える。
- **FR-253**: Antigravity CLI の担当も、gwt が自分で作った作業フォルダーだけは、フォルダーの信頼を聞かれずに始める。対象は、課題のタスクが使う gwt の作業フォルダーと検証用のフォルダー（FR-254 の範囲の物）、手で始めた担当の FR-252 のフォルダーだけである。人が選んだ枝、人が作ったフォルダー、プロジェクト自身、上のフォルダー、PM の部屋、Docker は対象にしない。渡し方は、その回の起動だけに効く `--settings '{"trustedWorkspaces": [〈そのフォルダー〉]}'` とし、本人の設定のファイルには書かない。本人が起動の引数で `--settings` を渡している時は、足さずに本人の物を使う。信頼すると、そのフォルダーの設定、フック、命令が確認なしで動く。（オーナー決定 2026-12-29「信頼してよい」）
- **FR-255**: 始まった担当が、人に聞くための自分の道具（Claude Code の `AskUserQuestion`、Codex の `request_user_input` など）を呼び、端末にその選択の画面が出ている間は、状態を Running ではなく Waiting にし、「〈ツール〉 asks you something.」と出す。「Needs you」の件数にも数える。道具を呼んだという hook と画面の両方がそろった時だけにし、会話の中の番号付きの一覧や、断られた呼び出しでは変えない。下で働く補助の担当の hook では、待っている事を消さない。画面から選択が消えるか、道具が終わったと hook が知らせたら、Running に戻す。gwt は答えを選ばない。人が会話で答える形は [[task-conversation-screen]] FR-089。
- **FR-256**: 起動の時の自動の更新は、まず全部のツールの版を同時に確かめる。新しい版の出たツールが無ければ、確かめた所で終わり、待たせていた PM と担当の開始を通す。新しい版があれば、そのツールの更新が終わるまで待たせる。待たせる相手は FR-257 で決める（FR-1921-L14 の「起動を止めない」の具体化）。
- **FR-257**: 起動の時の自動の更新の間も、gwt が更新しないツール（Claude Code など）で動く PM と、戻す担当は、待たせずに始める。gwt が更新するツールで動く物は、どのツールを更新するかが決まるまで待ち、そのツールに更新が無いと分かった所で始める。更新するツールで動く物は、そのツールの更新が終わるか失敗した所で始め、ほかのツールの更新は待たない。どのツールで動くか gwt に分からない物は、全部の更新が終わってから始める。Issue の新しい担当の開始は、更新するツールを選ぶ事があるので、今までどおり全部の更新が終わるまで待つ。更新の途中に開いたプロジェクトも、同じ決まりに従う。更新を始めた事、更新するツール、終わった事を、かかった時間と一緒に記録に残す。
- **FR-258**: Host で始める PM の部屋（gwt がプロジェクトごとに自分で作り、PM のツールを動かすフォルダー）は、人に聞かずに信頼する（オーナー決定 2026-12-31「この3つで進めて」）。PM のツールが Codex と Claude Code の時は、その部屋 1 つだけを、始める直前に、そのツールがその回に読む設定に書く。Codex は `projects` の `trust_level`、Claude Code は `.claude.json` の `projects` の `hasTrustDialogAccepted` である。PM の作業コピー、プロジェクト自身、上のフォルダー、使わないアカウントの設定、Docker は対象にしない。Codex にもうある答えは変えない。Claude Code の `false` は、断った答えではなく「まだ受けていない」印なので（断っても保存されず、フォルダーのほかの設定と一緒に書かれる事がある）、部屋の分だけは信頼に変える。Codex で、部屋、プロジェクト自身、それらの上のフォルダーのどれかが `untrusted` なら、登録しない。Claude Code の設定は、Claude Code と同じ錠を取り、読み直してから書く。設定がまだ無い時は作らない。確かめられない時と、書けない時は、PM を始めるのを止めず、ツールの問いを人に見せる（FR-249）。確認なしで動かす時の注意は FR-261 に従う。FR-252 の「PM の部屋は対象にしない」を、この範囲だけ置き換える。
- **FR-259**: 人が前に信頼したリポジトリは、gwt が置き方を変えて Git の本体を〈名前〉.git へ移した後も、同じ答えで始める（オーナー決定 2026-12-31「この3つで進めて」）。gwt が移した記録（`.gwt/project.toml` の `migrated_from = "normal"` と本体の名前）が、本体のすぐ上のフォルダーにあり、そのフォルダーそのものを人が信頼していた時だけとする。Claude Code では、本体の場所の答えとして写す。足したアカウントには、いつもの家の答えから同じ決まりで写す。Codex では、Git が知っている作業フォルダーのうち、始めるもの 1 つだけを登録する。本体や作業フォルダーにもう答えがある時は、その答えのままにする。Claude Code の `false` も答えとして扱うので、移した後に `false` が書かれていた時は引き継がず、ツールが 1 回聞く（specs/core/tools-and-accounts.md FR-038 と同じ）。足したアカウントの設定も、FR-258 と同じ錠を取って書き、書けない時も始めるのを止めない。信頼していない、または断っているリポジトリには何も書かない。FR-252 の「人が選んだ枝は対象にしない」を、この範囲だけ置き換える。
- **FR-260**: 人が gwt の画面で信頼すると答えたリポジトリ（[[first-run-setup]] FR-052）では、Host で始める直前に、その回に始まるツールにだけ、その答えを伝える（オーナー決定 2026-12-31「この3つで進めて」）。始めるフォルダーが、答えたリポジトリの本体か、Git が知っているその作業フォルダーの時だけとする。答えは、同じ GitHub のリポジトリでも、場所ごとに分ける。答えた時に、リポジトリの Git の設定に印を 1 つ残し、印が合う時だけ使う。同じ場所に別のリポジトリが置かれた時は、前の答えを使わない（ツールの設定にもう書かれた答えは、そのツールの物なので、その時は消さない。人がその後に断った時と、取り消した時は、FR-263 と同じに消す）。リポジトリの場所が、人のホームか、その上のフォルダーになる時は、覚えず、伝えない。gwt が置き方を変えた後は、FR-259 と同じ記録で同じリポジトリと確かめる。Claude Code は、その回のアカウントの `.claude.json` に、リポジトリの場所 1 つを書く。Codex は、その作業フォルダー 1 つを登録し、`untrusted` があれば変えない（FR-258 と同じ）。Antigravity CLI には、その回だけの設定で渡す（FR-253 と同じ）。ほかのリポジトリ、上のフォルダー、使わないアカウント、Docker には書かない。答えの記録が読めない時は、ツールの問いを人に見せる。FR-252 の「人が選んだ枝、人が作ったフォルダー、プロジェクト自身は対象にしない」を、この範囲だけ置き換える。
- **FR-261**: Host で、確認なしで動かす Claude Code を gwt が自分から始める時（PM、課題のタスク）は、Claude Code が最初に出す注意（「WARNING: Claude Code running in Bypass Permissions mode」）を、アカウントごとに 1 回だけ、gwt の画面で人に聞く（オーナー決定 2026-12-31「1回だけ聞く」。画面は [[first-run-setup]] FR-053）。
  - 「はい」の時は、そのアカウントで始める Claude Code に、その回だけ効く `--settings` で `skipDangerousModePermissionPrompt` を渡す。Claude Code の設定のファイルには書かない。足したアカウントは、いつもの家の `settings.json` を共有するので（specs/core/tools-and-accounts.md）、書くと 1 つの「はい」がほかのアカウントにも、gwt の外にも効いてしまう。
  - 「いいえ」の時は、何も渡さずに始める。Claude Code が自分の端末で聞き、人がそこで答える。
  - まだ答えていない間は、そのアカウントを、使った分の支払いに「はい」を待つアカウント（specs/core/tools-and-accounts.md FR-008）と同じに扱う。gwt は、そのアカウントでは自分から始めず、上限の時の移り先にもしない。答えが要らないアカウントや、ほかのツールがあれば、そちらで始める（サインアウトしているアカウントと、PM では、この端末に入っていないツールを除く）。無ければ、理由を示して待つ。課題のタスクは、GitHub で担当を取らずに待つ。待った PM は、始められるアカウントができた時（gwt で答えた、Claude Code の端末で受けた、アカウントを変えた）に始まり、前の会話も手放さない。
  - 聞くのは、サインインしていて、オンの、Claude Code のアカウントだけとする。人が Claude Code の端末でもう受けていた時（そのアカウントの `settings.json` に同じ印がある時）は、聞かず、何も渡さない。画面で聞いていないものを、答え待ちにしない。
  - 人が手で始めたものと、ほかのツールは、今までどおりにする。課題のタスクは、確認しながら動かす設定でも、答えるまで待つ。プロファイルの環境変数で自分のサインインを渡しているもの、ほかの会社のキーや手元のモデルで動かす Claude Code、Docker の中の Claude Code には「はい」を渡さず、注意が出れば今までどおり端末で人が答える。
  - 答えは、この端末のアカウントの一覧と一緒に、だれがサインインしていたかの指紋を付けて残す。同じ場所に別の人がサインインしたら、前の答えは使わず、もう 1 回聞く。先の答えを、後の答えで変えない。アカウントを消すと、答えも消える。
  - 答えられるのは、画面を見ている人だけとする。PM と担当の操作、スマホの画面では答えられない。
- **FR-262**: FR-261 の答えは、アカウントの詳細の画面で見えて、取り消せる。
  - 「はい」か「いいえ」か、いつ答えたか、まだ答えていないこと、人が Claude Code の端末でもう受けていたことを、それぞれの言葉で出す。サインインしていないアカウントと、ほかのツールでは出さない。
  - 取り消すと、そのアカウントは「まだ答えていない」に戻る。gwt はホームで 1 回聞き直し、答えるまで、そのアカウントでは自分から始めない。動いている Claude Code は止めない。ほかのアカウントの答えは変えない。
  - Claude Code の設定で受けていたものは gwt の物ではないので、変えずに、そう書く。
  - 取り消せるのは、画面を見ている人だけとする（FR-261 と同じ）。
- **FR-263**: FR-260 の答えは、設定の「This project」で見えて、取り消せる。
  - gwt に「信頼する」と答えたことのあるプロジェクトだけに出し、いつ答えたかを書く。
  - 取り消すと、gwt は次の開始からその答えを伝えない。その答えのために gwt がツールの設定に書いた分（Claude Code の `hasTrustDialogAccepted`、Codex の `trust_level`）も消す。書いた場所は、書いた時に答えと一緒に残す。gwt が書く前からあった答え、ほかのフォルダーの答え、フックの承認は変えない。足したアカウントが、いつもの家に gwt が書いた分を引き継いだ時は、それも消す。
  - 設定のファイルが読めない、書けない時は、どのファイルに残ったかを、消せるまで書き、もう一度押せるようにする。答えを伝えないことは、その時も変わらず、残った分を足したアカウントへ引き継がない。ツールに、gwt が書いた覚えの無い「はい」がある時は、gwt は変えず、そのツールは聞かないと書く。
  - 取り消した後は、ツールが自分の端末で聞く。同じフォルダーを「Open a project」でもう一度選ぶと（もう gwt にあるプロジェクトとして並んでいても）、gwt が [[first-run-setup]] FR-052 と同じ問いを聞く。そこで「今はしない」と答えた時は、取り消したままとする。
  - 動いているものは止めない。取り消せるのは、画面を見ている人だけとする。

## 受け入れ基準

原典の節ごとに、SC・AC・AS の ID を持つ項目を原文どおり置く。ID は原典のものを保持し、AC への振り直しはしていない（転記注記参照）。

### Success Criteria

- **SC-001**: OpenCode, OpenClaw, and Hermes Agent appear in built-in launch options with stable colors and command identity.（2026-12-25 のオーナー決定で廃止：Hermes Agent、OpenClaw、OpenCode を対応ツールから外した。後継は specs/core/tools-and-accounts.md の FR-055）

- **SC-002**: Managed asset refresh creates worktree-local OpenCode, OpenClaw, and Hermes hook bridge files and excludes them from git tracking.（2026-12-25 のオーナー決定で廃止：Hermes Agent、OpenClaw、OpenCode を対応ツールから外した。後継は specs/core/tools-and-accounts.md の FR-055）

- **SC-003**: Focused agent launch, Launch Wizard, settings-local, and provider-event adapter tests pass, and broad build/test/clippy verification remains clean.

### 2026-04-15 Frontend Migration Note

#### Success Criteria (additional)

- **SC-015**: After a fresh `cargo run -p gwt` launch, a Claude Code / Codex agent window transitions `Running` -> `Waiting` -> `Running` across one full turn, a clean `/exit` removes the window through auto-close, and an induced crash leaves the window visible with `Error`. A shell window transitions `Running` -> `Stopped` on `exit` and never emits `Waiting`. Both transitions are observable through the broadcast WindowState without the consumer polling the legacy JSON file directly.（一部置き換え、2026-12-27 に明記：番が終わって次の入力を待つ間の表示は `Waiting` ではなく `Idle` とし、`Waiting` は許可の確認など外からの答えを待つ時に使う。specs/core/agent-interruption-lifecycle.md AC-004・FR-020）

- **SC-016**: GUI launch entrypoints expose built-in plus config-backed custom agents end-to-end. `command`, `path`, and `bunx` custom agents all appear after the built-ins, unavailable custom agents stay visible but cannot launch, and Quick Start / relaunch preserve the stored custom agent id while reconstructing launch semantics from the latest config.

- **SC-017**: On a Host environment where `bunx @anthropic-ai/claude-code@latest --version` fails but `npx --yes @anthropic-ai/claude-code@latest --version` succeeds, launching the `Claude Code (OpenAI-compat backend)` preset still starts the agent successfully and the persisted session records `launch_command = "npx"` plus `launch_args = ["--yes", "@anthropic-ai/claude-code@latest", ...]`.（廃止、2026-12-27 に明記：組み込みのエージェントは `bunx`／`npx` を使わず、導入済みの実行ファイルで直接起動するので、別の起動方法へ切り替える動きは無い。FR-1921-L1・FR-1921-L2）

#### Success Criteria (additional)

- **SC-018**: Focused launch-builder tests prove Codex normal/resume/continue
  argv includes `--enable goals`, non-Codex argv omits it, and the preset
  canonical-args regression remains unchanged.（一部置き換え、2026-12-27 に明記：Codex の起動には、どのモードでも goals の指定を付けない（Codex がこの指定を廃止し、付けると起動できないため）が、ほかのエージェントに付けないことと既定の引数を変えないことは有効。#4127）

#### US-15 Follow-up: Aggregate agent surfaces show WindowState runtime labels (P1)

- **SC-019**: A Claude Code or Codex agent that reaches prompt-input wait is
  shown as `Waiting` in the window chrome, `gwtd pane list`, Active Work, and
  Launch Wizard live-session rows without adding `Waiting` to
  `WorkspaceStatusCategory`.（一部置き換え、2026-12-27 に明記：入力待ちになった Claude Code と Codex の表示は `Idle` とし、`Waiting` は許可の確認など外からの答えを待つ時に使うが、どの一覧でも同じ状態を出すことは有効。specs/core/agent-interruption-lifecycle.md AC-004・FR-020）

### 2026-05-18 Amendment: External Agent vs Backend Override 概念分離

#### Success Criteria (additional)

- **SC-020**: After a fresh install with no saved backends, Claude Code and
  Codex launches behave identically to the pre-amendment defaults (no env
  override, regular built-in fallback).

- **SC-021**: After a user adds a Claude Code backend and a Codex backend
  through Settings, both Launch Wizard candidates expose the new Backend
  picker step and launch the respective agent with the chosen profile's
  env vars.

- **SC-022**: A user config that contains a legacy
  `[tools.customCodingAgents.claude-code-openai]` row is silently migrated
  on first startup and survives a subsequent gwt restart unchanged
  (idempotent). The legacy row no longer appears in `Custom Agents`. A
  persisted session that originally referenced
  `AgentId::Custom("claude-code-openai")` relaunches into Claude Code with
  the migrated backend profile.（廃止、2026-12-27 に明記：古い backend の設定の行は自動で移さず、設定ファイルを変えないまま、もう一度登録するよう案内して起動を断る。#4825（本仕様の「2026-10-02 Amendment」））

- **SC-023**: External Agent validation at save time rejects entries whose
  `command` equals a built-in agent's package name (e.g.,
  `@anthropic-ai/claude-code@latest`, `@openai/codex`) with a clear error
  routing the user to `Agent Backends` instead.

### 2026-05-20 Follow-up: Gemini CLI package and model snapshot

#### Success Criteria (additional)

- **SC-024**: Focused tests prove Gemini descriptor package name,
  package-runner argv, External Agent impersonation validation, and Launch
  Wizard model list ordering all match US-18.（廃止、2026-12-27 に明記：Gemini CLI は組み込みのエージェントから外したので、パッケージ名、起動の引数、モデルの一覧を持たない。#4660）

### 2026-06-19 Amendment: Antigravity CLI Built-in and Gemini Legacy

#### US-19: Launch Antigravity CLI as a native built-in

- **SC-025**: Focused `gwt-agent` tests prove Antigravity descriptor, detection, version cache key, runner resolution, and launch argv.

- **SC-026**: Launch Wizard and Web tests prove built-in agent order/labels and absence of Antigravity model/version picker.

- **SC-027**: README.md and README.ja.md mention Antigravity installation and Gemini legacy availability.（一部置き換え、2026-12-27 に明記：README には、Gemini CLI を使えることではなく、組み込みから外したことを書くが、Antigravity CLI の入れ方を書くことは有効。#4660）

### 2026-07-10 Amendment: Codex 5.6 Model and Reasoning Slider Snapshot

#### US-20: Select current Codex models with model-specific reasoning (P1)

- **SC-028**: Focused Launch Wizard tests prove the seven-model snapshot,
  descriptions, defaults, and 4/5/6-stop capability sets.（一部置き換え、2026-12-27 に明記：Codex のモデルの一覧、並び、説明、既定は、固定の 7 つではなく端末の `models_cache.json` に従い、読めない時だけ同梱の一覧を使うが、モデルごとに選べる推論の段を持つことは有効。#6933）

- **SC-029**: State and restore tests prove preserve/clamp behavior and prevent
  invalid saved model-effort pairs from reaching launch.

- **SC-030**: Launch-builder and frontend tests prove `max` and `ultra`
  reach Codex unchanged and the slider renders four, five, or six stops
  without production frontend control changes.

### 2026-09-05 Amendment: Codex Model Snapshot Refresh — gpt-6-astra (#3962)

- **SC-100**: Launch Wizard state/view tests prove the 2026-09-05 seven-model
  snapshot and order, `gpt-6-astra` as the default row, the per-model effort
  ladders taken from the CLI's own `supported_reasoning_levels` /
  `default_reasoning_level`, and the retired-model fallback with its visible
  notice; a frontend contract test proves the notice renders beside the Model
  field through the shared non-blocking style rather than the error banner.（一部置き換え、2026-12-27 に明記：Codex のモデルの一覧と既定は、固定の 7 つではなく端末の `models_cache.json` に従い、使えなくなった保存済みのモデルは別のモデルへ置き換えずに残して知らせるが、推論の段を Codex の一覧から取ることと、使えないモデルを目に見える形で知らせることは有効。#6933）

### 2026-07-15 更新: #3290 Safe Agent Process Resolution

#### Agent detection と launch の共通 process plan 移行

- **SC-031**: AgentDetector と actual launch caller の integration test が helper 単体ではなく共有 resolver 消費を検証する。

- **SC-032**: npm/Bun、Unicode profile、partial install、複数 install の回帰 fixture が detection と launch の両方で成功する。

- **SC-033**: agent/package-runner scope に raw direct spawn または caller 固有 resolver が残っていない。

### 2026-07-16 Amendment: Unified Agent Recovery v2

#### Success Criteria

- **SC-034**: Fault-injection tests cover every durability boundary from Recovery Record creation through handoff, Board acknowledgement, snapshotting, and content purge, and observe only a complete old or complete new generation.（一部置き換え、2026-12-27 に明記：会話全体の復旧の記録を作り、引き継ぎ、写し、消す仕組みは持たないが、途中で落ちても古い記録か新しい記録のどちらかが完全に残ることは、Board へ届けるまでの記録について有効。本仕様の「2026-08-09 Amendment」の Scope Boundary、SC-071・SC-072）

- **SC-035**: Current legacy Intake candidates on the reporter's machine are all discoverable; authoritative candidates auto-resume and ambiguous candidates remain individually selectable.（廃止、2026-12-27 に明記：Intake という作業の種類を廃止し、古い Intake の候補を探して再開する処理も持たない。#3245、本仕様の「2026-08-09 Amendment」の Scope Boundary）

- **SC-036**: Host and container Codex contract tests prove root/subagent isolation, checkpoint-before-forward ordering, exact version pinning, token secrecy, and fail-closed cleanup.（廃止、2026-12-27 に明記：Codex とのやり取りの間に gwt の中継を置いて会話を記録する仕組みは、ホストでもコンテナでも持たない。本仕様の「2026-08-09 Amendment」の Scope Boundary）

- **SC-037**: Existing normal Execution exact restore and #2942 non-agent restore tests remain green.

- **SC-038**: Recovery Center and Board tests prove multiple candidates, attention-only opening, deterministic milestone idempotency, and immediate content purge with 30-day tombstones.（一部置き換え、2026-12-27 に明記：Recovery Center の画面、復旧の記録の消去、30 日残す控えは作らないが、同じ節目を Board に二重に載せないことは有効。#7007 項目151、SC-071）

- **SC-039**: Fault and cold-start tests prove provider readiness is atomic, historical Ready records require matching supervisor-stop proof plus dedicated claims, and every claim/Ready failure stops the spawned provider before another recovery attempt.（廃止、2026-12-27 に明記：復旧の記録が持つ「準備できた」の状態と、再開の権利の取り合いは持たず、中断した会話の再開は保存した Session で判断する。本仕様の「2026-08-09 Amendment」の Scope Boundary、specs/core/agent-interruption-lifecycle.md FR-005・FR-010）

- **SC-040**: Successor and purge fault tests cover every prepare/link/Ready/tombstone/content-removal boundary and prove retry converges on one semantic successor without a blank or duplicate provider launch.（廃止、2026-12-27 に明記：会話の復旧の記録と後継の結び付け、控え、中身の消去は持たない。本仕様の「2026-08-09 Amendment」の Scope Boundary）

- **SC-041**: Hostile-filesystem and legacy-import tests prove global scan budgets, bounded no-follow reads, attachment caps, and zero transcript-content ingestion while preserving actionable attention diagnostics.（廃止、2026-12-27 に明記：会話の復旧の記録のために、古い記録や添付をまとめて探して取り込む処理は持たない。本仕様の「2026-08-09 Amendment」の Scope Boundary）

- **SC-042**: Cold-start tests cover `SpawnRequested`, `ProcessSpawned`, `ProviderBound`, classified Attention, and unclassified Attention, proving only matching same-Session supervisor-stop evidence can cross the relaunch barrier and stale reason/generation writes fail closed.（廃止、2026-12-27 に明記：復旧の記録の段階（`SpawnRequested`、`ProcessSpawned`、`ProviderBound`、要対応）は持たず、中断した会話の再開は保存した Session で判断する。本仕様の「2026-08-09 Amendment」の Scope Boundary、specs/core/agent-interruption-lifecycle.md FR-005・FR-010）

- **SC-043**: Legacy migration tests prove a stale persisted repository hash is repaired only from a measured canonical path in the current project and that cross-project collisions remain rejected.（廃止、2026-12-27 に明記：復旧の記録へ取り込むために、保存済みのリポジトリの識別を直す処理は持たない。本仕様の「2026-08-09 Amendment」の Scope Boundary）

- **SC-044**: Claude hook tests prove canonical-store loading, exact provider Session and recovery-environment matching, the deterministic legacy exception, one-shot TTL/replay rejection, and secret-free Debug/audit rendering.（廃止、2026-12-27 に明記：Claude の会話の要約を復旧の記録へ書くための、1 回だけの許可は発行しない。本仕様の「2026-08-09 Amendment」の Scope Boundary）

### 2026-07-17 Completion hardening: lane parity and bounded authorities

- **SC-045**: Cold-start and same-process tests cover Intake and Execution across ProcessSpawned, ProviderBound, Ready, natural stop, explicit Stop, restart, and manual recovery, proving no stale history is auto-launched and no explicit Stop reopens a window.（一部置き換え、2026-12-27 に明記：Intake と Execution の区別と、復旧の記録が持つ起動の段階は無いが、古い記録から自動で始めないことと、人が止めた窓を開き直さないことは、すべての作業で有効。#3245、本仕様の「2026-08-09 Amendment」の Scope Boundary）

- **SC-046**: Parser adversarial tests prove a single structured operation is authoritative, duplicate/misleading operation text is rejected, and compatibility matching cannot be triggered from arbitrary payload text.（廃止、2026-12-27 に明記：復旧の記録に要約を書く操作が無いので、その操作の名前を読み取って許可する処理も持たない。本仕様の「2026-08-09 Amendment」の Scope Boundary）

- **SC-047**: Ingress tests prove oversized declared and streamed attachments are rejected before publication with no temporary artifact, while bounded valid attachments remain recoverable.（廃止、2026-12-27 に明記：会話の復旧のために添付を写す処理は持たず、画面からの添付は大きさの上限で断らずに、進み具合と失敗を出す。本仕様の「2026-08-09 Amendment」の Scope Boundary、specs/core/frontend-protocol.md FR-068・FR-069）

- **SC-048**: Docker/Podman contract tests prove managed-file ownership, user-override preservation, actual compose-file order, runtime host aliases, project+Session capability isolation, and secret-free debug/argv rendering.

### 2026-07-21 Amendment: legacy launch ledger migration and lane parity

#### Additional success criteria

- **SC-049**: Fixture tests cover legacy field aliases, paired and ambiguous observations, missing provider ids, deterministic identities, repeated import, malformed isolation, collision handling, source retention, and scan limits.

- **SC-050**: Quick Start tests prove imported launches are visible without auto-launch and pass the exact legacy provider session id only after explicit user selection.

- **SC-051**: Cold-start tests apply the same explicit-close, known-interruption, and unknown-legacy matrix to Intake and Execution, including reconcile-before-prune and Intake worktree protection.（一部置き換え、2026-12-27 に明記：Intake と Execution の区別は廃止し、すべての作業に同じ決まりを当てるが、閉じた時、中断した時、分からない時の扱いと、続きに使う作業場所を消さないことは有効。#3245）

- **SC-052**: The accepted implementation is present on current develop-derived code; completion evidence from an unmerged historical branch does not satisfy this amendment.

- **SC-053**: Focused migration/startup tests, the affected Rust regression suites, build, format, clippy, and the repository coverage gate pass before reconciliation.

### 2026-07-26 Follow-up: Bounded startup Session writes

#### Success Criterion

- **SC-054**: Regression tests prove file-identity and byte preservation for current no-op Sessions, required legacy schema migration, inside-lock lifecycle revalidation, atomic Interrupted transition for still-eligible Sessions, malformed isolation, and unchanged startup auto-resume behavior; a real large ledger no longer performs per-entry no-op atomic rewrites before the browser URL becomes available.

### 2026-08-01 Amendment: Windows versioned agent package-runner safety

#### Success Criteria

- **SC-055**: RED fixtures reproduce Codex spaced/hash prompt splitting, Claude
  placeholder/native-bin failure, runner-only probe false success, version
  drift, timeout continuation, and unreachable repair before implementation.（一部置き換え、2026-12-27 に明記：組み込みのエージェントは `npx` を使わず導入済みの実行ファイルで起動するので、パッケージの確認、版のずれ、時間切れ、修復の部分は対象が無いが、空白や `#` を含む依頼を 1 つの引数のまま渡すことは有効。FR-1921-L1・FR-1921-L2）

- **SC-056**: The deterministic real-npx matrix passes 128 spawning cases (32
  semantic route states × two providers × two selectors) and 12 no-spawn cases
  (six route states × two providers), with registry, PTY, hook, provenance, and
  lifecycle receipts proving the intended path.（廃止、2026-12-27 に明記：組み込みのエージェントは `npx` を使わず導入済みの実行ファイルで起動するので、`npx` の経路の組み合わせは確かめない。FR-1921-L1・FR-1921-L2）

- **SC-057**: A layered failure matrix covers metadata, npx resolution, package
  probe, timeout cleanup, verified repair success/failure, route transaction
  rollback, dormant-source exclusion, and compatibility boundaries without an
  unnecessary full route-by-failure Cartesian product.（廃止、2026-12-27 に明記：組み込みのエージェントは `npx` を使わず導入済みの実行ファイルで起動するので、パッケージの取得、確認、修復の失敗は起きない。FR-1921-L1・FR-1921-L2）

- **SC-058**: Four authenticated official-provider local smokes pass fresh
  minimal no-tools prompt plus same-Session resume and record exact package
  provenance and authenticated provider identity without secret material.

- **SC-059**: Focused and broad Rust/frontend tests, build, format, clippy,
  markdown/diff contracts, four Windows CI shards, and the repository coverage
  gate at or above 90% pass.

- **SC-060**: A user confirms the fresh isolated GUI semantic-handoff evidence
  before any PR is created or updated.

### Phase 76 amendment: Codex Default-mode selection UI

#### Success Criteria

- **SC-061**: RED-first launch tests cover canonical arguments, managed Codex
  session modes, legacy normalization, direct presets, exactly-once behavior,
  and non-Codex isolation before production code changes.

- **SC-062**: Supported Codex reports the Default-mode feature effective for a
  gwt-built command, while an older Codex command exits successfully with the
  tolerant override.

- **SC-063**: Focused Rust tests, the affected broad Rust suite, build, format,
  clippy, and repository coverage at or above 90% pass.

- **SC-064**: In a fresh isolated gwt browser-check, the user confirms a native
  Codex Default-mode selection overlay accepts a choice and the turn continues
  before any PR is created or updated.

### 2026-08-05 Amendment: Versionless Claude Model Rows

#### Success Criteria

- **SC-065**: Wizard tests prove the five-row order and labels and assert that no
  Claude display string contains a version digit.

- **SC-066**: Restore tests prove legacy and unknown stored values normalize to
  Default and launch without a model argument, and launch-builder tests prove
  each alias row passes its stored identifier.

### 2026-08-05 Amendment: Exact Relaunch Execution Continuity

#### Success Criteria

- **SC-067**: Current tests cover Active rebound/audit, Completed successor,
  Blocked refusal, rejected authority and eligible/unlinked identity boundaries.
  Historical byte-identical/no-successor assertions are superseded by AS-ERC.

- **SC-068**: Runtime relaunch tests verify the binding installed for the actual
  coordinator outcome. Same-id source retirement remains the separate FR-194
  audit item; neither the Completed nor stale-binding test alone proves it.

- **SC-069**: Focused and broad Rust tests, build, format, clippy, repository
  coverage at or above 90%, and an isolated browser verification of an exact
  relaunch all pass before PR activity.

- **SC-070**: Quick Start projection, wizard state, and launch-request tests prove
  the durable predecessor id and owner survive model/reasoning selection into
  `LaunchConfig`, while mismatched lineage is rejected. Known durable predecessor
  and owner must not be dropped by a producer; genuinely unlinked launches and
  rejected-authority observation-only fallback remain allowed under AS02/04/05.
  Regression evidence: `quick_start_resume_and_continue_launches_carry_durable_lineage`
  in `crates/gwt/src/launch_wizard/launch_request.rs` asserts both exact predecessor
  id and linked owner after model/reasoning selection for Resume and Continue
  (1 test passed, 2026-09-28). Dropping either field fails these assertions.
  Existing cursor-change coverage is
  `quick_start_lineage_uses_the_durable_selection_after_step_cursor_changes`.

### Phase 79: Resume and Continue Skip Permission Fidelity (#3462)

#### Success criteria

- **SC-SPF-01**: Focused RED/GREEN tests cover built-in Resume, custom-agent
  Resume, Continue, Quick Start, previous-profile restoration, editable view
  state, and legacy Workspace Resume.

- **SC-SPF-02**: Existing positive baselines for Branch latest, Board origin,
  linked Continue, and startup restore remain green, and false-valued human
  launches remain unchanged.（一部置き換え、2026-12-27 に明記：許可の確認を飛ばす設定は、人が始める起動ではいつも有効とし、保存された無効の値も有効と読み替えるが、起動の経路ごとに保存した内容で始められることは有効。FR-1921-L3・FR-1921-L8）

- **SC-SPF-03**: A fresh isolated browser-check shows Resume/Continue manual
  setup with the editable toggle, the summary matches its value, and the user
  confirms the behavior before PR mutation.

### 2026-08-09 Amendment: Durable Board Delivery Recovery on current develop

#### Success Criteria

- **SC-071**: legacy serde、deterministic identity、exact replay、payload collision、concurrent retry、post-fsync refresh failureのcore testsがPASSする。

- **SC-072**: prepare/restart/replay、matching/foreign acknowledgement、stale revision、partial temp、response loss、privacy allowlist、terminal conflictのRecovery Store testsがPASSする。

- **SC-073**: Local exact deliveryとSlack/Teams/unconfigured zero-mutation fail-closed testsがPASSする。

- **SC-074**: Recovery Centerのpublic-safe projection、worktree-form/state filters、acknowledged Board deep-link、shared modal/ARIA/token contractのfrontend・Playwright testsとuser verificationがPASSする。（廃止、2026-12-27 に明記：Recovery Center の画面は作らず、起動や投稿の復旧は自動で行い、人の判断が要る物だけを判断キューに出す。#7007 項目151、specs/gui/gui-full-refresh.md「対象外」）

- **SC-075**: current merged commitでSPEC #1921 / #3384 / #1974のcanonical readback、full affected verification、coverage 90%以上、commit/push/PR/CI/review evidenceが揃う。

### 2026-08-13 Amendment: Manual Launch Generation Recovery (#3547)

#### Success criteria

- **SC-076**: no-holder genesis、Stopped/Interrupted、terminal window、dead runtime、missing holder、Completed/Blocked predecessor の focused RED/GREEN tests が exact Prepared/Ready/Active ordering を証明する。

- **SC-077**: exact local Live の Move / Stop-and-start / Cancel、remote/Unknown refusal、double action、concurrent relaunch、liveness revival、handshake in-flight、historical Prepared/aborted attempt の regression tests が PASS する。

- **SC-078**: Issue Monitor delivery、Continue Work、exact relaunch、unlinked/ephemeral launches の既存 behavior と focused isolation tests が PASS する。

- **SC-079**: Launch Wizard conflict phase の protocol、frontend unit、embedded contract、keyboard/focus/ARIA、Operator token、dark/light headed Chromium tests が PASS し、console/page error がない。

- **SC-080**: affected Rust/frontend suites、build、fmt、clippy、coverage 90%以上、tool-recorded verification、isolated browser-check、user confirmation、commit/push/PR/CI/review evidenceが揃う。

### 2026-08-13 Amendment: Grok Build Built-in Agent (#3557)

#### Success criteria

- **SC-081**: Agent descriptor/serde/detection/version probe、wizard option/capability、launch args、permission flag、versioned package runnerのfocused RED/GREEN testsがPASSする。

- **SC-082**: frontend contract、README parity、dark/light headed ChromiumのLaunch Agent確認がPASSし、console/page errorがない。

- **SC-083**: affected/full Rust・frontend suites、build、fmt、clippy、repository coverage 90%以上、tool-recorded verification、isolated browser-check、user confirmation、commit/push/PR/CI/review evidenceが揃う。

### 2026-08-14 Amendment: Grok Build Launch Profile and PM Integration (#3557 / #3431)

#### Success criteria

- **SC-084**: RED/GREEN tests prove Grok model/effort argv presence and omission across Normal/Continue/Resume, free-text model persistence, common effort selection, and existing-agent regression.

- **SC-085**: PM backend/frontend tests prove Grok picker visibility, profile persistence/readback, accurate pending restart state, explicit restart application, and Claude-compatible `$gwt-pm` materialization without a native `.grok` duplicate.（一部置き換え、2026-12-27 に明記：PM のツールとモデルは gwt がアカウントの並びから決めるので、選ぶ欄は出さないが、起動し直すまで変更が反映されないことの表示、人が選んだ時に起動し直すこと、Claude と共通の `$gwt-pm` を使うことは有効。specs/monitor/launch-resolver.md FR-025、specs/core/settings-and-profiles.md FR-037）

- **SC-086**: Full Rust/frontend verification, build/fmt/clippy, repository coverage at least 90%, isolated headed Chromium dark/light checks, app console/page error checks, and explicit user verification pass before PR mutation.

### 2026-08-24 Amendment: Codex Goals Launch Compatibility

#### Success criteria

- **SC-087**: Focused RED/GREEN launch-builder tests cover Normal / Continue / Resume, exact-once single-token config, strict-pair absence, and non-Codex isolation.（廃止、2026-12-27 に明記：Codex の起動には、始める時も続ける時も goals の指定を付けない（Codex がこの指定を廃止し、付けると起動できないため）。#4127）

- **SC-088**: Real CLI probes show Codex 0.116.0 and 0.149.1 both accept the tolerant config, while 0.116.0 reproduces the original strict-flag error.

- **SC-089**: Affected Cargo tests, format, clippy, build, diff review, and the user-visible launch verification handoff complete without changing unrelated launch behavior.

### 2026-08-29 Amendment: Codex Managed Worktree Trust Preflight (#3729)

#### Success criteria

- **SC-090**: Exact managed path の positive tests と、arbitrary/sibling/prunable/project-root/branch/linked-issue mismatch の negative tests が raw path trust を防ぐ。

- **SC-091**: Config unit tests が exact path、explicit untrusted、unrelated settings、idempotency、parse/type/lock/write errors、project/project と project/hook concurrency を証明する。

- **SC-092**: Host/Docker/JSON と Issue Monitor Normal/Resume integration tests が effective config、container path、pre-spawn fail-closed、hook opt-out independence、non-Codex/manual no-op を証明する。

- **SC-093**: Prompt classifier/daemon/Monitor tests が exact directory prompt の immediate `NeedsHuman` と slot release、および prose/partial/tool approval/unsupported provider の false-positive rejection を証明する。

- **SC-094**: Affected/full Cargo test、fmt、clippy、coverage 90%以上、isolated real Codex smoke、tool-recorded verification、commit/push/PR gate evidence が揃う。

### 2026-08-31 Amendment: Agent Process-Tree Resource Isolation (#3813)

#### Success criteria

- **SC-095**: Config, protocol, service, and frontend contract tests prove default-on migration, validation, roundtrip, partial-update preservation, and backend reconciliation for all resource fields.

- **SC-096**: Cross-platform focused tests prove policy mapping and a target-to-grandchild priority inheritance path; Windows tests prove Job CPU hard-cap configuration together with kill-on-close.

- **SC-097**: Launch integration tests prove direct and execution-bound AgentBootstrap routes are gated and policy-bearing, explicit `CARGO_BUILD_JOBS` wins, automatic calculation is deterministic, Docker receives the environment value, and Shell remains untouched.

- **SC-098**: Live evidence records N=0/1/3 samples and satisfies the 100ms and 3.0x-versus-N=1 p95 gates without console or page errors.

- **SC-099**: Affected/full Cargo and frontend suites, format, clippy with warnings denied, coverage at least 90%, isolated headed dark/light verification, diff/TODO review, commitlint, commit, and push complete before PR mutation. User verification remains mandatory for the Settings UI.

### 2026-09-11 Corrective Amendment: Codex Managed Worktree Trust Cleanup (#3729 / #4230)

#### Success criteria

- **SC-101**: Config unit tests prove exact removal, empty-table pruning, unrelated/explicit-untrusted preservation, idempotency, malformed/lock/write failure, Windows aliases, register/hook/revoke concurrency, and deterministic same-path register-versus-revoke/removal ordering.

- **SC-102**: Integration tests prove every gwt-owned worktree deletion path invokes the locked revocation/removal transaction, blocks deletion on revocation failure, preserves missing/prunable recovery, leaves retained/dirty worktrees untouched, and performs no project trust write for profile-supplied arbitrary `CODEX_HOME`.

- **SC-103**: A fresh isolated HOME/CODEX_HOME smoke proves register → managed delete returns project-entry count to baseline while hook trust independence remains intact; affected/full Cargo, fmt, clippy, coverage 90%以上、tool-recorded verification、commit/push、user/PR gate evidenceを揃える。

- **AC-1921-248**: Codex の新規、再開、保存済みの引数の起動すべてで、引数に `--config=check_for_update_on_startup=false` が1つだけある（FR-248）。
- **AC-1921-249**: 始まる前の担当の端末に更新の案内が 20 秒立っていたら、状態は Waiting になり、答える場所を出す。それより前に消えた問いは出さない。答えた後は Starting に戻り、始まった後の同じ画面では変わらない（FR-249）。
- **AC-1921-250**: 新しい文面の信頼の問いは、選択の位置や折り返しが変わっても同じ問いと見分ける。途中までの画面、文章の中の言葉、答えた後の画面、ほかのツールの画面は見分けない（FR-250）。
- **AC-1921-251**: 入力欄で 20 秒休んだ Codex は Idle になる。途中で作業や問いが出た時は、数え直す。hook が届いた後と、ほかのツールと、確かめを待つ起動では変わらない（FR-251）。
- **AC-1921-252**: 手で始めた担当は、gwt が予約した枝の、gwt が置く場所のフォルダーだけが信頼の対象になる。ほかの場所、プロジェクト自身、上のフォルダー、Git が知らないフォルダー、Docker は対象にならない。前からある枝を開いた時も、プロジェクトかその上のフォルダーが `untrusted` の時も、登録しない（FR-252）。
- **AC-1921-253**: Antigravity CLI の起動の引数に、gwt が作った作業フォルダー 1 つだけが `trustedWorkspaces` として入る。プロジェクト自身、上のフォルダー、課題の物でないフォルダー、Docker では入らない。本人の設定のファイルは作られず、変わらない。本人の `--settings` がある時は足さない（FR-253）。
- **AC-1921-254**: Issues から始めた担当では、gwt の置き場所と、番号付きの置き場所のフォルダーだけが信頼の対象になる。プロジェクト自身と、ほかの場所のフォルダーでは、登録せずに始まる（FR-254）。
- **AC-1921-255**: 質問の道具を呼んだ担当は、選択の画面が出たら Waiting になり、補助の担当がほかの道具を使っても Waiting のままで、画面が消えるか道具が終わると Running に戻る。道具を呼んでいない担当の画面に同じ形があっても変わらない（FR-255）。
- **AC-1921-256**: 新しい版の無い起動では、1 つのツールの新しい版を 1 回だけ尋ね、入れ直しをせず、待たせていた開始が通る。新しい版のあるツールは、今までどおり更新してから開始が通る。（検証方法：自動テスト。FR-256）
- **AC-1921-257**: Codex だけに新しい版がある起動では、Claude Code の PM と担当は版の確かめも待たずに、Grok の担当は確かめの後に始まる。Codex の PM と担当は、更新が終わってから 1 回だけ始まる。（検証方法：自動テスト。FR-257）
- **AC-1921-258**: PM を始めると、Codex では `config.toml` に、Claude Code ではその回のアカウントの `.claude.json` に、PM の部屋 1 つだけが入る。部屋がまだ無い最初の起動でも、続きからの起動でも同じになる。作業コピー、プロジェクト自身、ほかのアカウント、Docker では何も書かない。Codex の `untrusted` は変わらず、Claude Code の、部屋の `false` だけが変わる。ほかの Claude Code が書いている間は待ち、その変更も残る。（検証方法：自動テスト。FR-258）
- **AC-1921-259**: 前に信頼したリポジトリの置き方を gwt が変えた後、Claude Code と Codex は聞かずに始まる。gwt の記録が無い、別の本体、上のフォルダーだけの信頼、断った答えでは、何も書かない。（検証方法：自動テスト。FR-259）
- **AC-1921-260**: 信頼すると答えたリポジトリでは、Claude Code と Codex が、本体でも作業フォルダーでも、置き方を変えた後でも、聞かずに始まる。答えていないリポジトリと、`untrusted` のあるリポジトリでは、何も書かない。（検証方法：自動テスト。FR-260）
- **AC-1921-261**: 答えていないアカウントでは、gwt は PM もタスクも始めず、担当も取らず、ほかのアカウントが使えればそちらで始める。「はい」の後は、そのアカウントの Claude Code だけが注意を出さずに始まり、`settings.json` は 1 文字も変わらず、ほかのアカウントと、同じ場所に入り直した別の人は、また聞かれる。「いいえ」の後は、何も渡されずに始まる。答えると、待っていた PM が 1 回だけ始まる。Claude Code で受けていた時、オフの時、サインインしていない時は、聞かず、答えを待たない。手で始めたものは待たない。（検証方法：自動テスト。注意が出ないことは、本物の Claude Code 2.1.358 でも見た。FR-261）
- **AC-1921-262**: 前の版で使っていた PC を新しい版で開くと、前に答えた問いも、前に信頼したプロジェクトの問いも出ず、PM の返事から、新しいタスクの取り込み、gwt の開き直しまで進む。人が止めたタスクは止まったままで、頼んでいない担当は始まらない。信頼は、gwt が自分で作った所のほかに増えない（検証方法：前の版が残した家を開く `crates/gwt/tests/rehearsal`。家は版ごとに `older-home.mjs` で作り直す）（FR-258、FR-259）。
- **AC-1921-263**: 「はい」と「いいえ」のどちらも、アカウントの詳細に、答えた時と一緒に出る。取り消すと、そのアカウントだけが答え待ちに戻り、ホームで聞かれ、次の開始には何も渡らない。Claude Code で受けていたアカウントでは、そう出て、設定は変わらない。（検証方法：自動テスト。FR-262）
- **AC-1921-264**: 信頼を取り消すと、gwt が書いた分だけが Claude Code と Codex の設定から消え、ほかの中身は書く前と同じに戻る。その後の開始では何も書かれない。人がツールで答えていた分は残る。読めないファイルがあると、そのファイルの名前が出て、直した後にもう一度押すと消える。足したアカウントが引き継いだ分も消え、足したアカウントで人が答えていた分は残る。同じフォルダーを選び直すと、また聞かれる。（検証方法：自動テスト。FR-263）

## 非機能要件

原典の節ごとに、NFR の ID を持つ項目を原文どおり置く。

### Non-Functional Requirements

- **NFR-001**: Total agent detection for all known agents completes under 2 seconds.

- **NFR-002**: Version cache fetch runs asynchronously and does not block UI rendering.

- **NFR-003**: Cache file I/O uses atomic write (write to temp, rename) to prevent corruption.

- **NFR-004**: Quick Start history is bounded to 100 entries per branch to limit file size.

- **NFR-005**: Custom agent configuration changes are persisted immediately (no explicit save step).

### 2026-07-16 Amendment: Unified Agent Recovery v2

#### Non-Functional Requirements

- **NFR-R01**: Recovery writes on the user-input path must use bounded group commit for visible deltas while preserving the rule that already-forwarded root input and root binding are durable.

- **NFR-R02**: Tokens, checkpoint content, provider identifiers, and attachment data must use current-user-only permissions; bridge tokens must never appear in command arguments, URLs, Board posts, or logs.

- **NFR-R03**: Recovery and bridge failures must be actionable and fail closed for the affected Codex session without breaking other agents or non-agent process restore.

- **NFR-R04**: All migration, outbox, and replay operations must be idempotent under retry and process crash.

### 2026-07-26 Follow-up: Bounded startup Session writes

#### Non-Functional Requirement

- **NFR-R05**: Startup write amplification MUST be proportional to the number of actual Session lifecycle transitions, not the total number of persisted Session files.

### 2026-08-01 Amendment: Windows versioned agent package-runner safety

#### Non-Functional Requirements

- **NFR-WPR-01**: The selected policy MUST remain agent-specific and surgical.
  It MUST NOT change repository-wide runner order, repair Bun, delete broad npm
  cache state, inspect unrelated package layouts, or silently fall back.

- **NFR-WPR-02**: User-facing diagnostics and test receipts MUST identify the
  failed stage and presence-only security facts without exposing raw credential
  values, npm auth, full PATH contents, or forward tokens.

- **NFR-WPR-03**: Probe isolation MUST retain the current environment allowlist.
  Deterministic registry configuration MUST use an isolated
  `%USERPROFILE%\.npmrc`; it MUST NOT broaden inherited `NPM_CONFIG_*` values.

- **NFR-WPR-04**: Metadata and package probes MUST use their 15-second and
  120-second deadlines with process-tree cleanup. Repair is bounded to one
  verified directory and one retry.

- **NFR-WPR-05**: Exhaustive positive coverage MUST be deterministic. Public npm
  and authenticated provider behavior may gate local pre-PR smoke, but MUST NOT
  make ordinary CI nondeterministic.

### Phase 76 amendment: Codex Default-mode selection UI

#### Non-Functional Requirements

- **NFR-DMRI-01**: The change MUST remain surgical and reuse the existing
  canonical launch-argument boundary rather than introducing a new settings,
  persistence, or UI abstraction.

### 2026-08-13 Amendment: Manual Launch Generation Recovery (#3547)

#### Non-functional requirements

- **NFR-006**: conflict classification と successor preparation は owner-lease/CAS 境界、bounded liveness inspection、public-safe diagnostics を用い、二重 writer、GUI thread の長時間 blocking、秘密・private authority identifier の frontend/log 流出を防ぐ。

### 2026-08-13 Amendment: Grok Build Built-in Agent (#3557)

#### Non-functional requirements

- **NFR-007**: built-in identityとcapabilityの正本をdescriptor registryに保ち、frontend互換alias以外のconsumer-local agent一覧を増やさない。検出は既存非同期経路、起動は引数配列を使い、project trustを暗黙に拡張しない。

### 2026-08-14 Amendment: Grok Build Launch Profile and PM Integration (#3557 / #3431)

#### Non-functional requirements

- **NFR-008**: The implementation reuses existing launch-profile, reasoning control, PM profile, and managed-asset primitives. New provider-specific state or duplicate skill/hook sources are prohibited unless official compatibility is disproven.

- **NFR-009**: UI changes use existing Operator tokens and form primitives, keep English user-facing labels, and preserve keyboard/focus/accessibility behavior.

### 2026-08-24 Amendment: Codex Goals Launch Compatibility

#### Non-functional requirements

- **NFR-010**: The compatibility fix MUST use the existing Codex argument builder without adding a feature-probe subprocess, version threshold table, new cache field, or fallback runner policy.

### 2026-08-29 Amendment: Codex Managed Worktree Trust Preflight (#3729)

#### Non-functional requirements

- **NFR-011**: Security-sensitive trust scope は型と authoritative inventory で証明し、mutable boolean、path prefix、branch naming 単独の推測へ縮退しない。

- **NFR-012**: Config更新は crash-safeかつprocess間でlost-update-freeとし、userが明示したuntrusted stateを保護する。

- **NFR-013**: Typed fallback は generic liveness、tool approval、provider quota、resume conflict の既存分類と retry semantics を変更せず、additive wire compatibility を保つ。

### 2026-08-31 Amendment: Agent Process-Tree Resource Isolation (#3813)

#### Non-functional requirements

- **NFR-014**: The implementation MUST reuse the existing PTY start gate, ProcessGroup, WindowsJobObject, System Settings pipeline, and UI Trace. It MUST NOT add a command wrapper, polling governor, background scheduler, new daemon, affinity UI, or duplicate performance platform.

- **NFR-015**: Policy application and settings validation MUST fail before target execution or persistence respectively. Diagnostics MUST identify the failed policy stage without exposing environment values.

- **NFR-016**: Old configuration files and unknown-field-tolerant clients MUST continue to load. Added protocol fields MUST be optional where older senders can omit them.

### 2026-09-11 Corrective Amendment: Codex Managed Worktree Trust Cleanup (#3729 / #4230)

#### Decision rationale

- NFR-017 を維持し、worktree と launch-time effective config path の durable provenance は追加しない。Session、PM registration、branch inventory、orphan plan のいずれにも profile snapshot はなく、profile 変更・削除後の arbitrary `CODEX_HOME` は registry なしに exact 復元できない。

#### Non-functional requirements

- **NFR-017**: The corrective change MUST add no background daemon, timer, heuristic path sweep, or persistent trust registry. Security ordering is pre-delete fail-closed and all config mutation remains crash-safe and lost-update-free.

## 依存仕様

フロントマターの depends_on は空にしてある。次の仕様との関係（どちらが親か、記述の重なり）はレビューで確定する。

- custom-agents-removal（#7026）、agent-backends-removal（#7505）：本仕様の一部機能の廃止を定める（差異注記 (2)(3)）。
- agent-distribution-routes-and-setup（#3864）、settings-agent-management-surface（#5017）：本仕様を親として参照している。
- launch-wizard（#2014）：起動ウィザードの画面の owner。
- hermes-agent-alignment、opencode-agent-alignment：個別エージェントの契約。
- agent-interruption-lifecycle、launch-flow-responsiveness、managed-hooks-v2、terminal-emulation、workspace-persistence、pm-agent、issue-auto-improve-monitor ほか：本仕様（#1921）を参照している。参照元は specs/ に 20 ファイルある。
- Workspace／Work の継続（#2359、work-session-continuation）：Recovery と generation の境界を共有する。

## 変更履歴

- v1 r1（2026-12-07、#8149）：Issue #1921 から転記。原典はコメント格納型（`artifact:spec` 6 分割、2026-11-17）で、index マップが指す版を現行形とした。原典の節を保ったまま、項目を ID の種類で固定見出しへ機械的に振り分けた。現行との食い違い 6 件を差異注記として記録し、内容は原文どおりとした。
- v1 r2（2026-12-10、#8149）：位置づけを明記した（オーナー裁定：本ファイルは移行元の記録、正本は新仕様）。条文は変えていない。
- v2 r1（2026-12-26、#8149）：意味変更。FR-7496-2 に、起動ファイルへの PATH の追記の置き換えを明記した。文面は変えていない。
- v3 r1（2026-12-27、#8149）：意味変更。FR-086 に、作業の途中で正常終了した担当は窓を残すことを明記した。
- v3 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 30 件に、廃止または置き換えの印を付けた（SC-015、SC-017、SC-018、SC-019、SC-022、SC-024、SC-027、SC-028、SC-100、SC-034、SC-035、SC-036、SC-038、SC-039、SC-040、SC-041、SC-042、SC-043、SC-044、SC-045、SC-046、SC-047、SC-051、SC-055、SC-056、SC-057、SC-SPF-02、SC-074、SC-085、SC-087）。
- v4 r1（2026-12-27、#1921）：意味変更。始まる前に端末で止まる問いの決まりを足した（FR-248〜FR-251、AC-1921-248〜251）。フォルダーの信頼を自動で登録する範囲（FR-231）は変えていない。
- v5 r1（2026-12-27、#1921）：意味変更。手で始めた担当のうち、gwt が作った作業フォルダーだけを信頼の登録の対象にした（FR-252、AC-1921-252。FR-231 をその範囲で置き換え）。
- v6 r1（2026-12-29、#1921）：意味変更。`untrusted` のプロジェクトでの Codex の問いと、Codex 0.180 の文面も、フォルダーの信頼の問いと見分けることにした（FR-250）。
- v7 r1（2026-12-29、#1921）：意味変更。Issues から始めた担当の信頼の範囲を、gwt の置き場に限った（FR-254、AC-1921-254）。
- v8 r1（2026-12-29、#1921）：意味変更。Antigravity CLI にも、gwt が作った作業フォルダーだけを、その回の起動に限って信頼させることにした（FR-253、AC-1921-253）。
- v9 r1（2026-12-30、#1921）：意味変更。更新するツールが無い起動では、版を確かめた所で PM と担当の開始を通すことにした（FR-256、AC-1921-256）。
- v10 r1（2026-12-29、#7007）：意味変更。始まった後に担当が自分の道具で質問して待つ間を Waiting と出し、「Needs you」に数えることにした（FR-255、AC-1921-255）。Running のままで、待っている事に気付けなかった。
- v11 r1（2026-12-30、オーナー決定 2026-12-25）：意味変更。Hermes Agent、OpenClaw、OpenCode を候補に出す決まりを廃止とした。FR-1921-L1 に、版の固定（specs/core/tools-and-accounts.md の FR-040）への案内を足した。
- v12 r1（2026-12-30、#1921）：意味変更。更新するツールがある起動でも、更新しないツールで動く PM と担当は待たせないことにした（FR-257、AC-1921-257）。新しい版があった日に、PM の開始が 80 秒ほど後になっていた。
- v13 r1（2026-12-31、#1921）：意味変更。Codex で動く PM の部屋も、始める前に信頼を登録することにした（FR-258、AC-1921-258。FR-252 の対象外をその範囲で置き換え）。新しいプロジェクトの最初の PM が、人が答えるまで始まらなかった。
- v14 r1（2026-12-31、オーナー決定）：意味変更。Claude Code で動く PM の部屋も聞かずに信頼し、gwt が置き方を変えたリポジトリには前の答えを引き継ぐことにした（FR-258 の改定、FR-259、AC-1921-258 の改定、AC-1921-259。FR-252 をその範囲で置き換え）。PM と担当が、人が端末で答えるまで始まらなかった。
- v15 r1（2026-12-31、オーナー決定）：意味変更。初めてのプロジェクトを開く時に人が gwt の画面で答えた信頼を、始めるツールに伝えることにした（FR-260、AC-1921-260。FR-252 をその範囲で置き換え）。
- v16 r1（2026-12-31、オーナー決定）：意味変更。Claude Code の、確認なしで動かす時の注意を、アカウントごとに 1 回だけ gwt の画面で聞き、「はい」の時だけ起動の時に伝えることにした（FR-261、AC-1921-261。FR-258 の「gwt は答えない」を置き換え）。まだ答えていないアカウントでは、PM と担当が、人が端末で答えるまで始まらなかった。
- v16 r2（2026-12-31、#7007）：文面整備。前の版から上げた PC で何も聞かれない事の検証を足した（AC-1921-262）。決まりは変えていない。
- v17 r1（2026-12-31、まとめ役の指示）：意味変更。確認なしで動かす注意への答え（FR-261）と、プロジェクトを信頼した答え（FR-260）を、見て取り消せるようにした（FR-262、FR-263、AC-1921-263、AC-1921-264）。どちらも、答えた後に戻す道が無かった。
