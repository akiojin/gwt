---
id: critical-path-test-infrastructure
title: Critical path テスト基盤 — ProcessExecutor seam と launch/AI 統合テスト
area: core
version: 1
revision: 2
status: current
depends_on:
  - runtime-daemon
issues:
  - 3014
supersedes_issues:
  - 3014
---

# Critical path テスト基盤 — ProcessExecutor seam と launch/AI 統合テスト

> 転記注記：出典は Issue #3014 の本文に格納された SPEC 本体（`artifact:spec`、本文格納型、ステータス completed）。原典に ID 付きの受け入れ基準はないため、受け入れシナリオ 1〜4 を AC-001〜AC-004 へ、成功基準の 5 項目を AC-005〜AC-009 へ対応づけた。FR-001〜FR-006 は原典 ID を保持する。原典に非機能要件の節はないため、非機能要件は「なし」と明記する。原典の tasks 節とコメント側の plan は転記対象外。全 FR は PR #3025 で実装され develop へ merge 済み（2026-06-10 完了報告）。

## 目的と対象範囲

gwt-arch-review（2026-06-10, full repository）の Critical finding [C3] および High finding [H6] により、ユーザーにとって最重要の実行経路がテスト不能な構造であることが確認された。`crates/gwt-agent/`（17 ファイル）と `crates/gwt-ai/`（7 ファイル）には `tests/` ディレクトリ（integration test）が存在せず、agent launch の全体フロー（detect → prepare → environment → spawn）と LLM client の応答処理は結合状態で一度も自動検証されていない。

その構造的要因は、プロセス起動・外部コマンド実行が判断ロジックに直書きされていることにある。`crates/gwt-core/src/update.rs` には `Command::new`（osascript / hdiutil / powershell / kill 等の OS 固有コマンド）が 9 箇所直書きされており、injection seam が無いため update ロジックをプラットフォーム横断でテストできない。`crates/gwt/src/app_runtime/{board,migration,profile,title_sync,window}.rs` の 5 submodule にも `#[cfg(test)]` がゼロである。

プロジェクトはテストカバレッジ 90% 以上を品質基準としており（AGENTS.md）、最重要経路のカバレッジ欠落はこの基準と乖離している。本仕様は実行系へ trait ベースの seam を導入し、最重要経路の integration test を整備する。

## 対象外

原典の Out of Scope (v1) をそのまま保持する：

- 実プロセスを起動する E2E テスト（実 agent バイナリの起動検証）は対象外。既存の手動検証と Playwright 経路に委ねる。
- `gwt-agent` の spawn 実体（PTY 起動）の mock 化は対象外。spawn 手前までの合成検証に留める。
- `app_runtime` submodule（board/migration/profile/title_sync/window）のテスト整備は SPEC-2077 の app_runtime split（US-11 以降）で扱う。
- ネットワーク層全般の trait 化（gwt-github 等）は対象外。

## 用語

- **ProcessExecutor**: 外部プロセスの起動・実行結果取得を抽象化する trait。real 実装は `std::process::Command` を包み、mock 実装はテストから注入される。
- **Seam（接合点）**: 実装を差し替え可能にする境界。本仕様ではプロセス実行の trait 化を指す。
- **Launch 経路**: gwt-agent における detect（agent 検出）→ prepare（環境構成）→ environment（env var/PATH 構成）→ spawn（プロセス起動）の一連のフロー。
- **Integration test**: `crates/<crate>/tests/` に置かれ、複数モジュールを結合して実行する自動テスト。
- **Mock executor**: 実プロセスを起動せず、期待コマンドと応答を記録・検証する ProcessExecutor 実装。

## 振る舞い

### シナリオ 1: update.rs の seam 化

`gwt-core::update` が ProcessExecutor 経由でプロセスを起動するとき、mock executor を注入して update フローの unit test を実行すると、osascript / hdiutil / powershell 等の分岐ロジックが実プロセス起動なしに全プラットフォーム分を検証できる。

### シナリオ 2: launch 経路の integration test

`crates/gwt-agent/tests/` に launch 経路の integration test が存在するとき、`cargo test -p gwt-agent --all-features` を実行すると、detect → prepare → environment の合成結果（env vars、PATH、コマンドライン構成）が fixture に対して検証され全 pass する。

### シナリオ 3: gwt-ai の応答処理テスト

`crates/gwt-ai/tests/` に HTTP mock を用いた integration test が存在するとき、`cargo test -p gwt-ai --all-features` を実行すると、モデル検出・分類・branch 提案の JSON 応答処理（正常系 + 不正 token / model mismatch のエッジ）が検証され全 pass する。

### シナリオ 4: 挙動不変

seam 導入後のビルドで既存の全テスト・clippy・fmt を実行すると全 pass し、real 実装経由の実行時挙動は変更されていない。

## 機能要件

- **FR-001**: `gwt-core` にプロセス実行を抽象化する `ProcessExecutor` trait（実行コマンド・引数・環境の受け取りと、終了状態・stdout/stderr の返却）と、`std::process::Command` ベースの real 実装を追加しなければならない。
- **FR-002**: `gwt-core::update` の `Command::new` 直書き 9 箇所は ProcessExecutor 経由に置換し、プラットフォーム分岐ロジック（macOS .dmg / Windows installer / Unix kill 等）を mock executor で検証する unit test を追加しなければならない。
- **FR-003**: mock executor（期待コマンドの記録・スクリプト化された応答の返却・呼び出し検証）をテスト支援として提供しなければならない。
- **FR-004**: `crates/gwt-agent/tests/` に launch 経路（detect → prepare → environment）の integration test を追加し、env var 合成・PATH 構成・GWT_BIN_PATH 注入（SPEC-2077 FR-020/FR-021）の結果を検証しなければならない。
- **FR-005**: `crates/gwt-ai/tests/` に HTTP mock ベースの integration test を追加し、モデル検出・issue 分類・branch 提案の応答処理を正常系とエッジケース（不正応答・空応答）で検証しなければならない。
- **FR-006**: seam 導入は挙動変更を伴わない refactor とし、既存テスト全 pass を safety net としなければならない。

## 受け入れ基準

- **AC-001**: シナリオ 1（update.rs の seam 化）の期待結果を満たす。
- **AC-002**: シナリオ 2（launch 経路の integration test）の期待結果を満たす。
- **AC-003**: シナリオ 3（gwt-ai の応答処理テスト）の期待結果を満たす。
- **AC-004**: シナリオ 4（挙動不変）の期待結果を満たす。
- **AC-005**: `cargo test -p gwt-core update::` が mock executor ベースの新テストを含めて GREEN（原典 成功基準）。
- **AC-006**: `cargo test -p gwt-agent --all-features` が `tests/` の integration test を含めて GREEN（integration test ファイル数 0 → 1 以上）（原典 成功基準）。
- **AC-007**: `cargo test -p gwt-ai --all-features` が `tests/` の integration test を含めて GREEN（integration test ファイル数 0 → 1 以上）（原典 成功基準）。
- **AC-008**: `cargo clippy --all-targets --all-features -- -D warnings` / `cargo fmt --check` が全 pass（原典 成功基準）。（一部置き換え、2026-12-27 に明記：整形の検査（`cargo fmt --check`）はやめ、Clippy が全部通ることは変わらない。specs/ci/pr-ci-throughput.md の FR-027）
- **AC-009**: `grep -c "Command::new" crates/gwt-core/src/update.rs` が 0（ProcessExecutor 経由に置換済み）（原典 成功基準）。

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

- ランタイムデーモン（`runtime-daemon`、#2077）：FR-004 が検証する GWT_BIN_PATH env 注入契約（FR-020 / FR-021）の owner。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #3014 から転記。受け入れシナリオと成功基準へ AC 番号を付番した。
- v1 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 1 件に、置き換えの印を付けた（AC-008）。
