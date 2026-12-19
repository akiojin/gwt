---
id: codebase-cleanup
title: コードベース クリーンアップ — embedded_web manifest 化と test_support 統合
area: core
version: 1
revision: 1
status: current
depends_on: []
issues:
  - 3016
supersedes_issues:
  - 3016
---

# コードベース クリーンアップ — embedded_web manifest 化と test_support 統合

> 転記注記：出典は Issue #3016 の本文に格納された SPEC 本体（`artifact:spec`、本文格納型、ステータス completed、2026-10-02 Follow-up を含む）。原典に ID 付きの受け入れ基準はないため、受け入れシナリオ 1〜4 を AC-001〜AC-004 へ、成功基準の 5 項目を AC-005〜AC-009 へ、2026-10-02 Follow-up の検証を AC-010 へ対応づけた。FR-001〜FR-009 は原典 ID を保持する（FR-006〜FR-009 は 2026-10-02 Follow-up、Primary Execution Owner は Issue #4136）。原典に非機能要件の節はないため、非機能要件は「なし」と明記する。原典の tasks 節（#4136 follow-up tasks を含む）とコメント側の plan は転記対象外。基底分（FR-001〜FR-005）は PR #3025 で実装され develop へ merge 済み（2026-06-10 完了報告）。

## 目的と対象範囲

gwt-arch-review（2026-06-10, full repository）の Medium/Low findings [M6]\[L1]\[L2]\[L3] で、個別には小さいが agent / 開発者の探索コストを継続的に増やす構造的ノイズが特定された。

`crates/gwt/src/embedded_web.rs` は 3,921 行あるが、その大半は「1 アセット = 1 つの `pub fn xxx_js()` + `include_str!`」という boilerplate の羅列（include 65 箇所）であり、ファイルサイズから中身を誤解させる。アセット追加のたびに同型の関数と登録箇所を手書きしており、マニフェスト（テーブル駆動またはマクロ）に置換することで大幅に縮小できる。

テスト支援は `crates/gwt-core/src/test_support.rs` と `crates/gwt/src/cli/test_support.rs` に分散しており、どちらを使うべきかが不明瞭で重複のリスクがある。また gwt-core の公開 API には動詞 prefix の不統一（`load_*` / `get_*` / `read_*` の混用）と doc comment の欠落（特に `workspace_projection.rs` の主要 enum 以外）があり、CONTRIBUTING に規約が明文化されていない。

なお、arch-review 当初候補だった gwt-voice クレートの削除は、SPEC-1940（音声入力、implementation 中）の対象であることが確認されたため本仕様の対象外とする。

2026-10-02 Follow-up（Issue #4136）では、既存の FR-003 を残りの同等 fixture へ適用し、保守性のための未使用コード整理を追加する。GUI・製品挙動・CI 高速化は対象外。

## 対象外

原典の Out of Scope (v1) をそのまま保持する：

- gwt-voice クレートの削除・feature gate 化（SPEC-1940 の管轄）。
- 既存公開 API の動詞 prefix 一括 rename（規約は新規コードから適用）。
- `#![warn(missing_docs)]` の全クレート有効化（doc 補完は主要型に限定）。
- embedded_server.rs のルーティング再設計。

## 用語

- **アセットマニフェスト**: 配信する web アセット（path / content-type / 内容）を 1 箇所のテーブルまたはマクロ呼び出しで宣言する構造。
- **Root JS module asset**: `embedded_web.rs` の `RootJsModuleAsset`。`index.html` から読み込まれる JS の配信単位。
- **test_support**: テスト専用のフィクスチャ・ヘルパー群。プロダクションコードからは参照されない。
- **動詞 prefix 規約**: 操作種別と関数名 prefix の対応規約（例: `load_*` = ディスク読込、`get_*` = メモリ参照）。

## 振る舞い

### シナリオ 1: manifest 化

embedded_web.rs がマニフェスト駆動に置換されたとき、既存の全アセット配信（index.html / app.js / 各 Root JS module / CSS / vendor）を GUI で確認すると、全アセットが従前どおり配信され、Playwright 既存 spec が全 pass する。

### シナリオ 2: アセット追加の 1 行化

新しい JS アセットを追加したいとき、マニフェストに 1 エントリ追加すると、個別の `pub fn` 追加なしで配信に乗る。

### シナリオ 3: test_support 統合

共通化可能なテストヘルパーが gwt-core 側へ統合されたとき、`cargo test --workspace` を実行すると全 pass し、ヘルパーの正本が単一モジュールに定まっている。

### シナリオ 4: 規約の明文化

CONTRIBUTING.md に動詞 prefix 規約と doc comment 方針が追記されたとき、新規 API を書く開発者が参照すると、`load_*` / `get_*` 等の選択基準が一意に決まる。

## 機能要件

- **FR-001**: `crates/gwt/src/embedded_web.rs` のアセット定義をマニフェスト（テーブル駆動またはマクロ）に置換し、ファイルを 1,000 行未満へ縮小しなければならない。配信される URL / content-type / cache-control の挙動は変更してはならない。
- **FR-002**: アセットの追加がマニフェストへの 1 エントリ追加で完結する構造にしなければならない。
- **FR-003**: `crates/gwt/src/cli/test_support.rs` と `crates/gwt-core/src/test_support.rs` の重複・分担を整理し、共通化可能なヘルパーは gwt-core 側を正本としなければならない（gwt 専用の fake gh コンパイル等は gwt 側に残してよい）。
- **FR-004**: CONTRIBUTING.md に動詞 prefix 規約（`load_*` = ディスク読込 / `get_*` = メモリ参照 / `fetch_*` = ネットワーク取得 / `read_*` = ストリーム・外部入力）と公開 API doc comment の方針を追記しなければならない。既存 API の一括 rename は行わない。
- **FR-005**: `gwt-core::workspace_projection` / `gwt-core::coordination` の主要公開型（pub enum / pub struct）に不足している doc comment を補完しなければならない。
- **FR-006**: 未参照の Tauri 生成残骸を削除する。windows-schema.json は単一生成物 2,804 行なので、PM Board 4b06b24f-e693-4f1f-a7e8-fe449c3ca4b4 により当該ファイル削除＋参照除去だけの PR は 2,000 行上限の例外。capabilities.json 等は混ぜない。（2026-10-02 Follow-up、Issue #4136）
- **FR-007**: issue_cache/discussion_resume の blanket allow と、#4136 対象の参照ゼロ関数のみ除去する。現在使用中の API は保持し、残る allow(dead_code|unused) には理由または platform 条件を持たせる。（2026-10-02 Follow-up、Issue #4136）
- **FR-008**: 同じ挙動の Git fixture と process 環境 lock を core::test_support 正本へ集約する。production run_git や異なる意味の fixture は混同しない。既存テスト名と件数を維持する。（2026-10-02 Follow-up、Issue #4136）
- **FR-009**: 削除量を production/test 別で記録する。各 PR は分類別で独立配信可能とし、FR-006 例外以外は 2,000 行以内。（2026-10-02 Follow-up、Issue #4136）

2026-10-02 Follow-up の付帯条件：gwt-voice は #4136 AC-1 の明示的な保持選択肢を尊重する。SPEC #1940 の意図的保留を削除や完成と誤認しない。削除する場合には現行の使用予定がない根拠を先に確定する。

## 受け入れ基準

- **AC-001**: シナリオ 1（manifest 化）の期待結果を満たす。
- **AC-002**: シナリオ 2（アセット追加の 1 行化）の期待結果を満たす。
- **AC-003**: シナリオ 3（test_support 統合）の期待結果を満たす。
- **AC-004**: シナリオ 4（規約の明文化）の期待結果を満たす。
- **AC-005**: `wc -l crates/gwt/src/embedded_web.rs` が 1,000 行未満（原典 成功基準）。
- **AC-006**: `cargo test --workspace --all-features` / `cargo clippy --all-targets --all-features -- -D warnings` / `cargo fmt --check` が全 pass（原典 成功基準）。
- **AC-007**: Playwright 既存 spec（アセット配信に依存する全 spec）が全 pass（原典 成功基準）。
- **AC-008**: CONTRIBUTING.md に規約 section が存在する（原典 成功基準）。
- **AC-009**: markdownlint がエラー・警告なし（変更した markdown）（原典 成功基準）。
- **AC-010**: 同等 fixture を集約した状態で `cargo test --workspace --all-features -- --list` の変更前後を比較するとテスト名一覧は不変であり、全 workspace テスト・fmt・clippy -D warnings・warning をエラー扱いにした cargo doc が pass する。clippy は 3 OS CI でも確認する。生成残骸削除は外部参照なしと build で検証し、製品 UI を変更しない（原典 2026-10-02 Follow-up「検証」）。

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

- 音声入力（#1940、未判定）：gwt-voice クレートの owner。削除・feature gate 化は本仕様の対象外であり、FR-006〜FR-009 の follow-up でも保持が前提（#4136 AC-1）。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #3016 から転記。受け入れシナリオ・成功基準・Follow-up の検証へ AC 番号を付番した。
