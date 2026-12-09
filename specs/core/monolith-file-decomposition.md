---
id: monolith-file-decomposition
title: gwt 本体のモノリス・ファイル分解 — runtime / app_runtime の god-module 解消
area: core
version: 2
revision: 1
status: current
depends_on:
  - workspace-projection-split
issues:
  - 3064
supersedes_issues:
  - 3064
---

# gwt 本体のモノリス・ファイル分解 — runtime / app_runtime の god-module 解消

> 転記注記: 原典は Issue #3064 の本文格納型 SPEC（spec=本文、tasks=本文、plan=コメント ID 4690319789。Issue 作成 2026-06-12、最終更新 2026-06-20）。原典の題名は「SPEC: app_runtime / launch_wizard / app.js の責務分割 — モノリスファイルの段階的解体」。FR-001〜FR-006 は原典の ID と文面を保持する。原典に ID 付きの受け入れ基準（AC）の節はないため、「Acceptance Scenarios」1〜5 を番号順に AC-001〜AC-005 へ、「成功基準」の 4 項目（Phase 1、Phase 2、Phase 3、全フェーズ）を記載順に AC-006〜AC-009 へ対応づけて原典の文面で転記した。原典の Acceptance Scenarios と成功基準にチェック欄はない。原典の「背景」は目的と対象範囲へ、「Out of Scope (v1)」は対象外へ、「ユビキタス言語」は用語へ、「Primary User Story」は振る舞いへ、「Related Artifacts」は依存仕様へ転記した。原典に独立した非機能要件の節はないため「なし」と明記する。原典の tasks と plan は転記対象外。状態注記: Issue は completed でクローズ（2026-06-20、Done クローズのコメント ID 4756020875）。原典の tasks は全件チェック済みで、Phase 1 は PR #3073（2026-06-13）、Phase 2 は PR #3070（2026-06-12）、Phase 3 は PR #3074（2026-06-13）のマージを記録している。

## 目的と対象範囲

2026-06-10 の gwt-arch-review（Critical 所見 C1 / High 所見 H4 / Medium 所見 M5・M6）で、複雑性が少数の巨大ファイルに集中していることを確認した。`crates/gwt/src/app_runtime/mod.rs`（約 10,300 行。`AppRuntime` の 2 巨大 impl ブロックに約 200 関数）、`crates/gwt/src/launch_wizard.rs`（約 9,000 行）、フロントエンドの `crates/gwt/web/app.js`（15,840 行 — 周辺 JS が 170〜880 行に分割されている中で一極集中）である。1 ファイルが agent のコンテキストに収まらず、変更影響の見積もりと並行作業を阻害している。

リポジトリには既に分割の前例がある。app_runtime は `board.rs` / `wizard.rs` / `persist_dispatcher.rs` / `workspace.rs` 等のサブモジュールへ「`impl AppRuntime` の拡張ブロック」方式で切り出されており（SPEC-2077 Phase A ほか）、launch_wizard は `quick_start.rs`、フロントエンドは surface 単位の独立 JS + `web/__tests__/`（59 テストファイル）という慣行が確立している。本 SPEC はこの確立済みパターンを残りのモノリスへ段階適用するもので、新しい設計を発明しない。

挙動・公開 API・UI 表示は一切変えない。各フェーズは単独で配信可能なスライスとして個別 PR で届ける。

## 対象外

原典の Out of Scope (v1):

- 関数本体のリファクタ・重複排除・API 整理（移動のみ。ロジック改善は後続 SPEC）
- `main.rs`（7,060 行）と `workspace_projection.rs` の分割（後者は SPEC-3063 が担当）
- フロントエンドのフレームワーク導入・ビルドパイプライン変更
- PTY / ターミナル層の再設計（H4 は module doc 追記のみ既存対応済み）
- CSS 分割（M5 の残り — 規模に応じ後続）

## 用語

- **責務クラスタ**: モノリス内で同一の関心事（例: agent 起動、添付・画像、ウィンドウ配置、workspace 剪定）に属する関数・型のまとまり。
- **impl 拡張ブロック方式**: `app_runtime/<cluster>.rs` に `impl AppRuntime { ... }` の続きを置く既存の分割慣行（board.rs / wizard.rs が前例）。
- **surface 単位 JS**: フロントエンドの 1 画面・1 機能ごとの独立 JS ファイル（board-surface.js / launch-controls.js 等が前例）。ES modules で import される。
- **段階的解体**: フェーズごとに 1 モノリスを対象とし、各フェーズを独立の Ready PR として配信する方式。

## 振る舞い

Primary User Story: gwt の開発者（および gwt 上で動く agent）として、agent 起動・添付処理・ウィンドウ配置などの機能を変更するとき、対象クラスタのファイルだけを読めば済むようにしたい。10,000 行超のファイルを読み込まずに済むことで、変更の精度と並行作業性が上がるためである。

原典の Acceptance Scenarios 1〜5 は、受け入れ基準 AC-001〜AC-005 に原典の文面で転記した。

## 機能要件

- **FR-001**: Phase 1 として `app_runtime/mod.rs` の `AppRuntime` impl 群を責務クラスタ単位のサブモジュール（impl 拡張ブロック方式、既存の board.rs 等と同形式）へ切り出す。候補クラスタ: agent 起動・終了、画像・ファイル添付、ウィンドウ配置・ジオメトリ、workspace 剪定・整理、フロントエンドイベント入口。クラスタ境界は実装時のコード調査で確定し、tasks に記録する。
- **FR-002**: Phase 1 で `IMAGE_PASTE_SEQUENCE` / `AGENT_LAUNCH_STAGE_COUNTER` を `AppRuntime` のフィールドへ移す。連番・相関 ID の意味は変えない。
- **FR-003**: Phase 2 として `launch_wizard.rs` をステップ / フェーズ単位のサブモジュールへ分割する（`launch_wizard/` ディレクトリモジュール化、公開パス不変）。
- **FR-004**: Phase 3 として `web/app.js` から独立性の高い機能クラスタを surface 単位 JS へ切り出す（ES module、既存の分割 JS と同じ配置・命名慣行）。
- **FR-005**: すべてのフェーズで挙動・公開 API・UI 表示・WebSocket プロトコルを変更しない。テストは移動を除き無修正で GREEN を維持する。
- **FR-006**: 各フェーズの PR 本文に、切り出したクラスタと行数の前後比較を記載する。

## 受け入れ基準

- **AC-001**: **Phase 1（app_runtime）**: `app_runtime/mod.rs` が概ね 3,000 行以下になり、切り出されたクラスタが既存慣行どおり `app_runtime/<cluster>.rs` の impl 拡張ブロックとして存在する。`cargo test --workspace --all-features` は既存テスト無修正で GREEN（検証方法：原典 Acceptance Scenarios 1）。
- **AC-002**: **Phase 1（グローバル状態）**: `IMAGE_PASTE_SEQUENCE` / `AGENT_LAUNCH_STAGE_COUNTER` のプロセス全域 static が `AppRuntime` のフィールド（または所有が明確な構造体）へ移り、`static .*Atomic` の宣言が app_runtime 配下から消える（検証方法：原典 Acceptance Scenarios 2）。
- **AC-003**: **Phase 2（launch_wizard）**: `launch_wizard.rs` が概ね 3,000 行以下になり、ステップ・フェーズ単位のサブモジュールへ分割される。既存テスト無修正で GREEN（検証方法：原典 Acceptance Scenarios 3）。
- **AC-004**: **Phase 3（app.js）**: `web/app.js` が概ね 5,000 行以下になり、切り出された機能が surface 単位 JS（ES module）として `index.html` / 既存 import 網に組み込まれる。`web/__tests__/` の既存テストは無修正で GREEN、`scripts/check-frontend-bundle.sh` 通過、視覚回帰（Playwright スナップショット）に差分なし（検証方法：原典 Acceptance Scenarios 4）。
- **AC-005**: **配信単位**: 各フェーズが独立の PR としてマージされ、どのフェーズの後でも既存機能・表示・操作が不変である（検証方法：原典 Acceptance Scenarios 5）。
- **AC-006**: Phase 1: `wc -l crates/gwt/src/app_runtime/mod.rs` ≤ 約 3,000 行 / `grep -rn "static .*Atomic" crates/gwt/src/app_runtime/` ヒットゼロ / `cargo test --workspace --all-features` GREEN（検証方法：原典 成功基準 Phase 1）。
- **AC-007**: Phase 2: `wc -l crates/gwt/src/launch_wizard*` の最大ファイル ≤ 約 3,000 行 / 同上 GREEN（検証方法：原典 成功基準 Phase 2）。
- **AC-008**: Phase 3: `wc -l crates/gwt/web/app.js` ≤ 約 5,000 行 / `bash scripts/run-frontend-unit-tests.sh` GREEN / `bash scripts/check-frontend-bundle.sh` 通過 / Playwright 視覚回帰差分ゼロ（検証方法：原典 成功基準 Phase 3）。
- **AC-009**: 全フェーズ: `cargo clippy --workspace --all-targets --all-features -- -D warnings` / `cargo fmt --all -- --check` / rustdoc ゲート通過（検証方法：原典 成功基準 全フェーズ）。

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

- workspace-projection-split（Issue #3063）: 原典の SPEC-3063。workspace_projection 分割 — 同方式の隣接 SPEC。`workspace_projection.rs` の分割は SPEC-3063 が担当する（対象外）。
- その他の参照（原典の Related Artifacts。front matter の depends_on には入れない）:
  - arch-review レポート 2026-06-10 Improvement Proposal 5（所見 C1 / H4 / M5 / M6）`tasks/arch-review-2026-06-10.md`
  - SPEC-2077 Phase A（app_runtime/board.rs 切り出しの前例）
  - `crates/gwt/src/app_runtime/mod.rs` / `crates/gwt/src/launch_wizard.rs` / `crates/gwt/web/app.js`

## 変更履歴

- v1（2026-12-04、#8148）：Issue #3064 から転記。受け入れシナリオ・成功基準へ AC 番号を付番した。
- v2 r1（2026-12-08、#8149）：機能要件・受け入れ基準ほかを原典（Issue #3064 の本文）から転記し直した。v1 の文面は、番号は原典と同じだが内容が原典と異なっていた（FR-001〜FR-006 の全件、AC-001〜AC-009 のうち 8 件（AC-009 だけが原典の成功基準と部分的に一致していた）、および目的と対象範囲・対象外・用語・振る舞い・依存仕様。v1 が対象とした `runtime.rs` などの 5 フェーズは原典に無く、原典は `app_runtime/mod.rs`・`launch_wizard.rs`・`web/app.js` の 3 フェーズ）。
