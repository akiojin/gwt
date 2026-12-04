---
id: issue-pr-kind-identification
title: "Issue 番号と PR 番号を表示・エラー・出力で常に区別する"
area: core
version: 1
revision: 1
status: current
depends_on: []
issues:
  - 4323
supersedes_issues:
  - 4323
---

## 目的と対象範囲

GitHub は Issue と PR に単一の番号空間を共有しており、番号だけでは種別が分からない。Issue #4286 と PR #4286 が別オブジェクトとして併存し得るため、「#4286 を参照せよ」とだけ言われると AI も人間も正しい方を選べない。表示・エラー・出力の全てで番号と種別を常に併記し、取り違えを構造的に無くす。

対象範囲は次を含む。

- gwtd の issue.view／pr.view 等の JSON 出力ヘッダーと出力項目への種別併記
- 種別違いの番号を渡したときのエラー（正しい operation への誘導を含む）
- issue.monitor.status 等の Monitor 出力における対象の種別併記
- coordination guidance（スキル文書）側の番号表記ルール

## 対象外

対象外として明記された事項はない。

## 用語

（元の Issue 本文に用語の定義にあたる記述はない）

## 振る舞い

（元の Issue 本文にシナリオ・振る舞いにあたる記述はない）

## 機能要件

- **FR-001**: gwtd の全 issue/pr 系 operation の JSON 出力ヘッダーは、番号の前に種別を併記する（`Issue #4286`／`PR #4286`）。
- **FR-002**: issue/pr の詳細・一覧の出力は、対象の種別を機械可読な項目（kind: "issue" | "pr"）として含める。
- **FR-003**: 種別違いの番号を渡した場合（例：pr.view に Issue の番号）は、対象が存在しない旨ではなく、種別違いであることと正しい operation 名を返す。
- **FR-004**: coordination guidance は、Issue／PR を参照するとき番号単独ではなく `Issue #N`／`PR #N` の表記を使うよう指示する。

## 受け入れ基準

- **AC-001**: `gwt issue view <n>` の出力ヘッダーが `Issue #<n>` 形式である（検証方法：出力の目視確認）
- **AC-002**: `gwt pr view <n>` の出力ヘッダーが `PR #<n>` 形式である（検証方法：出力の目視確認）
- **AC-003**: issue/pr 系 operation の JSON 出力に kind フィールドが含まれ、正しい種別が入る（検証方法：出力 JSON の確認）
- **AC-004**: pr.view に Issue の番号を渡すと、種別違いと正しい operation 名を含むエラーが返る（検証方法：手動実行）
- **AC-005**: issue.view に PR の番号を渡すと、種別違いと正しい operation 名を含むエラーが返る（検証方法：手動実行）
- **AC-006**: issue.monitor.status 等の Monitor 出力で、対象が `Issue #N`／`PR #N` と区別して表示される（検証方法：出力の目視確認）
- **AC-007**: cargo test（gwt-github／gwt-cli／gwtd の関連テスト）が通過し、cargo clippy の警告が 0 件である（検証方法：テスト・clippy の実行）
- **AC-008**: 手作業で確認する：同一番号の Issue と PR が併存する状態で、それぞれの view 出力が取り違えなく表示される（検証方法：手動確認）

## 非機能要件

なし

## 依存仕様

なし。関連する Issue として #4072（プロセス環境スレッドローカル seam）が本文で挙げられている（本仕様の依存ではない）。

## 変更履歴

- v1 r1（2026-12-04）：Issue #4323 から移行（初版）。原典の AC-1〜AC-8 を AC-001〜AC-008 へ付番した（対応は MIGRATION.md の対応表に記録）。実装は PR #5451 で配信済み。
