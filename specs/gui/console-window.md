---
id: console-window
title: Console ウィンドウ — 外部プロセス stdout/stderr の per-kind live tail surface
area: gui
version: 3
revision: 1
status: retired
depends_on:
  - notification-error-bus
  - logs-window
  - release-notes-window
issues:
  - 2809
supersedes_issues:
  - 2809
---

# Console ウィンドウ — 外部プロセス stdout/stderr の per-kind live tail surface

> 転記注記：出典は Issue #2809 の本文に格納された SPEC 本体（`artifact:spec`、本文格納型、ステータス completed、2026-05-28 Amendment「Agent launch failure visibility」を含む）。原典に ID 付きの受け入れ基準はないため、US-1 のシナリオ 1〜5 を AC-001〜AC-005 へ、US-2 のシナリオ 1〜3 を AC-006〜AC-008 へ、US-3 のシナリオ 1〜3 を AC-009〜AC-011 へ、US-4 のシナリオ 1〜2 を AC-012・AC-013 へ、SC-001〜SC-007 を AC-014〜AC-020 へ、Amendment のシナリオ 1〜3 を AC-021〜AC-023 へ対応づけた。FR-001〜FR-016 は原典 ID を保持する（FR-013〜FR-016 は 2026-05-28 Amendment）。原典に非機能要件の節はないため、非機能要件は「なし」と明記する。原典の tasks 節は転記対象外。
>
> 変更注記（v2、2026-12-07、変更要求ドラフト）：本仕様を retired にする。Console サーフェスは file-tree-console-surface-removal（#4174、PR #5572）で製品から撤去済みで、現行の到達可否は同仕様が正本である。本ファイルは当時の契約の記録として残す（spec-management FR-009）。根拠：再構築計画 §9.2（#8149 の作業指示に転記された文面）の 3 番。
> 決着（v3、2026-12-25）：次の「未整理の点」の 7 項目のうち、5 項目は specs/core/session-start.md へ引き継ぎ、FR-015 と AC-022 は廃止済みとした。以下は当時の記録である。
> 未整理の点：FR-013〜FR-016 と AC-021〜AC-023（2026-05-28 Amendment「Agent launch failure visibility」）は Console サーフェスではなくエージェントの起動ペインと端末表示の契約で、撤去の対象ではない。引き継ぎ先の仕様が決まっていないため、本ドラフトでは移していない。引き継ぎ先が決まるまで、この 7 項目は本ファイルの記述を参照する。`ProcessConsoleHub` の供給側は notification-error-bus（#1924）が所有し、撤去されていない（#4174 FR-007）。

## 目的と対象範囲

gwt は内部で多数の外部プロセスを起動する: `gh` CLI (PR / Issue 操作)、`git` CLI (branch / commit / worktree)、`docker` CLI (compose / pull)、agent bootstrap (Codex / Claude Code 起動スクリプト)、Python index runner (chroma_index_runner.py)。これらの stdout / stderr は SPEC-1924 (#1924) で導入された `ProcessConsoleHub` (PR #2792 で merge 済み) に集約される。Hub は kind ごとの ring buffer (5000 行) と `tokio::sync::broadcast::Sender<ProcessLine>` を保持し、line-level event は canonical log file には書かない (SPEC-1924 の FR / SC で規定済み)。

本仕様は **Console ウィンドウ** という新規 canvas surface の owner となる。Console ウィンドウは Logs ウィンドウ (#2019) とは分離した独立 window で、per-kind 5 タブ固定 (gh / git / docker / agent / runner) で live tail を提供する。

2026-05-28 Amendment は Agent launch failure visibility を追加する：Agent launch panes は startup と failure の間も terminal output を可視に保たなければならない。Launch status overlays は transient progress を表示してよいが、process が `error` または `stopped` に到達した後は terminal を覆ってはならない。terminal scrollback が、ユーザーが正確な launch command output を確認する主要な場所だからである。

## 対象外

原典の Out of Scope をそのまま保持する：

- **per-invocation tab の動的生成**: 高頻度 process (git status を workspace projection が毎秒実行する等) でタブが溢れる UX 問題があるため不採用。kind 別 5 タブ固定に倒す
- **xterm.js / vt100 統合**: Console window は readonly process-less surface のため不要。monospace `<div>` で十分
- **ANSI color rendering (CSS class via ansi-to-html)**: 当面 strip に倒す。将来 ansi-to-html 統合を検討するときは別 amendment / 別 SPEC
- **Process line の永続化**: ephemeral channel + ring buffer のみ。Console window を閉じると過去 line は失われる (ring buffer 上限を超えた古い line は破棄される)。canonical log file には summary event のみ (SPEC-1924 の FR / SC で規定済み)
- **gh / git / docker / agent / runner caller の `spawn_logged` 移行**: PR #2792 で gh は完了。git (252 site) / docker / agent / runner は別 PR (SPEC-1924 Phase C/D tasks)。Console window UI 単体は移行と独立に valuable
- **複数 Console window の同時起動**: canvas window framework は automatic に複数 instance を許す。frontend state は `consoleStateMap: Map<windowId, ...>` で per-window に分離するため衝突は起きない

## 用語

- **Console window**: 本仕様が責任を持つ canvas surface。`WindowPreset::Console` として登録され、`WindowSurface::Console` に mapping される
- **Process kind tab**: Console window 内部の固定 5 タブ。gh / git / docker / agent / runner それぞれが 1 つの tab を持つ
- **invocation header**: 1 process spawn ごとに tab 内に挿入される separator 行 (例: `$ gh pr list`)。spawn_id とラベルで識別
- **live tail**: ring buffer の現在内容を初期表示し、その後 broadcast subscribe で line が流入するたびに DOM に append する挙動
- **scroll follow**: tab ごとに「最下行に固定」モードと「手動 scroll」モードを切り替える状態。デフォルト on、user scroll で off

## 振る舞い

### US-1: 開発者が Console ウィンドウで kind 別に外部プロセス出力を見る

1. canvas で Console ウィンドウを開くと、5 タブ (gh / git / docker / agent / runner) が固定で並び、デフォルトでは gh タブが active になる。
2. Console ウィンドウが開いているとき、別の操作 (例: PR fetch) で gh CLI が起動されると、gh タブの content に `$ gh pr list` のような invocation header と stdout / stderr 行が live で append される。
3. gh タブに line が流入中、user が他のタブ (例: docker) をクリックすると、docker タブの ring buffer content が表示され、gh タブの append は背景で継続する (戻ったときに最新行が見える)。
4. Console ウィンドウを開く前に既に何件かのプロセスが実行されていた場合、ウィンドウを開くと ring buffer の最新 5000 行 / kind が初期表示される (snapshot replay)。
5. Console ウィンドウが開いているとき、backend WebSocket 接続が一時切断 → 再接続されると、ring buffer snapshot を再 fetch して current state に同期する。

### US-2: 開発者が Console ウィンドウで scroll follow を切り替える

1. Console ウィンドウの docker タブで line が live append されているとき、user が上方向に scroll すると、scroll follow が off になり、新規 line append で表示位置が動かなくなる。
2. scroll follow が off のとき、user が最下行近くに scroll し直すと、scroll follow が自動的に on に戻り、以降の新規 line で底に貼り付く。
3. scroll follow が off のとき、user がタブを切り替えても、戻ったときの scroll 状態は保持される (per-tab に独立)。

### US-3: 開発者が secret-safe な Console 表示で安心して画面共有する

1. gh CLI が verbose mode で stderr に `Authorization: Bearer <token>` を出力するとき、Console window に表示されると `Authorization: ***redacted***` として表示され、生 token は DOM に存在しない。
2. 上記の line が ring buffer に格納されるとき、`hub.snapshot_kind(ProcessKind::Gh)` を呼ぶと、返却される `ProcessLine.message` は redact 済み。
3. canonical log file (`~/.gwt/projects/<repo-hash>/logs/gwt.log.YYYY-MM-DD`) を `jq 'select(.target == "gwt.process.line")'` で抽出すると 0 件であること (line-level event は ephemeral channel のみ)。

### US-4: 開発者が ANSI escape sequence を含むプロセス出力を読みやすく見る

1. git CLI が color output を有効にして `\033[31mfatal: ...\033[0m` を stderr に出力するとき、Console window で git タブを開くと、ANSI escape は strip されて `fatal: ...` だけが表示される。
2. docker pull が `\rPulling [====>    ] 50%` を stdout に repeat で出力するとき、Console window で docker タブを開くと、CR で行分割されて最新進捗だけが見える (中間進捗で表示が flicker しない)。

### 2026-05-28 Amendment のシナリオ: Agent launch failure visibility

1. Windows Claude Code launch が session 初期化前に失敗したとき、agent window を開くと、pane は覆い隠す `Process exited with status 1` overlay だけではなく、command output と `[gwt] process exited with status <code>` を terminal 内に直接表示する。
2. fallback probing 中に `bunx @anthropic-ai/claude-code@latest --version` が失敗したとき、Console を `agent` タブで開くと、probe stderr が agent process stream に見える。
3. agent pane が detail 付きの `TerminalStatus(error)` を受けたとき、frontend が status を適用しても `.terminal-root` は可視のままで、`.terminal-overlay` は terminal の上に表示されない。

## 機能要件

- **FR-001**: Console ウィンドウは `WindowPreset::Console` として canvas に登録され、`WindowSurface::Console` に mapping される。canvas window の共通 contract (move / focus / arrange / stack / persistence) に準拠する。
- **FR-002**: Console ウィンドウ frontend は `crates/gwt/web/console-window.js` に実装され、`crates/gwt/src/embedded_web.rs::ROOT_JS_MODULE_ASSETS` に登録される。export marker は `createConsoleWindow`。
- **FR-003**: Console ウィンドウは 5 つの固定タブ (`gh` / `git` / `docker` / `agent` / `runner`) を持つ。`ProcessKind` enum との 1:1 mapping を保つ。
- **FR-004**: 各タブは初期表示時に `ProcessConsoleHub::snapshot_kind(kind)` で ring buffer の最新 5000 行を取得し、その後 `broadcast::Receiver<ProcessLine>` を購読して live append する。
- **FR-005**: 各タブは scroll follow 状態を独立に持つ。デフォルト on、user scroll up で off、最下行近くで自動 on。
- **FR-006**: tab 内では invocation 単位の境界として command label header 行 (`$ {label}`) を挿入する。spawn_id が変わったタイミングで挿入する。
- **FR-007**: `ProcessConsoleHub` から流入する line は SPEC-1924 の redaction (Authorization / token / gh\_ / ghp\_ / ghs\_ / ghu\_) と本 SPEC FR-008 の ANSI strip を経た plain text である。Console window 側で追加の sanitization は行わない。
- **FR-008**: `gwt-core::process_console::strip_ansi` module を新規追加し、CSI (`\x1b[...m`) / OSC / SGR シーケンスを正規表現で除去する。`spawn::forward_stream` で `redact_line` の直後に適用する。CR (`\r`) のみの progress 行は既存 split ロジックでそのまま処理する。
- **FR-009**: backend → frontend protocol に `BackendEvent::ProcessLine { kind, spawn_id, stream, message, timestamp }` を追加する。`crates/gwt/src/app_runtime/mod.rs` で `LoggingHandles.process_console_hub.subscribe()` を tokio task で受け、全 WebSocket client に fan-out する。
- **FR-010**: socket dispatcher は受信した `process_line` event を Console window と Logs window の両方に届ける。両 surface は同じ stream を独立に filter / render する。
- **FR-011**: Console window の persistence は既存 `crates/gwt/src/persistence.rs::PersistedWindowState` を流用する。新規 state は frontend `consoleStateMap` (activeKind / scrollFollow per kind) で管理し、永続化対象外。
- **FR-012**: Console window の user-facing copy は英語のみとする (SPEC-2019 NFR-002 / 既存 window convention に合わせる)。タブ label は `gh` / `git` / `docker` / `agent` / `runner`。
- **FR-013**: Host agent launch wrappers print a short, secret-safe launch banner into the terminal before invoking the agent command. The banner includes agent display name, working directory, runtime target, and sanitized command shape.（2026-05-28 Amendment）（引き継ぎ、2026-12-25：後継は specs/core/session-start.md FR-007。以後はそちらを正とする）
- **FR-014**: When the wrapped process exits non-zero, the terminal shows a final gwt-owned exit line with the actual exit code before the shell exits with the same code.（2026-05-28 Amendment）（引き継ぎ、2026-12-25：後継は specs/core/session-start.md FR-008。以後はそちらを正とする）
- **FR-015**: Package-runner probes for agent launch (`bunx` / `npx`) forward captured stdout/stderr into `ProcessConsoleHub` under the `agent` kind while preserving the canonical log policy that line-level process output is not written to the structured log file.（2026-05-28 Amendment）（廃止済み、2026-12-25 に明記：版を探すための bunx・npx の呼び出しは、版の選択とともに撤去と決まった（specs/core/agent-management.md FR-1921-L1・FR-1921-L2）。ほかの外部の命令の出力の扱いは specs/core/notification-error-bus.md が持つ。削除せず明記して残す）
- **FR-016**: Frontend terminal status handling keeps terminal content visible for `error` and `stopped` states. Status detail remains available through status chrome and copyable diagnostics, but no terminal-covering overlay may hide the scrollback.（2026-05-28 Amendment）（引き継ぎ、2026-12-25：後継は specs/core/session-start.md FR-009。以後はそちらを正とする）

## 受け入れ基準

- **AC-001**: US-1 シナリオ 1（5 タブ固定、gh タブがデフォルト active）を満たす。
- **AC-002**: US-1 シナリオ 2（invocation header と stdout / stderr 行の live append）を満たす。
- **AC-003**: US-1 シナリオ 3（タブ切替中も背景で append が継続する）を満たす。
- **AC-004**: US-1 シナリオ 4（ring buffer の snapshot replay）を満たす。
- **AC-005**: US-1 シナリオ 5（WebSocket 再接続時の snapshot 再 fetch による同期）を満たす。
- **AC-006**: US-2 シナリオ 1（scroll up で scroll follow が off になる）を満たす。
- **AC-007**: US-2 シナリオ 2（最下行近くで scroll follow が自動 on に戻る）を満たす。
- **AC-008**: US-2 シナリオ 3（scroll 状態が per-tab に保持される）を満たす。
- **AC-009**: US-3 シナリオ 1（`Authorization: ***redacted***` 表示、生 token が DOM に存在しない）を満たす。
- **AC-010**: US-3 シナリオ 2（ring buffer の `ProcessLine.message` が redact 済み）を満たす。
- **AC-011**: US-3 シナリオ 3（canonical log file に line-level event が 0 件）を満たす。
- **AC-012**: US-4 シナリオ 1（ANSI escape が strip され plain text のみ表示される）を満たす。
- **AC-013**: US-4 シナリオ 2（CR で行分割され最新進捗だけが見える）を満たす。
- **AC-014**: canvas で Console ウィンドウを開くと 5 タブ固定 (gh / git / docker / agent / runner) が描画される（原典 SC-001）。
- **AC-015**: 5 つの kind すべてで、`spawn_logged` 経由のプロセス出力が Console ウィンドウの対応タブに live append される (Playwright + manual smoke で確認)（原典 SC-002）。
- **AC-016**: ring buffer の snapshot replay が機能し、Console window を開いた時点で既に流れていた line も最新 5000 行 / kind まで見える（原典 SC-003）。
- **AC-017**: scroll follow が user scroll に応じて自動切替し、最下行近くで on に復帰する（原典 SC-004）。
- **AC-018**: ANSI escape sequence は表示時に strip されており、`\033` シーケンスが DOM 上に残らない（原典 SC-005）。
- **AC-019**: gh CLI verbose stderr で token を含む行が出ても、Console window 上は `***redacted***` で置換されている。canonical log file に line-level target の event が 0 件である (PR #2792 の既存 regression test `crates/gwt-core/tests/process_console_filter.rs` が守る)（原典 SC-006）。
- **AC-020**: Console window と Logs window を同時に開いた状態でプロセス出力が両 surface に届く (同じ broadcast を 2 つの subscriber が読む)（原典 SC-007）。
- **AC-021**: Amendment シナリオ 1（launch 失敗時に command output と exit line が terminal 内に直接表示される）を満たす。（引き継ぎ、2026-12-25：後継は specs/core/session-start.md AC-006。以後はそちらを正とする）
- **AC-022**: Amendment シナリオ 2（package-runner probe の stderr が agent process stream に見える）を満たす。（廃止済み、2026-12-25 に明記：版を探すための bunx・npx の呼び出しは、版の選択とともに撤去と決まった（specs/core/agent-management.md FR-1921-L1・FR-1921-L2）。ほかの外部の命令の出力の扱いは specs/core/notification-error-bus.md が持つ。削除せず明記して残す）
- **AC-023**: Amendment シナリオ 3（`TerminalStatus(error)` でも `.terminal-root` が可視で overlay が覆わない）を満たす。（引き継ぎ、2026-12-25：後継は specs/core/session-start.md AC-007。以後はそちらを正とする）

## 非機能要件

なし（原典に非機能要件の節はない。user-facing copy の英語のみ方針は FR-012 が担う）。

## 依存仕様

- 通知・エラーバス（`notification-error-bus`、#1924）：`ProcessConsoleHub` の domain layer の owner（PR #2792 で merged）。本仕様はその hub を購読する側であり、redaction と canonical log policy は #1924 の FR / SC が規定する。
- Logs ウィンドウ（`logs-window`、#2019）：同じ hub を読む並行 surface。SPEC-2019 Amendment (Process facet) は retain され、Logs window でも Process kind filter を実装する。Console window と Logs window は同じ hub を読むが用途が異なる。
- Release Notes ウィンドウ（`release-notes-window`、#2780）：同種の独立 window の実装パターン参照。

## 変更履歴

- v3 r1（2026-12-25、#8149）：引き継ぎ先が無かった FR-013・FR-014・FR-016・AC-021・AC-023 を specs/core/session-start.md へ引き継ぎ、FR-015・AC-022 を廃止済みとした。
- v2 r1（2026-12-07、#8149）：status を retired に変更。Console サーフェスは #4174 で製品から撤去済み。FR-013〜FR-016・AC-021〜AC-023 の引き継ぎ先は未定（変更注記）。
- v1（2026-12-04、#8148）：Issue #2809 から転記。シナリオ群と SC-001〜SC-007 へ AC 番号を付番した。US-1 シナリオ 5 は原典の一部文字が文字化けしていたため、文意（一時切断）から復元して転記した。
