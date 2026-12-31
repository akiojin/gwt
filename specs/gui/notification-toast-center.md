---
id: notification-toast-center
title: 通知トースト統一 — 共有 toast-host primitive と通知センター
area: gui
version: 25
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
- 通知の発火判定 / gating ロジックの変更（controller は不変。`issue_monitor_toast` を alerts にも出すこと（FR-027）は、受け取り側の表示先の追加であり、発火判定は変えない）。
- 新規通知種別の追加。
- desktop Notification 経路の変更（配送の決まりは project-per-browser-tab が持つ。本仕様は、許可を求める帯と状態の表示、どの知らせをいつ出すかの設定を持つ。FR-029、FR-031）。

## 用語

- **toast-host**: `document.body` に一度だけ mount する共有トースト基盤。名前付き region を提供する pure DOM sink。
- **region**: トーストの配置・スタッキング・寿命方針を束ねる単位。v2 では floating region は `alerts` の 1 つのみ（v1 の `log` region は通知センターに置換され廃止）。
- **alerts region**: 右下・transient・自動整列スタック。一過性の通知（完了 / 注意 / Board メンション）を集約する。
- **notification center（通知センター、通知画面）**: 共通ヘッダーのベルから開く画面。プロジェクトのほかの画面（課題、モニターなど）と同じ場所に出し、ほかの画面を覆わない。全通知種別の session-scoped 履歴を newest-on-top で保持する「後から見返す」唯一のサーフェス。本文書に残る「ドロワー」は、v4 からこの画面を指す（FR-010）。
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
8. **通知画面を開いている間に届いた通知**: 未読のまま履歴の先頭に入る。行ごとに既読にする（FR-014、v4 で改訂）。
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

- **FR-009**: 共通ヘッダーに常設の通知入口（ベル）と未読表示を置く。バッジの数字は未読の「判断」の件数とし、0 件では出さない。未読に error を含むことは、数字とは別の印（state token の色と「!」の字形）で示す。判断も error も無く、ほかの未読だけがある場合は、件数を持たない小さな点で未読を示す。未読の総数・判断の件数・error の有無は、入口の読み上げ名とツールチップで読める。未読 0 件ではどの表示も出さない（Issue #8522 で改訂。#7007 項目211）。スマホの幅（600px 以下）ではベルを絵だけで描き、件数と印は絵の角に重ねる。印がいくつ付いても、隣のボタンを画面の外へ押し出さない。
- **FR-010**: ベルで通知画面を開く。もう一度押すか Esc で、開く前に見ていた画面へ戻る。通知画面は全通知履歴を newest-on-top で表示し、件数 cap（100 行）、per-item dismiss、clear-all、重さの印を備える。cap で落とした件数は保持し、一覧の末尾に文で示す。画面を分けて表示しているとき、ほかの区画に焦点がある間の Esc はその区画のもので、通知画面を閉じない（v4 で、右から重なるドロワーからこの形へ改訂）。
- **FR-011**: 全通知種別（agent completion / attention / board mention / autonomous Issue Monitor イベント）を通知センター履歴に記録する。右下 alerts への transient 表示は従来の発火条件・寿命ポリシー（error sticky 含む）を維持し、履歴記録はトースト表示の有無に依らず必ず行う。
- **FR-012**: `.autonomous-notifications`（右上 floating log region）を廃止する。`issue_monitor_toast` の fan-out を「in-card inline（FR-008、不変） + 通知センター履歴」に変更する。v4 から、分類が「判断」と「完了報告」の知らせは、右下の alerts にも一過性で出す（FR-027）。toast-host の `log` region 提供（v1 FR-002/FR-005）は本 FR で撤廃する。
- **FR-013**: 通知履歴は、ページの読み込み直しと GUI の再起動を跨いで残す（中身は FR-032。v4 で、session-scoped in-memory から改訂）。
- **FR-014**: 未読管理は行ごとに行う。記録された通知は、画面を開いているかどうかに依らず未読とし、点と太字で示す。その行を押すか、詳しい内容を開くと既読になる。「Mark N as read」で、しまった物（FR-048）のほかをまとめて既読にできる。解消した失敗は自動で既読になる（FR-017）。画面を開いただけでは既読にしない。開いただけで既読にすると、まだ答えていない判断の件数がベルから消え、どれが新しいかも分からなくなるため（v4 で改訂）。
- **FR-015**: 通知画面 / ベルの CSS は Operator Design System token のみを使用する。通知画面は通常の画面の層に置き、重なりの順序を持たない。
- **FR-016**: controller（発火判定・dedup・gating）は据え置く。通知センターへの記録は toast-host と同様の pure sink（履歴 store + ドロワー描画）の追加で行い、既存 controller に分岐を持ち込まない。v7 から、課題の知らせと担当の注意の発火判定は gwt の本体が持ち、ページの controller（`createAgentAttentionToaster`）は廃止する（FR-036、FR-038）。
- **FR-017**: Issue ウィンドウ（Issue Monitor の `last_error` バナー、`gh … rate_limited` などの読み込みエラー）を含む各 surface のエラーは、**通知センターの error 種別として記録するだけ**とし、surface 側には一切表示しない（赤帯もインジケータも置かない）。同一エラーの連続発生は key 単位で dedup して回数を積み、解消したら自動で既読に落とす。課題のスキャンの失敗と「動く担当がいない」状態は、v7 から gwt の本体の一覧が持つ（FR-038）。**ユーザー裁定 2026-09-04「Issue ウィンドウ自体にエラーを表示する必要はない / エラー表示は一箇所に集めた方が良い」により、2026-09-03 の『1 行の compact インジケータ』案を撤回する**（surface ごとの表示は v2 が解消したはずの通知の分散を再導入するため）。
- **FR-018**: 通知センターに記録するのは operator が対応しうる事象だけとし、窓を開いた・設定画面を出しただけで履歴が増えてはならない。agent completion / attention は agent pane（`presetSupportsWaitingStatus` が真の preset）に限定し、Settings / Board / Logs / Issue などの surface 窓は対象外とする（ユーザー指摘 2026-09-04「Settings 画面を出すだけで表示されたりしてます」）。controller 側に preset gate は無いため、gate は app.js の呼び出し位置に置く（FR-016 を維持）。

### 後続 Issue 節の追加要件

- **FR-019**（Issue #3852 節、2026-10-22）: an untyped info notice whose message is exactly `Issue Monitor launch requested` and has a positive Issue number updates one existing keyed notification row per Issue, using the established surface-notice primitive. Four repeated requests retain one row and one unread item; another Issue has its own row. Once dismissed, cleared or evicted, a later request creates a new row. No wall-clock suppression window, extra cache, persistence, or protocol change is needed. Errors, warnings and typed transitions retain ordinary additive history, even when repeated; these remain actionable evidence.（FR-011 の additive-history 契約を、繰り返される情報系 launch request に限って絞る）
- **FR-020**（Issue #6729 節、2026-11-05）: Error attention is raised only by the local runtime diagnostic terminal_status event, never by a persisted workspace/window_state projection alone. Existing local diagnostics replayed after browser reconnect remain actionable. A status-only error must not consume dedupe or reuse a prior Launching detail. Retryable launch failures clear earlier attention; starting/running/idle recovery clears the unresolved toast and unread status, retaining resolved history. Errors for the same linked Issue within one project share one toast/history row across window generations; delayed superseded-window frames cannot clear or revive the latest notice. After a full page reload, use the existing wire-only local runtime_started_at_ms only when both compared starts are known and one is strictly newer; never rank an unknown/null pre-spawn failure as oldest; unrelated Issues and projects remain separate. Agent status truth, Monitor controls, desktop intent policy, other attention flavors and shared Operator primitives stay unchanged.
- **FR-021**（Issue #7520 節、2026-11-17、normative）: a history row is one cause on one Issue or surface, at every level. Its identity excludes the parts that vary between occurrences of that cause: timestamps, durations and the steering request count. Errors and keyed surface notices name the cause with a key; other Issues notices use their level, title, Issue and normalized text. A recurrence increments the row's occurrence count, shows the latest text and time, moves the row to the top and re-arms unread.（#3852・#5016 AC-HS3・#6932 の amendment が収束する単一ルールであり、#3852 の「warnings は通常の additive history を保つ」という文は本 FR が supersede する）

差異注記（FR-011 / FR-016 の「履歴は dedup しない」の読み替え、#7520 節より）："The history does not dedup" (FR-011 / FR-016) means that no event is dropped or suppressed and that the sink adds no firing decision; it does not mean one row per event. Controllers and the Issues model still hand every event to the sink exactly once, so the model-seam test "identical notifications must not be coalesced" stays unchanged.

差異注記（FR-017 の Issue ウィンドウ表示、#5284 節 2026-10-12、normative）：Latest user direction supersedes the older Issue-window no-indicator wording in FR-017 and the inline-capacity Details placement of #5284 AC-1/2. Issue windows retain only a single-line status badge for each current capacity or error source. Activating a badge opens and focuses its keyed item in the existing bell notification center. The full actionable summary and collapsed deduplicated Details live only in that item. Manual-effective capacity is informational; intentional stop is not an error. Genuine Monitor, blackout, load and renderer failures remain reported. No new toast host, drawer or notification store is introduced. The existing keyed surface-error rows are generalized minimally to support info/warn severity, in-place latest-content replacement, collapsed details and opening a specific key. Repeated broadcasts with identical content do not create a row or an occurrence. Changed content reuses the same source key; dismissal/cap eviction and recurrence still work. Existing ordinary history, error occurrence counting, unread/resolution and focus return remain unchanged. Capacity assembly continues to group repeated reasons; the current producer is already correct.

状態注記：通知センターのドロワー内の行の作りはユーザー裁定（2026-09-05）でトリアージ案が採用された。v4 の行の作り（FR-025）は、2026-12-25 に決まった全体のモックがこれに代わる。重さを色と形の両方で示す決まりは引き継ぐ。#3852 節（AC-016）と #6659 節（AC-017）と #6729 節（AC-018）は原典で完了として記録されている。#6932 節（AC-019）と #7520 節（AC-020）の受け入れは原典時点で未完了のまま残る。2026-07-28 コメントで、本 SPEC は autonomous_mode における無人運用の最低要件になることが記録されている。

### #7007 設計項目からの統合（2026-12-05、バッチ B19）

- **FR-022**: 通知画面では、通知を「判断」「完了報告」「情報」の3分類で扱い、各通知に分類が読める形（分類のバッジ）を付け、分類ごとの件数を出す。画面の文言は、判断を「Needs you」、完了報告を「Finished」、情報を「Info」とする（v17 で変更。ほかの画面と同じ言葉にした）。件数は「All」と3分類のタブに出し、タブを選ぶとその分類だけに絞る。同一の通知は1行にまとめ、その発生回数を併記する（履歴行への集約は FR-021 の単一ルールに従う）。分類は通知を出す側が決めて通知に必ず付け、表示側はその値をそのまま使い、レベルや種別から推測しない。分類の無い通知は「情報」とする。分類は `notice_category` で送り、OS 通知の既存項目 `category`（stopped／interrupted／error／needs_human）の名前・値・意味は変えない。更新前から開いているページがこの項目で受信可否を決めるためである。`notice_category` の無い OS 通知は `category` から分類を導く（Issue #8522）（#7007 項目211）。
- **FR-023**: 通知画面の案内文は、実在する設定項目（通知のタイミングと静かな時間）への案内に合わせ、実在しない設定項目への案内を置かない（#7007 項目140の是正単位 (k)）。

### 全体のモックに合わせた画面（v4、2026-12-25）

- **FR-024**: 履歴は、通知の最新の時刻が属する日（閲覧しているブラウザの現地時刻）ごとに「Today」「Yesterday」、それより前は日付の見出しで分け、見出しに件数を添える。日は新しい順、同じ日の中は履歴の順を保つ。
- **FR-025**: 1行は、未読の点、重さの印、題、本文、分類の札、プロジェクト名と課題番号、発生回数、時刻、消すボタンで作る。プロジェクト名と課題番号は、題の中ではなく下段に出す。端末全体の知らせは「This computer」と出す。詳しい内容か2回以上の発生がある行だけに開くボタンを置き、開くと詳しい内容と、起きた時刻ごとの記録を示す。重さの印は、色だけでなく形でも区別する。
- **FR-026**: 行を押すと、その通知が指す所を開く。担当の知らせは担当の画面、掲示板の返信はその投稿、課題番号のある知らせは課題の詳細、課題の画面の失敗は課題の画面、gwt の更新の失敗は設定を開く。開く所が無い行は、既読になるだけとする。開いた後も履歴の行は残る。
- **FR-027**: 右下の alerts は、答えが要る時と作業が終わった時に知らせる。担当の知らせは、作業の題を入れた本文と、プロジェクト名と課題番号を出す。担当の名前とアイコンは出さない（v5、work-slots FR-003）。`issue_monitor_toast` の分類が「判断」なら 14 秒、「完了報告」なら 8 秒出し、押すと履歴の行と同じ所を開く。分類が「情報」の `issue_monitor_toast` は、失敗も含めて、これまでどおり履歴だけに記録する。通知画面を開いている間は、履歴にある知らせの札を出さず、出ている札も閉じる。札は 5 件まで重ね、超えたら古い札から消す。スマホの幅では新しい 2 件だけを見せる。札は下の状態表示より上に置き、入力欄のある画面（Board、PM との会話、ホーム）では入力欄より上に置いて、送るボタンを覆わない。画面の下に残るボタンの帯（Branches で選んだ物の片付け）も、同じように避ける。窓（「Start by hand」や確かめの窓）が開いている間は、札と FR-029 の札を窓の後ろに置き、窓のボタンを覆わない。その間は札の残り時間を止め、窓を閉じてから続きを数える。スマホの幅で全部の入口の一覧（More）を開いている間は札を見せず、閉じると残っている札をまた見せる。
- **FR-028**: 絞り込み中の「全部消す」は、見えている分類だけを消す。ボタンの文言は、消す範囲を示す。
- **FR-029**: このパソコンの通知の許可は、利用者がボタンを押した時だけ求める。最初の「判断」の知らせが届き、まだ許可も拒否もしていない時に、右下の札の並びの一番下に「知らせる／今はしない」の札を1度だけ出す。自分で出る物なので、画面のほかの物を動かさない。「今はしない」を選んだら、同じブラウザでは再び出さない。通知画面の末尾には、いつでも今の状態（知らせる、まだ決めていない、止められている）と、止められている時に許可を戻す場所を示す。許可の求め方と配送は project-per-browser-tab の FR-039〜FR-042 に従う。
- **FR-030**（失敗の札を残す）: 失敗（level が error）の札は時間では消さない。押すか閉じるか、履歴でその行が既読になるか、解消するまで残す。窓の操作の失敗と、答えが要る失敗も含む。始まる途中の窓に打ったキーは、失敗に数えない（#9048）。「Still starting」の札を、窓ごとに1枚だけ 10 秒出し、始まった後に打ち直すよう書く。打ったキーは後から送らない。
- **FR-031**（通知の種類と静かな時間）: このパソコンの通知（ブラウザと gwt アプリの OS 通知）に、次の設定を置く。判断、完了報告、情報のそれぞれを出すかどうか、音を鳴らすかどうか、静かな時間（入り切りと、開始と終了の時刻）。既定は、3 分類と音が入、静かな時間が切（22:00〜07:00）とする。モックは情報の既定を切とするが、担当の失敗と中断が情報に入るため、今出ている知らせが黙って消えないように入とする。音は、答えが要る時だけ鳴らす。静かな時間は、gwt が動くパソコンの現地時刻で判定し、終了が開始より前なら翌日までとする。開始と終了が同じ、または読めない時刻は保存を断り、理由を出す。設定ファイルが読めない時は、通知を止めずに出す。設定が止めるのは OS 通知だけで、ベル、履歴、右下の札は変えない。設定は `~/.gwt/config.toml` の `[notifications]` に置き、次の通知から効く。各行の説明と時刻の見せ方は settings-and-profiles FR-012 に従う。設定の行は1つの部品とし、設定の画面と通知画面の末尾の両方から同じものを開く。
- **FR-032**（履歴を残す）: 履歴は、プロジェクトごとにそのブラウザへ保存し、ページを開いた時に行、回数、既読、件数を戻す。詳しい内容（ほかのプログラムの出力を含みうる）と、それを含む識別子は保存せず、開いた時に「残っていない。Logs にある」と示す。起きた時刻は新しい 10 件まで残す。ページが開いた時に、まだ続いている状態（課題の画面の失敗、担当の注意、更新の失敗）をもう一度知らせても、中身が同じなら新しい発生に数えず、未読にも戻さない。それ以外の失敗がもう一度起きたら、新しい発生として数える。同じプロジェクトのほかのタブで既読にした行と消した行は、こちらのタブでもそうなる。保存できないブラウザでは、これまでどおりページの間だけ残す。

### 全プロジェクトの知らせ（v6、2026-12-26）

プロジェクトのページの履歴（FR-011〜FR-032）は、そのページが開いている間に届いたものしか持たない。ページを閉じている間の知らせと、ほかのプロジェクトの知らせを、ホームのベルから読めるようにする。

- **FR-033**（gwt の本体が持つ一覧）: gwt の本体は、全部のプロジェクトと、このパソコンの知らせを、1つの一覧に持つ。一覧は、gwt がプロジェクトのページと全部のページへ送る知らせ（`issue_monitor_toast`、担当の状態、課題の状態）から作る。ページが開いているかどうかには依らない。プロジェクトのページが頼んだことへの返事の知らせは、そのプロジェクトの行にする（v7。v6 では入れなかった）。ホームと PM への返事、知らせでない返事は入れない。プロジェクトの記録やファイルを読み直して作ることはしない。1行は、1つの課題か担当か端末の、1つの原因とする（FR-021）。同じ原因とみなす決まりは、プロジェクトのページと同じにする。
- **FR-034**（送り方）: 一覧は、どのページにも、そのページが持つ Hub の接続で渡す。つないだ時に全体を1回送り、その後は、変わった行と、無くなった行の番号だけを送る。変わっていない時は何も送らない。このための定期の問い合わせも、専用の周期も足さない。渡すのは、開いているプロジェクトと、このパソコンの行だけとする。閉じたプロジェクトの行は、また開くまで待たせる。プロジェクトの接続には流さない（project-per-browser-tab FR-007）。
- **FR-035**（残し方）: 一覧は `~/.gwt/notices.json` に残し、gwt を起動し直しても戻す。書くのは変わった時だけで、続けて変わる間は1秒に1回までにまとめる。gwt が終わる時（Quit、更新、OS からの終わりの合図）は、担当を止める前に、まだ書いていない分をその場で書く。読むのは起動の時の1回だけとする。失敗の元の文（ほかのプログラムの出力を含みうる）は残さず、行を開いた時に「残っていない。Logs にある」と示す。プロジェクトごとに新しい 100 行まで持ち、落とした件数を保つ。あるプロジェクトの知らせが多くても、ほかのプロジェクトの行を落とさない。読めないファイルは、次に変わるまで書き換えない。
- **FR-036**（既読と、終わったこと）: 行を読んだこと、消したことは gwt の本体が持ち、全部のページに同じ結果を渡す。ページは自分だけで数えない。担当が入力を待つ行は、担当が先へ進んだら、解消として既読にする。担当の失敗の行は、担当がまた動くか、その窓を閉じたら消す。同じ課題の古い窓が終わっても、新しい窓の失敗は消さない。課題の画面の失敗と「動く担当がいない」状態の行は、その状態が終わったら、解消として既読にする。gwt を起動し直した後に同じ待ちや状態がもう一度知らされても、新しい発生に数えず、未読にも戻さない。起動し直すと窓の番号は変わるので、行の担当は、課題のある担当は課題、PM はそのプロジェクトの PM であること、ほかの担当はセッションで見分け、行の窓も今の窓に替える（2026-12-27 追記）。同じ原因のスキャンの停止と、同じ課題の「Issues launch requested」は、読んだ後にまた届いても、回数だけを足し、未読に戻さない（FR-019、#6932）。
- **FR-044**（頼んだ事が終わった時）: gwt があきらめたタスクの「This task is stuck」（v16 までの題は「Needs your attention」）の行は、その課題が人の返事を待たなくなったら（答えた、順番に戻した、閉じた）、解消として既読にする。ツールのサインインが切れて始められない課題の「Sign in again」は、その課題が終わるか一覧から無くなったら、解消にする。課題の一覧より先に届いた知らせを、古い一覧で解消にしない。課題が1つも無い一覧は、まだ読んでいない時と区別できないので、解消に使わない（2026-12-27、#7007）。
- **FR-037**（ホームのベルと画面）: ホームのページのベルは、プロジェクトのページを開かずに、全部の開いているプロジェクトの知らせの画面を開く。もう一度押すか Esc で、開く前の画面へ戻る。未読の表示は FR-009、行の作りは FR-024・FR-025・FR-028 と同じにする。行を押すと既読になり、そのプロジェクトの、担当の画面か課題を開く。課題も担当も無い行はプロジェクトの課題の一覧を、このパソコンの行は gwt の更新の画面を開く。画面の末尾に、通知の設定への入口を置く。
- **FR-038**（プロジェクトのページも同じ一覧を読む、v7）: プロジェクトのページのベル、履歴、右下の札は、gwt の本体の一覧のうち、そのプロジェクトとこのパソコンの行を使う。ページが自分で記録するのは、そのページだけが知っていること（画面の読み込みと描画の失敗、窓の操作の失敗、gwt の更新の失敗、担当の数の上限の知らせ）に限る。2つは1つの履歴として、新しい順に並べ、一緒に数える。読む、消す、「Mark N as read」、「全部消す」は、一覧の行については gwt の本体に頼む。ページが記録した行は、これまでどおりそのブラウザに残す（FR-032）。右下の札は、一覧に新しい判断、完了報告、担当の失敗が加わった時に1回出し、その行が既読、解消、削除のどれかになったら閉じる。ページを開いた時は、まだ未読の担当の行だけを札で出す。2人以上いる時は、人数を書いた1枚にまとめ、押すと通知の画面を開く（v22）。まとめた札は、その行が全部、既読か解消か削除になるか、プロジェクトのページで通知の画面を開いたら閉じる。つなぎ直した時は、同じ札をもう一度出さない。課題の画面の「失敗の詳細」は、一覧の中の、いま続いている状態の行（`state` が `issues_failure` か `no_agent`）を開く。利用者がその行を消していた時は、ページの行として内容を出し、状態が終わったら解消にする。更新前にブラウザへ残した行は消さない。落とした件数は全部のプロジェクトの合計なので、ホームだけに出す。
- **FR-039**: 押した結果が、その画面で分かる操作（設定の窓を開いた、保存した）は、お知らせに残さない。
- **FR-040**（プロジェクトの外でも知らせる）: FR-027 の札と、FR-029 の通知の許可の帯は、`/` のページ（ホーム、プロジェクトの一覧、設定など）でも、全部のプロジェクトの知らせに対して同じ決まりで出す。札を押すと、そのプロジェクトの、履歴の行と同じ所が開く。その知らせが並んでいる画面を見ている間は、札を出さない。
- **FR-041**（静かな時間と答えの要る問い）: 静かな時間の間も、答えが要る問い（分類が「判断」）の通知は出す。答えるまで作業が止まるためである。問いも止めたい時は、「Hold questions back too」を入れる（既定は切）。その間に来た知らせが履歴に残ることは変わらない。
- **FR-042**（答えを求めていない待ち）: 担当が止まっていても、人に聞いていない時は「入力を待っています」と言わない。上限で止まった時は、情報として「At its usage limit」と、上限が終わるまで待つことを出す。契約が 2 つ以上あるツールで、空く契約を待つ時も同じにする。別の契約へ移る途中は、情報として、別の契約で続けることを出す。続けられる契約が無い時は、判断として、開いて要る物を確かめることを出す。サインインが切れた時は、判断として「Sign in again」と、サインインし直せば続くこと、続かない時はタスクを待ち行列へ戻すことを出す。サインイン切れは1つの出来事なので、タスクの状態、担当の窓、課題の画面の失敗のどれから届いても1行にする。どちらの行も、担当が先へ進んだら解消にする。
- **FR-043**（順番待ちの知らせの言葉）: 順番待ちが自分でしたこと（始めた、見直しを始めた、検査に合格した、失敗してもう一度試す、順番に戻した、PM に見てもらう）は、人の言葉の1文で出す。窓の番号、課題の状態の名前、`requested` などの内部の言葉は出さない。詳しい理由は、行を開いた時に出す（gwt を開き直した後の行には残らない）。ツールのサインインが切れて始められない時は、続けて試すとは言わず、FR-042 の「Sign in again」を出す。担当の窓を片付けた、のような、使う人に関わらない片付けは知らせない（2026-12-27、#7007）。
- **FR-045**（PM が閉じたタスク）: PM がタスクを閉じた時は、完了報告として知らせる。終わったので閉じた、行わずに閉じた、ほかのタスクと同じなので閉じた、を文で分ける。人が自分で閉じた時は知らせない。gwt が開いていない時に閉じた分は、知らせない（閉じたことは Issue と一覧で分かる）。
- **FR-046**（取り込みで閉じたタスク）: gwt が自分で進めたタスクの PR が取り込まれ、GitHub が Issue を閉じた時（PR の `Closes #N` など）も、「The change was merged, and the task is finished.」を完了報告として知らせる。PM が取り込みを頼んだ PR も同じ。取り込みと、Issue が閉じたことは、どちらを先に見ても、同時に見てもよい。取り込みを書き留めておき、両方がそろった時に知らせる。1 つの終わりは 1 回だけ知らせる。スケジューラーが同じ終わりを知らせた時と、PM か人が gwt で閉じた時は、重ねて知らせない。仕様のタスクのように、取り込みの後も Issue がしばらく開いている時は、取り込みの知らせを終わりとみなさず、閉じた時に終わりを知らせる。gwt を開き直した時は、開く前に取り込まれた分を知らせない。取り込みを見てから 1 時間より後に閉じた分も、知らせない。
- **FR-047**（gwt の記録が、外から変わっていた時）: プロジェクトの記録が gwt の外で変わっていて、そのプロジェクトを始められない時は、そのことと「Open the project to put it right.」だけを出す。失敗の種類を問わず、内部の値（番号、ハッシュ、段階）と、エージェント向けの命令は、詳しい内容にも出さない（FR-043 の「詳しい理由は、行を開いた時に出す」の例外）。値だけが違う知らせは同じ1行に数える。記録が直ってプロジェクトの状態を読めたら、行を解消し、既読にする。
- **FR-048**（古いお知らせをしまう）: ベルの件数、「!」、点と、「Mark N as read」は、3 日以内のお知らせだけを数える（project-per-browser-tab FR-052）。通知画面も 3 日以内の物だけを並べ、前の物は「Show N from more than 3 days ago」で出す。分類の件数は全部を数え、前の物は消さず、未読のまま残す。まだ終わっていない判断のお知らせと、gwt が続いていると言う状態（FR-038）のお知らせは、何日前の物でもしまわない。「Mark N as read」はしまった物に触れず、「Clear all」と分類ごとの片付けは、画面に出ている物だけを片付ける。3 日以内の物が無い時は「Nothing new in the last 3 days」と出す。
- **FR-049**（端末が足りない時）: 始められるタスクがあるのに担当が 1 人も動いていない時の知らせは、その理由が、このパソコンの端末（PTY）を使い切ったことの時は、アカウントを確かめるようには言わず、使っていない端末を閉じること、閉じた後に gwt が待っているタスクをもう一度試すこと、これで止まったタスクは「Tasks」から始め直すことを出す。理由は、もう一度始まるのを待っているタスクから読む。gwt があきらめたタスクに残る古い理由は使わない。すべてのアカウントが上限で待っている時は、端末が足りなくても、アカウントの文を出す。タスクの知らせとプロジェクトの状態のどちらが先に届いても、行は 1 つのままで、分かっている理由に合わせて文だけを変える。元の理由は、行を開いた時に出す。

## 受け入れ基準

- **AC-001**: alerts 単一スタック（v1・実装済み）— 完了 / 注意 / メンションのトーストが同時に発火しても、右下の単一の管理スタックに newest-on-top で積まれ、手動オフセットに起因する重なりが発生しない（原典 受け入れシナリオ 1）。
- **AC-002**: 通知センター履歴（v2）— すべての通知（completion / attention / board mention / autonomous イベント）が通知センターに newest-on-top で累積し、件数 cap 超過は古いものから落として dropped 数を保持し、per-item dismiss と clear-all ができる（原典 受け入れシナリオ 2）。
- **AC-003**: 挙動保存 — attention の error=sticky / done=8s / needs_input=14s、completion=12s + 離席 gating、board-mention=8s、各 jump-to アクション、per-toast の aria role/live、level→accent rim、ウィンドウ単位 dedup が移行後も不変である。error sticky は v2 でも右下に残る(即対応が必要な失敗を見逃さない)（原典 受け入れシナリオ 3）。（一部置き換え、2026-12-27 に明記：右下の札は、判断が 14 秒、完了報告が 8 秒で、失敗は時間では消えない。完了を 12 秒出す札と、Board の返信だけの札は無い。押すと対象が開くことと、読み上げの決まりは有効。本仕様 FR-027・FR-030・FR-038）
- **AC-004**: controller 不変 — `createAgentCompletionNotifier` / `createAgentAttentionToaster` の dedup / gating ロジックは toast-host に移されず、`showToast` を注入したまま動作する（原典 受け入れシナリオ 4）。`createAgentAttentionToaster` は v7 で廃止した（FR-038）。
- **AC-005**: 未読バッジ（v2）— 通知が届くとベルに未読が表示される。数字は未読の「判断」の件数だけを数え、未読に error が含まれる場合は数字とは別のエラー印が出る。どちらも無い未読は点で示される。行を押すか開くとその行が既読になり、「Mark N as read」で全部が既読になる。画面を開いただけでは変わらない（原典 受け入れシナリオ 5。Issue #8522 と v4 で改訂）。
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

### 全体のモックに合わせた画面（v4、2026-12-25）

- **AC-027**: ベルを押すと通知画面が画面の置き場に出て、もう一度押すと前に見ていた画面へ戻る。ほかの画面を覆う背景は出ない（FR-010。検証方法：単体テスト、Playwright）。
- **AC-028**: 今日、昨日、それより前の通知が、それぞれの見出しの下に件数つきで並ぶ。日をまたいだ同じ通知は、最新の日にだけ出る（FR-024。検証方法：単体テスト）。
- **AC-029**: 分類のタブを選ぶとその分類だけが出て、通知が無い分類では「この種類の通知は無い」と分かる文が出る。その状態の「消す」は、見えている分類だけを消す（FR-022、FR-028。検証方法：単体テスト）。
- **AC-030**: 行を押すと対象が開き、その行だけが既読になる。「Mark N as read」は、しまった物のほかを全部既読にする（FR-014、FR-048、FR-026。検証方法：単体テスト、Playwright）。
- **AC-031**: 詳しい内容と起きた時刻の記録は、開くボタンで読める。1回だけで詳しい内容の無い行には、開くボタンが無い（FR-025。検証方法：単体テスト）。
- **AC-032**: `issue_monitor_toast` の判断と完了報告が右下に出て、履歴にも1行ずつ残る。失敗は履歴だけに残る（FR-027。検証方法：単体テスト、Playwright）。
- **AC-033**: 許可の帯は、最初の判断の知らせが届くまで出ず、ボタンを押すまで許可を求めない。「今はしない」の後は、次の判断が届いても出ない。出ても、画面のほかの物の場所は変わらない（FR-029。検証方法：単体テスト、Playwright）。
- **AC-034**: 幅 1440、1024、390、360 で横にあふれず、390 以下で押す所の高さが 44px 以上ある（検証方法：Playwright の画像と寸法の確認）。
- **AC-035**: ページを読み込み直しても、行、回数、既読が戻り、詳しい内容は保存先に無い。続いている状態の知らせ直しは数えず、もう一度起きた失敗は未読として数える。片方のタブで消した行は、もう片方からも消える（FR-032。検証方法：単体テスト、Playwright）。
- **AC-036**: 分類を切るか静かな時間に入ると、OS 通知は出ず、ベルと履歴には残る。22:00〜07:00 は、23:00 と 06:59 を含み、07:00 を含まない。音は判断の通知だけで鳴る。同じ時刻や読めない時刻は保存されず、理由が出る（FR-031。検証方法：Rust と JS の単体テスト）。
- **AC-037**: 窓の操作の失敗の札は 8 秒を過ぎても残り、履歴でその行を既読にすると消える（FR-030。検証方法：単体テスト）。

### 全プロジェクトの知らせ（v6、2026-12-26）

- **AC-038**: ページが1つも開いていない間に、プロジェクト A の完了、B の担当の入力待ち、gwt の更新が起きると、次につないだページに3行が届く。A のページが頼んだことへの返事は A の行になる。ホームと PM への返事、端末（シェル）の状態は、行にならない（FR-033。検証方法：Rust の単体テスト）。
- **AC-039**: 行を1つ読むと、全部のページの Hub の接続に、その行だけが届く。変わらない間は何も届かない。プロジェクトを閉じると行が外れ、また開くと戻る（FR-034、FR-036。検証方法：Rust の単体テスト）。
- **AC-040**: 起動し直しても行、回数、既読が戻り、失敗の元の文はファイルに無い。読めないファイルは残る。1つのプロジェクトに 105 行を足しても、ほかの行は落ちず、落とした件数が 5 になる（FR-035。検証方法：Rust の単体テスト）。
- **AC-041**: 担当が入力を待つ行は、担当が動くと既読になる。担当の失敗は、担当がまた動くと消え、同じ課題の古い窓が終わっても消えない。課題の状態から来た失敗は、状態が終わると既読になり、別の失敗は残る。同じ失敗が、知らせと状態の両方から来ても1行になるgwt を起動し直して窓の番号が変わった後でも、課題のある担当、PM、ほかの担当のどれも同じになる（2026-12-27 追加）（FR-036。検証方法：Rust の単体テスト）。
- **AC-054**: 人に戻された課題の知らせは、課題がその状態から出ると既読になり、gwt を閉じている間に答えた時も、開き直すと既読になる。知らせの直後に届いた古い一覧では、既読にならない（FR-044。検証方法：Rust の単体テスト）。
- **AC-055**: 登録された PM が `issue.close` か、全部の基準を認めた `issue.settle` でタスクを閉じると、「The Project Manager closed this task…」が完了報告として 1 件だけ出る。人が閉じた時と、もう閉じていたタスクでは出ない（FR-045。検証方法：Rust の単体テスト、画面での確かめ）。
- **AC-056**: Issue が開いている間に取り込みを見て、その後に閉じたタスクと、取り込みと閉じたことを同時に見たタスクは、終わりの知らせが 1 件だけ出る。スケジューラーが同じ終わりを後から知らせても、gwt を開き直しても、増えない。PM か人が閉じたタスクは、取り込みを見る前に閉じても、後に閉じても、2 件目が出ない。取り込みの後もしばらく開いているタスクは、gwt が閉じても GitHub が閉じても、閉じた時に 1 件出る。gwt を開く前に取り込まれた分と、前の版が残した記録からは出ない。もう一度始めて終わったタスクは、また 1 件出る（FR-046。検証方法：Rust の単体テスト、画面での確かめ）。
- **AC-057**: 記録の食い違いの知らせに、プロジェクトの番号、ハッシュ、`agent.registry.status` などの命令が、本文にも詳しい内容にも含まれない。続けて届いても1行のままで、記録を読めた後は解消して既読になる（FR-047。検証方法：Rust の単体テスト、単体テスト）。
- **AC-058**: 札が 3 枚出ている時に「Start by hand」を開くと、幅 1272、390、320 のどれでも、窓のボタンと欄をマウスで押せる。14 秒の札は、窓を開いたままにしても消えず、閉じた後に見える。Branches の片付けのボタンに札が重ならない。（検証方法：frontend unit、WebKit での目視）（FR-027）
- **AC-059**: gwt が終わる直前の 1 秒に来た知らせと、付けた既読が、起動し直した後も残る。書く待ち時間（1 秒）を待たずに終わる。変わった物が無ければ、読めないファイルに触らない。Windows でも同じ（FR-035。検証方法：Rust の単体テスト。Windows では先行版の前の検査で流す）。
- **AC-060**: 未読の終わった仕事のお知らせが 1 件だけあり、それが 1 か月前の物の時、ベルに件数も印も出ず、画面には「Nothing new in the last 3 days」と、押すとその 1 件が出るボタンが並ぶ。新しいお知らせが届くと、ベルはその 1 件だけを数え、「Mark 1 as read」も「Clear all」も、しまった物に触れない。答えていない判断と続いている状態は、1 か月前の物でもベルに数えられて画面に出て、終わるとしまわれる。（FR-048。検証方法：frontend unit）
- **AC-061**: 端末を使い切ってタスクを始められない時の「担当が動いていない」知らせは「Close terminals you do not use」を含み、accounts を含まない。端末が空いて、ほかの理由で止まっている時は、元の文に戻る。gwt を始め直した後も同じ。（FR-049。検証方法：Rust の単体テスト）
- **AC-042**: ホームのベルが、全部のプロジェクトの未読の判断の件数と、失敗の印を出す。押すとホームのページの中で画面が開き、行にプロジェクト名と課題番号が出る。幅 1440、1024、390、360 で横にあふれず、390 以下で押す所の高さが 44px 以上ある（FR-037。検証方法：単体テスト、Playwright）。
- **AC-043**: 行を押すと、既読の頼みが送られ、その行が指すプロジェクトのページが開く。もう一度ベルを押すか Esc で、前の画面へ戻る（FR-037。検証方法：単体テスト、Playwright）。
- **AC-044**: 同じ原因とみなす決まりが、gwt の本体とページで同じになる（FR-033。検証方法：同じ見本を、Rust と JS の両方の単体テストに渡す）。
- **AC-045**: プロジェクトのページの履歴に、ページの行と、そのプロジェクトとこのパソコンの一覧の行が、新しい順に並ぶ。ほかのプロジェクトの行は出ず、変わっても描き直さない。「Mark N as read」と「全部消す」は、一覧の行の番号を gwt の本体へ1回で送る（FR-038。検証方法：単体テスト、Playwright）。
- **AC-046**: 新しい判断、完了報告、担当の失敗で札が1回出る。スキャンの失敗では出ない。ページを開いた時は、未読の担当の行だけが出る。5人が待っていても札は1枚で、押すと通知の画面が開く（v22）。つなぎ直しでは出直さない。行が既読か解消になると札が消える（FR-038、FR-030。検証方法：単体テスト、Playwright）。
- **AC-047**: 課題の画面の「失敗の詳細」が、続いている状態の行を開き、行を増やさない。その行を消した後は、ページの行として内容を読める（FR-038。検証方法：単体テスト、Playwright）。
- **AC-048**: 同じ原因のスキャンの停止と、同じ課題の起動の頼みは、読んだ後に届いても未読に戻らず、回数だけが増える（FR-036。検証方法：Rust の単体テスト）。
- **AC-049**: 自動で進める設定を開いて保存しても、未読のお知らせは増えない。（検証方法：Rust unit）（FR-039）
- **AC-050**: ホームなどのページを開いている間に、どのプロジェクトの問いや完了報告が来ても、右下に札が 1 回出て、押すとその場所が開く。（検証方法：単体テスト）（FR-040）
- **AC-051**: 静かな時間の間、完了報告の通知は出ず、問いの通知は出る。「Hold questions back too」を入れると、問いも出ない。（検証方法：Rust unit、単体テスト）（FR-041）
- **AC-052**: 上限で止まった担当の行は、情報の1行で、判断に数えない。別の契約を待つ行と、別の契約へ移る行も、判断に数えない。サインイン切れは、3つの所から届いても判断の1行だけで、することを書いている。担当が動くと、どちらも解消になる。（検証方法：Rust unit、本物の gwt を通す試験 `crates/gwt/tests/rehearsal`）（FR-042）
- **AC-053**: 順番待ちの知らせに、内部の番号と状態の名前が含まれず、片付けだけの知らせは出ない。失敗の知らせを開くと、元の理由が読める（FR-043。検証方法：Rust の単体テスト）。

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

- operator-design-system（#2356、FR-040 attention toaster の出典）

その他の参照（front matter の depends_on には入れない）：issue-monitor-autonomous-mode（#3200、FR-034/035 autonomous notifications の出典で、本 v2 改訂に合わせて修正される）、canvas-window-usability（#3263、Current Baseline の discovery affordances）、#3340（未転記。runtime 状態の意味の owner）、#3287（未転記。project / cross-tab navigation の owner）、autonomous-work-model（#3214、Issue detail jump はその Phase 15 / Issue #3461）、Issue #3478（confirmation の NeedsHuman handoff）、Issue #5284 / #3852 / #6659 / #6729 / #6932 / #7520（各節の owner）。

## 設計

原典の Related Artifacts（コード所在）：`crates/gwt/web/toast-host.js`（v1 実装済み・再利用）、`crates/gwt/web/autonomous-notifications.js`（v2 で廃止）、`app.js`（issue_monitor_toast fan-out / showAgentCompletionToast / showAttentionToast）、`operator-shell.js`（ベル + ドロワー追加先）、`board-logs-surface.js`、`styles/app.css`。Plan は本 SPEC の plan セクション（v2 改訂に伴い gwt-plan-spec で再生成すること）とされた。

## 変更履歴

- v13 r1（2026-12-27、#7007）：意味変更。空く契約を待つ担当と、別の契約へ移る担当の知らせを、入力待ちと分けた（FR-042、AC-052）。人に聞いていないのに、「入力を待っています」と出ていた。
- v12 r1（2026-12-27、#7007）：意味変更。サインインし直すと自分で続くようになった（specs/core/scheduler.md FR-104）ので、サインイン切れの知らせの文を合わせた（FR-042）。
- v11 r1（2026-12-27、#7007）：意味変更。gwt を起動し直して窓の番号が変わっても、担当が先へ進んだら、待っていた行が解消になるようにした（FR-036、AC-041）。サインイン切れの間に起動し直すと、PM が続きを始めた後も「Sign in again」が残っていた。
- v10 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 1 件に、廃止または一部置き換えの印を付けた（AC-003）。文面は変えていない。
- v10 r1（2026-12-26、#7007）：意味変更。上限とサインイン切れで止まった担当の知らせを、入力待ちと分けた（FR-042、AC-052）。上限で「入力を待っています」と出て、サインイン切れでは理由の無い知らせが3つ重なっていたため。
- v9 r1（2026-12-26、#7007、全体のモックとの比べ直し）：意味変更。`/` のページでも右下の札と許可の帯を出し（FR-040・AC-050）、静かな時間でも、答えの要る問いは知らせるようにした（FR-041・AC-051。FR-031 の、全部を止める動きの一部を置き換え）。
- v8 r1（2026-12-26、#7007）：意味変更。画面で分かる操作をお知らせに残さないことにした（FR-039、AC-049）。
- v1（2026-12-04、#8148）：Issue #3206 から転記。受け入れシナリオ・成功基準・後続 Issue 節の受け入れへ AC 番号を対応づけた。
- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B19 として、項目211 と項目140の是正単位 (k) を統合し、FR-022・FR-023・AC-021・AC-022 を追記した。対応表は specs/MIGRATION.md を参照。
- v2 r1（2026-12-08、#8149）：原典（Issue #3206 のコメント 5520078025）と箇条単位で照合し、後続の文・括弧書きが落ちていた受け入れ基準 2 件（AC-003・AC-016）の文面を原典の全文へ差し替え、仕様に無かった Issue 節の受け入れ 3 件（Issue #7520 節の Acceptance → AC-023、原典 AC-3852 の行 → AC-024、Issue #5284 節の Verification → AC-025）を足した。
- v3 r1（2026-12-22、#8522）：ベルのバッジを未読総数から「判断」の件数へ変え、エラーの有無を別の印に分けた（FR-009・AC-005・AC-008）。分類は出す側が決めることを FR-022 と AC-026 に加えた。
- v4 r1（2026-12-25、全体のモックの反映）：通知センターを右のドロワーから1つの画面へ改め、未読を行ごとにした（FR-010・FR-014・FR-015・AC-005・エッジケース 8）。分類のタブ、日ごとの見出し、行の作り、行から開く所、右下の知らせ、許可の帯を加えた（FR-022、FR-024〜FR-029、AC-027〜AC-034）。続けて、失敗の札を残すこと、通知の種類と静かな時間の設定、履歴を再起動の後も残すことを加え、履歴の永続化を対象外から外した（FR-013・FR-030〜FR-032、AC-035〜AC-037）。
- v4 r2（2026-12-25、#9079 の画面の確認で見つけた崩れ）：右下の札が入力欄と状態表示を覆わないこと（FR-027）と、スマホの幅のベルの描き方（FR-009）を加えた。
- v5 r1（2026-12-25、#7007）：意味変更。FR-027 の札から、担当のアイコンと名前を外した（エージェントの登録をなくす決定。work-slots FR-003・FR-028）。
- v6 r1（2026-12-26、#7007、全体のモックの反映）：ホームのベルから、全部のプロジェクトの知らせを読めるようにした。gwt の本体が1つの一覧を持ち、変わった分だけを送る（FR-033〜FR-037、AC-038〜AC-044）。プロジェクトのページの履歴は変えていない。
- v7 r1（2026-12-26、#7007、全体のモックの反映）：意味変更。プロジェクトのページのベル、履歴、右下の札も、gwt の本体の一覧を使う。ページごとの記録は、そのページだけが知っていることに限った（FR-038、AC-045〜AC-048）。プロジェクトのページへの返事を一覧に入れた（FR-033）。
- v8 r1（2026-12-26、#9048）：意味変更。FR-030 に、始まる途中の窓への入力の札を足した。前は失敗として、窓の開き直しを案内していた。
- v14 r1（2026-12-27、#7007、使う人の目での2回目の通し歩き）：意味変更。順番待ちがしたことの知らせを、内部の言葉でなく、人の言葉で出した（FR-043、AC-053）。
- v15 r1（2026-12-27、#7007）：意味変更。頼んだ事が終わったら、「Needs your attention」と「Sign in again」の行を解消にした（FR-044、AC-054）。答えた後も、消すまでベルに残っていた。
- v16 r1（2026-12-27、使う人の目での2回目の通し歩き）：意味変更。「いくつ同時に動かせるかを測っている」ことは、今の数が使える間は知らせに入れない。印を押した時にだけ出す（FR-017）。測り直しのたびに未読が増えていた。日時は、ブラウザの言葉に依らず「13:05」「Dec 27, 13:05」の形で出す。
- v17 r1（2026-12-28、#7007、オーナーの決定）：意味変更。PM がタスクを閉じた時も知らせることにした（FR-045、AC-055）。分類の文言を「Needs you」と「Finished」に変え（FR-022）、gwt があきらめたタスクの題を「This task is stuck」にした（FR-044）。
- v18 r1（2026-12-28、#7007、オーナーの決定の抜け）：意味変更。取り込みで GitHub が閉じたタスクの終わりも知らせることにした（FR-046、AC-056）。取り込みを見た時に Issue がまだ開いて見えるか、閉じたことを先に見ると、終わりの知らせがどこからも出なかった。
- v19 r1（2026-12-29、#6476）：意味変更。通知の許可を求める帯を、画面の上から右下の札の並びへ移した（FR-029・AC-033）。質問が届くと帯が自分で出て、押そうとしたボタンの場所がずれたためである。
- v20 r1（2026-12-28、Windows の実機で見つけた事）：意味変更。記録の食い違いの知らせを、人が読む文だけにし、直ったら解消にした（FR-047、AC-057）。直った後も、内部の値とエージェント向けの命令が、開いた行に残っていた。あわせて、端末全体の知らせに出す言葉を、ほかの画面と同じ「This computer」にそろえた事を記す（#9636、FR-025）。
- v21 r1（2026-12-29、本物の画面で見つけた事）：意味変更。窓が開いている間は、右下の札を窓の後ろに置き、残り時間を止めることにした（FR-027、AC-058）。幅 1272 で札が「Start by hand」の Start を覆い、マウスで押せなかった。
- v23 r1（2026-12-31、#9808）：意味変更。gwt が終わる時に、まだ書いていない知らせと既読を書くことにした（FR-035、AC-059）。1 秒に 1 回の書き込みを待つ間に終わると、最後の分が消えていた。
- v24 r1（2026-12-31、オーナーの指摘）：意味変更。3 日より前のお知らせを、ベルで数えず、画面では押した時に出すことにした（FR-048、AC-060）。
- v25 r1（2026-12-31、#8121）：意味変更。端末が足りなくて担当が始まらない時の知らせに、足りない物と、する事を出した（FR-049、AC-061）。端末を使い切って全部止まった時も、アカウントを確かめるよう案内していたためである。
