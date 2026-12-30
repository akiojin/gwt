---
id: performance-improvement-program
title: 包括的パフォーマンス改善プログラム — 計測基盤の上に立つ継続的改善
area: core
version: 4
revision: 2
status: current
depends_on:
  - always-on-performance-measurement
  - backend-reliability
  - launch-flow-responsiveness
issues:
  - 3820
supersedes_issues:
  - 3819
  - 3820
---

# 包括的パフォーマンス改善プログラム — 計測基盤の上に立つ継続的改善

> 転記注記: 原典は Issue #3820 のコメント格納型 SPEC（spec=コメント ID 6029799410、作成 2026-10-07、最終更新 2026-12-06）。原典の題名は「SPEC: 徹底的パフォーマンス改善プログラム — 体感経路の棚卸し・バジェット適用・数値による完了判定」である。同一タイトル・同一内容の重複 Issue #3819 は、オーナーコメント（ID 5475574102）「重複のため close します。本 SPEC の正本は #3820 です」により #3820 へ束ねられたため、本ファイルが両方の転記先である。FR-001〜FR-010 は原典 ID と原典の文面を保持し、原典 AC-1〜AC-7 を AC-001〜AC-007 へ番号順に対応づけた（原典のチェック欄は持ち越さない）。AC-008〜AC-010 は spec コメントには無く、同じ Issue の別コメント（ID 6158472771、2026-10-14、ユーザー指示を受けた PM の調査結果）の「追加 AC（性質）」1 文にある 3 点で、ID 無しだったため新規付番した。原典の背景・ユビキタス言語・ユーザーシナリオと受け入れシナリオ・成功基準・Out of Scope・Related Artifacts は、それぞれ目的と対象範囲・用語・振る舞い・対象外・依存仕様の各節へ転記した。原典 SPEC 内の子 Issue 節（#4730・#4799・#5042・#5116・#4411・#4415・#5377・#5379・#5829）は、v2 までは設計節の参照だけを記録していたが、v3 で各節の要件の段落（原典に ID なし）を FR-011〜FR-032 として原文で転記した。各節の受け入れの段落（「受け入れは」「受け入れ:」「受け入れシナリオ:」「Acceptance scenarios:」で始まる 4 段落）と、計測・配送の記録の段落は、各子 Issue が自身の受け入れを持つため写していない。経路インベントリ（成果物、コメント ID 6159315418 / 6159357938）は設計節に要約し、正本は原典コメントとする。`docs/perf/README.md` を原典とする運用文面（完了条件テンプレート・自己劣化検証の手順・横断原因の集約手順）は performance-improvement-completion-contract の持ち分であり、本ファイルには写さない。状態注記: 現在の原典では AC-1〜AC-7 が全てチェック済みで、AC-1・AC-2（2026-11-28）、AC-6（2026-11-29）、AC-3・AC-4（2026-12-06）の検証記録が原典に追記されている。AC-3・AC-4 は確認主体が PM の `[host-verification]` 基準で、2026-12-06 の記録は実装 agent による確認を「PM default ruling (override available)」としてチェックしたものである（原典末尾の 2026-12-04 付の現状注記は、それ以前の未確認の状態を記したもの）。Issue #3820 は open のままである。

## 目的と対象範囲

gwt のパフォーマンス問題は現在 **症状ごとの単発 Issue** として散発的に登録され、個別に潰されている。#2694 / #2698 / #3264 / #3351 / #3385 / #3611 / #3629 / #3745 / #3755 / #3758 はいずれも「ユーザーが遅さを体感して報告 → 該当箇所を修正 → close」という事後対応であり、以下が構造的に欠けている。

1. **経路の棚卸しが無い**: 「ユーザーが待たされる経路」の全体像がどこにも列挙されていない。直っていない経路は、誰かが体感して報告するまで発見されない。
2. **完了が数値で定義されていない**: 「速くなった」の判定が体感に依存しており、同じ経路が数か月後に再劣化しても検知されない（#3745 を直した直後に #3777 が同じ経路で再発している）。
3. **横断的な原因が個別 Issue に分解されて消える**: main thread 上の同期 I/O、event loop 飽和、無制限のページサイズ、子プロセスの優先度競合といった原因は複数の症状に跨るが、症状側 Issue を閉じても原因側は残る。
4. **計測が改善に接続されていない**: #3700 が常時計測基盤とパフォーマンスバジェットを定義するが、計測結果を「どの経路をどこまで速くするか」という改善作業に接続する枠組みが無い。

本仕様は個別の最適化を実装するものではなく、**gwt のパフォーマンス改善を「体感経路の棚卸し → バジェット付与 → 数値による完了判定 → 回帰防止」という反復可能なプログラムとして運用する**ための枠組みを定義する。個々の最適化は本仕様の子 Issue として実施する。

実測されている劣化（2026-08-31 時点、原典 SPEC 起票時の観測）:

- ステータスバー `PERF WARN 6% 1.2G`（常時警告状態）
- `gh pr list --limit 999` を毎 scan 実行して GitHub GraphQL 予算 5000 を数分で枯渇させ、Issue Monitor が `Active 0/3` / `Queue 146` で完全停止（同日 07:5x〜08:04Z）
- `SEARCH_UNAVAILABLE: project index search timed out` が agent セッションで連続発生（同日 04:58〜04:59Z）
- pane close→list 往復 2.1〜2.7 秒（#3752 実測、基準 <400ms）
- prompt 送信から GUI 操作回復まで 250ms 超（#3777）
- 起動時間は **phase 分解も予算も存在しない**ため数値が無い（#3808）

備考（原典）: 原典 SPEC 起票時、PM worktree は origin/develop から 740 commit 遅れている。原典本文中のコード構造に関する記述は既存 Issue 本文と GUI の実測表示に基づくものであり、実装箇所の特定は担当エージェントが最新 develop で行うこと。

## 対象外

- 個々の最適化の実装そのもの。各経路の改善は本仕様の子 Issue が担当する。
- 常時計測基盤とパフォーマンスバジェットの定義・永続化・violation 検出機構。これらは **#3700** が所有する。本仕様は #3700 の成果物を消費する側である。
- backend の actor 監督構造・資源ライフサイクル・可観測性の再設計。これは **#3760** が所有する。
- リリース・CI インフラ自体の高速化（ビルド時間短縮など）。ユーザーの体感経路ではない。
- PM の prompt hook（#4975）は本 SPEC の対象外。（出所：コメント ID 6158472771 の「追加 AC（性質）」の段落。AC-008〜AC-010 と同じ段落の末尾の文）

## 用語

- **体感経路（perceived path）**: ユーザーの 1 操作から、その操作の結果が画面に反映されて次の操作が可能になるまでの一連の処理。計測と改善の最小単位。
- **経路インベントリ（path inventory）**: 全ての体感経路を列挙し、現在値・バジェット・担当 Issue・状態を持つ一覧。本仕様が保守する正本。
- **バジェット（budget）**: 経路ごとの規範的な上限値。#3700 が定義する perf budget を参照する。
- **現在値（baseline）**: バジェット適用前に実測した p50 / p95 / 最悪値。
- **横断原因（cross-cutting cause）**: 複数の体感経路の劣化を同時に説明する単一の技術的原因。
- **数値完了（numeric done）**: 改善前後の実測値が提示され、バジェットを満たし、回帰テストが存在する状態。これを満たさない改善は完了と見なさない。

## 振る舞い

Primary User Story: gwt の開発者は、「どこが遅いか」を体感ではなく一覧で把握でき、各経路について現在値・目標値・担当 Issue を確認できる。改善作業は数値で完了判定され、一度満たしたバジェットは回帰テストによって守られる。新しい遅さは、ユーザーが報告する前に violation として検出される。

受け入れシナリオ（原典 Acceptance Scenarios 1〜6）:

- シナリオ 1（棚卸し）: Given gwt の主要な操作群がある、When 経路インベントリを参照する、Then 起動・プロジェクト open/switch・pane 生成/close・prompt 送信→回復・検索・Issue Monitor scan・index 構築・GitHub 同期の各経路が、現在値とバジェットと担当 Issue 付きで列挙されている。
- シナリオ 2（数値による完了判定）: Given ある経路の改善 Issue が実装完了したと主張されている、When その PR をレビューする、Then 改善前後の実測値とバジェット達成の根拠が提示されており、提示が無い場合は完了と見なされない。
- シナリオ 3（回帰防止）: Given ある経路がバジェットを満たした、When 後続の変更でその経路が劣化する、Then CI の perf 回帰テストが RED になり develop 到達前に落ちる。
- シナリオ 4（横断原因の集約）: Given 3 つ以上の体感経路が同一の技術的原因で劣化している、When 経路インベントリを分析する、Then その原因が横断原因として単一の Issue に集約され、症状側 Issue はその子として紐づく。
- シナリオ 5（新規劣化の先行検知）: Given ユーザーがまだ遅さを報告していない、When ある経路のバジェット超過が #3700 の平滑化条件を満たす、Then violation が記録され、PM が根拠付きで Issue を起票できる。
- シナリオ 6（計測自体が劣化要因にならない）: Given 経路計測が常時動作している、When 通常操作を行う、Then 計測に起因する体感劣化が発生しない（#3264 の再演防止）。

成功基準（原典）:

- 体感経路のインベントリが存在し、主要経路が網羅されている（初期棚卸しで 10 経路以上）。
- 各経路に現在値とバジェットが付与されており、「数値が無い経路」がゼロである。
- バジェット未達の経路それぞれに担当 Issue が存在し、Issue Monitor の queue に載っている。
- バジェット達成済みの経路には CI 回帰テストが存在し、意図的な劣化で RED になることが確認されている。
- 原典 SPEC 開始以降に新規登録される perf Issue のうち、ユーザーの体感報告ではなく violation 検出を起点とするものが過半を占める。
- ステータスバーの `PERF WARN` が常態でなくなる。

## 機能要件

- **FR-001**: 体感経路のインベントリを保守する。各行は「経路名 / 起点操作 / 終点条件 / 現在値(p50, p95, 最悪) / バジェット / 担当 Issue / 状態」を持つ。
- **FR-002**: インベントリの初期棚卸しは、既知の症状 Issue からの逆引きではなく、**ユーザーが待たされる操作を網羅的に列挙する**方式で行う。既知 Issue が存在しない経路も必ず含める。
- **FR-003**: 各経路のバジェットは #3700 が定義する perf budget を参照し、本 SPEC 側で重複定義しない。#3700 が未定義の経路については、本 SPEC がバジェット追加を #3700 へ要求する。 route を持たない 6 経路（P07、P10、P11、P12、P17、P20）の時間と消費量の上限は、#8104 で `crates/gwt/src/perf/path_budget.rs` に定義した。
- **FR-004**: 各経路について、改善着手前に現在値を実測して記録する。現在値が無い経路の改善作業は開始しない（#3808 が起動経路について求めているものの一般化）。
- **FR-005**: 改善 Issue の完了条件に「改善前後の実測値の提示」と「バジェット達成」を必須項目として含める。
- **FR-006**: バジェットを満たした経路には CI の perf 回帰テストを追加し、劣化時に RED になることを確認する。
- **FR-007**: 3 つ以上の経路に跨る横断原因を検出した場合、横断原因 Issue を起票し症状側 Issue を子として紐づける。
- **FR-008**: 計測・監視処理自体が体感経路の劣化要因にならないことを、各計測追加時に検証する。
- **FR-009**: 外部 API（GitHub 等）を消費する経路については、所要時間に加えて**消費予算量**（rate limit ポイント等）もバジェット対象とする。
- **FR-010**: インベントリの状態は PM が定期的に見直し、未着手経路の優先順位を Issue Monitor の priority order へ反映する。（一部置き換え、2026-12-25 に明記：Issue Monitor は priority order を持たない。順番は PM が決めて積み、スケジューラーは積まれた順に動かす（オーナー裁定 2026-12-10。後継は specs/core/scheduler.md FR-003）。インベントリの状態を PM が定期的に見直すことは有効。削除せず明記して残す）
- **FR-011**: 経路: process_start → tray_ready → トレイ Open 受付。Windows 11 / v9.103.0 の実測は tray 約186秒、初回クリック約7分待ち、first_frame 609348ms（単一観測であり p95 未測定）。予算: time-to-tray p95 2000ms 以下、クリック受付 p95 500ms 以下、起動後10分の各dispatch 500ms以下。担当 #4730、状態: 未達。性能予算の正本 #3700、トレイ起動契約 #2920 と接続する（元は ID なし、転記時に付番。原典「2026-09-28 起動→トレイ→初回クリック応答（Issue #4730）」の節の第 1 段落）。
- **FR-012**: 重い bootstrap をトレイ生成と event loop 開始から分離する。起動中のトレイは Starting を表示し、Open は即時受付後に初期化完了時に処理する。既存の復元 authority / terminal cleanup は維持し、起動内の repo identity は共有する。100msを超える未完了 handler は watchdog がイベント名付きで記録する。起動 git spawn の回数と所要時間を計測する（元は ID なし、転記時に付番。原典「2026-09-28 起動→トレイ→初回クリック応答（Issue #4730）」の節の第 2 段落）。
- **FR-013**: 回帰予算: Windowsの同一threadで現在PIDを1000回probeしたCPU時間（user+kernel）が500ms未満。wall時計の待機時間で判定しない。旧実装のREDと修正後GREENを記録する。GUI全体の完成条件は#4799 AC-1〜5を正本とし、PM Board236a4960/e0914c5dに従いthread CPU+ログ相関+before/after、および記録した同一実fleetで計測する。未帰属の短命thread分を期待仕事として扱わない（元は ID なし、転記時に付番。原典「Issue #4799: Windows steady-state GUI CPU」の節の第 3 段落）。
- **FR-014**: SessionStart の fresh linked-owner launch 経路に残る同期 Session / Execution / Work I/O を既存 blocking worker の prepare と GUI apply に分離する。既存の Prepared probe、capability promotion、owner + exact Session lease、Work external transaction、Active probe の順序と rollback 契約を維持する。GUI apply は project incarnation、operation_id、execution generation/binding、exact Session identity、current capability token を照合し、stale completion を破棄する。重複 readiness は同一 candidate につき1 worker に集約し、早着 readiness と rollback の交錯を決定的に検証する（元は ID なし、転記時に付番。原典「Issue #5042: RuntimeHook SessionStart fresh execution finalization」の節の第 1 段落）。
- **FR-015**: A valid Prepared execution.continue readiness resend keeps its original Host reply pending while the exact SessionStart worker runs. The same request receives the existing SuccessorCreated receipt only after generation, project, Session identity, binding and capability fences permit GUI apply. The GUI must not synchronously wait for the worker, and asynchronous scheduling must not turn an accepted request into an immediate TransactionConflict requiring a client retry. Invalid requests are refused before worker scheduling; stale, rollback and closed-window completions cannot report success. An authenticated Active resend arriving after worker promotion but before GUI apply joins the matching full-binding in-flight completion and waits for the same fences. Existing Active response-loss repair with no matching in-flight completion retains its prior contract.（元は ID なし、転記時に付番。原典「Issue #5042 authenticated readiness resend acceptance」の節の第 1 段落）。
- **FR-016**: Workspace merge-status は branch tip SHA と canonical base tip SHA のペアに対する成功した merged/no-changes/未マージ結果を再利用する。tip が不変ならこの判定で Git を起動しない。base の優先順、squash 判定、dirty/live-process の安全ガードを維持する。1 tick の worktree inventory と base ref snapshot を共有する。#5116 AC-1〜AC-5 を受け入れ基準とし、修正後の1時間実測で Git/gh 起動回数を記録する。キュー claim #5133 や他の独立した性能Issueは範囲外（元は ID なし、転記時に付番。原典「Issue #5116: merge-status Git process reduction」の節の第 1 段落）。
- **FR-017**: AC-1〜3/5 の独立 code slice は正式検証後 Ready PR + auto-merge で先行配送する。Issue #5116 は AC-4 達成まで open。正式 AC-4 は本修正を含むリリース適用後、同じ Windows ホスト、PM / Issue Monitor が動く実 fleet の連続1時間を対象とし、gwt.log の gwt.process.summary（kind=git/gh、phase=start）を数える。修正前約1070回/時に対して214回/時以下（80%以上減）なら達成。fresh HOME の隔離値は補助証跡であり正式値の代替にしない（元は ID なし、転記時に付番。原典「#5116 配送・正式計測条件（PM Board b5861068、2026-10-07）」の節の第 1 段落）。
- **FR-018**: 2026-10-08の事前監査で既存projection workerと592行surface-cache回帰、完了drain回帰を確認した。一方、fresh HOMEの実RuntimeHookが62947ms、dominant stage issue_monitor_agent_failedが62914msを記録した。daemon通知不能時のGitHub候補読込とlocal fallback commitがGUIスレッドに残っている。受け入れの正本は#4411 AC-1〜5およびPM裁定5992836430とし、投影の再実装は行わない（元は ID なし、転記時に付番。原典「Issue #4411: RuntimeHook failure notification responsiveness」の節の第 1 段落）。
- **FR-019**: 通知とfallbackの既存ACK・拒否・local commit・failure分類契約を保ったままblocking workerへ移し、GUIには準備済み結果を戻す。現行Projectとwindow lifecycle、Session、runtime incarnationを照合し、stale完了でsuccessorを閉じない。同期呼び出し側のassertionは維持し、完了drainで同じ失敗status/inboxを検証する。同一base、同一隔離HOME、同一開始Work行数のcontrol/treatmentを各20分、実Chromium headed dark/lightで採取し、3 eventの非zero sampleとmax<100ms、console/page errorゼロ、GUI CPUを記録する。未測定をPASSとしない（元は ID なし、転記時に付番。原典「Issue #4411: RuntimeHook failure notification responsiveness」の節の第 2 段落）。
- **FR-020**: The asynchronous Error-hook notification must retain its original monitored launch through daemon commit and local fallback. Capture the initial Issue and exact active/claim/delivery/window identity before slow work; an initially unbound window remains unbound for this notification. A successor with the same Issue/window but a different claim or delivery cannot be failed by a retired notification. Source loading errors fail closed.（元は ID なし、転記時に付番。原典「Issue #4411 source-fenced RuntimeHook failure integration」の節の第 1 段落）。
- **FR-021**: Use a private source-fenced notification kind for the RuntimeHook worker and retain the legacy AgentFailed notification contract for existing callers. An older daemon must explicitly reject the unknown fenced kind rather than silently discard identity fields. Reuse existing typed failure transitions and exact durable launch rebase; receipt replay remains idempotent and must not count the failure twice. This limited producer/consumer integration supersedes the earlier implementation choice to leave all control schema untouched. Public PM operations, queue policy and other performance owners remain out of scope.（元は ID なし、転記時に付番。原典「Issue #4411 source-fenced RuntimeHook failure integration」の節の第 2 段落）。
- **FR-022**: The complete paired treatment run-237153869e454f29a94e155a6435cec6 on c083bf8c failed the unchanged AC-2 budget: the continuous 1200-second window recorded RuntimeHook max378ms / p99201ms, while WorkTipSubjects and WorkMergeStatus remained0ms. The scoped378ms sample attributed377ms to issue_monitor_heartbeat. Hook activity must therefore record its arrival/throttle immediately without reading Issue Monitor preferences or awaiting the daemon heartbeat acknowledgment on the GUI thread. The worker must preserve the captured arrival timestamp, agent id, initial launch feedback hint and nonfatal publication semantics. Existing PTY RuntimeStatus heartbeat behavior and public Monitor operations remain outside this repair. A distinct201ms outer RuntimeHook with2ms inner handler remains unattributed; add content-free handler/fan-out timing and preserve all measured samples before deciding whether another repair is necessary. No latency acceptance is claimed until a fresh complete paired run passes.（元は ID なし、転記時に付番。原典「Issue #4411 paired-run residual RuntimeHook heartbeat requirement」の節の第 1 段落）。
- **FR-023**: The second complete paired treatment still failed AC-2: RuntimeHook214ms, handler return1ms and ClientHub fan-out212ms, with three outbound events. All592 seeds and593 stored/rendered rows, both600-second themes and browser error checks passed. This remains the existing gwt responsiveness owner; do not weaken the strict outer-dispatch budget. Extend the existing file scope only to crates/gwt/src/project_transport.rs for content-free fan-out stage attribution and, once the slow operation is measured, its minimum regression repair. Public PM/Monitor operations, delivery order and client/project authority remain unchanged. Existing failed arms remain immutable evidence.（元は ID なし、転記時に付番。原典「Issue #4411 remaining fan-out attribution」の節の第 1 段落）。
- **FR-024**: Projection diagnosis must consume the matching Session from the existing prepared session index for both route/provenance and caller-binding facts. Preserve integrity, owner, session, repository/worktree, schema, capability and generation checks. Operational verification/authority entrypoints must continue reading the current durable Session and must not accept cached projection data for mutations. No new cache, ledger format, public authority policy or PM operation is introduced.（元は ID なし、転記時に付番。原典「Issue #4411 AC-3 Session ledger reuse gap (2026-10-08)」の節の第 2 段落）。
- **FR-025**: Acceptance evidence must distinguish the existing hook-surface counter and incremental Session parse counters from source audit; do not describe those as counters for all four surfaces. A deterministic populated-Session regression must detect the old direct-read bypass and prove shared prepared Session use for 592 Work rows, including the Active ECR path. Existing content/drain assertions remain intact.（元は ID なし、転記時に付番。原典「Issue #4411 AC-3 Session ledger reuse gap (2026-10-08)」の節の第 3 段落）。
- **FR-026**: Move owned ActiveWorkProjectionPatch encoding off the GUI producer path by placing the immutable patch in the existing ordered client queues and materializing one shared JSON payload on the consuming sender. Release the client queue mutex before materialization. Preserve exact wire JSON, targets, lossless/ordering policy, hard-cap counts, terminal repair bookkeeping and prepared full-projection Arc reuse. Keep all other event preparation semantics. No patch is omitted or reordered and no projection cache/invalidation state is added.（元は ID なし、転記時に付番。原典「Issue #4411 measured fan-out serialization contract (2026-10-08)」の節の第 2 段落）。
- **FR-027**: The remaining scope on origin/develop is repeated core path and coordination repository-root resolution and command-specific startup accounting. Reuse the existing filesystem repository_common_dir resolver for repository/worktree roots; preserve nested-cwd discovery and coordination Git-environment scrubbing through a logged fallback. Historical six calls/2.8 seconds from PR #4399 are reference data, distinct from a fresh control measured on the current base. Record both arms on the same base with isolated HOME, regress repeated root resolution, and expose common-directory call count and duration in perf.startup. No new cache, worktree inventory optimization, startup ordering, or session admission redesign. Issue #4415 AC-1 through AC-5 remain the numeric delivery criteria.（元は ID なし、転記時に付番。原典「Issue #4415: startup common-directory resolution and telemetry」の節の第 1 段落）。
- **FR-028**: On origin/develop 7b3c545a48db35f27e52cb5b64bf0985f1791955, the normal cold-start fixture (six worktrees, no Sessions, isolated HOME, PM/Monitor off) already records zero logged common-dir commands in both headed themes. Historical six calls/2.8s from PR #4399 are reference data and must not be presented as this control. Residual six-request core resolver RED records six logged spawns/568.754ms; filesystem reuse records zero spawns/about1.051ms. The remaining delivered slice is shared core resolution, logged/scrubbed coordination fallback, and dedicated startup phase/count/duration. Old-producer command-specific perf fields are unavailable, even when a new reader computes an empty aggregate. Final paired evidence must preserve source/binary hashes and the GUI-start-to-owned-exit window; no new cold-start speedup is claimed for this normal fixture whose logged count is zero.（元は ID なし、転記時に付番。原典「#4415 current-base audit and measurement boundary」の節の第 1 段落）。
- **FR-029**: The first paired fixture counted logged Git summary completions only. Its control zero does not prove zero total processes, because the old coordination fallback is unlogged. Use the same owned Git observation proxy in both arms to count actual successful common-dir executions and real-Git wall time; report logged totals separately and require treatment actual/logged count equality plus perf/logged total equality. Preserve the earlier limited observation as logged-only evidence. Proxy instrumentation is confined to fresh fixture child environments and records no argv, paths, or credentials.（元は ID なし、転記時に付番。原典「#4415 complete process-census correction」の節の第 1 段落）。
- **FR-030**: 個別最適化の所有は子 Issue #5377。AC-1 は common Git directory 単位の process-shared inventory、notify による `.git/worktrees` 変更無効化、同時要求の single-flight。AC-2 は複数呼び出し元・tick の同一負荷における一覧 Git 起動回数の前後実測。AC-3 は追加・削除直後の次の参照が新しい一覧を返すこと。notify 配信遅延を理由に古い一覧を返さない。既存の branch/locked/prunable、operation deadline、workspace-home / bare / linked-worktree 契約を維持する（元は ID なし、転記時に付番。原典「Issue #5377: repository-shared worktree inventory」の節の第 1 段落）。
- **FR-031**: 個別最適化の所有は子 Issue #5379。AC-1 は 既存単一readerのread上限を64KiBとし、parseと画面取得をworkerで実施して、GUI処理のPane mutex待ちを除去する。seqと同じ画面を渡し、FIFO・backpressure・incarnation fence・snapshot dedupを維持する。AC-2 は既存の ActiveWorkProjection worker によるhook health集計を確認する。AC-3 は5 custom Agent PTY、各8192 bytes/s、連続1800秒の同一負荷でnative GUI dispatchの停止件数と最大時間を前後比較しPRへ添付する。人工的なparse待機や終了処理の再設計、描画方式・PM/Monitor契約の変更は対象外（元は ID なし、転記時に付番。原典「Issue #5379: bounded GUI runtime output」の節の第 1 段落）。
- **FR-032**: Maintain Issue #5120's existing 140-row, unchanged-runtime-JSON projection budget of at most one second. Measure the surface audit and pending-goal lookup separately to identify filesystem discovery costs outside the runtime JSON cache. Remove only proven redundant discovery; preserve all PM runtime routing, hook surface invalidation, discussion fallback and health output semantics. Require three consecutive passes under concurrent verification load, followed by verified source delivery to develop. No threshold relaxation or runtime Job CPU-cap changes.（元は ID なし、転記時に付番。原典「Issue #5829: cached Work hook health performance」の節の第 1 段落）。

## 受け入れ基準

- **AC-001**: 体感経路のインベントリが成果物として存在し、初期棚卸しで 10 経路以上を含む。各行は FR-001 の項目（経路名 / 起点操作 / 終点条件 / 現在値 p50・p95・最悪 / バジェット / 担当 Issue / 状態）を全て持つ（検証方法：原典 AC-1）。
- **AC-002**: インベントリに「現在値が空の行」が 0 件である。#3700 の常時計測で埋まらない行は手動計測値を入れたうえで「暫定」と明示されている（検証方法：原典 AC-2）。
- **AC-003**: [host-verification] バジェット未達の経路それぞれに担当 Issue が存在し、Issue Monitor の queue に載っている。担当 Issue が無い経路は起票され、インベントリの行から参照されている。確認主体: PM。稼働中の Issues の `queue` / `priority_order` に担当 Issue が載ったことを `issue.monitor.status` で確認する（検証方法：原典 AC-3）。
- **AC-004**: [host-verification] バジェットを満たした経路に CI の perf 回帰テストが存在し、意図的に劣化させた実装で RED になることが確認されている（Acceptance Scenario 3）。確認主体: PM。先行版の前の `Test (Python runner)` にある検索の経路の時間の上限の、初回の成功を確認する（他の経路のゲートと RED 確認は配送済み）（検証方法：原典 AC-4）。
- **AC-005**: 改善 Issue の完了条件テンプレートに「改善前後の実測値の提示」と「バジェット達成」が必須項目として含まれ、提示の無い改善が完了と見なされないことが文書化されている（Acceptance Scenario 2 / FR-005）（検証方法：原典 AC-5）。
- **AC-006**: 3 経路以上を説明する横断原因が検出された場合に、横断原因 Issue が起票され症状側 Issue が子として紐づく運用が確立している（Acceptance Scenario 4 / FR-007）（検証方法：原典 AC-6）。
- **AC-007**: 計測処理自体が体感経路の劣化要因になっていないことを検証する手順が明文化されている（Acceptance Scenario 6 / FR-008、#3264 の再演防止）（検証方法：原典 AC-7）。
- **AC-008**: （2026-10-14 追加・新規付番）上記の各経路で、git/gh の起動回数が worktree 数・branch 数・tick 数に比例して増えない（検証方法：原典の追加 AC 記録）。
- **AC-009**: （2026-10-14 追加・新規付番）GUI のイベントループを 100ms 以上止める同期処理がない（検証方法：原典の追加 AC 記録）。
- **AC-010**: （2026-10-14 追加・新規付番）同じ警告を繰り返し出さない（検証方法：原典の追加 AC 記録）。

## 非機能要件

なし（原典に独立した非機能要件の節はない。各経路のバジェットは FR-003 のとおり #3700 が定義する perf budget を参照する）。

## 依存仕様

依存する SPEC（原典 Related Artifacts）:

- always-on-performance-measurement（#3700）: 常時パフォーマンス計測基盤 — UI 応答・operation 実行時間・メモリの永続計測とパフォーマンスバジェット（前提。本仕様はここで定義されたバジェットと violation を利用する）。
- backend-reliability（#3760）: Backend Reliability — actor 監督構造・資源ライフサイクル・制御プレーン一貫性・可観測性の徹底改善（隣接。横断原因の一部を共有する）。
- launch-flow-responsiveness（#3170）: プロジェクト open/switch の main thread ブロッキング。

現在バジェット未達の経路（原典 Related Artifacts。初期棚卸しの起点。網羅ではない）:

- **#3808** 起動: cold start の phase 分解・予算が存在しない
- **#3777** prompt 送信→GUI 操作回復 250ms
- **#3752** pane close→list 往復 2.1〜2.7 秒
- **#3816** pane.close 失敗が pane-ws bridge を巻き込み pane.list が無応答になる
- **#3772** files index の重複ビルドと embedding cache 非共有
- **#3813** agent 子プロセス（cargo/rustc）が gwt と同一優先度で走り GUI 応答性を奪う
- **#3737** GitHub rate-limit backoff が解放されず scan が恒久停止する
- **#3604** GraphQL rate-limit 枯渇が bare network error として表出する

参考（原典 Related Artifacts。closed、再演防止の対象）:

- **#2694 / #2698** main-thread sync I/O と unbatched WS dispatch
- **#3264** 監視・計測自体が GUI event loop を飽和させた事例
- **#3385** blocking probe を GUI event loop から外す
- **#3745** prompt 送信→GUI 回復 250ms（#3777 で同一経路が再劣化）
- **#3755 / #3758** pane.close 起因の GUI フリーズ（#3816 で再発）
- **#1705** パフォーマンスプロファイリング基盤（tracing + Chrome Trace 出力）
- **#1331** 全操作時の断続フリーズ抑止（System Monitor 負荷制御）

## 設計

計測対象パスのインベントリ（成果物、原典コメント ID 6159315418 / 6159357938）: 起動・常駐・操作応答にわたる全 20 パスを対象とし、各パスに計測方法と現況を記録する。正本は原典コメントとし、本ファイルでは要約に留める。子 Issue 節（原典 SPEC 内）: #4730（起動パスの追加計測）、#4799（Windows steady-state GUI CPU）、#5042、#5116、#4411、#4415、#5377、#5379、#5829（いずれも個別の改善・計測の子 Issue で、受け入れは各子 Issue が保持する）。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #3820 から転記し、重複 Issue #3819 を束ねた（#8148 第10弾）。
- v2 r1（2026-12-08、#8149）：機能要件・受け入れ基準ほかを原典（Issue #3820 のコメント 6029799410）から転記し直した。v1 の文面は、番号は原典と同じだが内容が原典と異なっていた（FR-001〜FR-010、AC-001〜AC-007、目的と対象範囲・対象外・用語・振る舞い。原典に無い「gwt + gwtd の合算性能」を含んでいた）。設計節は子 Issue #4799 の説明だけを原典どおりに直した。
- v3 r1（2026-12-09、#8149）：原典（Issue #3820 の spec コメント 6029799410、2026-12-06 更新）と箇条単位で照合した。FR-001〜FR-010、AC-001〜AC-007 は原典と同文で変更なし。AC-008〜AC-010 の 3 件を、出所のコメント 6158472771 の「追加 AC（性質）」の文面へ差し替えた（「上記の各経路で、」が落ち、「イベントループ」「がない」「出さない」が言い換えられていた）。原典 SPEC 内の子 Issue 節（Issue #4730・#4799・#5042・#5116・#4411・#4415・#5377・#5379・#5829）にある ID なしの要件の段落 22 件を FR-011〜FR-032 として原文で追加した。対象外に、同じコメントの「PM の prompt hook（#4975）は本 SPEC の対象外」を足した。子 Issue 節の受け入れの段落 4 件と計測・配送の記録は写していない。（差し替え 3 件、追加 22 件）
- v3 r2（2026-12-25、#8104）：FR-003 に、route を持たない 6 経路の時間と消費量の上限の置き場を書いた。
- v4 r1（2026-12-25、#8149）：意味変更。FR-010 の優先順位の持ち主を、PM が順番を決めて積む裁定（2026-12-10）に合わせて明記した。元の文面は変えていない。
- v4 r2（2026-12-30、#5170）：AC-004 の確認の場所を、毎晩の job から先行版の公開を止める検査へ直した（`specs/ci/pr-ci-throughput.md` FR-031）。基準は変えていない。
