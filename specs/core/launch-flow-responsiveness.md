---
id: launch-flow-responsiveness
title: Launch フロー open/switch のメインスレッドブロック解消
area: core
version: 11
revision: 2
status: current
depends_on: []
issues:
  - 3170
supersedes_issues:
  - 3170
---

# Launch フロー open/switch のメインスレッドブロック解消

> 転記注記: 原典は Issue #3170 のコメント格納型 SPEC（2026-10-02 再投稿の 2 分割コメント、コメント ID issuecomment-5946767761／5946767980。本文＋多数の Addendum／Correction を内包）。原典の FR-001〜FR-079・FR-096〜FR-103 を転記し（FR-080〜FR-095 は原典に定義が存在しない番号欠落）、受け入れシナリオは原典の AS 番号順に 1 件ずつ対応づけた：AS-1〜AS-5 → AC-001〜AC-005、AS-6.1〜AS-6.4 → AC-006〜AC-009、AS-7.1・AS-7.2 → AC-010・AC-011、AS-8.1・AS-8.2 → AC-012・AC-013、AS-9.1〜AS-9.3 → AC-014〜AC-016、AS-10.1〜AS-10.4 → AC-017〜AC-020、AS-11.1〜AS-11.3 → AC-021〜AC-023、AS-12.1〜AS-12.15 → AC-024〜AC-038、AS-13.1〜AS-13.3 → AC-039〜AC-041、AS-14.1〜AS-14.3 → AC-042〜AC-044、AS-15.1〜AS-15.4 → AC-045〜AC-048、AS-16.1〜AS-16.4 → AC-049〜AC-052、AS-17.1〜AS-17.7 → AC-053〜AC-059。AC-006〜AC-059 は原典の文面のまま転記した（原典が英語のものは英語のまま。原典で複数行に折り返された文は 1 行につないだ）。2026-07-19 Addendum の AS-6.1a〜AS-6.1i（AS-6.1 の細分 9 件）は AC-006 の下に原典の ID つきで並べた。2026-07-15 更新（#3290 Safe Claude Capability Probe）の「受け入れシナリオ 9」は原典で AS の ID を持たず、AC-063 として原典の文面のまま転記した。原典の受け入れシナリオはチェック欄を持たない。本文の成功基準は AC-060〜AC-062 へ対応付けた（対応表は specs/MIGRATION.md）。Addendum／Correction の成功基準（原典で ID なし）47 件は AC-064〜AC-110 として原典の順に原典の文面のまま転記し、2026-10-01／2026-10-02 の節（ID なしの段落）は FR-104・FR-105 として転記した（Issue #4816 の AC-1〜AC-8、Issue #4846 の AC-1〜AC-4 は各 Issue が持ち、本ファイルへは転記していない）。**状態注記**: 2026-08-07 Current Baseline により、過去の index、Work projection、semantic search、hook latency、terminal／resume の各補正は delivery evidence であり active backlog ではない。現行 scope は `OpenProjectDialog`、`open_project_path_events`、`SelectProjectTab` に残る同期処理を bounded asynchronous な prepare → generation-checked commit に分離することのみであり、native project picker の完了形は #4816（2026-10-01）／#4846（2026-10-02）が execution owner として確定した。index/search は #1939、Work projection は #2359、Resume は #1921、hook/gate performance は #3393／#3248 が owner であり本 SPEC に再吸収しない。Issue は完了として close された。 追記（v4 r1、2026-12-08）: AC-001〜AC-005 も原典（AS-1〜AS-5）の Given／When／Then の全文に差し替えた（v3 までは原典の要約で、Given／When の条件と、AS-1 の「subprocess 同期 spawn を排除」、AS-5 の「backend が branch/worktree materialization を始める前に」「完了または失敗まで」が落ちていた）。

## 目的と対象範囲

gwt GUI の Launch フロー（wizard open／project open／project switch）で発生する tao メインイベントループの同期ブロックを解消し、大容量リポジトリでも open/switch 操作が即時に応答する状態を維持する。

対象範囲:

- wizard open ハンドラの capability probe キャッシュ化と非同期 hydrate
- project open/switch の同期 repo-scaling 処理のメインスレッド外化と、prepare → generation-checked commit への分離（現行 scope）
- CloseWindow・FrontendReady・Knowledge Bridge load・terminal input/echo・switching surface の hot path 応答性（履歴 scope。各 Addendum が owner slice を持つ）
- dispatch 計時 instrumentation（`gwt.frontend.timing`）による回帰検知

## 対象外

- 埋め込み index build 自体の高速化（index runtime 側の CPU 収支は #3264 が所有）
- ウィザードのステップ切替（既に 0〜10ms で応答的）
- index/search の所有（#1939）、Work projection の所有（#2359）、Resume の所有（#1921）、hook/gate performance の所有（#3393／#3248）

## 用語

- **メインイベントループブロック**: tao メインスレッド上の同期処理が完了するまで他イベント（WebView 描画含む）を処理できない状態
- **open/switch 操作**: ウィザードを開く（`OpenStartWork`）、プロジェクトを開く（`OpenProjectDialog`）、プロジェクトを切り替える（`SelectProjectTab`）
- **capability probe**: `claude --version` 等、エージェント能力を判定する subprocess／ファイル I/O。セッション内で安定
- **hydrate**: 空のウィザード／状態を即時表示し、重い詳細を非同期に後から埋める方式
- **prepare → generation-checked commit**: 非同期に準備した結果を、ProjectKey／project generation／request identity に束縛して検証できた場合だけ commit する分離方式

## 振る舞い

- wizard open は subprocess 同期 spawn を排除し、空ウィザードを即時表示して非同期 hydrate する
- project open/switch は native picker 後の repo/restore work や switch apply を event loop 上で同期実行せず、generation を検証した completion だけを commit する。tab 切替・重複 open・cancel・migration・project close 後の stale completion は commit しない
- Launch submit が materialization に入る場合は、git fetch／push／worktree add より前にユーザー可視の pending state を返し、pending 中は重複 submit を開始しない
- CloseWindow は visible workspace state mutation を先に完了し、runtime stop や PTY kill 等の cleanup を event loop blocking から外す

## 機能要件

### 本文

- FR-001: `claude_ultracode_supported()` / `claude_workflows_enabled()` 等のセッション内で安定な capability probe を、ウィザード open ごとに再計算（`claude --version` subprocess spawn）せず、初回計算後にキャッシュ再利用する。
- FR-002: ウィザード open ハンドラ（`OpenStartWork` / `open_launch_wizard*`）の同期処理から subprocess / 重い git をメインスレッド外へ出すか、即時に空ウィザードを表示し非同期 hydrate する（既存パターン `wizard.rs:1482` `thread::spawn` + `LaunchWizardRuntimeResolved` を踏襲）。
- FR-003: プロジェクト open/switch（`OpenProjectDialog` / `open_project_path_events` / `SelectProjectTab`）の同期 repo-scaling 処理（resolve_project_target / workspace_state_broadcast / restore_open_project_windows 等）をメインスレッドから外す、もしくはネイティブピッカーをメインスレッド外で実行する。
- FR-004: 上記変更後も既存挙動（capability 判定結果、ウィザード内容、プロジェクトオープン結果）が等価であること。
- FR-005: dispatch 計時 instrumentation（`gwt.frontend.timing`、main.rs / index_worker.rs に追加済み）を維持し、回帰検知に使えること。

### Addendum: US-5 Launch submit materialization feedback

- FR-006: `LaunchWizardAction::Submit` が Start Work materialization に入る場合、git fetch / push / worktree add より前にユーザー可視の pending state を返す。
- FR-007: materialization pending 中は primary action を disabled にし、重複 submit が追加の launch/materialization を開始しない。
- FR-008: materialization 成功時は既存通り agent window を作成・focus し、失敗時は既存 Launch Wizard error surface に具体的な失敗を表示する。

### 2026-07-07 Addendum: Global frontend hot path responsiveness

- FR-009: `CloseWindow` は visible workspace state mutation を先に完了し、runtime stop / PTY kill / reader-status thread join / paused-work marker / issue-monitor follow-up を event loop blocking から外す。
- FR-010: `FrontendReady` は client-only bootstrap として必要最小限の authoritative state を返し、terminal snapshot generation・active work projection・improvement candidate・migration recovery など repo-scale / pane-scale work を同期 hot path で無制限に実行しない。
- FR-011: Knowledge Bridge load は cache read と refresh/augment を分離し、refresh・sessions scan・work items synthesis・issue branch link augmentation を background completion event へ寄せる。
- FR-012: `gwt.frontend.timing` instrumentation は `CloseWindow` / `FrontendReady` / `LoadKnowledgeBridge` / `SelectProjectTab` / `OpenLaunchWizard` を含む hot path regression gate として維持する。
- FR-013: Terminal input の「受け付けない/遅延して反映される」症状は #2012 Phase 11 の PTY-arrival vs visible-echo trace と接続し、#3170 の event-loop blocking 解消だけで完了扱いにしない。

### 2026-07-09 Addendum: Launch-to-input latency と window-count scaling

- FR-014: Launch pipeline のうち PTY readiness を gate する工程を明示し、gate 必然でない工程（managed asset refresh 等、spawn 後でも整合する工程）を PTY spawn の後段または並列へ移す。既存の US-5 pending 表示は維持する。
- FR-015: `FrontendReady` の terminal snapshot 生成・`app_state_view` 構築・broadcast を window 数に対して bounded にする（on-demand snapshot、差分/キャッシュ broadcast、または client-scoped 限定送信のいずれか。#2012 wire contract は維持）。
- FR-016: window 数スケーリングの回帰を検知できるテスト（多 window fixture での dispatch 時間 or 呼び出し回数の budget assertion）を追加する。

### 2026-07-15 更新: #3290 Safe Claude Capability Probe

- FR-017: initial Claude capability probe は SPEC-1924 の process plan/executor を使用し、direct `hidden_command` または raw command construction を禁止する。
- FR-018: resolution、nonzero exit、version parse の失敗は session-cached conservative unsupported に写像し、wizard open を継続する。resolver semantics は SPEC-1924、agent detection semantics は SPEC-1921 が所有する。

### 2026-07-19 Addendum（hardening）: CloseWindow の可視応答・authoritative delta・cleanup 分離

- FR-019: frontend は confirm 後、current `workspace_state.window_instances[id]` をcaptureして`PendingCloseController.begin(id, instance_token)` を呼び、全tabのrender inputからそのinstanceを除外し、既存window teardown（xterm dispose、runtime map cleanup、telemetry cleanup）を再利用する。lookup/reconciliationはactive tabだけを検索してはならない。all-tab lookupでもwindowが不在ならhousekeepingのみでclose requestを送らず、windowはあるがtokenが無いmixed-version時だけlegacy id-onlyをopen socketへ一度直接送信して再送tombstoneを作らない。
- FR-020: `PendingCloseTombstone` はprocess memoryだけに置き、browser-generated UUID `request_id`、`id`、backend-issued `instance_token`、`last_sent_generation`を持つ。同じrequest/instanceのauthoritative `window_closed`、または最初のhydrationを含むfull `workspace_state` で対象tokenが不在/不一致なら削除する。page reloadでは復元しない。
- FR-021: CloseWindow deliveryはPendingCloseControllerが専有する。send成功後にだけ`last_sent_generation`を記録し、send throw/close raceでは未送信のまま次generationへ持ち越す。socket open時は `frontend_ready` → 最初のauthoritative `workspace_state`でreconcile → token一致pending closeの直接再送 → generic pending messages の順とし、generic queueは`close_window`を拒否する。
- FR-022: `socket-receive-dispatcher.js` は`window_closed`をordering barrierとして扱う。barrier前後を別segmentでcoalesceし、同一segment内の最新state最適化は維持するが、state/eventをbarrier越しに並べ替えない。frontendは`closed|already_absent`の対象tokenだけを除外し、`superseded`でcurrent instanceを除外しない。
- FR-023: backend acceptance pathはcombined idとcurrent `instance_token`がrequestと一致することを先に検証し、`tab_id` / `project_root` / raw idをcaptureし、workspace、runtime registry、PTY writer registry、active session ownership、window trackingをin-memoryでdetachする。`persist()`の既存latest-snapshot enqueue後、full `workspace_state`を構築せず`BackendEvent::WindowClosed { id, request_id, instance_token, outcome: closed }`をbroadcastする。
- FR-024: requestの対象instanceが既に無い場合は`already_absent`を返し、同じidのcurrent tokenが異なる場合は`superseded`をrequesting clientへ返す。どちらもworkspace/runtime/sessionを変更せず、新しいcleanup jobを開始しない。`request_id`/`instance_token`が両方無い旧`{id}`clientだけはlegacy id-only semanticsで受理し、片方だけのrequestはmutationなしでprotocol errorとする。
- FR-025: `WindowCloseCleanupJob` はmonotonic `operation_id`、window address、project epoch、detached runtime handles、optional PTY handle、optional stopped-session input、immutable projection/Issue Monitor inputを所有し、`BlockingTaskSpawner`上で実行する。workerは`&mut AppRuntime`やmain-thread `RefCell` cacheを参照しない。
- FR-026: PTY terminationは初回+1 retryの最大2 attempt、reader/status thread completion waitはjob全体で最大1,000msとする。timeout後のjoin handleはdetachし、main event loopを待たせない。
- FR-027: session stopはmain threadの`active_agent_sessions.remove` / launch cache更新と、workerのsession TOML、Paused Work、Workspace projection、ephemeral intake git/worktree cleanupを分離する。startup-restore flag更新もworker側へ移す。各disk/git failureはstage付きoutcomeへ集約する。
- FR-028: projection/Issue Monitor follow-upはclosed windowからcaptureした`tab_id` / `project_root`を使い、`active_project_root()`を参照しない。worker-safe pure snapshot builderで結果を構築し、main runtimeは`(project_root, epoch)`がlatestかつ対象tab/projectがまだ一致する場合だけapplyする。
- FR-029: main runtimeは`operation_id`をin-flight mapから一度だけconsumeする。stale completionでもprocess/thread/session safety failureのstructured logとsticky failureは保持するが、stale projection/Issue Monitor result/failureはstructured logのみでUI apply/alertをdropし、window stateを作り直さない。
- FR-030: `BackendEvent::WindowClosed { id, request_id, instance_token, outcome }` は`closed|already_absent`をbroadcast、`superseded`をreplyとし、いずれも`streamed`・`preserve_order`、`WindowCloseCleanupFailed`は`error`・`fail_open_error`としてSPEC #2012 policy catalogへ登録する。failure eventは`id`、最重大`stage`、redacted summary、`process_may_remain`を持ち、jobごとに高々1件とする。process/thread/session safety failureはproject epochに関わらず通知し、projection/Issue Monitor-only failureはlatest epochの場合だけ通知する。
- FR-031: `WindowRuntime`、PTY output/status threads、launch output、snapshot repairはcreation時の`instance_token`をcaptureし、internal UserEventとadditive optional wire fieldに付与する。backendはstatus/detail/map mutationの前、frontendはterminal writeの前にcurrent token一致を必須とし、closed/replaced tokenの`terminal_output` / `terminal_snapshot` / `terminal_status` / launch outputをdropしてruntime/window mapを再作成しない。daemon/legacy sourceはsource tokenまたはdurable session identityを検証できる場合だけreceiverのcurrent tokenへ変換でき、uncorrelated eventはfail-closedでdropする。
- FR-032: `WindowCanvasState` は各window creation/restoreでUUID `instance_token`をruntime-only mapへ割り当て、closeで破棄する。`AppStateView.window_instances` はcombined idからtokenへのadditive viewとし、same-id reopenとbackend process restartは必ず新tokenになる。tokenは永続化しない。
- FR-033: persisted workspace/session/Work schemaは変更しない。`FrontendEvent::CloseWindow` のoptional `request_id` / `instance_token`、`AppStateView.window_instances`、`window_closed`、cleanup failure eventはadditiveとする。旧`{kind,id}`clientはlegacy pathで動作し、旧frontendが新event/viewを無視してもbackend stateは正しく、次のfull state/reconnectでeventualに自己修復する。
- FR-034: 30ms acceptanceは通常unit testの厳密wall-clock assertだけで判定しない。unit/behavior testはheavy seamがreturn前に呼ばれないこと、first event、operation count、orderingを決定論的に証明し、実時間SLAはcontrolled 10+window smokeと`gwt.frontend.timing` logで判定する。

### 2026-07-22 Addendum: Terminal input/visible echo と全 switching surface の即時応答

- FR-035: TerminalInput/TerminalOutput public wire shapeを維持し、input/echo stage tracingはcontent-free local sequence・timestamp・window/client identityだけを記録する。
- FR-036: terminal output batcherはround-robin cursorを持ち、input直後の対象windowへone-shot priorityを与える。priorityは恒久化せず、全pending windowへbounded fairnessを保証する。
- FR-037: SelectProjectTab、ActivateWindowTab、cross-project FocusWindow requestへoptional interaction_idを追加し、legacy IDなしrequestを受理する。（廃止済み：設計正本 #7007 項目 1 の決定「アプリ内タブは採用しない」により、この行のうち「アプリ内タブ」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- FR-038: workspace_stateへprocess-lifetime monotonic navigation revisionを追加し、persisted migrationを要求しない。
- FR-039: initiating clientへinteraction_id、revision、scope、outcome、canonical deltaを持つnavigation_resultをtargeted・PreserveOrder・non-coalescedで返す。workspace_stateのLatestWins coalescingへack責務を持たせない。
- FR-040: frontendはauthoritative baseとordered pending reducersを分離し、stale revisionを無視する。accept/reject/target missing/disconnect/reconnectでpending lifecycleを決定論的に解消する。
- FR-041: project tabとgrouped Agent/window tabのrender/input activationはlocal-firstとし、backend persistence、projection、full workspace broadcastを可視切替の前提にしない。（廃止済み：設計正本 #7007 項目 1 の決定「アプリ内タブは採用しない」により、この行のうち「アプリ内タブ」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- FR-042: canvas focus/cameraはper-viewer localを維持する。共有navigation deltaはcanonical target/z-orderだけを扱い、remote result/full stateはcameraを移動しない。switching経路の固定180ms tweenを除く。（一部置き換え、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。canvas focus、camera、z-order は当てはまらない。切り替えに固定 180ms の動きを付けないこと、ほかの閲覧者の操作で自分の見ている場所を動かさないことは有効。削除せず明記して残す）
- FR-043: navigation backendはin-memory authoritative mutationとnavigation_resultを先行し、disk persistence、Active Work projection、improvement refresh、full workspace stateをqueued/background follow-upへ分離する。
- FR-044: RepoActivitySnapshot refreshはsingle-flight、同一worktree当たりrefreshごとに最大1 status、root/common-dir/worktree-list/bulk refsの集約、concurrency 2以下、10秒cacheを基本契約とし、projection hot pathをprocess-freeにする。
- FR-045: FrontendReadyはlightweight client bootstrapを先に返し、terminal snapshot/projection/improvement/migration補完をclient generation付きbackground follow-upにする。古いgeneration/instance/tab completionはdropする。
- FR-046: legacy frontend/backend組合せでは既存full workspace state経路を維持し、additive fields/eventsの欠落をprotocol errorにしない。
- FR-047: trace/log/test artifactはterminal content、credential、environment secretを保存せず、timing・stage・opaque identifierだけを保持する。PR A の terminal marker は stage ごとの exact field allowlist で構築し、synthetic sentinel の非包含を serialization まで検証する。generic UI trace sanitizer の全面 hardening は、terminal-local allowlist では漏洩を防げない RED が得られない限り本 PR の delivery gate 外の dependent follow-up とする。
- FR-048: deterministic unit testsはmanual scheduler/barrier/call countを主判定とし、50ms/30ms SLAはsingle-worker controlled Playwrightとfresh live smokeで検証する。

### 2026-07-24 Correction: Stable Issue selection and bounded semantic search

- FR-049: Issue list clickは`selectedNumber`とvisible row/detail loadingをlocal-first更新してからrequestを送り、load/search/refreshとは独立したlatest selection generationを採番する。
- FR-050: numbered detail/errorは対応するcurrent generationだけがselection/detail/loading/errorを更新する。旧load/search responseはentry cacheを補完できるがlocal selectionを変更しない。
- FR-051: `SelectKnowledgeBridgeEntry`はcache-backed detail取得をbackgroundで行い、selectionごとにstale remote refreshを開始しない。session/work item augmentationの再走査は再利用可能なsnapshotへbounded化し、tao event loopを待たせない。
- FR-052: request IDなしlegacy detailはresponse numberがcurrent selected numberと一致し、newer numbered detail requestが無い場合だけcurrent detailへapplyする。
- FR-053: SPEC #1939 FR-399/FR-400をbundled-requiredとし、precomputed query vectorのnative float normalizationとhealth-aware error classificationを本deliveryで実装する。
- FR-054: Project Index surfaceはlatest-only semantic searchを持ち、in-flight最大1、queued最新1、current request ID/signature一致responseだけをapplyする。既存WebSocket shapeは変更しない。
- FR-055: navigation controllerはconnection epochごとにrevision capabilityをresetし、reconnect時にpendingとoffline navigation queueを破棄する。unversioned authoritative stateはlegacy fallbackとしてpendingをretireし、strictly newer state/target removalは矛盾するpendingを解消する。
- FR-056: workspace coalescingはrevision-awareとし、same segmentのnewer stateをlate stale stateで捨てない。wire revisionはJavaScript safe integer範囲、resultはmatching pendingがある場合だけapplyする。
- FR-057: remote workspace applyは有効なviewer-local focus/input targetを維持する。cross-project/ hidden target selectionはtarget project/groupを可視化してからfocusし、navigation follow-upはgenerationを検証して新しいwizard/stateをstale tombstoneで消さない。
- FR-058: SPEC #3248 P1-Hを本performance deliveryのbundled-required sliceとして実装し、T-706/T-826/T-835の最終受け入れ前にT-335〜T-341を完了する。

### 2026-07-24 Correction: UserPromptSubmit Latency Integration

- FR-059: UserPromptSubmitはBoard diffとrecent own statusをsingle-passで取得し、migration済みlocal readでlegacy Git discoveryを行わず、audience/canonical projectionをinvocation内で共有する。
- FR-060: SessionStart/初回policy導入後のno-delta turnはBoard policyを再注入しない。Action-Critical Nudgeは独立して既存契約を維持する。
- FR-061: remote Boardとhook-liveはaggregate budget内でfail-openし、UserPromptSubmitはconsumerの無いForward live eventを送らない。
- FR-062: UserPromptSubmit diagnosticsはtotal duration、additional-context bytes、read/load countsをcontent-freeに記録し、prompt/Board body/token/URL/path contentを含めない。
- FR-063: UserPromptSubmit hot pathへsemantic/index処理を導入しない。T-830〜T-833のsemantic search改善は別ordering boundaryとして維持する。

### 2026-07-26 Correction: Session resumability projection regression

- FR-064: Session exact-resume availability in Workspace/Active Work projection must consume only repository activity snapshot data. Projection rendering must not call main-worktree discovery, local branch lookup, remote branch lookup, Git subprocesses, or per-Session filesystem existence probes.
- FR-065: The existing background repository activity scan must publish the materialized worktree identities and normalized local/remote branch identities needed by Session resume projection. It must reuse the existing worktree inventory and bulk ref scan rather than add per-Session probes.
- FR-066: A missing, failed, stale, or incomplete snapshot is fail-closed for the Session Resume control. Snapshot completion rebroadcasts the projection so availability can become true without reloading the browser.
- FR-067: `force=true` repository refresh is edge-triggered, not lossy. If a scan is already in flight, runtime must retain pending-force state, advance generation after the old scan, and run exactly one converging replacement scan.
- FR-068: Every successful launch branch/worktree topology mutation must invalidate repository activity and request a forced scan independent of snapshot freshness.
- FR-069: Frontend hydration topology rejection must schedule a bounded current-context replacement; discard-only behavior is insufficient.
- FR-070: Knowledge background projection and cache writes must carry the repository activity generation captured at task creation and be rejected after cleanup or refresh invalidation advances that generation.
- FR-071: Repository activity completion may emit Active Work only when its project is the active project. Inactive project cache completion is silent.
- FR-072: WebSocket disconnect must send an event-loop cleanup signal that removes the client hydration generation and any client-scoped pending state; later completions remain stale.

### 2026-07-28 Emergency opt-out: Automatic background indexing

- FR-073: Automatic project-index bootstrap must consult `GWT_DISABLE_BACKGROUND_INDEX` once at the centralized automatic service entry. Exact value `1` returns `SkippedDisabled` before reserving work or spawning a thread. The guard must not be placed in managed hooks and must not apply to explicit search, full-status refresh, manual rebuild, or persisted index data.
- FR-074: The environment policy must have one shared implementation owned by the index subsystem and be consumed by both `ProjectIndexBootstrapService::spawn` and daemon front-door preparation. The daemon path may skip only `bootstrap_project_index_for_path`; it must not skip managed-asset refresh or daemon start/reuse. Existing behavior remains unchanged when the value is not exactly `1`.

### 2026-07-28 Corrections: process-free projection 群

- FR-075: The existing background work-merge scan must return normalized dirty branch identities together with merged and cleanup-ready results. `mark_merged_active_works`, cleanup-reason derivation, candidate-path selection, and cleanup-candidate marking must consume only those caches. Projection code must not call `active_work_has_dirty_worktree`, `active_work_path_is_git_toplevel`, `gwt_git::diff::get_status`, or repository subprocess helpers.
- FR-076: Projection-only worktree identity matching must use a pure lexical normalization helper over already-absolute persisted/runtime paths instead of `std::fs::canonicalize` or `same_worktree_path`. The existing background work-merge scan must compute and publish live-process worktree identities together with dirty/merged/cleanup-ready evidence; projection and cleanup-candidate helpers may consume only this cache. Action-time validation remains live and unchanged.
- FR-077: Post-ingest cleanup classification cost must be independent of historical Work count. The runtime must explicitly mark only the current materialized Workspace target as eligible for eager cleanup-readiness and dirty-worktree probing; it must publish local non-current targets as cleanup-ineligible through the existing conservative dirty verdict instead of spawning per-branch Git commands. Missing refs, probe errors, and unknown targets remain fail-closed.
- FR-078: WorkItemsProjection must provide an internal batch-apply path that preserves session-conflict, terminal-state, container, agent, Board, and chronology semantics while deferring only derived progress-summary synthesis and stable collection sorting. fold_work_events and bulk repair/rebuild callers must finalize exactly once after their batch; ordinary apply_event callers retain immediate finalization.
- FR-079: Work-event intake は raw shared content と optional source container を別々に受け渡し、1 rebuild 内で shared content identity ごとに decode 結果を再利用する。source container は既存 event の値を上書きせず typed event にのみ補完し、mutable worktree log は projection lock 取得後に再読込する。

### 2026-08-03 Correction: Silent semantic recovery and immediate Issue/SPEC selection

- FR-096: Knowledge Bridge Issue and SPEC semantic search must consume the canonical Project Index batch-search boundary in semantic mode with automatic blocking build disabled. Direct legacy `search-issues` / `search-specs` actions remain compatibility wrappers for other callers and are not used by this surface.
- FR-097: A canonical non-blocking search on missing/corrupt index state must queue coordinated repair before returning typed `INDEX_NOT_READY`. Spawn failure, deadline expiry, unavailable transport, or unstructured runner termination must map to typed retryable `SEARCH_UNAVAILABLE`; a healthy-store query failure remains typed non-retryable `SEARCH_FAILED`.
- FR-098: Every correlated Knowledge Bridge search completion must return cache-backed/local exact results and may include optional retry metadata containing only error code, retryable flag, and retry delay. Raw semantic diagnostics must never cross the Knowledge Bridge UI protocol. Older frontends must continue to accept a success event without the optional metadata.
- FR-099: The frontend must keep at most one semantic attempt in flight per retry window and one latest queued intent. Its fixed delay sequence is 5, 10, 20, 30, then 30 seconds indefinitely. Success, query/kind/window generation change, clear, destroy, and disconnect must cancel stale work as defined by AS-17.2.
- FR-100: All semantic degradation is silent in Knowledge Bridge. Only typed transient outcomes trigger the indefinite retry policy; untyped legacy semantic errors are hidden without indefinite retry. Non-semantic failures continue to use the visible error channel.（2026-12-25 補足：黙って劣化させる範囲を FR-110 で改めた）
- FR-101: Row selection must create an independent monotonically increasing selection generation, synchronously materialize the local selection preview, and fence load, search, refresh, detail, and legacy request-ID-less responses from changing the latest explicit selection.
- FR-102: `SelectKnowledgeBridgeEntry` must use a background cache-backed detail-only path. It must not start remote refresh, rebuild the full list, or synchronously rescan related work; it should reuse the latest related-work snapshot when available.
- FR-103: The interactive semantic subprocess must use the shared process lifecycle boundary with a 30-second deadline, no terminal forwarding, and full tree termination/reaping. On non-zero exit, structured stdout diagnostics are parsed before stderr progress; diagnostics remain backend-only.

### 2026-10-01 — #4816 native project picker completion

- FR-104:（原典 2026-10-01 節の段落、元は ID なし・転記時に付番。Execution owner: #4816）Open/clone folder selection and GitHub repository search must not block the GUI event loop. Picker requests have client identity and exactly one selected/cancelled/error terminal reply within 120 seconds; repeated requests while pending do not open another dialog. Cancelling a later picker must preserve an already prepared/in-flight project open (superseding the historical cancel-invalidation behavior for picker cancellation only). Windows selection must be foreground-visible. Hub and project surfaces expose pending state and manual path entry. An explicit project-open completion identifies both newly opened and already-open projects. Pick/cancel, prepare start/finish, and supersede are logged. Acceptance and verification are #4816 AC-1 through AC-8; project identity and clone Git algorithms are unchanged.

### 2026-10-02 — #4846 non-Windows native picker

- FR-105:（原典 2026-10-02 節の段落、元は ID なし・転記時に付番。Execution owner #4846）Reuse the shared request/response, request ID, pending and native-worker liveness contract from #4816 on every OS. On macOS the tray-only process has no parent NSWindow; native selection must use parentless NSOpenPanel completion, never a blocking runModal or an AsyncFileDialog fallback requiring a window. Keep folder selection/cancel UX, stale-result rejection and timeout/duplicate behavior. Linux keeps its dedicated portal worker. Native AppKit activation policy must remain valid while concurrent clients have panels open and restore after the last panel closes. PM ruling Board 625f5481-274f-4df8-9ec2-ef16ac24808e permits OS-specific code only in the native adapter. Mac-host native execution remains a PM/Mac-side verification follow-up; PR must disclose lack of native Mac confirmation and report actual macOS CI results.

### 2026-12-25 追加: 始めてから動き出すまでの段階

- FR-106: 起動は、受け付けてから担当が動き出すまでの段階を、順に 1 つずつ知らせる。段階は、受け付け（queued）、作業の場所の用意（worktree）、Docker の確認（docker_check）、イメージの取り込みと組み立て（docker_image）、サービスの起動（docker_service）、設定（configuration）、担当の開始（agent_start）である。Docker の 3 つは、Docker で動かす時だけ出る。段階は前へだけ進む。
- FR-107: イメージとサービスの段階は、`docker compose up` の出力の行から見分ける。見分けられない行は、段階を変えない。
- FR-108: 段階は、いまの `launch_progress` に項目を足して知らせる。後から開いた画面にも同じことが分かるように、まだ担当が動いていない窓の一覧（段階、始めた時刻、いまの段階に入った時刻）を、プロジェクトの画面の状態にも入れる。担当が動き出したら、一覧から外す。
- FR-109: 始められなかった窓は、止まった段階と理由を付けて一覧に残す。もう一度始めるか、窓を閉じるまで残る。課題につながらない単発の作業も同じである。
- FR-110: 意味の検索が、待っても戻らない失敗（再試行できない失敗）で終わったときは、検索の答えに `semantic_unavailable: true` を付ける。付けるのは印だけで、失敗の中身、場所、内部の文は渡さない（FR-098）。待てば戻る失敗には、これまでどおり `semantic_retry` だけを付ける。画面は、言葉の一致だけの結果を、全部を探した結果と同じに見せない（出し方は specs/gui/issue-window-sole-work-surface.md FR-056）。印を知らない画面は、これまでどおり動く。

## 受け入れ基準

- AC-001:（原典 AS-1）Given 大容量リポジトリを開いた状態、When ユーザーが Launch Agent / Start Work ウィザードを開く、Then メインイベントループのブロックが体感的に無く（subprocess 同期 spawn を排除）ウィザードが即座に表示される。
- AC-002:（原典 AS-2）Given 任意のプロジェクト、When ユーザーがプロジェクトを開く、Then ネイティブピッカーや同期プロジェクト状態構築がメインイベントループを長時間占有しない。
- AC-003:（原典 AS-3）Given 複数 project tab がある状態、When ユーザーがプロジェクトを切り替える、Then workspace projection / work intake / restore 系処理がメインイベントループを長時間占有しない。
- AC-004:（原典 AS-4）Given 計測版、When 上記操作を再現、Then `gwt.frontend.timing` に該当イベントの `blocked the GUI event loop`（30ms 以上）warn が出ない。
- AC-005:（原典 AS-5 系）Given Start Work wizard の Confirm/Start 画面、When ユーザーが Launch を押す、Then backend が branch/worktree materialization を始める前に wizard か launch shell が pending/progress を表示し、完了または失敗まで重複 submit を受け付けない。
- AC-006:（原典 AS-6.1／US-6）Given Agent / Shell / Knowledge Bridge を含む複数 window が開いている、When ユーザーが window を閉じる、Then canvas 上の window removal は即時に反映され、PTY/process stop・thread join・projection/Issue Monitor follow-up は GUI event loop を秒単位で占有しない。
  - AS-6.1a（US-6）: Given close confirmation modal が開いている、When ユーザーが Close Window を確定する、Then 対象 id は全 tab を含む frontend app state、canvas、window list、telemetry から次の browser paint までに消え、backend cleanup の完了を待たない。
  - AS-6.1b（US-6）: Given optimistic close 後に同じ connection generation の古い `workspace_state` が queue 済み、When authoritative `window_closed` が到着する、Then socket dispatcher は barrier 前の coalesced state を先に適用してから target-instance delta を適用し、対象 `(id, instance_token)` は再表示されない。barrier 後の新しい state は通常どおり適用され、同じ id で別 token の将来の再openを隠さない。
  - AS-6.1c（US-6）: Given pending close 中に WebSocket が切断する、When 新しい connection が open する、Then frontend は先に `frontend_ready` を送り、最初の authoritative `workspace_state.window_instances` で同じ `(id, instance_token)` が存在する tombstone だけを同じ `request_id` でgenerationごとに最大1回直接再送し、その後 generic pending messagesをflushする。対象が不在または別tokenならtombstoneを解決して再送しない。`close_window` は generic `pendingMessages` に入らない。
    - 変更注記（2026-12-27、#8153）: 切れている間に押した閉じる操作は、残して再送せず、送らなかったことをその場で知らせて断る（issue-monitor-autonomous-mode FR-065）。上の tombstone と再送は作らない。`close_window` を generic `pendingMessages` に入れない点は同じ。
  - AS-6.1d（US-6）: Given backend が close を受理した、When PTY/process/session cleanup が遅延または失敗する、Then backend は in-memory authoritative state mutation と `window_closed` broadcast を先に返し、windowを復元せず、kill/join/session/projection/Issue Monitor workをevent loop外で実行する。processが残存し得る失敗はexactly oneのsticky alertとstructured logになる。
    - 変更注記（2026-12-27、#8153）: 知らせは gwt の知らせの一覧に 1 件だけ出し、閉じた窓の名前、理由、プログラムが残っているかもしれないかを書き、タスクの番号を付ける。窓の番号と段階（`cancel_launch`、`owner_close`、`after_close`）は記録に残す。閉じる前にプログラムが終わっていた窓は、残る物が無いので知らせない。
  - AS-6.1e（US-6）: Given 10以上のwindowとinjected slow cleanup/projection/Issue Monitor、When `CloseWindow` をdispatchする、Then first outbound eventは`window_closed`であり、full `app_state_view`、pane lock/kill、thread join、session/disk/git I/O、projection/Issue Monitor scanはreturn前に呼ばれず、controlled real-machine timingで30ms slow-warning threshold未満になる。
  - AS-6.1f（US-6）: Given 同じbackendへ2 clientが接続しactive tabが異なる、When 一方がwindowを閉じる、Then broadcast `window_closed` により両clientが全tabから同じidを除去する。eventを失ったclientは次の`frontend_ready` full stateで自己修復する。
  - AS-6.1g（US-6）: Given 同一projectで2windowを連続closeしworker completion順が逆転する、When completionをapplyする、Then operation idは高々1回だけ完了し、projection/Issue Monitor resultは最新project epochだけが適用され、active tab切替・tab close・同じidの再openを上書きしない。
  - AS-6.1h（US-6）: Given close Aをbackendが受理した後にACKが消失し、同じstring idのwindow Bが再作成される、When Aのrequestが再送または遅延到着する、Then backendはAの`instance_token`とBのcurrent tokenの不一致を`superseded`として解決し、Bのworkspace/runtime/sessionを停止・削除しない。backend process restart後の新tokenに対しても同じ。
  - AS-6.1i（US-6）: Given AのPTY reader/status/snapshot・event-loop eventがclose acceptance後に遅延し、same-id/different-tokenのBが存在する、When Aのeventがbackendまたはfrontendに到着する、Then producer-captured `instance_token` がcurrent tokenと一致しないたeventはstatus/map mutationとterminal writeの前にdropされ、Bのoutput/status/detailを変更しない。identityを証明できないdaemon/legacy eventをcurrent tokenで後付けしない。
- AC-007:（原典 AS-6.2／US-6）Given 複数 window と terminal snapshots が存在する、When browser reconnect / reload が `FrontendReady` を送る、Then client-scoped initial sync は bounded work だけを行い、snapshot/projection/improvement/migration の重い補完は background follow-up または既存 cache から返る。
- AC-008:（原典 AS-6.3／US-6）Given Knowledge Bridge window が存在する、When `LoadKnowledgeBridge` / `SelectKnowledgeBridgeEntry` が発生する、Then cached view または lightweight placeholder が即時に返り、cache refresh / work augmentation / issue-link lookup は background task へ分離される。
- AC-009:（原典 AS-6.4／US-6）Given 実機操作または browser-check smoke、When close / reconnect / project switch / Knowledge Bridge load / Launch Wizard open を連続実行する、Then `gwt.frontend.timing` の slow-dispatch warn が対象 event で再発しない。
- AC-010:（原典 AS-7.1／US-7）Given Start Work / Launch Agent の submit、When materialization が進行する、Then PTY spawn を gate する工程は worktree materialization など必然のものに限定され、PTY readiness に不要な工程（例: 事後で成立する asset refresh）は spawn 後へ分離または並列化される。
- AC-011:（原典 AS-7.2／US-7）Given agent 起動直後、When background index bootstrap が走る、Then GUI 入力・描画の応答が体感悪化しない（CPU 収支の実装は Issue #3264、応答性の受け入れ確認は本 SPEC）。
- AC-012:（原典 AS-8.1／US-8）Given 10 以上の window が開いている状態、When `FrontendReady` / `CloseWindow` / `SelectProjectTab` が発生する、Then dispatch 時間が window 数に対して非有界に伸びず、`gwt.frontend.timing` warn を出さない。
- AC-013:（原典 AS-8.2／US-8）Given 多数の window、When workspace state が変化する、Then 全クライアント broadcast の serialize/送信コストが有界であり、不要な全量再送を繰り返さない。
- AC-014:（原典 AS-9.1／US-9）Given 8 windowが継続backlogを持ち9th active windowへechoが到着する、When browser flushを進める、Then active echoは最大2 frame以内かつcontrolled run p95 50ms未満でxtermへwriteされる。
- AC-015:（原典 AS-9.2／US-9）Given N pending windows、When 各windowが継続出力する、Then 各windowはceil(N / maxWindowsPerFlush) frame以内に少なくとも1回処理され、window内byte orderとaggregate frame budgetを維持する。
- AC-016:（原典 AS-9.3／US-9）Given input latency traceを有効にする、When 通常input/echoを行う、Then WebSocket receive、PTY fast-path write、output queue、xterm write completion、next paintをcontent-free markerで分類でき、typed text/base64/output bytesをlogへ保存しない。
- AC-017:（原典 AS-10.1／US-10）Given 複数project tabs、When click/switcher/keyboardで切り替える、Then active marker、workspace visibility、入力routingを次のpaintまでに変更し、30 sampleのp95を50ms未満にする。（廃止、2026-12-27 に明記：アプリの中のプロジェクトのタブと、その切り替えは無い。1 つのページは、URL の示す 1 つのプロジェクトだけを出す。本仕様 FR-037・FR-041、specs/core/project-per-browser-tab.md FR-005・FR-016）
- AC-018:（原典 AS-10.2／US-10）Given grouped Agent windows、When Agent/window tabを選ぶ、Then stable xterm DOMを維持したままactive/aria-current/visibility/input targetを次のpaintまでに変更し、hidden output revealとPTY fit契約を維持する。
- AC-019:（原典 AS-10.3／US-10）Given canvas click/cycle/Windows list/minimap、When windowを選ぶ、Then local focus、z-order、入力routing、必要なcamera repositionを次のpaintまでに確定し、switchingに180ms固定animationを使わない。remote stateは別viewerのcameraを動かさない。（一部置き換え、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。canvas click、Windows list、minimap、z-order、camera は当てはまらない。選んだものへの focus と入力の届け先を次の paint までに確定すること、固定 180ms の動きを使わないことは有効。削除せず明記して残す）
- AC-020:（原典 AS-10.4／US-10）Given 別clientのworkspace update、cross-project Windows selection、hidden grouped member、When stateをapply/selectする、Then viewer-local focus/inputを奪わず、targetを可視化してlocal-first activateし、fixed 180ms tweenと全window max-z scanを使わない。
- AC-021:（原典 AS-11.1／US-11）Given A→B→Aのrapid switchと遅延result/full state、When 順序が入れ替わって到着する、Then stale revisionはauthoritative baseを巻き戻さず、pending reducersをinteraction順に再適用して最新local intentを保つ。
- AC-022:（原典 AS-11.2／US-11）Given 複数client、target removal/reject、disconnect/reconnect、When navigation resultsが到着する、Then 各clientはcamera localityを保ち、accepted canonical deltaへ収束し、reject/target missingでは該当pendingだけを解消し、reconnectではpendingを破棄してfresh FrontendReadyを正本化する。（一部置き換え、2026-12-27 に明記：画面は決まった配置なので、camera は当てはまらない。ほかの閲覧者の操作で、自分の見ている場所を動かさないことは有効。本仕様 FR-042、設計正本 #7007（docs/design/issue-7007/spec-coverage.md 第4部））
- AC-023:（原典 AS-11.3／US-11）Given backend restart/reconnect、legacy unversioned state、newer authoritative target removal、duplicate/late result、When pending navigationをreconcileする、Then connection epochでrevision/pendingをresetし、offline intentを再送せず、matching pendingのないresultをapplyしない。
- AC-024:（原典 AS-12.1／US-12）Given 10+ windowsと複数worktrees、When FrontendReadyまたはnavigation handlerを実行する、Then 同期区間でrepo subprocess、全process scan、unbounded pane snapshotを実行せず、対象backend handlerはcontrolled runで30ms未満かつslow warning 0件となる。
- AC-025:（原典 AS-12.2／US-12）Given background hydration/projectionが進行中、When 同じclientの新generation、tab switch、window close/reopenが起きる、Then 古いcompletionをdropし、新しいinstance/tabへ適用しない。
- AC-026:（原典 AS-12.3／US-12）Given 64 Work items whose agent references resolve to Session ledger entries with conversation history, missing worktree paths, and recorded branches, When Active Work projection, FrontendReady hydration, or a project-switch follow-up renders Session resume controls, Then the synchronous projection interval performs zero repository subprocesses and zero per-Session repository discovery calls.
- AC-027:（原典 AS-12.4／US-12）Given repository activity is not cached, When Session history is rendered, Then resume availability is conservatively unavailable without probing the repository. Given a fresh repository activity snapshot containing the Session worktree or its local/remote branch, When the projection is rebroadcast, Then the same structurally resumable conversation becomes available.
- AC-028:（原典 AS-12.5／US-12）Given a repository activity scan is in flight, When a force refresh arrives, Then that refresh is remembered as a newer required generation; the old completion may update only its own generation and a replacement scan runs to convergence without dropping the force request.
- AC-029:（原典 AS-12.6／US-12）Given a fresh repository snapshot exists, When launch materialization creates or changes a branch/worktree topology, Then the snapshot is invalidated and a forced refresh runs even inside the 10-second freshness window.
- AC-030:（原典 AS-12.7／US-12）Given FrontendReady hydration captured an earlier tab/window topology, When topology changes before completion, Then the stale completion is discarded and current-topology hydration is rescheduled so the client converges without another reconnect.
- AC-031:（原典 AS-12.8／US-12）Given a background Knowledge related-Work load captured repository generation N, When cleanup invalidates repository-derived state before it completes, Then generation-N output cannot dispatch or refill the cache; a current-generation refresh provides the eventual projection.
- AC-032:（原典 AS-12.9／US-12）Given a repository scan completes for an inactive project, Then it updates only that project cache and does not rebroadcast the unrelated active tab. Activating the project later consumes the cached result.
- AC-033:（原典 AS-12.10／US-12）Given a browser WebSocket disconnects while hydration is pending, Then all per-client hydration generation/task bookkeeping is removed, late completions are ignored, and repeated connect/disconnect cycles do not grow runtime state.
- AC-034:（原典 AS-12.11／US-12）Given 64 or more Workspace rows with materialized worktree paths, when Active Work projection is rendered or rebroadcast by PR-title, Board, FrontendReady, project-switch, or merge-scan completion, then the event-loop interval executes zero `git status`, zero `git rev-parse --show-toplevel`, and zero per-Workspace repository probes. A missing dirty-worktree cache is fail-closed for PR-derived merged/cleanup eligibility until the background scan completes.
- AC-035:（原典 AS-12.12／US-12）Given 64 or more Workspace rows and repeated FrontendReady/Board/PR-title rebroadcasts, when Active Work projection compares recorded/session worktree identities and applies live-process cleanup protection, then the event-loop interval performs zero filesystem canonicalization and zero all-OS-process enumeration. Lexically equivalent absolute paths still collapse to one Work, and missing liveness evidence remains fail-closed for cleanup until the background scan completes. A controlled real-WebSocket FrontendReady does not emit a `gwt.frontend.timing` slow warning.
- AC-036:（原典 AS-12.13／US-12）Given hundreds of historical Work branches and worktrees, when Work ingest completes, then background cleanup classification runs squash-aware history and dirty-worktree Git probes only for the project-root/current Workspace target. Every unscanned local worktree remains fail-closed for cleanup, one-pass process-liveness evidence is still published, and exact destructive action-time validation remains authoritative.
- AC-037:（原典 AS-12.14／US-12）Given thousands of globally ordered Work events, when shared sources are rebuilt or incrementally refolded, then derived progress summaries and per-item/projection ordering are finalized once at the batch boundary rather than after every event. Public single-event writes still expose fully refreshed/sorted state immediately, and the resulting persisted projection is byte-semantically equivalent for Work fields and event order.
- AC-038:（原典 AS-12.15／US-12）Given 多数の origin ref が共通の events blob を参照し、ローカル worktree log も含む初回 projection rebuild、When shared Work events を収集する、Then 各 unique raw content は一度だけ typed decode され、source container は decode 後に欠損 event へ補完され、同じ内容の source ごとの JSON 再書き換えを行わない。既存の duplicate provenance、lenient malformed/opaque handling、fingerprint、transaction-lock reread semantics は維持する。
- AC-039:（原典 AS-13.1／US-13）Given initial loadのdetail #7をhold中、When #42を選択してdetail #42を先に受信し、その後旧load detail #7/errorが届く、Then selection/detailは#42のままで、旧応答はcurrent loading/errorを変更しない。
- AC-040:（原典 AS-13.2／US-13）Given A→B→A rapid selectionとsearch/refresh、When responseが任意順で届く、Then current generationだけがselection/detail/error/loadingを確定し、entry cache補完は新しいlocal intentを巻き戻さない。
- AC-041:（原典 AS-13.3／US-13）Given request IDを返さないlegacy backend、When current selected numberとresponse detail numberが一致する、Then 安全にapplyする。一致しないかnewer numbered requestがpendingならcache dataだけを受理し、selection/detailを変更しない。
- AC-042:（原典 AS-14.1／US-14）Given real E5 NumPy query vectorとhealthy 2-scope index、When `search-multi`を実行する、Then native floatへ正規化して1 query encodeで結果を返し、`corrupt`/repair waitへ入らない。
- AC-043:（原典 AS-14.2／US-14）Given search AをholdしてqueryをA→B→Cへ変更する、When Aが完了する、Then backend sendはA/Cだけで同時in-flightは1、late A/BはCのresult/lifecycleを変更しない。
- AC-044:（原典 AS-14.3／US-14）Given healthy store上のquery/runtime failure、When 検索する、Then bounded typed errorを即時返し、実healthがmissing/corruptの場合だけ既存repair contractへ入る。
- AC-045:（原典 AS-15.1／US-15）Given 4MB以上のlocal Board active segmentとmigration済みproject、When UserPromptSubmitを30回実行する、Then handler p95 100ms未満、CLI wall p95 150ms未満で、provider/history readはturnごとに最大1、legacy Git discoveryは0になる。（一部置き換え、2026-12-27 に明記：4 MB の控えがある時のフックの処理の上限は、p95 で 250 ミリ秒とする。履歴の読み取りを 1 回の指示に 1 回までにすることは有効。specs/skills/managed-hooks-v2.md FR-270（#3745））
- AC-046:（原典 AS-15.2／US-15）Given SessionStartまたは初回policy導入後にBoard差分が無い、When 100回promptを送る、Then Board policy additional contextは0 bytesで、title/progress/pending goalなど状態上必要なnudgeだけが残る。
- AC-047:（原典 AS-15.3／US-15）Given remote Boardまたはhook-liveが停止している、When promptを送る、Then 全体max 250ms以内でfail-openし、remote history最大1、Forward live event 0、RuntimeState live event最大1となる。
- AC-048:（原典 AS-15.4／US-15）Given UserPromptSubmitを実行する、When process/call traceを監査する、Then semantic search、Chroma/Python、GitHub API、index repair、repository-wide scanを開始しない。
- AC-049:（原典 AS-16.1／US-16）Given `GWT_DISABLE_BACKGROUND_INDEX=1`, when gwt starts, the active project changes, or an Agent launch succeeds, then no automatic bootstrap thread, semantic index runner, status sweep, or automatic repair is started for that request, and the request returns a typed disabled outcome immediately.
- AC-050:（原典 AS-16.2／US-16）Given the opt-out is enabled, when the user explicitly performs Project Index search, Settings.Index refresh, or manual rebuild, then those explicit paths remain unchanged and usable.
- AC-051:（原典 AS-16.3／US-16）Given the variable is unset or not exactly `1`, when an automatic trigger occurs, then the existing bootstrap, cooldown, status, and repair behavior is unchanged.
- AC-052:（原典 AS-16.4／US-16）Given `GWT_DISABLE_BACKGROUND_INDEX=1`, when GUI or managed-hook daemon front-door preparation runs, then managed assets and daemon start/reuse continue, but its direct synchronous project-index bootstrap is skipped before runtime setup, worktree enumeration, runner spawn, status sweep, or repair.
- AC-053:（原典 AS-17.1／US-17）Given a non-empty Issue or SPEC query and a typed transient semantic failure, when the search attempt completes, then no error banner, neutral degradation label, retry icon, or raw runner diagnostic is shown; locally filtered/cache-backed rows and the current detail remain usable; exactly one retry is scheduled at 5, 10, 20, then 30 seconds, followed by 30-second retries without a retry-count limit until recovery.
- AC-054:（原典 AS-17.2／US-17）Given an active retry window, when a retry succeeds, the query changes or clears, the knowledge kind changes, the window is destroyed, or the connection is lost, then the old timer and generation are invalidated. On reconnect, the same still-open window/query begins a new sequence at 5 seconds. Selecting a row does not cancel or reset the semantic retry window.
- AC-055:（原典 AS-17.3／US-17）Given a typed non-retryable semantic failure such as `SEARCH_FAILED`, when it completes, then semantic degradation remains invisible and no automatic retry is scheduled. Cache, detail, window, phase-write, and other non-semantic failures retain their existing visible error behavior.
- AC-056:（原典 AS-17.4／US-17）Given Issue or SPEC row B is clicked while detail A is visible, when the click handler runs, then the selected row and right pane number, title, state, labels, and Launch Agent action synchronously become B; A's body and related-work content are removed; the body shows the English text `Loading detail` until B's authoritative detail arrives. Re-selecting the already-authoritative row preserves its body while refreshing it.
- AC-057:（原典 AS-17.5／US-17）Given initial load A or an earlier A/B selection is still in flight, when the user selects B or performs A→B→A and responses arrive in reverse order, then only the response matching the latest selection generation may change selected identity, detail, detail-loading, or selection error. Search/list refresh responses may update their own row snapshot but cannot move the explicit selection.
- AC-058:（原典 AS-17.6／US-17）Given the Issue/SPEC window closes while a semantic attempt is in flight, when its result eventually arrives, then it is ignored and no retry is created. The interactive runner attempt has a hard 30-second deadline and its complete process tree is terminated and reaped by that deadline.
- AC-059:（原典 AS-17.7／US-17）Given semantic search is unavailable but an Issue/SPEC number, title, metadata, or label matches locally, when the user types the query, then local filtering is visible immediately and remains available across transient and non-retryable semantic failures.
- AC-060:（原典成功基準）大容量リポジトリで wizard open／project open／project switch の各 dispatch が `blocked the GUI event loop` warn を出さない（または閾値内）
- AC-061:（原典成功基準）`cargo test -p gwt-core -p gwt --all-features`、`cargo clippy --all-targets --all-features -- -D warnings`、`cargo fmt --check` が PASS する
- AC-062:（原典成功基準）ユーザー視覚検証で open/switch の固まりが解消されたことが confirmed される
- AC-063:（原典 2026-07-15 更新「受け入れシナリオ 9」、AS の ID なし）Given `claude.exe` が blocked-postinstall の unsafe Bun placeholder を指す、When Launch Wizard capability snapshot を初回取得する、Then SPEC-1924 の safe process plan を1回だけ解決・実行し、失敗時は conservative unsupported を cache して wizard open を継続する。再 open/render は再probeせず、OS dialogを表示しない。
- AC-064:（原典 Addendum US-5 成功基準追加）Launch 押下後、最初の materialization 操作が数秒かかっても wizard が進行中であることを表示し、同じ submit が複数回 backend に流れない。
- AC-065:（原典 2026-07-07 Addendum 成功基準追加）`CloseWindow`、`FrontendReady`、`LoadKnowledgeBridge`、`SelectProjectTab`、`OpenLaunchWizard` の実機 smoke で `frontend event handler blocked the GUI event loop` warn が再発しない。
- AC-066:（原典 2026-07-07 Addendum 成功基準追加）#2012 Phase 11 の trace で、入力遅延が PTY 到達遅延なのか visible echo 遅延なのかを分類できる。
- AC-067:（原典 2026-07-07 Addendum 成功基準追加）ユーザー視覚検証で、入力・閉じる・切り替え・ボタン操作の体感遅延が解消されたことを confirmed する。
- AC-068:（原典 2026-07-09 Addendum 成功基準追加）Launch 押下から端末入力可能までの間、GUI が応答し続け、gate 工程の進行が可視である。
- AC-069:（原典 2026-07-09 Addendum 成功基準追加）多 window 状態（10+）でも `CloseWindow` / `FrontendReady` / `SelectProjectTab` が `gwt.frontend.timing` warn を出さない。
- AC-070:（原典 2026-07-19 Addendum 成功基準追加）confirmからDOM removalまでが次のanimation frame以内。
- AC-071:（原典 2026-07-19 Addendum 成功基準追加）backend acceptanceのfirst eventが`window_closed`で、acceptance pathがfull `workspace_state` / heavy cleanupを構築しない。
- AC-072:（原典 2026-07-19 Addendum 成功基準追加）10+window controlled smokeのCloseWindow dispatchが30ms未満でslow warningを出さない。
- AC-073:（原典 2026-07-19 Addendum 成功基準追加）disconnected close、send throw、同一generation重複beginでtoken一致close requestがgenerationごとに最大1件になる。ACK消失→same-id reopen→古いrequest再送で新instanceが残る。
- AC-074:（原典 2026-07-19 Addendum 成功基準追加）stale state barrier、multi-client、inactive tab、reverse completion、tab switch/tab close、token-mismatched late terminal/launch/daemon eventの回帰testがPASSする。
- AC-075:（原典 2026-07-19 Addendum 成功基準追加）cleanup failureはwindowを復元せずexactly one sticky alertを出し、id / stage / `process_may_remain`を確認できる（id と stage は記録、`process_may_remain` は知らせの文。知らせは通知の一覧に窓の名前を付けて残り、原因はその詳細に出る。検証方法：`an_unconfirmed_close_is_told_once_and_a_finished_window_closes_quietly`、`a_window_that_left_something_behind_is_named`）。
- AC-076:（原典 2026-07-19 Addendum 成功基準追加）focused frontend/Rust、full relevant Rust/frontend suite、Playwright、fresh GUI User Verification ResultがPASSする。
- AC-077:（原典 2026-07-22 Addendum 成功基準）Terminal active inputからvisible echoまで30 sample p95 50ms未満、max 100ms未満。WebSocket receiveからPTY fast-path writeまでp95 30ms未満、通常path fallback率0。
- AC-078:（原典 2026-07-22 Addendum 成功基準）Project tab、grouped Agent/window tab、canvas switchingの最初の可視反応は次のpaint、30 sample p95 50ms未満。（読み替え、2026-12-25：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。「window tab」と「canvas switching」は、画面とセッションの切り替えと読む。時間の上限は変わらない）
- AC-079:（原典 2026-07-22 Addendum 成功基準）FrontendReady、SelectProjectTab、ActivateWindowTab、FocusWindowのcontrolled backend dispatchは各30ms未満で、gwt.frontend.timing slow warning 0件。
- AC-080:（原典 2026-07-22 Addendum 成功基準）50ms超browser long task 0件、100ms超requestAnimationFrame gap 0件。
- AC-081:（原典 2026-07-22 Addendum 成功基準）8 busy + active 9th、10+ windows、rapid switch、multi-client、reconnect、combined FrontendReady/projection loadを含むfocused/full/browser-check verificationとUser Verification Resultを各段階PRで確定する。
- AC-082:（原典 2026-07-24 Correction Stable Issue selection の Additional Success Criteria）held initial detail後のIssue click、A→B→A、late error、search/refresh、legacy responseのfocused testがPASS。
- AC-083:（原典 2026-07-24 Correction Stable Issue selection の Additional Success Criteria）real E5 2-scope batchが成功しfalse-corrupt/不要repair 0、healthy query failureはtyped immediate error。
- AC-084:（原典 2026-07-24 Correction Stable Issue selection の Additional Success Criteria）held search A中のA→B→CでsendはA/Cだけ、同時in-flight 1、visible result Cのみ。
- AC-085:（原典 2026-07-24 Correction Stable Issue selection の Additional Success Criteria）navigation reconnect/legacy/target removal/duplicate result/revision order/multi-client focus/cross-project targetを deterministic unitとsingle-worker Playwrightで検証する。（一部置き換え、2026-12-27 に明記：アプリの中のタブを切り替えて別のプロジェクトの窓を選ぶ形は無い。1 つのページは、URL の示す 1 つのプロジェクトだけを出す。つなぎ直しと、複数の画面を確かめることは有効。本仕様 FR-037、specs/core/project-per-browser-tab.md FR-005・FR-016）
- AC-086:（原典 2026-07-24 Correction Stable Issue selection の Additional Success Criteria）terminal echo、project/grouped/canvas、Issue selection、semantic search combined loadでlong task 0、100ms超rAF gap 0、user-facing selection/switch p95 50ms未満を記録する。
- AC-087:（原典 2026-07-24 Correction Stable Issue selection の Additional Success Criteria）fresh isolated GUIでユーザーがterminal input、tab switch、Issue list selection、semantic searchを確認し、`User Verification Result: confirmed`になるまでT-706/T-826/final gateを完了扱いにしない。
- AC-088:（原典 2026-07-24 Correction UserPromptSubmit の Additional Success Criteria）SPEC #3248 SC-206〜SC-210のdeterministic/profile evidenceが本branchの同一HEADでPASSする。
- AC-089:（原典 2026-07-24 Correction UserPromptSubmit の Additional Success Criteria）baseline平均約247msに対し、30-sample profileでhandler/CLI budgetを満たし、no-delta Board bytes 0を記録する。
- AC-090:（原典 2026-07-24 Correction UserPromptSubmit の Additional Success Criteria）terminal、project/grouped/canvas、Issue selection、semantic searchに加え、実agent prompt送信の体感確認をfresh User Verificationへ含める。
- AC-091:（原典 2026-07-24 Correction UserPromptSubmit の Additional Success Criteria）User Verification ResultがconfirmedになるまでT-706/T-826/T-835/UserPromptSubmit final gateを完了扱いにしない。
- AC-092:（原典 2026-07-26 Correction の Additional success criteria）The agent/Session-ledger 64 Work fixture records zero synchronous Git invocations for Active Work projection and its FrontendReady/project-switch consumers.
- AC-093:（原典 2026-07-26 Correction の Additional success criteria）A production-equivalent fresh Host reaches the preselected project without an Open Project stall, with no `gwt.frontend.timing` slow warning for FrontendReady in the controlled run.
- AC-094:（原典 2026-07-26 Correction の Additional success criteria）Existing cleanup, merged, remote-only, navigation, and structurally invalid conversation behavior remains unchanged.
- AC-095:（原典 2026-07-28 Emergency opt-out の Additional success criteria）A deterministic Rust test proves the disabled automatic path invokes neither bootstrap nor status probe and returns `SkippedDisabled`.
- AC-096:（原典 2026-07-28 Emergency opt-out の Additional success criteria）Existing automatic-bootstrap and explicit full-status/rebuild tests remain green with the opt-out absent.
- AC-097:（原典 2026-07-28 Emergency opt-out の Additional success criteria）An isolated current-checkout Host launched with `GWT_DISABLE_BACKGROUND_INDEX=1` reaches HTTP 200 and produces zero `gwt-index-bootstrap` / `chroma_index_runner` starts during startup and project refresh observation.
- AC-098:（原典 2026-07-28 startup bypass correction の Additional success criterion）a fresh isolated Host with the opt-out must publish an HTTP-200 URL without any `project index runtime ensured for bootstrap` log entry, automatic worktree index enumeration, `gwt-index-bootstrap` thread, or `chroma_index_runner` process.
- AC-099:（原典 2026-07-28 Process-free dirty-worktree projection の Additional success criteria）A deterministic many-Workspace test records zero synchronous Git/process calls while preserving dirty branch blocking, clean merged/PR classification, cleanup readiness, live-agent/live-process safety, and cache-miss fail-closed behavior.
- AC-100:（原典 2026-07-28 Process-free dirty-worktree projection の Additional success criteria）The opt-out isolated Host reaches HTTP 200 and remains idle without projection-triggered Git spawn storms; startup/project refresh observation records zero automatic index runners and zero projection-time `git status`/`show-toplevel` calls.
- AC-101:（原典 2026-07-28 Process-free path identity and liveness projection の Additional success criteria）A deterministic missing-path equivalence regression passes without requiring either path to exist.
- AC-102:（原典 2026-07-28 Process-free path identity and liveness projection の Additional success criteria）A many-Workspace regression records zero projection filesystem/process probes while preserving live-agent, live-process, dirty, merged, and cache-miss cleanup protection.
- AC-103:（原典 2026-07-28 Process-free path identity and liveness projection の Additional success criteria）A replacement isolated Host reaches HTTP 200 with automatic index runners absent, becomes idle, passes real-WebSocket smoke, and records no FrontendReady slow warning or projection-time Git/filesystem/process scan.
- AC-104:（原典 2026-07-28 Bounded post-ingest repository classification の Additional success criterion）A fresh isolated Host with approximately 100 historical worktrees records no delayed repository-wide cherry/diff/plain-status fan-out after its one-batch Work ingest, starts no automatic semantic runner under the opt-out, and converges to idle CPU.
- AC-105:（原典 2026-07-28 Linear-time Work-event derived summaries の Additional success criterion）A deterministic large-history regression records one derived-summary synthesis per affected Work at the fold boundary instead of one per event, and a fresh isolated Host reduces first Work projection rebuild from about 29 seconds of full-core CPU to a short bounded interval before converging idle.
- AC-106:（原典 2026-08-03 Correction の Additional success criteria）Deterministic frontend fake-timer tests cover Issue and SPEC retry sequences through multiple 30-second cycles, single-flight behavior, success/reset, query clear/change, kind change, destroy, disconnect/reconnect, row selection independence, invisible non-retryable failure, and visible non-semantic errors.
- AC-107:（原典 2026-08-03 Correction の Additional success criteria）Deterministic race tests cover B immediate preview, A→B and A→B→A reverse completion order, load/search/refresh interference, and guarded legacy request-ID-less detail.
- AC-108:（原典 2026-08-03 Correction の Additional success criteria）Rust contract tests cover canonical target mapping, local exact fallback on every semantic outcome, repair queuing with non-blocking search, typed retry metadata, structured-diagnostic precedence, 30-second deadline, and process-tree cleanup.
- AC-109:（原典 2026-08-03 Correction の Additional success criteria）Browser verification measures click-to-selection-preview p95 below 50 ms for both Issue and SPEC while detail delivery is deliberately delayed; no frame may show row B paired with detail identity/body A.
- AC-110:（原典 2026-08-03 Correction の Additional success criteria）Existing PR Knowledge Bridge behavior is unchanged and is out of scope for this correction.（廃止、2026-12-27 に明記：gwt の画面で PR の一覧と詳細を見る機能は無い。PR は、Issue と仕様に付いた GitHub へのリンクから見る。specs/gui/file-tree-console-surface-removal.md FR-009（#4174））
- AC-111:（2026-12-25）始めた直後に画面を開き直しても、その窓の段階と始めた時刻が分かり、担当が動き出すと一覧から消える。
- AC-112:（2026-12-25）始められなかった単発の作業は、止まった段階と理由が一覧に出る。
- AC-113:（2026-12-25）Docker を使わない起動には、Docker の段階が出ない。
- AC-114: 再試行できない失敗の後の検索の答えには `semantic_unavailable` だけが、待てば戻る失敗の後の答えには `semantic_retry` だけが付き、うまくいった検索にはどちらも付かない。失敗の中身は答えに出ない（検証方法：Rust unit）（FR-110）

## 非機能要件

- NF-001: open/switch の dispatch は 30ms 以上のメインイベントループブロックを出してはならない（`gwt.frontend.timing` で回帰検知する）
- NF-002: 応答性改善は既存挙動（capability 判定・ウィザード内容・プロジェクトオープン結果）と等価でなければならない
- NF-003: trace/log は terminal content・credential・secret を含んではならない

## 依存仕様

- #3287（非同期 project-open API の consumer。独自の同期 fallback や第 2 の project identity を実装しない）
- #4816／#4846（native project picker の execution owner）
- #1939（index/search の owner）、#2359（Work projection の owner）、#1921（Resume の owner）、#3393／#3248（hook/gate performance の owner）
- #2012（terminal wire contract と policy catalog）
- いずれも本ファイルの depends_on には含めない（所有分担の記録として本節に留める）

## 設計

現行 scope の設計（2026-08-07 Baseline）: completion は `ProjectKey`／project generation／request identity に束縛し、tab 切替、重複 open、cancel、migration、project close 後の stale completion を commit しない。project identity の前提は Issue #3466 と整合させる。

Edge Cases（原典）: `claude` executable が無い、または `claude --version` が失敗する場合は ultracode unsupported として保守的に扱い、wizard open 自体は止めない。`CLAUDE_CODE_DISABLE_WORKFLOWS` 等で workflows が無効化されている場合、capability cache は workflows disabled を反映する。Open Project の picker cancel は既存通りイベントを返さない。選択済み project が既に open 済みの場合は既存 tab を active にするだけで重い restore を重複実行しない。migration pending project では既存の migration modal／recovery event を維持する。Browser debug verification では Open Project native dialog が process をブロックし得るため、検証時は事前に対象 project を開いた fresh URL を使う。

2026-07-19 Addendum の追加 Edge Cases（原典）:

- confirm後、送信前にsocketが閉じてもlocal removalとtombstoneを維持し、generic queueへ二重登録しない。reconnectではhydration前に再送しない。
- all-tab authoritative stateにwindowが無いhousekeeping closeはrequestを送らない。mixed-versionでwindowはあるがtokenだけ無い場合はlegacy requestをopen socketへ一度送るがqueue/retryしない。
- backendが既に対象instanceを削除済みなら`already_absent` ackだけを返し、cleanup/session persistenceを重複開始しない。
- ACK消失後に同じstring idが再利用されても、古いrequestは`superseded`で解決し、新tokenのwindowを閉じない。
- rAF queueで`workspace_state(old) → window_closed → workspace_state(new/reopen)`が同一flushに入ってもbarrier順序を維持する。
- close対象がinactive tabにあっても全tab lookupとcaptured project contextで正しく処理する。
- cleanup前後にactive tabが変わってもIssue Monitorを別projectへrequeueしない。
- 2件以上のcloseが同一projectで競合してもlatest epochだけがUI follow-upを更新し、各operationのprocess/session failureは失わない。
- completion前にtabが閉じられた、または同じidのwindowが再作成された場合、古いoperation idは新しいwindowを停止・削除・復元しない。
- `PersistDispatcher`によるworkspace snapshot書込は既存latest-wins async contractを維持する。CloseWindow testはenqueueされたsnapshotに対象idが無いことを検証し、dispatcher disk errorは既存structured warning contractに従う。
- page reloadはtombstoneを失うためbackend authoritative stateへfail-openする。通常reconnectはFR-021/032で自己修復する。

2026-07-26 Correction の Additional edge cases（原典）:

- A structurally invalid conversation handle remains non-resumable even when its worktree or branch is present in the snapshot.
- A detached but materialized worktree is resumable by exact conversation when its identity is present in the snapshot.
- Local and `origin/` branch spellings normalize to the same branch identity. Empty branch names never become resumable through the branch set.
- Repository scan failure removes availability rather than retaining an unverified positive result beyond snapshot freshness.

Issue #4816 の picker 契約（2026-10-01）: Picker requests は client identity を持ち、120 秒以内にちょうど 1 つの selected/cancelled/error terminal reply を返す。pending 中の重複 request は別の dialog を開かない。後続 picker の cancel は、既に prepared／in-flight な project open を保持する。#4846 は同じ契約を全 OS に展開し、macOS では parentless NSOpenPanel completion を使う。

## 変更履歴

- 2026-12-04: Issue #3170 から転記（version 1, revision 1）
- v2 r1（2026-12-08、#8149）：受け入れ基準 AC-006〜AC-059 を原典（Issue #3170 のコメント 5946767761＋5946767980）から転記し直した。v1 の文面は、番号と件数は同じだが内容が原典と異なっていた（AC-012〜AC-052 は Addendum の題名から書いた一般的な文で、付記した原典 AS 番号の指す先が実際の原典とずれていた。AC-006〜AC-011・AC-053〜AC-059 は番号は合っていたがファミリー単位の一般的な文だった）。機能要件と AC-001〜AC-005・AC-060〜AC-062 は変えていない。
- v3 r1（2026-12-08、#8149）：機能要件 FR-001〜FR-079・FR-096〜FR-103 の 87 件を原典（Issue #3170 のコメント 5946767761＋5946767980）の定義の全文に戻した。v2 までの文面は、番号は同じだが原典の要約で、数値・識別子・後続の文が落ちていた（例：FR-048 の「50ms/30ms SLA」が「SLA」、FR-030 の outcome 別の policy と failure event のフィールド）。原典で折り返された 9 件は 1 行につないだ。受け入れ基準とほかの節は変えていない。
- v4 r1（2026-12-08、#8149）：受け入れ基準 AC-001〜AC-005 の 5 件を原典（Issue #3170 のコメント 5946767761 の AS-1〜AS-5）の全文に差し替えた。v3 までの文面は原典の要約で、Given／When の条件と一部の語句が落ちていた（AC-005 は AS-5 ではなく FR-006〜FR-008 をまとめた文だった）。追加はない。機能要件、AC-006 以降、ほかの節は変えていない。（追加 0 件、差し替え 5 件）
- v5 r1（2026-12-08、#8149）：原典（Issue #3170 のコメント 5946767761＋5946767980）にあって本ファイルに無かった ID なしの規範箇条を、原典の文面のまま足した。受け入れ基準 AC-063〜AC-110 の 48 件（2026-07-15 更新の「受け入れシナリオ 9」1 件、Addendum／Correction 15 節の成功基準 47 件）、機能要件 FR-104・FR-105 の 2 件（2026-10-01 の Issue #4816 節、2026-10-02 の Issue #4846 節）。設計節に 2026-07-19 Addendum の追加 Edge Cases 11 件、2026-07-26 Correction の Additional edge cases 4 件、本文 Edge Cases の Browser debug verification の 1 文を足した。既存の ID の行は変えていない。（追加 50 件、差し替え 0 件）
- v6 r1（2026-12-10、#8149）：設計正本 #7007 で廃止・不採用と決まった機能に関わる要件 1 行に「廃止済み」と明記した（行の全体ではなく、当該の機能に関わる部分が対象）（オーナー裁定 2026-12-10「削除も履歴への分離もせず、廃止済みと明記して仕様に残す」）。対象：FR-037。文面は変えていない。
- v7 r1（2026-12-10、#8149）：設計正本 #7007 で廃止・不採用と決まった機能に関わる要件 1 行に「廃止済み」と明記した（行の全体ではなく、当該の機能に関わる部分が対象）（オーナー裁定 2026-12-10「削除も履歴への分離もせず、廃止済みと明記して仕様に残す」）。対象：FR-041。文面は変えていない。
- v8 r1（2026-12-25、#3170）：始めてから動き出すまでの段階の知らせ方（FR-106〜FR-109、AC-111〜AC-113）を足した。FR-006〜FR-008、AC-068、`docker-devcontainer-ui` の FR-001・FR-014、`launch-wizard` の FR-091〜FR-093 を、いまの作り（窓の一覧と `launch_progress`）で満たすための具体化である。任された範囲での決定であり、後から変えられる。
- v9 r1（2026-12-25、#7007）：意味変更。キャンバスの視点と窓の切り替えを定めた FR-042・AC-019・AC-078 に、廃止された部分を明記した。元の文面は変えていない。
- v10 r1（2026-12-25、#7007）：意味変更。待っても戻らない失敗を画面へ伝える FR-110 と AC-114 を足し、FR-100 に補足を付けた。意味の検索が壊れていても「0 件」と同じに見えていたため。
- v11 r1（2026-12-27、#8153）：意味変更。AS-6.1c の、切れている間に閉じる操作の再送をやめ、その場で断って知らせることにした。AS-6.1d、AC-075 に、閉じた後の後片付けの失敗を知らせる文と、知らせない時を書いた。
- v11 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 5 件に、廃止または一部置き換えの印を付けた（AC-017、AC-022、AC-045、AC-085、AC-110）。文面は変えていない。
