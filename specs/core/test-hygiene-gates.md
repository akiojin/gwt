---
id: test-hygiene-gates
title: テスト衛生ゲート — flake の 3 機序に「書いた時点で落ちる」機械的ゲートを置く
area: core
version: 2
revision: 1
status: current
depends_on: []
issues:
  - 4551
supersedes_issues:
  - 4551
---

# テスト衛生ゲート — flake の 3 機序に「書いた時点で落ちる」機械的ゲートを置く

> 転記注記: 原典は Issue #4551 のコメント格納型 SPEC（コメント ID 5768524072、2026-09-21。plan はコメント ID 5759527579）。原典は FR を持たず、方針と AC-1〜AC-8 で構成されるため、転記時に規範内容から FR-001〜FR-007 を付番した（MIGRATION.md の付番対応表に記録。内容・確定状態は変えない）。原典 AC-1〜AC-8 を AC-001〜AC-008 へ対応づけた（原典のチェック欄は持ち越さない）。子 Issue 節（#4681・#4689・#4692・#4708・#5044・#5218・#4998・#5721・#5684・#7479）は振る舞い／設計へ出典付きで要約し、それらの受け入れは各 owner Issue が保持する。差異注記: 原典の棚卸し結果（2026-09-22）が原典自身の前提を 2 点訂正している — (1)「機序は 3 つに収束する」は成立しておらず第 4 の機序が要る（#4367 と `cli/verification_record.rs` は (A)(B)(C) のいずれでもない）、(2)「ゲートで検出できるものは close」も成立しない（台帳に行が無いことは違反が無いことを意味せず、helper 経由の間接依存は構造的に不可視）。この訂正は原典のまま記録し、第 4 の機序は別 owner の残件として引き継がれている。状態注記: Issue は完了クローズし、AC-1〜AC-8 はすべて充足と評価された（2026-09-22 最終評価）。 追記（v1 r2）: 原典の現行版（コメント 5768524072）の子 Issue 節が ID を付けて定義している受け入れ基準 9 件（AC-4708-1〜4、AC-5218-1〜3、AC-5721-1〜2）を、原典の ID と文面のまま、受け入れ基準の節の末尾に原典の節名の小見出しで収録した（原典で AC-4708-4・AC-5218-1・AC-5218-3 は未チェック、残り 6 件はチェック済み）。

## 目的と対象範囲

テストの flake を 1 件ずつ修正する運用が機能していない。2026-06-10 の #3040 から 2026-09-21 の #4550 まで、同一機序の open Issue が 16 件積み上がり、1 件直すたびに別の 1 件が現れて総数が減らない。根本原因は、新しく書かれるテストを止める仕組みが無く、発見が常に事後であること。本仕様は、flake の機序ごとに「書いた時点で落ちる」機械的ゲートを置き、事後発見を事前拒否に変える。既存 16 件の個別修正はゲート導入後にゲートが検出する形へ寄せる。

機序の分類（原典の分類。ただし下記の訂正注記参照）:

- **(A) 壁時計依存** — #3699 / #4023 / #4220 / #4476 / #4550。sub-100ms の `Duration` で順序を仮定し、飽和ホストでは前提が崩れる
- **(B) プロセス全体状態の無施錠アクセス** — #3591 / #3855 / #3983 / #4014 / #4497。env / PATH / HOME / cwd はプロセス単位で共有され、`env_test_lock` を取らずに読み書きすると同一 lib の並列テストを踏む。#4014 は逆に lock 自体が deadlock している
- **(C) 子プロセス・リソースの未回収** — #3040 / #3845 / #3911 / #3954 / #4182。子プロセスを待たずに抜ける、解放を観測せずに次へ進む

## 対象外

- 既存 16 件すべての実修正（本仕様はゲートと分類まで。個別修正は各 Issue が持つ）
- Windows 固有のデッドロック（#4014 / #4182）の実装修正そのもの
- 棚卸しで判明した「第 4 の機序」の解消（別 owner が要る残件として引き継ぎ済み）

## 用語

- **衛生ゲート**: テストコードの書き方そのものを機械的に検査し、flake の機序に当たる書き方を CI で落とす仕組み
- **台帳（baseline）**: `test_hygiene_baseline.txt`。既存の違反箇所を列挙し、新規違反の混入と切り分けるための記録
- **機序 (A) / (B) / (C)**: 上記の flake 発生機序の分類

## 振る舞い

- ゲートはテストが書かれた時点で働く。違反する書き方が入ると CI が落ち、事後の flake 発見に頼らない。
- 既存違反は台帳に列挙され、新規違反だけがゲートで落ちる。台帳の行の有無は違反の有無を意味しない（間接依存は構造的に不可視でありうる）。
- 既存 Issue の棚卸しでは、各 Issue を機序へ分類し、ゲートで検出できるものはゲート側の課題へ統合する。統合できないものは理由を明記して残す。

## 機能要件

- **FR-001**: 機序 (A) のゲート。テストコード中で deadline / timeout を構成する `Duration::from_millis` / `from_secs` に閾値未満の定数を渡す箇所を機械的に検出して CI で落とす。閾値と、正当な例外の宣言方法（明示的な allow 属性など）を決めて文書化する（元は ID なし、転記時に付番。原典 AC-1 の規範内容）。
- **FR-002**: 機序 (A) の代替手段。壁時計に頼らず deadline 超過を決定的に表現する仕組み（注入可能な clock、または transport 側で deadline 経過を観測してから応答する）を用意する（元は ID なし、転記時に付番。原典 AC-2 の規範内容）。
- **FR-003**: 機序 (B) のゲート。テスト内の `std::env::set_var` / `remove_var` / `set_current_dir` を、共有ロックを保持せずに呼ぶ箇所で CI が落ちる（元は ID なし、転記時に付番。原典 AC-3 の規範内容）。
- **FR-004**: `env_test_lock` が自己デッドロックしない形（再入可能性か、保持範囲の縮小）に是正する。是正はソース互換に行い、検証テストは独立したテストバイナリ（`crates/gwt-core/tests/env_lock_reentrancy.rs`）に置き、境界つきで待ってハングせず fail させる（元は ID なし、転記時に付番。原典 AC-4 と AC-4 是正方針の規範内容）。
- **FR-005**: 機序 (C) のゲート。テストが生成した子プロセスの未回収を検出し、suite 終了時に残存する子プロセスがあれば落とす（元は ID なし、転記時に付番。原典 AC-5 の規範内容）。
- **FR-006**: flake 検出ジョブ。既定並列度で対象 suite を N 回連続実行し、1 回でも結果が揺れたら落ちる CI ジョブを追加する。N と対象範囲、実行頻度を決めて文書化する（元は ID なし、転記時に付番。原典 AC-6 の規範内容）。
- **FR-007**: 既存 flake Issue の棚卸しと機序分類を行い、ゲートで検出できるものは個別 Issue を close してゲート側の課題に統合する。統合できないものは理由を明記して残す（元は ID なし、転記時に付番。原典 AC-7 の規範内容）。

## 受け入れ基準

- **AC-001**: (A) のゲート。テストコード中で deadline / timeout を構成する `Duration::from_millis` / `from_secs` に閾値未満の定数を渡す箇所を機械的に検出して CI で落とす。閾値と、正当な例外の宣言方法（明示的な allow 属性など）を決めて文書化する（検証方法：原典 AC-1）。
- **AC-002**: (A) の代替手段。壁時計に頼らず deadline 超過を決定的に表現する仕組み（注入可能な clock、または transport 側で deadline 経過を観測してから応答する）を用意し、#4550 をその第一号として書き換える（検証方法：原典 AC-2）。
- **AC-003**: (B) のゲート。テスト内の `std::env::set_var` / `remove_var` / `set_current_dir` を、共有ロックを保持せずに呼ぶ箇所で CI が落ちる（検証方法：原典 AC-3）。
- **AC-004**: (B) の deadlock 解消。`env_test_lock` が #4014 のように自己デッドロックしない形（再入可能性か、保持範囲の縮小）に是正する（検証方法：原典 AC-4）。
- **AC-005**: (C) のゲート。テストが生成した子プロセスの未回収を検出する。suite 終了時に残存する子プロセスがあれば落ちる（検証方法：原典 AC-5）。
- **AC-006**: flake 検出ジョブ。既定並列度で対象 suite を N 回連続実行し、1 回でも結果が揺れたら落ちる CI ジョブを追加する。N と対象範囲、実行頻度（毎 PR か nightly か）を決めて文書化する（検証方法：原典 AC-6）。（2026-12-30 改訂：この CI ジョブは終わりとする。止める力を持たないまま毎晩失敗し、直されなかったためである。`specs/ci/pr-ci-throughput.md` FR-030）
- **AC-007**: 既存 16 件の棚卸し。各 Issue が (A)(B)(C) のどれに属するかを本仕様にぶら下げ、ゲートで検出できるものは個別 Issue を close してゲート側の課題に統合する。統合できないものは理由を明記して残す（検証方法：原典 AC-7）。
- **AC-008**: `cargo test -p gwt-core -p gwt --all-features` と `cargo clippy --workspace --all-targets --all-features -- -D warnings` が PASS する（検証方法：原典 AC-8）。

### Issue #4708: runtime probe テストの決定性と検出境界

- **AC-4708-1**: prepare該当テストと曖昧/失敗wrapper判定から実時間deadline依存を除去する。deadline延長、ignore、除外、assert緩和は不可。
- **AC-4708-2**: gwt-agent/gwt-dockerのproduction deadline依存テストとpre-commit/canonical/coverage搭載経路を一覧化する。
- **AC-4708-3**: 既存hygieneの秒単位/関数内部deadlineの見逃し原因を説明し、既知ResolvedContainerRuntime::resolve入口の理由なし利用を検出する。alias/間接呼出等の限界も明記する。
- **AC-4708-4**: coverage経路を他テストと並行して5回連続PASS、fresh canonical検証を満たす。

### Issue #5218: post-merge fixture の時間依存

- **AC-5218-1**: profile-save / malformed-prefs configure-save と canvas-before-claim の fixture が、製品の prefs 250ms / IPC 200ms の処理速度に依存せず、永続化結果と事象順序を検証する。
- **AC-5218-2**: 壊れた prefs からの回復保存と非 launch、codex の pool / mirror 切替、max_active=1 の正確な既存 pane 採用、canvas→claim 順序、永続化後の claim readback を維持する。製品の timeout 値と authority / fallback 挙動を変えない。
- **AC-5218-3**: focused regression、snapshot 省略 mutation、test hygiene、fmt、変更 crate の clippy、必須 CI が PASS する。MAX epoch fixture は既存 c67308ed4 / d3175218e を再利用する。

### Issue #5721: RuntimeHook lock wait fixture の競合同期

- **AC-5721-1**: 実 contention と解放を同期し、既存 120ms 保持と lock_wait_ms >= 75 / parse_ms < lock_wait_ms の assertion を維持する。固定 sleep 延長・許容値緩和はしない。
- **AC-5721-2**: profiling module を同一 process 8 並列で20回実行し、0失敗を canonical verify.run に記録する。

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

なし。

関連する既存 Issue: 本仕様が束ねる 16 件（#3040・#3591・#3699・#3845・#3855・#3911・#3954・#3983・#4014・#4023・#4182・#4220・#4367・#4476・#4497・#4550）、#4227（#4367 の前身）、AC-4 の実装を分割した #4580（PR #4585 で着地）、子 Issue 節の owner（#4681・#4689・#4692・#4708・#5044・#5218・#4998・#5721・#5684・#7479）。

## 設計

充足の根拠（原典の最終評価、2026-09-22）: AC-001 は `test_hygiene_test.rs::workspace_sources_pass_every_hygiene_gate`（`short-wall-clock`、閾値 100ms、例外宣言 `// test-hygiene: allow-short-duration <理由>`、理由が空なら落ちる）。AC-002 は transport 側で deadline 経過を観測してから応答する形で #4550 の 2 テストを書き換え。AC-003 は同じテストの `unlocked-process-env`（ただし検出は関数スコープの直接呼び出しに限られる既知の限界がある）。AC-004 は #4580 / PR #4585 で着地（`env_lock() -> &'static EnvLock` が深さカウンタで再入可能になり、1,468 箇所の呼び出しは 1 箇所も書き換えていない）。AC-005 は `scripts/ci-check-orphan-processes.sh` を `Test (Rust)` に配線。AC-006 は `scripts/ci-flake-detect.sh` + `flake-detection` ジョブ（N=20 上限／対象は変更された cargo test target／毎 PR）。AC-007 の棚卸し結果は 16 件を実測分類し 6 件 close、9 件を理由つきで open 維持（#4014 は実施前から CLOSED）。

AC-7 の棚卸しで判明した限界（原典の記録）: (B) ゲートの検出は同一関数内の直接呼び出しに限られ、helper 経由の間接的な process env 依存（#3855 / #3983）は静的走査では原理的に見えない。逆に #3040 のように台帳の行が報告された欠陥とは別事象のこともある。ゲートの反応・無反応はどちらも単独では close の根拠にならない。第 4 の機序の候補は #4367 と `crates/gwt/src/cli/verification_record.rs` で、別 owner が要る残件として PM へ報告済み。

子 Issue 節の要約（受け入れは各 owner Issue が保持）: #4681 は native watcher 配送期限への衛生ゲート拡張（秒単位の OS 配送期限と既知機序の組み合わせを検出）。#4689 は配送テストの決定化（FixtureWatcher の許可、fake は filter/batch/dedup を持たない）。#4692 は Docker 子孫回収テストの起動同期（ready 通知後に budget 開始）。#4708 は runtime probe テストの決定性と検出境界（AC-4708-1〜4 のうち AC-4708-4 は原典で未チェック）。#5044 は mapping / reuse / descendant fixture の完了事象への同期。#5218 は post-merge fixture の時間依存（AC-5218-1・AC-5218-3 は原典で未チェック）。#4998 は target lock 解放観測と flake 失敗ログ。#5721 は RuntimeHook lock wait fixture の競合同期。#5684 は PM preparation fixture の完了同期。#7479 は absent-runtime fleet close fixture の census 同期。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #4551 から転記（#8148 第12弾）。
- v1 r2（2026-12-08、#8149）：原典（Issue #4551 の spec コメント 5768524072）の現行版に ID つきの定義行があり本ファイルに定義行が無かった受け入れ基準 9 件（AC-4708-1〜4、AC-5218-1〜3、AC-5721-1〜2）を、原典の ID と文面のまま追加した。既存の行は変更なし。
- v2 r1（2026-12-30、#5170）：意味変更。AC-006 の flake 検出ジョブを終わりとした。失敗しても何も止めない検査を流さない定め（`specs/ci/pr-ci-throughput.md` FR-030）に合わせた。書いた時点で落とす機械的なゲート（AC-001〜AC-005）は変えていない。
