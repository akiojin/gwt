---
id: launch-flow-responsiveness
title: Launch フロー open/switch のメインスレッドブロック解消
area: core
version: 2
revision: 1
status: current
depends_on: []
issues:
  - 3170
supersedes_issues:
  - 3170
---

# Launch フロー open/switch のメインスレッドブロック解消

> 転記注記: 原典は Issue #3170 のコメント格納型 SPEC（2026-10-02 再投稿の 2 分割コメント、コメント ID issuecomment-5946767761／5946767980。本文＋多数の Addendum／Correction を内包）。原典の FR-001〜FR-079・FR-096〜FR-103 を転記し（FR-080〜FR-095 は原典に定義が存在しない番号欠落）、受け入れシナリオは原典の AS 番号順に 1 件ずつ対応づけた：AS-1〜AS-5 → AC-001〜AC-005、AS-6.1〜AS-6.4 → AC-006〜AC-009、AS-7.1・AS-7.2 → AC-010・AC-011、AS-8.1・AS-8.2 → AC-012・AC-013、AS-9.1〜AS-9.3 → AC-014〜AC-016、AS-10.1〜AS-10.4 → AC-017〜AC-020、AS-11.1〜AS-11.3 → AC-021〜AC-023、AS-12.1〜AS-12.15 → AC-024〜AC-038、AS-13.1〜AS-13.3 → AC-039〜AC-041、AS-14.1〜AS-14.3 → AC-042〜AC-044、AS-15.1〜AS-15.4 → AC-045〜AC-048、AS-16.1〜AS-16.4 → AC-049〜AC-052、AS-17.1〜AS-17.7 → AC-053〜AC-059。AC-006〜AC-059 は原典の文面のまま転記した（原典が英語のものは英語のまま。原典で複数行に折り返された文は 1 行につないだ）。2026-07-19 Addendum の AS-6.1a〜AS-6.1i（AS-6.1 の細分 9 件）は AC-006 の下に原典の ID つきで並べた。2026-07-15 更新（#3290 Safe Claude Capability Probe）の「受け入れシナリオ 9」は原典で AS の ID を持たず、受け入れ基準には対応づけていない（FR-017・FR-018 が同じ主題を持つ）。原典の受け入れシナリオはチェック欄を持たない。成功基準は AC-060〜AC-062 へ対応付けた（対応表は specs/MIGRATION.md）。**状態注記**: 2026-08-07 Current Baseline により、過去の index、Work projection、semantic search、hook latency、terminal／resume の各補正は delivery evidence であり active backlog ではない。現行 scope は `OpenProjectDialog`、`open_project_path_events`、`SelectProjectTab` に残る同期処理を bounded asynchronous な prepare → generation-checked commit に分離することのみであり、native project picker の完了形は #4816（2026-10-01）／#4846（2026-10-02）が execution owner として確定した。index/search は #1939、Work projection は #2359、Resume は #1921、hook/gate performance は #3393／#3248 が owner であり本 SPEC に再吸収しない。Issue は完了として close された。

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

- FR-001: `claude_ultracode_supported()`／`claude_workflows_enabled()` 等のセッション内で安定な capability probe を、ウィザード open ごとに再計算（`claude --version` subprocess spawn）せず、初回計算後にキャッシュ再利用する
- FR-002: ウィザード open ハンドラの同期処理から subprocess／重い git をメインスレッド外へ出すか、即時に空ウィザードを表示し非同期 hydrate する
- FR-003: プロジェクト open/switch の同期 repo-scaling 処理をメインスレッドから外す、もしくはネイティブピッカーをメインスレッド外で実行する（現行 scope では bounded asynchronous prepare → generation-checked commit への分離として確定）
- FR-004: 上記変更後も既存挙動（capability 判定結果、ウィザード内容、プロジェクトオープン結果）が等価であること
- FR-005: dispatch 計時 instrumentation（`gwt.frontend.timing`）を維持し、回帰検知に使えること

### Addendum: US-5 Launch submit materialization feedback

- FR-006: `LaunchWizardAction::Submit` が Start Work materialization に入る場合、git fetch／push／worktree add より前にユーザー可視の pending state を返す
- FR-007: materialization pending 中は primary action を disabled にし、重複 submit が追加の launch/materialization を開始しない
- FR-008: materialization 成功時は既存通り agent window を作成・focus し、失敗時は既存 Launch Wizard error surface に具体的な失敗を表示する

### 2026-07-07 Addendum: Global frontend hot path responsiveness

- FR-009: `CloseWindow` は visible workspace state mutation を先に完了し、runtime stop／PTY kill／reader-status thread join／paused-work marker／issue-monitor follow-up を event loop blocking から外す
- FR-010: `FrontendReady` は client-only bootstrap として必要最小限の authoritative state を返し、repo-scale／pane-scale work を同期 hot path で無制限に実行しない
- FR-011: Knowledge Bridge load は cache read と refresh/augment を分離し、refresh・sessions scan・work items synthesis・issue branch link augmentation を background completion event へ寄せる
- FR-012: `gwt.frontend.timing` instrumentation は `CloseWindow`／`FrontendReady`／`LoadKnowledgeBridge`／`SelectProjectTab`／`OpenLaunchWizard` を含む hot path regression gate として維持する
- FR-013: Terminal input の症状は #2012 Phase 11 の PTY-arrival vs visible-echo trace と接続し、本 SPEC の event-loop blocking 解消だけで完了扱いにしない

### 2026-07-09 Addendum: Launch-to-input latency と window-count scaling

- FR-014: Launch pipeline のうち PTY readiness を gate する工程を明示し、gate 必然でない工程を PTY spawn の後段または並列へ移す。US-5 pending 表示は維持する
- FR-015: `FrontendReady` の terminal snapshot 生成・`app_state_view` 構築・broadcast を window 数に対して bounded にする（#2012 wire contract は維持）
- FR-016: window 数スケーリングの回帰を検知できるテスト（多 window fixture での dispatch 時間または呼び出し回数の budget assertion）を追加する

### 2026-07-15 更新: #3290 Safe Claude Capability Probe

- FR-017: initial Claude capability probe は #1924 の process plan/executor を使用し、direct `hidden_command` または raw command construction を禁止する
- FR-018: resolution、nonzero exit、version parse の失敗は session-cached conservative unsupported に写像し、wizard open を継続する

### 2026-07-19 Addendum（hardening）: CloseWindow の可視応答・authoritative delta・cleanup 分離

- FR-019: frontend は confirm 後、current `workspace_state.window_instances[id]` を capture して `PendingCloseController.begin(id, instance_token)` を呼び、全 tab の render input からその instance を除外し、既存 window teardown を再利用する
- FR-020: `PendingCloseTombstone` は process memory だけに置き、`request_id`、`id`、`instance_token`、`last_sent_generation` を持つ。page reload では復元しない
- FR-021: CloseWindow delivery は PendingCloseController が専有する。socket open 時は `frontend_ready` → 最初の authoritative `workspace_state` で reconcile → token 一致 pending close の直接再送 → generic pending messages の順とし、generic queue は `close_window` を拒否する
- FR-022: `socket-receive-dispatcher.js` は `window_closed` を ordering barrier として扱い、state/event を barrier 越しに並べ替えない
- FR-023: backend acceptance path は combined id と current `instance_token` の一致を先に検証し、workspace、runtime registry、PTY writer registry、active session ownership、window tracking を in-memory で detach する。full `workspace_state` を構築せず `BackendEvent::WindowClosed` を broadcast する
- FR-024: 対象 instance が既に無い場合は `already_absent`、同じ id の current token が異なる場合は `superseded` を返す。どちらも状態を変更せず新しい cleanup job を開始しない
- FR-025: `WindowCloseCleanupJob` は monotonic `operation_id`、window address、project epoch、detached runtime handles 等を所有し、`BlockingTaskSpawner` 上で実行する。worker は `&mut AppRuntime` や main-thread cache を参照しない
- FR-026: PTY termination は最大 2 attempt、reader/status thread completion wait は job 全体で最大 1,000ms とする。timeout 後の join handle は detach し main event loop を待たせない
- FR-027: session stop は main thread の in-memory 更新と、worker の session TOML、Paused Work、Workspace projection、ephemeral intake git/worktree cleanup を分離する
- FR-028: projection／Issue Monitor follow-up は closed window から capture した `tab_id`／`project_root` を使い、`active_project_root()` を参照しない
- FR-029: main runtime は `operation_id` を in-flight map から一度だけ consume する。stale completion の projection／Issue Monitor result は UI apply せず structured log のみとする
- FR-030: `BackendEvent::WindowClosed` と cleanup failure event は #2012 policy catalog へ登録する。failure event は job ごとに高々 1 件とする
- FR-031: `WindowRuntime`、PTY output/status threads、launch output、snapshot repair は creation 時の `instance_token` を capture し、closed/replaced token の出力を drop して runtime/window map を再作成しない
- FR-032: `WindowCanvasState` は各 window creation/restore で UUID `instance_token` を runtime-only map へ割り当て、close で破棄する。token は永続化しない
- FR-033: persisted workspace/session/Work schema は変更しない。CloseWindow の optional fields と新 event/view は additive とする
- FR-034: 30ms acceptance は通常 unit test の厳密 wall-clock assert だけで判定しない。実時間 SLA は controlled smoke と `gwt.frontend.timing` log で判定する

### 2026-07-22 Addendum: Terminal input/visible echo と全 switching surface の即時応答

- FR-035: TerminalInput/TerminalOutput public wire shape を維持し、input/echo stage tracing は content-free な情報だけを記録する
- FR-036: terminal output batcher は round-robin cursor を持ち、input 直後の対象 window へ one-shot priority を与える。priority は恒久化せず全 pending window へ bounded fairness を保証する
- FR-037: SelectProjectTab、ActivateWindowTab、cross-project FocusWindow request へ optional interaction_id を追加し、legacy ID なし request を受理する
- FR-038: workspace_state へ process-lifetime monotonic navigation revision を追加し、persisted migration を要求しない
- FR-039: initiating client へ interaction_id、revision、scope、outcome、canonical delta を持つ navigation_result を targeted・PreserveOrder・non-coalesced で返す
- FR-040: frontend は authoritative base と ordered pending reducers を分離し、stale revision を無視する
- FR-041: project tab と grouped Agent/window tab の render/input activation は local-first とし、backend persistence 等を可視切替の前提にしない
- FR-042: canvas focus/camera は per-viewer local を維持する。switching 経路の固定 180ms tween を除く
- FR-043: navigation backend は in-memory authoritative mutation と navigation_result を先行し、disk persistence 等を queued/background follow-up へ分離する
- FR-044: RepoActivitySnapshot refresh は single-flight、同一 worktree 当たり refresh ごとに最大 1 status、集約取得、concurrency 2 以下、10 秒 cache を基本契約とし、projection hot path を process-free にする
- FR-045: FrontendReady は lightweight client bootstrap を先に返し、補完を client generation 付き background follow-up にする。古い generation の completion は drop する
- FR-046: legacy frontend/backend 組合せでは既存 full workspace state 経路を維持し、additive fields/events の欠落を protocol error にしない
- FR-047: trace/log/test artifact は terminal content、credential、environment secret を保存せず、timing・stage・opaque identifier だけを保持する
- FR-048: deterministic unit tests は manual scheduler/barrier/call count を主判定とし、SLA は single-worker controlled Playwright と fresh live smoke で検証する

### 2026-07-24 Correction: Stable Issue selection and bounded semantic search

- FR-049: Issue list click は `selectedNumber` と visible row/detail loading を local-first に更新してから後続処理を行う（選択の巻き戻しを防ぐ）
- FR-050: numbered detail/error は対応する current generation だけが selection/detail/loading/error を更新できる
- FR-051: `SelectKnowledgeBridgeEntry` は cache-backed detail 取得を background で行い、selection ごとに full list 再構築を行わない
- FR-052: request ID なし legacy detail は response number が current selected number と一致し、newer な選択に劣後しない場合だけ適用する
- FR-053: #1939 FR-399/FR-400 を bundled-required とし、precomputed query vector の native 境界を使う
- FR-054: Project Index surface は latest-only semantic search を持ち、in-flight 最大 1、queued 最新 1 とする
- FR-055: navigation controller は connection epoch ごとに revision capability を reset し、reconnect 時に整合させる
- FR-056: workspace coalescing は revision-aware とし、same segment の newer state を late stale state で上書きしない
- FR-057: remote workspace apply は有効な viewer-local focus/input target を維持する
- FR-058: #3248 P1-H を本 performance delivery の bundled-required slice として実装する

### 2026-07-24 Correction: UserPromptSubmit Latency Integration

- FR-059: UserPromptSubmit は Board diff と recent own status を single-pass で取得し、migration 済み local read で legacy Git discovery を行わない
- FR-060: SessionStart／初回 policy 導入後の no-delta turn は Board policy を再注入しない。Action-Critical Nudge は独立して既存契約を維持する
- FR-061: remote Board と hook-live は aggregate budget 内で fail-open し、UserPromptSubmit は consumer の無い Forward live event を送らない
- FR-062: UserPromptSubmit diagnostics は total duration、additional-context bytes、read/load counts を content-free に記録する
- FR-063: UserPromptSubmit hot path へ semantic/index 処理を導入しない

### 2026-07-26 Correction: Session resumability projection regression

- FR-064: Session exact-resume availability の projection は repository activity snapshot data のみを消費しなければならない。projection rendering は Git subprocess や per-Session filesystem probes を呼んではならない
- FR-065: 既存 background repository activity scan は materialized worktree identities と正規化された local/remote branch identities を公開しなければならない
- FR-066: snapshot の欠落・失敗・stale・不完全は Session Resume control に対して fail-closed とする。snapshot 完了は projection を再 broadcast する
- FR-067: `force=true` repository refresh は edge-triggered で lossy であってはならない。scan in flight 時は pending-force state を保持し、旧 scan 後に generation を進めてちょうど 1 回の収束 replacement scan を実行する
- FR-068: 成功した launch branch/worktree topology mutation はすべて repository activity を invalidate し、snapshot 鮮度に依らず forced scan を要求しなければならない
- FR-069: Frontend hydration topology rejection は bounded な current-context replacement を schedule しなければならない
- FR-070: Knowledge background projection と cache writes は task creation 時に capture した repository activity generation を持ち、その generation が進んだ後は拒否されなければならない
- FR-071: Repository activity completion は、その project が active project の場合だけ Active Work を emit できる。inactive project の cache completion は silent とする
- FR-072: WebSocket disconnect は client hydration generation と client-scoped pending state を除去する event-loop cleanup signal を送らなければならない

### 2026-07-28 Emergency opt-out: Automatic background indexing

- FR-073: Automatic project-index bootstrap は centralized automatic service entry で `GWT_DISABLE_BACKGROUND_INDEX` を一度だけ参照しなければならない。値が正確に `1` の場合は work の予約や thread spawn の前に `SkippedDisabled` を返す。guard は managed hooks に置かず、explicit search、full-status refresh、manual rebuild、persisted index data には適用しない
- FR-074: environment policy は index subsystem が所有する単一の共有実装とし、`ProjectIndexBootstrapService::spawn` と daemon front-door preparation の双方が消費する。daemon 経路が skip できるのは `bootstrap_project_index_for_path` のみであり、managed-asset refresh や daemon start/reuse を skip してはならない

### 2026-07-28 Corrections: process-free projection 群

- FR-075: 既存 background work-merge scan は正規化された dirty branch identities を merged／cleanup-ready 結果とともに返さなければならない。projection code は per-worktree の Git subprocess helper を呼んではならない
- FR-076: Projection-only worktree identity matching は `std::fs::canonicalize` ではなく、既に絶対化された persisted/runtime paths に対する純粋な lexical normalization helper を使わなければならない
- FR-077: Post-ingest cleanup classification のコストは歴史的 Work 件数に依存してはならない。現在の materialized Workspace target だけを eager cleanup-readiness の対象として明示 mark し、non-current targets は conservative dirty verdict で公開する
- FR-078: WorkItemsProjection は batch-apply path を提供し、derived progress-summary synthesis と stable collection sorting だけを遅延させなければならない。bulk callers は batch 後にちょうど 1 回 finalize し、通常の apply_event callers は即時 finalize を維持する
- FR-079: Work-event intake は raw shared content と optional source container を別々に受け渡し、1 rebuild 内で shared content identity ごとに decode 結果を再利用しなければならない

### 2026-08-03 Correction: Silent semantic recovery and immediate Issue/SPEC selection

- FR-096: Knowledge Bridge の Issue／SPEC semantic search は canonical Project Index batch-search boundary を semantic mode で消費し、automatic blocking build を無効化しなければならない。legacy `search-issues`／`search-specs` actions は他 caller 向け互換 wrapper として残し、この surface では使わない
- FR-097: canonical non-blocking search は index 状態の欠落／破損時に coordinated repair を queue してから typed `INDEX_NOT_READY` を返さなければならない。spawn failure 等は typed retryable `SEARCH_UNAVAILABLE`、healthy-store の query failure は typed non-retryable `SEARCH_FAILED` に写像する
- FR-098: Knowledge Bridge search completion は cache-backed/local exact results を返し、retry metadata は error code、retryable flag、retry delay のみを含む。raw semantic diagnostics は UI protocol を越えてはならない
- FR-099: frontend は retry window 当たり最大 1 semantic attempt in flight と 1 latest queued intent を保持する。固定 delay sequence は 5, 10, 20, 30, 以後 30 秒とする
- FR-100: Knowledge Bridge の semantic degradation はすべて silent とする。typed transient outcomes だけが indefinite retry policy を起動する
- FR-101: Row selection は独立した単調増加 selection generation を作り、local selection preview を同期 materialize し、load／search／refresh／detail／legacy 応答が最新の明示選択を変更できないよう fence する
- FR-102: `SelectKnowledgeBridgeEntry` は background cache-backed detail-only path を使わなければならない。remote refresh、full list 再構築、related work の同期 rescan を開始しない
- FR-103: interactive semantic subprocess は shared process lifecycle boundary を使い、30 秒 deadline、terminal forwarding なし、full tree termination/reaping を行う

## 受け入れ基準

- AC-001:（原典 AS-1）大容量リポジトリで Launch Agent／Start Work ウィザードを開くと、メインイベントループのブロックが体感的に無くウィザードが即座に表示される
- AC-002:（原典 AS-2）プロジェクトを開く操作で、ネイティブピッカーや同期プロジェクト状態構築がメインイベントループを長時間占有しない
- AC-003:（原典 AS-3）プロジェクト切り替えで workspace projection／work intake／restore 系処理がメインイベントループを長時間占有しない
- AC-004:（原典 AS-4）上記操作の再現で `gwt.frontend.timing` に `blocked the GUI event loop`（30ms 以上）warn が出ない
- AC-005:（原典 AS-5 系）Launch submit の materialization 中に pending state が表示され、重複 submit が発生せず、成功時は window 作成・focus、失敗時は具体的な失敗表示が行われる
- AC-006:（原典 AS-6.1／US-6）Given Agent / Shell / Knowledge Bridge を含む複数 window が開いている、When ユーザーが window を閉じる、Then canvas 上の window removal は即時に反映され、PTY/process stop・thread join・projection/Issue Monitor follow-up は GUI event loop を秒単位で占有しない。
  - AS-6.1a（US-6）: Given close confirmation modal が開いている、When ユーザーが Close Window を確定する、Then 対象 id は全 tab を含む frontend app state、canvas、window list、telemetry から次の browser paint までに消え、backend cleanup の完了を待たない。
  - AS-6.1b（US-6）: Given optimistic close 後に同じ connection generation の古い `workspace_state` が queue 済み、When authoritative `window_closed` が到着する、Then socket dispatcher は barrier 前の coalesced state を先に適用してから target-instance delta を適用し、対象 `(id, instance_token)` は再表示されない。barrier 後の新しい state は通常どおり適用され、同じ id で別 token の将来の再openを隠さない。
  - AS-6.1c（US-6）: Given pending close 中に WebSocket が切断する、When 新しい connection が open する、Then frontend は先に `frontend_ready` を送り、最初の authoritative `workspace_state.window_instances` で同じ `(id, instance_token)` が存在する tombstone だけを同じ `request_id` でgenerationごとに最大1回直接再送し、その後 generic pending messagesをflushする。対象が不在または別tokenならtombstoneを解決して再送しない。`close_window` は generic `pendingMessages` に入らない。
  - AS-6.1d（US-6）: Given backend が close を受理した、When PTY/process/session cleanup が遅延または失敗する、Then backend は in-memory authoritative state mutation と `window_closed` broadcast を先に返し、windowを復元せず、kill/join/session/projection/Issue Monitor workをevent loop外で実行する。processが残存し得る失敗はexactly oneのsticky alertとstructured logになる。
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
- AC-017:（原典 AS-10.1／US-10）Given 複数project tabs、When click/switcher/keyboardで切り替える、Then active marker、workspace visibility、入力routingを次のpaintまでに変更し、30 sampleのp95を50ms未満にする。
- AC-018:（原典 AS-10.2／US-10）Given grouped Agent windows、When Agent/window tabを選ぶ、Then stable xterm DOMを維持したままactive/aria-current/visibility/input targetを次のpaintまでに変更し、hidden output revealとPTY fit契約を維持する。
- AC-019:（原典 AS-10.3／US-10）Given canvas click/cycle/Windows list/minimap、When windowを選ぶ、Then local focus、z-order、入力routing、必要なcamera repositionを次のpaintまでに確定し、switchingに180ms固定animationを使わない。remote stateは別viewerのcameraを動かさない。
- AC-020:（原典 AS-10.4／US-10）Given 別clientのworkspace update、cross-project Windows selection、hidden grouped member、When stateをapply/selectする、Then viewer-local focus/inputを奪わず、targetを可視化してlocal-first activateし、fixed 180ms tweenと全window max-z scanを使わない。
- AC-021:（原典 AS-11.1／US-11）Given A→B→Aのrapid switchと遅延result/full state、When 順序が入れ替わって到着する、Then stale revisionはauthoritative baseを巻き戻さず、pending reducersをinteraction順に再適用して最新local intentを保つ。
- AC-022:（原典 AS-11.2／US-11）Given 複数client、target removal/reject、disconnect/reconnect、When navigation resultsが到着する、Then 各clientはcamera localityを保ち、accepted canonical deltaへ収束し、reject/target missingでは該当pendingだけを解消し、reconnectではpendingを破棄してfresh FrontendReadyを正本化する。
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
- AC-045:（原典 AS-15.1／US-15）Given 4MB以上のlocal Board active segmentとmigration済みproject、When UserPromptSubmitを30回実行する、Then handler p95 100ms未満、CLI wall p95 150ms未満で、provider/history readはturnごとに最大1、legacy Git discoveryは0になる。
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

Edge Cases（原典）: `claude` executable が無い、または `claude --version` が失敗する場合は ultracode unsupported として保守的に扱い、wizard open 自体は止めない。`CLAUDE_CODE_DISABLE_WORKFLOWS` 等で workflows が無効化されている場合、capability cache は workflows disabled を反映する。Open Project の picker cancel は既存通りイベントを返さない。選択済み project が既に open 済みの場合は既存 tab を active にするだけで重い restore を重複実行しない。migration pending project では既存の migration modal／recovery event を維持する。

Issue #4816 の picker 契約（2026-10-01）: Picker requests は client identity を持ち、120 秒以内にちょうど 1 つの selected/cancelled/error terminal reply を返す。pending 中の重複 request は別の dialog を開かない。後続 picker の cancel は、既に prepared／in-flight な project open を保持する。#4846 は同じ契約を全 OS に展開し、macOS では parentless NSOpenPanel completion を使う。

## 変更履歴

- 2026-12-04: Issue #3170 から転記（version 1, revision 1）
- v2 r1（2026-12-08、#8149）：受け入れ基準 AC-006〜AC-059 を原典（Issue #3170 のコメント 5946767761＋5946767980）から転記し直した。v1 の文面は、番号と件数は同じだが内容が原典と異なっていた（AC-012〜AC-052 は Addendum の題名から書いた一般的な文で、付記した原典 AS 番号の指す先が実際の原典とずれていた。AC-006〜AC-011・AC-053〜AC-059 は番号は合っていたがファミリー単位の一般的な文だった）。機能要件と AC-001〜AC-005・AC-060〜AC-062 は変えていない。
