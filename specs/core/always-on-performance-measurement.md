---
id: always-on-performance-measurement
title: 常時パフォーマンス計測基盤 — UI 応答・operation 実行時間・メモリの永続計測とパフォーマンスバジェット
area: core
version: 3
revision: 1
status: current
depends_on:
  - runtime-health-status-strip
issues:
  - 3700
  - 8812
supersedes_issues:
  - 3700
---

# 常時パフォーマンス計測基盤 — UI 応答・operation 実行時間・メモリの永続計測とパフォーマンスバジェット

> 転記注記: 原典は Issue #3700 のコメント格納型 SPEC（現行形=コメント ID 5863106503、2026-09-28 再掲。基底＋2026-09-09 Amendment（#3808）＋#4292 Amendment＋2026-09-28 front door 予算（#4730）＋#5230 diagnostic slice を内包）。FR-001〜FR-017 は原典 ID を保持し、原典に ID のない #4730 の予算要件と #5230 の診断要件群に FR-018〜FR-021 を新規付番した（対応は下記の各行と specs/MIGRATION.md）。受け入れシナリオ 1〜7 を AC-001〜AC-007 へ、AC-3808-1〜5 を AC-008〜AC-012 へ、AC-4292-1〜4 を AC-013〜AC-016 へ、#5230 の Acceptance を AC-017 へ対応づけた（原典のチェック欄は持ち越さない）。原典に独立した非機能要件の節はないため「なし」と明記する（数値予算は FR-005／FR-009／FR-016／FR-018 に含まれる）。状態注記: Issue は completed でクローズ。ただし #4292 Amendment は原典自体が Spec Status: IMPLEMENTATION-GAP と申告し、#5230 は AC-1 の診断 slice のみで AC-2／AC-3（freeze 原因の特定）は未了のままであることを記録する。

## 目的と対象範囲

gwt には計測基盤が部分的にしか存在しない。Runtime Health poller（SPEC-3107、`crates/gwt/src/runtime_health_poller.rs`）は常時 5 秒間隔で全 runtime プロセスの CPU/メモリを取得するが、ステータスストリップへの表示のみで一切永続化されない。UI Trace 診断（`crates/gwt/web/ui-trace-profiler.js` / `ui-trace-wiring.js` / `crates/gwt/src/app_runtime/ui_trace.rs`）は pointer/render/terminal イベントを `performance.now()` 付きで記録しサニタイズ済み JSONL を保存できるが、手動の Start/Stop によるオンデマンド動作で常時は動かない。frontend_action_log（SPEC-3064）はユーザー操作の監査ログであり所要時間を持たない。

その結果、(1) 計測値の履歴が残らず傾向分析ができない、(2) アクション実行速度（gwtd operation の所要時間、frontend→backend round trip）はどこにも計測されていない、(3) 「これを超えたら改善が必要」という規範的な最低基準値が存在しない、(4) CI に perf 回帰テストがない。過去の perf バグ（#3629 / #3611 / #3264 / #2694 / #2725 / #3351）はすべてユーザーの体感報告による事後発見だった。

本 SPEC は、gwt 稼働中に常時パフォーマンスを計測・永続化し、業界標準（RAIL モデル）に基づくパフォーマンスバジェットを CI テストと実行時検知の両方で強制する基盤を導入する。

重要な制約として、#3264 は監視・計測自体が GUI event loop を飽和させた事例である。計測は軽量・自己予算制御・継続超過のみ記録を前提とし、計測が新たな perf バグにならないことを要件に含める。

## 対象外

- 外部 APM・テレメトリサービスへの送信（データはローカルのみ。ネットワーク送信は行わない）
- GUI での時系列グラフ可視化（必要になれば別 SPEC）
- violation からの Issue 自動起票
- 既存ログ・過去データの遡及分析やインポート
- SQLite 等の DB 導入（DB なし設計方針を維持し、JSONL のみ）
- 2026-09-09 Amendment の境界: #4143 の復元ポリシー変更を本 PR に混在させない（#4143 は復元対象選別の独立した後続・関連 owner）
- #4292 Amendment の対象外: GUI、個別処理の高速化、既存ログの再計算
- #5230 slice の対象外: PM/Monitor/execution authority 契約や frontend presentation の変更

## 用語

- **perf sample**: 1 回の計測値。系統（UI 応答 / op duration / リソース）、対象名、数値、時刻を持つ
- **perf budget（最低基準値）**: 系統・対象ごとの規範的な上限値。RAIL モデル等の業界標準に基づき初日から適用する
- **violation（継続超過）**: perf budget の超過が平滑化条件（N 回連続または T 秒継続）を満たした状態。単発の超過は violation にしない
- **perf ログ**: `~/.gwt/logs/perf/` 配下の日次 JSONL ファイル。perf sample と violation を永続化する
- **計測自己予算**: 計測系自身が消費してよい CPU 負荷の上限。超過時はサンプリングレートを自動で下げる
- **kill switch**: 設定による計測全体の無効化手段

## 振る舞い

Primary User Story（原典）: gwt の開発者・ユーザーは、gwt を普段どおり使っているだけで UI の反応速度・アクションの実行速度・メモリ使用量が自動で記録され、あとから「どこがいつから遅くなったか」を数値で確認できる。基準を下回る劣化は CI で develop 到達前に落ち、実環境でのみ現れる劣化は violation として記録され PM が根拠付きで Issue 化できる。具体的な受け入れシナリオは受け入れ基準 AC-001〜AC-007 のとおり。

起動フェーズ計測（2026-09-09 Amendment）の振る舞い: 起動後に直近の起動内訳を問い合わせると、同一プロセス起動 ID に属するフェーズだけが返り、復元件数と各フェーズの開始オフセット・所要時間を比較できる。初回描画、canvas-ready、復元キュー drain、PTY 作成、入力可能時刻を区別し、ユーザーが実際にキーを押すまでの待ち時間を time-to-interactive に含めない。復元ターミナルでは frontend の初回 fit 完了と backend の入力受付用 PTY writer 登録の両条件が成立した時刻を記録する。通知の到着順に依存せず、未成立は未計測として表す。初回描画は初回 workspace 表示後の描画機会を確認して通知する。従来の canvas bounds 通知を描画完了と読み替えない。ブラウザが接続されない起動や index 未準備は欠測を明示する。

## 機能要件

- **FR-001**: UI 応答・描画時間の常時サンプリングを導入する。既存の `ui-trace-profiler.js` の計測経路（`traceMeasure` 等）を常時オンの軽量モードとして拡張し、新規の並行計測基盤を作らない
- **FR-002**: gwtd operation の実行時間（受信から応答まで）と frontend→backend round trip の計測を導入する
- **FR-003**: プロセス CPU/メモリの履歴永続化を導入する。データ源は既存 Runtime Health poller（SPEC-3107）のスナップショットを再利用し、ポーリングを二重化しない
- **FR-004**: perf sample / violation を `~/.gwt/logs/perf/` の日次 JSONL に永続化し、保持期間（既定 30 日、設定で変更可能）を超えたファイルを自動削除する
- **FR-005**: RAIL モデルに基づく perf budget を定義する: UI 操作応答 100ms、描画フレーム 16ms、gwtd read 系 op p95 100ms、mutation 系 op p95 500ms、launch/build 系 op は個別上限または明示除外。メモリは既存 heat 閾値（WARN 1GB / HOT 2GB per process）を流用する。budget はコード内定数を既定とし、設定で上書き可能にする
- **FR-006**: budget 超過の平滑化を実装する。violation は N 回連続または T 秒継続の超過のみ記録し、単発スパイクを除外する
- **FR-007**: gwtd に perf 系 operation を追加する: `perf.summary`（期間・系統・対象フィルタ付きの p50/p95/最悪値集計）と `perf.violations`（超過一覧）
- **FR-008**: CI perf 回帰テストを追加する。判定は同一 run 内の相対基準（比率）を中心とし、絶対値は「明らかに異常な上限」のみに限定する（CI マシンの性能揺らぎによる flaky 化防止。#3699 の教訓）
- **FR-009**: 計測自己予算を実装する。計測系の CPU 負荷が上限（既定 1%）を超えたらサンプリングレートを自動で下げる。設定の kill switch で計測全体を無効化できる
- **FR-010**: perf ログの内容は既存 UI Trace の sanitize 契約（`ui_trace.rs` の BLOCKED_FIELDS、160 文字キャップ等）を踏襲し、端末ペイロード・入力内容・ローカル絶対パスを記録しない
- **FR-011**: violation から Issue を自動起票しない。検知の出口は記録と perf 系 operation による読み取りまでとする（Issue 登録は PM 一本化ルールに従う）
- **FR-012**（2026-09-09 Amendment、#3808）: 起動ごとの相関 ID、プロセス開始時刻、復元対象件数、および process start / runtime init / workspace restore / project state load / browser initialization / canvas-ready / first frame / restore drain / agent PTY start / index runtime ready を構造化して永続記録する。並行フェーズの時間を直列合計しない
- **FR-013**（同 Amendment）: 既存の perf sink と日次 perf ログを拡張する。error ledger と同じホスト永続ログ配下を使い、成功した計測値を error として記録しない。kill switch、保持期間、入力内容・端末ペイロード・絶対パスを記録しない契約を維持する
- **FR-014**（同 Amendment）: 読み取り専用 JSON operation perf.startup が直近の起動内訳、欠測フェーズ、復元件数、適用予算と達否を返す。異なる起動や再接続のサンプルを混合しない
- **FR-015**（同 Amendment）: 画面全体の入力準備とターミナルの入力準備を別指標にする。terminal TTI は起動時の新規 PM と復元端末を含む最初の利用可能なターミナルについて記録し、画面表示のみ・復元 drain のみ・PTY 起動のみで成功としない
- **FR-016**（同 Amendment）: process start → first frame の予算は復元 0 件で 2000ms、復元ありで 5000ms。従来の canvas-ready 3000ms は異なる指標として区別する。TTI の改善前後も必ず記録し、実測前に原因や達成値を推定しない
- **FR-017**（同 Amendment）: 改善前のフェーズ実測から 100ms 以上の同期 I/O を特定し、その処理だけを非同期化または遅延化する。復元選別 → generation reaper → monitor dispatch の正しさを維持する
- **FR-018**（2026-09-28 front door 予算、#4730。転記時に付番）: Windows の isolated HOME / 1500 sessions / 300 worktrees fixture で、process_start→tray_ready は p95 <= 2000ms、tray Open→受付（browser request または起動中表示）は p95 <= 500ms。起動後 0〜10 分の native event loop dispatch は各 500ms 以下。100ms を超えた未完了 handler は終了を待たず event 名付き watchdog 警告を記録する。起動 phase は git spawn 回数/所要時間も記録する。既存 first_frame / terminal budget は維持する。数値完了は同一 fixture の control/treatment と CI 回帰を必須とする
- **FR-019**（#5230、転記時に付番）: A dispatch that remains active for five seconds records a host-scoped `errors.list` diagnostic before its handler returns. Preserve the existing 100ms timing warning. The durable row identifies the dispatch variant, start and detection times, monotonic elapsed duration, GUI PID and compiled version, process RSS and a measured CPU sample (with its sampling interval). Process resources describe the GUI process, not the entire runtime tree. Capture no input payload, terminal content, credential or project path. Extend the existing dispatch watchdog; introduce no new periodic resource poller. The existing health poller remains the periodic resource owner. A long-stall diagnostic may take an on-demand current-process sample on the watchdog thread, with explicit sampling timing. Establish a valid CPU counter baseline before timing the measured interval, including cold process counters on Windows; a busy-interval regression must reject a value averaged since boot. OS and ledger I/O must occur outside the mutex used by GUI dispatch guards so diagnostic work cannot create another UI stall. Fast dispatches must not create error records; long-stall reporting must continue after the existing initial timing warning.
- **FR-020**（#5230 diagnostic reliability、2026-10-11。転記時に付番）: The initial 100ms tracing warning must not prevent the watchdog from reaching its five-second durable report when a logging subscriber blocks. Dispatch timing warnings through a bounded, nonblocking handoff to one warning worker; keep the existing watchdog as the only observer and on-demand resource sampler. The GUI must not wait for the warning worker during shutdown. A regression deliberately blocks the initial warning, advances the active dispatch duration, and proves durable reporting and guard completion still progress. This fixes AC-1 observation reliability; it is not proof of the original Windows freeze cause (AC-2/3). Changed-file boundaries remain unchanged.
- **FR-021**（#5230 diagnostic ledger contention、2026-10-13。転記時に付番）: The on-demand stall append must not wait indefinitely for another errors.lock holder, because watchdog shutdown joins its observer. Set a two-second lock-wait deadline with the existing ScopedOperationDeadline immediately before append. If contention outlasts that deadline, return the failure to the bounded warning worker; do not introduce another worker, retry loop, polling source, or a shared ledger policy change. Existing successful host persistence remains required. This addresses AC-1 diagnostic reliability, not proof of the original freeze cause.

- **FR-022**（#8812）: Issues の起動要求ごとに既存の配信 ID を起動 ID として使い、初回送信、子プロセス起動、hook 受信、認証結果、作業開始の確定と失敗区分を時刻付きで関連付ける。保存失敗は要求と正本の取引 ID、複製段階、次回の読戻しと照合できること。認証前の観測を作業確定の根拠にしない。本文、画面、認証情報は記録しない。既存ログの保持・容量・書込み方針を維持する。
- **FR-023**（2026-12-25、全体のモックの反映）: アプリ設定の Measurement から、計測の有効／無効（kill switch、FR-009）と保持期間（FR-004）を変えられるようにする。保持期間は 7／30／90／365 日から選ぶ。設定ファイルで別の日数や「消さない」（0）を決めている時は、その値も候補に出し、選び直すまで変えない。変更は `[perf]` に保存し、動いている gwt 本体の計測に再起動なしで効く。止めても、既にある記録は消さない。保持期間を縮めると、超えた日の記録は消える。このことを操作の前に画面に書く。

### #4292 Amendment: プロセスをまたぐ継続超過検知（実行 owner は #4292）

FR-006 の単発除外を維持し、プロセス寿命による検知漏れを修正する:

- 同じホストの perf ログへ複数の gwtd/GUI runtime が順に記録した search、startup、operation の超過は、同じ target の連続列として評価する。通常値で reset し、3 回連続または最初の超過観測から 2 秒で violation を記録する。サンプル間の空白時間は既存の時間条件を変更しない
- 検知状態は既存 PerfStore 配下へサイズを制限して保存し、同時 writer を排他する。ログ全体の再走査を hot path に入れず、自己予算・kill switch・未確立 HOME への無書込みを維持する。状態破損や I/O 失敗時は本体処理を失敗させない
- perf.summary は route 個別予算と operation 共通 read/mutation 予算の出所を区別し、共通値を operation 個別調整済みとは表示しない。個々の operation 予算の調整は本 Issue の対象外
- 未計測 route を含む監視対象と operation 共通ルールを出力する。旧 collector 記録と共有検知を通過した新記録を区別し、旧ログの violation ゼロを回帰不在の証拠にしない。過去ログを遡及して書き換えない
- #3808 は同じ PerfSink を利用できるが、フェーズ計測や起動予算追加は本変更に含めない。summary の p95 超過は平滑化成立とは別の指標として維持する

## 受け入れ基準

- **AC-001**（原典 シナリオ 1・常時収集）: Given gwt が通常稼働している、When ユーザーが UI 操作・ウィンドウ描画・gwtd operation を行う、Then UI 応答時間・描画時間・op duration・プロセス CPU/メモリが自動でサンプリングされ `~/.gwt/logs/perf/` の日次 JSONL に永続化される
- **AC-002**（原典 シナリオ 2・ローテーション）: Given perf ログに保持期間（既定 30 日）を超えた日次ファイルがある、When ローテーション処理が走る、Then 超過分が自動削除され、期間内のファイルは残る
- **AC-003**（原典 シナリオ 3・実行時検知）: Given ある操作の所要時間が perf budget を N 回連続で超過した、When 平滑化条件を満たす、Then violation が perf ログに記録され、gwtd の perf 系 operation（`perf.summary` / `perf.violations`）で期間指定の集計（p50 / p95 / 最悪値）と超過一覧が取得できる
- **AC-004**（原典 シナリオ 4・CI perf 回帰テスト）: Given 代表操作の相対基準テストが CI に存在する、When 意図的に劣化（例: 描画を数倍化）させた実装でテストを実行する、Then テストが RED になる。劣化のない実装では GREEN
- **AC-005**（原典 シナリオ 5・計測自己予算）: Given 計測系の CPU 負荷が自己予算上限を超えた、When 次のサンプリング周期になる、Then サンプリングレートが自動で下がり、計測起因で PERF HOT 状態にならない。また設定の kill switch で計測全体を無効化できる
- **AC-006**（原典 シナリオ 6・PM 巡回）: Given 直近の perf ログに violation がある、When PM が gwtd の perf 系 operation を実行する、Then 対象・件数・悪化傾向が機械可読で得られ、根拠付きで Issue 登録の判断ができる
- **AC-007**（原典 シナリオ 7）: Given 一時的なスパイクで 1 回だけ budget を超過した、When 平滑化条件を満たさない、Then violation は記録されない（sample としては記録される）
- **AC-008**（原典 AC-3808-1）: 必須フェーズと復元件数が同一起動 ID で永続化され、perf.startup で取得できる
- **AC-009**（原典 AC-3808-2）: first frame / canvas-ready / shell TTI / terminal TTI / restore drain / PTY start を混同せず、欠測も区別できる
- **AC-010**（原典 AC-3808-3）: 改善前後の実測を #3808 と PR に記載し、支配的な同期処理を根拠付きで改善する
- **AC-011**（原典 AC-3808-4）: 復元 0 件 2 秒・復元あり 5 秒をローカル計測スクリプトで検証でき、超過・欠測では失敗する
- **AC-012**（原典 AC-3808-5）: 関連 Rust/JS テストと実 Chromium headed dark/light 検証を実行し、console/page error がない
- **AC-013**（原典 AC-4292-1）: 複数 runtime の search/startup/operation 超過が日次ログと perf 読み取りに記録され、単発スパイクと正常値 reset の回帰がない
- **AC-014**（原典 AC-4292-2）: 実ログと呼び出し箇所で仮説 2・プロセス寿命による state 消失を説明する
- **AC-015**（原典 AC-4292-3）: operation の共通予算を個別調整済みと区別できる
- **AC-016**（原典 AC-4292-4）: 監視範囲、未計測 route、旧 collector 記録の制約を出力から確認できる
- **AC-017**（原典 #5230 Acceptance）: deterministic threshold tests と worker/host-ledger regression が、dispatch がまだ active な間の報告、fast dispatch で error が出ないこと、必須 metadata と reporter がブロックされても GUI guard が進むことを証明する。これらの nonignored tests を必須 Windows CI path で実行する。本診断 slice は #5230 AC-1 を対象とし、元の freeze 原因と原因固有の回帰（AC-2/3）は相関する production evidence が証明するまで open。AC-4 は既存の remote heartbeat/expiry 診断で充足し、claim policy は変更しない

- **AC-018**（#8812）: 実行中の表示だけが続く場合に、入力待ちを示す画面、hook の未観測、認証拒否、認証後の確定待ちを区別できる。根拠が足りない場合は不明として扱う。再試行を別の起動と混同せず、正本保存前と複製中の失敗を区別し、次回観測した取引と照合できる。
- **AC-019**（FR-023）: 画面で計測を止めると、再起動なしで新しい記録が増えなくなり、既にある記録は残る。もう一度有効にすると記録が続く。保存した値は次の起動でも同じ。（検証方法：Rust のテスト）

## 非機能要件

なし（原典に独立した非機能要件の節はない。数値と計測条件は FR-005／FR-009／FR-016／FR-018 が担う）

## 依存仕様

- runtime-health-status-strip（#3107: Runtime Health poller。CPU/メモリのデータ源として再利用）
- monolith-file-decomposition（#3064: frontend_action_log。UI 操作の監査ログ・sanitize 前例）
- #3264（監視自体が GUI を飽和させた事例。FR-009 の根拠）
- #1705（旧 profiling 基盤構想。closed・現 UI Trace が実質後継）
- #3699（perf テストの絶対値 grace による flake。FR-008 の根拠）
- 実行 owner の分担: 起動フェーズ計測の追加は #3808、プロセスをまたぐ継続超過検知は #4292、front door 予算は #4730（経路 inventory は #3820）、dispatch stall 診断は #5230（SPEC #3820 と Issue #5187/#5208 は reference-only）

## 設計

原典の成功基準（検証方法として記録）: `cargo test -p gwt --lib` と `cargo test -p gwt --bin gwt` が GREEN（app_runtime 配下は `--bin gwt` ターゲットにのみ存在するため両方実行する）。`node --test` の web テストが GREEN。`cargo fmt --all -- --check` / `cargo clippy --workspace --all-targets --all-features -- -D warnings` / `cargo doc --workspace` が GREEN。CI perf テストが、劣化を注入した実装で RED・注入なしで GREEN になることをデモできる。計測を有効にした通常稼働で、計測系プロセス起因の PERF HOT（CPU 100% / メモリ 2GB 超）が発生しない。`perf.summary` / `perf.violations` の回帰テストが GREEN。保持期間超過ファイルの自動削除の回帰テストが GREEN。

Issue #4292 Amendment の変更境界（原典）: 対象は `crates/gwt/src/perf/{global,store,smoothing,mod,record,summary,budget,route}.rs`、`crates/gwt/src/cli/perf.rs`、および必要な既存 perf テスト。関連 Rust テスト、プロセス間実測、format、strict clippy、diff を確認する。

Issue #5230 slice の変更ファイル境界（原典）: `crates/gwt/src/dispatch_watchdog.rs`、`crates/gwt/src/main.rs`（特定の frontend variant labeling のみ必要な場合）、`crates/gwt-core/src/error_ledger.rs`（diagnostic kind）、`.github/workflows/test.yml`（Windows test selection）。

実装参照（原典 Related Artifacts）: `crates/gwt/src/runtime_health_poller.rs` / `crates/gwt/src/app_runtime/ui_trace.rs` / `crates/gwt/web/ui-trace-profiler.js` / `crates/gwt/web/ui-trace-wiring.js`。

## 変更履歴

- v3 r1（2026-12-25、#7007、全体のモックの反映）計測の有効／無効と保持期間を、設定画面から再起動なしで変えられるようにした（FR-023、AC-019）。
- v2 r2（2026-12-20、#8812）起動 ID による初動と保存失敗の診断を追加。

- 2026-12-04: Issue #3700 から転記（version 1, revision 1）
- v2 r1（2026-12-08、#8149）：原典（Issue #3700 のコメント 5863106503）と照合し直した。FR-019〜FR-021 の 3 件を原典の全文（英文のまま）へ差し替えた（v1 の和訳は、on-demand sample と CPU counter baseline、GUI dispatch guard の mutex 外での I/O、fast dispatch の扱い、回帰試験の定め、AC-1 に限る旨の文が落ちていた）。振る舞いの起動フェーズ計測に、2026-09-09 Amendment の受け入れシナリオから落ちていた 1 句と 1 箇条を戻し、対象外に #4143 の境界を 1 項目足した。
