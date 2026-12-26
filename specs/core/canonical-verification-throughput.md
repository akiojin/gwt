---
id: canonical-verification-throughput
title: canonical 検証のスループット（verification lease family の owner）
area: core
version: 6
revision: 1
status: current
depends_on:
  - test-wall-clock-dependency-elimination
  - heavy-verification-serialization
issues:
  - 5082
supersedes_issues:
  - 5082
---

# canonical 検証のスループット（verification lease family の owner）

> 転記注記: 原典は Issue #5082 のコメント格納型 SPEC（spec=コメント ID 7137693117＋7137693821、2026-11-24 投稿。本文は sections 索引のみ。plan=コメント ID 7137705718 ほか 4 件の計 5 件、tasks=コメント ID 7138996514 ほか 3 件の計 4 件）。原典は基底の FR-1〜FR-27、子 Issue 節の FR（FR-4358／FR-5624-1〜3／FR-5633／FR-5662-1〜2／FR-6405／FR-6735／FR-6744／FR-7348／FR-7355／FR-CPU-DIAG）と AC-1〜AC-23、子 Issue 節の AC（AC-4358／AC-5633／AC-5662／AC-5816／AC-6405／AC-6744／AC-7348／AC-7355）を持つため、付番は基底の連番のみ FR-001〜FR-027／AC-001〜AC-025 へそろえ、子 Issue 由来の ID は原典のまま保持した（MIGRATION.md の付番対応表に記録。内容・確定状態は変えない）。
> 番号衝突の注記: 原典には「AC-22」が 2 つある（Windows CPU fixture 診断節の AC-22 と、AC-2(b) Codex trust 節の AC-22）。転記では前者を AC-024、後者を AC-026 とし、各行に出典と原典 ID を併記して区別する（原典の番号は振り直さない方針の例外として、衝突解消のためにのみ連番化した。第10弾 #4074 の先例に倣い、内容は変えていない）。
> 無効化された裁定の注記: 原典の「2026-10-06 11:10Z の PM 配送順裁定」は、根拠として挙げられた Board entry が存在しないため PM が 12:07Z に無効化した。配送順は 10:25Z の CI-first 指定が有効なままである。本転記ではこの経緯を設計節に記録し、無効な裁定を規範として扱わない。
> 状態注記: Issue は OPEN のままである。基底の AC は原典で全件チェック済み（AC-002／AC-003 は 2026-11-14 オーナー裁定で委譲・目標改定により決着）。AC-6405 は未チェックであり、2026-11-14 オーナー裁定により本 SPEC は #6405 の配送まで OPEN のままにする。子 Issue 節の受け入れは各 owner Issue が持ち、本転記は親の throughput 受入れの完了を主張しない。

## 目的と対象範囲

canonical `verify.run` はホスト全体で同時 1 本しか走れない（verification lease）。この端末では実装エージェント 14 窓のうち 12〜13 窓が実装を終えて lease の順番待ちに並び、1 回の canonical run は 20〜60 分（最長 62 分）かかる。14 窓を並べても実効スループットは 1 窓分になる。lease まわりの個別 Issue は既に 6 件（#3938／#4025／#4425／#4969／#5051／#4998）あり、個別修正では律速が解消されていない。本仕様はこの family の owner として、canonical 検証のスループット（N 並列化と、重量級検証を CI へ寄せる CI-first）を扱う。

## 対象外

- 各子 Issue の個別の受け入れ（#5469／#5573／#5608／#5560／#5612／#5569／#5621／#5633／#5624／#5662／#5816／#4358／#5966／#6405／#6533／#6735／#6744／#7348／#7355 等の AC は各 owner Issue が持つ。本仕様には family の契約として FR を保持する）
- wall-clock 依存テストの安定性そのもの（#4740 test-wall-clock-dependency-elimination へ委譲）
- 1/3 に向けた残りの高速化（#7264 へ分離。durability の保証は変えない）
- `required_status_checks.contexts` の変更（リポジトリ設定の変更であり、エージェントも PM も実行しない。ユーザー操作）
- PM 専用 cancel 権限（先頭予約停滞の自動復旧 slice の対象外。原典は「PM専用cancel権限は別の後続sliceとして残す」とする）

## 用語

- **canonical 検証**: `verify.run` による正式検証。証跡の integrity・Ready Gate・Heavy／Light 分類・reclaim 条件を維持する
- **verification lease**: canonical 検証の同時実行を制御する lease。slot allocator が N 並列を管理する
- **CI-first**: 重量級の検証を PR の CI へ寄せ、pre-PR のローカルゲートを速い部分集合へ縮める方針（第 1 スライス）
- **resident／nonresident 予約**: lease の待ち行列における予約の在籍状態。nonresident 予約には 3 分の grace 後の順位保存 bypass がある

## 振る舞い

- canonical 検証はホスト資源に応じて N 並列（このホストでは N=4）で admission される。互いに干渉しない run（別 worktree・別 `CARGO_TARGET_DIR`）は同時に走る。
- pre-PR のローカルゲートは速い部分集合（変更クレートの clippy、当該 Issue の AC を固定するテスト、CI に無い検証）だけになり、重量級は PR の CI が担う。
- `verify.lease.status` は並列スロットごとの holder・待ち行列・推定残り時間を返し、PM と agent が 1 回の read で順位を判断できる。
- 待ち行列は FIFO を保ち、順位保存・取消・GC の契約は並列化でも壊れない。

## 機能要件

- **FR-001**: N はホスト CPU／メモリから導出し、このホストは 4。host-wide config.toml `[verification] slots` で上書きできる。model／index lane の単一排他は維持し、verification 専用容量のみ増やす。旧 binary 混在は安全側に倒す（原典 FR-1、PM 裁定 2026-10-06）。
- **FR-002**: effective Cargo target と GC 削除を同じ kernel lock で保護し、child の TMPDIR／TEMP／TMP を run-local に分離する。通常 OAuth は衝突が実証された場合だけ対象とし、既存 fixture の port=0 を保全する（原典 FR-2）。
- **FR-003**: 1 run の disk 予算は代表 PR の canonical full matrix 前後で effective target と TMP の増分を測定し、最大増分×1.2 を既定とする。設定で上書き可能。既存 floor（20GiB／5%）と同一 volume の予約を allocator の短い排他内で計算する（原典 FR-3）。
- **FR-004**: 性能比較は同じ実canonical run 4本の直列baselineとN=4同時実行を比較し、総所要時間と各runのPASS/FAIL一致を記録する。12 claimant admission合成ベンチは補助とする。1/3以下の目標未達なら実測値をそのまま報告し、達成を偽らない。（原典 FR-4）。
- **FR-005**: slot allocator → 干渉防止 → status 拡張の順で最小 slice を作る。status の見た目改善は後続に回せる。証跡 integrity・Ready Gate・Heavy／Light 分類・reclaim 条件を維持する（原典 FR-5）。
- **FR-006**: **coverage を PR ブランチで測れるようにする。** `coverage.yml` の `ref: develop` 固定と schedule 限定を解き、PR 上で（または test.yml の job として）PR head を測る。閾値判定（90% / 80%）は CI 側で行い、失敗は PR の赤として出す。（原典 FR-6、CI-first スライス）。
- **FR-007**: pre-PR のローカルゲートを「速い部分集合」に縮める。残すのは (a) 変更クレートの clippy (b) 当該 Issue の AC を固定する RED→GREEN テスト (c) CI に存在しない検証のみ。整形は検査しない（pr-ci-throughput FR-027）。CI が PR で実行する項目をローカル必須から外す（原典 FR-7）。
- **FR-008**: ローカル必須から外してよいのは、**`required_status_checks.contexts` に含まれる job が覆っている項目だけ**とする。required でない job は赤でも auto-merge が先行するため、外すと検証の穴になる。対応表は「ローカル必須から外した項目 → それを覆う required context 名」の写像とし、required に存在しない context を指していたら落ちるテストまたは lint を置く。required の context 名と job 名の一致が前提なので、job 名を変更してはならない（原典 FR-8、2026-10-06 10:33Z の厳格化で確定した文面）。
- **FR-009**: Ready／auto-merge の既存ゲート（CI 緑・マージ可能・未解決レビュー 0・Agent Visual Check）は一切緩めない。変えるのは「PR 作成前にローカルで何を要求するか」だけ（原典 FR-9）。
- **FR-010**: 有効なpool容量を持つverification laneでは、非resident予約が最終refreshから3分（既存retry cadence）戻らない場合、FIFO順位/TTLを保存したまま後続の入場を許す。shared slotとunknown exclusive双方を対象とし、生存holderは停止しない。resident復帰は元順位を回復する。短い再提出間隔とmodel/legacy laneの排他は保持する。（原典 FR-10、先頭予約停滞の自動復旧）。
- **FR-011**: 新 target job は旧 state 上書き前に終端予約を掃除する。既存 deferred 予約だけを artifact 待ち前に新 epoch／attempt へ継承し、rank／TTL／refresh 時刻を変えず、古い attempt の cancel から守る。artifact 再 deferred でも順位を保持する。新規予約は作らない（原典 FR-11）。
- **FR-012**: status と admission 診断は bypass 理由、順位保存、同一 verify.run matrix 再提出による復帰を示す（原典 FR-12）。
- **FR-013**: Nextest run の `-E`／`--filterset` の単一の単純な exact `test(=name)` 式を、既存の package／target 規則の下で positive filter として認識する。受理するのは空でない ASCII の Rust 式名前（英字／数字／アンダースコア／コロン）のみ。repeated filterset（Nextest は和集合にする）、広域・複合・否定・不正・未知の式／オプションは Heavy のまま。workspace／複数 package／複数 target の widening が優先する。Cargo test は Nextest 固有のオプション対応を引き継がない（原典 FR-13、T22）。
- **FR-014**: 製品の保存／publication と crash consistency を維持し、本番では常に実 fsync を実行する。同期呼び出しの回数／順序と既存エラー伝播を変えない。test-only のスレッドローカル RAII scope で、耐久性を検証しない個別 test だけ明示 no-op 同期を選べる。既定は real であり、環境変数・設定・production API から変更できない。crash／torn write／marker 再生 test と共有 fixture helper は no-op へ変更しない（原典 FR-14、T24）。
- **FR-015**: Verification queue registrations retain Shared/Exclusive mode; missing legacy mode is Exclusive. While a resident Exclusive head has waited less than 60 seconds, later Shared requests may use free slots. At 60 seconds, stop later-Shared backfill. Retain finite FIFO predecessors and existing holders before admitting Exclusive; 60 seconds is not an absolute start deadline. Do not force older Shared to yield to a legacy Exclusive, because the legacy reader still yields to that older Shared. Keep Shared FIFO, nonresident reservation grace, cancellation, disk admission and legacy kernel exclusion.（原典 FR-15、#5469。受け入れは #5469 AC-1〜4）。
- **FR-016**: `verify.lease.status` は Exclusive 分類、利用可能なら要求コマンドを説明し、legacy holder の executable／worktree を live process metadata から特定する。取得できない metadata は明示する（原典 FR-16、#5469）。
- **FR-017**: 空でない inline `CARGO_TARGET_DIR` を持つ非 Cargo wrapper は build directory を宣言したものとする。相対宣言はコマンドの worktree に対して解決し、既存の shared-slot／artifact-lock 経路を使う。未宣言 wrapper と未知の Cargo plugin は exclusive admission のまま。無効な空宣言は fail closed（原典 FR-17、#5573）。
- **FR-018**: Undeclared exclusive verification commands have a 1200-second execution limit, enforced by the existing owned-process-tree timeout in both inherited and daemon hosts. Keep short-gate limits and ordinary resolved Cargo execution unchanged. FIFO prevents repeated project claims overtaking queued work. Legacy binaries retain kernel safety and require runtime rollout for the new limit.（原典 FR-18、#5573）。
- **FR-019**: verify.lease.status reports the count, oldest and total waiting milliseconds of active queue entries blocked by a currently held exclusive root lock; expired/bypassed reservations are excluded. Preserve per-entry waiting diagnostics.（原典 FR-19、#5573）。
- **FR-020**: Persist the runner process start identity beside its PID in verification lifecycle and attempt records. Recover a dead or reused runner through the successor's authorized verify.run, settling the attempt, VRR and its reservation together. Retain live or uncertain runners and the existing cancellation authority and external-termination budget. Legacy records without identity use a strictly later process creation time only on platforms with stable process start epochs; Linux/WSL retain live legacy PIDs because boot-time clock changes do not prove reuse.（原典 FR-20、#5608。受け入れは #5608 AC-1〜3）。
- **FR-021**: When reservation sweep contention defers target admission before host enrollment, report next_turn_reserved: unknown (typed value null), retain the existing arrival and queued_at_ms, and leave the live holder untouched. Windows CI must execute the existing cross-process FIFO contention regression. Acceptance owner: Issue #5560 AC-1..3; no parent throughput claim.（原典 FR-21、#5560。受け入れは #5560 AC-1〜3）。
- **FR-022**: Pin canonical full/pre-pr verification and hosted CI to the same exact repository Rust toolchain. Capture rustc, Cargo and Clippy versions in tool-generated verification command artifacts. An older host default must not select a different compiler. Owner acceptance: Issue #5612 AC-1..3. Issue #5612 refinement: capture the exact selected compiler with rustc --version only. Three tool queries add no acceptance coverage, and cargo --version has no artifact target under the current GC contract. Treat only the exact rustc --version invocation as an existing 60-second Light diagnostic, with positive/negative regression cases in verification_lease.rs. This adds that file to the plan/tasks boundary; allocator, integrity, Cargo GC admission and GUI remain unchanged.（原典 FR-22 と #5612 refinement。受け入れは #5612 AC-1〜3）。
- **FR-023**: GC distinguishes a legacy/unknown exclusive global verification barrier from an exact Cargo target lock. Persist each retained worktree, measured bytes, lock path, and available lease/PID liveness evidence. Kernel lock ownership remains authoritative; stale ticket/marker files alone never retain caches. Preserve the legacy barrier across deletion, because replacing it with a liveness snapshot permits a successor legacy runner to race deletion.（原典 FR-23、#5569。受け入れは #5569 AC-1〜4）。
- **FR-024**: Under disk pressure preserve merged-before-unmerged priority, reclaim largest caches first within each tier, and recheck pressure before unmerged deletion. Manual dry-run reports the same live lock exclusions as actual execution. Report unreclaimed kept/failed bytes and totals by reason with backward-compatible record defaults.（原典 FR-24、#5569）。
- **FR-025**: Each Heavy/exclusive command releases its lease before the next command reacquires admission. A returning holder follows earlier eligible FIFO reservations, including legacy registration formats; preserve the existing explicit nonresident grace and bounded Shared backfill contracts.（原典 FR-25、#5621。受け入れは #5621 AC-1〜5）。
- **FR-026**: The known gate `node --test scripts/coverage-summary.test.mjs` uses one ordinary verification slot with a 300-second execution bound. Other known short non-Cargo gates retain their 60-second execution bound. Arbitrary Node files/options, preloaded NODE_OPTIONS and unknown wrappers remain exclusive. Preserve measured output, command admission, cancellation, trusted integrity and freshness. Issue #5566 measured all 14 existing Node cases passing in 148 seconds on the shared Windows host; the former 60-second limit caused exit 124 without an assertion failure. PM decision 744ce902-942a-4630-9b11-dae010b85139 authorizes this narrow prerequisite budget correction. A controlled-clock regression must allow the owned process tree at 299 seconds and fail with exit 124 and reclaim it at 301 seconds; the suite is not shortened.（原典 FR-26、#5621。PM decision 744ce902 による狭い前提予算の訂正）。
- **FR-027**: test process で `with_codex_config_lock` が OS 一時領域外の config path を受けた場合、lock file や親 directory を作る前に既存 `gwt_config::home::assert_test_path` で panic する。production（非 test process）の挙動は変えない（原典 FR-27、AC-2(b) Codex trust の test isolation）。
- **FR-028**: FR-1/FR-4 の実測は同じ実canonical4本のN=1直列およびN=2/3/4並列で行い、全PASSの最大NをCPU/メモリ導出の既定上限にする。slots設定による上書きは保持する。原FAIL証跡とBoard test変更前後の時間をPR本文に記録し、最小で単独配送可能なsliceからReady PRへ進む。（原典「2026-10-06 PM 裁定（10:28Z、Board 10783ac8-4141-422f-9788-522be98111b5）」節の第 2 箇条。元は ID なし、転記時に付番）
- **FR-029**: The daemon-hosted verification path must observe child exit without reaping, reclaim the owned process group while the leader still pins its PID/PGID, then reap and disarm connection reclamation within one synchronized transition. Connection cancellation must remain able to reclaim while the leader is still running. Preserve normal/orphan transcript diagnostics, exit codes and terminating signals. The daemon is the sole reaper of its VerificationChild; arbitrary outside waitpid(-1) or SIGCHLD auto-reap is not introduced or supported by this slice. Tests cover cleanup-time wait ownership, normal orphan cleanup, connection cancellation and a controlled substitute for a reused unrelated group. Owner: #5217 AC-1..4.（原典「Issue #5217 acceptance clarification (implementation safety)」節。元は ID なし、転記時に付番。受け入れは #5217 AC-1〜4）
- **FR-030**: Owner #5096 AC-1..4 extends FR-2 after merged PR #5093 (merge 6aeb6bedd0a5c9388d27a07ea50518697d143725). `effective_cargo_target` retains its existing `Result<Option<PathBuf>, String>` contract: metadata execution failure, non-success exit, invalid JSON, and missing/invalid target_directory are Err, never Ok(None). Ok(None) remains the existing non-artifact/unsupported-command classification, with unsupported slotless Cargo already rejected by #5093. Slotless Light and restoration propagate resolution errors before spawning; successful targets retain the shared artifact/GC lock. Known non-artifact commands remain usable. No parallelism, admission, GC, disk, driver-pinning, or trusted-record policy redesign is included.（原典「Issue #5096 — Cargo target resolution failure contract」節。元は ID なし、転記時に付番。文中の FR-2 は本仕様の FR-002。受け入れは #5096 AC-1〜4）
- **FR-031**: This independently deliverable CI slice covers owner #5258 AC-1..4. A new PR head must not wait for an obsolete paired timings job, including a proven base-only synchronization. Proven base-only heads skip paired measurements; product changes and unknown/failed source classification retain measurement and fail-closed required-check propagation. The required `Test (Rust)` context and all other long-job preservation policies remain unchanged. Record real main-target/release-equivalent run and job UTC timestamps proving the obsolete paired run does not block the current required check. This slice does not claim the broader throughput/performance criteria.（原典「Issue #5258 — paired timings admission after base synchronization」節。元は ID なし、転記時に付番。受け入れは #5258 AC-1〜4）
- **FR-032**: Existing measurement isolation remains unchanged. At every ancestor link, stop traversal before name/registry/cycle rejection when the observed parent start_time is newer than its immediate child. Equal timestamps remain valid. Reject genuinely old unregistered gwt ancestors and genuine cycles. Synthetic process snapshots cover PID reuse and cycles; Issue #4148 canonical verify must demonstrate measurement-gate passage before its acceptance is claimed.（原典「Issue #5966: measurement ancestor PID lifetime (owner remains 5966)」節。元は ID なし、転記時に付番。owner は #5966）
- **FR-4358**: Admission wait reasons report holder PID, executable, acquired_at_ms and live child presence. A live verification holder from the same session or worktree is self_hold and returns deferred without waiting out the admission budget, advising verify.lease.release for an idle legacy holder or waiting for the earlier batch. Status uses the same identity test and reports holder_exe/self_hold for all held slots. Unknown or other-worktree holders retain ordinary bounded admission; no release authority is granted by self_hold.（原典 FR-4358、#4358。受け入れは AC-4358）。
- **FR-5624-1**: Automatic GC deletes a target only while its actual filesystem is under pressure. Recheck every candidate, including merged caches; retain targets with unknown filesystem identity. Preserve merged-before-unmerged and largest-first ordering.（原典 FR-5624-1、#5624。受け入れは #5624 AC-1〜4）。
- **FR-5624-2**: Immediately before deletion, refresh live process and tracked launch/pane evidence using canonical filesystem paths (including Windows short-name aliases), while retaining the existing legacy barrier and exact-target artifact guard. Keep worktrees that became active after enumeration.（原典 FR-5624-2、#5624）。
- **FR-5624-3**: 観測した pressure filesystems と filesystem ごとに回収できたバイト数を永続化し、旧 record 互換の既定値を保つ（原典 FR-5624-3、#5624）。
- **FR-5633**: Issue #5609 の既存 bounded retry helper を共通化し、registration の open にだけ適用する。Windows の native os5/os32 だけ合計約1秒の backoff で回復し、恒久失敗は元の native error を保持する。NotFound/DeletePending は即時、try_lock_shared の os33 は非blocking、POSIX は単回実行を維持する。（原典 FR-5633、#5633。受け入れは AC-5633）。
- **FR-5662-1**: pool capacity・root exclusion・番号付き slot を、互換でない時点の allocator／status probe や admission を追加の holder として数えずに観測する。本物の unknown kernel holder と lowered-capacity の会計は保持し、ticket／TTL の欠落だけでは live kernel lock を回収しない（原典 FR-5662-1、#5662。受け入れは AC-5662）。
- **FR-5662-2**: Deferred diagnostics identify current exclusive exclusion, slot exhaustion, FIFO predecessors/draining and disk-budget pressure using the current pool/queue and requested target. Keep per-command release/reacquisition (FR-25), bounded Shared backfill and resource safety unchanged. Existing declared-wrapper and bounded Node admission already minimize known exclusive gates.（原典 FR-5662-2、#5662）。
- **FR-6405**: Windows full verification は、不要な owned fixture processes を harness 終了まで保持しない。範囲を絞った根本原因修復の前後で compile／test-binary／process-lifetime を計測して記録する。元の検証コマンド・deadline・assertions・test inventory は完全な形で保つ（原典 FR-6405、#6405。受け入れは AC-6405）。
- **FR-6735**: When a canonical measured verify.run would encounter an unregistered gwt GUI ancestor, recover without restarting the GUI by executing the identical request in a hidden same-user Windows process-service worker. Prove the worker is outside all Jobs before attaching its dedicated registered kill-on-close Job. Preserve Session/execution authority, full matrix, source fingerprint, admission, raw output and Ready/CI gates. Transfer environment and request only with CurrentUser DPAPI; remove the bridge on every exit. Do not fabricate registration, add a Job to a foreign GUI, change breakaway policy, or accept unreadable/capped targets. The owner Issue #6735 AC remain authoritative; no parent performance AC is completed by this slice.（原典 FR-6735、#6735。受け入れは #6735 の AC が正本）。
- **FR-6744**: For every required nominated Windows PID whose registered Job caps are empty, perform a query-only native any-Job membership check on that PID itself. Unknown native Jobs and unreadable membership are ENVIRONMENT_INCOMPATIBLE before command dispatch, never evidence of an uncapped measurement. Preserve current runner native CPU readback, registered cap relief, descendant context sampling, and ancestry/PID-reuse checks. Recover by using a runtime with verifiable registered uncapped Jobs, or an actually Job-free nominated process; never invent registry evidence or waive a rejection.（原典 FR-6744、#6744。受け入れは AC-6744）。
- **FR-7348**: verify.run の待機を Board と Work で確認できるようにする。共有通知には固定の待機理由、経過時間、待機上限、再開案内を含める。PID・パス・ホスト上の対象やキューの識別子を含む詳細診断はローカルのツール出力で扱う（原典 FR-7348、#7348。受け入れは AC-7348）。
- **FR-7355**: `verify.status` は admission 待機中の実コマンドと、そのコマンドの待機開始からの経過秒数を公開する。待機情報のない既存レコードも読み取れること（原典 FR-7355、#7355。受け入れは AC-7355）。
- **FR-033**: 画面へ渡す担当の活動に、その担当の最新の `verify.run` の様子を含める。渡すのは、状態（待機、実行中、上限で中断、取り消し、合格、不合格、実行中にコードが変わって無効）とその時刻、待機の理由（固定の4つ：同じ worktree の別の検証、共用の build directory、ホストの検証枠、ディスクの空き容量）、待機の開始時刻、待機の上限だけとする。コマンド、PID、パス、枠の持ち主は渡さない（FR-7348）。ディスクの空きが、検証の見込みと下限の合計に足りない間は、枠の空きに関わらずディスクを理由にする。理由は待機が確認の1回分（5秒）を超えてから付け、画面への知らせは理由が変わった時と待機が終わった時だけ送る。経過時間は画面が開始時刻から数え、待機中に定期的な送信や読み取りを足さない。上限で中断した後も、理由と待機の開始時刻を残す。実行プロセスが無くなった記録を待機中とは示さない。結果を残していない旧い記録は「無い」として渡す。同じ理由と上限を `verify.status` にも出す。
- **FR-CPU-DIAG**: The existing Windows child-progress fixture must preserve the first and second sampled child row and independently query the retained owned Child handle for creation FILETIME and kernel/user CPU ticks, preserving the native Result/error and Child::try_wait Result. Label the native query as an adjacent independent observation, not the hidden sysinfo call's result. Missing table/row, zero CPU and query errors must remain distinguishable. Capture diagnostics before assertions or missing-row expectations can discard them.（原典 FR-CPU-DIAG、Windows CPU fixture 診断 slice。受け入れは AC-024／AC-025）。

## 受け入れ基準

- **AC-001**: canonical 検証の実効スループットをホスト資源に応じて N 並列（N はコア数・メモリから導出、設定で上書き可）にする。互いに干渉しない run（別 worktree・別 `CARGO_TARGET_DIR`）は同時に admission される（検証方法：原典 AC-1）。
- **AC-002**: 並列化で失われる性質を列挙して守る: (a) wall-clock 依存テストの安定性（#4740 と整合）、(b) 共有資源（index coordinator、hook trust、ポート）の競合、(c) ディスク使用量の上限。各性質に回帰テストまたは計測を付ける。2026-11-14 オーナー裁定により、(a) は SPEC #4740 に委譲、(b) は AC-026、(c) は AC-007 の証跡で充足する（検証方法：原典 AC-2 と 2026-11-14 オーナー裁定）。
- **AC-003**: 実測で検証する。同じ実 canonical 4 run を直列（N=1）と N=4 同時実行で比較し、総所要時間の比を Issue に記録する（FR-004／AC-006 の方法）。目標は 0.5 以下（2026-11-14 オーナー裁定で旧目標「12 窓で 1/3 以下」から実測基準へ改定）。正式計測は N4 比 0.473028（N1=2,569,758ms、N4=1,215,567ms）で目標を満たす。1/3 に向けた残りの高速化は #7264 に分離した（検証方法：原典 AC-3 と 2026-11-14 オーナー裁定）。
- **AC-004**: `verify.lease.status` が並列スロットごとの holder・待ち行列・推定残り時間を返す。PM と agent が「何本走っていて、自分は何番目か」を 1 回の read で判断できる（検証方法：原典 AC-4）。
- **AC-005**: family の既存 Issue（#3938／#4025／#4425／#4969／#5051／#4998）を本 SPEC の tasks に紐付け、本 SPEC で解消されるもの・独立に残るものを分類して記録する（検証方法：原典 AC-5。分類は原典コメント ID 6011536482 に記録され、分類完了は各 family Issue の修復・closure 完了ではない）。
- **AC-006**: 実 canonical 4 run の直列／並列時間と PASS／FAIL 一致、disk 増分を記録する（旧 AC-3 の 12 run 実 workload を置換）（検証方法：原典 AC-3a）。
- **AC-007**: 共通 target 排他、GC 競合、run-local temp、disk floor／予約の回帰を確認する（検証方法：原典 AC-2a）。
- **AC-008**: PR ブランチの coverage が CI で測られ、閾値未達が PR の赤として出る。`ref: develop` 固定が残っていないことを確認する（検証方法：原典 AC-6）。
- **AC-009**: pre-PR のローカル matrix から、CI が PR で実行する項目が除かれる。除外前後のローカル所要時間を同一 PR で実測して記録する（目標は分単位）（検証方法：原典 AC-7）。
- **AC-010**: ローカル必須から外した項目が CI の PR 実行に存在することを、機械的なチェック（テストまたは lint）で固定する。CI job を消すとそのチェックが落ちる（検証方法：原典 AC-8。FR-008 の required 限定を含む）。
- **AC-011**: Ready／auto-merge のゲートが緩んでいないことを、既存ゲートの回帰テストで示す（検証方法：原典 AC-9）。
- **AC-012**: 本スライス適用後に、実際に 1 本の PR を作成して着地させ、ローカル検証の所要時間と PR 作成までの時間を記録する（代理指標ではなく実配送で示す）（検証方法：原典 AC-10。配送は PR #5093）。
- **AC-013**: private timestamp fixture で grace 内 FIFO／grace 後後続入場／元順位復帰を shared・exclusive 経路で確認する。legacy／model の既存 FIFO 回帰は PASS（検証方法：原典 AC-11。配送は PR #5366）。
- **AC-014**: generic 終端除去・deferred 予約の新 epoch／attempt 継承・rank／TTL／refresh 不変・旧 cancel 隔離・artifact 再 deferred 順位保持を確認する（検証方法：原典 AC-12）。
- **AC-015**: CLI に bypass 理由と復帰手順が表示される（検証方法：原典 AC-13）。
- **AC-016**: Existing classifier tests plus strict equality flag/inline forms prove Light for one package/library, and prove Heavy for broad/compound/missing expressions, Cargo test misuse and widened scope. A real checkout canonical exact Nextest command passes with Light scope and one intended JUnit case. Parent AC2/AC3/T17/T11 remain incomplete; no <=1/3 performance claim.（検証方法：原典 AC-14。配送は PR #5369。親 AC-002／AC-003 は未完了のまま）。
- **AC-017**: 本番の同期要求順序/回数を記録するreal-syncテストと既存persistence回帰全件がPASS。no-op scopeのthread/nesting/panic後の復元、write/rename/assertion維持を確認する。選択testをplan/tasksに一覧化し各testへ耐久性対象外の理由を残す。同一sourceの正式3trial capacity1/4 controlを記録し、親AC3<=1/3は独立判定する。未証明の改善を配送しない。（検証方法：原典 AC-15。配送は PR #5421）。
- **AC-018**: FIFO CLI の private Arena が child 起動前に既存 test pattern の slots=1／disk_budget_bytes=0／stop_launch_below_bytes=0／stop_launch_below_percent=0 を専用 HOME 内だけへ定義し、実ユーザー・機械・本番 disk policy を変更しない（検証方法：原典 AC-16、T-LF-0262）。
- **AC-019**: verification_lease_cli_test.rsの元case/実process間FIFO・0秒・6秒・queued_at・next_turn_reserved・後続予約保持のassertを維持し、修復の最終HEADで同file全通常caseと元Rust shardの対象caseがPASSする。対象0件・別HEAD・isolated retryを代用せず、既存1500秒ignored契約を変更しない。（検証方法：原典 AC-17）。
- **AC-020**: 原CI FAILとfree/floor/budget、disk admission正負を保存し、同HEADのfresh canonical/独立review/必須CI・scope coverage/通常merge・fetched develop包含後にFIFO fixture有限sliceだけを精算する。production floor/FIFO/GC/取消契約と親AC-2/AC-3未達は保持する。（検証方法：原典 AC-18。最終 HEAD での厳密な再検証で精算された）。
- **AC-021**: cancel／grant の元通常 hook FAIL と exact retry PASS を別証拠として保存し、new-slot hook → 登録 → cancel → Cancelled 返却 → File drop／実 kernel lock／queue status の順序を観測して、fixture 前提違反か製品 cleanup 違反か、又は具体的欠測を正本へ分類する（検証方法：原典 AC-19、T-CG-0262）。
- **AC-022**: cancel／grant 調査と修復は元 Cancelled・available=1・queue empty・capacity=1・別 Session／live attempt 保護を維持し、sleep／retry／timeout 増加・global threads=1・assert 緩和で FAIL を隠さない（検証方法：原典 AC-20）。
- **AC-023**: cancel／grant を修正する場合は原因 RED 確認後の最小境界を plan へ記録し、同 HEAD exact case・通常 default-parallel index_coordinator 全 suite・通常 hook・正規配送 gate の fresh 結果を残す。単独 PASS 又は未確定診断を修復完了や親 throughput 達成にしない（検証方法：原典 AC-21。T-CG-ROOT／CI1 の有限配送で精算された）。
- **AC-024**: 既存の Windows owned-child fixture が first／second PID、サンプルした row／CPU または欠落した観測、native birth／kernel／user ticks または query error、child state または state-query error を報告する。production sampling と progress 分類は byte 不変であり、新しい wait／retry／readiness 閾値は導入しない（検証方法：原典 AC-22（Windows CPU fixture 診断節）。配送は PR #6795）。
- **AC-025**: Preserve original job 127517289309 FAIL and distinct retry job 127526852199 PASS with exact raw hashes. Keep all original negative/positive assertions, CPU thresholds, sample window, command and cleanup. Verify the existing local holder suite and hygiene plus the actual Windows case in required CI, then normal Ready/auto-merge and fetched-base delivery. Diagnostic delivery does not claim the intermittent cause is repaired or complete parent AC-2/AC-3.（検証方法：原典 AC-23（Windows CPU fixture 診断節））。
- **AC-026**: 非隔離 path（`/__gwt_protected_test_home__/.codex/config.toml`）への trust 書込みが test で panic し、親 directory を作らないことを回帰テストで固定する。既存 Codex trust の並行/lock テストは隔離 path のまま PASS する。親 AC-2(a)（#4740 依存）と AC-3 はこの slice で主張しない。（検証方法：原典 AC-22（AC-2(b) Codex trust 節）。AC-024 とは別基準であり、出典で区別する）。
- **AC-027**: Acceptance owner: Issue #5469 AC-1..4. Keep live eight-agent before/after wait and legacy occupancy measurement pending until runtime rollout. A synthetic load does not satisfy owner AC-4. Preserve legacy kernel safety and identify holders instead of replacing another agent binary.（検証方法：原典「Issue #5469: bounded exclusive backfill and attribution」節の Acceptance owner 箇条。元は ID なし、転記時に付番）
- **AC-028**: Acceptance owner: Issue #5573 AC-1..4; no parent throughput performance claim.（検証方法：原典「Issue #5573: declared build directories and bounded exclusive commands」節の Acceptance owner 箇条。元は ID なし、転記時に付番）
- **AC-029**: Acceptance owner: Issue #5608 AC-1..3; restart-equivalent and PID reuse regressions must prove successor verification begins without accepting old evidence as PASS.（検証方法：原典「Issue #5608: verification runner identity recovery」節の Acceptance owner 箇条。元は ID なし、転記時に付番）
- **AC-030**: Acceptance owner: Issue #5569 AC-1..4. Existing process/pane and protected-workspace exclusions remain; no UI or host verification scheduling changes.（検証方法：原典「Issue #5569: build artifact GC retention evidence」節の Acceptance owner 箇条。元は ID なし、転記時に付番）
- **AC-031**: Acceptance owner: Issue #5621 AC-1..5 (AC-4/5 added in comment 6210512113). No UI or capacity changes and no claim that a new binary can rewrite a running legacy binary.（検証方法：原典「Issue #5621: FIFO between exclusive batches and bounded Node gates」節の Acceptance owner 箇条。元は ID なし、転記時に付番）
- **AC-032**: Acceptance owner: Issue #5624 AC-1..4. Preserve protected workspaces, manual GC contracts, retention diagnostics and existing verification scheduling. No parent throughput acceptance claim.（検証方法：原典「Issue #5624: volume-scoped automatic GC (owner remains 5624)」節の Acceptance owner 箇条。元は ID なし、転記時に付番）
- **AC-033**: reservation JSON の sibling temp からの rename と open が競合して Windows os5/os32 が返っても、一過性なら上限内で読み直して status を返す。（検証方法：原典「Issue #5633: Windows reservation open recovery」節の Acceptance scenario。元は ID なし、転記時に付番）
- **AC-034**: GUI→daemon→pane has a real unregistered GUI ancestor; the ordinary guard still rejects it, while the supported canonical recovery records an uncapped runner and executes the same commands. A worker already inside a Job, missing containment, failed process-service launch or lost authority refuses before commands. Cancellation/parent exit reclaims the exact worker tree. Ordinary non-measured commands retain their current launch path.（検証方法：原典「Issue #6735 — Windows GUI ancestry recovery (2026-11-04, サチ)」節の Acceptance scenarios。元は ID なし、転記時に付番）
- **AC-035**: a separately nominated live process in an unregistered Job is rejected even when its non-gwt ancestors are ordinary; the same process with a real registered uncapped Job is accepted. Native query failure is rejected. The owner AC2 additionally requires a normal canonical headed PASS on the GUI supported by Issue #6735; no unit or raw PASS substitutes for that result.（検証方法：原典「Issue #6744: nominated measurement target native Job validation」節の Acceptance scenarios。元は ID なし、転記時に付番）
- **AC-036**: existing holder_activity suite and test_hygiene_test pass locally; mandatory Windows library regression CI executes the existing owned-child case at the delivered head.（検証方法：原典「Windows CPU fixture diagnostic slice — 2026-11-06, ヒカル・テラダ」節の Success criteria。元は ID なし、転記時に付番）
- **AC-4358**: Issue #4358 AC-1〜4 が通る。即時 deferral、正当な foreign-holder の待機、並列 target-release 回帰証跡を含み、origin/develop への配送を確認してから完了とする（検証方法：原典 AC-4358）。
- **AC-5633**: Issue #5633 AC-1〜3 の競合ログ、決定的 RED／GREEN、Windows 同時更新テスト 20 回連続ゼロ失敗、fresh canonical pre-pr と Ready PR の develop 配信を確認する。親の throughput／AC-002 全体達成とは区別する（検証方法：原典 AC-5633。配送は PR #5643）。
- **AC-5662**: Issue #5662 AC-1〜3 が、既存 admission 回帰、実 helper process 3 件（foreign project 1 件、同一 project target 2 件）、一貫した status 回帰、deferred-reason assert で示され、origin/develop が source を含むことを確認してから完了とする。親 throughput の主張はしない（検証方法：原典 AC-5662。配送は PR #5674）。
- **AC-5816**: canonical performance verification must observe all canonical root/slot holders and legacy verification holders, remove CPU hard caps for their complete gwt-managed Job ancestry while the lease is held, then restore the configured cap. Preserve ordinary scheduling priorities and kill-on-close containment. Record exact target PIDs, observed Job caps, CPU utilization, admission wait and cap-relief wait. Capped or unreadable measurement environments are ENVIRONMENT_INCOMPATIBLE, never a product FAIL or PASS. Headed commands are measurements; non-browser PTY measurements opt in through a command-local GWT_VERIFY_PERFORMANCE=1 assignment, with GWT_VERIFY_TARGET_PIDS naming an already running external GUI when needed. Runtime Job discovery is restricted to named gwt pane Jobs (the class that receives agent CPU caps), with bounded read-only queries; no system-wide NT handle enumeration.（検証方法：原典 AC-5816、#5816。配送は PR #5826）。
- **AC-6405**: Issue #6405 AC-1〜4 に計測証跡があり、source が origin/develop へ配送されている。サンプリング由来の process 数は下限としてラベルし、cmd のコマンドラインだけから deadlock を推論しない（検証方法：原典 AC-6405。原典で未チェック。本 SPEC は #6405 の配送まで OPEN のまま）。
- **AC-6744**: Issue #6744 の回帰と正当な登録済み target のテストが通り、その supported headed positive evidence が記録され、有限 source が origin/develop へ配送されている。親 throughput 基準を完了にしない（検証方法：原典 AC-6744）。
- **AC-7348**: 待機通知から Work イベントを生成する回帰テストが Issue #6501 の漏えいを再現し、修正後に PASS する。origin/develop に修正が反映されたことを確認する。受け入れ判定の正本は Issue #7348（検証方法：原典 AC-7348）。
- **AC-7355**: 予約待機中の CLI 統合テストを RED → GREEN で確認し、develop への反映を Issue #7355 に記録する（検証方法：原典 AC-7355）。
- **AC-037**: 待機、理由の変化、上限での中断、合格、不合格、無効、実行プロセスの消失、旧い記録の読み取りで、画面へ渡す値が FR-033 のとおりになる。待機が続く間に変わるのは理由だけで、値にコマンドが含まれない（検証方法：`cancellation.rs` と `admission.rs` の単体試験、`verification_admission_cli_test`）。

## 非機能要件

なし（原典に独立した非機能要件の節はない。性能目標（AC-003 の比 0.5 以下）は受け入れ基準側に置かれている）。

## 依存仕様

- test-wall-clock-dependency-elimination（#4740。AC-002(a) の委譲先）
- heavy-verification-serialization（#3576。検証直列化の先行仕様）

関連 Issue: family 既存 Issue #3938／#4025／#4425／#4969／#5051／#4998（AC-005 で分類）、子 Issue 群 #4358／#5096／#5217／#5258／#5469／#5560／#5569／#5573／#5608／#5612／#5621／#5624／#5633／#5662／#5816／#5966／#6405／#6533／#6735／#6744／#7348／#7355、#7264（1/3 への残り高速化）、#5106（artifact lock 自己待ちの修復 owner）。

## 設計

配送順（確定、2026-10-06 12:07Z 時点）: 第 1 スライス = CI-first（FR-006〜FR-009、Mac 側）、第 2 スライス = allocator／N 並列化（FR-001〜FR-005、別端末で並行）。どちらも止めない。CI-first が触ってよい範囲は workflow（coverage.yml／lint.yml）、`verify_derivation.rs`、pre-pr モードの定義と CI 契約テスト、`verification_record.rs` の明示 pre-pr モードの加算的登録（enum variant／handler／derive 登録）、および Verify／Execute の generated asset のうち当該モードの materialization に必要な部分とその materialized test に限られ、trusted record の schema 意味・integrity／fingerprint 計算・admission ロジック・index_coordinator／verification_lease 系（allocator slice の所有）・`.github/workflows/test.yml`（#5059 が claim 済み）には触らない。必要になったら実装せず PM へ上げる。通常の full 導出は変えず、明示 pre-pr モードに限定する。

裁定の記法（原典の PM 裁定）: 「PM 裁定」と書いた節を SPEC へ追記するのは PM だけとする。担当が配送順や範囲の変更を要したときは提案として Board へ出し、PM が Board へ裁定を投稿してその id を SPEC に記録する。SPEC に書かれた Board id は `board.show` で照合できなければならない。照合できない節は PM が見つけた時点で無効化する（11:10Z の節がこの規則で無効化された）。

子 Issue 節の要約: #5096 は FR-002 の failure contract（`effective_cargo_target` の Err／Ok(None) の切り分け）を拡張する。#5217 は daemon-hosted 検証の child 回収契約。#5258 は base 同期後の paired timings admission の skip 条件。#5966 は計測 ancestor PID lifetime の走査規則（親の start_time が子より新しいリンクでは走査を止める）。#6533 は FIFO fixture の private HOME policy（配送済み。チェックポイントと最終配送証跡は原典コメントに保持）。これらの受け入れは各 owner Issue が持ち、本ファイルでは family の文脈として保持する。

暫定運用（原典）: 本 SPEC の着地まで max_active を 12 に戻し、待つだけの窓を増やさない。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #5082 から転記（#8148 第13弾）。基底 FR／AC の連番を FR-001〜FR-027／AC-001〜AC-026 へそろえ、AC-22 の番号衝突を出典併記で解消した。子 Issue 由来の FR／AC は原典 ID のまま保持。
- v2 r1（2026-12-08、#8149）：機能要件 19 行・受け入れ基準 7 行（計 26 行）の文面を、原典（Issue #5082 の spec コメント）の同じ ID の定義の全文に差し替えた。v1 の当該行は、ID は原典と同じだが文面が原典の切り詰め・要約になっていた（条件・識別子・後続の文の欠落）。ID・行末の注記・ほかの節は変更なし。
- v3 r1（2026-12-08、#8149）：原典（Issue #5082 の spec コメント 7137693117＋7137693821）と照合し、切り詰めだった機能要件 2 行（FR-004／FR-022）を原典の全文へ差し替え、原典の ID なしの規範箇条 15 件を追加した（機能要件 5 行 FR-028〜FR-032、受け入れ基準 10 行 AC-027〜AC-036）。あわせて転記注記の plan／tasks コメント件数、対象外の欠落 1 項目（PM 専用 cancel 権限）、設計節の CI-first 変更境界の欠落項目を原典に合わせた。既存の ID は変更なし。
- v4 r1（2026-12-24、#5170）：整形の検査をやめる決定（pr-ci-throughput FR-027）に合わせ、FR-007 と振る舞いのローカルゲートから `cargo fmt` を外した。
- v5 r1（2026-12-26）：待っている検証の理由、開始時刻、上限と、最後の検証の結果を、画面へ渡す担当の活動に足した（FR-033、AC-037）。画面での見せ方は別に決める。
- v6 r1（2026-12-26、#7007）：待機の理由に、ディスクの空き容量を足した（FR-033）。空きが足りずに待つ検証が、画面では「実行中」とだけ見えていたため。
