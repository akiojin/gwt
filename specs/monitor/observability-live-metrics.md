---
id: observability-live-metrics
title: "観測系 operation にライブ指標（メモリ・検証容量）を揃え、GUI の Not reported/unavailable を解消する"
area: monitor
version: 1
revision: 5
status: current
depends_on: []
issues:
  - 7524
supersedes_issues:
  - 7524
---

## 目的と対象範囲

### 背景

gwtd 徹底監査（§9・§11 M-6/M-7/M-8）で、観測系の不足が確認された。

- 観測系が「いま」を見られない：perf 系は日次ログ集計、errors.list は台帳、daemon.status は1行テキスト。ライブ状態を取るのは pane.health 程度。diagnostics.cpu にメモリ指標がなく、#5561 系の観測に使えない。
- VERIFICATION SLOTS の未配線：容量データは verify.lease.status に実在するのに Monitor の status projection に載らず、GUI は "Not reported" の静的文言のまま。
- Cost／Landed PRs は JS で null 固定の恒常的 unavailable で、取り込む経路自体が未実装のまま UI 項目だけが存在する。

## 対象外

対象外として明記された事項はない。

## 用語

（元の Issue 本文に用語の定義にあたる記述はない）

## 振る舞い

（元の Issue 本文にシナリオ・振る舞いにあたる記述はない）

## 機能要件

（元の Issue 本文に FR 形式の記述はない。次は背景と受け入れ基準から起こした）

- **FR-001**: diagnostics.cpu（または後継の operation）が、プロセスごとのメモリの使用量（RSS）を返す。
- **FR-002**: 検証の容量（capacity／running／available）を issue.monitor.status の projection に載せ、GUI の VERIFICATION SLOTS に実値を表示する。
- **FR-003**: Cost と Landed PRs の表示項目について、値を取り込む経路を実装するか、実装しない場合の UI 項目と注記の扱いを決める。

## 受け入れ基準

- **AC-001**: diagnostics.cpu（または後継）がプロセスごとの RSS を返す
- **AC-002**: verification capacity（capacity/running/available）が issue.monitor.status の projection に載り、GUI の VERIFICATION SLOTS が実値を表示する
- **AC-003**: Cost／Landed PRs について、実装する場合は経路が、しない場合は UI 項目と注記の扱いが決まる

（注記：AC-003 は合否を測る条件ではなく、扱いを決めること自体を基準とする項目である。付番はその性質を変えない。）

## 非機能要件

なし

## 依存仕様

なし。本文では #5561 系の観測が関連として挙げられている。

## 変更履歴

- v1 r5（2026-12-08、#8149）：機能要件を FR-001〜FR-003 として起こした（原典に FR 形式の記述が無く、背景と受け入れ基準から起こした起草時の案。意味は足していない）。
- v1 r4（2026-12-04）：ID 付番ルールを適用（受け入れ基準に AC-001〜AC-003 を付番。元は ID なし）。対応表は specs/MIGRATION.md を参照。
- v1 r1（2026-12-03）：Issue #7524 から移行（初版）
