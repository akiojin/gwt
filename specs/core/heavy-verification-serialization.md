---
id: heavy-verification-serialization
title: 重量級検証の直列化 — ホスト単位 verification lease と push 移譲による偽 FAIL・ポーリング浪費の根絶
area: core
version: 6
revision: 2
status: current
depends_on:
  - semantic-search-infrastructure
issues:
  - 3576
  - 8687
supersedes_issues:
  - 3576
---

# 重量級検証の直列化 — ホスト単位 verification lease と push 移譲による偽 FAIL・ポーリング浪費の根絶

> 転記注記: 原典は Issue #3576 のコメント格納型 SPEC（現行形=コメント ID 5936497486、2026-10-01 再掲。基底（2026-08-14 起票）＋2026-09-12 PM 裁定＋子 Issue 群の追補節（#4169／#4196／#4666／#4789／#4901／#4823／#4953／#4969／#4982／#4970／#5035／#5103／#5085／#4496／#7360）を内包。plan／tasks は別 artifact で転記対象外）。基底の FR-1〜FR-7 は FR-001〜FR-007 へ対応づけ（FR-2b は原典 ID のまま保持）、追補の FR-C1〜FR-C5／FR-4196／FR-4666-*／FR-4901-*／FR-4823-*／FR-4496-1／FR-7360-1 は原典 ID を保持した。原典に ID のない要件ブロックには FR-008〜FR-021 を新規付番した（対応は specs/MIGRATION.md）。受け入れ基準は文書順に AC-001〜AC-047 へ対応づけた（原典のチェック欄は持ち越さない）。英語散文の追補節（#4982／#4970／#5035／#5103／#5085）は規範内容を保った要約形で転記した。**差異注記: 2026-09-12 PM 裁定は旧 US-1／US-3、FR-002／FR-003／FR-004／FR-007、AC-002／AC-003／AC-005／AC-006／AC-009 の矛盾する記述に優先する（旧記述は経緯として保持）。** 状態注記: Issue は closed/completed（2026-09-21 PM 裁定で残件を #4528 へ切り出してクローズ。その後 2026-10-01 に spec artifact が再掲された）。

## 目的と対象範囲

同一ホスト上で複数の worktree が同時に重量級検証（`cargo test --all-features`、`cargo llvm-cov`、headed Playwright、`verify.run` matrix）を走らせると、CPU 飽和により wall-clock 依存 fixture が偽 FAIL を出し、coverage 計測も汚染される。gwt は verification をこれで直列化していない。ただし **ホスト単位の heavy lease 自体は既に存在する**（`crates/gwt-core/src/index_coordinator.rs`、SPEC #1939 Phase 70 / Issue #3264）。`~/.gwt/runtime/index-coordinator/heavy.lock` が index 系の重量級ジョブをホスト単位で直列化しており、PID 非依存の liveness と待機者の非ポーリング登録も実装済みである。欠けているのは機構そのものではなく、**verification をその claimant にする拡張**である。

2026-08-14 に PM が手作業のトークン制（Board への `TOKEN START` / `TOKEN DONE` 投稿）を発明して凌いだが、その運用で以下の実害が観測された。

| 事象 | 実測 |
|---|---|
| 並列実行による偽 FAIL | #3547 の 900ms fixture が PM の pre-push coverage と並走して失敗。単独再実行で PASS |
| 外部からの停止で検証記録が無効化 | #3566 の record `vrr-084994f48b3b4b09922989e1c2e442c1` が `status.code=None`（exit -1）。全 test summary は PASS 済みだった |
| 移譲シグナルの誤用 | PM が PID 消滅を matrix 完了の代理シグナルとし、#3547 の headed visual phase 途中で移譲。#3547 は再取得待ちのまま |
| 待機 agent のポーリング浪費 | #3569 / #3557 / #3504 の 3 pane が同時に `sleep 45; ps -p <#3566 の PID>` を実行。#3569 は 26 分以上継続 |
| トークン違反の常態化 | #3557 が 6 回違反。PM に強制手段が無く、kill してもハーネスが 1 秒で再起動する（PID 23687 停止 → 1 秒後に PID 50118） |
| PM 自身の違反 | PM の release push の pre-push hook が full coverage を起動し、トークン保持者の計測を汚染 |

つまり「直列化が必要」という要件は実証済みで、欠けているのは機構である。

## 対象外

- 2026-09-12 PM 裁定の対象外: 並列枠増加、CPU 利用率による自動解放、TTL 短縮、別 lease store、PM queue 上書き、runner 自身の中断 record void 化。従来 Phase 2/3 残件をすべて完了したとは扱わない。今回の復旧は Work 状態を手編集しない
- #4666 の対象外: 強制中断、排他並列化、予約/FIFO の変更、新 ETA 推定器、GUI
- #4789 の対象外: #4867 の holder 操作権限は別配送とする
- #4901 の対象外: 新 store、PM 停止操作、TTL/FIFO 変更、GUI
- #4823 の対象外: 新 scheduler、Light limiter、部分 matrix resume、GUI
- #4953 の対象外: lease/FIFO・plan hash・trivial admission・UI
- #5103 の対象外: verification capacity/resource policy、external signal sender diagnosis、PM/Work authority repair、broad daemon stop operations、GUI 変更
- #5085 の対象外: 新しい lease capacity、scheduler、UI、transport protocol
- #4496 の対象外: 公平性、強制解放、store migration、GUI
- #4970 の対象外: target-selection widening、lease/FIFO policy、GUI 変更
- #5035 の対象外: 新しい lease store、scheduler、FIFO policy、GUI、artifact restoration mechanism、partial PASS admission

## 用語

- verification lease: ホスト単位で重量級検証の排他を保証する lease。既存 `IndexCoordinator` の heavy lease を基盤とする
- canonical verification: verify.plan に対応する証跡を verify.run が記録する実行（2026-09-12 PM 裁定で導入された限定義）
- claimant: lease の取得を要求する検証実行者
- void: 外部要因で中断された検証記録を FAIL と区別する分類
- deferred: host admission が検証を後回しにした状態（未完了・非 PASS の record として保持される）
- FIFO 予約: 待機列の先着順予約。予約 TTL と優先度を持つ

## 振る舞い

- US-1（重量級検証の排他取得）: エージェントが重量級検証を開始しようとすると、ホスト単位の lease を取得する。他が保持していれば待機列に入り、取得できるまで開始しない
- US-2（完了シグナルの一意化）: lease の解放は明示的な解放操作のみで起き、PID の消滅や pane の見た目では起きない
- US-3（違反の検出と可視化。廃止済み：2026-09-12 の PM 裁定で範囲の外）: lease を持たずに重量級コマンドを起動した場合、検出して当該 agent と PM に通知する
- US-4（PM 主導の順序制御。廃止済み：2026-09-12 の PM 裁定で範囲の外）: PM は待機列の順序を明示的に並べ替えられる

具体的な受け入れシナリオは受け入れ基準 AC-001〜AC-009 のとおり。なお 2026-09-12 PM 裁定により、排他の実効範囲は canonical verification の実行時間に限定される（FR-C1〜FR-C5）。

## 機能要件

### 基底（2026-08-14）

- **FR-001**（原典 FR-1）: ホスト単位（プロジェクト単位ではない）の verification lease を提供する。共有資源は CPU であり、リポジトリ境界では守れない
- **FR-002**（原典 FR-2）: lease は TTL を持ち、保持者は延長できる。既定 TTL は 45 分（PM 運用実績値）（廃止済み、2026-12-25 に明記：2026-09-12 の PM 裁定（FR-C1〜FR-C5）で、排他は `verify.run` の実行の間だけに限った。手で枠を取って延長する形と TTL は使わない。削除せず明記して残す）
- **FR-002b**（原典 FR-2b）: lease は既存 `IndexCoordinator` の heavy lease を基盤とし、lock order（target job → heavy）を崩さない
- **FR-003**（原典 FR-3）: 解放時、待機列の先頭に push 通知を送る。待機 agent は heavy runner を監視しない
- **FR-004**（原典 FR-4）: 重量級コマンドの検出は既知パターン（`cargo test --all-features` / `cargo llvm-cov` / headed Playwright / `verify.run`）で行う（廃止済み、2026-12-25 に明記：2026-09-12 の PM 裁定（FR-C1〜FR-C5）で、排他は `verify.run` の実行の間だけに限った。重量級コマンドの検出と違反の知らせは範囲の外とした。削除せず明記して残す）
- **FR-005**（原典 FR-5）: lease の取得・解放・失効・違反はイベントとして記録し、`verify.run` の record に lease ID を紐付ける
- **FR-006**（原典 FR-6）: 外部要因（PM の kill、ハーネス再起動）で中断された検証記録は「無効」として区別でき、FAIL として集計されない
- **FR-007**（原典 FR-7）: pre-push hook など gwt 自身が起動する重量級検証も lease 対象に含める（PM の違反実例より）

### 2026-09-12 PM 裁定: canonical verification の実行時間だけを排他する

PM 実測では holder PID 69851 が CPU 0.0% のまま保持し cargo build/test が存在しない間も待機者が 2 本いた。PID 79255 には取得イベントだけが残り、解放/失効イベントがない。7 件の新規起動が初回 gwtd build のための取得待ち 15 回で 40〜55 分消費した。canonical verification は verify.plan に対応する証跡を verify.run が記録する実行を指す。道具の初回ビルド、通常の Cargo/TDD/lint、直接の headed 確認、pre-push は canonical 実行として verify.run に含めた場合を除き verification lease 不要とする。

- **FR-C1**: verify.run が実行直前に既存 host-wide kernel lock を in-process で取得し、成功・失敗・エラー時の実行終了とともに解放する。待機中は heavy lock を保持しない。通常プロセスの走査による drain 待ちは行わない
- **FR-C2**: 同一 worktree でも別 verify.run の保持を自分の事前取得とみなさず、同一/別 worktree とも canonical 実行を直列化する。既存 FIFO 予約と index coordinator の lock order は維持する
- **FR-C3**: 作業を持たない detached holder の新規生成を停止する。verify.lease.acquire/hold/extend は state を作成・延命せず、verify.run と非 canonical 作業の直接実行を案内する明示エラーにする。旧 holder の status/release は移行用に維持する。PID/CPU 推測で他者を強制解放しない
- **FR-C4**: owner が外部終了した際は kernel lock 解放で即座に取得可能とする。次の status/取得時に残存 ticket をロック保有下で検出し、異常終了を示す理由付き解放イベントを一度記録する。PID 生存監視は用いない。runner 中断の VerificationRunRecord void 分類は後続として残す
- **FR-C5**: coordination canonical source、PM guidance、Execute/Verify skill と README の案内を同期する。初回 gwtd build のために別 gwtd/手動 lease を要求しない。ユーザーの明示指示が配信 guidance に優先する

### 子 Issue 群の追補

- **FR-008**（Issue #4169、転記時に付番）: 同優先度の verification claimant は有効な予約中も待機順で取得する。deferred 後や bounded polling 間隔に後続・新規 claimant が追い越さない。予約の既存 TTL と優先度は維持する。deferred 応答は現在の待機位置を含む。既存 FIFO 契約の未達修正であり、push 通知や PM 順序変更は本 Issue の対象外
- **FR-4196**（Issue #4196）: canonical verify.run は実行前に commands の対象範囲を判定する。単一 named target、または明示した単一 package の lib target は light とし host lease を取得しない。workspace/all-features/all-targets、複数 package/target、glob、未知コマンドは heavy とする。既存の authority 検査と通常開発コマンドの lease 不要契約、CPU cap relief は維持する
- **FR-4666-1**（Issue #4666）: canonical holder は 30 秒ごとに実行開始時に取得した対象 command PID とその子孫だけを既存 HolderProbe で観測し、CPU 増分（既存 0.5% 閾値）または process turnover を確認して、進捗がある場合だけ自身の lease 期限を 45 分先へ renew する。単一 command が初回 TTL を超えても機能する。生存のみ・unknown・停止は更新根拠にしない。期限切れは強制中断・排他解放の許可ではない
- **FR-4666-2**（Issue #4666）: pending >= 3 を 5 分間連続観測したら、errors.list から読める verification_congestion 記録を一度生成する。30 秒間隔の観測であり、閾値未満・観測失敗・60 秒超の観測途絶・時計逆行で持続判定をリセットする。直近の観測状態を host coordinator 領域に原子的に保存し、holder 交代でも継続観測を引き継ぐ。自動介入はしない
- **FR-4666-3**（Issue #4666）: 残 command 数と既存 ETA 経路を維持する。異種 command の平均値は大きく変動するため、新推定器は導入せず参考値として扱う。TTL は完了時刻の保証ではない
  - AC3 補足（原典）: 同じ daemon の別 light verification を renew 根拠に含めない。既存 spawn 結果の PID を command scope 中だけ共有し、終了時に RAII で clear する。観測中に対象 PID が変わった場合も renew しない。新 daemon protocol は不要
- **FR-009**（Issue #4789、転記時に付番）: 実コマンドの開始前に同じ session/owner/HEAD/lease に束縛された未完了 record を正式 store に保存する。実行中・中断は旧 PASS を再利用できず、quarantine/adjudication で完了扱いにできない
- **FR-010**（Issue #4789、転記時に付番）: 本体 SIGTERM/SIGKILL により最終結果が保存されない場合、本体外の EOF 観測で同じ record_id の未完了記録だけを中断へ確定する。正確な信号番号が観測不能なら unknown とし推測しない。完了済み／後続 run の記録を上書きしない
- **FR-011**（Issue #4789、転記時に付番）: `.gwt/tmp/verify-run.json` は本 Issue で追加する表示用ミラーとし、既存 `.gwt/skill-state/verification-run.json` および machine-local trusted copy が示す record を原子的に出力する。agent の stdout リダイレクトは証跡の正本にしない
- **FR-012**（Issue #4789、転記時に付番）: execution.status 相当の evidence 診断で未実行・実行中・中断を区別し、中断をテスト FAIL と混同しない
- **FR-013**（Issue #4789、転記時に付番）: AC-2 の orphan lease release reason は既存の仕組みをそのまま使う。lease の TTL・poll・batch・scheduler は変更しない
- **FR-014**（Issue #4789、転記時に付番）: Agent guidance は共有名や pattern による kill を禁止し、自ら起動した正確な PID の指定を要求する
- **FR-4901-1**（Issue #4901）: TTL を延長済みでその期限が有効な canonical holder は、CPU/子プロセス観測が orphan/stalled でも回収しない。初回観測前および終了直前に更新を確認する。期限切れだけでは終了許可にならず、従来の同一 project・同一 owner・2 回の回収可能観測・非空 reason が必要。進行中の renewed holder を終了する例外は導入しない
- **FR-4901-2**（Issue #4901）: 認証済み watchdog が検出した外部終了を同一 HEAD で連続 2 回記録したら、3 回目の verify.run をコマンド開始前に実行基盤障害として拒否する。plan 登録や未 commit 差分で回数をリセットしない。通常完了・HEAD 変更で連続性をリセットする
- **FR-4901-3**（Issue #4901）: 回帰は模擬 reclaimer と認証済み中断遷移を使い、実 process kill や長時間待機を追加しない
  - review clarification（原典）: lease event ledger は best-effort のため、更新状態は ticket の expiry と同一 atomic write で記録する。旧 ticket で更新有無が不明な場合も有効 TTL 中は回収を拒否する。watchdog 未決着 Running は後続 run で上書きせず、終了確定待ちとして拒否する
  - recovery clarification（原典）: runner と watchdog の双方が消失した場合に Running 拒否を恒久化させない。verify.run は trusted write lease 下で認証済み Running を読み、既存 host PID probe が runner 死亡を確認した場合だけ外部中断へ確定し、回数を維持して 1 加算する。生存・不明は拒否を維持する。遅延 watchdog は確定済み状態を再加算しない。実 process kill や時間待ちなしでこの復旧と二重計上防止を検証する
- **FR-4823-1**（Issue #4823）: cargo fmt、markdownlint、rustdoc-only (cargo doc --no-deps) を Light とする。単一 package/named target と all-features の組合せ、および単一 package/lib の filter 付き実行は Light。whole-crate/workspace と未知コマンドは Heavy
- **FR-4823-2**（Issue #4823）: canonical verify.run は Heavy command の実行直前に既存 lease を取得し、その command 終了時に解放する。既存 FIFO、予約 TTL、progress renewal を維持する
- **FR-4823-3**（Issue #4823）: Heavy 同士は重複せず、Light は並行できる。Light 子プロセスは既存の通常優先度を維持する。Light CPU/IO limiter は現存せず、本件で新設しない（2026-10-02 PM 裁定）
- **FR-4823-4**（Issue #4823）: 途中の Heavy 待機 timeout は先行 command の証跡を保持した deferred の未完了・非 PASS record とする。再発行は全 matrix を再実行し、部分 resume は導入しない。deferred は外部終了 retry budget を消費しない（#5035 の同一 record 継続による限定 supersede は FR-019 を参照）
- **FR-4823-5**（Issue #4823）: reservation arrival から admission までの queue wait を観測し、dev host before/after を #4823 に記録する。既存再発行の到着順保持を重複実装しない
  - AC-7 補足（2026-10-03 PM 裁定 1d08f21f、原典）: registration の一時的な read/lock 競合は既存予約を保持して既存 admission 予算内で再試行する。新規 arrival は予約不存在または読み取れた予約の明示的な期限超過に限る。読取不明を空 queue や削除可能な残骸として扱わない。一時読取失敗注入後も queued_at と順位が不変である回帰を追加する
  - AC-3 review follow-up（PM ruling 2026-10-03 22:40Z、原典）: libtest は positional filters を OR で結合する。空 filter は全テストに一致するため、空でない Cargo 側または libtest 側 filter が併記されていても順序を問わず command を Heavy に保つ。空の Cargo 側 filters と未知の libtest 引数は fail closed。`--skip` 等の option 値は正のテスト filter ではない。空でない bounded filters は既存 Light policy を維持し、テスト inventory discovery や nextest filterset DSL は追加しない。回帰は `crates/gwt/src/cli/verification_lease.rs` に置く
- **FR-015**（Issue #4953、転記時に付番）: 登録済み plan と現在の session / owner・execution binding / source fingerprint が不一致なら、host lease 待機前および caller runner の command 開始前に種類別診断と verify.plan 再登録の案内で拒否する。plan 無しの検証は従来どおり許可する。実行中変更に対する既存の最終証跡検査は維持する
- **FR-016**（Issue #4969、転記時に付番）: expired snapshot を読んだ sweep が、その後正常 publish された live 予約を削除する経路を塞ぐ。durable 予約の更新と期限切れ check/delete を同じ短い kernel lock で同期し、stale snapshot を削除許可に使わない。予約 TTL/優先度/host heavy lease/holder reclaim/GUI は変えない。Windows probe 競合を含む実プロセス境界、実 1500s holder-busy deferral 後の新プロセス再提出、単一 verify.run 待機中の arrival 不変、実 queue と next_turn_reserved/queue_position 一致を回帰で固定する（owner は #4969、typed registration read と admission 予算内 retry の配送は #4823）
- **FR-017**（Issue #4982、転記時に付番）: Direct owner: #4982. The existing #4317 restoration covers executed matrices but is bypassed when host admission returns deferred. On a non-Windows gwt checkout, a host-busy deferred invocation restores the operational gwtd artifact while retaining the existing worktree target guard, before releasing that guard. Recovery also applies when the requested matrix itself does not contain cargo test, because an earlier test may have left a guarded artifact. The deferred diagnostic carries restored, failed (command and bounded output), or skipped status. Recovery does not execute the requested matrix, create passing verification evidence, alter host lease granularity/FIFO, or disable the test gh guard. Other projects remain unaffected. Same-worktree Joined contention preserves FR-C2 serialization: it does not restore another verifier's artifact and explicitly diagnoses the ownership skip; the owning run retains responsibility for its existing completion-time restoration (PM ruling a1d83086-926e-48c5-ad83-fa1a233dcae3). Deferred recovery fixes the checkout target directory and scrubs target/Git overrides. The existing bounded reservation TTL is refreshed before returning; this does not promise unbounded FIFO retention after TTL expiry.
- **FR-018**（Issue #4970、転記時に付番）: Windows の canonical verifier は、検証コマンド開始前に自身の Cargo artifact path を解放しなければならない（command 選択・host admission・process exit 契約は変えない）。SHA256 で byte-identical を検証した copy を使い、実行中 image を同一 volume 上の target 外へ移す。watchdog も fixed image を使う。artifact の復元は並行 build を上書きしない。trusted verification record は driver の original/fixed paths、SHA256、埋め込み build commit を束縛する。異なる HEAD で build された driver は gwt source checkout の検証を拒否され、無関係プロジェクトは自らの HEAD を保つ。非 Windows 実行と legacy record hash は互換を維持する。agent 手順に手動 executable-copy の workaround を要求しない
- **FR-019**（Issue #5035、転記時に付番）: 厳密に同一の admission-deferred record についてのみ FR-4823-4 / AC-036 を supersede する。failed、interrupted、crashed、legacy/hashless、入力変更済みの run は fresh に開始する。owner、session、exact plan content hash、source fingerprint、execution authority、要求 command matrix 全体、headed nominations がすべて一致しなければならない。stale な登録 plan は #4953 の再登録が引き続き必要。canonical verify.run は成功済み Heavy command を繰り返さず未実行分を継続する。未完了の Light command を先に実行し、残 Heavy の相対順序と最終 artifact 復元を保つ。部分証拠は incomplete/non-PASS のまま。trusted predecessor snapshots と integrity-covered links は command admission、headed/nextest evidence、元の計測開始時刻を保持する。Completion/Ready は完全な計測済み matrix と既存 headed gates を要求する
- **FR-020**（Issue #5103、転記時に付番）: Direct owner: #5103. Extend the existing canonical admission and trusted interruption contract with `verify.cancel`. Each submitted attempt receives an immutable identity bound to session, execution authority, and worktree before its first admission wait. Cancellation checks this identity, records an intentional interruption, and immediately removes only that attempt's durable reservation. Foreign attempts are refused explicitly. The state can be inspected without resubmitting the matrix, and the same full matrix can start a new attempt after cancellation. A pre-admission attempt control record is separate from the existing verification evidence: a first-command deferral still preserves predecessor evidence. An authenticated watchdog covers waiting as well as executing attempts, and a dead runner can be canceled without requiring it to remain alive. Intentional cancellation does not consume the external termination retry budget. A canceled attempt cannot publish PASS or recreate its reservation; existing command connection/process ownership confines subprocess cleanup to that attempt. Completed or interrupted reservation heads are removed using matching attempt/job completion state before TTL. Normal admission-deferred reservations retain their FIFO position and TTL; `Failed("host admission deferred")` is not treated as a terminated claimant. The runtime distinguishes an absent-holder queue delay from a real holder conflict and exposes whether the head has a resident claimant. These rules also apply when the departed head belongs to another project.
- **FR-021**（Issue #5085、転記時に付番）: Direct owner: #5085. Normal admission deferral is a successful control-flow response (`ok:true`, `exit_code:0`, `status:deferred`), while command/test failure is `status:failed` and execution/transport or operation failure is `status:error`. A deferral is never PASS evidence and does not settle verification obligations. Existing partial non-PASS evidence, full-matrix continuation, artifact recovery, and cancellation fencing remain required. The response exposes typed recovery facts: `next_turn_reserved`, `queue_position`, `waited_secs`, `budget_secs`, `cleanup_secs`, `elapsed_secs`, `retry_after_secs`, `reason`, and `recovery`. Unknown reservation/queue facts are null rather than false. Real errors report the cause and recovery action; normal deferral does not use the generic Unexpected API diagnostic. The admission budget bounds cooperative waiting for each Heavy command, not total CLI return time. Required holder diagnostics, guarded artifact restoration (#4982), and reservation refresh may finish after the deadline. Report their time separately as cleanup; do not weaken recovery to enforce a hard overall deadline. The original 1564s/1500s observation alone cannot establish how all 64 excess seconds were spent.
- **FR-022**（Issue #4823、転記時に付番）: 本節は FR-4196 の all-features 分類と matrix 単位取得、deferred 記録なしの記述に優先する
- **FR-4496-1**（Issue #4496）: 待機診断と verify.lease.status は、既存 host-wide verification coordinator の現状態を CPU 計測後にも再確認する。計測した lease と現 holder が一致する場合だけ activity を付け、解放・交代時の古い CPU/停止診断を表示しない。現行の共通 store、kernel lock と pool/FIFO 契約は維持する
- **FR-7360-1**（Issue #7360）: 入場待ちが期限に達して復元処理に移った試行を `verify.status` で確認すると、既存の `running` と理由で期限後の処理を判別できる。復元完了後は既存の `deferred` 応答に遷移する。入場予算、artifact lock、FIFO 予約、キャンセルと再開通知の契約を維持する
- **FR-8687-1**（Issue #8687）: pre-push hook は、追跡外のディレクトリ（`target/`・`node_modules/` など）と symlink の先を走査しない。Markdown の書式は検査しない（pr-ci-throughput FR-027）
- **FR-8687-2**（Issue #8687）: checkout の `target/` 配下に隔離 HOME を作るテスト fixture は、終了時に共有 runtime（`.gwt/runtime`）への symlink だけを取り除く。リンク先の runtime と、証跡として残す HOME は変更しない
- **FR-8687-3**（Issue #8687）: checkout の中に junction / symlink を作る追跡下の PowerShell 検証スクリプトは、最上位の `try` の中で作り、最後の `finally` で共通 helper によりリンクだけを取り除く。GUI の停止に失敗した場合も取り除く

## 受け入れ基準

- **AC-001**（原典 US-1）: lease 保持者が 1 つの状態で 2 番目の agent が取得を試みると、待機列に入り `granted=false` と現保持者・推定待ち時間が返る
- **AC-002**（原典 US-1）: 保持者が解放した瞬間に、待機列の先頭が push 通知で起こされる（ポーリング不要）
- **AC-003**（原典 US-2）: 保持者プロセスが終了した場合、カーネルロックの解放に伴って lease も自動解放される（既存 T-IDX-383 の保証を維持する）
- **AC-004**（原典 US-2）: TTL 満了時は自動失効し、失効理由がイベントに記録される（廃止済み、2026-12-25 に明記：2026-09-12 の PM 裁定（FR-C1〜FR-C5）で、排他は `verify.run` の実行の間だけに限った。枠の時間の上限（TTL）は使わず、実行の終わりとカーネルロックの解放で枠が空く（FR-C1・FR-C4）。削除せず明記して残す）
- **AC-005**（原典 US-2）: 外部要因で中断された検証は、lease を保持し続けることではなく記録を `void` として区別することで守られる（FR-006）
- **AC-006**（原典 US-3）: lease 無しで `cargo llvm-cov` / `cargo test --all-features` / headed E2E が起動された場合、違反イベントが記録され保持者へ通知される（廃止済み、2026-12-25 に明記：2026-09-12 の PM 裁定（FR-C1〜FR-C5）で、排他は `verify.run` の実行の間だけに限った。違反の検出、知らせ、起動のブロックは範囲の外とした。削除せず明記して残す）
- **AC-007**（原典 US-3）: 違反時の挙動は「警告のみ」「起動をブロック」を設定で選べる（廃止済み、2026-12-25 に明記：2026-09-12 の PM 裁定（FR-C1〜FR-C5）で、排他は `verify.run` の実行の間だけに限った。違反の検出、知らせ、起動のブロックは範囲の外とした。削除せず明記して残す）
- **AC-008**（原典 US-4）: PM が順序を指定すると、以後の付与はその順序に従う（廃止済み、2026-12-25 に明記：2026-09-12 の PM 裁定（FR-C1〜FR-C5）で、排他は `verify.run` の実行の間だけに限った。PM による待ち行列の並べ替えは範囲の外とした（対象外の節の「PM queue 上書き」）。削除せず明記して残す）
- **AC-009**（原典 US-4）: 現保持者の強制解放は、理由の記録を伴う場合のみ可能
- **AC-010**（原典 AC-1）: 2 つの worktree が同時に lease 取得を要求したとき、必ず一方だけが `granted=true` を受け取り、他方は待機列の位置と現保持者を受け取る
- **AC-011**（原典 AC-2）: 保持者が解放した瞬間に、待機列の先頭へ push 通知が届く（待機側が `ps` / `sleep` ループを回さずに再開できる）
- **AC-012**（原典 AC-3）: 保持者プロセスが外部シグナルで終了しても、明示解放が無い限り lease は TTL まで保持者のものであり続ける（廃止済み、2026-12-25 に明記：2026-09-12 の PM 裁定（FR-C1〜FR-C5）で、排他は `verify.run` の実行の間だけに限った。枠の時間の上限（TTL）は使わず、実行の終わりとカーネルロックの解放で枠が空く（FR-C1・FR-C4）。削除せず明記して残す）
- **AC-013**（原典 AC-4）: TTL 満了で自動失効し、失効イベントに理由が記録される（廃止済み、2026-12-25 に明記：2026-09-12 の PM 裁定（FR-C1〜FR-C5）で、排他は `verify.run` の実行の間だけに限った。枠の時間の上限（TTL）は使わず、実行の終わりとカーネルロックの解放で枠が空く（FR-C1・FR-C4）。削除せず明記して残す）
- **AC-014**（原典 AC-5）: lease 無しで `cargo test --all-features` / `cargo llvm-cov` / headed E2E / `verify.run` が起動された場合、違反イベントが記録され保持者と PM に通知される（廃止済み、2026-12-25 に明記：2026-09-12 の PM 裁定（FR-C1〜FR-C5）で、排他は `verify.run` の実行の間だけに限った。違反の検出、知らせ、起動のブロックは範囲の外とした。削除せず明記して残す）
- **AC-015**（原典 AC-6）: 違反時の挙動を「警告のみ」「起動をブロック」から設定で選択できる（廃止済み、2026-12-25 に明記：2026-09-12 の PM 裁定（FR-C1〜FR-C5）で、排他は `verify.run` の実行の間だけに限った。違反の検出、知らせ、起動のブロックは範囲の外とした。削除せず明記して残す）
- **AC-016**（原典 AC-7）: PM が待機列の順序を明示指定でき、以後の付与がその順序に従う（廃止済み、2026-12-25 に明記：2026-09-12 の PM 裁定（FR-C1〜FR-C5）で、排他は `verify.run` の実行の間だけに限った。PM による待ち行列の並べ替えは範囲の外とした（対象外の節の「PM queue 上書き」）。削除せず明記して残す）
- **AC-017**（原典 AC-8）: 外部要因で中断された検証記録が、FAIL ではなく「無効（void）」として区別できる
- **AC-018**（原典 AC-9）: pre-push hook 経由で起動される重量級検証も lease の対象に含まれる（廃止、2026-12-27 に明記：順番待ちの対象は `verify.run` の実行の間だけで、pre-push は対象にしない。pre-push からは重い検証を起動しない。FR-C1〜FR-C5 と、その前の範囲の説明）
- **AC-019**（原典 AC-4169-1）: 予約中の先頭を後続・新規 claimant が追い越さず、予約解消後は後続が進む
- **AC-020**（原典 AC-4169-2）: bounded polling 終了時も予約が残り、逆順で再試行する 3 プロセスの取得順が予約順になる
- **AC-021**（原典 AC-4169-3）: verify.run の deferred 応答に queue_position が出る
- **AC-022**（原典 AC-C1）: sibling の通常 cargo/test 相当プロセスが生存していても canonical 実行を開始し、終了時に lease が free となる
- **AC-023**（原典 AC-C2）: 同一 worktree/別 worktree で同時に canonical 取得を要求した場合、一方のみ実行し、先行終了後に後続が取得できる
- **AC-024**（原典 AC-C3）: manual acquire/hold/extend は説明付きで拒否され、control directory/holder/予約を新規生成しない。旧 lease の status/release は利用可能
- **AC-025**（原典 AC-C4）: canonical command が非ゼロ終了または spawn error でも lease が解放される
- **AC-026**（原典 AC-C5）: owner kill 後はロックを再取得でき、次の status/取得で理由付き recovery イベントが一度だけ残る。正常解放は重複イベントを出さない
- **AC-027**（原典 AC-C6）: 生成された Claude/Codex guidance、Execute/Verify/PM 案内が canonical 限定と一致し、通常 build/test や初回 gwtd build に手動 lease を要求しない
- **AC-028**（原典 #4196 受け入れ）: workspace heavy / named test light の分類回帰と、別 worktree の検証 lease 保持中も light matrix が開始する回帰で固定する。AC-014 の direct-development 診断は develop の既存実装を採用する
- **AC-029**（原典 AC-4666-1）: 初回 TTL を超える長時間 fixture で進捗時 renew と expired=false を確認する
- **AC-030**（原典 AC-4666-2）: 進捗停止・観測不能では renew せず期限切れになることを確認する
- **AC-031**（原典 AC-4666-3）: 混雑の継続・閾値未満リセット・一度だけの記録を時計待ちなしで検証する
- **AC-032**（原典 #4789 Acceptance）: 本体 SIGTERM/SIGKILL 後の非空 tmp ミラー・中断 reason・status 区別、旧 PASS の失効、後続 run の上書き防止、既存 lease 解放 reason 維持、生成 guidance 実出力。回帰は ready/EOF で事象同期し、時間待ちによる順序 assert を増やさない
- **AC-033**（原典 #4901 受け入れ）: #4901 AC-1〜4。`cargo test -p gwt-core -p gwt --all-features` と `cargo clippy --workspace --all-targets --all-features -- -D warnings` が成功する
- **AC-034**（原典 AC-4823-1）: #4823 AC1/3 の分類表を unit test で検証
- **AC-035**（原典 AC-4823-2）: 2 worktree の matrix 並行回帰で Heavy 排他、Light 重複、通常優先度維持を検証
- **AC-036**（原典 AC-4823-3）: 途中 deferred が部分結果を残し completion を拒否、再発行で全 command が実行される（FR-019 の同一 record 継続による限定 supersede を参照）
- **AC-037**（原典 AC-4823-4）: 既存予約保持回帰、cargo test -p gwt --all-features、clippy、queue-wait 実測を確認
- **AC-038**（原典 #4953 受け入れ）: #4953 AC-1〜6 が受け入れとなる
- **AC-039**（原典 #4969 受け入れ）: #4969 AC-1〜4 が受け入れとなる（関連 tasks は T-4969-1〜4）
- **AC-040**（原典 #4982 受け入れ）: #4982 AC-1〜AC-6。実際の checkout artifact 回帰で guarded artifact → host-busy deferral → sandbox-free PATH-fixture GitHub read を証明し、admitted-run の復元失敗と既存 evidence は観測可能で無傷に保たれる
- **AC-041**（原典 #4970 受け入れ）: #4970 AC-1〜AC-4。driver と watchdog の実行中の実 Windows artifact 置換、source-commit 拒否と無関係プロジェクトの受理、既存 evidence/legacy-hash 回帰を検証する
- **AC-042**（原典 #5035 受け入れ）: #5035 AC-1〜AC-7（2 worktree の wall-time/admission occupancy 比較を含む）
- **AC-043**（原典 #5103 受け入れ）: #5103 本文 AC-1〜AC-6 と PM finalized comment 6037196036 の AC-1〜AC-4。テストは ready/state handshakes または注入された expiry を使い、実 reservation-TTL 待機をしない
- **AC-044**（原典 #5085 受け入れ）: #5085 AC-1〜AC-5: 3 つの outcome class と transport diagnostics に RED-to-GREEN の証拠があり、structured timing は決定的で、既存 FIFO/continuation/cancellation 契約が green を保つ
- **AC-045**（原典 AC-4496-1）: 計測中に holder が lease を解放した場合、診断は free を示し古い CPU/stalled/may be hung を出さない
- **AC-046**（原典 AC-4496-2）: 既存の死んだ holder 回帰と共通 store の status/admission 回帰が成功し、待機側が残存 ticket の TTL を待たず取得できる
- **AC-047**（原典 #7360 受け入れ）: Issue #7360 に記録する。CLI 回帰テストでは別の試行が枠を保持した状態で復元を止め、復元中の表示と復元後の `deferred` を同じ試行で確認する
- **AC-048**（原典 #4496 成功基準）: Issue #4496 の focused Rust 回帰、pre-pr verify.run、必須 CI が成功し origin/develop に着地する
- **AC-049**（原典 #4496 ユーザーシナリオ）: 待機中の holder が診断用 CPU 計測中に終了・lease 解放した場合、agent は古い holder の TTL や CPU 統計を信じて待ち続けない
- **AC-050**（Issue #8687 AC-1・AC-3）: `scripts/verify-husky-hooks.sh` が、pre-push に Markdown の書式の検査が無いことを確認する
- **AC-051**（Issue #8687 AC-2）: fixture の終了処理の後、`.gwt/runtime` の symlink は残らず、リンク先の内容は変わらない。検査自身が作った実ディレクトリは削除しない
- **AC-052**（Issue #8687 AC-2）: `scripts/shared-runtime-link.test.mjs` は、追跡下の `*.ps1` に取り除かれないリンクが 1 つでもあると失敗する。checkout の外と確認できない場所のリンクも失敗として扱う。Windows CI では実際の junction を使い、リンクだけが消えてリンク先が残ることを確認する

## 非機能要件

なし（原典に独立した非機能要件の節はない。TTL・閾値等の数値は各 FR に含まれる）

## 依存仕様

- semantic-search-infrastructure（#1939: ホスト単位 heavy lease の基盤。Phase 70 / Issue #3264 で導入された `IndexCoordinator` の heavy lease を本 SPEC が verification へ拡張する）
- managed-hooks-v2（#3248: #4789 が維持する trusted evidence と fail-closed gate の所有者）
- 所有分担（原典）: Primary Execution Owner は本 SPEC（#3576）。#3913/#4086/#4169 は既存基盤として継承する reference-only。Work/Execution binding 復旧は #3441/#4029/#4251 の dependent-follow-up。#4196 と #4746 は #4823 に対して reference-only、Light 上限 limiter は PM が別 owner に切り出す dependent-follow-up

## 設計

事前裁定済みの設計分岐（原典）:

| 分岐 | 裁定 | 理由 |
|---|---|---|
| lease の粒度 | ホスト単位 | 競合資源は CPU。プロジェクト単位では複数リポジトリ並走で同じ問題が再発する |
| 強制力 | 既定は「警告 + 記録」、設定で「ブロック」 | kill による強制は実測で無効（ハーネスが即再起動）。可視化の方が実効的 |
| lease の実装基盤 | 既存 index_coordinator の heavy lease を拡張 | 競合資源は CPU で共通。排他機構を 2 つ並存させるとロック順序の設計が新たに必要になる |
| 解放シグナル | 明示解放 + TTL + owner 死亡時の自動解放 | PID probing は誤シグナルだが、カーネルロックの自動解放は誤検出しない。死時保持はクラッシュ残骸が最大 TTL 分ホストを止めるため採らない。#3547 の中断問題は FR-006 の記録 void 化で解決する |
| 通知方式 | push（待機列の先頭のみ） | 3 agent 同時ポーリングの浪費が実測済み |
| 順序決定 | 既定は FIFO、PM が上書き可能 | PM は Issue 優先度を持つ唯一の主体 |

原典の成功基準: 重量級検証の同時実行が 1 に収束し、wall-clock fixture の偽 FAIL がゼロになる。待機 agent の `ps` ポーリングがゼロになる。外部中断された検証記録が FAIL として誤集計されない。PM の手作業 Board トークン運用が不要になる。

本 SPEC は 2026-08-14 の PM 運用実績（トークン制の手動運用とその破綻）を一次情報として起票した。関連: #3547 / #3566 / #3569 / #3557 / #3504 の各検証、#3533（PM 周回の駆動義務）。

## 変更履歴

- 2026-12-04: Issue #3576 から転記（version 1, revision 1）
- 2026-12-08: 原典（Issue #3576 のコメント 5936497486）と箇条単位で照合（#8149）。文が落ちていた機能要件 4 件（FR-011・FR-017・FR-020・FR-021）を原典の全文へ差し替え（FR-017／FR-020／FR-021 は要約形の和訳から原典の英文へ戻した）、転記されていなかった 3 件（FR-022＝#4823 節の優先関係、AC-048＝#4496 成功基準、AC-049＝#4496 ユーザーシナリオ）を原文で追加した。対象外に落ちていた項目（2026-09-12 PM 裁定の 2 文、#4789 の範囲境界）を追記した（version 2, revision 1）
- 2026-12-22: Issue #8687 の FR-8687-1・FR-8687-2 と AC-050・AC-051 を追加（version 3, revision 1）
- 2026-12-22: Issue #8687 の FR-8687-3 と AC-052 を追加（version 4, revision 1）
- 2026-12-24: 書式の検査をやめる決定（pr-ci-throughput FR-027、Issue #5170）に合わせ、FR-8687-1 と AC-050 を改めた（version 5, revision 1）
- 2026-12-25: 2026-09-12 の PM 裁定（FR-C1〜FR-C5）で使わなくなった、枠の時間の延長、違反の検出と知らせ、PM による並べ替えの行（US-3・US-4、FR-002・FR-004、AC-004・AC-006〜AC-008・AC-012〜AC-016）に「廃止済み」と明記した。文面は変えていない（version 6, revision 1、#8149）
- 2026-12-27: 意味を変えない整理。今の決定で古くなった受け入れ基準 1 件に、廃止または一部置き換えの印を付けた（AC-018）。元の文面は変えていない（version 6, revision 2、#8149）
