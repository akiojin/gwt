---
id: issue-auto-improve-monitor
title: Issue Auto-Improve Monitor（Issue Monitor エンジン）
area: monitor
version: 1
revision: 2
status: current
depends_on: []
issues:
  - 3165
supersedes_issues:
  - 3165
---

# Issue Auto-Improve Monitor（Issue Monitor エンジン）

> 転記注記: 原典は Issue #3165 のコメント格納型 SPEC（現行版は 2026-11-27 再投稿の 5 分割コメント、コメント [315]〜[319]。本文＋多数の Addendum を内包する統合再投稿。初期版はコメント [80]）。原典の FR-001〜FR-096・FR-120〜FR-131・FR-147〜FR-153・FR-156〜FR-174 と Issue 接頭辞付き FR 系列（FR-4158-* 等）を転記した。FR-097〜FR-119・FR-132〜FR-146・FR-154〜FR-155・FR-158 は原典の再投稿本文に独立定義が見当たらず、範囲参照（例: FR-022 が参照する FR-100〜FR-104 の `FreshRequired`）としてのみ存在する番号であり、その旨を記録する。受け入れシナリオ 1〜13 を AC-001〜AC-013 へ、成功基準を AC-014〜AC-021 へ、Addendum 群のシナリオを AC-022〜AC-045 へ対応付けた（対応表は specs/MIGRATION.md）。**状態注記**: 2026-08-07 Current Baseline（normative）により、本 SPEC は Issue Monitor エンジンの owner である（all-open candidate scan、readiness/exclusion consumption、priority queue、JIT claim、launch profile/readiness、launch/slot lifecycle、dependency/bundle ready-scan、Monitor 固有 status/control）。`auto-improve` label gate と Quick Issue／Intake one-click launch は obsolete（Intake lane は #3245 で廃止、Issue 登録／Add Issue surface は #3214 Phase 15／#3461 と PM #3431 が所有）。readiness／exact `hold` の logic と shared states は PR #3468／#3469 で delivered であり再実装しない。autonomous eligibility／merge gate／global resource cap は #3200、ユーザー向け Issue/Execution surface と Resolved(PR) は #3214、PM 由来の semantic priority は #3431 が owner であり、PM authority が有効な間は「manual reorder always wins」は成立しない。子 Issue 仕様のコメント（#7365 向けコメント [311]、#8088 向けコメント [342]）は本 SPEC の原典に含めない。

## 目的と対象範囲

open な GitHub Issue を監視し、優先度と同時起動数に従って実装 Agent を自動起動する per-project opt-in のバックグラウンド監視 runtime（Issue Monitor）のエンジン契約を定める。

対象範囲:

- all-open candidate scan と候補の readiness／exclusion 消費
- priority queue（手動 reorder、端末ごとの明示キュー）と just-in-time claim（GitHub comment-only claim）
- launch profile／readiness（Forced Skip Permission の可視 gating）と launch／slot lifecycle
- Merged／Released 検知と slot 解放、window close／restart 時の requeue と session resume
- 依存（`Blocked-by:`）とバンドル（`Bundle-with:`）の ready-scan
- Monitor 固有の status／control（`issue.monitor.*` JSON operations）と Operator Status Strip の `MONITOR` cell
- Background placement の Monitor-managed session 表示と lifecycle（#3214 Phase 16／#2359 と重なる部分は再スコープまで現行作業に含めない）

## 対象外

- GitHub webhook receiver または GitHub App receiver の実装
- claim 用 GitHub label／assignee／GitHub Projects field の変更（queued claim の索引としての `gwt-queued` ラベル付与を除く）
- GitHub に priority order を保存して端末間共有すること
- Ready PR 作成や user verification gate の自動 bypass、Agent の内部承認判断の自動承認
- Status Strip から Issue Monitor の Start/Stop/Configure を直接実行すること
- autonomous eligibility／merge gate（#3200）、Issue 登録／Add Issue surface（#3214／#3431）

## 用語

- **Issue Monitor**: gwtd が所有する per-project opt-in のバックグラウンド監視 runtime。実装 Agent の dispatcher／scheduler として振る舞う
- **Monitor queue**: open Issue 全件から構成される自動改善待ち行列。ユーザーが UI 上で優先度を変更できる
- **Priority order**: project-local に保存される Issue 番号の順序。再起動後も維持されるが GitHub には保存しない
- **Max active agents**: Issue Monitor が同時に起動してよい Implementation Agent 数。default は 1
- **GitHub claim**: Issue comment に保存する機械可読な処理権。owner、heartbeat、expires、status を含む
- **Just-in-time claim**: scan 時に全候補を claim せず、queue 先頭から起動する直前に claim を取得する方式
- **Monitor status cell**: Operator Status Strip に常時表示される Issue Monitor の compact status。閉じた Monitor window を再表示する入口でもある
- **Background placement**: Monitor が起動する session の固定配置。Canvas focus や Window list の対象外とし、terminal は on-demand に viewer-local で開く

## 振る舞い

- Monitor が有効な間、open Issue 全件が queue に表示され、priority 順と max active の範囲で実装 Agent が通常 Work として自動起動される
- 起動は just-in-time claim を取得できた Issue だけが行われ、他端末の有効 claim がある Issue は blocked-by-claim として表示して次候補へ進む
- 実装 Agent は effective `skip_permissions=true` で起動され provider の permission prompt で停止しないが、user approval／PR verification／merge gate は通常 Agent と同じまま維持される
- 作業 PR が merge されると Issue は Merged になり slot が解放される。未 merge で window を閉じた Issue は pending に戻り、既存 session が resume される
- Issue Monitor window を閉じても `MONITOR` cell に状態が残り、クリックで window を再表示できる

## 機能要件

### 本文

- FR-001: Issue Monitor は per-project opt-in 設定で有効化され、default は disabled でなければならない
- FR-002: Issue Monitor は GitHub webhook ではなく cache polling によって open Issue を検知しなければならない
- FR-003: Issue Monitor は `auto-improve` label gate を使わず、`gwt-spec` を含む open Issue 全件を候補にしなければならない
- FR-004: closed Issue は queue から除外されなければならない
- FR-005: `gwt-spec` label 付き Issue は `LinkedIssueKind::Spec`、それ以外は `LinkedIssueKind::Issue` として launch routing しなければならない
- FR-006: Issue Monitor は通常 Agent pane とは別の Monitor card／queue list／Toast で状態を表示しなければならない
- FR-007: queue list はユーザー操作で priority order を変更でき、変更は project-local state に保存されなければならない
- FR-008: max active agents は default 1 で、UI から変更可能かつ project-local state に保存されなければならない
- FR-009: Monitor は active work 数が max active agents 未満の場合のみ次の Issue を起動しなければならない
- FR-010: GitHub claim は起動直前に just-in-time で取得し、scan 時に全 Issue を claim してはならない
- FR-011: GitHub claim は Issue comment のみで表現し、claim 用 label や assignee を変更してはならない
- FR-012: 同一 Issue に有効な他者 claim が存在する場合、Monitor は auto launch せず Inbox に blocked-by-claim 状態を表示しなければならない
- FR-013: project default agent profile、migration、AI 設定、既存同一 Issue Work のいずれかが起動を阻止する場合、Monitor は起動せず理由を Inbox に保存し、queue 処理を継続しなければならない
- FR-014: Monitor の daemon broadcast／frontend protocol は serde contract test で後方互換の snake_case event shape を保証しなければならない
- FR-015: Monitor が起動する Work は通常の Agent window として表示されるが、provider tool permission prompt で停止してはならない。Issue Monitor launch は effective `skip_permissions=true` を強制するか、provider/custom agent がそれを表現できない場合は claim/launch 前に block しなければならない。user approval、PR/user verification、merge gate は bypass してはならない（Background 配置への読み替えは FR-056）
- FR-016: Operator Status Strip は Issue Monitor window の有無に関係なく `MONITOR` cell を表示し、disabled でも `Off` を表示しなければならない
- FR-017: `MONITOR` cell は Issue Monitor status を compact に表示し、error/auth_required では alert 表示と hover title に詳細を含めなければならない
- FR-018: `MONITOR` cell のクリックは Issue Monitor window を open/focus するだけで、状態変更操作を直接実行してはならない
- FR-019: Monitor は launched Issue の作業 PR が develop にマージされたことを検知し、その Issue を Merged 状態にして active スロットを解放しなければならない。取得失敗時は Launched を維持し誤検知しない
- FR-020: active スロットは Merged および window／project／restart クローズで解放され、max active 未満になれば次の Issue を起動できなければならない
- FR-021: 作業がマージされていない Issue のウィンドウ/プロジェクトを閉じた場合、Monitor は偽の完了／Closed 状態を作らず、その Issue を pending（queue）に戻さなければならない
- FR-022: 閉じた未完 Issue のエージェントセッションは保持し、通常の close/re-engage では Monitor が既存セッションを resume し、対象 branch に安全に resumable な session がある限り fresh 起動してはならない。ただし explicit failover または AgentFailed retry は FR-100〜FR-104 の `FreshRequired` を優先し、旧 provider conversation を resume してはならない
- FR-023: gwt 再起動時、生存ウィンドウの無い Launched を Launched として復元してはならない（pending として扱う）
- FR-024: GitHub Issue がクローズ（リリース等）された launched／merged Issue は Released 状態にしなければならない
- FR-025: Merged は project-local に永続化し、まだ open でも自動再 launch してはならない（手動 Launch Now を除く）
- FR-026: Monitor の inbox state に Merged／Released を追加し、daemon broadcast／frontend protocol の snake_case contract と window-close control を後方互換で保証しなければならない

### Agent settings toolbar／wire contract（FR-027〜FR-036）

- FR-027: Issue Monitor toolbar は project-local launch profile を編集する `Agent settings` 常設操作を提供しなければならない
- FR-028: `Agent settings` は Launch Wizard の保存専用モードを開き、保存時に agent window を起動してはならない
- FR-029: 保存対象は `IssueMonitorPrefs.launch_profile` とし、既存 profile と同等の項目を保持しなければならない。linked producing-work Execution では保存値の `permissions skip=false`／missing は launch 時に effective true へ正規化され、skip-less Execution が launch-ready と表示されてはならない
- FR-030: saved launch profile が無い状態で Issue Monitor を Start した場合、Issue claim／launch を開始せず Agent settings を開かなければならない
- FR-031: 各 Issue 行の `Configure` は同じ project-local launch profile 設定への shortcut として維持し、per-Issue launch profile override を導入してはならない
- FR-032: Issue Monitor status summary は saved profile／unsaved last settings／missing profile を区別して表示しなければならない
- FR-033: `Start` の no-profile guard は launch-driving state を publish する前に評価しなければならない
- FR-034: launch profile の各 field は field-level round-trip test で保証しなければならない
- FR-035: Issue Monitor Agent settings は launch profile 専用 surface とし、Autonomous tuning を UI payload、保存 payload、status payload に混入させてはならない
- FR-036: `IssueMonitorConfigureProfile` は frontend action log の Issue Monitor configuration action として分類しなければならない

### Settings Panel and Add Issue Entry（FR-037〜FR-045）

- FR-037: Issue Monitor toolbar must provide a `Settings` control that opens an in-surface settings panel. The panel must use the existing Operator Design System tokens and must not introduce a separate floating settings window
- FR-038: The Settings panel must group controls as `Launch`, `Monitor`, and `Autonomous`. `Launch` links to Agent settings; `Monitor` owns operational settings such as Max active; `Autonomous` owns Autonomous mode and tuning
- FR-039: Autonomous tuning edits must persist to `IssueMonitorPrefs.autonomous_tuning` and must not be mixed into `IssueMonitorPrefs.launch_profile`
- FR-040: Add frontend/backend protocol support for updating autonomous tuning from the Issue Monitor screen. The event must validate bounded numeric fields and optional review model before saving prefs and broadcasting refreshed status
- FR-041: The Settings panel must expose only operational fields needed by users. Low-level poll interval, claim heartbeat, claim TTL, trigger label, and GitHub claim mechanics remain out of UI scope
- FR-042: Issue Monitor must provide an `Add Issue` action that reuses the existing `open_intake_session` flow（Baseline により Add Issue surface の所有は #3214 Phase 15／#3461 へ移った）
- FR-043: Add Issue completion must rely on canonical Intake／Register Issue completion and Issue/SPEC readback. On successful readback, AppRuntime must refresh Issue Monitor candidates/inbox
- FR-044: Any existing Quick Issue wording near this workflow must not remain the primary call to action（Baseline により Quick Issue は obsolete）
- FR-045: Issue Monitor status and action logs must distinguish settings changes, Add Issue／Intake handoff, Agent settings configuration, and launch-driving Start/Launch actions

### Execution Permission Readiness（FR-046〜FR-052）

- FR-046: Issue Monitor Settings `Launch` section and status summary must render forced skip readiness from the saved `IssueMonitorPrefs.launch_profile`
- FR-047: Issue Monitor `Start`, `Launch now`, row launch shortcuts, and daemon/local fallback launch paths must call the shared #3248 Execution Permission Readiness validator before claim acquisition, launch request creation, agent window spawn, active slot consumption, or prompt injection
- FR-048: If Execution Permission Readiness returns `unsupported_provider`, `missing_custom_skip_mapping`, or `skip_flag_dropped`, Issue Monitor must open the relevant settings surface or show an actionable inbox/status block and must leave queue/claim/active state unchanged
- FR-049: Issue Monitor must not expose or accept skip-less interactive Execution as a normal launch mode. A provider permission prompt after launch is a regression and must be surfaced as `permission_prompt_regression`
- FR-050: Status copy and frontend action logs must distinguish permission-readiness block, settings change, forced-skip launch materialization, actual launch request, provider launch failure, permission prompt regression, and normal Start/Stop operations
- FR-051: Browser/embedded web verification for Issue Monitor Settings must include the permission readiness states
- FR-052: This UI contract must not change FR-015's PR/user verification semantics. Skip permissions only prevent provider tool-permission prompt stalls

### Repeated-Blocker Visibility in Monitor Queue（FR-053〜FR-055）

- FR-053: Issue Monitor は queue 内の各 Issue について、linked Improvement Candidate の occurrence 回数を取得できる場合に反復回数バッジを表示しなければならない。取得できない Issue は現行表示のままとする（fail-open）（#3164 Retirement 後は candidate の供給源が置換経路に変わる）
- FR-054: queue の既定並び順は occurrence 回数の降順を priority ヒントとして用いる。ただし FR-007 のユーザー手動 reorder が存在する場合はそれを常に優先しなければならない（Baseline により PM authority が有効な間はこの限りでない）
- FR-055: 本 addendum は表示・並び順の提示のみを対象とし、autonomous mode（#3200）の eligibility・attempt counter・auto-merge 挙動を変更してはならない

### Background Agent placement and on-demand terminal（FR-056〜FR-084）

- FR-056: Issue Monitor の auto queue、`Launch Now`、Implementation resume、autonomous independent review は固定 `Background` placement で materialize しなければならない。これは FR-015 の「通常 Agent window として表示」の部分だけを置き換え、forced skip permission と workflow gate の契約は維持する
- FR-057: `WindowPlacement` は backward-compatible な `background` variant を持ち、Background window を shared Canvas focus、arrange、cycle、tab grouping、docking、Window list の対象外にしなければならない
- FR-058: Issue Monitor の Background placement を visible launch に切り替える設定を追加してはならない
- FR-059: `Open terminal`／Hide、表示 geometry、z-order は client-local state とし、別 client の Canvas presentation を変更してはならない
- FR-060: Background terminal の titlebar close は確認付き `close_window` へ送らず viewer-local Hide とし、runtime を停止してはならない。停止は明示 `Pause` 操作だけが行う
- FR-061: Issue Monitor と Work は Monitor-managed session ごとに role、状態、`Open terminal`、`Pause`、`Resume` を表示しなければならない。`MONITOR` cell は active count と attention count を維持する
- FR-062: Waiting、Error、NeedsHuman、input-required、launch failure は toast と Monitor/Work status を更新するが terminal を自動 reveal してはならない
- FR-063: 明示 Pause は既存 `stop_window` primitive を再利用し、Session/terminal record を保持し、Issue の active capacity を解放し、Monitor state に自動再起動抑止を永続化しなければならない
- FR-064: Resume は既存 `restart_window`／exact Session resume primitive を再利用する。capacity に空きがなければ `resume_queued` を永続化し、次の空きで一度だけ resume しなければならない
- FR-065: Background record に live runtime がない場合は `stale` とし、旧 terminal output の Open と明示 Resume を提供しなければならない。Open terminal は暗黙 resume または fresh launch を行ってはならない
- FR-066: Monitor-managed session record は `implementation`／`review` role と `active`／`paused`／`resume_queued` control state を保持し、一つの Issue に複数 role session を保持できなければならない
- FR-067: `IssueMonitorInboxItem` は role 別 session view を backward-compatible な追加 field として公開しなければならない
- FR-068: Background launch は window record を process spawn より先に durable persistence barrier へ通さなければならない。write error または bounded timeout は `LaunchFailed` とし、spawn、capacity 消費、visible fallback を禁止する
- FR-069: Background terminal の viewer-local reveal は既存 terminal buffer/pending-output/snapshot ownership を再利用し、Hide または client disconnect で runtime/terminal history を破棄してはならない
- FR-070: 既存 Canvas placement と旧 Monitor launch record はそのまま読み込み、新規 Background launch のために一括 migration、強制 Hide、window id 変更を行ってはならない
- FR-071: autonomous independent review dispatch は review role を launch feedback と永続 record に渡し、Implementation session を上書きせず、Issue detail から両方の terminal を選択可能にしなければならない
- FR-072: Background spawn gate は generation-fenced な二段 ACK とする。blind な whole-prefs overwrite を追加してはならない
- FR-073: persistence ACK は issue number、window id、role、launch generation、期待する Background/Starting record へ相関しなければならない
- FR-074: error、timeout、partial write、late ACK、cancel された generation は spawn 不能に fence し、内部 launch/capacity 予約を解放しなければならない
- FR-075: durable ACK 後の spawn failure は Background Error/LaunchFailed record と session mapping を保持する。retry は新 generation を使う
- FR-076: Starting 中の Pause は pending barrier/spawn continuation を cancel し、Paused を durable 化する。Pause/Resume の重複操作と同一 generation の重複 ACK は idempotent でなければならない
- FR-077: Paused と ResumeQueued は Monitor 稼働中に GitHub claim heartbeat を維持するが active execution slot を消費してはならない
- FR-078: Stale は claim heartbeat と active slot を保持しない。Stale Resume は just-in-time claim、owner freshness、forced skip、Issue terminal state、capacity を再検証する
- FR-079: Background record について client reload/disconnect は presentation-only とする。project close/app restart では live だった Active/Starting だけを Stale + explicit Resume へ復元する。これは Background に限り FR-021〜FR-023 の pending/re-engage より優先する
- FR-080: Background placement policy は Monitor materialization の単一関数/decision point で適用し、全入口が使用しなければならない
- FR-081: placement 変更は GitHub claim、forced skip permission、user/PR/verification/merge gate、autonomous reviewed-SHA gate を迂回してはならない
- FR-082: Paused/ResumeQueued は autonomous stuck/retry/review dispatch の対象外とし、Resume 時に liveness 基準時刻を更新する。`max_active_agents` は active Issue 数を数え、同一 Issue の Review record で二重加算しない
- FR-083: viewer-local Open は初回 frame を current viewport 内へ配置し、同一 viewer session で Hide/Reopen した場合は local geometry/z-order を再利用する
- FR-084: Open/Pause/Resume/role selector/attention には keyboard 操作、aria label、focus restoration、English-only user copy を提供する

### キュー依存とバンドル実行（FR-085〜FR-093）

- FR-085: Monitor は Issue body の構造化セクションから `Blocked-by:`／`Bundle-with:` マーカーを決定論的に解析しなければならない。マーカーを持たない Issue の挙動は変更してはならない
- FR-086: 起動選定は「先頭 pop」から「ready-scan」に変更しなければならない。queue 先頭から順に走査し、blocker 未解決または bundled member を飛ばして最初の ready な Issue を起動する
- FR-087: `Blocked-by:` の blocker がすべて Done 相当になるまで、その Issue を起動してはならない。blocked 中は inbox に `BlockedByDependency` と blocker 番号を表示する。判定不能時は fail-open
- FR-088: 循環依存を検知した場合、当該循環に含まれる依存を無効化して通常キュー扱いとし、Issue サーフェスに循環警告を表示しなければならない。自己参照マーカーは無視する
- FR-089: `Bundle-with:` を持つ Primary の起動は、(1) 1 つの active スロットのみ消費、(2) ブランチは `work/issue-{primary}`、(3) claim は Primary と全 bundled member 分を just-in-time 取得（1 件でも他者 claim 済みなら bundle 全体を blocked-by-claim とし部分起動しない）、(4) 全メンバーをキューから除去、(5) 起動プロンプトに bundle 全番号を伝達、しなければならない
- FR-090: bundle 実行の PR merge 検知時、Monitor は全メンバーへ fan-out しなければならない。全員を Merged（persisted）にし、bundled member へクロスリンクコメントを投稿して close する。fan-out の一部失敗はリトライ対象として残し、silent skip してはならない
- FR-091: bundle 起動時、Execution Control Record の `bundled_required_owners` に全 bundled member を記録しなければならない（#3248 FR-033 の受け皿）
- FR-092: `issue.monitor.status` および Issue サーフェスの表示は、`BlockedByDependency` と `BundledWith` を機械可読に含めなければならない
- FR-093: requeue は bundle 全体を一体として扱い、bundled member を個別の独立行に分解してはならない。bundle 解除は body から `Bundle-with:` マーカーを除去した次の scan でのみ行われる

### Monitor navigation と execution control の明示（FR-094〜FR-096）

- FR-094: Status Strip の `MONITOR` cell は navigation-only affordance として、`Start`／`Launch now` から区別しなければならない。クリックによって enabled state、profile、queue、claim、launch request、active capacity を変更してはならない
- FR-095: saved launch profile が無い `Start` は fail-before-claim 契約を維持しつつ、Monitor surface に「Agent は起動されていない」理由と設定保存後の次操作を英語で表示しなければならない
- FR-096: saved launch profile がある `Start`、navigation-only の `Open Monitor`、個別の `Launch now` は、status copy、accessible label、frontend action log、browser verification で機械的かつ視覚的に識別できなければならない。新しい backend lifecycle state や event kind は追加しない

### recent events history と closure reconciliation（FR-120〜FR-131）

- FR-120: Persist and expose an additive `recent_events` history without replacing or repurposing `last_error` or row `error_message`
- FR-121: Every event MUST include a stable event ID, RFC 3339 occurrence time, issue number, typed kind, level, and message; attempt number, retry budget, retry-scheduled state, and slot-released state MUST be included when applicable
- FR-122: A user-relevant transition MUST create one domain event, from which both durable history and the existing live toast are projected
- FR-123: Preferences MUST deserialize legacy files with an empty default history, persist history across restart, and reconcile concurrent writers by event ID with deterministic ordering
- FR-124: Recent history MUST retain at most 100 unique events, evict oldest entries first, and expose a monotonic truncation indicator
- FR-125: `IssueMonitorAgentStatus` and JSON operation `issue.monitor.status` MUST expose the same history for both live-daemon and offline preference reads, without mutating monitor state
- FR-126: `daemon.subscribe` remains a best-effort low-latency notification channel; durable replay and audit belong to status, so this change MUST NOT add a second replay protocol
- FR-127: The monitor MUST treat an explicit `Closed` candidate and absence from a complete Live open-Issue snapshot as authoritative closure evidence. Cache or LiveIncomplete absence MUST NOT be authoritative
- FR-128: Closure reconciliation MUST remove the Issue atomically from active launches, queue, current inbox, failed-Issue state, failed-window state, autonomous work records, pending delivery/review state, and uncommitted claim/auto-merge grant effects. An attempting or already-successful remote grant MUST leave a durable compensating release/disarm obligation
- FR-129: Closure and reopen observations MUST use a durable, evidence-domain-tagged, monotonically generated fact with backward-compatible preference decoding
- FR-130: The status projection MUST exclude unresolved Board escalations whose owner Issue is explicitly closed in the canonical cache. Missing or unreadable cache evidence MUST preserve the escalation
- FR-131: Existing JSON field names and enum spellings MUST remain compatible. A closed Issue MUST NOT remain as a current-action inbox or `needs_human` row after reconciliation

### bounded merge reconciliation（FR-147〜FR-153）

- FR-147: merge reconciliation は全 merged PR の列挙を廃止し、Monitor が保持する tracked／untracked launch-plan branch の bounded batch のみを照合しなければならない（#3200 FR-076 と整合）
- FR-148: batch cap は 20 branch/scan とし、候補順は安定 sort、開始位置は durable な単調 `merge_reconciliation_generation` から導出する
- FR-149: `merge_reconciliation_generation` は serde default 0、保存対象、cross-process rebase では max を採用する。wire shape は互換でなければならない
- FR-150: reconciliation の前に free `gh api rate_limit` snapshot を取得し、GraphQL remaining が dynamic reserve と batch 最大 cost の合計以下なら reconciliation query を実行してはならない
- FR-151: reconciliation failure は current active/merged state について fail-closed としつつ scan orchestration では非致命でなければならない
- FR-152: rate-limit failure と reset recovery は `gwt_core::github_quota` の既存分類・`QuotaGate` を再利用しなければならない。別の backoff state machine を導入してはならない
- FR-153: default interval の 1 時間 worst-case query count を自動テストで固定し、240 < 2500 を保証しなければならない

### 端末ごとの明示キュー（FR-156〜FR-174）

- FR-156: Issue Monitor は `terminal_queues` を project-local state に永続する
- FR-157: スキャンのキュー母集団は自 hostname の `entries` とする。未エンキューの open Issue は自動起動の対象にしない（自動補充が有効な場合を除く）
- FR-159: 自 hostname の `entries` が空（未定義を含む）の repository では、従来の全件 derive にフォールバックする
- FR-160: `issue.monitor.queue.list`／`.push`／`.remove`／`.move` を提供する
- FR-161: GUI・PM・JSON operation は同一の operation を経由する。GUI 専用の書き込み経路を作ってはならない
- FR-162: キューへ積むとき GitHub claim へ `status: queued` と保持者 hostname を書く
- FR-163: 他端末の queued claim がある Issue への `push` は既定で拒否し、保持者を返す
- FR-164: queued claim は active claim より弱い。expire した queued claim は起動判定に影響しない
- FR-165: terminal queue が空のとき、自動補充が無効なら起動しない。有効なら設定された条件と上限の範囲で補充する
- FR-166: `issue.monitor.status` は自端末のキュー長、未エンキューの open Issue 件数、自動補充の状態を含む
- FR-167: hostname の正規化は 1 箇所に閉じる。参照されない terminal queue を検出し掃除できる
- FR-168: claim owner identity に host 成分を含める。形式は少なくとも host・username・process を含む
- FR-169: 既存形式（`username:pid`）で書かれた claim を読めること。移行期間中に旧形式の claim は従来どおり解釈する
- FR-170: host 成分を含む owner の一致・不一致をテストで固定する
- FR-171: キューへ積むとき、`queued` claim の書き込みと合わせてラベル `gwt-queued` を付与する（ラベル = 無料の索引、claim = 正）
- FR-172: 他端末保持の判定は、まずラベルの有無で絞り、ラベルが付いている Issue についてのみ claim を確認する
- FR-173: ラベルと claim が食い違った場合は claim を正とする。ラベルはキャッシュである
- FR-174: ラベル付与・削除の失敗は投入操作を失敗させない。ラベルは最適化である

### 起動・立て直しの決定者の一本化（#7007 項目219、2026-12-05 バッチ B11 で統合）

- FR-175: セッションの起動と立て直しの実行は Monitor だけが行う。PM は検知と判断材料の用意までを担い、起動が要ると判断したら型つき操作で Monitor へ依頼する（#7007 項目159の PM の権限は、この「依頼できる」形で持つ）。#7007 項目150・163の「PM が立て直す」「自動で立て直す」は、実行主体を Monitor と読み替える。手動の起動ウィザードは、人が Monitor の代わりに起動する経路として位置づけ、自動起動と同じ項目立てで起動する（#7007 項目219）

### Issue 接頭辞付き FR 系列（原典の ID をそのまま保持）

- FR-4328-1（#4328 scan 観測より後の launch を保持する）: canvas 観測後に確定した launch に対して、その古い観測の不在・停止・idle を根拠に close、binding 削除、slot 解放を行わない。GUI と daemon の双方で成立すること
- FR-4328-2: ACK 待ちの own delivery は既存 delivery 契約の間 Launching として数え、稼働中の own binding を scan/reload で失わない
- FR-4328-3: 明示的な Stop/requeue、exact generation close、terminal completion、および本当に消失した window の回収を維持する。旧 prefs は引き続き読めること
- FR-4334-1（#4334 env に依存しない待機解除の手本）: 英語・日本語 canonical guidance の待機申告・解除例は owner の number を明示し、生成 SKILL.md に反映する
- FR-4334-2: issue_unknown の拒否は lease を解放しないことと、number 明示による再試行を案内する
- FR-4213-1（#4213 completed panes and admission consistency）: Keep prompt-ready panes distinguishable from processing panes in Monitor/GUI output, and retain error panes in pane.list accounting
- FR-4213-2: Reclaim an old error pane when the same Issue has a live successor, without closing the successor or an active execution
- FR-4213-3: Recheck max_active against latest occupied slots when committing an acquired claim. Compensate a claim that no longer fits using exact ReleaseClaim
- FR-4213-4: Reclaim Monitor-owned prompt-ready implementation panes with Completed/Blocked executions even after the launch binding was removed
- FR-4158-1（#4158 project-local label allow-list admission）: project-local IssueMonitorPrefs に allowed_labels を永続化する。未設定/空配列はラベル制限なし。照合は大小文字を無視する
- FR-4158-2: 一致しない open Issue は実効キュー/新 claim/自動補充/urgent admission から静かに除外し、needs_human に追加しない。実行中 launch の binding と active slot は保持する
- FR-4158-3: live snapshot の全 Issue を closure reconciliation に渡す。許可リストは fetch の母集団を切り詰めない
- FR-4158-4: 明示 terminal queue の保存された選択は維持し、ラベル不一致の選択を実効 projection と launch queue から外す
- FR-4158-5: `issue.monitor.config.set` と GUI から allowed_labels を更新できる。daemon/GUI の disk rebase で設定を保全する
- FR-4158-6: GUI/agent status に allowed_labels、label_excluded_count、label_excluded_issues を同じ観測から返す
- FR-4158-7: 通常 scan の live listing がラベル追加/削除を反映する。手動 issue.view refresh は不要
- FR-5080-1（#5080 queue-label inbox completeness）: REST `state=open&labels=gwt-queued` の HTTP continuation を終端まで読む。一般一覧が capped の場合は全 open 集合の LiveIncomplete provenance を維持する
- FR-5080-2: scan は queue-labelled open Issue を membership の有無にかかわらず state row として観測する。未 admitted 行は既存 Skipped と exclusion_reason で説明する
- FR-5080-3: canonical `issue.label add gwt-queued confirm_queue:true` が changed:true を返した後の scan/status にその行を持たせる。ラベル付与を暗黙的な launch admission としない
- FR-5080-4: `inbox_coverage` に観測した open queue-label 対象件数、対象の inbox 行数、欠落 Issue 番号と母集団の provenance を載せる
- FR-5080-5: membership 欠落ケースを小さい回帰 fixture で固定する
- FR-5066-1（#5066 Live restored binding and truthful wait acceptance）: Unbound status alone must not requeue a launch. Stuck recovery first reuses fresh live implementation-pane binding
- FR-5066-2: With no fresh snapshot but an existing physical runtime observation for the Issue, veto unbound stuck retry without changing tracking, waits or attempts
- FR-5066-3: A daemon wait declaration succeeds only when recorded by authoritative launch state. Otherwise return Rejected without a success receipt
- FR-5140-1（#5140 Windowless launch deadline）: Expose the elapsed wait and deadline once the 120-second windowless threshold is reached. The next poll or scan-commit transaction fails that launch and releases its active slot and exact claim
- FR-5140-2: Apply expiration to the latest persisted delivery after daemon scan rebasing, in the same transaction as the saved result
- FR-5140-3: Pending window creation must not suppress candidate scanning or admission into other free slots
- FR-5248-1（#5248 Successful pane close refreshes Monitor canvas observation）: A successful pane close publishes the complete post-close project canvas to the authoritative Monitor. The closed window must not remain a live observation used to park a requeued Issue
- FR-5248-2: Capture the canvas after accepted workspace removal and reuse the existing snapshot ordering/host/project provenance rules
- FR-5248-3: A delayed close or older in-flight snapshot must not erase a newer same-window-ID successor or another project/host window
- FR-5248-4: Real live unbound Monitor panes still park for duplicate-launch prevention (#5071). Only a successful close/complete newer observation removes the closed pane
- FR-5248-R1（#5248 reopened: preserve live gate remediation）: When CI failure, independent-review rejection or acceptance drift requests remediation, retain the implementation window, exact launch binding and slot if live proof confirms it alive. Return the record to Implementing and require fresh review of the corrected head
- FR-5248-R2: Notify the owning implementation Session at its next managed hook boundary of the remediation reason and current acceptance IDs. The same rejected head must not repeatedly dispatch review or consume attempts while the window corrects it
- FR-5248-R3: Reconcile verified live owners even if their binding ledger disappeared. Preserve generation/host/tab/ACK ordering and conflicting-owner fences
- FR-4862-8（#4862 Unbound stuck recovery honors live worktree sessions）: Before classifying an unbound autonomous launch as a lost-window timeout, consult the process-held execution observation. A live Session or ambiguous runtime evidence vetoes failure recording and retry-attempt consumption
- FR-4862-9: Deterministically test the veto with a Queued row, an old stuck-eligible unbound launch, and a live SessionObservation in its worktree
- FR-4862-R1（#4862 Missing-pane recovery）: After two scan cycles with fresh ordered canvas observations showing the bound pane absent, automatically release and requeue the open unfinished row without incrementing or resetting attempts
- FR-4862-R2: A Monitor launch_failed or agent_failed row is displayed as its existing failed state in Backlog with its failure reason
- FR-4862-R3: Reconcile restored persisted missing-pane bindings through the same observation-based recovery on startup scans
- FR-4862-R4: Regression coverage includes restart without a restored pane, ended/blocked missing panes, pre-pane launch failure projection, and cross-Issue duplicate binding repair
- FR-4862-R5（#4862 Deliberate hold）: A reasoned operator stop uses the existing durable stopped marker, displays Held with its reason rather than an error, and by default removes the Issue from this host launch queue
- FR-4862-R6: Launch diagnostics distinguish lineage, Work owner mismatch, window creation timeout and other launch failure; show a concrete recovery operation and the original reason
- FR-4862-R7: `issue.monitor.stop` exposes remove_from_queue (default true; explicit false retains this host queue membership while still holding launch). Queue removal and accepted stop persist atomically
- FR-4271-1（#4271 Automatic update settings belong to the update domain）: Settings > System is the only GUI toggle for app-wide auto-apply updates. Issue/Kanban has no duplicate control
- FR-4271-2: The existing update_settings service and global config own the preference and its one-time migration. Issue Monitor prefs, state, and status no longer expose auto_apply_updates
- FR-4271-3: update.settings.status is read-only. issue.monitor.config.set treats auto_apply_updates as an unknown parameter in both directions
- FR-4131-R1（#4131 Exact Session rebind after tab reincarnation）: Rebind an absent old window to its authenticated live replacement across a tab incarnation only when the current host snapshot, verified Issue ownership and exact process-held execution holder Session agree
- FR-4131-R2: Preserve fail-closed behavior for unknown or different holder Sessions, unverified windows, stale snapshots and old panes still alive
- FR-4131-R3: Reproduce two implementation windows, persisted Monitor prefs, restart and two restored windows; assert exact bindings, unique active Issues, occupied slot count of two and persistence across another prefs reload
- FR-6880（#6880 multipart artifact readiness recovery）: A complete replacement plan/tasks artifact with open tasks remains ready. A partial read fails closed, names the missing section/part or zero tasks, and is retried on the next scan without PM requeue

## 受け入れ基準

- AC-001:（原典シナリオ 1）`auto-improve` label の有無に関係なく open Issue 全件が Monitor queue に表示される
- AC-002:（原典シナリオ 2）`gwt-spec` label の Issue は `LinkedIssueKind::Spec` として通常 SPEC Work の規則で起動される
- AC-003:（原典シナリオ 3）queue のリスト順を変更すると待機中 Issue の処理順が更新され project-local に保存される
- AC-004:（原典シナリオ 4）max active agents が 2 のとき、active work が 2 件未満の間だけ次の Issue が起動する
- AC-005:（原典シナリオ 5）別端末が同じ Issue に active claim を持つ場合、この Monitor は起動せず blocked-by-claim を表示して次の候補へ進む
- AC-006:（原典シナリオ 6）自動起動した Agent は effective `skip_permissions=true` で permission prompt で停止せず、user approval／PR verification／merge gate は既存 workflow のまま使われる
- AC-007:（原典シナリオ 7）Issue Monitor window を閉じても `MONITOR` cell に状態と queue/active が残り、クリックで window を再表示できる
- AC-008:（原典シナリオ 8）作業 PR が merge されると Issue は Merged になり active スロットが解放され、次の Issue が起動できる
- AC-009:（原典シナリオ 9）未 merge で window を閉じた Issue は pending に戻り、既存セッションが resume され fresh 起動しない（Background record は FR-079 の復元規則が優先）
- AC-010:（原典シナリオ 10）プロジェクトタブを閉じると active は pending に戻り、Merged は維持される
- AC-011:（原典シナリオ 11）再起動時、生存ウィンドウの無い Launched は Launched として復元されず pending として扱われ、Merged は維持される
- AC-012:（原典シナリオ 12）launched/merged Issue の GitHub Issue がクローズされると Released になる
- AC-013:（原典シナリオ 13）Merged 済みでまだ open の Issue は自動再 launch されない（手動 Launch Now を除く）
- AC-014:（原典成功基準）`cargo test -p gwt --test issue_monitor_test` が eligibility、kind mapping、priority order、max active、JIT claim を検証して GREEN になる
- AC-015:（原典成功基準）`cargo test -p gwt issue_monitor --lib` が daemon payload と launch request generation を検証して GREEN になる
- AC-016:（原典成功基準）`cargo test -p gwt --test issue_monitor_protocol_test` が protocol contract を検証して GREEN になる
- AC-017:（原典成功基準）`cargo test -p gwt embedded_web_issue_monitor` が Monitor queue list、priority controls、max active control の埋め込み UI contract を検証して GREEN になる
- AC-018:（原典成功基準）Frontend unit tests が Status Strip `MONITOR` cell の表示・alert・open/focus command を検証して GREEN になる
- AC-019:（原典成功基準）Playwright live E2E が window close 後も `MONITOR` cell が状態を保持し、クリックで再表示できることを検証して GREEN になる
- AC-020:（原典成功基準）`cargo test -p gwt-core -p gwt --all-features`、`cargo clippy --all-targets --all-features -- -D warnings`、`cargo fmt --check` が成功する
- AC-021:（原典成功基準）Fresh gwt instance で Issue Monitor を開いたとき、open Issue が表示され、優先度変更、max active 変更、closed-window Status Strip 状態表示が UI に反映される
- AC-022:（Addendum 群）Agent settings toolbar と wire contract（launch profile の保存・正規化・no-profile guard）が成立する
- AC-023:（Addendum 群）Settings Panel の 3 グループ構成と Autonomous tuning の分離永続化が成立する
- AC-024:（Addendum 群）Execution Permission Readiness の UI 表示と launch 前 gating が成立する
- AC-025:（Addendum 群）Repeated-Blocker Visibility（occurrence バッジと priority ヒント、手動 reorder 優先）が成立する
- AC-026:（Addendum 群）Background placement と on-demand terminal（viewer-local Open/Hide、Pause/Resume、Stale）が成立する
- AC-027:（Addendum 群）Background lifecycle の durable launch completeness（二段 ACK、generation fence、復元規則）が成立する
- AC-028:（Addendum 群）キュー依存（`BlockedByDependency`）とバンドル実行（`BundledWith`、fan-out close）が成立する
- AC-029:（Addendum 群）Monitor navigation の明示（navigation-only cell、Start の識別可能性）が成立する
- AC-030:（Addendum 群）recent events history の永続化と status への同一公開が成立する
- AC-031:（Addendum 群）closure reconciliation（Closed の権威判定と原子的除去、補償 obligation）が成立する
- AC-032:（Addendum 群）provider-wide quota hold（#3785）が成立する
- AC-033:（Addendum 群）bounded merge reconciliation と backlog/cursor 契約（#3821）が成立する
- AC-034:（Addendum 群）inbox population preservation（#4184）と REST continuation completeness が成立する
- AC-035:（Addendum 群）端末ごとの明示キューと queued claim／`gwt-queued` ラベルの二層化が成立する
- AC-036:（Addendum 群）scan 観測より後の launch の保持（#4328）と env に依存しない待機解除の手本（#4334）が成立する
- AC-037:（Addendum 群）completed panes と admission consistency（#4213）が成立する
- AC-038:（Addendum 群）exact runtime duplicate reconciliation（#4466）と binding registration／process liveness（#4244）が成立する
- AC-039:（Addendum 群）project-local label allow-list admission（#4158）と PM priority operations（#5079）が成立する
- AC-040:（Addendum 群）live restored binding と wait acceptance（#5066）、active execution claim retention（#5056）が成立する
- AC-041:（Addendum 群）pane close 時の canvas observation refresh（#5248）と live gate remediation の保持が成立する
- AC-042:（Addendum 群）launch deadline と late materialization（#5289）、dead terminal generation の slot accounting（#4446）、restart-stranded launch recovery（#4383）が成立する
- AC-043:（Addendum 群）nonblocking Monitor launch completion（#5596）、pending-delivery pane ownership（#5642）、daemon scan observability（#5644）が成立する
- AC-044:（Addendum 群）claim admission と accounting diagnostics（#5002）、active wait と Stop compatibility（#5630）、max active commits と provenance（#5026）が成立する
- AC-045:（Addendum 群）closed-window binding release（#5783）、duplicate admission 前の recovery（#5840）、open PR 待機中の再 launch 抑止（#4157）、scan failure diagnostics（#3924）、transient launch delivery 復旧（#3642）、same-Issue startup context（#4241）、quota recovery（#4227 系）、concurrent build/verify load 下の launch（#6393）、Session rebind（#4131）、hook correlation（PM0453/0454）、materialization convergence（#6861）、multipart artifact readiness（#6880）、priority provenance（#5083）が成立する
- AC-046: セッションの起動と立て直しは Monitor だけが実行し、PM は検知と判断材料の用意と、型つき操作での依頼だけを行う。手動の起動ウィザードからも、自動起動と同じ項目立てで起動できる。（検証方法：起動・立て直しの実行主体の確認）（#7007 項目219）

## 非機能要件

- NF-001: Monitor はバックグラウンド runtime であり、window を閉じても有効状態と進捗が Status Strip から確認できなければならない
- NF-002: claim と queue の重複防止は複数端末・複数マシン間で成立しなければならない（GitHub comment claim が正、ラベルは索引）
- NF-003: Monitor の scan と launch は fail-closed な readiness 判定（#3214 FR-038／FR-039 の消費）を前提とし、判定不能な候補を起動してはならない

## 依存仕様

- autonomous-work-model（#3214: readiness／hold の定義と Issue/Execution surface。Phase 15 の表示統合が残件）
- issue-monitor-autonomous-mode（#3200: autonomous eligibility／merge gate／global resource cap の owner。本 SPEC は engine を提供する）
- managed-hooks-v2（#3248: Execution Permission Readiness Gate の owner）
- notification-toast-center（#3206: Monitor の通知表示先）
- #3431（PM。`issue.monitor.launch_now` の指示者であり、claim/slot/materialization/spawn は Monitor engine が専有する）
- #1938（Issue Bridge）、#1939（semantic search／index）、#1921（Agent management／launch wizard）、#2077（Runtime daemon）
- いずれも本ファイルの depends_on には含めない（エンジンと利用側の関係は本節に記録する）

## 設計

claim の二層化（2026-09-10 Amendment 2）: 重複防止は「ラベル = 無料の索引、claim = 正」が原則。`gwt-queued` ラベルで他端末保持の候補を絞り、ラベルが付いている Issue についてのみ claim を確認する。ラベルと claim が食い違った場合は claim を正とする。

Background placement の位置づけ（Baseline）: Background Agent placement の tasks は #3214 Phase 16 と #2359 の projection/lifecycle と重なる。再スコープされて direct owner が定まるまでは現行の #3165 work ではなく、Monitor engine は第 2 の Work/Execution surface を作らない。

その他の後続 Addendum 群（原典に記録）: #3785 provider-wide quota hold、#3821 bounded merge reconciliation、#4184 inbox population preservation、#4328 scan 観測後の launch 保持、#4334 待機解除の手本、#4213 completed panes、#4466 exact runtime duplicate reconciliation、#4244 binding registration、#4158 label allow-list、#5079 PM priority operations、#5080 queue-label inbox completeness、#5066 live restored binding、#5056 claim retention、#5248 pane close refresh、#5287 board availability diagnostics、#5289 launch deadline、#4862 unbound stuck recovery／missing-pane recovery／deliberate hold、#4446 dead terminal generation、#4383 restart-stranded recovery、#4271 update settings の移管、#5596 nonblocking launch completion、#5642 pending-delivery pane ownership、#5644 daemon scan observability、#5002 claim admission diagnostics、#5630 active wait、#5026 max active commits、#5783 closed-window binding release、#5840 recovery before duplicate admission、#4157 open PR 待機、#3924 scan failure diagnostics、#3642 transient launch delivery、#4241 same-Issue startup context、#4222 quota recovery、#6393 concurrent load launch、#4131 Session rebind、#6861 materialization convergence、#6880 multipart artifact readiness、#5083 priority provenance。これらは原典 Addendum の記述どおりに効力を持ち、本転記では FR 系列と AC 対応で代表する。

## 変更履歴

- 2026-12-04: Issue #3165 から転記（version 1, revision 1）
- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B11 として、項目219（起動・立て直しの決定者は Monitor に一本化）を統合し、FR-175・AC-046 を追記した。対応表は specs/MIGRATION.md を参照。
