---
id: test-wall-clock-dependency-elimination
title: テストの壁時計依存をクラスごと撲滅する
area: core
version: 2
revision: 1
status: current
depends_on:
  - test-hygiene-gates
issues:
  - 4740
supersedes_issues:
  - 4740
---

# テストの壁時計依存をクラスごと撲滅する

> 転記注記: 原典は Issue #4740 のコメント格納型 SPEC（コメント ID 5878324639、約 60,000 字）。FR-001〜FR-005・AS-01〜AS-03 は原典 ID を保持し、原典 AC-1〜AC-8 を AC-001〜AC-008 へ対応づけた（原典のチェック欄は持ち越さない）。原典の追補節（対照実験、#4765／#4958 等の個別インスタンス節、FR-002 priority completion targets、PM wake outcome 予算注入 slice 等）は振る舞い／設計へ出典付きで要約し、各インスタンスの受け入れは owner Issue が保持する。状態注記: Issue は open。原典で AC-4／AC-6／AC-7／AC-8 はチェック済み、AC-1／AC-2／AC-3／AC-5 は未チェックのまま継続中（チェック欄は持ち越さないため本注記に記録）。hold ラベルは本仕様の文脈で 2026-10-23 に廃止された（issue-kanban-queue-surface の FR-H2 の移行対象に本 Issue が含まれる）。test-hygiene-gates（#4551）との関係: あちらは flake の 3 機序へのゲート一般、本仕様は壁時計依存という 1 クラスに絞った移行と撲滅であり、FR-003 の検出ゲートはあちらの機序 (A) ゲートと重なる。両者は別仕様として転記し、相互参照する。 追記（v1 r2）: 原典の現行版（コメント 5878324639）の個別インスタンス節が ID を付けて定義している機能要件 1 件（FR-5823-1）と受け入れ基準 33 件を、原典の ID と文面のまま、機能要件・受け入れ基準の各節の末尾に原典の節名の小見出しで収録した（原典で未チェックは AC-5750-1・AC-5750-2・AC-5750-3・AC-5330-1・AC-5330-2・AC-5330-3・AC-4777-IC-1・AC-4777-IC-2・AC-4777-IC-3・AC-4777-IC-4・AC-7513-1・AC-7513-2 の 12 件、残り 21 件はチェック済み）。AC-R1〜AC-R5 は原典の「PM transferred acceptance — 2026-10-17 (from Issue #5688)」節の ID、AC-4777-IC-1〜4 は原典の Issue #4777 delivery prerequisite 節の ID である。

## 目的と対象範囲

テストの判定が壁時計の経過に依存していると、CI と同等の並列度・負荷の下で判定が変わり、無関係な変更が赤くなる。本仕様は、テストから素の壁時計絶対期限を排し、期限を注入可能にし、事象で待てる箇所を決定性待機へ置き換えることで、壁時計依存を個別修正ではなくクラスごと撲滅する。過去の同種事例（#3339・#3921・#4055・#4625・#4681・#4708 と本 Issue の発端事例）の対象テストを本仕組みへ移行し、期限値を極端に縮める負荷モードで期限依存を能動的に暴けるようにする。

## 対象外

- CI のジョブ全体の timeout-minutes 調整（#4055 の主題）。ジョブ単位の予算はテストの期限依存とは別問題であり、本仕様は個々のテストの判定条件を扱う
- 検証 lease の待ち時間（heavy-verification-serialization、SPEC-3576）。あちらはホスト単位の直列化であり、テスト内部の期限ではない
- 本番コードのタイムアウト値。本仕様が扱うのはテストの判定条件のみ
- 個別テストの秒数延長は解として採らない。延長で閉じた PR が出た場合、本仕様の AC は満たされない

## 用語

- **壁時計依存**: テストの合否が実時間の経過（deadline / timeout の実測値）に依存する状態
- **決定性待機**: 時間ではなく事象（完了通知・状態遷移・EOF 等）を観測して待つ方法
- **負荷モード**: 期限値を極端に縮めて実行し、期限依存を能動的に露出させる実行モード

## 振る舞い

- **AS-01**（負荷下でも判定が変わらない）: CI と同等の並列度・負荷をかけたとき、テストスイートを実行しても、壁時計の経過だけを理由に失敗するテストが存在しない。
- **AS-02**（新しい壁時計依存が入らない）: テストに素の壁時計 deadline を書いた変更があるとき、lint / CI ゲートを通すとその箇所が指摘され、注入可能な期限か決定性待機へ誘導される。
- **AS-03**（既知の事例が再現しない）: 過去事例の対象テストを、期限値を極端に縮める負荷モードで実行したとき、期限値の縮小によって失敗するものが無い（＝期限に依存していない）。

## 機能要件

- **FR-001**: テストから素の壁時計絶対期限を排し、期限値を注入可能にする共通の仕組みを用意する。テストは既定値へ暗黙に依存しない。
- **FR-002**: 事象で待てる箇所は決定性待機へ置き換える。時間で待つのは、事象を観測する手段が本当に無い場合に限る。
- **FR-003**: 素の壁時計 deadline をテストに書いた場合に検出する lint / ゲートを設ける。既存の例外は明示的な許可リストとして列挙し、理由を添える。
- **FR-004**: 期限値を極端に縮める負荷モードを用意し、期限依存を能動的に暴けるようにする（発端事例で `GWT_TEST_ISSUE_MONITOR_PREFS_TIMEOUT_MS=1` が機序特定に有効だった手法の一般化）。
- **FR-005**: 過去 7 件の対象テストを本仕組みへ移行し、負荷モードで落ちないことを固定する。

### Issue #5823 — callback fixture の決定性

- **FR-5823-1**: subscriber_forwards_events_through_callback は実際の購読登録を観測してから1回だけイベントを送信し、callback の受信事象で channel / payload / 1件の配送を確認する。送信成立をassertする。固定sleepの延長、skip、quarantine、baseline追加、製品IPC API変更は行わない。

## 受け入れ基準

- **AC-001**: 期限値を注入可能にする共通の仕組みがあり、テストが既定値へ暗黙に依存しない（検証方法：原典 AC-1、FR-001）。
- **AC-002**: 事象で待てる箇所が決定性待機へ置き換わっている。時間待ちが残る箇所は、事象を観測できない理由がコメントで述べられている（検証方法：原典 AC-2、FR-002）。
- **AC-003**: 素の壁時計 deadline をテストに書くと CI が指摘する。例外は理由つきの許可リストで管理されている（検証方法：原典 AC-3、FR-003）。
- **AC-004**: 期限値を極端に縮める負荷モードがあり、期限依存を能動的に暴ける（検証方法：原典 AC-4、FR-004）。
- **AC-005**: 過去 10 件（#3339・#3921・#4055・#4625・#4681・#4708、`daemon_control_rebase_applies_explicit_lifecycle_mutation_last`、`deadline_cleanup_does_not_extend_the_absolute_hard_cap`、`issue_monitor_config_set_decodes_and_commits_atomically`、`coordination_event_owner_forwards_live_event_to_loopback_target`）が移行済みで、負荷モードで落ちない（検証方法：原典 AC-5、FR-005）。
- **AC-006**: `cargo test -p gwt-core -p gwt --all-features` と `cargo clippy --workspace --all-targets --all-features -- -D warnings` が PASS する（検証方法：原典 AC-6）。
- **AC-007**: `deadline_cleanup_does_not_extend_the_absolute_hard_cap`、および同じ `WINDOWS_PROCESS_TREE_FIXTURE_BUDGET` を使う `spawn.rs:1938` / `:1970` の 2 件が、外部プロセスの起動時間に依存しない形へ移行している。budget の秒数を増やす修正は本 AC を満たさない。方向は「fixture が起動済みであることを事象で確認してから deadline を開始する」または「Windows 側 fixture を即時起動プロセスへ替える」のいずれか（検証方法：原典 AC-7、FR-001 / FR-002）。
- **AC-008**: 既定並列で gwt-core 全件を 5 周させる flake ハンター step が CI に入っており、緑で通る。この step は PR #4751 が追加したが AC-007 の欠陥を露出させたため同 PR から外した経緯があり、AC-007 の是正とセットで再投入する（検証方法：原典 AC-8、FR-004）。

### Issue #5255 — post-merge Test 復旧スライス（2026-10-13）

- **AC-5255-1**: degraded remote Board / hook-liveのfail-openテストは250msの呼出スレッドCPU予算を維持し、scheduler停止による誤失敗を防ぐ。wall-clockとstage診断、単一provider/history/runtime更新のassertを保持する。既存remote deadlineテストも通す。
- **AC-5255-2**: Windows実gwt fixtureのcleanup確認は既存OS process liveness probeを使い、終了済みprocess objectを生存リークと誤判定しない。既存live/dead対照と実provider launch E2EがPASSする。
- **AC-5255-3**: Unix実binaryテストのlock payload読取りはin-place更新中のEOFを有限に再観測し、完全JSON、permissions、control token、parent exitの既存assertを維持する。恒久的な破損はfailする。
- **AC-5255-4**: 上記だけを変更し、fresh canonical pre-PR検証、必須CI成功、Ready/auto-merge配送の証跡を#5255へ記録する。

### PM transferred acceptance — 2026-10-17 (from Issue #5688)

- **AC-R1**: app_runtime_issue_monitor_configure_profile_saves_global_profile_without_launching and app_runtime_issue_monitor_profile_save_reports_authority_epoch_overflow each pass ten consecutive LLVM coverage-instrumented executions without retry.
- **AC-R2**: Existing profile fixtures exercise the fence's driver-clear prefs write before save and prove that saved results, epoch decisions and unrelated tuning remain correct.
- **AC-R3**: Preserve the original no-panic and exclusive scan-driver contracts from Issue #5688; change no production code or timeout values and run related existing regressions.
- **AC-R4**: CIで新たに露出した app_runtime_issue_monitor_configure_issue_previews_the_pool_head_replacement が、同期profile保存の実時間期限に依存せず、保存成功・Fast mode・preview summary一致を保持する。LLVM計装10連続、通常/縮小、既存2fixtureの受け入れも維持する（FR-001/FR-002）。
- **AC-R5**: 既存記録済み concurrent_repairs_serialize_to_one_fresh_generation が durable Session と SPEC owner cache を前提に、競合順序に依存せず成功1件だけを検証する。loserはAlreadyExistsのCAS/not-corrupt又はbounded writer-leaseのWouldBlock/T-149だけを許容し、InvalidData/unknown-ownerは許容しない。winner・strict ledger・単一auditのowner/generation/repair IDが一致し、通常/縮小/LLVM計装各20反復をretryなしでPASS。production契約・予算は変更しない。

### Issue #5750: stale-pool refusal fixture

- **AC-5750-1**: Refusal and concurrent-pool assertions pass under parallel LLVM instrumentation without elapsed-wall-time dependence.
- **AC-5750-2**: Coverage shard 3/6 passes 10 consecutive executions; record actual platform, inventory and commands.
- **AC-5750-3**: Production deadline values and behavior remain unchanged.

### Issue #5380 delivery prerequisite — Monitor completion fixture

- **AC-5380-CI-1**: The existing last-settings launch test verifies the prepared completion, initial launch-worker registration, toast, closed wizard, feedback context, agent identity and window geometry without the shared fixture's elapsed-time verdict. Preserve dedicated Issue #4803 provider-probe/queued-work assertions and all production budgets.
- **AC-5380-CI-2**: Run the affected and related existing tests in normal and shrink modes, ten consecutive LLVM-instrumented target executions without retries, and hygiene/fmt/scoped Clippy. Record actual platform and commands; do not call isolated passes proof of production latency.
- **AC-5380-CI-3**: Fresh canonical pre-PR and mandatory CI pass at the delivered head, and fetched develop contains it. Remove only the obsolete coverage-time-dependency row. Keep broader SPEC acceptance open.

### Issue #5330 — target remeasurement fixture

- **AC-5330-1**: Record the missing target/map-index root cause on Issue #5330.
- **AC-5330-2**: Preserve real filesystem measurement (8 bytes), failed remeasurement invalidation, and valid recovery (7 bytes), using deterministic scan progress without retries, exclusions, or relaxed production deadlines.
- **AC-5330-3**: Record the isolated test and three consecutive identical full parallel test commands in canonical evidence and the PR, then prove delivery in fetched origin/develop.

### Issue #5823 — callback fixture の決定性

- **AC-5823-1**: 旧fixtureで購読が送信期間より遅れる順序を制御し、イベント未送信を決定的に再現したうえで、購読成立を同期点に修正する。
- **AC-5823-2**: Windowsで当該テスト50回、失敗0、retry0を記録し、関連subscriber testsとhygiene gateを確認する。
- **AC-5823-3**: Issue #3839 が対象としたresolver retry testとの差を説明し、Ready PR・必須CI・origin/develop包含で配信を確認する。

### Issue #5371 — Board rollover fixture acceptance slice

- **AC-5371-1**: The existing rollover/partial-append fixture preserves all entry, cursor, retry and manifest assertions using HANG_GUARD; its resolved coverage_time_dependencies.txt row is removed.
- **AC-5371-2**: The existing prompt-tail tests, deadline-expiry control and hygiene gate pass, with fmt/scoped strict Clippy and fresh canonical pre-PR evidence. No new test infrastructure or production edits.
- **AC-5371-3**: A Ready PR passes required CI and auto-merges; fetched origin/develop contains the fix before delivery is claimed. Keep the broader SPEC open.

### Issue #5864 — nightly Windows regressions (2026-10-21)

- **AC-5864-1**: Distinguish native tray ACK event time from asynchronous log observation in the existing native measurement; retain 500ms response, 2s readiness and 600s dispatch observation budgets. Missing or invalid measurements remain failures.
- **AC-5864-2**: Preserve 128 missing-worktree Session rendering and zero Git invocations, replacing the synchronous fixture's elapsed verdict with existing shared-loader/build work counts. No production scheduling or deadline changes.
- **AC-5864-3**: Verify the delivered metadata cache regressions, changed fixtures and native Windows tray measurement through fresh canonical verification, Ready auto-merge PR and fetched develop inclusion. Keep broader SPEC criteria open.

### Issue #4777 delivery prerequisite — refresh broker eligibility and host admission (PM 0460 supplement)

- **AC-4777-IC-1**: Preserve the ManualRefreshBrokerClock, old-deadline/before-rest None assertions, the full 30-second quiet reset, exact rest progression, repository identity, desired_epoch and payload assertions. At the eligible post-deadline instant, observe successful host admission using the existing bounded fixture mechanism without advancing the injected clock, adding another submission, or changing production code, thread count, process deadline, thresholds, or hook behavior. Prefer an existing causal event; where no public admission event exists, document why the existing bounded condition observer is needed and keep its existing watchdog bound. An absent claim must still fail.
- **AC-4777-IC-2**: Record the original hook/default failures and review the exact two-hunk candidate independently before editing. Prove that the chosen observation cannot admit a semantically premature/wrong-repository/wrong-epoch claim or hide a genuinely absent claim. Record admission uncertainty separately from clock eligibility; do not assert the unmeasured original root cause as proven.
- **AC-4777-IC-3**: Register and run the two exact cases and three consecutive identical default-parallel whole index_coordinator module executions with retries zero, preserving existing ignored tests and hygiene/fmt/scoped Clippy. Retain actual platform/commands/source fingerprint and every failure. Then pass ordinary commit hooks, the original #4777 final-HEAD canonical matrix/real headed checks and mandatory CI/coverage; confirm normal base inclusion before claiming delivery. These checks do not authorize production performance experiments or weaken existing acceptance.
- **AC-4777-IC-4**: Before implementation, copy this bounded scope and acceptance into the canonical Issue #4777 spec/plan/tasks, read each changed section back, and obtain independent exact review. Stop at a specific owner decision if the minimal repair requires production broker changes, broader infrastructure, another writer's hunk, or a native scope refusal. Do not bypass the Issue Monitor, manufacture a new Work/ECR, repeat the failed comparison beyond its exhausted cap, force/skip hooks, or relabel old failures.

### Issue #7513 — exact Monitor ACK の到達観測

- **AC-7513-1**: 成功ACKを到達条件として観測し、固定sleepや壁時計上限延長だけに依存しない。
- **AC-7513-2**: Coverage計測有効で対象テスト20回連続PASSをPRに記録し、test hygiene gateとfresh pre-PR検証を通してdevelopへ配信する。

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

- test-hygiene-gates（#4551。機序 (A) のゲート一般。本仕様の FR-003 と重なる）

関連する既存 Issue: 過去事例（#3339・#3921・#4055・#4625・#4681・#4708）、インスタンスの owner（#4765・#4958・#5255・#5262・#5330・#5371・#5380・#5669・#5688・#5750・#5823・#5864・#6637 等）、関連 PR #4731・#4751、検証 lease の直列化（#3576、対象外）。

## 設計

原典の成功基準: 負荷モードで実行したとき、期限値の縮小のみを理由に失敗するテストがゼロになること。新規に素の壁時計 deadline を追加すると CI が指摘すること。過去事例の対象テストが移行済みで、許可リストに残るものには理由が書かれていること。本仕様の着地後に同種の Issue が新規に起票されないこと（次の再発が出たら本仕様を再開する）。

追補節の要約（いずれも原典 artifact 内の記録。受け入れは各 owner Issue が保持）: 2026-09-28 の対照実験で「同一テストが Rust コードを一切変更していない PR でも落ちる」ことが示された。壁時計「予算」も同じクラスであることが追補された。#4765 対応記録（2026-09-30）では transport 共有 helper の待機を事象同期へ移し、AC-7 相当の配送が PR #4960 で着地した。#4958 family（2026-10-03）は coverage 集計の分母を現行 executable 集合だけに限る是正。FR-002 priority completion targets（2026-10-06、PM decision）は blocking fixture 3 件を FR-002 の優先完了対象に割り当て、完了タイミングを因果的な事象・worker 完了へ置き換えることを定めた。PR #5107 の配送確定（2026-10-07）、#5262／#5255（AC-5255-1〜4）／#5613／#5669（FR-002／FR-003 の実装 gap として hygiene gate 拡張を含む）／#5688 transferred acceptance（2026-10-17）／#5750（AC-5750-1〜3 は原典で未チェック）／#5380（AC-5380-CI-1〜3）／#5330（AC-5330-1〜3 は原典で未チェック）／#5823／#5371／#5864 の各インスタンス節が続く。#4777 の配送前提として本仕様側の是正が参照された節、#6637 の節、PM wake outcome への予算注入 slice（2026-11-07）、Parent remediation verified head（2026-11-08）の記録がある。Issue は open のままで、インスタンス単位の配送と全体の受け入れは分けて扱われている。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #4740 から転記（#8148 第12弾）。
- v1 r2（2026-12-08、#8149）：原典（Issue #4740 の spec コメント 5878324639）の現行版に ID つきの定義行があり本ファイルに定義行が無かった 34 件（機能要件 FR-5823-1 と、個別インスタンス節の受け入れ基準 33 件）を、原典の ID と文面のまま追加した。既存の行は変更なし。
- v2 r1（2026-12-09、#8149）：原典（Issue #4740 の spec コメント 5878324639）と箇条単位で照合し、件数（「過去 7 件」）が落ちていた FR-005 を原典の文面へ差し替えた（差し替え 1 件、追加 0 件）。ほかの行は変更なし。
