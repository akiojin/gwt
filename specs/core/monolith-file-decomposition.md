---
id: monolith-file-decomposition
title: gwt 本体のモノリス・ファイル分解 — runtime / app_runtime の god-module 解消
area: core
version: 1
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

> 転記注記：出典は Issue #3064 の本文に格納された SPEC 本体（`artifact:spec`、本文格納型、ステータス completed）。原典に ID 付きの受け入れ基準はないため、受け入れシナリオ 1〜5（Phase 別）を AC-001〜AC-005 へ、成功基準（フェーズ別ゲート）を AC-006〜AC-009 へ対応づけた。FR-001〜FR-006 は原典 ID を保持する。原典に非機能要件の節はないため、非機能要件は「なし」と明記する。原典の plan / tasks 節は転記対象外。本 SPEC は Phase 1 が PR #3067、Phase 2〜5 が PR #3069 で配信され、2026-06-20 に Done クローズされた。

## 目的と対象範囲

2026-06-10 の gwt-arch-review で gwt 本体に 3 つの god-module が確認された。`crates/gwt/src/runtime.rs`（11,438 行・pub fn 1,044 件・pub struct 190 件、外部 25 ファイルに高 fan-in、Critical C4）、`crates/gwt/src/app_runtime.rs`（7,700 行超に成長、Critical C5）、`crates/gwt/src/runtime/session_engine.rs`（3,800 行超、Medium M5）。加えて `src/agent/runtime_adapter.rs`（Medium M7）、`src/runtime/board.rs`（Medium M8）、`src/app_runtime/workspace_commands.rs`（High H3）が指摘されている。

runtime 系は外部から高 fan-in を受ける型供給層になっているが、単一ファイル内ではドメイン型・DTO・永続化型・コマンド入出力が混在し、変更理由が判読不能である。app_runtime は「画面の状態と描画」と「コマンド実行」の 2 つの責任が同一ファイルに同居している。CLI 側（board-entry-domain-api、#3046）はドメイン API 化で分離できたが、gwt 本体側には同様の型供給層としての規律がない。

本仕様は、公開 API の意味と挙動を一切変えずに、フェーズ制で 1 ファイルずつ (a) テストを分離し、(b) 型を責務クラスタへ分割し、(c) 公開パスを再エクスポートで維持する。「テスト全通過をゲートに次のフェーズへ進む」という制約により、各 PR を小さく保ち、失敗時の切り戻しを容易にする。

## 対象外

原典の Out of Scope (v1) をそのまま保持する：

- 公開 API の整理・縮小（pub の削減、deprecated 化）— 分割後の後続 SPEC
- 公開型のリネーム・統合（runtime-daemon、#2077 の runtime / runtime_impl との型統合など）
- 挙動変更を伴うリファクタリング全般（分割は「移動 + 可視性最小昇格」のみ）
- gwt-core / gwt-agent 側ファイルの分割（workspace-projection-split、#3063 の領域）
- フロントエンド（JS）ファイルの分割

## 用語

- **god-module**: 変更理由が異なる複数の責務を同居させ、ファイルサイズと fan-in の両方が過大なモジュール。
- **フェーズ**: 1 対象ファイルの分解を 1 PR で完結させる作業単位。フェーズ間に順序制約はあるが、PR は各フェーズ単独でマージ可能。
- **責務クラスタ**: 型・関数を分割する単位（ドメイン型 / DTO / 永続化型 / コマンド入出力など）。
- **パス互換層**: 分割後の `mod.rs` に置く `pub use` 再エクスポート。従来の公開パスを全て解決可能に保つ。

## 振る舞い

gwt の開発者として、runtime / app_runtime の変更箇所が責務別サブモジュールに収まり、変更の影響半径をファイル単位で読めるようになってほしい。巨大ファイルの全文ロードなしに局所編集でき、agent による改修のレビュー可能性が上がるためである。

1. **Phase 1（テスト分離）**: `runtime.rs` の `#[cfg(test)]` 巨大テストモジュール（約 6,000 行）が `runtime/tests.rs` 等へ分離され、テスト本体の内容は不変、行数は半分以下になる。
2. **Phase 2（runtime 型分割）**: `runtime.rs` の公開型が責務クラスタ別サブモジュール（types / dto / persistence 等）へ分割され、外部 25 ファイルの利用箇所は import 変更なしでコンパイル・テスト通過する。
3. **Phase 3（app_runtime 分離）**: `app_runtime.rs` が「画面状態・描画」と「コマンド実行」のサブモジュールへ分離され、GUI の表示・挙動は不変である。
4. **Phase 4（session_engine 分離）**: `runtime/session_engine.rs` が責務別サブモジュールへ分離され、セッション生成・監視の挙動は不変である。
5. **Phase 5（残りモジュール）**: `agent/runtime_adapter.rs`、`runtime/board.rs`、`app_runtime/workspace_commands.rs` が同様に分離され、挙動は不変である。

## 機能要件

- **FR-001**: 各フェーズは「テスト分離 → 型分割 → パス互換の再エクスポート」の順で実施し、関数本体の書き換えを伴わない（移動 + 可視性最小昇格のみ）。
- **FR-002**: 分割後の各ファイルは、テストファイルを除き概ね 2,000 行以下を目安とする（2026-06-10 アーキテクチャ・レビューの基準）。
- **FR-003**: 公開パス互換を `mod.rs` の `pub use` で維持し、利用側クレートの import 変更をゼロにする。
- **FR-004**: 各フェーズ完了時に `cargo test --workspace --all-features` / `cargo clippy --workspace --all-targets --all-features -- -D warnings` / `cargo fmt --all -- --check` が全て通過することをゲートとする。
- **FR-005**: テスト分離時はテスト内容（アサーション・テスト名）を変更しない。
- **FR-006**: フェーズの実施順序は #3063（workspace-projection-split）のマージ完了後に開始し、Phase 1 → 2 → 3 → 4 → 5 の順とする（並行する他 SPEC の PR との競合を避けるため）。

## 受け入れ基準

- **AC-001**: 受け入れシナリオ 1（Phase 1（テスト分離））の期待結果を満たす。
- **AC-002**: 受け入れシナリオ 2（Phase 2（runtime 型分割））の期待結果を満たす。
- **AC-003**: 受け入れシナリオ 3（Phase 3（app_runtime 分離））の期待結果を満たす。
- **AC-004**: 受け入れシナリオ 4（Phase 4（session_engine 分離））の期待結果を満たす。
- **AC-005**: 受け入れシナリオ 5（Phase 5（残りモジュール））の期待結果を満たす。
- **AC-006**: Phase 1 完了時点で `runtime.rs` の行数が分割前（11,438 行）の半分以下になっている（原典 成功基準（フェーズ別ゲート））。
- **AC-007**: Phase 2〜5 の各フェーズ完了時点で、対象ファイルがサブモジュール化され、各ファイルが概ね 2,000 行以下になっている（原典 成功基準（フェーズ別ゲート））。
- **AC-008**: 各フェーズの PR は利用側の import 変更を含まない（検証方法：`git diff` の import 行変更ゼロ）（原典 成功基準（フェーズ別ゲート））。
- **AC-009**: 全フェーズ完了時点で `cargo test --workspace --all-features` が GREEN（原典 成功基準（フェーズ別ゲート））。

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

- workspace-projection-split（#3063）：先行 SPEC。分割手法（ディレクトリモジュール化 + pub use パス互換）の前例であり、本仕様はそのマージ完了後に着手する（FR-006）。
- その他の参照（front matter の depends_on には入れない）：runtime-daemon（#2077、runtime / runtime_impl の型供給の前例）、board-entry-domain-api（#3046、CLI 側のドメイン API 化の前例）、arch-review レポート 2026-06-10（所見 C4 / C5 / H3 / M5 / M7 / M8）。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #3064 から転記。受け入れシナリオ・成功基準へ AC 番号を付番した。
