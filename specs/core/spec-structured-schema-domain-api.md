---
id: spec-structured-schema-domain-api
title: SPEC 構造化スキーマの gwt-github 移設 — CLI 私有モジュールの公開ドメイン API 化
area: core
version: 2
revision: 1
status: current
depends_on: []
issues:
  - 3060
supersedes_issues:
  - 3060
---

# SPEC 構造化スキーマの gwt-github 移設 — CLI 私有モジュールの公開ドメイン API 化

> 転記注記：出典は Issue #3060 の本文に格納された SPEC 本体（`artifact:spec`、本文格納型、ステータス completed）。原典に ID 付きの受け入れ基準はないため、受け入れシナリオ 1〜4 を AC-001〜AC-004 へ、成功基準を AC-005〜AC-008 へ対応づけた。FR-001〜FR-005 は原典 ID を保持する。原典に非機能要件の節はないため、非機能要件は「なし」と明記する。原典の plan / tasks 節は転記対象外。本 SPEC は PR #3062 で develop へ配信され、2026-06-20 に Done クローズされた。2026-07-28 のコメントによる適用範囲の実行（Out of Scope だった検証統合）は状態注記として記録し、本文は原文どおり転記した。

## 目的と対象範囲

2026-06-10 の gwt-arch-review（High 所見 H1）で、SPEC の構造化編集スキーマ（`--edit spec --json` の入力モデル、優先度正規化、FR / NFR / SC 採番、canonical セクションの markdown 描画・マージ・分割）が gwtd CLI の非公開モジュール `crates/gwt/src/cli/issue_spec/structured.rs`（`pub(super)`、465 行）に実装されていることを確認した。`gwt-github::spec_ops` はセクション機構と API 呼び出しに限定されており、SPEC ドメインの規則そのものは CLI からしか利用できない。

調査の結果、このモジュールの CLI 結合は入出力ヘルパ `read_cli_input`（`CliEnv` 依存）と IO→エラー変換のみで、型（`StructuredSpecInput` / `StructuredUserStory` / `TextBlock`）、JSON parse、render / merge / split、正規化ヘルパ群はすべて serde と gwt-github のエラー型（`SpecOpsError`）にしか依存しない純粋ロジックである。切断面は明確であり、純粋部分を gwt-github の公開モジュールへ移設すれば、GUI や将来のクライアントが SPEC 構造化編集を再実装なしに利用できる。また arch-review の関連 High 所見「SpecOps 層の挙動が CLI 統合テストでしか検証されていない」も、移設先での単体テスト追加で同時に解消する。

## 対象外

原典の Out of Scope (v1) をそのまま保持する：

- GUI からの SPEC 構造化編集機能の実装（本 SPEC は再利用可能にするだけ）
- スキーマ自体の拡張・変更（フィールド追加、セクション追加）
- `gwt-register-spec` の検証ルール（`spec_validate.rs`）との統合・重複整理（2026-07-28 に新方針で実行された。下記の状態注記を参照）
- spec_ops / cache / client 層の変更

状態注記（2026-07-28 コメント）：新方針（#3214）で、本仕様が Out of Scope (v1) として明示的に先送りしていた「`gwt-register-spec` の検証ルール（`spec_validate.rs`）との統合」が実行され、`issue.spec.edit`（markdown 経路）へ warn-only で配線された。その際、本仕様の分界は維持が確認されている：SPEC ドメイン規則（スキーマ型・render / merge / split・正規化・および検証ルール）は `crates/gwt-github` 側に置き、`crates/gwt/src/cli/issue_spec/` には CLI 固有の入出力（`read_cli_input` の stdin / ファイル読み込みと IO エラー変換）と呼び出しのみを残す。`spec_validate` の呼び出し配線を `cli/issue_spec` に置くのは可、検証ロジック本体・ルール定義・`ValidationIssue` の構築を CLI 側へ移すのは不可。検証ゲートとして、`validate_spec_body` / `ValidationIssue` の定義も CLI 配下に現れないことを確認すること。検証ルールの成文と hard-fail 契約の所在は spec-registration-skill（#2784）に記録されている。

## 用語

- **構造化スキーマ (StructuredSpecInput)**: `--json` で受け取る SPEC 編集入力の JSON モデル。背景・ユーザーストーリー・Edge Cases・FR / NFR / SC を部分更新できる。
- **canonical セクション**: SPEC body を構成する固定 6 見出し（Background / User Stories / Edge Cases / Functional Requirements / Non-Functional Requirements / Success Criteria）。
- **render**: 構造化入力から canonical markdown を再構築する決定的変換。
- **merge**: 既存 SPEC body に構造化パッチを適用し、未知セクションを保持したまま canonical セクションだけを置換する操作。
- **採番**: FR-001 / NFR-001 / SC-001 形式の連番付与。入力側のラベルは剥がして再採番する。

## 振る舞い

gwt の開発者として、SPEC 構造化編集の規則（スキーマ・正規化・描画・マージ）を gwt-github ドメインの公開 API として持ちたい。CLI 以外のクライアント（GUI 等）が同じ規則を再実装せずに使え、規則変更が 1 箇所で済むためである。

1. **挙動完全互換**: 移設後、`gwtd issue spec <n> --edit spec --json` 系の既存 CLI テスト（`cli/issue_spec/tests.rs` ほか）が無修正ですべて通過する（render / merge の出力は移設前とバイト一致）。
2. **ドメイン側の直接検証**: `cargo test -p gwt-github` で、render（優先度正規化 P 接頭辞、FR/NFR/SC 再採番、US 見出し組み立て）と merge（canonical 置換・未知セクション保持・セクション削除）の代表ケースが単体テストとして通過する。
3. **CLI の責務縮小**: `crates/gwt/src/cli/issue_spec/structured.rs` には CLI 入出力（stdin / ファイル読み込み）と再エクスポートだけが残る（または削除され mod.rs が直接 gwt-github を使う）。スキーマ型・render / merge / split・正規化ヘルパの定義が CLI 配下から消える。
4. **公開 API として文書化**: 移設した型と関数に rustdoc が付き、`cargo doc --workspace`（CI の rustdoc ゲート）が警告ゼロで通過する。

## 機能要件

- **FR-001**: gwt-github に公開モジュール `spec_structured` を新設し、`StructuredSpecInput` / `StructuredUserStory` / `TextBlock`、`parse_structured_spec_json`、`render_structured_spec`、`merge_structured_spec`、`split_structured_spec`、および正規化ヘルパ（priority 正規化、要件ラベル剥がし、リストマーカー剥がし、US タイトル正規化、SPEC タイトル見出し正規化）を移設して公開する。
- **FR-002**: 移設した API の挙動は移設前と同一とする（render / merge / split の出力はバイト一致。エラー型は従来どおり `SpecOpsError`）。
- **FR-003**: CLI（`cli/issue_spec`）は移設後 API を利用する。CLI 固有の入出力（`read_cli_input` の stdin / ファイル読み込みと IO エラー変換）のみ CLI 側に残す。
- **FR-004**: gwt-github に移設 API の単体テストを追加する（render の優先度正規化・再採番・空入力 None、merge の置換・未知セクション保持・削除、split のタイトル抽出、の各代表ケースを最低 1 つずつ）。
- **FR-005**: 移設した公開型・公開関数に rustdoc コメントを付与する。
- **FR-006**: canonical セクションは、日本語の見出しでも同じセクションとして読む。merge は、もとの見出しの言語を保ち、同じ中身のセクションを英語の見出しで足さない。

## 受け入れ基準

- **AC-001**: 受け入れシナリオ 1（挙動完全互換）の期待結果を満たす。
- **AC-002**: 受け入れシナリオ 2（ドメイン側の直接検証）の期待結果を満たす。
- **AC-003**: 受け入れシナリオ 3（CLI の責務縮小）の期待結果を満たす。
- **AC-004**: 受け入れシナリオ 4（公開 API として文書化）の期待結果を満たす。
- **AC-005**: `cargo test -p gwt --all-features` の issue_spec 系既存テストが無修正で GREEN（検証方法：原典 成功基準。受け入れ 1 に対応）。
- **AC-006**: `cargo test -p gwt-github` に新規 `spec_structured` テストが存在し GREEN（検証方法：原典 成功基準。受け入れ 2 / FR-004 に対応）。
- **AC-007**: `grep -rn "StructuredSpecInput" crates/gwt/src` の定義ヒットがゼロ（利用のみ）（検証方法：原典 成功基準。受け入れ 3 に対応）。
- **AC-008**: `cargo test --workspace --all-features` / `cargo clippy --workspace --all-targets --all-features -- -D warnings` / `cargo fmt --all -- --check` / `cargo doc --workspace --no-deps --document-private-items`（RUSTDOCFLAGS=-D warnings）がすべて通過する（原典 成功基準）。
- **AC-009**: 日本語の見出しの仕様に merge すると、その見出しのまま中身だけが置き換わり、セクションは重複しない（検証方法：自動テスト。FR-006）。

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

なし。その他の参照（front matter の depends_on には入れない）：arch-review レポート 2026-06-10 Improvement Proposal 3（所見 H1）、gwt-cli（#1942）の SC-027（structured.rs の分割出自 — 本仕様はその移設）、PR #3042（CI ゲート全クレート化 — gwt-github の新テストは per-PR ゲートで実行される）、spec-registration-skill（#2784、検証ルールの成文と hard-fail 契約の所在）。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #3060 から転記。受け入れシナリオ・成功基準へ AC 番号を付番した。
- v2 r1（2026-12-25）：意味変更。日本語の見出しの仕様で、merge がセクションを重複させないこと（FR-006・AC-009）を足した。
