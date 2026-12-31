---
id: work-stall-elimination
title: 作業停滞の撲滅 — GUI 負荷とバックエンドの待ち・timeout を性能問題として扱う
area: core
version: 3
revision: 1
status: current
depends_on: []
issues:
  - 5390
supersedes_issues:
  - 5390
---

# 作業停滞の撲滅 — GUI 負荷とバックエンドの待ち・timeout を性能問題として扱う

> 転記注記: 原典は Issue #5390 のコメント格納型 SPEC（spec=コメント ID 7147011965／7147012458／7147012799 の3部構成、2026-11-24 版）。原典は親 AC-1〜AC-3 と多数の子 Issue ごとの節で構成され、FR 番号を持つのは #5542（FR-5542-1／2）・#5597（FR-5597）・#7331（FR-7331-1）だけのため、それ以外は転記時に付番した（MIGRATION.md の付番対応表に記録。内容・確定状態は変えない）。原典のチェック欄は持ち越さない。状態注記: Issue は OPEN のまま（親 AC-1〜AC-3 は未達）。多数の子 Issue／有限スライスは配送済みで、各節の確定範囲は原典コメントに残る。本ファイルには親の枠組みと各子の確定した契約を転記する。Blocked-by: #5082・#5447・#5542・#5561・#6301・#6877（親 AC-1 と AC-2／3 の精算に先行する未完了 owner）。

## 目的と対象範囲

ユーザー指示（2026-10-14）「作業が滞る問題、GUI 負荷やバックエンド側の不具合は、徹底的にパフォーマンス改善として対応する」を受け、停滞 family の owner として、待ち・timeout・lock 競合・直列化・GUI のイベントループ飽和をすべて性能問題として扱うことを定める。発端の実測（2026-10-14、Windows v9.119.0）: GUI プロセスが起動 2 時間で RSS 13.8 GB・約 3 コアに達し、直近 90 分の errors.list には hook live event transport timeout 52 件（readiness deadline 超過 3 件を含む）、publish ack timeout 9 件（launch 6 件・wait 宣言 3 件）、prefs lock の取得失敗、PM の各 prompt での `pm_prefs` lock deadline 超過・`git worktree list` deadline 超過・Board 読み取り失敗が記録された。同じ family の過去 Issue（closed）#4234・#4371・#4799・#5187・#5230・#5335 では個別の修正で止まらなかった。

## 対象外

- 各子 Issue の owner が保持する実 fleet 計測そのもの（本仕様は親の枠組みと子の契約を保持し、子の計測を代行しない）
- deadline・timeout の引き上げによる見かけの解消（根拠のない固定 deadline の新設や製品 SLA の捏造を含む）
- 権限・authority・設定 schema の変更（性能修正の名目で緩めない）

## 用語

- **停滞**: 待ち、timeout、lock 競合、直列化、GUI のイベントループ飽和の総称
- **family**: 本仕様を owner とする停滞系 Issue の集合
- **single-flight**: 同一対象への同時要求を1回の実行に束ねること
- **census**: Session／runtime の棚卸し走査

## 振る舞い

方針:

- 停滞はすべて性能問題として扱い、queue 先頭に置く。
- 1 経路 1 Issue に細かく分け、計測付きの最小修正を早く merge する。
- 各子 Issue は、修正前後の実測値（時間・回数・割当量）を AC に含める。
- 短時間・合成条件の観測を実 fleet の受入に転用しない。未証明の受入は未証明のまま保持する。

初期の子 Issue: #5381（Work ingest のメモリ）／#5383（Session census の全履歴 decode）／#5384（終了済み runtime namespace の蓄積と GC）／#5385（修正後に実 agent 8 窓・60 分で実測）／#5387（Frontend E2E flake）／#4905（既存。hook live event 転送 timeout の fail-open）／#5082（既存 SPEC。canonical 検証の直列化）。以降、多数の子 Issue と本 Issue 自身の有限スライスが追加された（機能要件の各節）。

## 機能要件

基盤系の子 Issue:

- **FR-001**: PM prompt refresh は stage 計測を持ち、前回鮮度を報告し、deadline の再試行を抑制しなければならない（子 Issue #5391。PR #5406 で配送）。
- **FR-002**: Session ledger は既存の共有 cache（#5025）を維持し、未変更の ledger を再 parse しない。変更された 1 件だけを parse する（子 Issue #5393。同一 fixture で 2,500 件の parse が 2500→0、変更1件で parse 1 を実証し PR #5439 で配送）。
- **FR-003**: Issue 読込は 5 秒後に遅延表示とし、60 秒で上限エラーとする。待機中の重複要求を抑止し、期限後の正常応答で復帰する（子 Issue #5413。PR #5420 で配送）。
- **FR-004**: auto-merge 後の未チェック AC settlement は live launch 中は延期し、Ready 前の実証済み AC 保存と同 launch の post-merge settlement を配送手順に固定する（子 Issue #5414。未完）。
- **FR-005**: Issue/SPEC list/search の preview は明示選択時だけ取得し、同一 detail と表示状態では DOM を保持しなければならない。Resume pending・関連 live Session・Agents host の変化は反映する。既存の closed-by-default と PM 既定裁定は維持する（子 Issue #5396。再描画 40→0 を記録し PR #5446 で配送）。
- **FR-006**: GUI prefs ロックは計測し、保持時間を短縮し、失敗時は即時 retry する。設定形式・claim 原子性・daemon fence は維持する（子 Issue #5447。AC-1〜3 は PR #5471 で配送。controlled held 1019.7ms→observer 6.61ms／fallback 5.31ms。AC-4 の実 agent 8 件／60 分実測は未測定で #5385 と併せて追跡）。
- **FR-007**: Monitor 初回起動は 180 秒監視し、未送信 prompt／provider 診断を保存し、試行を消費しない retry を可能にする。重複 bind は拒否し scan を修復する（子 Issue #5415。PR #5448 で配送）。
- **FR-008**: project cache root ごとの sync/rebuild 全体を single-flight 化する。同時 8 要求は各 1 回に束ね、強制 Refresh・失敗の共有・再試行は維持する（子 Issue #5398。PR #5443 で配送）。
- **FR-009**: projection の reload は Work/Issue 関連付けの差分だけを対象とし、状態は snapshot から反映する。hidden/inactive は dirty を保持し、2 秒で event を集約する（子 Issue #5395。PR #5444 で配送）。
- **FR-010**: Board 変更は差分配信し、ID・updated_at・本文を検証する 2,000 件上限の HTML memo と既存 scope cache を維持する（子 Issue #5402。PR #5483 で配送）。
- **FR-011**: Issue 一覧は Issue 番号による差分描画とし、200 行超は仮想化する。同一 entries の生成は 0 件、変更 1 key は生成 1 件とし、選択・focus・スクロール・native keyboard を保持する（子 Issue #5401。PR #5482／#5505 で配送）。
- **FR-012**: Board の保持 entry/card は各最大 1,000 件に制限し、既存履歴 API と latest 復帰・連続 cursor・返信／focus／下書き／選択／scroll を維持する。ID ごとに card/lane DOM を再利用する（子 Issue #5403。PR #5493 で配送）。
- **FR-013**: Windows driver 固定の各 I/O には操作／path／試行回数の診断を付け、共有・ロック違反には有限 retry を追加する。既存 SHA／source／実 exe 置換 assertion は維持する（子 Issue #5466。PR #5479 で配送）。
- **FR-014**: runtime sidecar は mtime/size の memo と Arc 共有で再読込を避け、GC は 5 分 age／1 分 interval とする。child/group の毎回確認と orphan 保護は維持する（子 Issue #5498。PR #5511 で配送。691 folder／4047 file の warm CPU 平均 570→335.5ms）。
- **FR-015**: Session snapshot は fingerprint memo と immutable Arc snapshots とし、unchanged の full build を 1→0 にする。20 要求→2 worker の制限は維持する（子 Issue #5404。PR #5506 で配送。同一 2,500 Session の累積要求割当 58,271,456→1,643,956 bytes）。

tick 内共有と反復コストの削減:

- **FR-016**: 複数 root でも、同一 sessions directory の global sidecar 走査・OS snapshot は Monitor tick ごとに一度だけ取得する。root ごとの repo hash／project root scope、live／uncertain／orphan-child 判定、duplicate-stop 直前の fresh authority 再検証は保持する（子 Issue #5489。PR #5507／#5552 で配送）。
- **FR-017**: 同じ mtime と size の prefs は process 内の parse 結果を再利用し、変更・削除・破損を検知する。ロック下の mutation は最新世代を使い、atomic save、破損復旧、authority fence を維持する。runtime census の counts/windows が同じなら observed_at だけを永続化しない。terminal convergence は 1 回の tick で同一 prefs path を 1 回だけ読み、失敗も tick 内で共有する（子 Issue #5499。PR #5508 で配送）。
- **FR-018**: capacity sampler は 5 秒 tick 内の open project 群をまとめ、machine sample・target 走査予算・snapshot 書込を 1 回にする。sidecar 全読取後の 1 回の全 PID snapshot を CPU/exe 計測・parent PID 証拠・Session inventory で共有する。capacity 実値と Manual/Auto 実効 limit が同じなら Monitor status を broadcast しない（子 Issue #5500）。
- **FR-019**: PTY 生 bytes と stream seq は即時転送し、preview・approval/trust/quota/API error の画面検出と daemon output は 150ms 単位で集約する。gwtd が持つ席の preview は、どの画面も描かないので、3 秒に 1 回までにする。publish worker は tokio runtime と project ごとの認証済み connection/endpoint を再利用し、失敗時は破棄して次回既存の authority resolver で再接続する（子 Issue #5501）。
- **FR-020**: 表示中 PM Reports の unchanged poll では observe_sessions と report/prefs/escalation の全量再読込を省く。入力変更・peer 期限・status stale・PR cache 鮮度・Session 終了を無効化要因として維持し、新しい client/session へは初回値を返す。同じ表示内容は再送しない（子 Issue #5502。PR #5520 で配送）。
- **FR-021**: usage の収集全体を blocking pool 上で実行し、async worker を同期 I/O／JSON 解析で占有しない。Codex rollout／Claude transcript は size・offset・更新時刻・identity と集計結果を poll 間で保持し、追記部分だけを読む。未変更は本文読取ゼロ、切詰め・置換・同サイズ書換・削除は再集計または欠損を返す（子 Issue #5503）。
- **FR-022**: 時計は表示中だけ秒境界 timer で更新し、pane 終了は event 駆動で検知する。入力／kill／output drain／exit receipt を保持する（子 Issue #5504。PR #5519 で配送確定）。
- **FR-023**: Board の timestamp 生成から append まで遅延しても、読み取り済み append 位置より後の Board 投稿を次の prompt で通知する。cursor は既存 bounded tail の segment 名と完全行末 byte offset とし、初回／legacy の時間窓、audience、上限、部分行・失敗時の retry を維持する（子 Issue #5514）。
- **FR-024**: HOME 依存 path テストは並列実行で安定しなければならない。未施錠 reader は既存 ScopedGwtHome で隔離し、製品コードと既存 env_lock／native HOME 検証は維持する（子 Issue #5467。PR #5515 で配送）。

期限・ACK・再開の契約:

- **FR-025**: CLI の wait 宣言と事前状態読取は GUI hot path の 200ms 予算から分離し、高負荷でも手動再試行なしで durable ACK を待てるようにする。200ms を超える応答でも wait は一度だけ届き宣言が記録される。before commit 拒否は実際の原因と `issue.monitor.status` による確認手順を示し、lock/deadline は結果不明の timeout と区別して local fallback しない（子 Issue #5524。AC-1〜AC-3 を PR #5544 で配送確定）。
- **FR-026**: verify.run の bounded wait／deferred を終端や failure と扱わず、PM の介入なしに同じ Session へ再開を通知する。watchdog は deferred 返却後または admission 待ち中の runner 消失後に lease を保持せず pool を観測し、空きと本人 pane の Idle を確認して既存 self-only pane.send で一度通知する。キャンセル・最新 attempt の置換・実行権限の変更で通知を破棄する（子 Issue #5521）。
- **FR-027**: 送信後に ACK の取得が不確実になったら、送信先 daemon の同一要求に対応するコミット証跡を読み取る。一致すれば成功とし、証跡が得られない場合は結果不明を維持する。コミット前または別要求の証跡では成功を返さない（原典 FR-7331-1。子 Issue #7331）。

GUI 応答性:

- **FR-028**: OS autostart の状態照会と toggle／readback は GUI event loop の外（既存 blocking worker と client-scoped reply）で実行する。状態が分かるまで toggle は無効とし、失敗した更新の後は最後に確認できた状態を保持する（子 Issue #5532）。
- **FR-029**: 背景タブの受信蓄積で GUI が停止しないこと。予算超過時の残件処理は残件数に線形、受信 queue は有限とし、overflow／前面復帰で pane および開いている surface の snapshot へ同期し直す。前面復帰 2 秒以内の応答と 200ms 未満の long task を保つ（子 Issue #5531。AC-1〜AC-4 が正本）。
- **FR-030**: Issue Monitor list の準備（daemon/local prefs、status、inbox snapshots）は既存 blocking worker で行い、GUI thread では現在の結果だけを適用する（latest-wins。古い完了は拒否する）（子 Issue #5537。PR #5578 で配送）。
- **FR-031**: 50ms を超えた完了 GUI handler だけを種別で 1 分集約し、累積時間・回数・正確な p95・max・完了時の app pending 件数を perf log へ背景書込する。生 event payload は保存しない。容量制限付き転送で GUI を待たせず、書込停滞時は欠落 window 数を後続 row で明示する（子 Issue #5538）。
- **FR-053**（2026-12-27、#8918、FR-031 の続き）: 50ms 以下の GUI handler は、同じ 1 分の区間ごとに 1 行だけ、まとめて perf log へ書く（種類は `gui_short_dispatch_summary`）。行が持つのは、PID、区間の長さと終わり、全体の回数・累積時間・1 秒あたりの回数・区間に占める割合、種別の数、回数の多い 5 種別、累積時間の長い 5 種別、欠けた区間の数である。担当の端末の出力（`ProjectOwnerOutput`）は、同じ所から来るほかの知らせと分けて数える。GUI がするのは、種別ごとの回数と時間の足し算だけとする。種別は 256 までを覚え、それを超えた分は `Other` にまとめる。この時間は GUI の側で過ぎた時間で、CPU の使用率ではない。50ms を超えた handler の行（FR-031）は、数え方も名前も変えない。
- **FR-032**: 検索経路は index preparation、runtime/model warm-up、admission、query、result assembly を別々に帰属できなければならない。warm p95 は 2 秒以下、8 並列検索でも GUI は応答する（子 Issue #5539。PR #5577 で配送。warm p95 dark 2947.72→924.74ms）。
- **FR-033**: readback fan-out が launch reserve を消費しないこと。scan の stage duration を記録し、queue admission を応答可能に保つ。明示 launch_now の admission は full maintenance scan を待たない。共有 deadline の引き上げは starvation を残すため採らない（子 Issue #5557。PR #5576 で配送）。
- **FR-034**: GUI 再起動後の停止 holder の Active generation を回復する。要件の正本は子 Issue #5535 の AC-1〜AC-4 とし、exact child の OS 不在と successor 識別証拠を分離し、未追跡 Work shard は解放前に機械ローカルへ退避する（子 Issue #5535）。

メモリと転送:

- **FR-035**: GUI の native memory growth の主因を特定し、支配的な割当を制限／解放して、同条件（10〜12 pane）4 時間で WS 1.5GB 以下を観測する。Work ingest は変更 group の完全な source map を保持し続けない。full-history cold rebuild では RefBatch が固定サイズの source-set summaries を保持し、完了した discovery inputs は authoritative reload/recovery 検証の後、fold／最終永続化の前に解放する。永続化済み source group の loaded map は後続の直列化前に解放する。event validation、欠落／変更 source の rebuild、legacy migration、source persistence、fail-closed recovery は変更しない（子 Issue #5561。AC-1〜AC-3 が正本で未完）。
- **FR-036**: hook live transport は内容を含まない client 初期化・address/接続・送信・ACK・readiness retry-wait の timing を既存 opt-in hook profile で記録し、local 初期化の期限切れと receiver readiness を区別する（原典 FR-5542-1）。計測された cold-process overhead は最小の既存 transport 経路で除去し、endpoint validation、capability authentication、bounded deadlines、readiness nonce/retry semantics、fail-open behavior、pending runtime-state recovery は保持する（原典 FR-5542-2。子 Issue #5542。AC-1〜AC-3 が正本）。
- **FR-037**: Issue window の読込は既存 cache summary／worker 経路を保持し、要求ごとの待機・cache 読取・Work/Session 組立・返信の時間と期限超過段階を記録する。元の 60 秒 deadline は延ばさない。初回一覧は過去 Session/Work の全組立完了に依存させず、cache 一覧と既存 related snapshot の先行返信と後続 enrichment とする。古い enrichment は新しい snapshot を上書きしない（子 Issue #5543）。

通知・並行検索・idle:

- **FR-038**: 周期的な host capacity と quota の観測は、複数 project を開いていても UI を応答可能に保つ。unchanged の GUI 通知は producer 側で抑止し、filesystem・prefs locks・capacity/quota の準備は GUI event loop の外へ移す。停止中 Monitor の更新、Manual/Auto authority、expiry、pending quota の再評価は保持する。各 handler は 16ms 以下・1 分あたり 100ms 以下で計測する（原典 FR-5597。子 Issue #5597）。
- **FR-039**: 並行検索は semantic search・source freshness・typed repair states・host-wide model exclusion を保持したまま、12 同時検索で p95 3 秒以下とする。再利用は canonical IssueCache source-revision を使う不変の Issue/SPEC source snapshots に限り、resident worker には immutable な Issue-generation clients だけを保持する。他の repo scopes は active store を増分更新するため request-scoped のままにする（子 Issue #5598。AC-1〜AC-3 が正本）。
- **FR-040**: idle 時の GUI 全体 CPU は、ユーザー入力も agent 出力もない状態で平均 0.2 コア以下とし、12 pane・30 分で応答可能な操作を保つ（子 Issue #5658。AC-1〜AC-3 が正本。PR #5734 で同条件 12 窓・30 分 0.158 コアを実測し配送）。付随する限定 slice: 変更のない vt100 状態の snapshot 直列化の memo 化（mutation は process_bytes と成功した resize のみ）、census の DirEntry metadata 再利用、poll 内の重複作業（broker.inspect と同一 path fingerprint）の poll 内限定再利用、capacity sensor の CPU counter 初期化を GUI roots に限定（Windows のみ選択的 refresh とする。他 platform は従来の単一 refresh を保持）。
- **FR-041**: Windows の Node ESM loader がドライブ文字付き絶対パスを URL scheme と解釈する問題に対し、`web/__tests__` のファイルパス動的 import を `pathToFileURL(...).href` に揃え、再発を回帰検査で検出する。製品 UI と製品 JS は対象外（子 Issue #5470。PR #5676 で配送）。

本 Issue 自身の有限スライスと後続の子:

- **FR-042**: live Work settlement 診断の dirty path 読取は 1 回の Git status 操作で同じ dirty paths と分類 basis を返さなければならない。ignored の canonical immutable shards は従来どおり除外し、certified PR-delivery events は除外を維持し、不正な Git 状態はエラーとする。clean な live tree は owner と checkout の両診断で stale PathDirty を消す（本 Issue の single-pass dirty Work scan。PR #6460 で配送。Git 起動 2→1）。
- **FR-043**: terminal observer は Completed Session の認証だけに使う追加の ECR/ledger 読取を、非 Completed の診断（Active／Blocked／Corrupt／Missing）では実行しない。Completed 診断では record の完全性・Session identity・owner・Completed 状態を fresh に読み検証してから既存 close predicate を許可する。call をまたぐ状態や authority cache は導入しない（本 Issue の non-Completed terminal identity read。PR #6464 で配送）。
- **FR-044**: strict loader の直後の重複した ledger 検証は行わない。strict loads 自体と各世代 snapshot の decode 回数（2→1）は保持し、strict validation の回数は変えない（本 Issue の duplicate ledger validation／generation snapshot reuse。PR #6467／#6469 で配送）。
- **FR-045**: pr.list は local branch 在庫の読取失敗を観測済み空在庫へ変換してはならない。必要な enumeration／divergence の Err は明示的失敗へ通し、branch を黙示的に除外しない。完全列挙が成功した空在庫だけが []/0 を返し、任意の source 分類読取の失敗では branch 行と既存 None/unknown を残す。既存の null=未観測・[]=観測済み空の契約、stale-cache の null、refs／owner／bookkeeping 判定、GitHub budget／cache／backoff は保持する（本 Issue の pr.list slice A。PR #6473 で配送。受け入れは AC-004／AC-005）。
- **FR-046**: pr.list の無応答は、保存入力と段階別実測から実際の停止段階と原因を特定し、既存契約の失敗を RED としてから最小修正する。根拠のない固定 deadline・timeout 引上げ・branch 削除・API budget/cache/retry/authority 方針の変更を改善として用いない（本 Issue の pr.list slice B。PR #6477／#6478 で配送。Git 呼出 256→23 回。受け入れは AC-006／AC-007）。
- **FR-047**: 同じ read-only scan で取得した完全な linked-PR 結果は、同じ scan の merge／claim completion で共有し、同じ Issue の重複 remote query を除去する。未完・未返却・read 失敗の Issue は再利用成功へ変換せず従来の fresh 取得と error/unknown を維持し、新しい scan には持ち越さない。永続 cache／TTL・deadline・scheduler・quota・public operation/schema・claim/close authority は変更しない（本 Issue の same-scan linked-PR read reuse。PR #6486 で配送）。
- **FR-048**: read_execution_observations は対象 Issue が空なら結果が必ず空であるため、Session inventory／OS census と Git worktree list を収集しない。refresh 側の set_process_held_issues(empty) は残す。非空の Unknown／held／recovery／reaper／authority 判定は変えない（本 Issue の empty execution-observation slice）。
- **FR-049**: linked-PR の queued 取得は、完全取得後にだけ公開する summary と index entries へ縮約し、queued raw の本文を保持しない。単発／一括で同じ accumulator を共有し、first metadata／closing OR／最初の mergedAt（空文字含む）／chunk-local／全 page／cursor／error の意味は維持する（本 Issue の LF7 queued-body reduction。PR #6720 で配送。raw 5000 nodes／body 20,480,000 bytes → raw 0／body 0・500 summary）。
- **FR-050**: 60 秒 Host probe の停止は、既存 probe 経路へ request 相関と phase 診断（request/auth/worker/Execution・target validation・正規 Work 照会・reply の 12 stage を同一 request span へ相関）を追加して切り分ける。これは計測工程であり、根因修復や実稼働反映とは区別する。deadline 延長、認証／receipt／404 限定 fallback の変更は対象外（子 Issue #6301 の追加 case。R2 診断は PR #6633 で配送。AC-4〜AC-7 が正本で未完）。
- **FR-051**: 5 窓の GUI 平均 CPU は 10 分で 5% 未満、Monitor OFF の daemon は 10 分で 1% 未満とする。CPU は logical-core percent（100 × CPU 秒／wall 秒）で記録し、machine-normalized 値も明示する。captured entries が空なら dead-host 件数の公開だけを行い未使用 census を省略する。非空 entry は fresh census・stop-request receipt・checkpoint・cleanup をすべて保持する（子 Issue #6743。AC は変更しない。実測された root cause 境界は原典に記録）。
- **FR-052**: launch は既存の 120 秒 window deadline を保持し、健全で durable な local control transaction には既存の durable worker budget を許可する。prefs commit が 250ms を超える routine control が無限に retry して後続の launch claim を fence してはならない。receipt idempotence、authority/revision fences、fail-closed の uncertain outcome、GUI caller の短い IPC deadline は保持する。claim・worktree 準備・runner health/preflight・PTY spawn・durable window publication/ACK の phase duration と累積経過を issue/delivery 相関つきで記録する（子 Issue #7016。AC-1〜AC-4 が正本: 保持 window 6 以上、単発 launch 10 回すべて 120 秒未満かつ p95 60 秒以下、並行 2 件が 120 秒未満で完了するか安全に直列化、自動 timeout retry は有界）。

## 受け入れ基準

- **AC-001**: 子 Issue がすべて close している（未達: 多数の子は close／配送済みだが family 全体は未完）。
- **AC-002**: 修正が入った版で、実 agent 8 窓・60 分の運用中に、errors.list の hook/publish timeout が 0 件、GUI RSS が 2 GiB 以下、CPU が平均 1 コア未満であることを実測する（#5385）（未達: 実 fleet 計測は各子の入力として引き継がれているが、親の条件での実測は未完）。
- **AC-003**: PM の各 prompt で lock / worktree list / Board の失敗が 0 件になる（未達）。
- **AC-004**: pr.list slice A: 有効な PR cache/github 結果のもとで local enumeration または必要な branch divergence の読取を失敗させると、actual tracked CLI は既存の失敗／未観測を返し、不完全在庫を []/0／fresh 成功にしない（修正前 RED・修正後 GREEN を同一 fixture で示す）（原典 AC-PRLIST-1。PR #6473 で確定）。
- **AC-005**: pr.list slice A: 完全列挙が成功した空在庫だけが []/0 を返し、非空在庫は全対象を返す。stale-cache の既存 null、work/* と exact pm/resident、unique commits、open PR 除外、owner:null、bookkeeping-only、source 判定 unknown が保持される（原典 AC-PRLIST-2。PR #6473 で確定）。
- **AC-006**: pr.list slice B: 保存入力・source/input hash・total／段階時間・Git/gh 呼出数・未知を docs/perf/issue-5390/pr-list-*.json|md に保存し、実停止段階と診断上の限界を示す（原典 AC-PRLIST-3。PR #6477／#6478 で確定）。
- **AC-007**: pr.list slice B: 特定した原因に対する既存契約の失敗を先に RED とし、最小修正で GREEN、同条件 before/after を残す。新しい deadline/policy/capability が必要なら actual scoped akiojin adoption を PM が確認する。未確認の原因や製品 SLA を捏造しない（原典 AC-PRLIST-4。PR #6477／#6478 で確定）。
- **AC-008**: pr.list slices A/B 共通: 全 scenario で既存 GitHub budget/reserve/backoff/REST/cache provenance と公開用途、Session/claim/close authority を保持する。公開 API、blocking gate、永続 schema を増やさない（原典 AC-PRLIST-5。両 slice の実証範囲で確定）。
- **AC-009**: pr.list slices A/B 共通: 各 slice が同 HEAD の導出済み canonical 検証・独立 review・Ready PR・必須 CI・merge/base 包含を実証する。A のみの配送は A 範囲の証明であり、B と親 AC は未完を保持する（原典 AC-PRLIST-6。両 slice の実証範囲で確定）。
- **AC-010**: 1 分に 2ms の同じ handler が 12,000 回ある時、短い方の行に 12,000 回・24 秒・毎秒 200 回・40% と出て、50ms を超えた方は 0 件のままになる。ちょうど 50ms は短い方だけに入る。書き込みが詰まっても GUI は待たず、次の行に欠けた区間の数が出る。

## 非機能要件

なし（数値目標は各子 Issue の受け入れ基準と本仕様の AC-002 が保持する）。

## 依存仕様

なし（Blocked-by の owner 群 #5082・#5447・#5542・#5561・#6301・#6877 は各 owner の仕様／Issue で管理し、本仕様の精算はそれらに先行しない）。

## 設計

- 子 Issue への分割と配送は「1 経路 1 Issue、計測付きの最小修正を早く merge」の方針で行い、各子の配送証跡（PR・実測値・coverage）は原典コメントと docs/perf/ 配下の計測資料に残す。本ファイルは親の枠組みと確定した契約の転記に留め、子の証跡の再掲はしない。
- LF6（PR #6724）は有限の非再現証跡の配送であり、根因修復ではない。単独 PASS の反復を修復へ転用しないことが原典に明記されている。

## 変更履歴

- v1 r1（2026-12-04）: 初版。Issue #5390（コメント格納型 SPEC、3部構成）から転記。原典 FR-5542-1／2・FR-5597・FR-7331-1 を FR-036／FR-038／FR-027 へ対応づけ、FR 番号のなかった各子の規範内容に FR-001〜FR-052 の残りを付番した。原典 AC-1〜AC-3 を AC-001〜AC-003 へ、pr.list slice の AC-PRLIST-1〜6 を AC-004〜AC-009 へ対応づけた。
- v2 r1（2026-12-27、#8918）：意味変更。50ms 以下の handler の回数と累積時間を、1 分に 1 行でまとめて残すことを足した（FR-053・AC-010）。FR-031 は変えていない。
- v3 r1（2026-12-31、#8121）：意味変更。gwtd が持つ席の preview を、150ms ごとから 3 秒に 1 回までにした（FR-019）。どの画面も描かないのに、出力のたびに GUI と画面を起こしていたため。
