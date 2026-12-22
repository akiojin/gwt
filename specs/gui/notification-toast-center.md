---
id: notification-toast-center
title: 通知トースト統一 — 共有 toast-host primitive と通知センター
area: gui
version: 3
revision: 1
status: current
depends_on:
  - operator-design-system
issues:
  - 3206
supersedes_issues:
  - 3206
---

# 通知トースト統一 — 共有 toast-host primitive と通知センター

> 転記注記：出典は Issue #3206 のコメントに格納された SPEC 本体（`artifact:spec`、コメント ID 5520078025、2026-09-03 版。コメント格納型）。2026-08-07 Current Baseline（normative）、Issue #5284 節（2026-10-12、normative）、Issue #3852 節（2026-10-22、normative）、Issue #6659 節（2026-11-04）、Issue #6729 節（2026-11-05）、Issue #6932 節（2026-11-09）、Issue #7520 節（2026-11-17、normative）を含む。受け入れシナリオ 1〜8 を AC-001〜AC-008 へ、成功基準 5 項目を AC-009〜AC-013 へ、各 Issue 節の受け入れを AC-014〜AC-020 へ対応づけた（原典のチェック欄は持ち越さない）。FR-001〜FR-021 は原典 ID を保持する（FR-019 は #3852 節、FR-020 は #6729 節、FR-021 は #7520 節）。原典に非機能要件の節はないため、非機能要件は「なし」と明記する。v1（FR-001〜FR-008）は PR #3234 で実装済み、v2 通知センター（FR-009〜FR-016）が Current Baseline 時点の current scope。配信証跡の詳細（PR・カバレッジ数値）は転記対象外とし、結論のみ状態注記に残した。

## 目的と対象範囲

gwt フロントエンドには `document.body` 直付けの floating 通知トーストが 4 系統存在した。特に右下に手動オフセット（bottom 18/66/122px）と手動 z-index（1000/1000/1001）で並ぶ 3 系統 — agent-completion-toast（離席中の完了通知）、attention-toast-stack（SPEC-2356 FR-040 のエージェント状態通知）、board-mention-toast（Board メンション）— は、同時発火すると互いに重なり得る構造的欠陥を持っていた。加えて autonomous-notifications（SPEC #3200 FR-034/035、右上・永続スクロールログ）が別実装で存在し、意図（一過性アラート vs 見返すログ）が異なっていた。

v1 では、これら floating 系統を 1 つの共有 primitive（`toast-host`）に集約し、重なりを構造的に解消し、Operator token・aria・挙動方針を一元化した。発火判定や gating を持つ controller は据え置き、primitive は pure DOM sink として切り出すことで回帰リスクを抑えた。

**2026-07-13 v2 改訂（通知センター化）**：v1 の「右上 log region（floating 永続スクロール）」運用に対し、同一インシデントの関連通知が右上と右下の 2 コーナーに分裂して表示され注意が分散するという UX 指摘がユーザーからあった。「後から見返すログ」を floating スタックで常時画面上に置くのは非標準であり、根因は通知履歴を保持する通知センターの不在である。gwt-discussion の結果、業界標準の「単一トーストコーナー（右下 transient） + 通知センター（ベル + 未読バッジ + ドロワー）」パターンへ再設計することで合意した。

Current Baseline（2026-08-07、normative。矛盾する場合は下位の旧本文・Addendum に優先する）：

- v1 shared `toast-host` / single transient corner is delivered by PR #3234. v2 notification center（history / bell / unread / drawer）は未実装で、FR-009..016 が current scope である。
- #3206 は通知の**保存・未読・表示・jump presentation** だけを所有する。runtime 状態の意味は SPEC #3340、confirmation の NeedsHuman handoff は Issue #3478、autonomous policy は SPEC #3200 から typed input として受け取る。
- `Agent finished`、provider の `DONE` / `MISSION`、window stop から Work Done を推測する taxonomy は現行契約ではない。notification history の canonical kinds は少なくとも `Stopped` / `Interrupted` / `NeedsHuman` / `Error` とし、上流 owner の typed state をそのまま表示する。
- project / cross-tab navigation は SPEC #3287、Issue detail jump は SPEC #3214 Phase 15 / Issue #3461 が owner。notification center は独自の project identity / Issue surface を作らない。
- controller の gating/dedup behavior は維持するが、特定ファイルの byte-identical diff ゼロを要件にしない。#3340/#3478 の typed event wiring に必要な変更は許容し、表示と発火 policy の境界を tests で固定する。

## 対象外

原典の Out of Scope をそのまま保持する：

- `issue-monitor-card__toast`（窓内 inline トースト）の変更。
- `update-cta.js` の `update-toast` の統合（別途検討）。
- 通知の発火判定 / gating ロジックの変更（controller は不変）。
- 新規通知種別の追加。
- desktop Notification 経路の変更。
- 通知履歴の GUI 再起動を跨ぐ永続化（v2 で明示的に対象外）。

## 用語

- **toast-host**: `document.body` に一度だけ mount する共有トースト基盤。名前付き region を提供する pure DOM sink。
- **region**: トーストの配置・スタッキング・寿命方針を束ねる単位。v2 では floating region は `alerts` の 1 つのみ（v1 の `log` region は通知センターに置換され廃止）。
- **alerts region**: 右下・transient・自動整列スタック。一過性の通知（完了 / 注意 / Board メンション）を集約する。
- **notification center（通知センター）**: operator-shell のベルアイコンから開閉するドロワー。全通知種別の session-scoped 履歴を newest-on-top で保持する「後から見返す」唯一のサーフェス。
- **bell / unread badge**: 共通ヘッダー常設の通知入口と、その未読表示。数字は未読の「判断」の件数、エラー印は未読の error の有無を表す（FR-009）。
- **push handle**: `push()` が返す制御オブジェクト `{ dismiss, update, element }`。
- **controller**: 通知の発火判定・dedup・gating を持つ既存ロジック（`createAgentCompletionNotifier` / `createAgentAttentionToaster` 等）。primitive へは移さない。

## 振る舞い

Primary User Story（v2）：オペレーターとして、離席中や作業中に発生する各種通知（エージェント完了・注意・Board メンション・autonomous イベント）は、右下の単一トーストスタックで一過性に表示され、すべての通知はベルの通知センターに履歴として蓄積されてほしい。floating な永続スタックが画面を覆い続けることなく、見逃した通知は未読バッジとドロワーで必ず拾えること。

エッジケース（v2 の実装調査 2026-07-15 で実コードから確定）：

1. **Issue Monitor ウィンドウが閉じている間の autonomous イベント**: `issue-monitor-surface.js` の `showToast` は `if (!mounted)` で early-return するため in-card には出ない。**履歴への記録は in-card 表示の成否から独立**していなければならない（FR-011）。
2. **連続発火（burst）の in-card 上書き**: `issue-monitor-surface.js` は単一の toast timer を共有するため、連続イベントは in-card では最後の 1 件しか見えない。**履歴には両方が別項目として残る**。dedup で潰さない。
3. **ウィンドウ削除時の attention 通知**: 対象ウィンドウが消えると alerts トーストは dismiss される（sticky error の孤児化防止）。**履歴からは消さない**。
4. **既に存在しないウィンドウへの jump**: 履歴項目を活性化しても対象ウィンドウが無い場合、jump は何も起こさない。このとき**履歴項目が消えてはならない**。FR-010 の削除経路は × と clear-all と cap 溢れの 3 つのみ。
5. **cap 超過**: 最古から落とし、落とした件数は保持する（dropped）。無音の切り捨てにしない。
6. **未知の level**: 既定 level へ正規化する（未知値で描画が壊れない）。
7. **desktop 通知経路を通ったイベント**: desktop 通知は既存の第 4 の fan-out 先。**履歴にも記録される**。
8. **ドロワーを開いている間に届いた通知**: 未読には積まない（既読状態のまま履歴の先頭に入る）。
9. **プロジェクト未読との独立**: 既存のプロジェクト単位未読と通知センターの未読は**別モデル**。ドロワーを開いてもプロジェクト未読は変化しない。

Issue #6659 節（2026-11-04）：The existing removed-window edge case applies to every Agent observed in the authoritative project/window snapshot, including windows never mounted in windowMap. Reconcile removed-window attention against the full project catalog at incoming snapshot ingestion; preserve windows in inactive tabs, current errors as sticky, per-window/flavor dedup and notification-center history. Do not change runtime truth or suppress initial errors.

Issue #6729 節の expected automatic-restore exclusions（2026-11-05）：Normal typed automatic restore exclusions observed after restart (closed_work_diagnostic_retained, execution_blocked, landed_worktree, monitor_stopped, unregistered_pm) must not publish LaunchFailure ledger errors or generate a new Error TerminalStatus. Unknown/unreadable/source_changed refusals and actual restore_launch_failed remain actionable. 加えて normal-exclusion parity として、GUI の既存 normal exclusion codes（empty_landed_worktree, completed_work_retained, launch_revoked, settled_execution, closed_issue, closed_issue_bookkeeping_warning, revoked_launch, lost_ownership）も共有 producer 分類で覆う。これらは既存の automatic-restore admission の判断であり、新しい launch failure ではない。

Issue #6932 節（2026-11-09）：Keep the raw errors.list ledger intact. Repeated failures with the same kind, stage and normalized message share one notification row with occurrence count and latest time. Normalize only volatile timestamps, elapsed durations and whitespace; retain Issue identities and different causes. Apply normalization only to grouping identity; retain the latest original non-stalled diagnostic text for display. Keep stalled display stable so volatile wrapper values do not rearm attention. Continued scan diagnostics (continued_with_stale_readback / continued_with_previous_candidates) are not red error notifications. Repeated scan-stalled wrappers of the same needs_human/prior failure do not rearm attention while the underlying diagnosis is unchanged. Agent Error attention disappears from Notifications after authoritative successor recovery or pane.close; unrelated ordinary history and current sticky errors remain unchanged.

## 機能要件

### v1（実装済み）

- **FR-001**: 共有 `toast-host` モジュール（`crates/gwt/web/toast-host.js`）を導入し、既存 `autonomous-notifications.js` の factory（mount / push / cap / dropped / clear）を一般化して実装する。
- **FR-002**: toast-host は floating region として `alerts`（右下・transient）を提供し、region は最初の push で lazy に `document.body` へ mount する。（v1 の `log` region 提供は v2 の FR-012 で廃止に改訂）
- **FR-003**: `push({ region, id?, level, title, body?, actions?, sticky?, timeoutMs?, dismissible?, role? })` を提供し、handle `{ dismiss, update, element }` を返す。`id` 指定時は in-place 置換（dedup）、未指定時は追加とする。
- **FR-004**: 右下 3 系統（agent-completion / attention / board-mention）を alerts region の `push` にマッピングし、各々の手動オフセット（18/66/122px）と個別 z-index 階層を撤廃して単一の自動整列スタックへ統合する。
- **FR-005**: （v2 で改訂）v1 の「autonomous-notifications を log region にマッピングし右上に永続表示する」要件は FR-012 に置換される。
- **FR-006**: 通知の発火判定・dedup・離席 gating（`createAgentCompletionNotifier` / `createAgentAttentionToaster` の lastFlavor 等）は controller 側に据え置き、toast-host は pure DOM sink に保つ。
- **FR-007**: 全 CSS は Operator Design System token のみを使用し（raw hex / rgb 禁止）、attention の collapse+fade dismiss と reduced-motion 縮退を維持する。level→accent rim は state token で表現する。
- **FR-008**: `issue-monitor-card__toast`（窓内 inline）は対象外とし不変とする。（`issue_monitor_toast` イベントの fan-out 先は v2 の FR-012 で「in-card + 通知センター履歴」に改訂）

### v2: 通知センター（2026-07-13 合意）

- **FR-009**: 共通ヘッダーに常設の通知入口（ベル）と未読表示を置く。バッジの数字は未読の「判断」の件数とし、0 件では出さない。未読に error を含むことは、数字とは別の印（state token の色と「!」の字形）で示す。判断も error も無く、ほかの未読だけがある場合は、件数を持たない小さな点で未読を示す。未読の総数・判断の件数・error の有無は、入口の読み上げ名とツールチップで読める。未読 0 件ではどの表示も出さない（Issue #8522 で改訂。#7007 項目211）。
- **FR-010**: ベルアイコンで通知センタードロワーを開閉する。ドロワーは全通知履歴を newest-on-top で表示し、件数 cap（既定値は plan 策定時に確定）、dropped 数保持、per-item dismiss、clear-all、level→accent rim を備える。
- **FR-011**: 全通知種別（agent completion / attention / board mention / autonomous Issue Monitor イベント）を通知センター履歴に記録する。右下 alerts への transient 表示は従来の発火条件・寿命ポリシー（error sticky 含む）を維持し、履歴記録はトースト表示の有無に依らず必ず行う。
- **FR-012**: `.autonomous-notifications`（右上 floating log region）を廃止する。`issue_monitor_toast` の fan-out を「in-card inline（FR-008、不変） + 通知センター履歴」に変更する。toast-host の `log` region 提供（v1 FR-002/FR-005）は本 FR で撤廃する。
- **FR-013**: 通知履歴は session-scoped in-memory とする。GUI 再起動を跨ぐ永続化は行わない。
- **FR-014**: 未読管理：ドロワーが閉じている間に記録された通知を未読として数え、ドロワーを開いたら既読化する。
- **FR-015**: ドロワー / ベルの CSS は Operator Design System token のみを使用し、既存 modal / alerts toast との z-index 階層を整理する（永続 UI が transient toast より不当に前面に出ない）。
- **FR-016**: controller（発火判定・dedup・gating）は据え置く。通知センターへの記録は toast-host と同様の pure sink（履歴 store + ドロワー描画）の追加で行い、既存 controller に分岐を持ち込まない。
- **FR-017**: Issue ウィンドウ（Issue Monitor の `last_error` バナー、`gh … rate_limited` などの読み込みエラー）を含む各 surface のエラーは、**通知センターの error 種別として記録するだけ**とし、surface 側には一切表示しない（赤帯もインジケータも置かない）。同一エラーの連続発生は key 単位で dedup して回数を積み、解消したら自動で既読に落とす。**ユーザー裁定 2026-09-04「Issue ウィンドウ自体にエラーを表示する必要はない / エラー表示は一箇所に集めた方が良い」により、2026-09-03 の『1 行の compact インジケータ』案を撤回する**（surface ごとの表示は v2 が解消したはずの通知の分散を再導入するため）。
- **FR-018**: 通知センターに記録するのは operator が対応しうる事象だけとし、窓を開いた・設定画面を出しただけで履歴が増えてはならない。agent completion / attention は agent pane（`presetSupportsWaitingStatus` が真の preset）に限定し、Settings / Board / Logs / Issue などの surface 窓は対象外とする（ユーザー指摘 2026-09-04「Settings 画面を出すだけで表示されたりしてます」）。controller 側に preset gate は無いため、gate は app.js の呼び出し位置に置く（FR-016 を維持）。

### 後続 Issue 節の追加要件

- **FR-019**（Issue #3852 節、2026-10-22）: an untyped info notice whose message is exactly `Issue Monitor launch requested` and has a positive Issue number updates one existing keyed notification row per Issue, using the established surface-notice primitive. Four repeated requests retain one row and one unread item; another Issue has its own row. Once dismissed, cleared or evicted, a later request creates a new row. No wall-clock suppression window, extra cache, persistence, or protocol change is needed. Errors, warnings and typed transitions retain ordinary additive history, even when repeated; these remain actionable evidence.（FR-011 の additive-history 契約を、繰り返される情報系 launch request に限って絞る）
- **FR-020**（Issue #6729 節、2026-11-05）: Error attention is raised only by the local runtime diagnostic terminal_status event, never by a persisted workspace/window_state projection alone. Existing local diagnostics replayed after browser reconnect remain actionable. A status-only error must not consume dedupe or reuse a prior Launching detail. Retryable launch failures clear earlier attention; starting/running/idle recovery clears the unresolved toast and unread status, retaining resolved history. Errors for the same linked Issue within one project share one toast/history row across window generations; delayed superseded-window frames cannot clear or revive the latest notice. After a full page reload, use the existing wire-only local runtime_started_at_ms only when both compared starts are known and one is strictly newer; never rank an unknown/null pre-spawn failure as oldest; unrelated Issues and projects remain separate. Agent status truth, Monitor controls, desktop intent policy, other attention flavors and shared Operator primitives stay unchanged.
- **FR-021**（Issue #7520 節、2026-11-17、normative）: a history row is one cause on one Issue or surface, at every level. Its identity excludes the parts that vary between occurrences of that cause: timestamps, durations and the steering request count. Errors and keyed surface notices name the cause with a key; other Issues notices use their level, title, Issue and normalized text. A recurrence increments the row's occurrence count, shows the latest text and time, moves the row to the top and re-arms unread.（#3852・#5016 AC-HS3・#6932 の amendment が収束する単一ルールであり、#3852 の「warnings は通常の additive history を保つ」という文は本 FR が supersede する）

差異注記（FR-011 / FR-016 の「履歴は dedup しない」の読み替え、#7520 節より）："The history does not dedup" (FR-011 / FR-016) means that no event is dropped or suppressed and that the sink adds no firing decision; it does not mean one row per event. Controllers and the Issues model still hand every event to the sink exactly once, so the model-seam test "identical notifications must not be coalesced" stays unchanged.

差異注記（FR-017 の Issue ウィンドウ表示、#5284 節 2026-10-12、normative）：Latest user direction supersedes the older Issue-window no-indicator wording in FR-017 and the inline-capacity Details placement of #5284 AC-1/2. Issue windows retain only a single-line status badge for each current capacity or error source. Activating a badge opens and focuses its keyed item in the existing bell notification center. The full actionable summary and collapsed deduplicated Details live only in that item. Manual-effective capacity is informational; intentional stop is not an error. Genuine Monitor, blackout, load and renderer failures remain reported. No new toast host, drawer or notification store is introduced. The existing keyed surface-error rows are generalized minimally to support info/warn severity, in-place latest-content replacement, collapsed details and opening a specific key. Repeated broadcasts with identical content do not create a row or an occurrence. Changed content reuses the same source key; dismissal/cap eviction and recurrence still work. Existing ordinary history, error occurrence counting, unread/resolution and focus return remain unchanged. Capacity assembly continues to group repeated reasons; the current producer is already correct.

状態注記：通知センターのドロワー内の行の作りはユーザー裁定（2026-09-05）でトリアージ案が採用された。#3852 節（AC-016）と #6659 節（AC-017）と #6729 節（AC-018）は原典で完了として記録されている。#6932 節（AC-019）と #7520 節（AC-020）の受け入れは原典時点で未完了のまま残る。2026-07-28 コメントで、本 SPEC は autonomous_mode における無人運用の最低要件になることが記録されている。

### #7007 設計項目からの統合（2026-12-05、バッチ B19）

- **FR-022**: 通知画面では、通知を「判断」「完了報告」「情報」の3分類で扱い、各通知に分類が読める形（分類のバッジ）を付け、分類ごとの件数を出す。同一の通知は1行にまとめ、その発生回数を併記する（履歴行への集約は FR-021 の単一ルールに従う）。分類は通知を出す側が決めて通知に必ず付け、表示側はその値をそのまま使い、レベルや種別から推測しない。分類の無い通知は「情報」とする。分類は `notice_category` で送り、OS 通知の既存項目 `category`（stopped／interrupted／error／needs_human）の名前・値・意味は変えない。更新前から開いているページがこの項目で受信可否を決めるためである。`notice_category` の無い OS 通知は `category` から分類を導く（Issue #8522）（#7007 項目211）。
- **FR-023**: 通知画面の案内文は、実在する設定項目（通知のタイミングと静かな時間）への案内に合わせ、実在しない設定項目への案内を置かない（#7007 項目140の是正単位 (k)）。

## 受け入れ基準

- **AC-001**: alerts 単一スタック（v1・実装済み）— 完了 / 注意 / メンションのトーストが同時に発火しても、右下の単一の管理スタックに newest-on-top で積まれ、手動オフセットに起因する重なりが発生しない（原典 受け入れシナリオ 1）。
- **AC-002**: 通知センター履歴（v2）— すべての通知（completion / attention / board mention / autonomous イベント）が通知センターに newest-on-top で累積し、件数 cap 超過は古いものから落として dropped 数を保持し、per-item dismiss と clear-all ができる（原典 受け入れシナリオ 2）。
- **AC-003**: 挙動保存 — attention の error=sticky / done=8s / needs_input=14s、completion=12s + 離席 gating、board-mention=8s、各 jump-to アクション、per-toast の aria role/live、level→accent rim、ウィンドウ単位 dedup が移行後も不変である。error sticky は v2 でも右下に残る(即対応が必要な失敗を見逃さない)（原典 受け入れシナリオ 3）。
- **AC-004**: controller 不変 — `createAgentCompletionNotifier` / `createAgentAttentionToaster` の dedup / gating ロジックは toast-host に移されず、`showToast` を注入したまま動作する（原典 受け入れシナリオ 4）。
- **AC-005**: 未読バッジ（v2）— ドロワーが閉じている間に通知が届くとベルに未読が表示される。数字は未読の「判断」の件数だけを数え、未読に error が含まれる場合は数字とは別のエラー印が出る。どちらも無い未読は点で示される。ドロワーを開くと既読化される（原典 受け入れシナリオ 5。Issue #8522 で改訂）。
- **AC-006**: 右上 region 廃止（v2）— autonomous イベントは右上 floating スタックに表示されず、通知センター履歴（+ Issue Monitor カード内 inline toast）に集約される。画面を長時間覆う floating 永続 UI が存在しない（原典 受け入れシナリオ 6）。
- **AC-007**: jump-to 保存（v2）— 通知センター内の履歴項目からも既存の jump-to（ウィンドウへ / プロジェクトタブへ / Board エントリへ）を起動できる（原典 受け入れシナリオ 7）。
- **AC-008**: エラーの単一集約（v2）— Issue ウィンドウで Monitor スキャン失敗や GitHub rate limit が発生しても surface には何も表示されず、ベルにエラー印が出て、内容は通知センターの履歴（error 種別・dedup 回数付き）から読める。解消すると当該履歴行は自動で既読になる（原典 受け入れシナリオ 8。ただし #5284 節の単一行 status badge への改訂は差異注記を参照）。
- **AC-009**: `bash scripts/run-frontend-unit-tests.sh` が GREEN（v1: toast-host の unit + 既存系統の contract test / v2: 通知センターの履歴蓄積・cap・未読カウント・既読化・clear-all の unit + `issue_monitor_toast` fan-out 変更の contract test）（原典 成功基準）。
- **AC-010**: `bash scripts/run-visual-tests.sh --project=chromium-dark crates/gwt/playwright/tests/toast-host.spec.ts` が GREEN（v1: alerts 単一スタック / v2: ベル + ドロワー表示、右上 floating region の非存在）（原典 成功基準）。
- **AC-011**: `cargo test -p gwt embedded_web` が GREEN（配信 + ROOT_MODULES 登録）（原典 成功基準）。
- **AC-012**: browser-check：同一インシデント発生時に floating トーストが右下のみに表示され、履歴が通知センターに揃うことを目視確認（User Verification Result: confirmed）（原典 成功基準）。
- **AC-013**: browser-check：Issue ウィンドウで Monitor スキャン失敗と rate limit を発生させ、赤帯が出ず compact インジケータ + 通知センター履歴（dedup 回数付き）になること、解消で自動既読になること（FR-017）（原典 成功基準。compact インジケータの扱いは #5284 節の差異注記を参照）。
- **AC-014**: #5284 AC-6 — Capacity and current Monitor errors reach the bell center, use one keyed item per source, update that item, and badges reach the exact item with keyboard or pointer（Issue #5284 節、2026-10-12）。
- **AC-015**: #5284 AC-7 — Remove Issue-owned inline warning/error detail blocks; inventory other windows and publish the remaining locations on #5284 without migrating them in this slice. Current load/render failure placeholders become one-line linked status badges so failure is still distinguishable from an empty list（Issue #5284 節）。
- **AC-025**: #5284 — existing Node monitor and notification-center suites; isolated checkout headed dark/light for the one-line badge, keyed notification replacement, collapsed/expanded diagnostics, severity changes, real errors, correct item focus, zero console/page errors. Keep Rust stop/persistence/producer regressions and required CI/auto-merge（原典 Issue #5284 節の Verification 段落。元は ID なし、転記時に付番）。
- **AC-016**: #3852 — four identical launch requests for Issue #3852 yield one history row; Issue #3853 remains separate; an error and a typed transition for the same Issue remain visible; dismissal/Clear all permits a subsequent request. The existing Operator tokens, shared drawer and accessibility contract remain unchanged. Verification uses notification fanout/center Node tests and the existing isolated-checkout toast-host Playwright scenario in headed Chromium dark/light with zero console/page errors. Runtime recovery and authority behavior remain owned by the existing execution/Monitor specifications and already delivered repairs（原典 AC-3852。検証は notification fanout/center Node tests と isolated-checkout toast-host Playwright scenario、headed Chromium dark/light、console/page error ゼロ）。
- **AC-024**: #3852 — The scoped launch-request notification behavior above passes Node and isolated headed dark/light checks and is delivered to develop（原典 AC-3852 の行の本文。AC-016 は同じ節の Acceptance 段落。原典で完了）。
- **AC-017**: #6659 — Unmounted and mounted removed-window attention is dismissed, repeated error snapshots stay deduplicated, restoration/removal cycles retain history, and isolated headed Chromium dark/light passes with zero console/page errors; delivery is confirmed against origin/develop（原典 AC-6659）。
- **AC-018**: #6729 — Timeout/retry recovery, foreign persisted Error with Monitor Off, and one hour of real-machine headed operation retain zero spurious/unresolved recovered error toasts, with true local errors still visible and grouped. Owner Issue #6729 AC-1..3 remain the delivery source of truth（原典 AC-6729）。
- **AC-019**: #6932 — Issue #6932 AC-1 through AC-5 are implemented, verified in focused Node tests and isolated headed Chromium dark/light with zero console/page errors, and delivered into origin/develop（原典 AC-6932。原典時点で未完了）。
- **AC-020**: #7520 — The steering aggregation above passes focused Node tests and isolated headed Chromium dark/light with zero console/page errors, and is delivered into origin/develop（原典 AC-7520。原典時点で未完了）。
- **AC-023**: #7520 — steering requests (1), (2), (3) for the same Issue and reason yield one row with count 3 and the latest text; another reason, another Issue and another level keep their own rows. No protocol, persistence or Monitor change is needed（原典 Issue #7520 節の Acceptance 段落。元は ID なし、転記時に付番）。

### #7007 設計項目からの統合（2026-12-05、バッチ B19）

- **AC-021**: 通知画面で各通知に分類（判断／完了報告／情報）のバッジが付き、分類ごとの件数が表示され、同一の通知は1行に発生回数つきでまとまっている（検証方法：通知画面の表示確認）（#7007 項目211）。
- **AC-026**: 通知を出す側が付けた分類（判断／完了報告／情報）が通知に必ず含まれ、表示側はレベルや種別にかかわらずその値を表示する。更新前から開いているページでも、OS 通知の 4 種類がすべて表示される（検証方法：Rust の送信形式テスト、同じ送信データを変更前と現行の受信処理に渡す単体テスト、通知センターの単体テスト）（Issue #8522）。
- **AC-022**: 通知画面の案内文が、実在する設定項目（通知のタイミング、静かな時間）への案内だけになっている（検証方法：通知画面と設定画面の表示確認）（#7007 項目140の是正単位 (k)）。

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

- operator-design-system（#2356、FR-040 attention toaster の出典）

その他の参照（front matter の depends_on には入れない）：issue-monitor-autonomous-mode（#3200、FR-034/035 autonomous notifications の出典で、本 v2 改訂に合わせて修正される）、canvas-window-usability（#3263、Current Baseline の discovery affordances）、#3340（未転記。runtime 状態の意味の owner）、#3287（未転記。project / cross-tab navigation の owner）、autonomous-work-model（#3214、Issue detail jump はその Phase 15 / Issue #3461）、Issue #3478（confirmation の NeedsHuman handoff）、Issue #5284 / #3852 / #6659 / #6729 / #6932 / #7520（各節の owner）。

## 設計

原典の Related Artifacts（コード所在）：`crates/gwt/web/toast-host.js`（v1 実装済み・再利用）、`crates/gwt/web/autonomous-notifications.js`（v2 で廃止）、`app.js`（issue_monitor_toast fan-out / showAgentCompletionToast / showAttentionToast）、`operator-shell.js`（ベル + ドロワー追加先）、`board-logs-surface.js`、`styles/app.css`。Plan は本 SPEC の plan セクション（v2 改訂に伴い gwt-plan-spec で再生成すること）とされた。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #3206 から転記。受け入れシナリオ・成功基準・後続 Issue 節の受け入れへ AC 番号を対応づけた。
- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B19 として、項目211 と項目140の是正単位 (k) を統合し、FR-022・FR-023・AC-021・AC-022 を追記した。対応表は specs/MIGRATION.md を参照。
- v2 r1（2026-12-08、#8149）：原典（Issue #3206 のコメント 5520078025）と箇条単位で照合し、後続の文・括弧書きが落ちていた受け入れ基準 2 件（AC-003・AC-016）の文面を原典の全文へ差し替え、仕様に無かった Issue 節の受け入れ 3 件（Issue #7520 節の Acceptance → AC-023、原典 AC-3852 の行 → AC-024、Issue #5284 節の Verification → AC-025）を足した。
- v3 r1（2026-12-22、#8522）：ベルのバッジを未読総数から「判断」の件数へ変え、エラーの有無を別の印に分けた（FR-009・AC-005・AC-008）。分類は出す側が決めることを FR-022 と AC-026 に加えた。
