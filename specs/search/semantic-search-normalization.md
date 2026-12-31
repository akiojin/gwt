---
id: semantic-search-normalization
title: セマンティック検索の正常化 — 全スコープが実際に検索でき、実機で end-to-end に検証される
area: search
version: 6
revision: 1
status: current
depends_on: []
issues:
  - 5429
supersedes_issues:
  - 5429
---

# セマンティック検索の正常化 — 全スコープが実際に検索でき、実機で end-to-end に検証される

> 転記注記: 原典は Issue #5429 のコメント格納型 SPEC（spec=コメント ID 6224049338、plan=コメント ID 6182926033）。原典は親 AC-1〜AC-4 と子 Issue ごとの FR（FR-5434-1 等の子番号付き ID）で構成されるため、転記時にファイル内 ID へ付け替えた（MIGRATION.md の付番対応表に原典 ID との対応を記録。内容・確定状態は変えない）。原典のチェック欄は持ち越さない（原典では AC-1〜AC-4 は全件確定済み）。子 Issue（#5430〜#5437・#5485・#5562・#5782）は本仕様の実装 Issue であり、個別の仕様ファイルは作らない。配送証跡の詳細は原典コメントに残し、本ファイルには確定した契約と要点のみを転記する。状態注記: Issue は完了クローズ（親 AC-1〜AC-4 は 2026-11-14 に全て確定）。

## 目的と対象範囲

セマンティック検索（メモリ・ソース・Issue・Board・SPEC・Discussions・Work・Docs・Reports）の全スコープが、実機で実際に検索でき、その状態を継続して検証するテストがあることを定める。発端はユーザー指摘（2026-10-14）を受けて PM が Windows v9.120.0 で全スコープを実測したところ、7 スコープすべての検索が 13〜32 秒かかったうえで失敗していたこと。完了条件は「全スコープが実機の Windows で検索でき、その状態を継続して検証するテストがある」こと。方針は「1 経路 1 Issue に分け、計測付きで早く merge する」。

## 対象外

- 検索モデルそのものの変更、検索順位の品質改善（本仕様は可用性と正常化が対象）
- UI の新規 surface の追加
- #5941（背景 build fixture の回帰。別 owner。本仕様の AC-3 が要求する CI 接続自体は維持されている）
- 子 Issue #5434 の境界（原典の文面）：対象は検索実行のみ。背景 build の checkpoint / 公開方式 / lease admission / UI は対象外。
- 子 Issue #5433 の境界（原典の文面）：境界: 索引更新・health・statusのみ。モデル、検索順位、UIの追加変更は対象外。
- 子 Issue #5437 の境界（原典の文面）：境界: crates/gwt/tests/index_resource_harness_test.rs と .github/workflows/nightly.yml、必要なCI契約のみ。検索runtime・UIの機能変更は行わない。
- 子 Issue #5435 の境界（原典の文面）：対象: crates/gwt/src/index_resources.rs の計測・既存テスト。lease / scheduler / モデル / GUI は変更しない。
- 子 Issue #5436 の境界（原典の文面）：境界: broker.rs、index_resources.rs、index_worker.rs と既存の index_coordinator.rs 回帰。モデル、検索方式、UIは変更しない。
- 子 Issue #5562 の境界（原典の文面）：境界: 検索モデル、lease scheduler、UIの新規surface、他scopeの索引方式は変更しない。
- 子 Issue #5485 の境界（原典の文面）：GUI変更と他の子Issueの受入は本範囲外。

## 用語

- **スコープ**: 検索対象の種別（specs / issues / files / files_docs / memory / board / discussions / works / reports）
- **broker**: 索引の自動更新と build の調整を行う仕組み
- **heavy lease**: モデルを使う重い処理のための排他リース
- **常駐 worker**: 検索モデルを読み込んだまま再利用される検索 worker
- **CAS**: content-addressed store。files 索引の重複排除と checkpoint 再開の基盤

## 振る舞い

原典が記録した不具合の機序:

- issues の build 開始時に書く `BUILD_INCOMPLETE` の番兵が、build 中ずっと（kill された場合は永久に）`repair_stopped` と判定され、1 スコープの停止が複数スコープの検索全体を拒否していた。
- 検索の heavy lease 待機は最大 10 秒だが、背景 build が lease を手放すのは 16 文書ごとの checkpoint（実測 17.6 秒）だったため、検索は必ず SEARCH_UNAVAILABLE になっていた。
- files の base build（1,747 文書、1 文書約 1.1 秒）が時間枠内に終わらず公開されなかった。
- broker が自動更新するのは files / files_docs / issues だけで、board / discussions / works / specs / memory は自動更新されず、health check は「ソースに文書があるのに索引が空」を検出しなかった。
- 検索のたびに runner を新しく起動しモデルを読み込み直していた（13〜32 秒の大半）。
- 実 runner で全スコープを end-to-end に検証する Windows のテストがなかった。

確認済みの非問題: files は worktree ごとに全件を作っていない（git tree ごとに共有 base を 1 つ持ち、CAS で重複を排除し、worktree ごとには差分の overlay だけを持つ。その他のスコープは repo 単位で 1 つ）。

正常化後の振る舞い:

- 全スコープが自動で差分更新され、索引の件数は実ソースと一致する。1 スコープの異常は他のスコープの検索を止めない（部分成功）。
- 検索は常駐 worker のモデルを再利用し、warm 状態では各スコープ 5 秒以内に応答する。背景 build は文書の永続化ごとに優先要求を確認し、検索へ譲渡する。
- PM の Reports は投稿されると自動で索引に入り、他のスコープと同じ形で検索できる。

## 機能要件

検索モデルの常駐再利用（子 Issue #5434）:

- **FR-001**: GUI と CLI の search-multi は同一 runtime / runner version のモデルを再利用し、各リクエストの索引は開き直す（原典 FR-5434-1）。
- **FR-002**: 常駐 worker は最終リクエスト後 300 秒間使われなければ終了し、検索元の異常切断時も計算を続けない（原典 FR-5434-2）。

全スコープの自動更新とソース整合性（子 Issue #5433）:

- **FR-003**: broker は全8スコープを自動更新対象とし、repo 共有スコープのソース変更を検出して差分更新する（原典 FR-5433-1）。
- **FR-004**: health は実ソースの文書数と索引数を比較し、非空ソースの空索引を unhealthy とする。works を model-free index.status に含める（原典 FR-5433-2）。
- **FR-005**: board の staging/publication の件数不一致を再現して根本修正し、Windows 実 runner で board / discussions / works のソースと公開索引の一致を検証する（原典 FR-5433-3）。

Windows の全スコープ実モデル E2E（子 Issue #5437）:

- **FR-006**: 先行版の公開の前と main 向けの PR の Windows の検査で checkout の実 runner と実 E5 model を使い、specs / issues / files / files_docs / memory / board / discussions / works を build して検索する。各scopeに関連文書と無関係文書を用意し、関連文書が上位3件に入り、warm検索が5秒以内であることを検証する。cold初期化時間は別記録する（原典 FR-5437-1）。
- **FR-007**: 既存の実モデル背景 build・lease 譲渡・再開テストを同じ検査で必須実行する。失敗は先行版の公開を止める（原典 FR-5437-2。2026-12-30 に置き場所を改訂）。

runner 資源の計測境界（子 Issue #5435）:

- **FR-008**: runner_tree はホスト上の index runner 自身とその子だけを集計し、GUI・agent pane・cargo 等の兄弟ツリーを除外する。runner が存在しない時は idle とする。再利用する常駐検索 worker も lease owner の親子関係に依存せず計測する（原典 FR-5435-1）。
- **FR-009**: owner 全体の資源値を runner_tree として公開しない。JSON / CLI の既存フィールドを維持する（原典 FR-5435-2）。

broker の owner 回収と empty tree 除外（子 Issue #5436）:

- **FR-010**: scan/status は owner kernel lock が解放された Running/DirtyDuringRun を回収し、未完了の最新要求を再実行可能に戻す。PID の存在だけで所有権を判定しない（原典 FR-5436-1）。
- **FR-011**: empty/unborn Git tree は Files base の対象として登録しない。repo 共有の他スコープ更新は継続する（原典 FR-5436-2）。
- **FR-012**: running は有効な owner lock のある target のみを数える。read-only inspect 契約は維持する（原典 FR-5436-3）。

query worker readiness（子 Issue #5485）:

- **FR-013**: index.status は既存の常駐 query worker の model_state（cold / warming / warm）、PID、累積 model_load_ms を公開する。最初の model constructor/import の前に warming を公開し、正常終了後だけ warm にする。既に保持する revision の再利用は warm を維持する（原典 FR-5485-1）。
- **FR-014**: worker の初期状態、idle 終了、異常終了後の残存 endpoint、読み込み失敗は cold とする。status はモデルの起動や検索を実行しない（原典 FR-5485-2）。

SPEC / Issue の単一索引（子 Issue #5562）:

- **FR-015**: repo 共有の issues 世代ストアに通常 Issue の1レコードと SPEC の見出しチャンクを格納する。gwt-spec ラベルの Issue は通常 Issue レコードから除き、SPEC の全文（sections/spec.md 優先、body fallback）をチャンク化する（原典 FR-5562-1）。
- **FR-016**: 既存 scopes specs / issues は同じ索引への種別フィルターとする。既定検索は両種を含み、specResults / issueResults の既存 wire と各 skill の入口は維持する（原典 FR-5562-2）。
- **FR-017**: 旧 separate store は新契約として信頼せず、cache から atomic generation を構築する。TTL / source-revision cache / source drift / incremental vector copy / checkpoint resume を同じ契約へ揃える（原典 FR-5562-3）。

checkpoint と検索譲渡（子 Issue #5431。原典は FR 番号を持たず文章で定めるため、転記時に付番）:

- **FR-018**: 背景の files v2 / legacy files full / issues build は1文書を永続化するごとに優先要求を確認し、検索へ譲渡しなければならない。foreground batching と CAS/staging 再開、model heavy lane の排他・burst fairness は維持する（元は ID なし、転記時に付番。原典 #5431 節の規範内容）。

build 番兵と部分成功（子 Issue #5430。同上）:

- **FR-019**: build 番兵は build の生存判定と中断時の回収を行い、停止した build が索引を永久に repair_stopped のままにしない。1 スコープの停止が複数スコープの検索全体を拒否せず、健全なスコープは部分成功として結果を返す（元は ID なし、転記時に付番。原典 #5430 節と背景の規範内容）。

CAS checkpoint の再開（子 Issue #5432。同上）:

- **FR-020**: CAS checkpoint は時間枠内に終わらない base build の未公開進捗を保存し、プロセスをまたいで再開できなければならない。CLI status は v2 の進捗を参照する（元は ID なし、転記時に付番。原典 #5432 節の規範内容）。

ready 表示と検索可用性の再発修正（Issue #7493。原典の追補節）:

- **FR-021**: runtime ready は query worker と admission の可用性を反映しなければならない。cold 起動では cached model のオンライン再確認を検索の必須依存にしない。HNSW が読めない scope は status でも unhealthy とし、別の健全な scope の結果を止めない。期限・retry・検索モデル・順位は変更しない（元は ID なし、転記時に付番。原典 #7493 節の規範内容）。

変わっていない文の計算値の再利用:

- **FR-022**: issues の索引で、ラベル・開閉・章の番号などの付随情報だけが変わり、文（表題と本文、SPEC は表題・見出し・章の本文）が同じレコードは、計算済みの値を写し、モデルで計算し直さない。文が1文字でも違うレコードは必ず計算し直す。写してよいのは、固定したモデルの版で計算したと記録してあり、置き場の文と値がその記録と合う物だけとする。別の版の値、版の分からない値、記録の無い値（この決まりより前に作られた索引を含む）、明示の修復（repair）では写さず、計算し直す。

索引に入らない変更と、確かめ直し:

- **FR-023**: issues の索引で、元の課題が変わっても索引のレコードが1つも変わらない時（コメント、閉じた課題、索引に入る長さより後の本文、`spec.md` 以外の章など）は、新しい世代を作らず、元の新しい版を認めた記録だけを書く。省いてよいのは、今の世代の全レコードの中身を同じ更新の中で確かめ、元、控え、世代の一覧が一致した時だけとする。壊れたレコードがある時、前の公開が途中で切れていた時、明示の修復の時は、今までどおり作り直す。新しい世代を公開した後の確かめでは、同じ更新の中で中身を確かめ済みのレコードは、置き場に残っている事だけを見る。使わなくなったレコードは、公開のたびに片付け、たまり続けないようにする。
- **FR-024**: Issue と SPEC の検索は、1回の間、同じ世代を持ったまま答える。レコードの置き場を開くのと、全レコードの中身の確かめは、1回の検索で1度だけにする（失敗した組み立てが残っている時と、読み取りの鍵を取れない時は除く）。その間、世代の公開と片付けは待つ。確かめた結果を、次の検索に持ち越してはならない。

## 受け入れ基準

- **AC-001**: 子 Issue がすべて close している（検証方法：GitHub 上で子 Issue #5430〜#5437・#5485・#5562・#5782 の全 CLOSED を確認。2026-11-14 に確認済み）。
- **AC-002**: Windows 実機で、全スコープ（specs / issues / files / files_docs / memory / board / discussions / works）の検索が、それぞれ 1 件以上の妥当な結果を 5 秒以内に返す（検証方法：先行版の前の Windows の実 E5 E2E。PM 裁定により 5 秒契約は query/current background 両モデルが ready の場合とし、cold の所要時間は別記録する）。
- **AC-003**: 上記を検証する end-to-end テストが CI（Windows）で継続して走る（検証方法：先行版ごとの実行と、失敗で公開が止まること）。
- **AC-004**: PM の Reports（`pm.report.post` で投稿された digest・Q&A・指示の記録）を新しい検索スコープ `reports` として索引する。投稿されたら自動で索引に入り、`search` / `gwt-search` から他のスコープと同じ形で引ける。結果には投稿日時・種別（digest / qa）・関係する Issue 番号を出す。他プロジェクトの Reports は混ざらない。AC-002 の全スコープ検証に `reports` を加え、「過去に PM がユーザーに何と答えたか」を自然文で引けることを実機で確かめる。Windows / macOS の両方で、投稿から 1 分以内に検索結果へ出ること（検証方法：両 platform の実 E5 測定。原典の実測は macOS 40,342ms・Windows 44,007ms、いずれも上限 60,000ms 以内）。
- **AC-005**: ready のスコープを Windows 実機で連続検索し、同一 worker PID、warm model_load_ms=0、2 回目以降の応答 2 秒以内を記録する（検証方法：原典 Issue #5434 節の受け入れシナリオ。元は ID なし、転記時に付番）。
- **AC-006**: GUI が lease を取得して runner を起動していない状態は idle。runner とその子が存在する状態はそのツリーだけを集計する（検証方法：原典 Issue #5435 節の受け入れシナリオ。元は ID なし、転記時に付番）。
- **AC-007**: 生存中ownerはscanで変更されず、kill後はrunningから除外され最新epochが再実行できる。empty/unborn起動でもrepo共有6scopeは登録される（検証方法：原典 Issue #5436 節の受け入れシナリオ。元は ID なし、転記時に付番）。
- **AC-008**: Windows で既存 worker の endpoint を通した cold→warming→warm、2回目 query の warm、idle 後 cold を回帰確認する。実 E5 初回 query の warming と再検索の warm/model_load_ms=0 を別記録する（検証方法：原典 Issue #5485 節の受け入れシナリオ。元は ID なし、転記時に付番）。
- **AC-009**: mixed source で重複なし、両scopeの種別filter、SPEC section更新とlabel切替/削除の反映を既存Python/Rustテストで証明する。同じfixture・embedding条件で旧/新のディスクサイズ・build時間・cold/warm検索時間を記録する。実E5の測定値とfake embeddingの回帰値は区別する（検証方法：原典 Issue #5562 節の成功基準。元は ID なし、転記時に付番）。
- **AC-010**: Windows 実機連続3回成功は実測後にのみ確定する（検証方法：原典 Issue #7493 節。元は ID なし、転記時に付番）。
- **AC-011**: 索引に入れた Issue のラベルだけ、または SPEC Issue の開閉だけを変えて索引を更新すると、モデルは一度も呼ばれず、新しいラベルと状態が索引に出て、値は前と同じになる。表題か本文を変えたとき、モデルの版が違う・分からないとき、置き場の文か値が記録と違うとき、明示の修復のときは、必ず計算し直す（検証方法：runner unit。FR-022）。
- **AC-012**: 索引に入らない所だけを変えて索引を更新すると、モデルは呼ばれず、世代も検索の中身も前と同じままで、索引は最新と表示される。レコードを1件壊してから更新すると、元の中身に戻る。1件だけ変えた更新では、全レコードの中身を読むのは1回だけになる（検証方法：runner unit。FR-023）。
- **AC-013**: Issue と SPEC を一緒に検索しても、置き場を開くのと全レコードの確かめは1度だけで、結果は別々に検索した時と同じになる。検索の後に公開した物と、検索の間に壊れた物は、次の検索で分かる（検証方法：runner unit。FR-024）。

## 非機能要件

- **NF-001**: warm 状態の検索応答は各スコープ 5 秒以内（AC-002 と同一の契約。測定条件は両モデル ready 時）。常駐 worker の再訪検索は model_load_ms=0 で、2 回目以降の応答は 2 秒以内を目標とする（原典 #5434 の受け入れシナリオ）。
- **NF-002**: Reports の投稿から検索結果への反映は 1 分以内（AC-004 と同一の契約）。

## 依存仕様

なし（検索基盤の個別仕様とは別に、可用性の正常化を横断で定める親仕様）。

## 設計

- 配送は子 Issue 単位で行われた: #5430（PR #5472、番兵の生存判定・部分成功）、#5432（PR #5474、CAS checkpoint）、#5431（PR #5468 / #5477、checkpoint と warming 表示）、#5433（PR #5487、全スコープ自動更新）、#5434（PR #5473、常駐 worker。revision 別保持の修正は PR #5591、Windows 交互実測の CI 接続は PR #6129）、#5435（PR #5494、資源計測）、#5436（PR #5496、owner 回収）、#5437（PR #5492、Windows E2E）、Reports スコープ（PR #5555）、#5485（PR #5679、readiness）。
- 5 秒契約の解釈（PM 裁定、#5431）: 5 秒は query/current background 両モデルが ready の場合の契約。background cold の warming 表示と 30 秒枠、query cold 所要時間の別記録が本仕様の範囲で、query worker readiness status は #5485 が担う。
- #5434 の revision 別保持: 根本原因は shared scope の default revision と Files v2 の pinned revision を1枠で上書きしていたこと。revision 別の保持に改め、ピーク worker memory は保持 revision 分増え得るが既存の 300 秒 idle 終了で解放する。

## 変更履歴

- v1 r1（2026-12-04）: 初版。Issue #5429（コメント格納型 SPEC）から転記。原典の子番号付き FR（FR-5434-1 等）を FR-001〜FR-017 へ付け替え、FR 番号のなかった #5430／#5431／#5432／#7493 の規範内容に FR-018〜FR-021 を付番した。原典 AC-1〜AC-4 を AC-001〜AC-004 へ対応づけた。
- v2 r1（2026-12-08、#8149）：原典（Issue #5429 のコメント 6224049338）と箇条単位で照合した。切り詰められていた FR-006（対象スコープの列挙が「全スコープ」に置き換わっていた）を原典の全文へ差し替え、原典にあって本ファイルに無かった子 Issue の受け入れシナリオ・成功基準 6 件を AC-005〜AC-010 として原文のまま追加し、対象外に子 Issue ごとの境界 7 項目を原文で追加した。差し替え 1 件、追加 6 件。
- v3 r1（2026-12-29）：FR-022 と AC-011 を追加した。ラベルや開閉だけの変更でもレコードの番地が変わり、同じ文を計算し直していたため、文が同じなら計算済みの値を写す。変えた基準は無い。
- v4 r1（2026-12-30、#5170）：意味変更。実 E5 モデルの Windows の確認を、毎晩の検査から、先行版の公開を止める検査へ移した（FR-006・FR-007、AC-002・AC-003 の該当の語）。確かめる中身と 5 秒の基準は変えていない。
- v5 r1（2026-12-31、#6979）：FR-023 と AC-012 を追加した。索引に入らない変更でも世代を1つ作り直し、1回の更新で全レコードを2回読み直していたため。検索の結果と基準は変えていない。
- v6 r1（2026-12-31、#8112）：FR-024 と AC-013 を追加した。Issue と SPEC の検索1回で、置き場を4回開き、全レコードを4回読み直していて、その間ホスト共有の lease を持ち続けていたため。検索の結果と基準は変えていない。
