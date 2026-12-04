---
id: git-view-branch-linkage
title: Git View とブランチ連携 — ステータス・差分・コミット・ブランチ ↔ Issue リンク
area: git
version: 1
revision: 1
status: current
depends_on: []
issues:
  - 1937
supersedes_issues:
  - 1937
  - 1922
---

# Git View とブランチ連携 — ステータス・差分・コミット・ブランチ ↔ Issue リンク

> 転記注記：出典は Issue #1937 の本文に格納された SPEC 本体（`artifact:spec`）。本 SPEC は #1922（SPEC-4）の GIT 部分を分割したもので、GitHub 連携側のユーザーストーリーは #1938 が持つ。原典の受け入れシナリオ AC-1.1〜AC-2.6 は AC-001〜AC-008 へ、成功基準 1〜4 は AC-009〜AC-012 へ対応づけた。NFR-001 は NF-001 へ対応づけた。FR-001〜FR-007 は原典 ID を保持する。
>
> 差異注記（2026-07-31 の closed-SPEC⇔実装監査による superseding note）：US-2 / FR-002 / FR-005（ファイル差分・コミット閲覧サーフェス）は TUI（crates/gwt-tui）撤去に伴い現行製品から消滅しており、GUI に等価機能は存在しない（gwt-git 側の recent_commits / diff 基盤は残存）。US-1（branch↔Issue 連携・divergence/PR リンク）は GUI に生存し整合。差分閲覧を GUI で再提供する場合は新規 Issue として起票すること（本 SPEC の再 open はしない）。本 note が該当 FR に優先する。内容は原文どおり転記し、この食い違いを注記するに留める。

## 目的と対象範囲

gwt は `gh` CLI を経由して GitHub と連携し、Issue 管理、PR 追跡、ブランチ連携を実現する。本仕様は、管理パネルに Git View タブを追加し、ファイルステータス・差分・直近コミット・リモートとの乖離・ブランチに紐づく PR リンクを表示すること、および現在のブランチに連携している Issue をブランチ詳細から参照できるようにすることを扱う。Git View（ファイル差分、コミット履歴）は旧 TUI（v6.30.3）に存在していたが、リライト時に削除されたため復元する必要がある。

原典の状態記録：US-1（P0）・US-2（P1）はいずれも実装済み。Issue は監査により実装 100% 完了が確認され CLOSED（2026-04-08）。

## 対象外

- Issue 一覧・Issue 詳細・PR ダッシュボード・Issue 詳細からのエージェント起動など GitHub 連携側のユーザーストーリー（#1938 の範囲）。
- production frontend における Branches window presentation（#2009 が owner。2026-04-15 GUI-Domain Split Note）。本仕様は branch metadata、Git status/diff/commit summary、branch-to-Issue/PR linkage の owner として維持する。Branches row の double click から開く Launch Agent Wizard の launch semantics は #1921 が owner。

## 用語

- **GitStatus / FileEntry**：`git status --porcelain` 出力をパースした構造体。
- **DivergenceInfo**：`rev-list` 出力から得る ahead/behind 件数を表す構造体。

## 振る舞い

### US-1 (P0): ブランチ毎の関連 Issue の確認 — 実装済み

開発者として、自分のブランチに紐づく作業を追跡できるよう、現在のブランチに連携している Issue を確認したい。

- ブランチ詳細にブランチ名やコミットメッセージから抽出された関連 Issue が表示される。
- 関連 Issue をクリックすると Issue 詳細へ遷移する。

### US-2 (P1): Git ステータス（ステージ済み/未ステージのファイル、差分、コミット）の表示 — 実装済み

開発者として、gwt から離れずに変更内容をレビューできるよう、ファイルステータス・差分・直近のコミットを表示する Git View タブが欲しい。

- 管理パネルのタブバーに Git View タブが現れる。
- ファイル一覧でステージ済みは `[S]`、未ステージは `[U]`、未追跡は `[?]` で表示される。
- ファイルを選択するとその差分が表示される（遅延読み込み、初期表示は最大 50 行）。
- 直近 5 件のコミットがハッシュ、作者、日付、メッセージとともに表示される。
- リモートに対する ahead/behind 件数の乖離状況が表示される。
- ブランチに対応する PR が存在する場合、PR リンクが表示される。

### エッジケース

- リモートブランチが存在しない、または追跡リモートが未設定の場合、乖離情報は "no upstream" 相当の表示にフォールバックする。
- 現在のブランチに対応する PR が存在しない場合、Git View ヘッダの PR リンクは非表示とする。
- 差分が 50 行を超える場合は切り詰めインジケータを表示し、一括読み込みは行わない。
- ブランチ名 / コミットメッセージから Issue 番号が抽出できない場合は、関連 Issue 欄を空として表示する。

## 機能要件

- **FR-001**: Issue とブランチの連携表示（ブランチ名・コミットメッセージからの Issue 番号抽出）。
- **FR-002**: 管理パネル内の Git View タブ: ファイルステータス（S/U/?）、ファイル差分（遅延、最大 50 行）、直近 5 件のコミット、乖離、PR リンク。
- **FR-003**: `git status --porcelain` 出力のパースと `GitStatus` / `FileEntry` 構造体。
- **FR-004**: `rev-list` 出力のパースと ahead/behind を表す `DivergenceInfo`。
- **FR-005**: ファイル単位の差分遅延取得（`git_diff_file(path, staged, max_lines)`、切り詰めインジケータ付き）。
- **FR-006**: `recent_commits(count)` による直近コミット一覧の取得。
- **FR-007**: 現在のブランチ PR ルックアップ経由で PR リンクを Git View ヘッダに表示。

## 受け入れ基準

- **AC-001**: ブランチ詳細にブランチ名やコミットメッセージから抽出された関連 Issue が表示される（原典 AC-1.1）。
- **AC-002**: 関連 Issue をクリックすると Issue 詳細へ遷移する（原典 AC-1.2）。
- **AC-003**: 管理パネルのタブバーに Git View タブが現れる（原典 AC-2.1）。
- **AC-004**: ファイル一覧でステージ済みは `[S]`、未ステージは `[U]`、未追跡は `[?]` で表示される（原典 AC-2.2）。
- **AC-005**: ファイルを選択するとその差分が表示される（遅延読み込み、初期表示は最大 50 行）（原典 AC-2.3）。
- **AC-006**: 直近 5 件のコミットがハッシュ、作者、日付、メッセージとともに表示される（原典 AC-2.4）。
- **AC-007**: リモートに対する ahead/behind 件数の乖離状況が表示される（原典 AC-2.5）。
- **AC-008**: ブランチに対応する PR が存在する場合、PR リンクが表示される（原典 AC-2.6）。
- **AC-009**: Git View タブが現在のブランチに対するファイルステータス、差分、コミット、乖離を表示する（原典 成功基準 1）。
- **AC-010**: ブランチ詳細から、そのブランチに紐づく Issue を確認でき、選択により Issue 詳細へ遷移できる（原典 成功基準 2）。
- **AC-011**: 既存のブランチ連携機能（US-1）がリグレッションなく動作し続ける（原典 成功基準 3）。
- **AC-012**: NF-001 の性能目標（差分の遅延読み込み）が満たされる（原典 成功基準 4）。

## 非機能要件

- **NF-001**: Git View の差分は遅延読み込みされる（一括取得しない）（原典 NFR-001）。

## 依存仕様

- GitHub Issue/PR 閲覧（#1938）：本仕様から分割された GitHub 連携側の仕様。
- Branches window presentation（#2009）、Launch Agent Wizard の launch semantics（#1921）：境界の参照先。

## 設計

- Git View は旧 TUI v6.30.3 の Git View 画面（`screens/git_view.rs`）を参考にする。
- Git データモデルおよび Git 操作は gwt-core 側の `gwt-git/diff.rs`、`gwt-git/commit.rs`、`gwt-git/branch.rs` に配置する。
- ブランチ ↔ Issue の紐づけは、ブランチ名およびコミットメッセージからの Issue 番号抽出を基本とする。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #1937 から転記。原典は本文格納型。2026-07-31 の superseding note による仕様と実装の食い違いを差異注記として記録し、内容は原文どおりとした。
- 束ね記録（2026-12-04、#8148 第29弾）: Issue #1922（SPEC-4: GitHub 統合 — Issue・PR・Git ビュー・ブランチ連携）を本仕様と github-issue-pr-browsing（#1938）へ束ねた。根拠は #1922 自身のドメイン分割コメント（constitution.md の「各 SPEC は厳密に 1 カテゴリに属する」原則による分割の事後通知）で、US 単位の配分が明示されている。照合結果: #1922 の US-3（ブランチ毎の関連 Issue の確認）・US-4（Git ステータス・差分・コミットの表示）と、FR-003（Issue とブランチの連携表示）・FR-004（Git View タブ）は本仕様（GIT ドメイン）が引き継ぐ。US-1・US-2・US-5・US-6 と FR-001・FR-002・FR-005〜FR-009 は github-issue-pr-browsing が引き継ぐ。なお本仕様の US-2（ファイル差分・コミット閲覧サーフェス）は TUI 撤去に伴い現行製品から消滅している旨が冒頭の差異注記に記録済みであり、引き継ぎの記録はその状態を含む。#1922 は実装完了のうえ分割先 2 件の確定をもって COMPLETED クローズされたもので、不採用ではない。
