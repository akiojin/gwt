---
id: canonical-verification-throughput
title: canonical 検証のスループット（verification lease family の owner）
area: core
version: 1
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

> 転記注記: 原典は Issue #5082 のコメント格納型 SPEC（spec=コメント ID 7137693117＋7137693821、2026-11-24 投稿。本文は sections 索引のみ。plan=コメント ID 7137705718 ほか 5 件、tasks=コメント ID 7138996514 ほか 4 件）。原典は基底の FR-1〜FR-27、子 Issue 節の FR（FR-4358／FR-5624-1〜3／FR-5633／FR-5662-1〜2／FR-6405／FR-6735／FR-6744／FR-7348／FR-7355／FR-CPU-DIAG）と AC-1〜AC-23、子 Issue 節の AC（AC-4358／AC-5633／AC-5662／AC-5816／AC-6405／AC-6744／AC-7348／AC-7355）を持つため、付番は基底の連番のみ FR-001〜FR-027／AC-001〜AC-025 へそろえ、子 Issue 由来の ID は原典のまま保持した（MIGRATION.md の付番対応表に記録。内容・確定状態は変えない）。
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

## 用語

- **canonical 検証**: `verify.run` による正式検証。証跡の integrity・Ready Gate・Heavy／Light 分類・reclaim 条件を維持する
- **verification lease**: canonical 検証の同時実行を制御する lease。slot allocator が N 並列を管理する
- **CI-first**: 重量級の検証を PR の CI へ寄せ、pre-PR のローカルゲートを速い部分集合へ縮める方針（第 1 スライス）
- **resident／nonresident 予約**: lease の待ち行列における予約の在籍状態。nonresident 予約には 3 分の grace 後の順位保存 bypass がある

## 振る舞い

- canonical 検証はホスト資源に応じて N 並列（このホストでは N=4）で admission される。互いに干渉しない run（別 worktree・別 `CARGO_TARGET_DIR`）は同時に走る。
- pre-PR のローカルゲートは速い部分集合（fmt、変更クレートの clippy、当該 Issue の AC を固定するテスト、CI に無い検証）だけになり、重量級は PR の CI が担う。
- `verify.lease.status` は並列スロットごとの holder・待ち行列・推定残り時間を返し、PM と agent が 1 回の read で順位を判断できる。
- 待ち行列は FIFO を保ち、順位保存・取消・GC の契約は並列化でも壊れない。

## 機能要件

- **FR-001**: N はホスト CPU／メモリから導出し、このホストは 4。host-wide config.toml `[verification] slots` で上書きできる。model／index lane の単一排他は維持し、verification 専用容量のみ増やす。旧 binary 混在は安全側に倒す（原典 FR-1、PM 裁定 2026-10-06）。
- **FR-002**: effective Cargo target と GC 削除を同じ kernel lock で保護し、child の TMPDIR／TEMP／TMP を run-local に分離する。通常 OAuth は衝突が実証された場合だけ対象とし、既存 fixture の port=0 を保全する（原典 FR-2）。
- **FR-003**: 1 run の disk 予算は代表 PR の canonical full matrix 前後で effective target と TMP の増分を測定し、最大増分×1.2 を既定とする。設定で上書き可能。既存 floor（20GiB／5%）と同一 volume の予約を allocator の短い排他内で計算する（原典 FR-3）。
- **FR-004**: 性能比較は同じ実 canonical run 4 本の直列 baseline と N=4 同時実行を比較し、総所要時間と各 run の PASS／FAIL 一致を記録する。12 claimant admission 合成ベンチは補助とする。目標未達なら実測値をそのまま報告し、達成を偽らない（原典 FR-4）。
- **FR-005**: slot allocator → 干渉防止 → status 拡張の順で最小 slice を作る。status の見た目改善は後続に回せる。証跡 integrity・Ready Gate・Heavy／Light 分類・reclaim 条件を維持する（原典 FR-5）。
- **FR-006**: coverage を PR ブランチで測れるようにする。`coverage.yml` の `ref: develop` 固定と schedule 限定を解き、PR 上で PR head を測る。閾値判定（90%／80%）は CI 側で行い、失敗は PR の赤として出す（原典 FR-6、CI-first スライス）。
- **FR-007**: pre-PR のローカルゲートを「速い部分集合」に縮める。残すのは (a) `cargo fmt` (b) 変更クレートの clippy (c) 当該 Issue の AC を固定する RED→GREEN テスト (d) CI に存在しない検証のみ。CI が PR で実行する項目をローカル必須から外す（原典 FR-7）。
- **FR-008**: ローカル必須から外してよいのは、**`required_status_checks.contexts` に含まれる job が覆っている項目だけ**とする。required でない job は赤でも auto-merge が先行するため、外すと検証の穴になる。対応表は「ローカル必須から外した項目 → それを覆う required context 名」の写像とし、required に存在しない context を指していたら落ちるテストまたは lint を置く。required の context 名と job 名の一致が前提なので、job 名を変更してはならない（原典 FR-8、2026-10-06 10:33Z の厳格化で確定した文面）。
- **FR-009**: Ready／auto-merge の既存ゲート（CI 緑・マージ可能・未解決レビュー 0・Agent Visual Check）は一切緩めない。変えるのは「PR 作成前にローカルで何を要求するか」だけ（原典 FR-9）。
- **FR-010**: 有効な pool 容量を持つ verification lane では、非 resident 予約が最終 refresh から 3 分（既存 retry cadence）戻らない場合、FIFO 順位／TTL を保存したまま後続の入場を許す。shared slot と unknown exclusive の双方を対象とし、生存 holder は停止しない。resident 復帰は元順位を回復する（原典 FR-10、先頭予約停滞の自動復旧）。
- **FR-011**: 新 target job は旧 state 上書き前に終端予約を掃除する。既存 deferred 予約だけを artifact 待ち前に新 epoch／attempt へ継承し、rank／TTL／refresh 時刻を変えず、古い attempt の cancel から守る。artifact 再 deferred でも順位を保持する。新規予約は作らない（原典 FR-11）。
- **FR-012**: status と admission 診断は bypass 理由、順位保存、同一 verify.run matrix 再提出による復帰を示す（原典 FR-12）。
- **FR-013**: Nextest run の `-E`／`--filterset` の単一の単純な exact `test(=name)` 式を、既存の package／target 規則の下で positive filter として認識する。受理するのは空でない ASCII の Rust 式名前（英字／数字／アンダースコア／コロン）のみ。repeated filterset（Nextest は和集合にする）、広域・複合・否定・不正・未知の式／オプションは Heavy のまま。workspace／複数 package／複数 target の widening が優先する。Cargo test は Nextest 固有のオプション対応を引き継がない（原典 FR-13、T22）。
- **FR-014**: 製品の保存／publication と crash consistency を維持し、本番では常に実 fsync を実行する。同期呼び出しの回数／順序と既存エラー伝播を変えない。test-only のスレッドローカル RAII scope で、耐久性を検証しない個別 test だけ明示 no-op 同期を選べる。既定は real であり、環境変数・設定・production API から変更できない。crash／torn write／marker 再生 test と共有 fixture helper は no-op へ変更しない（原典 FR-14、T24）。
- **FR-015**: Verification queue の登録は Shared／Exclusive mode を保持し、欠けた legacy mode は Exclusive とする。resident Exclusive head の待ちが 60 秒未満の間、後続 Shared は空き slot を使える。60 秒で後続 Shared の backfill を止める。有限の FIFO 前任者と既存 holder を保持してから Exclusive を admission する。60 秒は絶対の開始期限ではない（原典 FR-15、#5469。受け入れは #5469 AC-1〜4）。
- **FR-016**: `verify.lease.status` は Exclusive 分類、利用可能なら要求コマンドを説明し、legacy holder の executable／worktree を live process metadata から特定する。取得できない metadata は明示する（原典 FR-16、#5469）。
- **FR-017**: 空でない inline `CARGO_TARGET_DIR` を持つ非 Cargo wrapper は build directory を宣言したものとする。相対宣言はコマンドの worktree に対して解決し、既存の shared-slot／artifact-lock 経路を使う。未宣言 wrapper と未知の Cargo plugin は exclusive admission のまま。無効な空宣言は fail closed（原典 FR-17、#5573）。
- **FR-018**: 未宣言の exclusive 検証コマンドには 1200 秒の実行上限を課し、既存の owned-process-tree timeout で両ホスト（inherited／daemon）に強制する。短い gate の上限と通常の解決済み Cargo 実行は変えない（原典 FR-18、#5573）。
- **FR-019**: `verify.lease.status` は、現在保持されている exclusive root lock に block されている active queue entries の件数・最古・合計待ちミリ秒を返す。期限切れ／bypass 済み予約は除く（原典 FR-19、#5573）。
- **FR-020**: runner の process start identity を PID の隣に verification lifecycle と attempt records へ永続化する。死んだ／再利用された runner は後継の正規 `verify.run` で回復し、attempt・VRR・予約を一緒に精算する（原典 FR-20、#5608。受け入れは #5608 AC-1〜3）。
- **FR-021**: reservation sweep contention で target admission が host enrollment 前に deferred された場合、`next_turn_reserved: unknown`（型付き null）を報告し、既存の arrival と `queued_at_ms` を保持し、live holder に触れない（原典 FR-21、#5560。受け入れは #5560 AC-1〜3）。
- **FR-022**: canonical full／pre-pr 検証と hosted CI を同じ正確なリポジトリ Rust toolchain に固定する。選択された compiler を `rustc --version` のみで採取し、検証コマンド artifact に残す（原典 FR-22 と #5612 refinement。受け入れは #5612 AC-1〜3）。
- **FR-023**: GC は legacy／unknown exclusive の global verification barrier と正確な Cargo target lock を区別する。保持した worktree ごとに、実測バイト数・lock path・lease／PID liveness 証跡を永続化する。kernel lock の所有が権威であり、stale な ticket／marker file だけでは cache を保持しない（原典 FR-23、#5569。受け入れは #5569 AC-1〜4）。
- **FR-024**: disk pressure 下では merged-before-unmerged の優先を保ち、各 tier 内で最大の cache から回収し、unmerged 削除の前に pressure を再確認する。手動 dry-run は実際の実行と同じ live lock 除外を報告する（原典 FR-24、#5569）。
- **FR-025**: 各 Heavy／exclusive コマンドは lease を解放してから次のコマンドが admission を取り直す。戻ってきた holder は、legacy 登録形式を含む先行の適格な FIFO 予約に従う（原典 FR-25、#5621。受け入れは #5621 AC-1〜5）。
- **FR-026**: 既知の gate `node --test scripts/coverage-summary.test.mjs` は通常の verification slot 1 つと 300 秒の実行上限を使う。他の既知の短い非 Cargo gate は 60 秒の上限を保つ。任意の Node ファイル／オプション、preload された NODE_OPTIONS、未知の wrapper は exclusive のまま（原典 FR-26、#5621。PM decision 744ce902 による狭い前提予算の訂正）。
- **FR-027**: test process で `with_codex_config_lock` が OS 一時領域外の config path を受けた場合、lock file や親 directory を作る前に既存 `gwt_config::home::assert_test_path` で panic する。production（非 test process）の挙動は変えない（原典 FR-27、AC-2(b) Codex trust の test isolation）。
- **FR-4358**: Admission 待機理由は holder PID・executable・acquired_at_ms・live child の有無を報告する。同一 session／worktree の live verification holder は self_hold であり、admission budget を待ち切らずに deferred を返し、idle な legacy holder なら `verify.lease.release` を、実行中なら先行 batch の完了待ちを案内する（原典 FR-4358、#4358。受け入れは AC-4358）。
- **FR-5624-1**: 自動 GC は、対象の実 filesystem が pressure 下にある間だけ target を削除する。全候補（merged cache を含む）で再確認し、filesystem identity が不明な target は保持する（原典 FR-5624-1、#5624。受け入れは #5624 AC-1〜4）。
- **FR-5624-2**: 削除の直前に、canonical filesystem path（Windows の短い名前の alias を含む）で live process と tracked launch／pane 証跡を再読する。列挙後に active になった worktree は保持する（原典 FR-5624-2、#5624）。
- **FR-5624-3**: 観測した pressure filesystems と filesystem ごとに回収できたバイト数を永続化し、旧 record 互換の既定値を保つ（原典 FR-5624-3、#5624）。
- **FR-5633**: #5609 の既存 bounded retry helper を共通化し、registration の open にだけ適用する。Windows の native os5／os32 だけ合計約 1 秒の backoff で回復し、恒久失敗は元の native error を保持する（原典 FR-5633、#5633。受け入れは AC-5633）。
- **FR-5662-1**: pool capacity・root exclusion・番号付き slot を、互換でない時点の allocator／status probe や admission を追加の holder として数えずに観測する。本物の unknown kernel holder と lowered-capacity の会計は保持し、ticket／TTL の欠落だけでは live kernel lock を回収しない（原典 FR-5662-1、#5662。受け入れは AC-5662）。
- **FR-5662-2**: Deferred 診断は、現在の pool／queue と要求 target を使って、現在の exclusive exclusion・slot 枯渇・FIFO 前任者／draining・disk-budget pressure を特定する（原典 FR-5662-2、#5662）。
- **FR-6405**: Windows full verification は、不要な owned fixture processes を harness 終了まで保持しない。範囲を絞った根本原因修復の前後で compile／test-binary／process-lifetime を計測して記録する。元の検証コマンド・deadline・assertions・test inventory は完全な形で保つ（原典 FR-6405、#6405。受け入れは AC-6405）。
- **FR-6735**: canonical の計測対象 verify.run が未登録の gwt GUI ancestor に遭遇する場合、GUI を再起動せず、同一要求を隠れた同一ユーザーの Windows process-service worker で実行して回復する。worker が全 Job の外にいることを証明してから、専用の登録済み kill-on-close Job に付ける。環境と要求は CurrentUser DPAPI でのみ転送し、bridge は全ての終了経路で除去する（原典 FR-6735、#6735。受け入れは #6735 の AC が正本）。
- **FR-6744**: 要求された nominated Windows PID の登録済み Job caps が空の場合、その PID 自体に query-only の native any-Job membership check を行う。未知の native Job と読めない membership はコマンド dispatch 前に ENVIRONMENT_INCOMPATIBLE とし、cap の無い計測の証拠にしない（原典 FR-6744、#6744。受け入れは AC-6744）。
- **FR-7348**: verify.run の待機を Board と Work で確認できるようにする。共有通知には固定の待機理由、経過時間、待機上限、再開案内を含める。PID・パス・ホスト上の対象やキューの識別子を含む詳細診断はローカルのツール出力で扱う（原典 FR-7348、#7348。受け入れは AC-7348）。
- **FR-7355**: `verify.status` は admission 待機中の実コマンドと、そのコマンドの待機開始からの経過秒数を公開する。待機情報のない既存レコードも読み取れること（原典 FR-7355、#7355。受け入れは AC-7355）。
- **FR-CPU-DIAG**: 既存の Windows child-progress fixture は、最初と 2 回目にサンプルした child row を保持し、保持している owned Child handle に対して creation FILETIME と kernel／user CPU ticks を独立に照会し、native の Result／error と `Child::try_wait` の Result を保持する。native 照会は隣接する独立観測とラベルし、隠れた sysinfo 呼び出しの結果としない（原典 FR-CPU-DIAG、Windows CPU fixture 診断 slice。受け入れは AC-024／AC-025）。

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
- **AC-016**: 既存 classifier テストと strict equality の flag／inline 形式で、1 package／library では Light、広域／複合／欠落した式・Cargo test の誤用・widened scope では Heavy を証明する。実 checkout の canonical exact Nextest コマンドが Light scope で意図した JUnit case 1 件で通る（検証方法：原典 AC-14。配送は PR #5369。親 AC-002／AC-003 は未完了のまま）。
- **AC-017**: 本番の同期要求順序／回数を記録する real-sync テストと既存 persistence 回帰全件が PASS。no-op scope の thread／nesting／panic 後の復元、write／rename／assertion 維持を確認する（検証方法：原典 AC-15。配送は PR #5421）。
- **AC-018**: FIFO CLI の private Arena が child 起動前に既存 test pattern の slots=1／disk_budget_bytes=0／stop_launch_below_bytes=0／stop_launch_below_percent=0 を専用 HOME 内だけへ定義し、実ユーザー・機械・本番 disk policy を変更しない（検証方法：原典 AC-16、T-LF-0262）。
- **AC-019**: `verification_lease_cli_test.rs` の元 case／実 process 間 FIFO・0 秒・6 秒・queued_at・next_turn_reserved・後続予約保持の assert を維持し、修復の最終 HEAD で同 file 全通常 case と元 Rust shard の対象 case が PASS する（検証方法：原典 AC-17）。
- **AC-020**: 原 CI FAIL と free／floor／budget、disk admission 正負を保存し、同 HEAD の fresh canonical／独立 review／必須 CI・scope coverage／通常 merge・fetched develop 包含後に FIFO fixture 有限 slice だけを精算する（検証方法：原典 AC-18。最終 HEAD での厳密な再検証で精算された）。
- **AC-021**: cancel／grant の元通常 hook FAIL と exact retry PASS を別証拠として保存し、new-slot hook → 登録 → cancel → Cancelled 返却 → File drop／実 kernel lock／queue status の順序を観測して、fixture 前提違反か製品 cleanup 違反か、又は具体的欠測を正本へ分類する（検証方法：原典 AC-19、T-CG-0262）。
- **AC-022**: cancel／grant 調査と修復は元 Cancelled・available=1・queue empty・capacity=1・別 Session／live attempt 保護を維持し、sleep／retry／timeout 増加・global threads=1・assert 緩和で FAIL を隠さない（検証方法：原典 AC-20）。
- **AC-023**: cancel／grant を修正する場合は原因 RED 確認後の最小境界を plan へ記録し、同 HEAD exact case・通常 default-parallel index_coordinator 全 suite・通常 hook・正規配送 gate の fresh 結果を残す。単独 PASS 又は未確定診断を修復完了や親 throughput 達成にしない（検証方法：原典 AC-21。T-CG-ROOT／CI1 の有限配送で精算された）。
- **AC-024**: 既存の Windows owned-child fixture が first／second PID、サンプルした row／CPU または欠落した観測、native birth／kernel／user ticks または query error、child state または state-query error を報告する。production sampling と progress 分類は byte 不変であり、新しい wait／retry／readiness 閾値は導入しない（検証方法：原典 AC-22（Windows CPU fixture 診断節）。配送は PR #6795）。
- **AC-025**: 原 job 127517289309 の FAIL と別 retry job 127526852199 の PASS を正確な raw hash とともに保持する。元の正負 assert・CPU 閾値・sample window・command・cleanup を全て保つ（検証方法：原典 AC-23（Windows CPU fixture 診断節））。
- **AC-026**: 非隔離 path（`/__gwt_protected_test_home__/.codex/config.toml`）への trust 書込みが test で panic し、親 directory を作らないことを回帰テストで固定する。既存 Codex trust の並行／lock テストは隔離 path のまま PASS する（検証方法：原典 AC-22（AC-2(b) Codex trust 節）。AC-024 とは別基準であり、出典で区別する）。
- **AC-4358**: Issue #4358 AC-1〜4 が通る。即時 deferral、正当な foreign-holder の待機、並列 target-release 回帰証跡を含み、origin/develop への配送を確認してから完了とする（検証方法：原典 AC-4358）。
- **AC-5633**: Issue #5633 AC-1〜3 の競合ログ、決定的 RED／GREEN、Windows 同時更新テスト 20 回連続ゼロ失敗、fresh canonical pre-pr と Ready PR の develop 配信を確認する。親の throughput／AC-002 全体達成とは区別する（検証方法：原典 AC-5633。配送は PR #5643）。
- **AC-5662**: Issue #5662 AC-1〜3 が、既存 admission 回帰、実 helper process 3 件（foreign project 1 件、同一 project target 2 件）、一貫した status 回帰、deferred-reason assert で示され、origin/develop が source を含むことを確認してから完了とする。親 throughput の主張はしない（検証方法：原典 AC-5662。配送は PR #5674）。
- **AC-5816**: canonical performance verification は、全 canonical root／slot holders と legacy verification holders を観測し、lease 保持中はその完全な gwt-managed Job ancestry の CPU hard cap を外し、終了後に設定済み cap を復元しなければならない。通常の scheduling 優先度と kill-on-close containment は保持する。対象 PID・観測した Job caps・CPU 使用率・admission wait・cap-relief wait を記録する。cap 付き・読取不能な計測環境は ENVIRONMENT_INCOMPATIBLE であり、製品の FAIL／PASS にしない（検証方法：原典 AC-5816、#5816。配送は PR #5826）。
- **AC-6405**: Issue #6405 AC-1〜4 に計測証跡があり、source が origin/develop へ配送されている。サンプリング由来の process 数は下限としてラベルし、cmd のコマンドラインだけから deadlock を推論しない（検証方法：原典 AC-6405。原典で未チェック。本 SPEC は #6405 の配送まで OPEN のまま）。
- **AC-6744**: Issue #6744 の回帰と正当な登録済み target のテストが通り、その supported headed positive evidence が記録され、有限 source が origin/develop へ配送されている。親 throughput 基準を完了にしない（検証方法：原典 AC-6744）。
- **AC-7348**: 待機通知から Work イベントを生成する回帰テストが Issue #6501 の漏えいを再現し、修正後に PASS する。origin/develop に修正が反映されたことを確認する。受け入れ判定の正本は Issue #7348（検証方法：原典 AC-7348）。
- **AC-7355**: 予約待機中の CLI 統合テストを RED → GREEN で確認し、develop への反映を Issue #7355 に記録する（検証方法：原典 AC-7355）。

## 非機能要件

なし（原典に独立した非機能要件の節はない。性能目標（AC-003 の比 0.5 以下）は受け入れ基準側に置かれている）。

## 依存仕様

- test-wall-clock-dependency-elimination（#4740。AC-002(a) の委譲先）
- heavy-verification-serialization（#3576。検証直列化の先行仕様）

関連 Issue: family 既存 Issue #3938／#4025／#4425／#4969／#5051／#4998（AC-005 で分類）、子 Issue 群 #4358／#5096／#5217／#5258／#5469／#5560／#5569／#5573／#5608／#5612／#5621／#5624／#5633／#5662／#5816／#5966／#6405／#6533／#6735／#6744／#7348／#7355、#7264（1/3 への残り高速化）、#5106（artifact lock 自己待ちの修復 owner）。

## 設計

配送順（確定、2026-10-06 12:07Z 時点）: 第 1 スライス = CI-first（FR-006〜FR-009、Mac 側）、第 2 スライス = allocator／N 並列化（FR-001〜FR-005、別端末で並行）。どちらも止めない。CI-first が触ってよい範囲は workflow（coverage.yml／lint.yml）、`verify_derivation.rs`、pre-pr モードの定義と CI 契約テスト、および `verification_record.rs` の明示 pre-pr モードの加算的登録に限られ、trusted record の schema 意味・integrity／fingerprint 計算・admission ロジックには触らない。

裁定の記法（原典の PM 裁定）: 「PM 裁定」と書いた節を SPEC へ追記するのは PM だけとする。担当が配送順や範囲の変更を要したときは提案として Board へ出し、PM が Board へ裁定を投稿してその id を SPEC に記録する。SPEC に書かれた Board id は `board.show` で照合できなければならない。照合できない節は PM が見つけた時点で無効化する（11:10Z の節がこの規則で無効化された）。

子 Issue 節の要約: #5096 は FR-002 の failure contract（`effective_cargo_target` の Err／Ok(None) の切り分け）を拡張する。#5217 は daemon-hosted 検証の child 回収契約。#5258 は base 同期後の paired timings admission の skip 条件。#5966 は計測 ancestor PID lifetime の走査規則（親の start_time が子より新しいリンクでは走査を止める）。#6533 は FIFO fixture の private HOME policy（配送済み。チェックポイントと最終配送証跡は原典コメントに保持）。これらの受け入れは各 owner Issue が持ち、本ファイルでは family の文脈として保持する。

暫定運用（原典）: 本 SPEC の着地まで max_active を 12 に戻し、待つだけの窓を増やさない。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #5082 から転記（#8148 第13弾）。基底 FR／AC の連番を FR-001〜FR-027／AC-001〜AC-026 へそろえ、AC-22 の番号衝突を出典併記で解消した。子 Issue 由来の FR／AC は原典 ID のまま保持。
