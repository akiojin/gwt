---
id: review-window-launch-failure-visibility
title: レビュー窓が hook 実行前に死んだとき、起動失敗として inbox に出る
area: monitor
version: 1
revision: 2
status: current
depends_on:
  - issue-monitor-autonomous-mode
issues:
  - 4923
supersedes_issues:
  - 4923
---

# レビュー窓が hook 実行前に死んだとき、起動失敗として inbox に出る

> 転記注記: 原典は Issue #4923 の本文格納型 SPEC（spec=本文、plan=コメント ID 5955388274）。原典は FR を持たず、#4815 の AC-3 の引き継ぎ・実測した 3 つの機序・修正案 A/B・AC-1〜AC-5 で構成されるため、転記時に FR-001〜FR-003 を付番した（MIGRATION.md の付番対応表に記録。内容・確定状態は変えない）。原典 AC-1〜AC-5 を AC-001〜AC-005 へ対応づけた（原典のチェック欄は持ち越さない。原典では全件チェック済み）。本文末尾の tasks 成果物は転記対象外。状態注記: Issue は完了クローズ（PR #7061、2026-11-11 マージ）。
> 注記（コメント側の AC 候補）: コメントには、同一 Issue に対する session 再生成の inbox 記録（コメント ID 5974472212）と `pane.list` が backend の既知一覧に無い窓の行を返す phantom 行（コメント ID 5974651202）という 2 件の AC 候補が観測記録として投稿されたが、いずれも本仕様の AC には採られず、配送（PR #7061）は AC-1〜AC-5 の範囲で実施された。phantom 行の観測自体は別欠陥の記録として残る。

## 目的と対象範囲

\#4815 の AC-3 は「実装窓が起動直後に hook 実行前に死んだとき、起動失敗として inbox に出す」を要求したが、その実装では hook で起動失敗を inbox に書く形だったため、hook が走る前に死んだ窓では成り立たず、#4815 自身の検証記録がそれを実証した（`workspace.ensure failed` は hook が走らないうちに起き、hook は 1 回も実行されず、inbox に起動失敗は残らず、状態は `done` と表示された）。本仕様はこの AC-3 を #4815 から切り出して引き継ぎ、レビュー窓（#4815 が対象としたのと同じ review dispatch 機構）について、hook の実行を前提にしない形で成立させる。親 SPEC は #3200（issue-monitor-autonomous-mode）。

## 対象外

- 実装窓の死の扱いそのもの（#4815 の残りの範囲。本仕様が引き継ぐのは #4815 の AC-3 のみ）
- 実装窓への機構の拡張可否の判定（別 Issue #4933 が担う）
- `pane.list` と backend の既知一覧の不一致（コメントに観測記録があるが、本仕様の AC には採られていない）

## 用語

- **review dispatch**: Issue Monitor がレビュー窓を起動する配送機構。ledger と canvas は本仕様の配送でも再利用された
- **hook 前の死**: レビュー窓が起動直後、hook が 1 回も実行される前に終了すること

## 振る舞い

実測した 3 つの機序（いずれも hook 実行前の死で、inbox に起動失敗が出なかった）:

```text
機序1  workspace.ensure failed（#4815 自身の検証記録）
機序2  hook が走る前に窓が落ちる（2026-10-03、#4932 のレビュー窓）
機序3  窓が作られず attempt が消える（2026-10-03、#4230 のレビュー窓）
```

- レビュー窓が hook 実行前に死んでも、inbox の行に起動失敗として現れる。成功と区別できる形で、かつ既存の `done` 表示と混ざらない。
- PM は窓を開かずに、どのレビュー窓が死んだかを inbox の行から判定できる。
- 死んだ窓は他の起動済み窓の状態を壊さない。

## 機能要件

- **FR-001**: daemon が、launch binding を持たない review window を、review ledger / snapshot の `review_dispatch` 観測から Issue へ解決できるようにする（元は ID なし、転記時に付番。原典の修正案 A）。
- **FR-002**: reconcile が、初回から死亡した review pane も束縛し、hook 前の死を launch failure として書き込む。通知と snapshot の両到着順で重複計上を防ぎ、生存 pane を先に束縛し、古い死亡 pane で現在の review を閉じない（元は ID なし、転記時に付番。原典の修正案 B と配送記録の確認内容）。
- **FR-003**: 失敗の文言は、本番の配送経路を通って inbox の行に現れることを受理の条件とする。テスト専用経路で直接書いた記録は受理しない（元は ID なし、転記時に付番。原典 AC-4 の規範内容）。

## 受け入れ基準

- **AC-001**: レビュー窓が hook 実行前に死んでも、inbox の行に起動失敗として現れる。成功と区別できる形で、かつ既存の `done` 表示と混ざらない（検証方法：原典 AC-1）。
- **AC-002**: PM が窓を開かずに、どのレビュー窓が死んだかを inbox の行から判定できる（検証方法：原典 AC-2）。
- **AC-003**: 同じレビュー対象について成功した窓と死んだ窓が混在するとき、死んだ窓の分だけが失敗として残る（検証方法：原典 AC-3）。
- **AC-004**: 失敗の文言が、本番の配送経路を通って inbox の行に現れる。テスト専用経路で直接書いた記録は受理しない（#4815 の検証記録の失敗を繰り返さない）（検証方法：原典 AC-4）。
- **AC-005**: 死んだ窓が他の起動済み窓の状態を壊さない（検証方法：原典 AC-5）。

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

- issue-monitor-autonomous-mode（#3200。親 SPEC）

引き継ぎ元: #4815 の AC-3（本仕様が引き継ぐのはこの 1 件のみ）。

## 設計

配送記録（PR #7061、2026-11-11 マージ）: 原因は、launch binding が無い review window を daemon が Issue へ解決できず、reconcile も初回から死亡した pane を束縛せずに 300 秒の grace へ残していたこと。既存の ledger / canvas を使う review 専用処理を追加し、通知と snapshot の両到着順で重複計上を防いだ。変更対象は `crates/gwt/src/issue_monitor.rs`、`crates/gwt/src/cli/daemon/server.rs`、`crates/gwt/playwright/tests/agent-state-notifications.spec.ts`。canonical 検証 vrr-cd70bc313a0f403d8b427c28e6c3c6cb は全 9 コマンド PASS。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #4923 から転記（#8148 第13弾）。転記時に FR-001〜FR-003 を付番。
