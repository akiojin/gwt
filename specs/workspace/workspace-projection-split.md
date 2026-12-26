---
id: workspace-projection-split
title: workspace_projection の責務分割と Workspace 語彙整理
area: workspace
version: 1
revision: 2
status: current
depends_on: []
issues:
  - 3063
supersedes_issues:
  - 3063
---

# workspace_projection の責務分割と Workspace 語彙整理

> 転記注記：出典は Issue #3063 の本文に格納された SPEC 本体（`artifact:spec`、本文格納型、ステータス completed）。原典に ID 付きの受け入れ基準はないため、受け入れシナリオ 1〜5 を AC-001〜AC-005 へ、成功基準を AC-006〜AC-010 へ対応づけた。FR-001〜FR-007 は原典 ID を保持する。原典に非機能要件の節はないため、非機能要件は「なし」と明記する。原典の plan / tasks 節は転記対象外。2026-07-31 の監査コメントによる受け入れ 3 の読み替えは差異注記として記録し、本文は原文どおり転記した。

## 目的と対象範囲

2026-06-10 の gwt-arch-review（Critical 所見 C3 / High 所見 H2 / Medium 所見 M2）で、`crates/gwt-core/src/workspace_projection.rs` が公開関数 76 個・約 6,700 行（現在は約 7,400 行に成長）の god object であることを確認した。work identity 正規化（canonical_* 系）、状態・lifecycle の型と遷移、projection 本体の load / save、Work item / event、agent summary という独立した変更理由が単一ファイルに同居し、gwt / gwt-agent 双方から高 fan-in を受けるため、あらゆる改修の影響半径が最大化されている。

さらに「Workspace」という語が 2 つの境界づけられたコンテキストで衝突している。gwt-core 側の `WorkspaceProjection` は Work / agent 調整のドメイン状態を指すのに対し、gwt 側 `crates/gwt/src/workspace.rs` の `WorkspaceState`（公開 fn 25 個）はウィンドウ配置・z-index・キャンバス viewport の UI 状態を指す。同語・同型 API 名（`set_status` 等）で対象が別物のため、検索・会話・agent への指示で恒常的に取り違えが起こる。

ステータス分類は `AgentStatus`（gwt-agent）/ `WorkspaceStatusCategory` / `WorkspaceLifecycleStage` の 3 系統が意図的に区別されている（定義部 doc に明記）一方、相互の変換・再計算（`recompute_*` 系）が巨大ファイル内に分散しており、規則の所在が追いにくい。

本仕様は、外部から見える挙動と公開パスを一切変えずに、(1) workspace_projection をディレクトリモジュールへ分割し、(2) UI 側 Workspace 語彙を window-canvas 語彙へ改名し、(3) ステータス変換規則を 1 サブモジュールに集約する。

## 対象外

原典の Out of Scope (v1) をそのまま保持する：

- `WorkspaceProjection` の公開 API 変更・縮小（76 公開 fn の整理は分割後の後続 SPEC）
- ステータス enum の統合・変更（3 taxonomy の区別は意図的設計として維持）
- 永続化フォーマット・イベントスキーマの変更
- フロントエンド（JS）側の語彙変更
- gwt-agent 側 `AgentStatus` の変更

## 用語

- **WorkspaceProjection**: リポジトリ単位の Work / agent 調整状態のドメイン投影（gwt-core）。本仕様後も名称不変。
- **ディレクトリモジュール化**: 単一ファイル `workspace_projection.rs` を `workspace_projection/` ディレクトリ（`mod.rs` + 責務別サブモジュール）へ変換し、`mod.rs` の `pub use` で従来の公開パス `gwt_core::workspace_projection::X` を完全維持する分割方式。
- **work identity**: `canonical_work_id` / `canonical_work_branch_identity` / `canonical_worktree_identity` / `canonical_work_slug` 等、Work の同一性を決める正規化規則。
- **lifecycle / status**: `WorkspaceStatusCategory`（活動分類）と `WorkspaceLifecycleStage`（工程段階）および `recompute_*` 変換群。
- **WindowCanvasState**: 改名後の UI 側状態型（旧 `WorkspaceState`）。ウィンドウ配置・z-index・キャンバス viewport を持つ。

## 振る舞い

gwt の開発者として、Work identity・状態遷移・永続化・イベントという独立した関心事を別々のサブモジュールで変更したい。また「Workspace」と聞いたときに指すものがドメイン状態に一意化されてほしい。改修の影響半径が縮小し、agent への指示の取り違えが消えるためである。

1. **公開パス完全互換**: 分割後も `gwt_core::workspace_projection::<従来の公開アイテム>` のパスがすべて解決し、gwt / gwt-agent / gwt-core 内の既存利用箇所は import 変更なしでコンパイル・テスト通過する。
2. **挙動不変**: `cargo test --workspace --all-features` が分割前と同じ結果（既存テスト無修正で GREEN）。
3. **責務別サブモジュール**: `workspace_projection/` 配下に少なくとも identity / lifecycle（status 変換含む）/ projection（本体・永続化）/ work_items（item + event）/ agents の責務別サブモジュールが存在し、各ファイルは概ね 2,000 行以下になる（2026-07-31 監査で delivery 時点の snapshot 受け入れとして読み替えられた。下記の差異注記を参照）。
4. **語彙整理**: `crates/gwt/src/workspace.rs` の `WorkspaceState` が `WindowCanvasState`（モジュール名 `window_canvas`）へ改名され、gwt クレート内に旧名の参照が残らない。UI の表示・挙動は不変。
5. **変換の集約**: `WorkspaceStatusCategory` / `WorkspaceLifecycleStage` 間の変換・再計算（`recompute_*` 系）が lifecycle サブモジュールに集約され、他サブモジュールには変換規則の実装が残らない。

## 機能要件

- **FR-001**: `crates/gwt-core/src/workspace_projection.rs` をディレクトリモジュール `workspace_projection/` へ変換する。`mod.rs` は責務別サブモジュールを宣言し、従来の公開アイテム全部を `pub use` で再エクスポートして公開パスを維持する。
- **FR-002**: サブモジュールは責務クラスタに従い、最低限 identity（canonical_* 系）/ lifecycle（status・stage 型と `recompute_*` 変換）/ projection（`WorkspaceProjection` 本体と load / save / 永続化）/ work_items（`WorkspaceWorkItem` / `WorkspaceWorkEvent`）/ agents（`WorkspaceAgentSummary` 等）に分ける。クラスタ間でしか使われない非公開ヘルパは `pub(crate)` / `pub(super)` 昇格を最小限で行う。
- **FR-003**: 既存の `#[cfg(test)]` テストは対応するサブモジュールへ移動し、テスト内容は変更しない（アサーション・テスト名不変）。
- **FR-004**: 外部利用箇所（gwt / gwt-agent / gwt-core 内部）の import・呼び出しは一切変更しない（受け入れ 1 の保証）。
- **FR-005**: `crates/gwt/src/workspace.rs` を `window_canvas.rs` に改名し、`WorkspaceState` を `WindowCanvasState` に改名する。gwt クレート内の全参照（lib.rs の mod 宣言、app_runtime、persistence 等）を追随させ、旧名 `workspace::WorkspaceState` の参照を残さない。
- **FR-006**: FR-005 の改名は型名・モジュール名・doc コメントのみとし、フィールド・メソッドのシグネチャと挙動は変更しない。
- **FR-007**: lifecycle サブモジュールの module doc に、3 つのステータス taxonomy（AgentStatus / WorkspaceStatusCategory / WorkspaceLifecycleStage）の役割分担と変換規則の所在を明文化する（arch-review M2 対応）。

差異注記（2026-07-31 の closed-SPEC⇔実装監査による superseding note、原文どおり転記し読み替えを記録する）：受け入れ 3「workspace_projection/ 配下の各ファイルは概ね 2,000 行以下」は delivery commit 81d7c4be（2026-06-12、persistence.rs=1,997 行）時点の受け入れであり、その後の有機的成長で現行は persistence.rs=5,640 行・projection.rs=2,392 行・persistence_tests.rs=8,699 行。機能契約（公開パス互換・WindowCanvasState 改名・recompute_ の lifecycle 集約）は全て維持されている。行数基準は delivery 時点の snapshot 受け入れとして扱い、再分割が必要になった場合は新規 refactor Issue として起票する。

## 受け入れ基準

- **AC-001**: 受け入れシナリオ 1（公開パス完全互換）の期待結果を満たす。
- **AC-002**: 受け入れシナリオ 2（挙動不変）の期待結果を満たす。
- **AC-003**: 受け入れシナリオ 3（責務別サブモジュール）の期待結果を満たす（行数基準は delivery 時点の snapshot 受け入れとして扱う。機能要件の差異注記を参照）。
- **AC-004**: 受け入れシナリオ 4（語彙整理）の期待結果を満たす。（一部置き換え、2026-12-27 に明記：自由配置のキャンバスを無くした時に、改名後の `WindowCanvasState` も無くし、窓の一覧は配置を持たない別の型（`WindowRegistry`）で持つ。窓の側の型を `WorkspaceState` と呼ばないことは今も有効。specs/gui/agent-windows-tabs-split.md AC-R1）
- **AC-005**: 受け入れシナリオ 5（変換の集約）の期待結果を満たす。
- **AC-006**: `cargo test --workspace --all-features` が既存テスト無修正で GREEN（検証方法：原典 成功基準。受け入れ 1 / 2 / FR-004 に対応）。
- **AC-007**: `wc -l crates/gwt-core/src/workspace_projection/*.rs` で各サブモジュールが概ね 2,000 行以下（検証方法：原典 成功基準。受け入れ 3 に対応。読み替えは差異注記に従う）。
- **AC-008**: `grep -rn "WorkspaceState" crates/gwt/src` のヒットゼロ（検証方法：原典 成功基準。受け入れ 4 / FR-005 に対応）。
- **AC-009**: `grep -rn "recompute_" crates/gwt-core/src/workspace_projection/` のヒットが lifecycle サブモジュール（とその再エクスポート）に限定される（検証方法：原典 成功基準。受け入れ 5 に対応）。
- **AC-010**: `cargo clippy --workspace --all-targets --all-features -- -D warnings` / `cargo fmt --all -- --check` / `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --document-private-items` が通過（原典 成功基準）。

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

なし。その他の参照（front matter の depends_on には入れない）：arch-review レポート 2026-06-10 Improvement Proposal 4（所見 C3 / H2 / M2）、PR #3042 / #3059 / #3062（本シリーズの先行 PR）、#2359 Workspace / Start Work（未判定。lifecycle stage の利用元）。

## 設計

分割後のモジュール構成（原典 plan の要約）：

```text
crates/gwt-core/src/workspace_projection/
  mod.rs          … サブモジュール宣言 + 全公開アイテムの pub use（パス互換層）+ モジュール全体 doc
  identity.rs     … canonical_work_id / canonical_work_branch_identity / canonical_worktree_identity / canonical_work_slug 等
  lifecycle.rs    … WorkspaceStatusCategory / WorkspaceLifecycleStage / WorkspaceAgentAffiliationStatus + recompute_* 変換群 + taxonomy doc（FR-007）
  projection.rs   … WorkspaceProjection 本体・load / save / 永続化・剪定
  work_items.rs   … WorkspaceWorkItem / WorkspaceWorkEvent / WorkspaceIssueLink と関連 fn
  agents.rs       … WorkspaceAgentSummary 等 agent 概要
```

UI 側は `crates/gwt/src/workspace.rs` → `window_canvas.rs`、`WorkspaceState` → `WindowCanvasState` とし、互換 alias は置かない（参照はクレート内のみで、alias を残すと語彙整理の目的に反するため）。分割は「ファイル移動 + 可視性最小昇格」のみとし、関数本体のリファクタは行わない。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #3063 から転記。受け入れシナリオ・成功基準へ AC 番号を付番した。
- v1 r2（2026-12-27、#8149）：意味を変えない整理。今の決定で古くなった受け入れ基準 1 件に、廃止または一部置き換えの印を付けた（AC-004）。元の文面は変えていない。
