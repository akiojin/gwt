---
id: issue-pr-kind-identification
title: "Issue 番号と PR 番号を表示・エラー・出力で常に区別する"
area: core
version: 2
revision: 1
status: current
depends_on: []
issues:
  - 4323
supersedes_issues:
  - 4323
---

> 転記注記: 原典は Issue #4323 の本文（2026-10-14 更新の現行本文。SPEC のコメント格納はない）。FR-001〜FR-004 は原典の見出し（`### FR-001:`〜`### FR-004:`）の ID を保持し、見出しの文を各要件の先頭の文として、本文とコード例を続けて 1 行に収めた。原典 AC-1〜AC-8 を AC-001〜AC-008 へ番号順に対応づけた（原典のチェック欄は持ち越さない。現在の原典では AC-1〜AC-8 の全件がチェック済み）。原典の成功基準 3 項目（`cargo test -p gwt-core -p gwt --all-features` が通る／`cargo clippy --all-targets --all-features -- -D warnings` が通る／`issue.view` に PR 番号を渡すと、種別違いを名指しするエラーが返る（手動確認））は AC-008 と AC-002 に包含されるため、個別の対応づけは行っていない。原典にユビキタス言語・ユーザーシナリオ・非機能要件の節はないため、該当する節にはその旨を明記する。状態注記: Issue は completed でクローズ（2026-10-14）。実装は PR #5451 で develop へ配信済み。

## 目的と対象範囲

GitHub は Issue と Pull Request でひとつの番号空間を共有する。`#4119` と `#4122` を並べても、どちらが Issue でどちらが PR かは番号からは判別できない。

gwt の現状はこの曖昧さをそのまま利用者へ渡している。オーナーから「#4199 は PR 番号ですか？ Issue 番号で答えてもらわないと分からない」という指摘を受けた（2026-09-14）。PM も報告の中で両者を混在させており、読み手が毎回照合を強いられている。

対象範囲は gwtd 出力と guidance までである（原典の Out of Scope による）。

## 対象外

- GitHub 側の番号空間の変更（不可能）
- 既存の Issue 本文やコメントに書かれた裸の `#N` の一括書き換え
- GUI の表示変更（本 Issue は gwtd 出力と guidance まで）

## 用語

なし（原典にユビキタス言語・用語定義の節はない）。

## 振る舞い

原典にユーザーシナリオ・受け入れシナリオの節はない。原典の「実測（2026-09-14、現 HEAD）」は、変更前の挙動として次の 3 点を記録する。

- 出力に種別の印が無い。`issue.view number=4119` の出力は先頭が `#4119 [OPEN] fix(ci): ...` とだけ書かれ、Issue であることを示すものがない。この行をコピーして共有した時点で種別が失われる。`pr.view` の出力も同じ形である。
- 取り違えたときのエラーが原因を示さない。`issue.view number=4122`（4122 は PR）は `failed to parse graphql query: GitHub GraphQL returned an unclassified error` を返し、「4122 は PR です。pr.view を使ってください」とは言わない。GraphQL の内部エラーがそのまま出るため、利用者は原因を推測できない。`pr.view number=4119`（4119 は Issue）は `Could not resolve to a PullRequest with the number of 4119` を返し、番号が解決できないことは分かるが、それが Issue であることも、`issue.view` を使えばよいことも示さない。
- 種別を返すフィールドが無い。出力は人間可読テキストで、機械的に種別を判定する手段がない。消費側（PM、GUI、他の skill）は自分で推測するしかない。

## 機能要件

- **FR-001**: 表示形式に種別を含める。`issue.*` / `pr.*` の出力ヘッダを、種別が消えない形にする（`Issue #4119 [OPEN] fix(ci): ...`、`PR #4122 [OPEN] fix(ci): ...`）。`#4119` という裸の表記を gwt の出力から無くす。Board post、window title、`issue.monitor.status` の人間可読部分、PM の報告テンプレートも同じ形に揃える。
- **FR-002**: 取り違えを検出して正しい operation を名指しする。`issue.view` に PR 番号が渡されたら、GraphQL の生エラーを返さず ``#4122 is a pull request, not an issue. Use `pr.view` instead.`` と返す。逆方向（`pr.view` に Issue 番号）も同様に `issue.view` を名指しする。番号が存在しない場合と種別違いを区別すること。
- **FR-003**: 機械可読な種別フィールド。`issue.view` / `pr.view` / `issue.monitor.status` / `pr.list` の各行に `kind: "issue" | "pull_request"` を持たせ、消費側が推測しなくて済むようにする。
- **FR-004**: canonical guidance への反映。`crates/gwt-skills/src/coordination_guidance.rs` に「番号は必ず `Issue #N` / `PR #N` と書く。裸の `#N` を使わない」を明記し、全 agent と PM に配信する。

## 受け入れ基準

- **AC-001**: `issue.view` / `pr.view` の出力ヘッダが `Issue #N` / `PR #N` の形になり、裸の `#N` を出力しない（検証方法：原典 AC-1）。
- **AC-002**: `issue.view` に PR 番号を渡すと、PR であることと `pr.view` を使うことを名指しするエラーが返る。GraphQL の生エラーを露出しない（検証方法：原典 AC-2）。
- **AC-003**: `pr.view` に Issue 番号を渡すと、Issue であることと `issue.view` を使うことを名指しするエラーが返る（検証方法：原典 AC-3）。
- **AC-004**: 種別違いのエラーと、番号自体が存在しないエラーが区別できる（検証方法：原典 AC-4）。
- **AC-005**: `issue.view` / `pr.view` / `pr.list` / `issue.monitor.status` が `kind` フィールドを持ち、`"issue"` または `"pull_request"` を返す（検証方法：原典 AC-5）。
- **AC-006**: `coordination_guidance.rs` に表記ルールが追記され、生成される `gwt-coordination` / `gwt-pm` の SKILL.md に反映される（検証方法：原典 AC-6）。
- **AC-007**: 上記を回帰テストで固定する。とくに AC-2 / AC-3 の種別違い検出（検証方法：原典 AC-7）。
- **AC-008**: `cargo test -p gwt-core -p gwt --all-features` と `cargo clippy --all-targets --all-features -- -D warnings` が通る（検証方法：原典 AC-8）。

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

なし。原典の Related は Issue #4184（inbox の取りこぼし。別件だが `issue.monitor.status` の出力に触れる）で、本仕様の依存ではない。

## 変更履歴

- v1 r1（2026-12-04）：Issue #4323 から移行（初版）。原典の AC-1〜AC-8 を AC-001〜AC-008 へ付番した（対応は MIGRATION.md の対応表に記録）。実装は PR #5451 で配信済み。
- v2 r1（2026-12-08、#8149）：機能要件・受け入れ基準ほかを原典（Issue #4323 の本文）から転記し直した。v1 の文面は、番号は原典と同じだが内容が原典と異なっていた（FR-001・FR-004 は要約、FR-002 と FR-003 は入れ替わったうえ種別値が原典の `"pull_request"` ではなく `"pr"` になっていた。AC-001〜AC-008 は書き起こしで、原典 AC-4・AC-6・AC-7 にあたる基準が無く、v1 の AC-006・AC-008 は原典に無かった。対象外は「明記された事項はない」としていたが原典には Out of Scope 3 項目がある。関連 Issue は #4072 としていたが原典は Issue #4184）。あわせて転記注記を追加し、目的・振る舞いを原典の背景・実測から書き直した。
