---
id: issue-monitor-history-separation
title: "Issue Monitor の完了・精算の履歴（closure_records など）を、毎回読み書きする record から分離する"
area: monitor
version: 1
revision: 5
status: current
depends_on: []
issues:
  - 7575
supersedes_issues:
  - 7575
---

## 目的と対象範囲

### 概要

Issue Monitor が project ごとに持つ record は、起動・精算・設定保存のたびに全体を読み書きする。その中に、closed になった Issue の履歴（`closure_records`、`merged_issue_settlements`、`completion_records`、`merged_issues`）が含まれ、Issue の累計件数に比例して増え続ける。これらは削除すると判定結果が変わるため、保持上限では減らせない。毎回読み書きする record から分離し、必要な時（scan と settle）だけ読む形にする。

### 背景（Issue #7550 の調査、2026-11-17）

- record の処理時間はサイズに比例する。1.41 MB の record で、変更なし 15 ms、書き込みあり 75 ms（PR #7573 の前）。別ホスト ccs-win-125 では effect fence commit が 345 ms かかり、250 ms の予算を毎回超えて、claim / settle が止まった（v9.167.3、launch ゼロ）。
- PR #7573（Issue #7550 スライス 1）で重複処理を削り、fence 区間は約 35% 減った。ccs-win-125 に当てはめると約 225 ms で、余裕が小さい。
- Issue #7550 スライス 2（保持上限）で減らせるのは、判定に影響しない 5 種で、ccs-win-125 の内訳で 250 KB 前後（1.27 MB の約 2 割）。
- 最大の `closure_records`（ccs-win-125 で 318 KB）と `merged_issue_settlements` は、削除すると、古い closed Issue を人が reopen した時に `reopened_after_close` が立たず、同じ merged PR を再 settle して閉じ直す。したがって削除できない。

## 対象外

- 判定に影響しない 5 種の保持上限（Issue #7550 スライス 2）。
- 重複デコードの削減（Issue #7550 スライス 1、PR #7573）。

## 用語

（元の Issue 本文に用語の定義にあたる記述はない）

## 振る舞い

### 方針（設計で確定する）

- 上の 4 種を、hot path の record とは別の保存先に分ける。読むのは scan と settle の時だけにする。
- 保存形式が変わるので、移行、旧 binary での挙動（fail-closed か、書き戻しか）、戻し方を SPEC に書く。PR #7530（registry の分割、Issue #7486）と PR #7535（schema 3 への書き戻し）の扱いに合わせる。
- 2 ホストが同じ repository を扱う運用で、判定が変わらないことを確認する（record はホストごとの `~/.gwt` にあり共有しない）。

## 機能要件

（元の Issue 本文に FR 形式の記述はない。次は「振る舞い」の方針と受け入れ基準から起こした）

- **FR-001**: closed になった Issue の履歴 4 種（`closure_records`、`merged_issue_settlements`、`completion_records`、`merged_issues`）を、起動・精算・設定保存のたびに読み書きする record とは別の保存先に分ける。読むのは scan と settle の時だけとする。
- **FR-002**: 分離の前後で、判定の結果（reopen 後の判定、配信済みの判定、closed Issue の再起動防止、awaiting_verification の待機）を変えない。2 つのホストが同じ repository を扱う運用でも変えない。
- **FR-003**: 既存ホストの移行を自動で行い、移行前の内容を 1 世代残す。旧 binary での挙動と、旧 binary へ戻す手順を定める。
- **FR-004**: fence 区間の予算値（250 ms）を上げない。

## 受け入れ基準

- **AC-001**: 起動・精算・設定保存の hot path が、closed Issue の履歴の件数に比例しない。件数を 10 倍にした fixture で、fence 区間と daemon の transaction の所要時間が変わらないことを計測で示す。
- **AC-002**: 分離の前後で、reopen 後の判定（`reopened_after_close`）、配信済みの判定、closed Issue の再起動防止、awaiting_verification の待機が同じ結果を返す。
- **AC-003**: 既存ホストの移行が自動で行われ、移行前の内容が 1 世代残る。旧 binary に戻す手順が文書化されている。
- **AC-004**: 予算値（250 ms）を上げない。

（注記：原典（Issue #7575 本文）の見出しは「受け入れ条件（SPEC 化の時に確定する）」であり、確定は SPEC 化の時に行うものとされている。付番は確定状態を変えない。）

## 非機能要件

なし

## 依存仕様

なし。本文では Issue #7550（調査とスライス 1・2）、Issue #7486（registry の分割）が関連として挙げられている。

## 変更履歴

- v1 r5（2026-12-08、#8149）：機能要件を FR-001〜FR-004 として起こした（原典に FR 形式の記述が無く、「振る舞い」の方針と受け入れ基準から起こした起草時の案。意味は足していない）。
- v1 r4（2026-12-04）：ID 付番ルールを適用（受け入れ基準に AC-001〜AC-004 を付番。元は ID なし）。対応表は specs/MIGRATION.md を参照。原典の「SPEC 化の時に確定する」の留保を受け入れ基準節に注記した。
- v1 r1（2026-12-03）：Issue #7575 から移行（初版）
