---
id: runtime-daemon
title: Runtime Daemon (gwtd) — gwt front door と gwtd の責務分界・bundle 更新・状態語彙
area: core
version: 13
revision: 1
status: current
depends_on:
  - gwt-cli
  - hook-forward-bridge
  - skill-system-and-hooks
  - installer-and-update
issues:
  - 2077
  - 9051
  - 9064
  - 8631
supersedes_issues:
  - 2077
---

# Runtime Daemon (gwtd) — gwt front door と gwtd の責務分界・bundle 更新・状態語彙

> 転記注記：出典は Issue #2077 のコメントに格納された SPEC 本体（`artifact:spec`、2026-05-02 版が現行形）。原典は基底仕様（FR-001〜FR-014、NFR-001〜NFR-007、SC-001〜SC-006）に後続の follow-up / amendment が同居する複合 artifact であり、各追補は節見出しに日付と根拠を明記して取り込んだ。原典の成功基準 SC-001〜SC-017 は AC-001〜AC-017 へ、NFR-001〜NFR-007 は NF-001〜NF-007 へ、Issue #5688 の受け入れ基準 AC-5688-1〜4 / AC-5688-R1〜R3 は AC-018〜AC-024 へ、Issue #4193 の受け入れ基準 AC-4193-1〜5 は AC-025〜AC-029 へ対応づけた（原典のチェック欄は付けない）。FR は原典 ID を保持する。**原典の番号欠落**：2026-06-10 の re-baseline は FR-044〜FR-046 を定義するが、FR-037〜FR-043 は原典 artifact 内に現れない（欠番として記録し、補完しない）。原典の tasks 節と、Phase G の handler 分類表・2026-05-03 ステータスの PR series 一覧（実施記録）は転記対象外とし、Phase G の方針のみ設計節に要約する。親 SPEC は #1784。 原典の spec コメントは 4363518961（2026-05-02 作成、2026-10-23 最終更新）。v3 で、原典の ID なしの受け入れシナリオ（US-1〜US-11、43 件）を AC-030〜AC-072 として、ID なしの Amendment 本文の規範文（Issue #5688 の Amendment・Reopen、Issue #4193 の Amendment）を FR-047〜FR-053 として転記時に付番して取り込んだ（FR-047〜FR-053 は原典 ID ではない）。

## 目的と対象範囲

gwt の runtime を GUI プロセスから分離し、常駐デーモン gwtd を導入する際の責務分界を定義する。gwt は user-facing front door（GUI 起動、operator CLI、update entrypoint、daemon bootstrap）として残り、gwtd が agent session runtime、hook intake、runtime-state aggregation、coordination / live bridge の owner となる。配布と更新は gwt と gwtd を同梱した single bundle を単位とし、部分更新を許可しない。

## 対象外

- GUI 側の表示責務（各ウィンドウ SPEC の範囲）。
- hook relay の契約詳細（hook-forward-bridge、#2022 の範囲。本仕様は FR-009 / FR-010 相当の runtime 実装責務を #2022 から移管されて持つ）。
- Auto-update behavior, unknown subcommands, and launch-window identity defects remain outside this amendment.（原典 2026-10-23 Amendment（Issue #4193）の第 2 段落末尾）

## 用語

- **gwtd**：gwt の runtime daemon。GUI とは別プロセスで常駐する。
- **gwtctl**：エージェントとフックが使うコマンドの名前。今は `gwtd` と同じものを指す。常駐する gwtd と、使うたびに動くコマンドが同じ名前なのを分けるために付けた（#9051）。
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

### Edge Cases（原典、基底）

- gwtd が stale PID / stale socket / stale token のまま残っており、gwt が誤接続しそうになる。
- 同一 project で GUI と CLI と hook が短時間に同時起動し、daemon bootstrap が競合する。
- hook 側は短命プロセスなので、daemon への接続遅延や余分な process spawn が user-visible latency を悪化させる。
- hook timeout 調査では、stale config や余分な process spawn を悪化要因として扱い、handler 別 timing なしに直接原因へ断定してはならない。
- update 途中で gwt だけ先に置換され、gwtd が古いまま残る半更新状態を作ってはいけない。
- Docker / WSL / host の経路差分で gwt と gwtd の path 解決がずれる。
- 旧 managed hook 設定や PATH-less literal command が残る worktree でも、再生成で重複や drift を作ってはいけない。
- GUI を持たない CLI-only 実行でも gwtd bootstrap が成立する必要がある。

### Edge Cases（原典、2026-05-11 follow-up scope）

- `GWT_BIN_PATH = gwtd` (name-only) → `Path::parent` が `Some("")` → no-op。
- `GWT_BIN_PATH = /gwtd` (root direct child) → parent = `/` → 通常は実害ないので prepend してよい。
- 親 dir が既に `PATH` 先頭にある → no-op (順序変えない)。
- 親 dir が `PATH` の途中 / 末尾にある → 「先頭に移動」ではなく no-op (副作用最小化、profile order 保存)。
- `env_vars` に `PATH` キーが無い → 親 dir 単独で `PATH` を作成する (`prepare.rs:181` の `apply_to_parts` が profile を merge する前段で PATH が無い場合に備える)。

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

### 2026-10-17 Amendment / Reopen（Issue #5688）と 2026-10-23 Amendment（Issue #4193）

- **FR-047**: Synchronous process wrappers called from a Tokio runtime must not panic/abort the daemon. Run on a scoped std thread; thread creation failures return identifiable IO errors. Preserve plain sync, spawn_blocking, absolute deadlines, and tracing context.（原典 2026-10-17 Amendment（Issue #5688）の箇条 1。元は ID なし、転記時に付番）
- **FR-048**: An actual daemon must serve atomic Monitor status after startup and its first scan.（原典 2026-10-17 Amendment（Issue #5688）の箇条 2。元は ID なし、転記時に付番）
- **FR-049**: Connecting to an exited daemon owner reports the PID, observed exit, and supervisor restart recovery. Live/unknown owner failures remain fail-closed; never replay mutations.（原典 2026-10-17 Amendment（Issue #5688）の箇条 3。元は ID なし、転記時に付番）
- **FR-050**: The existing exclusive lifetime lease admits only one GUI/daemon scan driver. A GUI-held lease prevents daemon scanning. A successful fenced takeover must not report concurrent drivers solely from the previous driver/PID history.（原典 2026-10-17 Amendment（Issue #5688）の箇条 4。元は ID なし、転記時に付番）
- **FR-051**: The two nominal profile-save fixtures must not use real fsync latency as their success oracle. A missing authority fence with a previous GUI driver must clear only that driver, preserving profile/tuning/epoch before the subsequent profile transaction. Successful save advances the epoch once and emits its toast; epoch exhaustion keeps its exact business error and does not emit success.（原典 2026-10-17 Reopen（Issue #5688）の本文第 2〜4 文。元は ID なし、転記時に付番）
- **FR-052**: Noninteractive gwtd observations must fail closed at incompatible explicit runtime protocol or Monitor store schema boundaries. Compare protocol/schema integers rather than application version strings, and report actual and expected versions for older and newer incompatible peers. Existing unversioned Monitor preferences remain a known compatible legacy representation of schema 1. Newly written preferences carry the schema explicitly; unknown schema data must never be silently reset or overwritten, including recovery paths.（原典 2026-10-23 Amendment（Issue #4193）の第 1 段落。元は ID なし、転記時に付番）
- **FR-053**: A malformed pane inventory must fail instead of becoming an empty inventory. A valid empty inventory remains successful. Unknown Monitor inbox state values must surface as errors rather than disappearing from the status projection.（原典 2026-10-23 Amendment（Issue #4193）の第 2 段落第 1〜3 文。元は ID なし、転記時に付番）
- **FR-054**: コマンドを `gwtctl` の名前でも呼べる。gwt が起動するエージェントとシェルでは、`gwtctl` と `gwtd` のどちらでも、同じ操作、同じ入出力、同じ終了コードになる。フックの判定と、フックを gwt のものと見分ける処理も、2 つの名前を同じに扱う。名前の置き換えは 2 段階で進める。
- **FR-055**: 端末の出力は、gwtd が受け取るまでの分を席ごとに数える。4 MiB を超えて溜まったら、その席の読み取りを最長 0.5 秒待たせ、プログラムを遅い端末と同じように遅らせる。0.5 秒で空かなければ読み取りを続け、出力は捨てない。人の入力、停止、ほかの席の知らせは待たせない
- **FR-056**: gwtd は始まる時に、ほかの gwtd がそのプロジェクトの保存先を短い間だけ使っていれば、最長 5 秒待ってから進む。すでに別の gwtd が動いている時は、待たずに断る。
- **FR-057**: 端末の出力は、gwtd が届いたそばから解析し、端末への問い合わせにはすぐ答える。画面への報告は、席ごとに 150 ミリ秒に 1 回までにまとめる。前の報告から読める文が 1 行しか変わっていない時は、次の報告まで 150〜300 ミリ秒空ける。担当が考えている間に、秒数や色だけが動く状態の行のことである。この間の報告は、同じ gwtd の席どうしで、300 ミリ秒ごとの同じ時にそろえる（始まりの 1〜2 回は、そろわない事がある）。別々に送ると、報告のたびに gwtd と GWT と画面が起きるためである。2 行以上変われば、次からまた 150 ミリ秒に戻す。しばらく静かだった後の出力と、人が打ってから 1 秒の間の出力は、待たずに報告する。まとめても、文字は 1 つも落とさず、順番を変えず、画面の写しを渡した位置をまたいでつなげない。担当の画面は 1 秒に 30 回ほど書き直され、報告のたびに画面の全部を読んでいたためである。gwtd と GWT の間では、報告した画面の全部ではなく、同じ席の前の画面から変わった所だけを送る。何人かの担当が代わる代わる動いていても同じである。
- **FR-058**: 始めた gwtd が 60 秒より早く終わることが 3 回続いたら、次を始めるまでの間隔を 1 分、2 分、4 分、最長 5 分と空ける。60 秒より長く動いた後に終わった gwtd は、すぐ始め直す。人がプロジェクトの記録を直した時と、プロジェクトを開いた時は、待たずに始める。
- **FR-059**: 画面を Quit した時、まだ始まる途中で終わりの知らせを聞けない gwtd にも、終わりを伝える。画面は、知らせが届かなかったプロジェクトに印を残して、今までと同じ時間で終わる。画面のために始まった gwtd は、画面がつながっていない間その印を見て、つながりを待つ猶予（15 秒）を使わずに終わる。準備の途中で何かを待っていて 3 秒で終われない時は、そこで打ち切る。その間に次の画面が開いた時は打ち切らず、その画面のために動き続ける。前の gwtd から引き継ぐエージェントがいる時は打ち切らず、引き継いでから Quit として終わらせる。更新のための終わりでは印を残さない。次に開いた画面は、前の印を消す。人が自分で始めた gwtd は、印を見ない。
  - 段階 1（今）: `gwtctl` を足す。中身は、そのエージェントを起動した `gwtd`（`GWT_BIN_PATH`）を呼ぶ小さな入口で、`~/.gwt/bin` に置き、`gwtd` の場所の後ろで `PATH` に足す。中身に版や場所を書かないので、複数の版の gwt が同じホームを使っても壊れない。置けないときは記録だけ残し、起動は止めない。生成するフック、スキル、説明は `gwtd` のままにする。配布物に必須のファイルは増やさない。前の版からの更新が、ファイルの不足で失敗しないためである。
  - 段階 2: 生成するフック、スキル、説明を `gwtctl` に替える。先に、Docker の中と Windows のインストーラーでも `gwtctl` を使えるようにする。Codex のフックは、文字列が変わると信頼の確認がやり直しになるので、`GWT_BIN_PATH` を先に見る今の書き方を保ち、信頼の確認が増えない方法が決まるまで替えない。
  - 段階 3: コマンドとしての `gwtd` の呼び方を外す。既に動いているフックとエージェントが残っていないことを確かめ、オーナーの了承を得てから行う。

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
- **AC-014**: `gwtd pane list` and the WebView agree on `not-started` / `Not Started` for pre-lifecycle agent panes（原典 SC-014）。（一部置き換え、2026-12-27 に明記：状態の名前は `starting`（画面では `Starting`）に替わった。`gwtd pane list` と画面で同じ状態を出すことは有効。specs/workspace/work-session-continuation.md US-69・FR-370〜FR-373）
- **AC-015**: A prompt-waiting pane after `SessionStart` displays `Idle`, while a pre-`SessionStart` pane displays `Not Started`（原典 SC-015）。（一部置き換え、2026-12-27 に明記：`SessionStart` の前は `Starting` と出す。`SessionStart` の後に指示を待つ間を `Idle` と出すことは有効。specs/workspace/work-session-continuation.md US-69・FR-370）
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
- **AC-030**: Given gwtd is not running, when a user launches gwt GUI, gwt CLI, or a managed hook entrypoint, then gwt starts or connects to gwtd before runtime-dependent work proceeds.（原典 US-1 受け入れシナリオ 1。元は ID なし、転記時に付番）
- **AC-031**: Given gwtd is already running for the same project scope, when gwt launches again, then it reuses the existing daemon instead of spawning a conflicting second runtime.（原典 US-1 受け入れシナリオ 2。元は ID なし、転記時に付番）
- **AC-032**: Given the runtime work can be completed without opening a new window, when gwt serves as a hook or CLI front door, then no extra GUI window is created.（原典 US-1 受け入れシナリオ 3。元は ID なし、転記時に付番）
- **AC-033**: Given a managed hook invokes gwt hook runtime-state, coordination-event, workflow-policy, or forward, when the hook reaches the runtime boundary, then gwt delegates to gwtd and preserves the existing exit-code contract.（原典 US-2 受け入れシナリオ 1。元は ID なし、転記時に付番）
- **AC-034**: Given a gwt-launched agent session emits SessionStart, PreToolUse, PostToolUse, UserPromptSubmit, or Stop, when gwtd receives the event, then it updates runtime state and coordination surfaces without requiring direct GUI ownership in the hook process.（原典 US-2 受け入れシナリオ 2。元は ID なし、転記時に付番）
- **AC-035**: Given gwtd is unavailable, when a fail-open hook such as forward runs, then the hook remains non-blocking and exits successfully while recording diagnostics only.（原典 US-2 受け入れシナリオ 3。元は ID なし、転記時に付番）
- **AC-036**: Given gwt-managed Claude or Codex sessions are running, when hook events occur, then gwtd accepts the local authenticated payload and fans it out through the canonical live event path used by frontend clients.（原典 US-3 受け入れシナリオ 1。元は ID なし、転記時に付番）
- **AC-037**: Given both native WebView and browser clients are attached to the same project, when gwtd emits live runtime events, then both clients observe the same event stream and ordering contract.（原典 US-3 受け入れシナリオ 2。元は ID なし、転記時に付番）
- **AC-038**: Given a stale or invalid forward target is encountered, when gwt or gwtd evaluates it, then remote egress is refused and hook execution remains fail-open.（原典 US-3 受け入れシナリオ 3。元は ID なし、転記時に付番）
- **AC-039**: Given a new release is available, when gwt update or startup update check applies it, then both gwt and gwtd are updated together from the same package contract.（原典 US-4 受け入れシナリオ 1。元は ID なし、転記時に付番）
- **AC-040**: Given portable archives, installers, npm or bunx delivery, and Docker bootstrap all distribute the tooling, when a user installs or updates gwt, then the matching gwtd binary is included and version-aligned.（原典 US-4 受け入れシナリオ 2。元は ID なし、転記時に付番）
- **AC-041**: Given a rollback or failed update occurs, when the install flow recovers, then it does not leave gwt and gwtd at incompatible versions.（原典 US-4 受け入れシナリオ 3。元は ID なし、転記時に付番）
- **AC-042**: Given a local skill or hook uses GWT_BIN_PATH, when it invokes gwt, then gwt resolves daemon bootstrap and runtime delegation without requiring the skill to know gwtd details.（原典 US-5 受け入れシナリオ 1。元は ID なし、転記時に付番）
- **AC-043**: Given a Docker-backed agent session starts, when the container receives the mounted gwt entrypoint, then gwt can bootstrap or connect to the matching daemon contract without a second manually managed runtime binary path.（原典 US-5 受け入れシナリオ 2。元は ID なし、転記時に付番）
- **AC-044**: Given managed hooks and settings regeneration run, when they materialize command lines, then the outward-facing command surface remains gwt-first during the compatibility window.（原典 US-5 受け入れシナリオ 3。元は ID なし、転記時に付番）
- **AC-045**: Given Phase chain で 1 module ずつ抽出する、When 各 phase の PR を確認する、Then 1 module 抽出 + dispatch 経路 1 箇所のみ変更で blast radius 最小、既存 test を safety net として動作変更なしを保証している。（原典 US-6 受け入れシナリオ 1。元は ID なし、転記時に付番）
- **AC-046**: Given Phase 1〜6 完了後、When `crates/gwt/src/app_runtime/` ディレクトリを確認する、Then `board.rs` / `memory.rs` / `window.rs` / `migration.rs` / `agent.rs` / `wizard.rs` の 6 module + `mod.rs` 残部に分割されている。（原典 US-6 受け入れシナリオ 2。元は ID なし、転記時に付番）（一部置き換え、2026-12-27 に明記：メモの機能を製品から外したので、`memory.rs` は無い。ほかの処理を種類ごとに分けることは有効。specs/core/project-memo-store.md（#2007、廃止））
- **AC-047**: Given 各 phase の PR、When `cargo test -p gwt` / `cargo clippy --all-targets --all-features -- -D warnings` / `cargo fmt --check` を実行する、Then 全 pass で動作変更なし。（原典 US-6 受け入れシナリオ 3。元は ID なし、転記時に付番）
- **AC-048**: Given Phase 7 (optional) で mod.rs 残部 review を行う、When 残った handler を分類する、Then gwtd 側へ移行可能な handler (runtime-state / coordination-event / forward bridge 等) と GUI 専用 handler が identify されている。（原典 US-6 受け入れシナリオ 4。元は ID なし、転記時に付番）
- **AC-049**: Given gwt が agent session を launch する、when `install_launch_gwt_bin_env_with_lookup` が `env_vars[GWT_BIN_PATH]` を設定する、then 同じ呼び出し内で `Path::parent(GWT_BIN_PATH)` を `env_vars["PATH"]` の先頭に prepend する。`std::env::split_paths` / `std::env::join_paths` で OS-correct (`:` / `;`) に処理する。（原典 US-7 受け入れシナリオ 1。元は ID なし、転記時に付番）
- **AC-050**: Given agent process が起動し subprocess (例: bash) を spawn する、when 子プロセスで `command -v gwtd` / `command -v gwt` を実行する、then launching `gwt` と同一の parent dir に存在する binary が返り、version skew は起きない。（原典 US-7 受け入れシナリオ 2。元は ID なし、転記時に付番）
- **AC-051**: Given `LaunchEnvironment::apply_to_parts` が profile / host PATH (例 `/profile/bin:/usr/bin`) を `config.env_vars["PATH"]` に書き込み済みの状態、when prepend ロジックが評価される、then 既存 PATH エントリは順序保存のまま全て残り、profile PATH override は壊れない。（原典 US-7 受け入れシナリオ 3。元は ID なし、転記時に付番）
- **AC-052**: Given Docker runtime target、when `GWT_BIN_PATH=/usr/local/bin/gwtd` が設定される、then `/usr/local/bin` は container PATH に既に含まれるため dedup で no-op となり、PATH の二重登録は発生しない。（原典 US-7 受け入れシナリオ 4。元は ID なし、転記時に付番）
- **AC-053**: Given `GWT_BIN_PATH` の値が空文字 / 親 dir が取得不能 (`gwtd` のような name-only 値) / parent が `""`、when prepend ロジックが評価する、then no-op として `PATH` を変更しない。（原典 US-7 受け入れシナリオ 5。元は ID なし、転記時に付番）
- **AC-054**: Given a gwt-launched Claude or Codex pane has just emitted `SessionStart`, when pane status is rendered, then the pane shows `Idle`, not `Running`.（原典 US-8 受け入れシナリオ 1。元は ID なし、転記時に付番）
- **AC-055**: Given the user submits a prompt, when `UserPromptSubmit` fires, then the pane shows `Running`.（原典 US-8 受け入れシナリオ 2。元は ID なし、転記時に付番）
- **AC-056**: Given the agent executes tools, when `PreToolUse` or `PostToolUse` fires, then the pane remains `Running`.（原典 US-8 受け入れシナリオ 3。元は ID なし、転記時に付番）
- **AC-057**: Given the main agent turn finishes successfully, when `Stop` completes without a StopBlock, then the pane shows `Idle`.（原典 US-8 受け入れシナリオ 4。元は ID なし、転記時に付番）
- **AC-058**: Given a Stop hook is blocked by a managed skill continuation, when the hook returns StopBlock, then the pane remains `Running` instead of ending the turn as `Idle`.（原典 US-8 受け入れシナリオ 5。元は ID なし、転記時に付番）
- **AC-059**: Given an old runtime sidecar or session file stores `waiting` / `WaitingInput`, when gwt reads it, then gwt treats it as a compatibility alias and does not regress deserialization.（原典 US-8 受け入れシナリオ 6。元は ID なし、転記時に付番）
- **AC-060**: Given an agent window exists and its PTY/process is live, when no `SessionStart` or later hook state has been received, then user-facing surfaces show `Not Started`, not `Running` or `Idle`.（原典 US-9 受け入れシナリオ 1。元は ID なし、転記時に付番）（一部置き換え、2026-12-27 に明記：`Not Started` ではなく `Starting` と出す。`Running` や `Idle` と出さないことは有効。specs/workspace/work-session-continuation.md US-69・FR-370）（例外、2026-12-27：Codex は最初の hook を最初の番と一緒に出す。することを渡さずに開いて入力欄で休んでいる Codex は `Idle` と出す。specs/core/agent-management.md FR-251）
- **AC-061**: Given `SessionStart` is received, when pane status is rendered, then the pane shows `Idle`.（原典 US-9 受け入れシナリオ 2。元は ID なし、転記時に付番）
- **AC-062**: Given `UserPromptSubmit`, `PreToolUse`, or `PostToolUse` is received, then the pane shows `Running`.（原典 US-9 受け入れシナリオ 3。元は ID なし、転記時に付番）
- **AC-063**: Given a completed `Stop` is received without StopBlock, then the pane returns to `Idle`.（原典 US-9 受け入れシナリオ 4。元は ID なし、転記時に付番）
- **AC-064**: Given the window/session itself does not exist yet, then there is no pane status to display.（原典 US-9 受け入れシナリオ 5。元は ID なし、転記時に付番）
- **AC-065**: Given gwt materializes `.codex/hooks.json` for a worktree, when managed Codex hook trust is registered, then every generated gwt-managed hook state entry contains both `trusted_hash` and `enabled = true`.（原典 US-10 受け入れシナリオ 1。元は ID なし、転記時に付番）
- **AC-066**: Given a user or Codex config already has `enabled = false` for a hook state entry, when registration runs, then gwt preserves that explicit opt-out and does not force-enable it.（原典 US-10 受け入れシナリオ 2。元は ID なし、転記時に付番）
- **AC-067**: Given `.codex/hooks.json` also contains user-defined or modified hook commands, when registration runs, then only generated gwt-managed commands are trusted/enabled and user hooks remain untouched for Codex review.（原典 US-10 受け入れシナリオ 3。元は ID なし、転記時に付番）
- **AC-068**: Given Codex actually emits `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, and `Stop`, when gwt receives those events, then existing runtime hook handling updates Agent window status to `Running` during the turn and `Idle` after successful `Stop`.（原典 US-10 受け入れシナリオ 4。元は ID なし、転記時に付番）
- **AC-069**: Given no Codex hook event is emitted, then gwt must not mark the task complete by inferring status from PTY/process fallback; the bug remains a hook activation failure.（原典 US-10 受け入れシナリオ 5。元は ID なし、転記時に付番）
- **AC-070**: Given Phase H5 完了, when `app_runtime/` を確認する, then workspace 系 free function 群（`merge_active_sessions_into_projection` / `retain_live_workspace_agents` / `workspace_projection_for_current_resume` / `save_workspace_launch_projection` / `workspace_cleanup_candidate_for_projection` / `clear_workspace_cleanup_git_details_event` / `active_agent_summary_from_session` 等）が `workspace.rs` へ移動し、mod.rs からは委譲参照のみになっている。（原典 US-11 受け入れシナリオ 1。元は ID なし、転記時に付番）
- **AC-071**: Given 各検証コマンド, when `cargo test -p gwt --all-features` / `cargo clippy --all-targets --all-features -- -D warnings` / `cargo fmt --check` を実行する, then 全 pass で動作変更なし。（原典 US-11 受け入れシナリオ 2。元は ID なし、転記時に付番）
- **AC-072**: Given mod.rs の inline test, when workspace 系 test を確認する, then 対象 function と同じ `workspace.rs` 側の `#[cfg(test)]` に同伴移動している。（原典 US-11 受け入れシナリオ 3。元は ID なし、転記時に付番）
- **AC-073**: 起動したエージェントのシェルで `gwtctl` に JSON を渡すと、`gwtd` に渡したときと同じ結果と終了コードになる。（検証方法：自動テスト。FR-054）
- **AC-074**: `gwtctl` で呼んだ操作に、フックの判定が `gwtd` と同じ許可と拒否を返す。（検証方法：自動テスト。FR-054）
- **AC-075**: gwtd が受け取らない間に出力が上限を超えると、読み取りが待ち、受け取ると進む。ずっと受け取らない時も、決まった時間で進む。（検証方法：自動テスト。FR-055）
- **AC-076**: 保存先の短い処理が、設定の読み書きに使う時間より長く続いても、gwtd はその処理が終わると始まる。同じプロジェクトの gwtd がすでに動いていれば、始まらない。（検証方法：自動テスト。FR-056）
- **AC-077**: Linux で `gwtd` を起動した時に、画面の部品（GTK とその仲間）を読み込まない。（検証方法：`gwtd` が読み込む部品の一覧を調べる自動テスト。NF-008）
- **AC-078**: 一度に多く使って解放したメモリーは、`release` を呼んだ後にシステムへ戻る。（検証方法：Linux で、使う前後のメモリーを比べる自動テスト。NF-009）
- **AC-079**: 作業フォルダーの一番上で、断らない操作の前のフックを呼ぶと、Git を起動しない。フォルダーの外へ出る `cd` は断る。その下のフォルダーで呼ぶと Git に聞き、一番上へ戻る `cd` を通す。（検証方法：Git の呼び出しを記録する自動テスト。NF-008）
- **AC-080**: 10 ミリ秒ごとに書き続ける端末の出力が、150 ミリ秒に 1 回までの報告で、全部、書かれた順に届く。変わった行が 1 行だけの報告の後は 150〜300 ミリ秒、2 行以上変わった報告の後は 150 ミリ秒が、次までの間隔になる。1 行だけが動き続ける席の報告は、始まった時が違っても、300 ミリ秒ごとの同じ時にそろう。人が打った直後の出力は間隔を待たない。画面の写しを取った位置の前と後は、別の報告になる。（検証方法：自動テスト。FR-057）
- **AC-081**: 担当の操作の前と後のフックのうち、動いている担当がそのまま動いていることだけを伝える物は、プロジェクトの一覧とトレイの作り直しを急がせない。始まり、待ち、終わりを伝える物は、すぐに作り直させる。（検証方法：自動テスト。NF-010）
- **AC-082**: 出力の後に止まった gwtd には、最後の出力から 6 秒で聞く。出力が続く gwtd にも、30 秒に 1 回は聞く。（検証方法：自動テスト。NF-010）
- **AC-083**: すぐ終わる gwtd を 3 回始めた後は、始める確かめを何度流しても、間隔が過ぎるまで次は始まらない。長く動いた後に終わった gwtd は、待たずに置き換わる。（検証方法：自動テスト。FR-058）
- **AC-084**: 画面のために始まった gwtd は、だれもつながらないうちに Quit されると、準備の途中でも、待ち受けを始めた後でも、数秒で終わる。その後の gwtd は普通に始まる。人が始めた gwtd は残り、更新で終わる時は印が残らない。終わる前に開き直した画面がつながった gwtd は、終わらない。（検証方法：自動テスト。FR-059）
- **AC-085**: 16 の席が代わる代わる出力しても、2 回目からの報告は、前の画面から変わった所だけを運び、受け取った側で同じ画面に戻る。1 席分しか覚えない古い相手には、今までどおり、席が替わるたびに画面の全部を送る。（検証方法：自動テスト。FR-057）

## 非機能要件

- **NF-001**: daemon bootstrap と hook delegation は hook 実行の体感遅延を悪化させないこと（原典 NFR-001）。
- **NF-002**: local IPC は remote network egress を既定動作に含めないこと（原典 NFR-002）。
- **NF-003**: bundle update は gwt と gwtd の version skew を観測可能な steady state に残さないこと（原典 NFR-003）。
- **NF-004**: 既存 gwt hook surface の互換期間中は、managed hooks と skills が一斉更新を要求されないこと（原典 NFR-004）。
- **NF-005**: frontend clients は daemon 導入後も単一の live event source を共有し、client ごとに runtime source が分岐しないこと（原典 NFR-005）。
- **NF-006**: public `gwt hook ...` / `gwtd hook ...` hot path は、互換用 hidden helper のためだけに追加 process spawn を要求してはならない（原典 NFR-006）。
- **NF-007**: hook timing 診断は opt-in の side channel に記録し、Claude/Codex hook protocol の stdout/stderr を汚してはならない（原典 NFR-007）。
- **NF-008**: フックは担当の操作のたびに `gwtd` を 1 つ起動する。`gwtd` は、その操作に要らない物を、始まる時に読み込んだり作ったりしない。人に許可を求める画面（GTK）は、出す時に初めて読み込む。読み込めない時は、画面が無い時と同じく、許可しない。作業フォルダーの一番上で動いた時は、答えが決まっているので、一番上がどこかを Git に聞かない。
- **NF-009**: 本体（gwt）は、使い終わったメモリーを、1 分に 1 回、システムへ返す（Linux の glibc だけ）。起動やページを開いた時に一度だけ要った分を、動いている間ずっと持ち続けない。
- **NF-010**: 開いているプロジェクトの数だけ、同じ仕事を重ねない。全部のプロジェクトが共有する記録（セッション、担当の登録）の見張りは、本体に 1 つだけ置く。使い終わった実行の記録の片付けは、1 分に 1 回、どれか 1 つのプロセスが行う。中身が変わらない共有のファイルを書き直さない。本体は gwtd に、最後の返事、出力、フックから 6 秒の間何も届かない時に、動いているかを聞く。届き続ける時も、30 秒に 1 回は聞く（共有の登録の準備に失敗した gwtd は、聞かれた時にやり直す）。つながりが切れた時は、聞くのを待たずに分かる。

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
- v3 r1（2026-12-08、#8149）：原典（Issue #2077 の spec コメント 4363518961、2026-10-23 最終更新）と箇条単位で照合した。原典に同じ ID の無い 36 行（AC-001〜AC-029、NF-001〜NF-007）は原典の SC／NFR／AC-5688／AC-4193 の定義と同文で、差し替えは 0 件。転記されていなかった受け入れシナリオ 43 件（US-1〜US-11）を AC-030〜AC-072 として、ID なしの Amendment 本文の規範文 7 件（Issue #5688 の Amendment 4 箇条と Reopen、Issue #4193 の Amendment 2 段落）を FR-047〜FR-053 として原文で追加した。振る舞いに原典の Edge Cases 13 項目を、対象外に Issue #4193 Amendment の対象外 1 項目を追記した。
- v4 r1（2026-12-25、#9051、#9064）：コマンドの名前 `gwtctl` を足す FR-054 と、AC-073・AC-074 を加えた。常駐とコマンドの名前を分けることは、オーナーが 2026-12-24 に決めた。段階の分け方は、任された範囲での決定である。
- v5 r1（2026-12-25）：意味変更。受け取りが追いつかない出力でメモリーが増え続けないよう、読み取りを待たせる決まり（FR-055、AC-075）を足した。
- v6 r1（2026-12-26）：意味変更。始まる時に、ほかの gwtd の短い処理を待つ決まり（FR-056、AC-076）を足した。待たずにあきらめ、混んだ Windows で始まれないことがあった。
- v6 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 4 件に、廃止または一部置き換えの印を付けた（AC-014、AC-015、AC-046、AC-060）。文面は変えていない。
- v7 r1（2026-12-27、#8631）：意味変更。`gwtd` が始まる時に読み込む物の決まり（NF-008、AC-077、AC-079）と、使い終わったメモリーを返す決まり（NF-009、AC-078）を足した。担当 5 人の計測で、フックの起動の CPU が本体と gwtd の合計と同じくらいあり、本体のメモリーの約半分が使い終わった物だった（docs/perf/issue-8631/seats.md）。
- v8 r1（2026-12-27、#1921）：意味変更。AC-060 に、入力欄で休んでいる Codex の例外を足した。
- v9 r1（2026-12-28、#8631）：意味変更。端末の出力の報告をまとめる決まり（FR-057、AC-080）と、プロジェクトの数だけ同じ仕事を重ねない決まり（NF-010、AC-081、AC-082）を足した。担当 3 人の計測で、gwtd の CPU の大半が、書き直しのたびに画面の全部を読んで送る分だった（docs/perf/issue-8631/seats.md）。
- v10 r1（2026-12-28）：意味変更。つながらない gwtd を始め直す間隔を空ける決まり（FR-058、AC-083）を足した。記録を断られたプロジェクトで、gwtd が約 30 秒おきに始まっては終わり続けていたためである。
- v11 r1（2026-12-28、#6946）：意味変更。始まる途中の gwtd にも Quit を伝える決まり（FR-059、AC-084）を足した。起動してすぐ Quit すると、準備中の gwtd が約 45 秒残っていたためである。
- v12 r1（2026-12-29、#8631）：意味変更。状態の 1 行だけが動いている間は、端末の出力の報告を 300 ミリ秒に 1 回までにした（FR-057、AC-080）。何人かの担当が同時に動く時も、変わった所だけを送る決まり（FR-057、AC-085）を足した。
- v13 r1（2026-12-31、#8121）：意味変更。状態の 1 行だけが動く席の報告を、同じ gwtd の席どうしで同じ時にそろえた（FR-057、AC-080）。担当の数だけ、gwtd と GWT と画面が別々に起きていたため。印の動きの速さは変わらない。
