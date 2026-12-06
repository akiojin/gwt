---
id: gui-gwtd-operation-parity
title: "GUI⇔gwtd の operation パリティ台帳を作り、GUI の状態変更に対応 operation を定義する"
area: core
version: 1
revision: 1
status: current
depends_on:
  - frontend-protocol
issues:
  - 7518
supersedes_issues:
  - 7518
---

## 目的と対象範囲

### 背景

gwtd 徹底監査（2026-11、監査レポートの §3・§11 H-1/H-2）で、プロトコル面の三重化とパリティ原則の未成立が確認された。

- プロトコル面が3つ併存する：envelope（canonical 225件）／GUI WebSocket（FrontendEvent 172件＋BackendEvent 141件）／OwnerCommand（33件）。同一機能が別名・別形式・別粒度で重複している（語順逆転、queue セグメントの有無、window と pane の単位差など）。
- プロジェクト開閉、ペイン配置、PM 常駐制御、プロファイル／バックエンド管理、更新適用、Launch Wizard 等、GUI の主要な状態変更に envelope 対応物がなく、GUI の操作をエージェント／PM が再現・監査できない。

本仕様はその土台側（gwtd／プロトコル）に閉じる。

## 対象外

GUI 側の情報設計は #7007、描画層移行は #6943、状態モデルは #5016 の範囲であり、本仕様の対象外である。

## 用語

（元の Issue 本文に用語の定義にあたる記述はない）

## 振る舞い

（元の Issue 本文にシナリオ・振る舞いにあたる記述はない）

## 機能要件

- **FR-001**: GUI の全状態変更（FrontendEvent のうち状態変更を伴うもの）と envelope operation の対応表（パリティ台帳）をリポジトリ内に保持し、対応 operation が無い項目には理由（GUI 内部都合／意図的に対象外）を明記する
- **FR-002**: プロジェクト開閉、ペイン配置、PM 常駐制御のうち優先度付けされた項目に対応 operation を追加する
- **FR-003**: operation カタログと dispatch の一致をテストで固定する
- **FR-004**: パリティ台帳と operation カタログの乖離を検出するテストを CI で実行する

（注記：FR-001〜FR-004 は転記時に受け入れ基準の規範的内容から付番したもので、内容は変更していない。対応表は specs/MIGRATION.md を参照。）

## 受け入れ基準

- **AC-001**: GUI の全状態変更（FrontendEvent のうち状態変更を伴うもの）と envelope operation の対応表（パリティ台帳）がリポジトリ内に存在し、対応なしの項目には理由（GUI 内部都合／意図的に対象外）が明記されている（検証方法：リポジトリ内の台帳の存在と理由欄の確認）
- **AC-002**: プロジェクト開閉、ペイン配置、PM 常駐制御のうち優先度付けされた項目に対応 operation が追加され、カタログ ⇔ dispatch の一致テストが通る（検証方法：一致テストの実行）
- **AC-003**: 対応表とカタログの乖離を検出するテストが CI に入っている（検証方法：CI での乖離検出テストの実行）

## 非機能要件

なし

## 依存仕様

frontend-protocol（GUI WebSocket の FrontendEvent／BackendEvent の契約の所有者。本仕様のパリティ台帳はその FrontendEvent 集合を対応付けの入力とする）。envelope 応答の構造化 data と error_code の契約は gwtd-envelope-structured-response が所有する。

## 変更履歴

- v1 r1（2026-12-04）：Issue #7518 から移行（初版）。転記時に受け入れ基準へ AC-001〜AC-003、機能要件へ FR-001〜FR-004 を付番（元は ID なし）。対応表は specs/MIGRATION.md を参照。
