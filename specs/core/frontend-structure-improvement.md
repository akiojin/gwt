---
id: frontend-structure-improvement
title: フロントエンド構造改善 — app.js 段階分割と protocol enum 契約の単一ソース化
area: core
version: 1
revision: 1
status: current
depends_on:
  - frontend-protocol
issues:
  - 3015
supersedes_issues:
  - 3015
---

# フロントエンド構造改善 — app.js 段階分割と protocol enum 契約の単一ソース化

> 転記注記：出典は Issue #3015 の本文に格納された SPEC 本体（`artifact:spec`、本文格納型、ステータス completed）。原典に ID 付きの受け入れ基準はないため、受け入れシナリオ 1〜4 を AC-001〜AC-004 へ、成功基準の 5 項目を AC-005〜AC-009 へ対応づけた。FR-001〜FR-006 は原典 ID を保持する。原典に非機能要件の節はないため、非機能要件は「なし」と明記する。原典の tasks 節とコメント側の plan は転記対象外。
>
> 状態注記：v1 スコープ（FR-001〜FR-006）は PR #3025 で実装され develop へ merge 済み（2026-06-10 v1 完了報告）。同報告では app.js の全面分割を v2 として残すため open 維持とされたが、Issue は 2026-06-20 に SPEC Done としてクローズされた。全面分割は本仕様の対象外（v2）のまま記録する。

## 目的と対象範囲

gwt-arch-review（2026-06-10, full repository）の Critical finding [C4] および High findings [H4]\[H7] により、フロントエンドの構造的負債が確認された。`crates/gwt/web/app.js` は 15,923 行の単一ファイルで、グローバルスコープに状態・初期化・イベント処理・描画が同居する。`workspace-kanban-surface.js` / `operator-shell.js` 等の分離モジュール約 20 個は存在するが、本体は未分割のままで、1 機能の変更に 1.6 万行の読解が必要になっている。

さらに、Rust 側 protocol（`crates/gwt/src/protocol.rs`、serde 由来 JSON）の enum 変種（`status_category` / `lifecycle_stage` / window runtime state 等）を、JS 側は文字列リテラルのハードコードで解釈しており、共有定義・schema 検証層が存在しない。SPEC-2359 US-69 の `NotStarted` → `Starting` rename では、frontend の label / CSS class / legacy alias の追随漏れリスクが実際に顕在化した（drift の前例）。

フロントエンドの自動テストは Playwright E2E（26 spec）のみであり、app.js 内の純ロジック（状態整形・ラベル変換・バッファ処理）に unit test を書ける構造になっていない。本仕様は app.js の段階分割と、protocol enum 契約の単一ソース化を行う。

## 対象外

原典の Out of Scope (v1) をそのまま保持する：

- app.js の全面分割（bootstrap / state / event-dispatch / render の完全分離）は v2 以降。本仕様は生成基盤 + 第 1 弾抽出まで。
- TypeScript 化・bundler 導入・フレームワーク導入は対象外。
- protocol.rs 自体のドメイン別分割（arch-review [H4]）は SPEC-2077 / 別 SPEC で扱う。
- WebSocket メッセージ全体の JSON Schema 検証は対象外（enum 契約の単一ソース化に限定）。

## 用語

- **Root JS module**: `crates/gwt/web/*.js` のうち `index.html` から `<script>` で読み込まれる分離済みモジュール（例: `workspace-kanban-surface.js`）。`embedded_web.rs` が配信する。
- **app.js 本体**: 未分割の 15.9k 行ファイル。グローバル関数と初期化を含む。
- **Protocol enum 契約**: Rust の serde enum（snake_case wire 値）と、それを解釈する JS 側の対応表（label / CSS class / 分岐）の組。
- **単一ソース化**: enum の wire 値一覧を Rust 側から生成し、JS が同じ生成物を参照する状態。手書きの二重定義を排除する。
- **抽出モジュール**: app.js から切り出した、既存 Root JS module と同じ配信・読み込みパターンに従う新規 JS ファイル。

## 振る舞い

### シナリオ 1: enum 契約の生成

Rust 側に protocol enum の wire 値を列挙する生成器があるとき、ビルド（または生成コマンド）を実行すると、JS から参照可能な enum 定義ファイルが生成され、`status_category` / window runtime state 等の wire 値が Rust 定義と一致する。

### シナリオ 2: drift の機械検出

Rust 側で enum 変種を追加・rename したとき、生成物を再生成せずにテストを実行すると、生成物の stale を検出するテストが FAIL し、追随漏れが PR 前に発覚する。

### シナリオ 3: app.js の段階分割（第 1 弾）

app.js から独立性の高い純ロジック群（window runtime state のラベル/クラス変換等）が抽出モジュールへ移動したとき、GUI を起動して既存機能を操作しても挙動は従前と同一で、Playwright 既存 spec が全 pass する。

### シナリオ 4: 抽出モジュールの unit test

抽出した純ロジック モジュールについて Node ベースの unit test を実行すると、DOM や WebSocket に依存せずロジックが検証できる。

## 機能要件

- **FR-001**: Rust 側に protocol enum（最低限 `WorkspaceStatusCategory` / `WorkspaceLifecycleStage` / window runtime state 文字列）の wire 値一覧を JS 定義として出力する生成器を実装しなければならない。生成物は `crates/gwt/web/` 配下の Root JS module として配信する。
- **FR-002**: 生成物が Rust 定義と一致していることを検証する Rust テスト（stale 検出）を追加し、enum 変更時に再生成漏れが CI で FAIL するようにしなければならない。
- **FR-003**: JS 側のハードコードされた enum 対応表（window runtime state の label / CSS class 等）は生成物参照へ置換しなければならない。
- **FR-004**: app.js から独立性の高い純ロジック群を、既存 Root JS module と同じ配信パターン（`embedded_web.rs` 登録 + `index.html` 読み込み）で抽出モジュールへ移動しなければならない（第 1 弾スコープ: window runtime state 変換まわり）。
- **FR-005**: 抽出は挙動変更を伴わない refactor とし、既存 Playwright spec 全 pass を safety net としなければならない。
- **FR-006**: 抽出した純ロジック モジュールには DOM 非依存の unit test を追加しなければならない。

## 受け入れ基準

- **AC-001**: シナリオ 1（enum 契約の生成）の期待結果を満たす。
- **AC-002**: シナリオ 2（drift の機械検出）の期待結果を満たす。
- **AC-003**: シナリオ 3（app.js の段階分割（第 1 弾））の期待結果を満たす。
- **AC-004**: シナリオ 4（抽出モジュールの unit test）の期待結果を満たす。
- **AC-005**: 生成コマンド（または build step）実行後、`crates/gwt/web/` に enum 定義の生成物が存在し、`cargo test -p gwt` の stale 検出テストが GREEN（原典 成功基準）。
- **AC-006**: Rust 側 enum に変種を仮追加すると stale 検出テストが RED になる（手元確認）（原典 成功基準）。
- **AC-007**: `app.js` の行数が第 1 弾抽出後に減少している（15,923 行から純減）（原典 成功基準）。
- **AC-008**: Playwright 既存 spec が全 pass（`crates/gwt/playwright/tests/`）（原典 成功基準）。
- **AC-009**: 抽出モジュールの unit test が GREEN（原典 成功基準）。

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

- フロントエンドプロトコル（`frontend-protocol`、#2012）：WebSocket イベント契約の owner。本仕様の enum 契約はその wire 値の単一ソース化である。
- ワークスペース / Start Work（#2359、未判定）：US-69 の rename が drift の前例として本仕様の背景にある。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #3015 から転記。受け入れシナリオと成功基準へ AC 番号を付番し、v1 完了後も全面分割（v2）を対象外として残したままクローズされた経緯を状態注記に記録した。
