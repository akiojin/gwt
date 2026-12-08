---
id: runtime-daemon
title: Runtime Daemon (gwtd) — gwt front door と gwtd の責務分界・bundle 更新・状態語彙
area: core
version: 2
revision: 1
status: current
depends_on:
  - gwt-cli
  - hook-forward-bridge
  - skill-system-and-hooks
  - installer-and-update
issues:
  - 2077
supersedes_issues:
  - 2077
---

# Runtime Daemon (gwtd) — gwt front door と gwtd の責務分界・bundle 更新・状態語彙

> 転記注記：出典は Issue #2077 のコメントに格納された SPEC 本体（`artifact:spec`、2026-05-02 版が現行形）。原典は基底仕様（FR-001〜FR-014、NFR-001〜NFR-007、SC-001〜SC-006）に後続の follow-up / amendment が同居する複合 artifact であり、各追補は節見出しに日付と根拠を明記して取り込んだ。原典の成功基準 SC-001〜SC-017 は AC-001〜AC-017 へ、NFR-001〜NFR-007 は NF-001〜NF-007 へ、Issue #5688 の受け入れ基準 AC-5688-1〜4 / AC-5688-R1〜R3 は AC-018〜AC-024 へ、Issue #4193 の受け入れ基準 AC-4193-1〜5 は AC-025〜AC-029 へ対応づけた（原典のチェック欄は付けない）。FR は原典 ID を保持する。**原典の番号欠落**：2026-06-10 の re-baseline は FR-044〜FR-046 を定義するが、FR-037〜FR-043 は原典 artifact 内に現れない（欠番として記録し、補完しない）。原典の tasks 節と、Phase G の handler 分類表・2026-05-03 ステータスの PR series 一覧（実施記録）は転記対象外とし、Phase G の方針のみ設計節に要約する。親 SPEC は #1784。

## 目的と対象範囲

gwt の runtime を GUI プロセスから分離し、常駐デーモン gwtd を導入する際の責務分界を定義する。gwt は user-facing front door（GUI 起動、operator CLI、update entrypoint、daemon bootstrap）として残り、gwtd が agent session runtime、hook intake、runtime-state aggregation、coordination / live bridge の owner となる。配布と更新は gwt と gwtd を同梱した single bundle を単位とし、部分更新を許可しない。

## 対象外

- GUI 側の表示責務（各ウィンドウ SPEC の範囲）。
- hook relay の契約詳細（hook-forward-bridge、#2022 の範囲。本仕様は FR-009 / FR-010 相当の runtime 実装責務を #2022 から移管されて持つ）。

## 用語

- **gwtd**：gwt の runtime daemon。GUI とは別プロセスで常駐する。
- **front door**：利用者と skill が接する入口としての gwt。gwtd の存在を隠蔽する。
- **bundle update**：gwt と gwtd を一体として更新する方式。部分更新（片方だけの更新）は許可しない。
- **app_runtime**：GUI 側の runtime 連携モジュール（`crates/gwt/src/app_runtime.rs`、後にディレクトリ化）。handler 種別ごとに段階分割する対象。

## 振る舞い

### US-1: gwt を入口にしたまま gwtd を内部起動できる (P0)

gwt を起動すると、gwtd 未起動時は内部で自動起動し、同一 project scope の既存 daemon があれば再利用する。利用者は gwtd の存在を意識しない。

### US-2: agent runtime と hook intake を gwtd に集約できる (P0)

agent session runtime、hook intake、runtime-state aggregation、coordination / live bridge の runtime ownership が gwtd 側へ集約される。

### US-3: forward bridge と live event source を daemon owner に揃えられる (P0)

forward bridge の owner は GUI 内部実装ではなく gwtd とし、frontend clients は単一の live event source を共有する。

### US-4: gwt と gwtd を 1 パッケージとして更新できる (P0)

`gwt update` と起動時更新チェックは bundle update を扱い、gwt と gwtd の部分更新を許可しない。

### US-5: skills と Docker からの入口を gwt に統一できる (P1)

skills と operator-facing scripts は gwt を入口として呼び続け、Docker / container runtime でも gwt の注入契約を維持する。

### US-6: app_runtime god module を handler 種別へ段階的に分割する (P1、2026-05-01 follow-up)

`app_runtime.rs`（当時 7,445 行）を handler 種別ごとの module へ段階的に分割し、各 phase は single module 抽出 + dispatch 経路 1 箇所のみ変更とする。

### US-7: agent shell から `gwtd` / `gwt` を直接呼べる (P1、2026-05-11 follow-up)

GWT_BIN_PATH の親ディレクトリを PATH 先頭へ prepend し、agent shell 内で `command -v gwtd` / `command -v gwt` が launching binary と同一実体を返す。

### US-8: Agent panes show Idle when no turn is active (P0、2026-05-21 follow-up)

Agent runtime state に `Idle`（process-alive、no-active-turn）を一級の状態として導入し、`Stopped` / `Error` と区別する。`SessionStart` と正常な `Stop` は `Idle` を生み、`UserPromptSubmit` / `PreToolUse` / `PostToolUse` は `Running` を生む。

### US-9: Agent panes distinguish pre-lifecycle from idle（2026-05-21 follow-up）

window status model に `Not Started`（live-process、pre-hook-lifecycle）を導入し、`Idle` / `Running` / `Stopped` / `Error` と区別する。

### US-10: Codex Agent panes update from real Codex hook events（2026-05-24 follow-up）

managed Codex hook の trust 登録で `trusted_hash` と併せて `enabled = true` を書き、Codex Agent window の状態が実際の Codex hook event からのみ変わるようにする。

### US-11: mod.rs の再肥大化を止め、次の単一責務 module を抽出する (P1、2026-06-10 re-baseline) — IMPLEMENTED (PR #3025)

`app_runtime/workspace.rs` を新設して workspace 系 handler を移し、以後の新規 handler は mod.rs へ直接追加しない。

## 機能要件

### 基底（2026-05-02 版）

- **FR-001**: gwt は user-facing front door とし、GUI 起動、operator CLI、update entrypoint、daemon bootstrap を担当しなければならない。
- **FR-002**: gwtd は agent session runtime、hook intake、runtime-state aggregation、coordination / live bridge の owner でなければならない。
- **FR-003**: gwt は gwtd 未起動時に内部自動起動し、同一 project scope の既存 daemon があれば再利用しなければならない。
- **FR-004**: daemon との IPC は local-only で認証トークン付きとし、project scope と runtime ownership を識別できなければならない。
- **FR-005**: 互換期間中の outward-facing managed hook surface は gwt hook ... を維持し、内部で gwtd へ委譲しなければならない。
- **FR-006**: runtime-state、coordination-event、forward bridge の runtime ownership は gwtd 側へ移されなければならない。
- **FR-007**: workflow-policy と block 系 hook は既存の exit code / block JSON 契約を維持したまま daemon-aware に整理されなければならない。
- **FR-008**: forward bridge の owner は GUI 内部実装ではなく gwtd とし、loopback-only / authenticated / fail-open 契約を維持しなければならない。
- **FR-009**: 配布物は gwt と gwtd を同梱した single bundle とし、installer、portable archive、npm / bunx、Docker bootstrap で同一契約を共有しなければならない。
- **FR-010**: gwt update と起動時更新チェックは bundle update を扱い、gwt と gwtd の部分更新を許可してはならない。
- **FR-011**: skills と operator-facing scripts は原則 gwt を入口として呼び続け、gwtd を直接知る必要があってはならない。
- **FR-012**: Docker / container runtime では gwt の注入契約を維持し、gwtd bootstrap の詳細は gwt が隠蔽しなければならない。
- **FR-013**: managed hooks regeneration と migration gate は gwtd 導入後も重複なく current contract に収束しなければならない。
- **FR-014**: 本 SPEC は少なくとも #1942、#2022、#2041、#1935、#2035 との owner boundary と follow-up 関係を明記しなければならない。

### 2026-05-01 Follow-up: app_runtime split

- **FR-015**: `crates/gwt/src/app_runtime.rs` (現 7445 行) を `crates/gwt/src/app_runtime/` ディレクトリ化し、handler 種別に応じて以下の module を持たなければならない: `app_runtime/board.rs`: Board entry / projection 関連 handler (`BoardPostRequest`、`post_board_entry_events` 等) `app_runtime/memory.rs`: memo note / memo persistence 関連 handler `app_runtime/window.rs`: floating window arrange / focus / drag / persistence 関連 handler `app_runtime/migration.rs`: workspace migration prompt / execute 関連 handler `app_runtime/agent.rs`: agent launch / session / lifecycle 関連 handler `app_runtime/wizard.rs`: clone wizard / launch wizard 関連 handler `app_runtime/mod.rs`: `AppRuntime` struct + 共通 dispatch + 残置 handler (推定 ~3000-3500 行)
- **FR-016**: 各 phase の PR は **single module 抽出 + dispatch 経路 1 箇所のみ変更** とし、blast radius を最小化しなければならない。複数 module を 1 PR で抽出してはならない。
- **FR-017**: 抽出された handler は新 module 内で `pub(crate) fn handle(&self, ...)` 形式の entry point を持ち、`mod.rs` の `handle_frontend_event` から委譲される構造としなければならない。
- **FR-018**: Phase 1 (Board handler 抽出) は SPEC-1974 Phase 9 で導入された `target_owners` passthrough 経路 (現 `app_runtime.rs:145-153, 756-773, 2297-2410`) を新 `app_runtime/board.rs` に移行し、SPEC-1974 FR-042 / FR-043 との整合を維持しなければならない。
- **FR-019**: Phase 7 (optional) で残部 review を行い、gwtd 側へ移行候補の handler (runtime-state aggregation、coordination-event lifecycle summary、forward bridge) を identify することで、SPEC-2077 主 scope (gwt → gwtd) の actionable plan を作る。

### 2026-05-11 Follow-up: GWT_BIN_PATH PATH augmentation

- **FR-020**: `install_launch_gwt_bin_env_with_lookup` (`crates/gwt-agent/src/prepare.rs` および `crates/gwt/src/launch_runtime.rs`) は `GWT_BIN_PATH` を `env_vars` に設定する際、その親ディレクトリを `env_vars["PATH"]` の先頭に prepend しなければならない。`LaunchRuntimeTarget::Host` と `LaunchRuntimeTarget::Docker` の両方に適用する。
- **FR-021**: prepend は dedup 必須 — 親 dir が既に `PATH` の任意位置に含まれる場合は no-op とし、重複追加してはならない。PATH 分解 / 再合成は `std::env::split_paths` / `std::env::join_paths` で行い、`:` / `;` の OS 区切り差を吸収しなければならない。
- **FR-022**: 親 dir が空文字 / 取得不能な場合は no-op とし、`PATH` を変更してはならない。既存 PATH エントリの順序は prepend 以外で変えてはならない (FR-005 互換期間中の outward-facing surface 不変原則と整合)。

### 2026-05-21 Follow-up: Agent lifecycle Idle status

- **FR-023**: Agent runtime state must include `Idle` as a first-class process-alive, no-active-turn state distinct from `Stopped` and `Error`.
- **FR-024**: `SessionStart` and successful `Stop` must produce `Idle`; `UserPromptSubmit`, `PreToolUse`, and `PostToolUse` must produce `Running`.
- **FR-025**: A Stop-blocked lifecycle must not persist `Idle` as the final state for that turn; it must remain or be restored to `Running`.
- **FR-026**: `Waiting` / `WaitingInput` wire values must remain readable as legacy aliases, but Claude/Codex normal lifecycle hooks must no longer emit them for completed turns.
- **FR-027**: UI surfaces that render agent runtime status, including pane list, Launch Wizard live sessions, status chips, Active Work agent cards, and Living Telemetry, must render and aggregate `Idle` correctly.
- **FR-028**: Live agent panes with no hook state yet must default to `Idle`; non-agent terminal windows must continue to follow PTY process status.

### 2026-05-21 Follow-up: Agent lifecycle pre-start Not Started status

- **FR-029**: The user-visible window status model must include `Not Started` as a live-process, pre-hook-lifecycle state distinct from `Idle`, `Running`, `Stopped`, and `Error`.
- **FR-030**: Agent preset windows with live PTY/process state and no hook lifecycle state must render as `Not Started` on initial workspace snapshots, pane CLI output, status chips, and telemetry.
- **FR-031**: `Idle` must be emitted only after the lifecycle reaches `SessionStart` or completed `Stop`; `Running` must remain limited to user/tool hook activity.
- **FR-032**: Existing persisted `Running` values for restored agent windows must not be treated as proof of active work when no hook lifecycle state exists.

### 2026-05-24 Follow-up: Codex managed hook activation for Agent status

- **FR-033**: Managed Codex hook trust registration must write `enabled = true` alongside `trusted_hash` for generated gwt-managed hook entries.
- **FR-034**: Registration must preserve an existing explicit `enabled = false` for the same hook state entry.
- **FR-035**: Registration must not use `--dangerously-bypass-hook-trust`, must not restore legacy `codex_hooks`, and must not add PTY/process fallback status inference for this issue.
- **FR-036**: Tests must cover generated hook enablement, explicit opt-out preservation, and user/modified hook isolation.

### 2026-06-10 Re-baseline: app_runtime split 現状計測と Phase H5

- **FR-044**: `app_runtime/workspace.rs` を新設し、workspace projection / resume / cleanup 系 handler とその同伴テストを移動しなければならない。dispatch 経路の変更は委譲呼び出しのみとする（FR-016 準拠）。
- **FR-045**: 以後の app_runtime 変更では、新規 handler を mod.rs へ直接追加せず、責務に対応する submodule へ追加しなければならない（mod.rs 再肥大化の再発防止）。
- **FR-046**: Phase H5 完了時に mod.rs の総行数を 20,000 行未満（production 部 9,000 行未満目安）へ縮小する。SC-007 の長期目標（mod.rs 残部 4,000 行未満）は Phase H1-H4（gwtd 移行）との合算で達成する。

> 番号欠落の注記：FR-037〜FR-043 は原典 artifact 内に現れない欠番である。本ファイルでは補完しない。

## 受け入れ基準

- **AC-001**: 新規 owner SPEC が runtime daemon split の canonical owner として参照され、#1942、#2022、#2041、#1935、#2035 との責務分界が明文化されている（原典 SC-001）。
- **AC-002**: gwt を入口にした GUI / CLI / hook / Docker session が gwtd bootstrap を前提にしても既存 user flow を維持できる（原典 SC-002）。
- **AC-003**: runtime-state、coordination-event、forward bridge、live runtime ownership が gwtd 側へ整理される設計が artifact 上で一貫している（原典 SC-003）。
- **AC-004**: update / packaging / installer 契約が gwt 単体更新から bundle update へ更新され、half-updated state を許可しない（原典 SC-004）。
- **AC-005**: skills と managed hooks の outward-facing command surface が gwt-first のまま migration plan を持つ（原典 SC-005）。
- **AC-006**: hook timeout が再発した場合、`GWT_HOOK_PROFILE_PATH` の handler timing で slow handler を特定でき、原因未確定のまま単一要因へ断定しない運用になっている（原典 SC-006）。
- **AC-007**: `crates/gwt/src/app_runtime/` ディレクトリ化 + 6 phase 完了後、`mod.rs` 残部が 4000 行未満に収まり、各 phase で抽出した module は単一責務 (1 handler 種別) を持つ（原典 SC-007）。
- **AC-008**: 各 phase の PR で `cargo test -p gwt` / `cargo clippy -- -D warnings` / `cargo fmt --check` が 全 pass で、動作変更なし (refactor の safety net)（原典 SC-008）。
- **AC-009**: Phase 1 (Board handler 抽出) 完了時、SPEC-1974 Phase 9 の `target_owners` test と Phase 10 の `>>` marker test が新 `app_runtime/board.rs` 経由で全 pass する（原典 SC-009）。
- **AC-010**: GUI 起動 (macOS app / dev binary / npm-bunx / Docker) のいずれの経路でも、agent shell 内で `command -v gwtd` と `command -v gwt` が launching binary と同一実体を返す。`prepare.rs` / `launch_runtime.rs` の unit test が prepend / dedup / empty guard / Host vs Docker / profile PATH preservation の 5 観点を網羅し、`crates/gwt/tests/managed_assets_test.rs` の `prepare_agent_launch_with` regression net が `env["PATH"]` の prefix を assert したまま GREEN を維持する。skill `${GWT_BIN_PATH:-gwtd}` 3 段フォールバックは不変（原典 SC-010）。
- **AC-011**: Launching an agent pane no longer shows a spinning/running state before the user submits work（原典 SC-011）。
- **AC-012**: After a normal agent response completes, `gwtd pane list` and the WebView status chip show `idle` / `Idle` while the pane remains open and reusable（原典 SC-012）。
- **AC-013**: Focused Rust and frontend tests cover launch, prompt, tool, successful stop, StopBlock, and legacy waiting aliases（原典 SC-013）。
- **AC-014**: `gwtd pane list` and the WebView agree on `not-started` / `Not Started` for pre-lifecycle agent panes（原典 SC-014）。
- **AC-015**: A prompt-waiting pane after `SessionStart` displays `Idle`, while a pre-`SessionStart` pane displays `Not Started`（原典 SC-015）。
- **AC-016**: Freshly materialized Codex sessions have hook state entries that are both trusted and enabled in Codex config（原典 SC-016）。
- **AC-017**: A fresh Codex Agent window status changes only from real Codex hook events; manual `gwtd hook event` invocation is not used as acceptance evidence（原典 SC-017）。
- **AC-018**: Obtain atomic Monitor status after an actual daemon's first scan（原典 AC-5688-1、Issue #5688 Amendment、2026-10-17）。
- **AC-019**: Sync spawn is safe in current-thread/multi-thread runtimes, preserving deadline, plain sync, and spawn_blocking behavior（原典 AC-5688-2）。
- **AC-020**: Dead-owner connection errors report cause and recovery（原典 AC-5688-3）。
- **AC-021**: Reject overlapping authority leases; avoid a false two-driver diagnosis after legitimate takeover（原典 AC-5688-4）。
- **AC-022**: Both reported profile-save tests pass ten consecutive instrumented executions with no retries（原典 AC-5688-R1、Issue #5688 Reopen、2026-10-17）。
- **AC-023**: Existing success and overflow fixtures exercise the driver-clear fence save first and retain their profile notification/epoch assertions（原典 AC-5688-R2）。
- **AC-024**: Original runtime safety, dead-owner diagnostic, authority exclusivity, and legitimate handover acceptance tests continue to pass（原典 AC-5688-R3）。
- **AC-025**: incompatible daemon/store versions fail before observation or mutation, with actual and expected protocol/schema versions（原典 AC-4193-1、Issue #4193 Amendment、2026-10-23）。
- **AC-026**: explicit protocol/schema versions distinguish older and newer incompatible data independently of application versions（原典 AC-4193-2）。
- **AC-027**: pane inventory decode failures cannot produce a successful empty list（原典 AC-4193-3）。
- **AC-028**: unknown inbox state values fail visibly（原典 AC-4193-4）。
- **AC-029**: regression tests cover both directions of incompatibility, genuine empty panes, invalid panes and unknown states（原典 AC-4193-5）。

## 非機能要件

- **NF-001**: daemon bootstrap と hook delegation は hook 実行の体感遅延を悪化させないこと（原典 NFR-001）。
- **NF-002**: local IPC は remote network egress を既定動作に含めないこと（原典 NFR-002）。
- **NF-003**: bundle update は gwt と gwtd の version skew を観測可能な steady state に残さないこと（原典 NFR-003）。
- **NF-004**: 既存 gwt hook surface の互換期間中は、managed hooks と skills が一斉更新を要求されないこと（原典 NFR-004）。
- **NF-005**: frontend clients は daemon 導入後も単一の live event source を共有し、client ごとに runtime source が分岐しないこと（原典 NFR-005）。
- **NF-006**: public `gwt hook ...` / `gwtd hook ...` hot path は、互換用 hidden helper のためだけに追加 process spawn を要求してはならない（原典 NFR-006）。
- **NF-007**: hook timing 診断は opt-in の side channel に記録し、Claude/Codex hook protocol の stdout/stderr を汚してはならない（原典 NFR-007）。

## 依存仕様

- gwt CLI（`gwt-cli`、#1942）：front door の CLI 部分と Agent session metadata の owner（FR-014 の境界対象）。
- Hook Forward Bridge（`hook-forward-bridge`、#2022）：hook relay と変換契約の owner。runtime 実装責務は本仕様側が移管を受けて持つ。
- スキルシステムとフック（`skill-system-and-hooks`、#1935）：managed hooks / skills の owner（FR-014 の境界対象）。
- インストーラとアップデート（`installer-and-update`、#2041）：bundle update 契約の実装側 owner（FR-009 / FR-010 と #2041 の FR-018〜FR-020 が対応する）。
- Issue #2035（未転記）：FR-014 の境界対象。front matter の depends_on には未転記のため入れず本文で言及する。
- SPEC #2920（未転記）：2026-05-28 の相互参照先（Tray-only Browser Front Door）。新規 FR は追加されていない。

## 設計

### Phase G review（2026-05-02、mod.rs 残部分類の方針要約）

原典の Phase G は app_runtime の残部 handler を分類した設計資料である。分類表そのものは転記対象外とし、方針のみを残す：

- **gwtd 移行候補（6 handler、runtime ownership 系）**：runtime-state aggregation、coordination-event lifecycle、forward bridge 等、状態所有を伴う handler は gwtd 側へ移行する候補とする。
- **GUI 専用残置（12+ handler、frontend dispatch / data load）**：表示に閉じる handler は GUI 側に残す。
- 移行 ordering は FR-016（single module 抽出 + dispatch 1 箇所）の制約下で段階的に行う。

### 状態語彙

runtime session の状態は `Not Started`（FR-029〜032）、`Idle`（FR-023〜028）、`Running`、`WaitingInput`（legacy alias として読み取り可、FR-026）、`Stopped`、`Error` を含む。UI 表示側の語彙整合は operator-design-system（#2356、FR-048〜FR-051）が所有する。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #2077 から転記。基底仕様（2026-05-02 版）に、app_runtime split（2026-05-01）、Phase G 分類（2026-05-02、設計資料）、GWT_BIN_PATH（2026-05-11）、Idle（2026-05-21）、Not Started（2026-05-21）、Codex hook（2026-05-24）、#2920 相互参照（2026-05-28）、re-baseline（2026-06-10、FR-044〜046。FR-037〜043 は原典欠番）、#5688 Amendment と Reopen（2026-10-17）、#4193 Amendment（2026-10-23）の各追補を帰属つきで取り込んだ。原典の 2026-05-03 ステータス節（Phase H1 GREEN の PR series と検証記録）は実施記録のため転記対象外とした。
- v2 r1（2026-12-08、#8149）：機能要件 2 行・受け入れ基準 0 行（計 2 行）の文面を、原典（Issue #2077 の spec コメント）の同じ ID の定義の全文に差し替えた。v1 の当該行は、ID は原典と同じだが文面が原典の切り詰め・要約になっていた（条件・識別子・後続の文の欠落）。ID・行末の注記・ほかの節は変更なし。
