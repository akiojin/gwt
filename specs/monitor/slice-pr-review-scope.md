---
id: slice-pr-review-scope
title: "SPEC の slice PR に対する独立レビューの判定範囲を slice 節に限定する"
area: monitor
version: 2
revision: 1
status: current
depends_on:
  - issue-monitor-autonomous-mode
issues:
  - 7942
supersedes_issues:
  - 7942
---

## 目的と対象範囲

### 背景

SPEC #6476 は slice 単位で配送する SPEC だが、slice PR #7939（T-003l1az、head 82ff45ce）の独立レビューが親 SPEC の AC-1〜AC-10（実機 iOS/Android・自己ホスト手順・WAN/Relay・UI）で判定し FAIL を返した。必須 CI 12 件と pre-pr 5/5 は PASS、コード欠陥の指摘は 0 件。Issues monitor は独立レビューの PASS が付くまでマージを保留するため、どの slice PR もマージできない（attempts 4 消費）。再発も確認されている（PR #7939 head 2d759cab80 の再判定も FAIL で、AC-10 の evidence に「コード slice T-003l1az の範囲内に欠陥は無く、失敗は未達の親 AC を反映したもの」と記載）。

## 対象外

対象外として明記された事項はない。なお、マージ後に確認する外部検証 AC（[main-verification] 等）をレビューの必須 criterion から外す件は #7954 の範囲であり、本仕様の対象外である。

## 用語

（元の Issue 本文に用語の定義にあたる記述はない）

## 振る舞い

SPEC の slice PR（担当 slice 節が特定できる PR）の独立レビューは、その slice 節の Acceptance と差分のコード欠陥で判定する。親 SPEC の受け入れ項目は slice PR の合否基準にしない。

## 機能要件

- **FR-001**: 独立レビューは、PR 本文または work 記録から slice 節を特定し、その slice 節の Acceptance で判定する
- **FR-002**: 親 SPEC の未チェックの受け入れ項目だけを理由に slice PR を FAIL にしない
- **FR-003**: SPEC に Acceptance 行付きの slice 節が無い／PR 本文の最初の T id が対象スライスでない等で slice を特定できない場合は、親 SPEC の受け入れ項目で FAIL にせず、needs_human（または PR 本文の slice 宣言を求める指摘）に倒す

- **FR-004**（2026-12-31、#9842）: 範囲の宣言には、`T-003l1az` の形のほかに、`T21.6p.2` のように点で区切った番号も使える。文の終わりの点は番号に入れない
- **FR-005**（2026-12-31、#9842）: 独立レビューが不合格になった時、担当への差し戻しの文に、もう一度レビューされるのは PR に新しいコミットが入った時だけで、題や本文だけを直しても始まらないことを書く。範囲の宣言が無いことが理由の時は、足す行の形も書く

（注記：FR-001〜FR-003 は転記時に受け入れ条件の規範的内容から付番したもので、内容は変更していない。対応表は specs/MIGRATION.md を参照。）

## 受け入れ基準

- **AC-001**: slice PR の独立レビューが、PR 本文または work 記録から slice 節を特定し、その Acceptance で判定する（検証方法：レビュー判定の確認）
- **AC-002**: 親 SPEC の未チェック AC だけを理由に slice PR を FAIL にしないことを回帰テストで確認する（検証方法：回帰テスト）
- **AC-003**: 修正の develop マージ後、SPEC の slice PR が親 AC の未完だけで保留されないことを確認する（検証方法：PM による main 確認。[main-verification]。注記：本基準は元の Issue のクローズ時点でも未達のまま残された）
- **AC-004**: PR #8029（SPEC #4072 Phase A、本文の最初の id が `T-1`）と PR #8036（SPEC #3836、本文の最初の id が後続の `T-004`）のように、SPEC に Acceptance 行付きの slice 節が無い／PR 本文の最初の T id が対象スライスでない場合でも、親 SPEC の AC で FAIL にしない。slice を特定できないときは needs_human（または PR 本文の slice 宣言を求める指摘）に倒し、回帰テストで固定する（PM 観測: Issue コメント 7223623039）（検証方法：回帰テスト）
- **AC-005**: `Slice: T21.6p.2` と書いた PR が、その節の Acceptance で判定される（検証方法：`a_slice_can_be_a_task_id_with_dots`）。（FR-004）
- **AC-006**: 範囲の宣言が無いことだけで不合格になった時、担当に、`Slice:` の行を足してからコミットを push することが届く（検証方法：差し戻しの文の自動テスト）。（FR-005）

## 非機能要件

なし

## 依存仕様

issue-monitor-autonomous-mode（強い自動ゲートと、受け入れ基準スナップショットに対する独立レビューの役割の所有者。本仕様はそのレビューの判定範囲を slice PR について限定する）。

## 変更履歴

- v2 r1（2026-12-31、#9842）：意味変更。点で区切った番号を範囲の宣言に使えるようにし、不合格の後にもう一度レビューされる条件を担当へ伝えるようにした（FR-004・FR-005、AC-005・AC-006）。
- v1 r1（2026-12-04）：Issue #7942 から移行（初版）。転記時に受け入れ基準へ AC-001〜AC-004（元の AC-1〜AC-4 に対応）、機能要件へ FR-001〜FR-003 を付番。対応表は specs/MIGRATION.md を参照。
