---
id: issue-auto-improve-monitor
title: Issue Auto-Improve Monitor（Issue Monitor エンジン）
area: monitor
version: 2
revision: 1
status: current
depends_on: []
issues:
  - 3165
supersedes_issues:
  - 3165
---

# Issue Auto-Improve Monitor（Issue Monitor エンジン）

> 転記注記: 原典は Issue #3165 のコメント格納型 SPEC（現行版は 2026-11-27 再投稿の 5 分割コメント、コメント [315]〜[319]。本文＋多数の Addendum を内包する統合再投稿。初期版はコメント [80]）。原典（コメント ID 7215199631／7215199956／7215200350／7215200774／7215201147）に定義行のある FR-001〜FR-113・FR-120〜FR-174 と Issue 接頭辞付き FR 系列（FR-4158-* 等）を、原典の ID と文面のまま転記した。FR-114〜FR-119 は原典にも定義行が無い（欠番）。受け入れシナリオ 1〜13 を AC-001〜AC-013 へ、成功基準を AC-014〜AC-021 へ、Addendum 群のシナリオを AC-022〜AC-045 へ対応付けた（対応表は specs/MIGRATION.md）。原典が ID を付けた受け入れ基準 58 件（`AC-4328-1` などの接頭辞つき）は原典の ID のまま転記した（原典のチェック欄は 47 件がチェック済み、8 件が未チェック、3 件はチェック欄なし）。原典の番号シナリオ 87 件と見出しシナリオ（`Scenario N`）42 件の計 129 件は、原典の文面のままでは収録していない（シナリオ 1〜13 には AC-001〜AC-013、Addendum 群には AC-022〜AC-045 の集約の行が対応する）。**状態注記**: 2026-08-07 Current Baseline（normative）により、本 SPEC は Issue Monitor エンジンの owner である（all-open candidate scan、readiness/exclusion consumption、priority queue、JIT claim、launch profile/readiness、launch/slot lifecycle、dependency/bundle ready-scan、Monitor 固有 status/control）。`auto-improve` label gate と Quick Issue／Intake one-click launch は obsolete（Intake lane は #3245 で廃止、Issue 登録／Add Issue surface は #3214 Phase 15／#3461 と PM #3431 が所有）。readiness／exact `hold` の logic と shared states は PR #3468／#3469 で delivered であり再実装しない。autonomous eligibility／merge gate／global resource cap は #3200、ユーザー向け Issue/Execution surface と Resolved(PR) は #3214、PM 由来の semantic priority は #3431 が owner であり、PM authority が有効な間は「manual reorder always wins」は成立しない。子 Issue 仕様のコメント（#7365 向けコメント [311]、#8088 向けコメント [342]）は本 SPEC の原典に含めない。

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
- FR-015: Monitor が起動する Work は通常の Agent window として表示されるが、provider tool permission prompt で停止してはならない。Issue Monitor launch は effective `skip_permissions=true` を強制するか、provider/custom agent がそれを表現できない場合は claim/launch 前に block しなければならない。user approval、PR/user verification、merge gate は bypass してはならない。（Background 配置への読み替えは FR-056）
- FR-016: Operator Status Strip は Issue Monitor window の有無に関係なく `MONITOR` cell を表示し、disabled でも `Off` を表示しなければならない
- FR-017: `MONITOR` cell は Issue Monitor status を compact に表示し、error/auth_required では alert 表示と hover title に詳細を含めなければならない
- FR-018: `MONITOR` cell のクリックは Issue Monitor window を open/focus するだけで、Start/Stop/Configure などの状態変更操作を直接実行してはならない。
- FR-019: Monitor は launched Issue の作業 PR が develop にマージされたことを検知し、その Issue を Merged 状態にして active スロットを解放しなければならない（branch→PR merged 検知。取得失敗時は Launched を維持し誤検知しない）。
- FR-020: active スロットは Merged および window / project / restart クローズで解放され、max active 未満になれば次の Issue を起動できなければならない（FR-009 の前提）。
- FR-021: 作業がマージされていない Issue のウィンドウ/プロジェクトを閉じた場合、Monitor は偽の完了 / Closed 状態を作らず、その Issue を pending（queue）に戻さなければならない。中途半端な完了状態を作ってはならない。
- FR-022: 閉じた未完 Issue のエージェントセッションは保持し、通常の close/re-engage では Monitor が既存セッションを resume（`SessionMode::Resume`、`latest_resumable_branch_session`）し、対象 branch に安全に resumable な session がある限り fresh 起動してはならない。ただし explicit failover または AgentFailed retry は FR-100〜FR-104 の `FreshRequired` を優先し、旧 provider conversation を resume してはならない。
- FR-023: gwt 再起動時、生存ウィンドウの無い Launched を Launched として復元してはならない（pending として扱う）。stale Launched を残さない。
- FR-024: GitHub Issue がクローズ（リリース等）された launched / merged Issue は Released 状態にしなければならない。scan の open 集合突き合わせで検知してよい。
- FR-025: Merged は project-local に永続化し、まだ open でも自動再 launch してはならない（手動 Launch Now を除く）
- FR-026: Monitor の inbox state に Merged / Released を追加し、daemon broadcast / frontend protocol の snake_case contract（`merged` / `released`）と window-close control（`window_closed`）を後方互換で保証しなければならない（FR-014 準拠）。

### Agent settings toolbar／wire contract（FR-027〜FR-036）

- FR-027: Issue Monitor toolbar は project-local launch profile を編集する `Agent settings` 常設操作を提供しなければならない
- FR-028: `Agent settings` は Launch Wizard の保存専用モードを開き、保存時に agent window を起動してはならない
- FR-029: 保存対象は `IssueMonitorPrefs.launch_profile` とし、agent id、model、reasoning、version、session mode、permissions skip、runtime target、Docker service/lifecycle、Windows shell を既存 profile と同等に保持しなければならない。ただし linked producing-work Execution では保存値の `permissions skip=false` / missing は launch 時に effective true へ正規化され、skip-less Execution が launch-ready と表示されてはならない。
- FR-030: saved launch profile が無い状態で Issue Monitor を Start した場合、Issue claim / launch を開始せず Agent settings を開かなければならない。通常 Launch Wizard の last settings は prefill に使ってよいが、自動起動可能条件としては扱ってはならない。
- FR-031: 各 Issue 行の `Configure` は同じ project-local launch profile 設定への shortcut として維持し、per-Issue launch profile override を導入してはならない
- FR-032: Issue Monitor status summary は saved profile / unsaved last settings / missing profile を区別して表示し、`Default: configure to override` のような曖昧な文言で起動可能に見せてはならない。
- FR-033: `Start` の no-profile guard は launch-driving state を publish する前に評価しなければならない。saved profile が無い場合、`SetIssueMonitorEnabled` 相当の有効化 publish、daemon scan/claim、local fallback launch 判定へ進まず、global Agent settings を開く。
- FR-034: FR-029 の launch profile field は field-level round-trip test で保証しなければならない。`IssueMonitorPrefs.launch_profile` に保存された事実だけでは受け入れ済みにしない。
- FR-035: Issue Monitor Agent settings は launch profile 専用 surface とし、Autonomous tuning（review model、retry、timeout、auto-merge gate など）を UI payload、保存 payload、status payload に混入させてはならない。
- FR-036: `IssueMonitorConfigureProfile` / `issue_monitor_configure_profile` は frontend action log の Issue Monitor configuration action として分類し、audit/debug で row shortcut と toolbar primary action を識別できなければならない。

### Settings Panel and Add Issue Entry（FR-037〜FR-045）

- FR-037: Issue Monitor toolbar must provide a `Settings` control that opens an in-surface settings panel. The panel must use the existing Operator Design System tokens and must not introduce a separate floating settings window
- FR-038: The Settings panel must group controls as `Launch`, `Monitor`, and `Autonomous`. `Launch` links to Agent settings; `Monitor` owns Start/Stop-facing operational settings such as Max active; `Autonomous` owns Autonomous mode and tuning.
- FR-039: Autonomous tuning edits must persist to `IssueMonitorPrefs.autonomous_tuning` and must not be mixed into `IssueMonitorPrefs.launch_profile`. Daemon persistence must continue preserving GUI-owned `launch_profile` and `autonomous_tuning` rather than clobbering them with stale daemon memory.
- FR-040: Add frontend/backend protocol support for updating autonomous tuning from the Issue Monitor screen. The event must validate bounded numeric fields and optional review model before saving prefs and broadcasting refreshed status
- FR-041: The Settings panel must expose only operational fields needed by users: Max active, Autonomous mode, review model, max attempts, stuck timeout, heartbeat interval, merge-watch timeout, deliver fix loop cap, retry backoff base/cap, and Agent settings link. Low-level poll interval, claim heartbeat, claim TTL, trigger label, and GitHub claim mechanics remain out of UI scope.
- FR-042: Issue Monitor must provide an `Add Issue` action that reuses the existing `open_intake_session` flow and sets the registration prompt through the existing `set_initial_prompt` path for the active project context. It must not introduce a new lightweight Issue creation wizard or persistence path.（Baseline により Add Issue surface の所有は #3214 Phase 15／#3461 へ移った）
- FR-043: Add Issue completion must rely on canonical Intake / Register Issue completion and Issue/SPEC readback. On successful Issue or SPEC readback, AppRuntime must refresh Issue Monitor candidates/inbox; failed or cancelled Intake must leave queue state unchanged.
- FR-044: Any existing Quick Issue wording near this workflow must not remain the primary call to action. It must be renamed/routed to Add Issue or clearly demoted in favor of Intake-backed registration.（Baseline により Quick Issue は obsolete）
- FR-045: Issue Monitor status and action logs must distinguish settings changes, Add Issue／Intake handoff, Agent settings configuration, and launch-driving Start/Launch actions

### Execution Permission Readiness（FR-046〜FR-052）

- FR-046: Issue Monitor Settings `Launch` section and status summary must render forced skip readiness from the saved `IssueMonitorPrefs.launch_profile`: skip forced/effective, provider support, unsupported provider/custom-agent mapping, missing custom skip mapping, or dropped forced-skip flag.
- FR-047: Issue Monitor `Start`, `Launch now`, row launch shortcuts, and daemon/local fallback launch paths must call the shared #3248 Execution Permission Readiness validator before claim acquisition, launch request creation, agent window spawn, active slot consumption, or prompt injection
- FR-048: If Execution Permission Readiness returns `unsupported_provider`, `missing_custom_skip_mapping`, or `skip_flag_dropped`, Issue Monitor must open the relevant settings surface or show an actionable inbox/status block and must leave queue/claim/active state unchanged
- FR-049: Issue Monitor must not expose or accept skip-less interactive Execution as a normal launch mode. A provider permission prompt after launch is a regression and must be surfaced as `permission_prompt_regression`
- FR-050: Status copy and frontend action logs must distinguish permission-readiness block, settings change, forced-skip launch materialization, actual launch request, provider launch failure, permission prompt regression, and normal Start/Stop operations
- FR-051: Browser/embedded web verification for Issue Monitor Settings must include permission readiness states: missing saved profile, saved profile with skip enabled, saved profile with skip disabled but normalized to effective true, unsupported custom agent, and dropped forced-skip flag.
- FR-052: This UI contract must not change #3165 FR-015's PR/user verification semantics. Skip permissions only prevent provider tool-permission prompt stalls; they do not authorize PR/user verification or merge gate bypass.

### Repeated-Blocker Visibility in Monitor Queue（FR-053〜FR-055）

- FR-053: Issue Monitor は queue 内の各 Issue について、linked Improvement Candidate の occurrence 回数を取得できる場合に反復回数バッジを表示しなければならない。取得できない Issue は現行表示のままとする（fail-open）。（#3164 Retirement 後は candidate の供給源が置換経路に変わる）
- FR-054: queue の既定並び順は occurrence 回数の降順を priority ヒントとして用いる。ただし FR-007 のユーザー手動 reorder が存在する場合はそれを常に優先し、自動並び替えでユーザー順序を上書きしてはならない。（Baseline により PM authority が有効な間はこの限りでない）
- FR-055: 本 addendum は表示・並び順の提示のみを対象とし、autonomous mode（SPEC 3200）の eligibility・attempt counter・auto-merge 挙動を変更してはならない。

### Background Agent placement and on-demand terminal（FR-056〜FR-084）

- FR-056: Issue Monitor の auto queue、`Launch Now`、Implementation resume、autonomous independent review は固定 `Background` placement で materialize しなければならない。これは FR-015 の「通常 Agent window として表示」の部分だけを置き換え、forced skip permission と workflow gate の契約は維持する
- FR-057: `WindowPlacement` は backward-compatible な `background` variant を持ち、Background window を shared Canvas focus、arrange、cycle、tab grouping、docking、Window list の対象外にしなければならない
- FR-058: Issue Monitor の Background placement を visible launch に切り替える project/global/per-Issue 設定を追加してはならない。visible launch は通常 Launch Agent 導線の責務とする。
- FR-059: `Open terminal` / Hide、表示 geometry、z-order は client-local state とし、別 client の Canvas presentation を変更してはならない。live runtime、terminal output、runtime status は既存共有 source of truth を使う。
- FR-060: Background terminal の titlebar close は確認付き `close_window` へ送らず viewer-local Hide とし、runtime を停止してはならない。停止は明示 `Pause` 操作だけが行う
- FR-061: Issue Monitor と Work は Monitor-managed session ごとに role、Background/Needs attention/Paused/Resume queued/Stale、`Open terminal`、`Pause`、`Resume` を表示しなければならない。`MONITOR` cell は active count と attention count を維持する。
- FR-062: Waiting、Error、NeedsHuman、input-required、launch failure は toast と Monitor/Work status を更新するが terminal を自動 reveal してはならない
- FR-063: 明示 Pause は既存 `stop_window` primitive を再利用し、Session/terminal record を保持し、Issue の active capacity を解放し、Monitor state に自動再起動抑止を永続化しなければならない
- FR-064: Resume は既存 `restart_window`／exact Session resume primitive を再利用する。capacity に空きがなければ `resume_queued` を永続化し、次の空きで一度だけ resume しなければならない
- FR-065: Background record に live runtime がない場合は `stale` とし、旧 terminal output の Open と明示 Resume を提供しなければならない。Open terminal は暗黙 resume または fresh launch を行ってはならない。これは Background record に限り FR-023 の自動 pending/re-engage より優先する。
- FR-066: Monitor-managed session record は `implementation` / `review` role と `active` / `paused` / `resume_queued` control state を保持し、一つの Issue に複数 role session を保持できなければならない。既存 record は `implementation + active` として migrate する。
- FR-067: `IssueMonitorInboxItem` は role別 session view を backward-compatible な追加 field として公開しなければならない。既存 `launched_window_id` は旧 client 向けに現在 phase の代表 window id として維持する。
- FR-068: Background launch は window record を process spawn より先に durable persistence barrier へ通さなければならない。write error または bounded timeout は `LaunchFailed` とし、spawn、capacity 消費、visible fallback を禁止する
- FR-069: Background terminal の viewer-local reveal は既存 terminal buffer/pending-output/snapshot ownership を再利用し、Hide または client disconnect で runtime/terminal history を破棄してはならない
- FR-070: 既存 Canvas placement と旧 Monitor launch record はそのまま読み込み、新規 Background launch のために一括 migration、強制 Hide、window id 変更を行ってはならない
- FR-071: autonomous independent review dispatch は review role を launch feedback と永続 record に渡し、Implementation session を上書きせず、Issue detail から両方の terminal を選択可能にしなければならない
- FR-072: Background spawn gateはgeneration-fencedな二段ACKとする。Monitor session bindingはdaemon authorityまたは同等のlocal fallbackが既存prefs ownership/merge規則を守ってdurable化し、workspace barrierは対象projectの正確なBackground recordをdurable化しなければならない。blindなwhole-prefs overwriteを追加してはならない。
- FR-073: persistence ACKはissue number、window id、role、launch generation、期待するBackground/Starting recordへ相関しなければならない。通常coalescingで別snapshotに置換された成功、worker idle、global last errorの不在だけではspawnを許可してはならない。
- FR-074: error、timeout、partial write、late ACK、cancelされたgenerationはspawn不能にfenceし、内部launch/capacity予約を解放しなければならない。late successは新しいcompensating stateをenqueueし、restart reconciliationでも暗黙spawnしない。
- FR-075: durable ACK後のspawn failureはBackground Error/LaunchFailed recordとsession mappingを保持する。retryは新generationを使い、新processのspawn成功前に旧failure evidenceを削除してはならない。
- FR-076: Starting中のPauseはpending barrier/spawn continuationをcancelし、Pausedをdurable化する。Pause/Resumeの重複操作と同一generationの重複ACKはidempotentでなければならない。ResumeQueued中にMerged、Released、NeedsHuman、Issue closeへ遷移した場合はreservationを破棄する。
- FR-077: PausedとResumeQueuedはMonitor稼働中にGitHub claim heartbeatを維持するがactive execution slotを消費してはならない。Monitor停止またはapp終了後はheartbeatが自然停止し、既存TTL契約に従う。
- FR-078: Staleはclaim heartbeatとactive slotを保持しない。Stale Resumeはjust-in-time claim、owner freshness、forced skip、Issue terminal state、capacityを再検証し、他owner claim時はblocked表示してspawnしない。
- FR-079: Background recordについてclient reload/disconnectはpresentation-onlyとする。project close/app restartではliveだったActive/StartingだけをStale + explicit Resumeへ、PausedはPausedのまま、ResumeQueuedは保存済みResume intentのまま復元し、再開前にclaim、owner freshness、forced skip、Issue terminal state、capacityを再検証する。これはBackgroundに限りScenario 9〜11およびFR-021〜FR-023のpending/re-engageより優先し、legacy Canvas recordには適用しない。
- FR-080: Background placement policyはMonitor materializationの単一関数/decision pointで適用し、auto queue、Launch Now、登録+即launch、daemon/local fallback、resume、retry、independent reviewの全入口が使用しなければならない。
- FR-081: placement変更はGitHub claim、forced skip permission、user/PR/verification/merge gate、autonomous reviewed-SHA gateを迂回してはならない。persistence failure後はclaimをlaunch-driving状態としてheartbeatせず、retry時に再検証する。
- FR-082: Paused/ResumeQueuedはautonomous stuck/retry/review dispatchの対象外とし、Resume時にliveness基準時刻を更新する。`max_active_agents`はactive Issue数を数え、同一IssueのReview recordで二重加算しない一方、SPEC #3200のglobal resource capは実在processごとにImplementation/Review/Fixを数えなければならない。
- FR-083: viewer-local Openは初回frameをcurrent viewport内へ配置し、同一viewer sessionでHide/Reopenした場合はlocal geometry/z-orderを再利用する。複数viewerのresize競合は既存shared PTY resize契約に従うが、Canvas geometryは共有しない。
- FR-084: Open/Pause/Resume/role selector/attentionにはkeyboard操作、aria label、focus restoration、English-only user copyを提供する。README.mdとREADME.ja.mdにBackground/Open/Hide/Pause/Resume/Staleの利用方法と復旧手順を同等内容で記載し、通常Agent/Shell/legacy Canvasの非回帰を検証する。

### キュー依存とバンドル実行（FR-085〜FR-093）

- FR-085: Monitor は Issue body の構造化セクションから `Blocked-by:` / `Bundle-with:` マーカーを決定論的に解析しなければならない（AC チェックボックス解析と同様の deterministic parser。ローカルキャッシュの body でも動作し、追加 API 呼び出しを要しない）。マーカーを持たない Issue の挙動は変更してはならない。
- FR-086: 起動選定は「先頭 pop」から「ready-scan」に変更しなければならない。queue 先頭から順に走査し、blocker 未解決（FR-087）または bundled member（FR-089）を飛ばして最初の ready な Issue を起動する。飛ばされた Issue の queue 位置は維持する。
- FR-087: `Blocked-by:` の blocker がすべて Done 相当（merge 検知・Merged/Released 状態・completed probe・GitHub close のいずれか）になるまで、その Issue を起動してはならない。blocked 中は inbox に `BlockedByDependency` と blocker 番号（および blocker の hold 状態）を表示する。判定不能時は fail-open（既存 completed_probe と同思想）。
- FR-088: 循環依存を検知した場合、当該循環に含まれる依存を無効化して通常キュー扱いとし、Issue サーフェスに循環警告を表示しなければならない。自己参照マーカーは無視する
- FR-089: `Bundle-with:` を持つ Primary の起動は、(1) 1つの active スロットのみ消費、(2) ブランチは `work/issue-{primary}`、(3) claim は Primary と全 bundled member 分を just-in-time 取得（1件でも他者 claim 済みなら bundle 全体を blocked-by-claim とし部分起動しない）、(4) 全メンバーをキューから除去、(5) 起動プロンプトに bundle 全番号を伝達、しなければならない。bundled member の単独起動は抑止し `BundledWith` 状態で表示する。
- FR-090: bundle 実行の PR merge 検知時、Monitor は全メンバーへ fan-out しなければならない: 全員を Merged（persisted）にし、bundled member へ「Primary の PR で解決」クロスリンクコメントを投稿して close する。PR body には `Closes` を併記してよいが完了検知の正は Monitor の fan-out とする。fan-out の一部失敗はリトライ対象として残し、silent skip してはならない。
- FR-091: bundle 起動時、Execution Control Record の `bundled_required_owners` に全 bundled member を記録しなければならない（SPEC #3248 FR-033 の受け皿の初実装）。実行の完了判定・Stop gate との整合は #3248 の bundled-required coverage 契約に従う。
- FR-092: `issue.monitor.status`（Issue #3357）および Issue サーフェスの表示は、`BlockedByDependency`（blocker 番号・hold 状態・循環警告含む）と `BundledWith`（primary 番号含む）を機械可読に含めなければならない。
- FR-093: window close / launch 失敗 / stale 復元による requeue（FR-021, FR-023）は bundle 全体を一体として扱い、bundled member を個別の独立行に分解してはならない。bundle 解除は body から `Bundle-with:` マーカーを除去した次の scan でのみ行われる。

### Monitor navigation と execution control の明示（FR-094〜FR-096）

- FR-094: Status Strip の `MONITOR` cell は navigation-only affordance として、visible/accessible copy と frontend action log で `Start` / `Launch now` から区別しなければならない。クリックによって enabled state、profile、queue、claim、launch request、active capacity を変更してはならない。
- FR-095: saved launch profile が無い `Start` は既存の fail-before-claim 契約を維持しつつ、Monitor surface に「Agent は起動されていない」理由と設定保存後の次操作を英語で表示しなければならない。設定 panel を開くだけで成功表示にしてはならない。
- FR-096: saved launch profile がある `Start`、navigation-only の `Open Monitor`、個別の `Launch now` は、status copy、accessible label、frontend action log、browser verification で機械的かつ視覚的に識別できなければならない。新しい backend lifecycle state や event kind は追加せず、既存 event と readiness/status projection を正本とする。 この制約は監視の状態遷移を増やさないためのものであり、状態を一切変更せず既存 `gwt_ui_action` に記録する navigation 専用 audit event は除外する（PM裁定 2026-10-25T23:20Z、Issue comment 6404783119）。

### 2026-08-12 Addendum: completion-probe frontier と deadline policy の明確化（Issue #3528）（FR-097〜FR-099）

- FR-097（Readiness-first completion-probe frontier）: Monitor engine は saved launch profile、permission readiness、enabled state、current capacity、priority/hold を評価した後、claim 判断に必要な ordered candidate frontier だけを completion probe へ渡さなければならない。profile 不在、disabled、capacity 0 では probe を 0 回とする。
- FR-098（Ordinary-error fail-open / deadline fail-closed boundary）: 既存 `completed_probe` の fail-open compatibility は operation deadline 内で発生した通常の判定 error に限定する。deadline expiry または deadline 後に返った結果は #3200 FR-051/FR-059 の typed failure とし、negative outcome、unblocked、claimable へ変換してはならない。
- FR-099（Identity-bound JIT claim observation）: JIT claim selection は同じ scan tick の同一 Issue identity に結び付いた explicit completion outcome だけを利用する。commit-time rebase で新たに現れた candidate、未 probe candidate、別 Issue の outcome は claimable と推定せず、次 tick へ defer する。

### 2026-08-13 Addendum — Monitor relaunch session safety（Issue #3548）（FR-100〜FR-104）

- FR-100（Durable launch session strategy）: Monitor の queued/retry state、pending delivery、launch request は `ResumeIfSafe` / `FreshRequired` を lossless に保持しなければならない。既存 persisted state に field が無い場合は `ResumeIfSafe` として読み、通常 re-engage の互換性を維持する。
- FR-101（Origin-specific strategy）: explicit failover と AgentFailed retry は次の Implementation delivery を `FreshRequired` にする。通常 close/re-engage と明示 Resume は `ResumeIfSafe` を維持する。review delivery と手動 Launch successor UX の契約は変更しない。
- FR-102（Safe resume decision）: `ResumeIfSafe` は provider conversation が current worktree に `Present` であり、同じ native conversation を保持する active window または startup materialization が存在しない場合だけ exact Resume を許可する。missing、foreign、unknown、corrupt、known holder は fresh successor へ決定し、branch 一致だけで holder と推定してはならない。
- FR-103（Fresh successor authority）: `FreshRequired` または unsafe resume fallback は旧 native conversation id を argv / launch config へ渡さず、current provider profile を使う。同じ Issue/Work/Execution authority、claim、generation fence は維持し、新しい successor generation の spawn 成功前に旧 failure evidence を消してはならない。
- FR-104（Typed late conflict and budget neutrality）: safe-resume preflight 通過後の Resume writer conflict は message-only generic failure ではなく typed failure として AppRuntime / daemon / Monitor boundaryを通る。known holder が解決できる場合は window id を保持し、next delivery を `FreshRequired` で一度だけ再配送して autonomous attempt、retry backoff、NeedsHuman budget を消費しない。preflight で known holder を検出した場合は FR-102 の same-delivery fresh decision として扱い、failure や再配送を発生させない。

### 2026-08-25 Corrective Addendum: acceptance criteria readiness と plain Issue remediation（Issue #3736）（FR-105〜FR-109）

- FR-105（Heading parity）: acceptance criteria classifier は `Acceptance Criteria` と `受け入れ条件` を同じ canonical block heading として認識し、既存の日本語互換見出しを後退させてはならない。
- FR-106（Explicit criterion identity）: autonomous review の fail-closed coverage のため、machine-checkable item は checklist 内の明示的な `AC-N:` 識別子を要求する。この requirement は gwt-register-issue template と gwt-pm guidance に同じ意味で明記する。
- FR-107（Typed readiness diagnosis）: classifier は heading の有無、checklist item の有無、valid criterion ID の有無を区別し、eligibility failure は最初に欠けている構造を英語の actionable reason で返す。一律の block 不在 reason を使わない。
- FR-108（Guidance parity）: gwt-register-issue、generated gwt-pm guidance、README.md、README.ja.md は認識する日英見出しと `- [ ] AC-N:` requirement を同等に説明する。
- FR-109（Plain Issue body edit operation）: `issue.edit` JSON operation は positive Issue number と non-empty full body を受け取り、既存 Issue client mutation を通じて本文を全置換する。成功時は authoritative snapshot を cache に保存し、issue update outcome / obligation evidence を記録する。SPEC section edit、title/label/state mutation、direct `gh` bypass は行わない。

### 2026-08-25 Corrective Addendum: operator requeue resets exhausted autonomous attempts (Issue #3734)（FR-110〜FR-113）

- FR-110（Atomic attempt reset）: requeue success は common failure-release transition 内で persisted autonomous attempts を 0 にする。hold、stale launch window、retry/backoff、active phase の解除と同一 durable preferences transaction で commit し、full autonomous record clear は行わない。refused outcome は zero mutation とする。
- FR-111（Recovery authority boundary）: failure-held `agent_failed`、`launch_failed`、attempt-exhausted `NeedsHuman` は requeue 可能である。live launch または failure hold のない Issue の拒否契約は維持する。stop/failover authority は Issue #3732 の scope とし変更しない。
- FR-112（Observable reset outcome）: success response と durable release metadata は attempts before/after を含み、before は transaction が観測した値、after は 0 とする。旧 preferences で新フィールドが欠ける場合は後方互換 default で読む。
- FR-113（Bounded durable requeue audit）: preferences は successful requeue の reason、time/version、issue number、attempts before/after を独立 audit history に保存する。cross-process rebase は release version で merge/dedupe し、最新100件へ cap する。active release が後続 failure で消えても audit history は保持する。

### recent events history と closure reconciliation（FR-120〜FR-131）

- FR-120: Persist and expose an additive `recent_events` history without replacing or repurposing `last_error` or row `error_message`
- FR-121: Every event MUST include a stable event ID, RFC 3339 occurrence time, issue number, typed kind, level, and message; attempt number, retry budget, retry-scheduled state, and slot-released state MUST be included when applicable
- FR-122: A user-relevant transition MUST create one domain event, from which both durable history and the existing live toast are projected
- FR-123: Preferences MUST deserialize legacy files with an empty default history, persist history across restart, and reconcile concurrent writers by event ID with deterministic ordering by occurrence time, issue number, attempt number when present, and event ID.
- FR-124: Recent history MUST retain at most 100 unique events, evict oldest entries first, and expose a monotonic truncation indicator after eviction or reconciliation loss.
- FR-125: `IssueMonitorAgentStatus` and JSON operation `issue.monitor.status` MUST expose the same history for both live-daemon and offline preference reads, without mutating monitor state
- FR-126: `daemon.subscribe` remains a best-effort low-latency notification channel; durable replay and audit belong to status, so this change MUST NOT add a second replay protocol
- FR-127: The monitor MUST treat an explicit `Closed` candidate and absence from a complete Live open-Issue snapshot as authoritative closure evidence. Cache or LiveIncomplete absence MUST NOT be authoritative
- FR-128: Closure reconciliation MUST remove the Issue atomically from active launches, queue, current inbox, failed-Issue state, failed-window state, autonomous work records, pending delivery/review state, and uncommitted claim/auto-merge grant effects. An attempting or already-successful remote grant MUST leave a durable compensating release/disarm obligation. Unrelated Issues, delivered history, and audit history MUST be preserved.
- FR-129: Closure and reopen observations MUST use a durable, evidence-domain-tagged, monotonically generated fact with backward-compatible preference decoding. Exact explicit GitHub revisions MUST be compared only within the GitHub revision clock; absence/direct facts MUST NOT compare local observation time against GitHub time and MAY retain the highest valid GitHub revision only as a lower-bound floor. Rebase MUST preserve the maximum generation, prefer Closed for equal explicit revisions or generation ties, and apply the winning fact after companion merges.
- FR-130: The status projection MUST exclude unresolved Board escalations whose owner Issue is explicitly closed in the canonical cache. Missing or unreadable cache evidence MUST preserve the escalation
- FR-131: Existing JSON field names and enum spellings MUST remain compatible. `Released` remains a durable terminal concept, while a closed Issue MUST NOT remain as a current-action inbox or `needs_human` row after reconciliation.

### 2026-08-26 Corrective Addendum: requeue recovery fence（Issue #3757）（FR-132〜FR-136）

- FR-132（Complete recovery fence）: successful requeue MUST publish an Issue-scoped durable recovery fence and atomically clear the abandoned lifecycle's active launch, launching anchor, pending launch/delivery/review work, uncommitted claim effects, retry state, active launch id, and heartbeat while preserving unrelated Issue state and bounded audit history.
- FR-133（Post-merge precedence）: load and cross-process rebase MUST apply an active recovery fence after companion reconciliation so pre-release failures and in-flight state cannot be restored by a stale writer. A contradictory persisted snapshot MUST converge to queued recovery rather than `needs_human`.
- FR-134（Exact fence consumption）: only a durably confirmed fresh claim/delivery after the release, its later genuine failure, or a real Merged/Released terminal fact may supersede the recovery fence. An AcquireClaim already Attempting when recovery was committed MUST remain compensation-only and MUST NOT create a local launch. Timestamp comparison alone MUST NOT establish authority, and legacy preferences MUST remain readable.
- FR-135（Backoff at the claim boundary）: both daemon effect planning and synchronous claim selection MUST reject an autonomous Issue while `retry_not_before` is in the future. Claim preparation, active-slot creation, and attempt consumption MUST remain zero during the hold.
- FR-136（Compatibility boundary）: existing requeue response fields, 100-entry audit cap, live/not-held refusal, max-attempt policy, generic stuck classifier, and non-autonomous launch behavior MUST remain compatible.

### 2026-08-29 Corrective Addendum: sleep/wake scan re-arm（Issue #3737）（FR-137〜FR-141）

- FR-137（Bounded cross-platform wake-gap probe）: The live daemon worker MUST keep only an in-memory wall-clock plus monotonic/uptime baseline and sample it at an interval of at most 5 seconds. A positive wall-versus-uptime discontinuity representing suspend/resume MUST re-arm scan within 5 seconds of active runtime after wake. The implementation MUST NOT require an OS-specific wake API.
- FR-138（Existing single-flight authority）: Wake detection MUST re-arm the existing coalesced scan-request path. It MUST NOT start a scan directly, create a second in-flight lane, or change the accepted-intent meaning of `issue.monitor.launch_now`.
- FR-139（Quota and cadence preservation）: The re-armed scan MUST pass through the existing candidate loading, `QuotaGate`, persistence, and completion paths. Existing quota reset/backoff semantics and the ordinary periodic scan cadence MUST remain unchanged.
- FR-140（Compatibility boundary）: The correction MUST add no persistence field, IPC/protocol/schema field, external dependency, or GUI/TUI change. `issue.monitor.status`, control acknowledgements, and legacy preferences MUST retain their current public shape and spelling.
- FR-141（Discontinuity safety）: Every sample MUST replace the previous in-memory baseline. Backward or invalid wall-clock movement MUST re-baseline without re-arm; a forward discontinuity MAY produce one coalesced re-arm and MUST NOT cause a repeated scan storm.

### 2026-08-30 Corrective Addendum: provider-wide quota hold（Issue #3785）（FR-142〜FR-146）

- FR-142（Durable provider-scoped hold）: A confirmed provider usage-limit failure MUST preserve normalized provider identity and persist a concrete provider hold deadline. A parsed future reset MUST be used; a missing, invalid, or non-future reset MUST use a 60-second default deadline. Legacy preferences MUST deserialize with no holds. Concurrent preference rebases MUST merge the later deadline for each provider and MUST NOT let an older snapshot erase a newer hold.
- FR-143（Pre-claim admission and compensation）: Every production and compatibility claim-planning path MUST reject a saved launch profile whose provider hold is active before preparing a new claim. Applying a hold MUST revoke prepared matching-provider claims, schedule release compensation for attempting claims, and cancel unclaimed acquired-but-unmaterialized deliveries with claim release. The transition MUST NOT increase Issue attempts or terminalize backlog Issues.
- FR-144（Clock-driven automatic resume）: Hold eligibility MUST be evaluated against the scan's injected/current wall clock. At or after the stored deadline, the ordinary single-flight scan path MAY prepare claims again. No independent reset timer, scan bypass, or GitHub request is introduced.
- FR-145（Shared status projection）: issue.monitor.status and the GUI Issue Monitor status MUST project an optional structured quota hold containing provider and reset instant from the same durable state. The GUI MUST visibly distinguish quota hold from idle and retain existing Operator design tokens and shared layout primitives.
- FR-146（Explicit fallback boundary）: Holds MUST affect only the provider selected by the saved launch profile. An explicitly saved healthy-provider profile MUST remain eligible. Automatic provider switching, capability selection, authentication setup, and launch-profile mutation belong to SPEC #3431 and Issue #3721 and are out of scope.

### bounded merge reconciliation（FR-147〜FR-153）

- FR-147: merge reconciliation は全 merged PR の列挙を廃止し、Monitor が保持する tracked / untracked launch-plan branch の bounded batch のみを `head=<exact branch>`、merged、limit 1 で照合しなければならない。（#3200 FR-076 と整合）
- FR-148: batch cap は20 branch/scan とし、候補順は安定 sort、開始位置は durable な単調 `merge_reconciliation_generation` から導出する。query batch が正常完了した場合だけ generation を進め、失敗時は同じ batch を reset / recovery 後に再試行する。
- FR-149: `merge_reconciliation_generation` は serde default 0、保存対象、cross-process rebase では max を採用する。既存 preferences と status / daemon / frontend wire shape は互換でなければならない。
- FR-150: reconciliation の前に free `gh api rate_limit` snapshot を取得し、GraphQL remaining が dynamic reserve（limit の10%、ただし batch 最大 cost 未満にしない）と batch 最大 cost の合計以下なら reconciliation query を実行してはならない。probe 自体の失敗も補助照合失敗として扱い、remote completion を推測してはならない。
- FR-151: reconciliation failure は current active/merged state について fail-closed としつつ scan orchestration では非致命でなければならない。daemon と GUI は診断を記録した後、autonomous eligibility、effect proposal、claim / launch proposal を継続しなければならない。
- FR-152: rate-limit failure と reset recovery は `gwt_core::github_quota` の既存分類・`QuotaGate` を再利用し、resource、remaining、reset_at、retry_after_secs を保持する。別の backoff state machine を導入してはならない。
- FR-153: default interval の 1 時間 worst-case query count を自動テストで固定し、240 < 2500 を保証しなければならない

### 2026-08-31 Fairness Correction: durable merge reconciliation backlog（Issue #3821）（FR-154〜FR-155）

- FR-154（FR-148 の batch derivation を置換）: current candidate set から毎回 offset を再計算してはならない。Issue Monitor は dedupe 済み exact branch の durable FIFO backlog を保持し、既存 eligible branch の相対順序を保ち、新規 branch を末尾へ追加し、成功時だけ query 済み prefix を末尾へ rotate する。active branch は untracked recovery より前方へ優先する。
- FR-155（FR-149 の persistence detail を拡張）: preferences は serde-default empty の backlog と monotonic generation/version を保存する。より新しい generation の rebase はその backlog order を採用し、同一 generation は既存順序を壊さず unseen branch を末尾へ union する。stale generation は query 済み prefix を復活させてはならない。

### 端末ごとの明示キュー（FR-156〜FR-174）

- FR-156: Issue Monitor は `terminal_queues` を project-local state に永続する。キーは正規化済み hostname、値は `entries`（Issue 番号・`queued_at`・`queued_by`）と `last_seen_at`。
- FR-157: スキャンのキュー母集団は自 hostname の `entries` とする。未エンキューの open Issue は候補に含めない。`hold` / readiness の既存除外は維持する。
- FR-158（Issue #5079 改定）: 通常の admission 順序は `priority_order` を正本とする。`priority.set` / `priority.move` は保存済み local terminal queue の entries を同じ順序に並べる。未掲載の Issue はその後に既存の queued 順（`queued_at` に由来する FIFO）を stable に維持する。bounded urgent head は通常順序の上に重なり、既存の urgent 優先を維持する。queue membership の正本は引き続き terminal queue の entries とし、priority 操作だけで新規投入しない。
- FR-159: 自 hostname の `entries` が空（未定義を含む）の repository では、従来の全件 derive にフォールバックする。更新直後に既存プロジェクトの Monitor が空になってはならない。
- FR-160: `issue.monitor.queue.list` / `.push` / `.remove` / `.move` を提供する。`push` は複数 Issue 番号を受け取り、重複を作らない。`remove` は実行中の launch を打ち切らない。これらに「OFF 方向のみ JSON 可」の非対称制限は課さない。
- FR-161: GUI・PM・JSON operation は同一の operation を経由する。GUI 専用の書き込み経路を作らない。
- FR-162: キューへ積むとき GitHub claim へ `status: queued` と保持者 hostname を書く。起動時に既存の Just-in-time claim へ昇格する。
- FR-163: 他端末の queued claim がある Issue への `push` は既定で拒否し、保持者を返す。`force` 指定で上書きできる。queued claim の取得失敗や期限切れは push を恒久的に妨げてはならない。
- FR-164: queued claim は active claim より弱い。expire した queued claim は起動判定に影響しない
- FR-165: terminal queue が空のとき、自動補充が無効なら起動しない。有効なら設定された条件と上限件数に従って積む。既定は無効。
- FR-166: `issue.monitor.status` は自端末のキュー長、未エンキューの open Issue 件数、他端末が queued 保持している件数を返す。
- FR-167: hostname の正規化は 1 箇所に閉じる。参照されない terminal queue を検出し、現在の端末が引き取る手段を提供する。
- FR-168: claim owner identity に host 成分を含める。形式は少なくとも host・username・process を区別できるものとし、**異なるマシンの owner が偶然一致しないこと**を保証する。`whoami` は既に依存に入っており（`crates/gwt/Cargo.toml:70`、現在 `username()` のみ使用）、hostname 取得に新規依存は不要。
- FR-169: 既存形式（`username:pid`）で書かれた claim を読めること。移行期間中に旧形式のclaim が残っていても、重複防止が退行してはならない。旧形式は host 不明として扱い、**同一 host と誤認してはならない**。
- FR-170: host 成分を含む owner の一致・不一致をテストで固定する。**同一 username・同一 PID・異なる host** のケースを必ず含める。これが今回の欠陥の本体であり、既存 fixture（`crates/gwt/src/issue_monitor.rs:21909` は `"claim_owner": "host/session"` というhost 成分を含む文字列を使っており、production 形式と食い違っている）では捕まらない。
- FR-171: キューへ積むとき、`queued` claim の書き込みと合わせてラベル `gwt-queued` を付与する。キューから外すとき、および claim が active へ昇格して完了・解放されたときに外す。**ラベル名は設定可能とし、gwt 側に固定名を持たせない**（#4158 の Notes と同じ方針）。（ラベル = 無料の索引、claim = 正）
- FR-172: 他端末保持の判定は、まずラベルの有無で絞り、**ラベルが付いている Issue についてのみ** claim コメントを取得する。ラベルが無い Issue に対して claim 取得を行わない。
- FR-173: **ラベルと claim が食い違った場合は claim を正とする。** ラベルはキャッシュであり、権威ではない。ラベルだけが付いていて claim が無い（または期限切れ）Issue は、保持されていないものとして扱い、投入を妨げない。
- FR-174: ラベル付与・削除の失敗は投入操作を失敗させない。ラベルは最適化であり、**失敗しても claim による正しさは損なわれない**（degrade never block）。

### 起動・立て直しの決定者の一本化（#7007 項目219、2026-12-05 バッチ B11 で統合）

- FR-175: セッションの起動と立て直しの実行は Monitor だけが行う。PM は検知と判断材料の用意までを担い、起動が要ると判断したら型つき操作で Monitor へ依頼する（#7007 項目159の PM の権限は、この「依頼できる」形で持つ）。#7007 項目150・163の「PM が立て直す」「自動で立て直す」は、実行主体を Monitor と読み替える。手動の起動ウィザードは、人が Monitor の代わりに起動する経路として位置づけ、自動起動と同じ項目立てで起動する（#7007 項目219）

### Issue 接頭辞付き FR 系列（原典の ID をそのまま保持）

- FR-4328-1（#4328 scan 観測より後の launch を保持する）: canvas 観測後に確定した launch に対して、その古い観測の不在・停止・idle を根拠に close、binding 削除、slot 解放を行わない。GUI と daemon の双方で成立すること
- FR-4328-2: ACK 待ちの own delivery は既存 delivery 契約の間 Launching として数え、稼働中の own binding を scan/reload で失わない。復元には既存の exact claim / binding evidence を使い、owner 文字列一致や時刻だけで権限を与えない。
- FR-4328-3: 明示的な Stop/requeue、exact generation close、terminal completion、および本当に消失した window の回収を維持する。旧 prefs は引き続き読めること
- FR-4334-1（#4334 env に依存しない待機解除の手本）: 英語・日本語 canonical guidance の待機申告・解除例は owner の number を明示し、Claude/Codex の生成 SKILL.md に反映する。省略が Monitor 起動環境の GWT_AUTONOMOUS_ISSUE に依存することを説明する。
- FR-4334-2: issue_unknown の拒否は lease を解放しないことと、number 明示による再試行を案内する
- FR-4213-1（#4213 completed panes and admission consistency）: Keep prompt-ready panes distinguishable from processing panes in Monitor/GUI output, and retain error panes in pane.list accounting
- FR-4213-2: Reclaim an old error pane when the same Issue has a live successor, without closing the successor or an active execution
- FR-4213-3: Recheck max_active against latest occupied slots when committing an acquired claim. Compensate a claim that no longer fits using exact ReleaseClaim. Expose the admission count and its constituents in status.
- FR-4213-4: Reclaim Monitor-owned prompt-ready implementation panes with Completed/Blocked executions even after the launch binding was removed, in ordinary Monitor mode as well as autonomous opt-in. Keep current executions, foreign tabs and stale snapshots protected.
- FR-4158-1（#4158 project-local label allow-list admission）: project-local IssueMonitorPrefs に allowed_labels を永続化する。未設定/空配列はラベル制限なし。trim・空要素除去・大小文字を無視した重複除去を行い、照合も大小文字を無視する。固定ラベル名は持たない。
- FR-4158-2: 一致しない open Issue は実効キュー/新 claim/自動補充/urgent admission から静かに除外し、needs_human に追加しない。実行中 launch の binding と active slot は保持する。hold/readiness の既存除外も維持する。
- FR-4158-3: live snapshot の全 Issue を closure reconciliation に渡す。許可リストは fetch の母集団を切り詰めず、complete-live absence を偽造しない。
- FR-4158-4: 明示 terminal queue の保存された選択は維持し、ラベル不一致の選択を実効 projection と launch queue から外す。次スキャンで一致すれば復帰する。未選択 Issue の投入は既存 auto-refill 設定に従う。空設定は既存キュー方式を bypass しない。
- FR-4158-5: issue.monitor.config.set と GUI から allowed_labels を追加/削除/空配列へ更新できる。GUI 専用の ON 制限は許可ラベルには適用しない。daemon/GUI の disk rebase で設定を保全する。
- FR-4158-6: GUI/agent status に allowed_labels、label_excluded_count、label_excluded_issues を同じ観測から返す。除外番号は open Issue のラベル不一致を表し、実行中 Issue の将来の再 admission 除外も含む。
- FR-4158-7: 通常 scan の live listing がラベル追加/削除を反映する。手動 issue.view refresh は不要
- FR-5080-1（#5080 queue-label inbox completeness）: REST `state=open&labels=gwt-queued` の HTTP continuation を終端まで読む。一般 Issue 一覧の10ページ予算は維持し、queue label の完全集合だけを合成する。一般一覧が capped の場合は全open集合の LiveIncomplete provenance を維持する。途中失敗は部分集合をcompleteにせず、full refreshのfreshnessを進めない。
- FR-5080-2: scan は queue-labelled open Issue を membership の有無にかかわらず state row として観測する。未admitted行は既存 Skipped と exclusion_reason で説明し、launch queue/claim/needs_human を増やさない。hold/readiness/実行中binding/terminal state と既存 claim owner/expiry/reason を保持する。
- FR-5080-3: canonical `issue.label add gwt-queued confirm_queue:true` が changed:true を返した後の scan/status にその行を持たせる。ラベル付与を暗黙的な launch admission としない
- FR-5080-4: `inbox_coverage` に観測したopen queue-label対象件数、対象のinbox行数、欠落Issue番号と母集団のprovenanceを載せる。last_errorとは独立して計算する。
- FR-5080-5: #4184 の204/89、#4231 の287/48、本件の50/28というmembership欠落ケースを同じ小さい回帰fixtureで固定する。既存 claim statusテストを再利用する。
- FR-5066-1（#5066 Live restored binding and truthful wait acceptance）: Unbound status alone must not requeue a launch. Stuck recovery first reuses fresh live implementation-pane binding; successful binding retains the launch and prevents duplicate admission.
- FR-5066-2: With no fresh snapshot but an existing physical runtime observation for the Issue, veto unbound stuck retry without changing tracking, waits or attempts
- FR-5066-3: A daemon wait declaration succeeds only when recorded by authoritative launch state. Otherwise return Rejected without a success receipt or terminal control-lane failure. Accepted declarations preserve status projection and grace.
- FR-5140-1（#5140 Windowless launch deadline）: Expose the elapsed wait and deadline once the 120-second windowless threshold is reached. The next existing poll or scan-commit transaction fails that launch and releases its active slot and exact claim, independently of remote scan completion. Compatibility rows use their claim timestamp; rows without one start a persisted clock when first observed.
- FR-5140-2: Apply expiration to the latest persisted delivery after daemon scan rebasing, in the same transaction as the saved result. Saving and restarting must not restore the expired slot. A newer claim or created/live window must survive a stale scan proposal.
- FR-5140-3: Pending window creation must not suppress candidate scanning or admission into other free slots. Created windows retain the existing ACK/claim-TTL recovery contract and existing failure escalation remains in effect.
- FR-5248-1（#5248 Successful pane close refreshes Monitor canvas observation）: A successful pane close publishes the complete post-close project canvas to the authoritative Monitor, including after an operator Stop removed every launch binding. The closed window must not remain a live observation used to park a requeued Issue.
- FR-5248-2: Capture the canvas after accepted workspace removal and reuse the existing snapshot ordering/host/project provenance rules. Deliver daemon IPC off the GUI event loop; retain its existing nonblocking close acknowledgement contract. Refresh the GUI-local observation through the same snapshot path.
- FR-5248-3: A delayed close or older in-flight snapshot must not erase a newer same-window-ID successor or another project/host window. Preserve exact-generation WindowClosed semantics and FR-4328-1 through FR-4328-3.
- FR-5248-4: Real live unbound Monitor panes still park for duplicate-launch prevention (#5071). Only a successful close/complete newer observation removes the closed pane; do not weaken the guard or shorten the 600-second TTL.
- FR-5248-R1（#5248 reopened: preserve live gate remediation）: When CI failure, independent-review rejection or acceptance drift requests remediation, retain the implementation window, exact launch binding and slot if the current fresh canvas plus durable Session/execution proof confirm it alive. Return the record to Implementing, preserve retry accounting and require fresh review of the corrected head. If no live proof exists, retain the existing failed-window retry path.
- FR-5248-R2: Notify the owning implementation Session at its next managed hook boundary of the remediation reason and current acceptance IDs, directing it to read the current owner criteria. Refresh the acceptance snapshot for in-place remediation. The same rejected head must not repeatedly dispatch review or consume attempts while the window corrects it.
- FR-5248-R3: Reconcile verified live owners even if their binding ledger disappeared. Recover only an existing unfinished owner represented by its inbox row or durable autonomous record, including the mechanically generated unbound-live park; retain explicit human-decision parks and merged/failed tombstones. Preserve generation/host/tab/ACK ordering and conflicting-owner fences.
- FR-5840-1: Before rejecting an autonomous fresh launch as a duplicate Active execution, reconcile the exact stopped holder through the existing startup reaper and replay any audited, interrupted Active-to-Blocked publication. A valid Blocked owner admits its normal prepared successor. Do not reinterpret an invalid authority sentinel as a live holder or bypass strict generation validation.
- FR-5840-2: Preserve rejection of live or ambiguous Active holders, arbitrary corrupt authority, and existing manual concurrent launch behavior. Recovery must use the existing reaper transaction and its exact binding/runtime proofs; do not add another ledger or repair mechanism.
- FR-4157-1: Normal Monitor launch admission excludes Issues with a linked open PR classified IN-PROGRESS, BEHIND or MERGE-CANDIDATE, including settled implementations and Draft PRs. Existing active implementation/review/delivery ownership remains intact.
- FR-4157-2: CI-RED and CONFLICTED remain eligible for owner remediation. A successful open-PR observation automatically removes the hold when the PR closes or merges; failed observations preserve previous evidence rather than asserting closure.
- FR-4157-3: issue.monitor.status exposes the PR number, lifecycle and admission exclusion reason separately from failed/blocked execution. Reuse existing PR classification and budgeted reads; do not add a scheduler or alter slot accounting.
- FR-4157-4: Distributed execute guidance checks the remote work branch head and linked PRs before treating local source as unimplemented. Undelivered commits do not satisfy owner acceptance.
- FR-3642-1: Scope resolution, endpoint read/parse and bootstrap failures before control transmission allow the existing local fallback. Authority fence errors, live endpoint identity/protocol mismatches, rejected controls and uncertain transmitted outcomes remain fail-closed. Local writes retain the prefs-lock authority fence recheck.
- FR-3642-2: An unconfirmed delivery ACK emits a diagnostic identifying its Issue, delivery, window and failure stage; pending durable delivery remains available for recovery. Error events alone never prove successful launch completion.
- FR-4241-1: A linked Session's SessionStart context carries prior visible same-Issue Board decisions/handoffs, including posts addressed to a predecessor Session, and cached Issue comments. The ordinary recent-Board window/cap does not hide this section.
- FR-4241-2: Preserve repository and workspace audience isolation, record provenance, label comment contents as untrusted context, and require checking prior resolutions before repeating a blocker. Notes never grant execution, approval or permission authority. Missing context storage must not stop an otherwise valid launch; show an explicit readback hint.
- FR-6393-1: Measure launch stages and remove redundant local Git subprocesses on the pre-window path. Deliver the freshness Board entry through the already validated materialized worktree rather than rediscovering a working tree from the common directory. Preserve separate-git-dir/core.worktree behavior; do not infer bare status from HEAD/objects/refs or change generic path resolution.
- FR-6393-2: Batch independent freshness metadata reads, avoid rereading an unchanged HEAD, and preserve fresh origin fetch, branch/repository validation, unique commits, tracked/untracked agent changes and live-holder protection.
- FR-6393-3: A parked/read-only native terminal must answer the ConPTY cursor-position query while continuing to reject user keyboard/paste/drop input (SPEC Issue #3671 FR-008). Ordinary interactive terminals retain the vendor parser response. This is part of the existing autonomous launch acceptance, not a requirement for a human to open the terminal. Preserve exact window/session/claim identity,120 seconds and zero retries. The recorder must atomically publish its final hook receipt, matching its existing atomic provider receipt.（失効：原典の節「Issue #6393 acceptance boundary correction (supersedes native protocol amendment)」に「The proposed FR-6393-3 frontend CPR repair is withdrawn from this delivery」とある）
- FR-4862-8（#4862 Unbound stuck recovery honors live worktree sessions）: Before classifying an unbound autonomous launch as a lost-window timeout, consult the same process-held execution observation already used for idle reconciliation. A live Session or ambiguous runtime evidence vetoes failure recording and retry-attempt consumption; retain existing fresh-pane rebinding.
- FR-4862-9: Deterministically test a Queued row with delivered-by-PR completion reason, an old stuck-eligible unbound launch, and a directly constructed live SessionObservation in its worktree. The recovery sweep must leave attempts, tracking and failure diagnostics unchanged. Confirm the timeout predicate is eligible before exercising the veto.
- FR-4446-1: Reconcile terminal Completed/Blocked generations whose exact holder host is dead and whose worktree has no live or ambiguous agent. Release their obsolete bound launch and physical canvas/census projection through the existing release path without requiring operator stop identities, without requeueing deliberately settled work, and without waiting indefinitely for another canvas snapshot. Host-reaper interruption remains unfinished work under the existing policy.
- FR-4446-2: issue.monitor.status exposes sparse execution_generations diagnostics for occupied or completed/unsettled launch rows using the existing read-only OwnerExecutionDiagnosis, including ECR status, holder runtime, generation and settlement facts. No new ledger or ECR transition is introduced.
- FR-4383-1: The first post-restart scan recovers absent implementation windows through the existing idle reconciliation, frees their slots, and requeues unfinished executions without consuming a retry attempt or adding backoff.
- FR-4383-2: An operator requeue may recover a launched row that still holds a slot only when an authenticated current canvas observation proves its bound window absent. Preserve live or uncertain worktree-process vetoes, registration grace, observation ordering, pending delivery protection, and the durable operator release fence.
- FR-4383-3: Unknown-issue stop refusals retain the existing explicit issue.monitor.requeue recovery guidance. Restore launch failures retain both the linked Issue number and window ID in errors.list target, including failures before PTY registration.
- FR-4862-R1（#4862 Missing-pane recovery）: After two scan cycles with fresh ordered canvas observations showing the bound pane absent, automatically release and requeue the open unfinished row without incrementing or resetting attempts. Reuse existing release fences so stale preferences cannot resurrect it. Retain registration grace, live/uncertain worktree process protection, valid surviving implementation panes, and project/launch provenance. Replaying the same canvas observation does not establish a second absence.
- FR-4862-R2: A Monitor launch_failed or agent_failed row is displayed as its existing failed state in Backlog with its failure reason, even when cached Work data still claims active agents. Keep the existing four-column layout and controls.
- FR-4862-R3: Reconcile restored persisted missing-pane bindings through the same observation-based recovery on startup scans. Preserve delivered/closed owners and real restored panes.
- FR-4862-R4: Regression coverage includes restart without a restored pane, ended/blocked missing panes, pre-pane launch failure projection, and cross-Issue duplicate binding repair. Use injected observations, not real agent panes or wall-clock waits.
- FR-4862-R5（#4862 Deliberate hold）: A reasoned operator stop uses the existing durable stopped marker, displays Held with its reason rather than an error, and by default removes the Issue from this host launch queue, retaining other hosts and failure diagnostics. Existing deliberate stops are recognized after reload.
- FR-4862-R6: Launch diagnostics distinguish lineage, Work owner mismatch, window creation timeout and other launch failure; show a concrete recovery operation and the original reason. The existing bounded retry ladder parks repeated unchanged launch failures after its configured attempt cap; normalize variable timeout detail without erasing distinct failures. No new retry subsystem.
- FR-4862-R7: issue.monitor.stop exposes remove_from_queue (default true; explicit false retains this host queue membership while still holding launch). Queue removal and accepted stop persist atomically; refused identity checks mutate neither. Idempotent accepted stops apply the requested queue disposition.
- FR-5642-2: Recovery of a pending launch delivery must establish that the current canvas pane belongs to the same Issue before adopting, acknowledging, or closing it. A raw window ID can be reused after removal and is not proof of ownership. Preserve valid same-Issue adoption and the existing exact claim/delivery guards. A pane with explicit conflicting ownership is never mutated by the old delivery.
- FR-5642-1: The explicit Issue #5642 AC-1 refines the earlier #4244 missing-binding grace only for an acknowledged pane absent from a fresh owning-tab canvas observed strictly after its ACK. At 120 seconds after that exact ACK, release the exact claim and slot and automatically requeue through the existing durable release fence. A live or uncertain worktree process, physical runtime census, or surviving implementation pane vetoes this expiration. Missing, foreign, stale, or unordered canvas evidence retains the launch. A created terminal pane retains the existing 300-second registration grace. Closed/delivered owners are not relaunched by this recovery.
- FR-5642-3: Initial async LaunchComplete results must carry the originating window lifecycle generation. Before using current pane feedback or installing Session/runtime state, compare that generation with the current same-ID pane. A stale completion is cleaned up using existing exact launch-resource cleanup and must neither change nor bind the successor pane, even when it belongs to a different Issue. Preserve the current-generation success path and existing later-stage generation guards. This is part of AC-2's ID-to-created-pane correspondence.
- FR-5642-5: A repeated exact launch delivery must not expire its current pane solely because the 60-second materializing deadline elapsed while the initial preparation worker is still running or its completion is queued. Preserve the exact pane, generation, feedback and pending launch until its completion is consumed. The existing current-generation second preparation stage likewise owns its pending pane. A finished initial worker that panicked is not live evidence; an absent or abandoned placeholder still uses the existing deadline and replay recovery. Closing or registering a new same-ID pane forgets the old worker tracking, and a stale LaunchComplete cannot consume a successor's worker tracking.
- FR-5002-1: queued row exclusion_reason explains the claim planner's terminal queue membership, existing runtime, pending claim and settlement conditions. Delivery annotations alone are not holds.
- FR-5002-2: launch_now enumerates the row's admission exclusions and distinguishes scan acknowledgement from confirmed admission. An annotation-only requeue refusal names issue.monitor.launch_now as the effective operation.
- FR-5002-3: status always identifies admission reservations versus inbox lifecycle and annotates working_without_active_row on its own row, preserving existing exclusion reasons.
- FR-5026-1: Manual numeric input/change/stepper events edit a draft only. Explicit Apply sends the final valid positive integer exactly once. Repeating Apply without another change sends nothing. Mode selection remains an explicit commit. Apply is chosen over debounce/blur because its boundary is deterministic and communicates intent.
- FR-5026-2: Accept a positive limit below existing launches without terminating them. New admission waits until occupied slots fall below the limit. Show a warning that existing agents continue and new launches wait. This preserves work and accounting while allowing intentional reduction.
- FR-5026-3: Persist and expose the last explicit change with RFC3339 timestamp and GUI/JSON operation source through issue.monitor.status, including reload/offline status. Scans and unrelated writes preserve it; stale rebases keep value and provenance together.
- FR-5026-4: Auto disables numeric editing/Apply, shows the effective limit and Measuring capacity while measurement is incomplete. Numeric events in Auto never save. Manual enables editing and commits a fixed limit.
- FR-4271-1（#4271 Automatic update settings belong to the update domain）: Settings > System is the only GUI toggle for app-wide auto-apply updates. Issue/Kanban has no duplicate control. Show the configured override and its effective default (unset is OFF), plus the current project's update drain and all blocking reasons. Automatic work still requires an open autonomous project and the existing host quiescence checks.
- FR-4271-2: The existing update_settings service and global config own the preference and its one-time migration. Explicit global values, including OFF, win over legacy project preferences. Issue Monitor prefs, state, and status no longer expose auto_apply_updates. Capture legacy drain origin before removing legacy preference fields.
- FR-4271-3: update.settings.status is read-only and reports configured/effective preference and update drain. issue.monitor.config.set treats auto_apply_updates as an unknown parameter in both directions, including mixed requests. No JSON preference writer exists; guide callers to Settings > System.
- FR-5596-1: IssueMonitorLaunchPrepared must perform only bounded in-memory reconciliation and window/state application on the GUI event loop. Blocking Git, filesystem, asset/session preparation and durable admission stay on workers, preserving exact delivery, capacity, wait, native writer and stale-context protection.
- FR-5596-2: Record the synchronous launch stages and their costs. The handler must remain at or below 50 ms per call and 200 ms total in a one-minute observation during 12 concurrent launches, with zero gui_event_loop_stall records.
- FR-4131-R1（#4131 Exact Session rebind after tab reincarnation）: Rebind an absent old window to its authenticated live replacement across a tab incarnation only when the current host snapshot, verified Issue ownership and exact process-held execution holder Session agree. Retain existing pane liveness, observation ordering and review-window exclusions.
- FR-4131-R2: Preserve fail-closed behavior for unknown or different holder Sessions, unverified windows, stale snapshots and old panes still alive. Do not infer process exit, settle executions, release claims or create a new launch during a rebind.
- FR-4131-R3: Reproduce two implementation windows, persisted Monitor prefs, restart and two restored windows; assert exact bindings, unique active Issues, occupied slot count of two and persistence across another prefs reload. Cover same-tab and changed-tab identities and retain existing holder mismatch regressions.
- FR-6861-1: Persisted Issue-linked pane presentation without an owner runtime must not consume a new Monitor delivery. Reuse the existing real-PTY regression for this boundary.
- FR-6861-2: A repeated accepted delivery must re-observe the exact owner ACK when its runtime projection is available. Only the owner's authenticated receipt may mark it Launched. A negative or uncertain receipt must preserve the accepted owner epoch, original start time and live pane/worker protections, including replacement-owner recovery.
- FR-6861-3: If the accepted owner projection is unavailable for the existing 60-second materialization budget, terminate silent GUI observation with one explicit timeout diagnostic naming the Issue, delivery, window, elapsed time, owner and missing progress evidence. Do not repeatedly log the same defer or infer a canonical launch failure, spawn permission or cleanup authority from missing GUI metadata. Physical startup failure remains the exact owner's bounded responsibility.
- FR-6880（#6880 multipart artifact readiness recovery）: A complete replacement plan/tasks artifact with open tasks remains ready. A partial read fails closed, names the missing section/part or zero tasks, and is retried on the next scan without PM requeue. A newer authoritative refresh must not be discarded solely because the candidate listing was older.
- FR-6924: Routine control and scan commits must not reacquire or write unchanged machine agent settings after project migration is durably complete. Explicit machine settings changes retain CAS and replay protection; their failure must not revoke an independent scan result. Settings lock deadline failures must remain visible in issue.monitor.status last_error. Scan absolute deadlines, revision checks and authority fences remain unchanged. AC-5 zero-budget injection concerns the machine settings migration/read path, not acceptance of an expired scan.
- FR-6972: A merged delivery must not requeue an active launch or remove its active_launches/slot reservation while the existing process-held execution observation reports a live Session or uncertain holder in the same Issue worktree. Canvas snapshots can be missing, stale, or terminal while that Session continues acceptance readback or follow-up delivery. Reuse the existing transient Session/ECR observation; introduce no persisted liveness state. Once that observation clears, retain the existing pane liveness and Issue completion policy, including incomplete work requeue and delivered completion settlement.
- FR-6968: After provider quota_hold.clear, count each actual or preparing implementation/review launch once at final spawn admission. A max_active capacity refusal must keep the Issue queued, spend no attempt and never escalate to needs_human. Releasing a provider hold resets the held Issues' prior failed-attempt budget, including its non-agent counter and previous failure comparison, without resetting unrelated Issues or a newer hold. Preserve exact host/pane identity, genuine duplicates, live/uncertain occupants, launch claim authority and the configured cap.
- FR-7040: macOS CLI and Monitor use the configured LocalHostName as their common host key, cached once per process; unavailable LocalHostName explicitly falls back to whoami hostname. issue.monitor.status exposes caller_host_identity with the source, normalized system hostname and any source divergence. A deliberate rename requires process restart and explicit issue.monitor.queue.adopt with the retired terminal name. Adoption moves queued non-running Issues and releases only their retired-host schedule reservations for normal rescheduling; active/pending launches and other hosts remain untouched. Do not infer that an arbitrary foreign queue belongs to this machine.
- FR-7524-1: diagnostics.cpu exposes each observed process RSS as rss_bytes (bytes, null if unavailable). RSS is resident memory and does not claim live allocation size.
- FR-7524-2: issue.monitor.status and the GUI Monitor status publication expose the host verification coordinator's current capacity/running/available as verification_capacity. The GUI Verification slots metric displays those measured values; absence remains explicitly unavailable. Reading metrics must not acquire a verification lease or change admission.
- FR-7524-3: Works omits Cost and Landed PRs and their persistent unavailable notes until supported source paths exist. This slice introduces no billing/merge aggregation.
- FR-8006-R1（返却の要求）: 既存 `issue.monitor.switch.request` に `disposition` を追加する。`switch_to_target`（省略時、既存どおり `target_issue_number` 必須）と `save_and_return`（`target_issue_number` 指定を拒否）の 2 値とする。`save_and_return` の要求者は既存どおり登録済み PM。source の owner Issue に、現在の Monitor 依存観測で未完了と確定した blocker が 1 件以上無い場合は拒否する（Idle だけを理由にした返却・停止を作らない）。target 0・他プロジェクトの Issue・sentinel・ダミー queue owner は使わない。
- FR-8006-R2（状態遷移）: `save_and_return` は `Requested → Checkpointing → CheckpointVerified → StoppingCurrent → Returned → Resuming → Completed` を通る。`LaunchingNext` は `switch_to_target` 専用とする。`Failed` / `Unknown` への遷移と、`StoppingCurrent` 以前に限る `issue.monitor.switch.cancel` は既存のまま。`Returned` と `Resuming` を既存の安全遷移表に追加し、それ以外の遷移を拒否する。
- FR-8006-R3（保存と ACK）: source Session は既存 `issue.monitor.switch.ack` で checkpoint（verified HEAD / Work / Board entry）に加えて再開条件を ACK する。ACK 時に、記録する blocker が owner Issue の現在の依存宣言に含まれ未完了であることを検証し、不一致は ACK を拒否する。再開条件は Switch intent の任意フィールドとして既存の永続 intent に保存する。launch teardown が消す `AutonomousWaitDeclaration` や、失効する stuck 検知用の wait を再開台帳として使わない。
- FR-8006-R4（返却の確定）: `StoppingCurrent → Returned` は、既存の typed stop、runtime exit と process tree exit の実確認、`release_reaped_project_member` による完全一致の割当解放の後に限る。期限切れ・Idle・EOF・観測不明・部分 census は返却としない。返却は Done や execution completion ではなく、owner Issue・Work・claim 外の履歴・失敗証跡を保持する。`Returned` は admission pin を持たず、枠を占有しない。
- FR-8006-R5（依存解消の検出）: 既存の Monitor 依存観測（`dependency_facts`、`observe_dependency_completions`、`dependency_is_done`、current source hash の completion observation）を使う。保存した blocker のすべてが Done（closed / merged / Released）または current hash の completion `Some(true)` の場合に限り再開可能とする。facts 不明、観測 `None`、hash 不一致、閉鎖観測が stale、cycle、owner Issue の closed / hold / 固定担当 / foreign live claim の場合は `Returned` に留める。Monitor の scan が不明な依存を fail-open で扱う既存方針は新規候補向けのまま変えず、再開側は fail-closed とする。`Returned` の blocker は既存の dependency probe 対象に含め、claim 枠を消費しない。
- FR-8006-R6（再開経路）: 再開は既存 Monitor の通常 admission だけが行う。owner Issue は同じプロジェクトの claim planning の候補になり、通常の JIT claim、`reserve_project_member_inner` の inherited-source 分岐（元の member と固定 tool）、machine common admission lock 下の Manual 上限判定、launch profile / readiness を通る。launch は保存済み Work を対象にした既存 Continue Work の意味論で行い、checkpoint 入力の再送・Monitor feedback の偽造・admission 外の直接 launch はしない。元の member が使えない場合は tool を替えず `Returned` に留める。
- FR-8006-R7（一度だけの continuation）: `Returned → Resuming` は、claim と予約を書き込む同じ永続 prefs transaction の中で、operation_id・stage=`Returned`・roster revision を比較して 1 回だけ行う。`Resuming` は admission pin を持つ。認証済みの readiness binding の後に `Completed` とする。現在の delivery が生きている間は再開 launch を再発行しない。restart 後に binding 前の `Resuming` で claim が失効し、materialize 済み window と観測 runtime が無い場合に限り、予約を解放して `Returned` に戻す。重複する観測者や再起動後の観測者は、永続 stage と receipt を読むだけで stop / resume を再発行しない。
- FR-8006-R8（保護の維持）: AC-3165-AR1 の保護を緩めない。checkpoint 前と停止前の既存 census・exact Session / incarnation / writer / input 検証、未登録・照合失敗・失効・未完 job・unknown の保護、cwd 不明時の保留をそのまま適用する。unknown identity を clear 扱いしない。明示 OFF・hold・固定担当・foreign live claim の Issue は返却要求・再開のどちらでも上書きしない。getter の観測は admission の許可にならず、provider usage は新しい閾値にならない。新しい store・public operation（既存 operation の disposition 追加を除く）・scheduler・authority・Idle kill を追加しない。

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

### Issue 接頭辞つきの受け入れ基準（原典の ID を保持）

- AC-4328-1: scan の canvas capture → fresh ID の登録と通常 launch ACK → queued scan 実行で、新 launch の binding / active slot が残り、max_active を超える次の admission が発生しない。
- AC-4328-2: close → 同じ window ID で後継 launch → 遅延 close / 古い scan の順でも後継 claim を解放しない。
- AC-4328-3: pending delivery の scan/reload 継続、live binding 復元、正規の vanished-window 回収を既存テストと必要な回帰テストで確認する。
- AC-4328-4: PM Board 948d396f / 9bdf863a / b0bc26dc の裁定に従い、local Monitor 319 / focused runtime / strict workspace Clippy / fresh build / headed dark-light zero-error と fresh verify を記録し、Draft PR #4341 を渡す。Windows core のdiff外os error5はhost envとして再実行せずfull matrixをLinux Test gateへCI-anchorする。full Windows gwt lib とbranch coverageは未実行・未測定。Cargo Denyは既存#4338所有で、merge後のpr.update_branchはPMが担当する。
- AC-4184-HTTP: 短い先頭ページと後続ページを持つ一覧を full refresh / Live scan に渡し、2回の連続 scan 後も全open件数、NeedsHuman の理由、および Launched の active tracking を保持する。
- AC-4334-1: 生成 JSON 例を env 不在・live launch の fixture で実行し、申告と解除が成功して永続化される。
- AC-4334-2: 配信 JSON 例の env 依存を監査し、Issue #4334 AC-6 の test/clippy を検証する。
- AC-4158-1: allowed_labels の project-local 永続化/any-of/空設定の互換性を確認する。
- AC-4158-2: quiet exclusion、hold 優先、live closure 母集団の保持を確認する。
- AC-4158-3: status の設定/除外件数/番号と GUI/JSON 設定更新を確認する。
- AC-4158-4: 次スキャンの除外/復帰、実行中 binding/slot 保護、自動補充/urgent を確認する。
- AC-4158-5: focused Rust/JS tests、fmt/Clippy と isolated checkout headed Chromium の dark/light、console/page error ゼロを確認する。
- AC-5140-1: Windowless launches release their slot after the deadline, including after scan commit and restart; claim release addresses the latest expired claim.
- AC-5140-2: Scanning and admission continue while another windowless delivery is pending and capacity remains.
- AC-5140-3: Durable and compatibility launching rows expose elapsed-time diagnostics and reach launch failure within the deadline.
- AC-5140-4: Regression tests cover deadline recovery, ongoing admission, created/live-window protection, and autonomous failure escalation.
- AC-5287-1: Inbox/queue/active rows render independently of GUI error status and the initial knowledge load.
- AC-5287-2: Load/render failures are visible and journaled with their cause in errors.list.
- AC-5287-3: Restart/initial-load and error-state regressions pass in isolated headed Chromium dark/light.
- AC-5287-4: Owner #5287 spec/plan/tasks and delivery evidence remain synchronized.
- AC-4862-8: Unbound stuck recovery consults live worktree Session observations before recording a failure or retry.
- AC-4862-9: The completion-requeue/live-Session/expired-timeout regression passes without real windows or wall-clock waits.
- AC-4862-7: Owner-required Rust tests and workspace Clippy pass, and isolated headed Kanban checks pass in both themes with zero console/page errors.
- AC-4862-R1: Two fresh missing-pane scans requeue without changing attempts and survive stale scan commit/restart.
- AC-4862-R2: Windowless launch/agent failures show failed badges and reasons outside Active despite stale Work counts.
- AC-4862-R3: Restored phantom bindings recover while live processes/panes and provenance guards remain protected.
- AC-4862-R4: Four incident families have regression evidence and headed Chromium dark/light assertions report no console/page errors.
- AC-4862-R5: Reasoned stops display Held with the original reason and remove this host queue membership by default.
- AC-4862-R6: Launch failures show category and recovery guidance; unchanged repeated failures stop retrying at the existing cap.
- AC-4862-R7: The stop queue option defaults to removal, supports explicit retention, persists atomically and leaves refused identities unchanged.
- AC-3165-AR1: 既存exact Session/runtime incarnation/writer/ordinary-input revisionと実activity traceで、phaseごとの正常source provider・登録済idle toolと実未完jobを区別する。checkpoint前にsource自身の存在だけでHost保存要求へ到達不能になる期待REDを再現し、最小GREENを証明。名前やcwdだけの一括除外、unknown identityのclear扱いをしない。
- AC-3165-AR2: current source/claim/Workを保ち、通常保存要求→正規ACK/continuation検証→typed stop/実exit確認→通常next admissionの順で自然に進む。停止後の必要な不在確認は保持し、新input/foreign or changed source/queued delivery/キャンセル/不明mutationを適切に拒否・可視化する。gate単純撤去/force kill/新worker/publicoperationは不要。
- AC-3165-AR3: Autonomous ONかつready queue/実利用可能slotがある条件で、既存の完了・slot解放・activity/queue変化から候補再評価と正常配車がPMのcancel/reassign/launch_now/continue救済なしに進む。明示ユーザーOFF/hold/固定担当、foreign/live claim、unknown identity・非同期不明結果は保護し、無断上書きや上限超過でPASSにしない。
- AC-3165-AR4: 既存harnessで同main Sessionの正常handoffと空枠admission、restart・decision→queued delivery race・新input・旧incarnation・実未完job/unknown観測・明示hold固定のnegativeを決定論的に固定する。fake状態書換えやPM手動救済だけを成功証明にせず、Windows/他OSの未観測義務と元の通常検証/配送gateを保持する。
- AC-3165-MM1: roster有の明示Manual変更はdaemon config.set、daemon不在fallback、既存native MaxActive制御の各経路でmachine正本へ保存される。同project人数の再送でも抑止しない。roster人数とmachine上限は独立した正本を保つ。
- AC-3165-MM2: 保存後の有効capacityが最新machine上限から他project worker等を差引き、project roster人数以下となる。読取り・無関係設定・古いcontrol replayで新しいmachine設定を上書きせず、既存token/uncertain-save/claim/ACK/identity保護を保持する。
- AC-3165-MM3: roster有の明示設定変更からmachine正本、有効capacity、正規claim/delivery、実Session/window/provider起動までを隔離既存harnessで証明する。起動要求ACKだけを実起動とせず、queue追加/枠解放時の独立admissionが次full scan/PM対話を待たない既存5557/5644回帰も保持する。
- AC-3165-MM4: focused RED→GREEN、独立review、fresh canonical verification、Ready Refs PR、必須CI/scoped coverage、auto-merge、fetched configured base包含を確認する。UI/AgentsはIssue #4777別owner、正常handoff/AR1..4と親全体はOPEN維持。
- AC-94121: same/different-status A/Bの因果REDが本人比較によりGREENとなり、stale AがBのSession/runtime/bytes/historyを変えない。正常出力/失敗対照でcallback到達を確認し、source認証不成立によるvacuumを修復扱いしない。
- AC-94122: pending/Blocked/missing/raw/legacy/invalid観測からcurrent Normalへ昇格せず、古いhistorical Normalを保持したまま新pendingを拒否する。
- AC-94123: actual sink失敗/collector-only/handler errorは新completionを作らず、本人successだけcurrent/historyをatomic公開する。duplicate callbackは履歴timestampをrefreshしない。
- AC-94124: 全RMW/既保持writer/cross-crate caller/Session unlink/GC境界でnested lock・stale snapshot・resurrectionがない。完全最新contextの中立save/bindはraw bytes/timestampのno-opで現在観測を保持し、真のidentity/lifecycle/activity変更はcurrentを失効する。same-statusの旧correlationは保持条件に通らず、欠測/読取失敗を保存成功やNormalへ昇格しない。
- AC-94125: foreign/new incarnation/new input（既capture後fence）/unfinished job/unknown censusの既negativeを維持する。T-94115 capture前input gapと一般AR2を本ACで完了にしない。
- AC-94126: Quon outer actual-protocolの正規提供base/共有hunk解放ACKと、owner.rs既担当とのexact RMW調整後にだけ直列実装する。outer GREENをinner GREENへ代用しない。
- AC-94127: current-source/final-head checkout+fresh HOMEの通常managed launchで実producer→runtime観測→必要consumerを確認し、実headed dark/light/error0/cleanup/normal restoreを得る。installed/env/sidecar/authority手編集や偽Normalで通さず、unit self-PID fixtureをNative handoff/ECR proofにしない。
- AC-94128: 独立exact source/security review、必要canonical全gate/通常hooks/commit-push/fresh HEAD必須CI/scoped coverage/auto-merge/fetched base包含を満たす。親AR2/InputGap/Helper/platform未達とwhole6622未受入を保持する。
- AC-94129: 実producerのNormal Stop N1から必要な中立save/bind・Requested/captureを経てN1を保持し、protected checkpoint promptのgenuine UserPromptSubmit/tool activityでN1が置換される。保存/ACKだけでは完了とせず、genuine Normal Stop N2後に全既native/input/census/checkpoint/ACK/exit条件を満たす最終handoff正例を確認する。実callerを通し、偽Normal・手動current record・unknown clear・hook抑止を使わない。実handoff未検証なら本ACは未受入とする。
- AC-94130: boundなearly-refused PreToolUseでもstatus/source/activity/active calls/Session metadataを変えず、本人の実出力成功でhistorical Blockedを記録し旧current Normal Stopを無効にする。B開始後の旧refusal/metadata AはBのSession/runtime/historyを変更しない。既malformed payloadの診断順・raw bytes不変と200ms prompt deadlineを維持し、既question/workflow/sink回帰を再利用する。
- AC-3165-RC1: CR/LF and split bracketed paste (with/without newline) are observed at acceptance, while non-confirming keys remain unchanged; rejected or raced input does not mutate its queue/framing.
- AC-3165-RC2: A real registered child emits old Normal or pending Stop; actual raw input removes current-only, late completion cannot restore it, and a genuine later Stop becomes current. Historical/Session data is preserved.
- AC-3165-RC3: Existing input-order tests and real headed Chromium dark/light checkpoint/cancel/physical-exit/next-admission assertions remain passing with the original budgets and zero console/page errors.
- AC-3165-RC4: Fresh canonical same-head verification, independent review, Ready PR, required CI/scoped coverage and fetched develop containment prove delivery of this finite slice.
- AC-7504-1: Before/after measurements show no self-sustaining scan after a rejected explicit scan on an idle disabled project.
- AC-7504-2: Rejected background proposals resume on the existing timer; default enabled-project scans remain below 50 per ten minutes.
- AC-7504-3: Three co-resident project workers preserve enabled-project last_scan_at progress without a disabled-project scan storm. Record fixture and platform limits with the measurements.
- AC-7504-4: Existing scan guard, explicit scan/cache freshness, failed-worker recovery, and test hygiene gates pass. Delivery is to develop; main is owned by the PM Release workflow.
- AC-8006-1: 対象指定なしの返却経路（FR-8006-R1/R2/R4、使う operation、実装 owner #7273）が spec / plan / tasks に記録され、T-94112 が更新されている。
- AC-8006-2: 保存する Work と再開条件（FR-8006-R3）、依存解消の検出（R5）、通常 Monitor admission への再開経路（R6）、一度だけの continuation の保証（R7）、AR1 保護の維持（R8）が記録されている。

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
- v2 r1（2026-12-08、#8149）：機能要件を原典（Issue #3165 のコメント 7215199631／7215199956／7215200350／7215200774／7215201147）から転記し直した。v1 の文面が原典の先頭部分だけ、または途中を省いた言い換えだった FR 128 件を原典の全文へ戻し（仕様側の注記 7 件は行末に残した）、仕様に無かった FR 84 件（FR-097〜FR-113、FR-132〜FR-146、FR-154・FR-155・FR-158、Issue 接頭辞付き 49 件）と、原典が ID を付けた受け入れ基準 58 件を足した。転記注記の「FR-097〜FR-119 ほかは原典に独立定義が見当たらない」は誤りで、定義行が無いのは FR-114〜FR-119 だけである。AC-001〜AC-046 は変えていない。
