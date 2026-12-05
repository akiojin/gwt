---
id: issue-window-sole-work-surface
title: Issue ウィンドウを唯一の作業面とする — Workspace カンバンの廃止と Issue 中心への一本化
area: gui
version: 1
revision: 1
status: current
depends_on:
  - issue-window-primary-surface
issues:
  - 3885
supersedes_issues:
  - 3885
---

# Issue ウィンドウを唯一の作業面とする — Workspace カンバンの廃止と Issue 中心への一本化

> 転記注記: 原典は Issue #3885 のコメント格納型 SPEC（spec=コメント ID 5519897681、2026-09-03）。FR-001〜FR-025 と FR-003a は原典 ID を保持する（原典では FR-013・FR-010 が FR-025 の後に置かれている。ID の並びは原典どおりとし、内容は変更しない）。原典の受け入れ基準は文書出現順が AC-1, AC-2, AC-2a, AC-3〜AC-8, AC-11, AC-12, AC-14〜AC-28, AC-13, AC-9, AC-10 と乱れているため、出現順に AC-001〜AC-029 へ対応づけ、各行に原典 ID を併記した（原典のチェック欄は持ち越さない）。原典末尾の「Issue #6141」節は #6141 側の受け入れ（AC-1〜AC-3）を持つため参照に留める。原典に独立した非機能要件の節はないため「なし」と明記する。状態注記: Issue は not_planned でクローズされているが、クローズ理由は不採用ではない。最終 PM 記録（2026-09-07、コメント ID 5564810975）によれば、Monitor の launch 対象から外すためのクローズであり、「設計・plan・tasks の正本としての役割は変わらず、実装は #4082 が Phase ごとに進める」。Phase 1 と Phase 2b（PR #4010）は配信済み。本転記はこの状態をそのまま保持する。

## 目的と対象範囲

gwt の作業面は Issue ウィンドウと Workspace カンバン（ブランチ単位）の 2 系統に分かれており、同じ作業が 2 つの面に分散して表示される。本仕様は Workspace カンバンを廃止し、Issue ウィンドウを唯一の作業面として一本化する。Workspace タブが持っていた情報（ブランチの状態・lane 分類）は、Issue 一覧のフィルタとセクションとして再構成する。#3671（Issue ウィンドウを主面とする）の上に立つ仕様であり、その中核は維持する。

## 対象外

- プレビュー配置そのもの（`WindowPlacement::IssuePreview`）の廃止。#3671 の中核は維持する。
- Issue に紐づかないブランチの扱いの全面再設計（Start Work 経路は既存のものを維持する）。

## 用語

- **Issue ウィンドウ**: Issue 詳細と操作可能ターミナルを組にした窓。主バッジ・タイトル・状態依存の操作を持つ。
- **セクション**: Issue 一覧を state 別に分けた表示単位（稼働中 / 要対応 / キュー / 完了）。

## 振る舞い

- シナリオ 1: ユーザーは Issue 一覧から作業対象を選び、Issue ウィンドウで詳細確認とターミナル操作を完結できる。Workspace カンバンを経由する必要はない。
- シナリオ 2: 旧 Workspace カンバンの lane（running / paused / needs_attention / remote / closed）で絞っていた作業は、Issue 一覧のフィルタで同じ絞り込みができる。
- シナリオ 3: Issue 一覧は稼働中 1 件・needs_human 1 件・queued 2 件・merged 1 件・closed 1 件の fixture で、セクションが 稼働中 → 要対応 → キュー → 完了 の順に並び件数が一致する。

## 機能要件

- **FR-001**: Workspace カンバンを廃止し、Issue ウィンドウを唯一の作業面とする。
- **FR-002**: Workspace タブの表示を撤去する。
- **FR-003**: ブランチ単位の情報は Issue を経由して参照できる形に再構成する。
- **FR-003a**: （原典の枝番 ID を保持）FR-003 の補足。移行時に既存のブランチ関連操作（branch cleanup 等）の到達経路を失わない。
- **FR-004**: Issue 一覧が作業の入口として完結する。
- **FR-005**: Issue ウィンドウは Issue 詳細と操作可能ターミナルを組として表示する。
- **FR-006**: Issue ウィンドウの操作は Issue の状態に依存して出し分けられる。
- **FR-007**: Workspace カンバンの lane（running / paused / needs_attention / remote / closed）は Issue 一覧のフィルタとして提供する。
- **FR-008**: フィルタの分類は monitor 状態から一意に決まる。
- **FR-009**: Issue に紐づかないブランチの Start Work 経路を維持する。
- **FR-010**: （原典では FR-025 の後に配置）既存の resume picker の経路を維持する。
- **FR-011**: WINDOWIZE の出力を「Issue ウィンドウ」（主バッジ・タイトル・状態依存の操作＋操作可能ターミナル）に置き換える。`PersistedWindowState.linked_issue_number` を placement から独立した恒久フィールドとして追加する。
- **FR-012**: 非 Issue session の裸ターミナルを維持する（`linked_issue_number` が None の窓はヘッダを持たない）。
- **FR-013**: （原典では FR-025 の後に配置）一覧とウィンドウの間の状態引き継ぎで PTY・スクロールバック・選択状態を失わない。
- **FR-014**: Issue ウィンドウはリスト表示と分割表示の 2 モードを持ち、ユーザーが切り替えられる。リスト表示は Issue 一覧（各行に status row）で、これは廃止しない。分割表示は稼働中の Issue ごとに「Issue 詳細＋ターミナル」の組を並べて表示する。切り替えで PTY・スクロールバック・選択状態を失わない。
- **FR-015**: Issue 一覧の行は状態に応じた表示（status row）を持つ。
- **FR-016**: Issue 一覧は state 別の 4 セクション（稼働中 / 要対応 / キュー / 完了）にこの順で分けて表示する。所属は monitor 状態・Work attention・agent face・Issue state から一意に決め（`issueSectionKey`）、優先順位は 稼働中 > 要対応 > キュー > 完了。GitHub 上で closed の Issue は常に完了に置く。行コンテキスト計算は `issueRowContext` に集約し、セクション描画は見出し＋件数を持ち、空セクションは非表示とする。
- **FR-017**: セクションの分類と件数は表示と一致する。
- **FR-018**: Monitor 帯は状態ピル・Active・Queue・Autonomous トグル・Max stepper・Start⇄Stop・設定（⚙）を 1 段に集約する。
- **FR-019**: 操作帯は 2 段構成とし、状態表示と操作を分ける。
- **FR-020**: 設定コピーと status は tooltip へ移し、常時表示の情報量を抑える。
- **FR-021**: 操作帯の再構成後も既存の操作（Start/Stop・Autonomous 切替・Max 変更）が全て到達可能である。
- **FR-022**: 行・詳細・Monitor 帯で状態の副情報の生成を共通化する。
- **FR-023**: hook 由来の `last_activity_at` を Monitor inbox から Knowledge projection へ配信し、稼働中の順序に使えるようにする。
- **FR-024**: 状態表示の語彙（`MONITOR_STATE_VIEWS` の label）を統一し、行・詳細・Monitor 帯が同じ関数を使う。
- **FR-025**: 本仕様の移行で既存の Issue 操作（cleanup / Start Work / resume / child close / remote dedup）の到達性を失わない。

## 受け入れ基準

- **AC-001**: Workspace カンバンが廃止され、Issue ウィンドウが唯一の作業面になる（検証方法：原典 AC-1）。
- **AC-002**: Workspace タブが表示されない（検証方法：原典 AC-2）。
- **AC-003**: ブランチ情報が Issue 経由で参照できる（検証方法：原典 AC-2a）。
- **AC-004**: Issue 一覧から作業が完結する（検証方法：原典 AC-3）。
- **AC-005**: Issue ウィンドウに詳細とターミナルが組で表示される（検証方法：原典 AC-4）。
- **AC-006**: 状態依存の操作出し分けが機能する（検証方法：原典 AC-5）。
- **AC-007**: 旧 lane が Issue 一覧のフィルタとして機能する（検証方法：原典 AC-6）。
- **AC-008**: フィルタ分類が monitor 状態から一意に決まる（検証方法：原典 AC-7）。
- **AC-009**: Issue に紐づかないブランチの Start Work が機能する（検証方法：原典 AC-8）。
- **AC-010**: WINDOWIZE の出力が Issue ウィンドウに置き換わる（検証方法：原典 AC-11）。
- **AC-011**: 非 Issue session の裸ターミナルが維持される（検証方法：原典 AC-12）。
- **AC-012**: リスト表示と分割表示が切り替えでき、状態が保持される（検証方法：原典 AC-14）。
- **AC-013**: Issue 一覧の行に status row が表示される（検証方法：原典 AC-15）。
- **AC-014**: セクションが 稼働中 → 要対応 → キュー → 完了 の順に並び件数が一致する（検証方法：原典 AC-16）。
- **AC-015**: 空セクションが非表示になる（検証方法：原典 AC-17）。
- **AC-016**: closed の Issue が常に完了セクションに置かれる（検証方法：原典 AC-18）。
- **AC-017**: Monitor 帯に状態ピル・Active・Queue・Autonomous・Max・Start⇄Stop・⚙ が集約される（検証方法：原典 AC-19）。
- **AC-018**: 操作帯が 2 段構成になる（検証方法：原典 AC-20）。
- **AC-019**: 設定コピーと status が tooltip へ移る（検証方法：原典 AC-21）。
- **AC-020**: 既存の操作が全て到達可能である（検証方法：原典 AC-22）。
- **AC-021**: 操作帯の再構成が contract test で固定される（検証方法：原典 AC-23）。
- **AC-022**: 状態の副情報生成が共通化される（検証方法：原典 AC-24）。
- **AC-023**: `last_activity_at` が Knowledge projection へ配信される（検証方法：原典 AC-25）。
- **AC-024**: 状態語彙が統一され行・詳細・Monitor 帯が同じ関数を使う（検証方法：原典 AC-26）。
- **AC-025**: 既存の Issue 操作の到達性が失われない（検証方法：原典 AC-27）。
- **AC-026**: 移行後も既存テストが回帰なく通る（検証方法：原典 AC-28）。
- **AC-027**: `linked_issue_number` が None の窓に Issue ヘッダが付かない（検証方法：原典 AC-13）。
- **AC-028**: セクション所属の優先順位（稼働中 > 要対応 > キュー > 完了）が fixture で確認できる（検証方法：原典 AC-9）。
- **AC-029**: 分割表示で稼働中 Issue ごとに詳細＋ターミナルの組が並ぶ（検証方法：原典 AC-10）。

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

- issue-window-primary-surface（#3671）: Issue ウィンドウを主面とする中核仕様。本仕様はその上に立ち、中核は維持する。
- 参照: Issue #6141（原典末尾の節。受け入れ AC-1〜AC-3 は #6141 が保持する）、Issue #4082（本仕様の実装を Phase ごとに進める後継）、Issue #4559（操作帯再構成の実装先）。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #3885 から転記（#8148 第10弾）。not_planned クローズの理由（launch 対象からの除外であり不採用ではない）を状態注記に記録。
