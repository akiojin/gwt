---
id: gwtd-help-catalog-generation
title: "gwtd ヘルプをカタログから生成し、網羅一致を CI で保証する"
area: core
version: 1
revision: 1
status: current
depends_on: []
issues:
  - 7522
supersedes_issue: 7522
---

## 目的と対象範囲

### 背景

gwtd 徹底監査（§10・§11 H-8/H-9）で、operation の発見可能性の崩壊が確認された。

- canonical の38.7%（87件）がヘルプ未掲載、31件はヘルプ・README 双方に無し、12系統・26件は family ヘルプ自体がない。全件列挙は pm.capabilities の1点に集約され、その存在自体がほぼ無案内。
- ヘルプ⇔カタログの一致テスト／CI は存在せず、唯一の明示原則（#4465 AC-6'）は workspace 系統内ですら5件未掲載で違反状態。

関連：#4061（--help に pm.message.send が列挙されない個別事例）。

## 対象外

対象外として明記された事項はない。

## 用語

（元の Issue 本文に用語の定義にあたる記述はない）

## 振る舞い

（元の Issue 本文にシナリオ・振る舞いにあたる記述はない）

## 機能要件

（元の Issue 本文に機能要件にあたる記述はない）

## 受け入れ基準

- [x] 全 family にヘルプが存在し、全 canonical operation がヘルプまたは pm.capabilities への導線から到達できる
- [x] ヘルプ⇔カタログの網羅一致テストが存在し、未掲載の追加が CI で落ちる
- [x] #4465 AC-6' の原則が全系統に一般化され、テスト名と実態が一致する（現行の workspace テストの10/15件問題が解消される）

## 非機能要件

なし

## 依存仕様

なし。関連する Issue として #4061（--help に pm.message.send が列挙されない個別事例）と #4465（AC-6' の原則）が本文で挙げられている。

## 変更履歴

- v1 r1（2026-12-03）：Issue #7522 から移行（初版）
