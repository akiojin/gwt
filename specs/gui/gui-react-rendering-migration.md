---
id: gui-react-rendering-migration
title: "GUI の描画層を React に移す — Issue #5016 の状態モデルを React で描画し、全 UI 面を宣言的コンポーネントへ段階移行する"
area: gui
version: 1
revision: 6
status: current
depends_on: []
issues:
  - 6943
supersedes_issues:
  - 6943
---

## 目的と対象範囲

### 背景

オーナー裁定（2026-11-09、逐語）:「Reactで進めて」

直前の質問「工数を無視して、Reactの導入はありかなしか？」に対し、PM は「あり」を推奨した。
Issue #5016 の Out of Scope は「UI フレームワークを入れる場合は別 Issue でオーナーの裁定を取る」と定めており、本 SPEC がその別 Issue である。

現状（2026-11-09、`crates/gwt/web/`）:

```
素の ES modules 76 ファイル、package.json なし、ビルド工程なし
Rust 側が include_str! で HTML / JS / CSS を実行ファイルへ埋め込む
Issue #5016 で単一の状態モデル（ストア・購読・面の描画関数）を導入済み（AC-1〜AC-12）
描画関数は面ごとに命令的に DOM を組む形のまま
```

React を採る理由:

- Issue #5016 が自前で作った「状態モデルから面を描く」仕組みは、React の state → render そのものである。描画関数を宣言的コンポーネントにすると、同じ状態を読む面どうしの食い違いが構造として起きなくなる。
- Kanban（Issue #4499）、タブ／分割（Issue #4777）、モバイル（Issue #6476）で部品を共有できる。既製のデザインシステム（例: meta/astryx、React 19 + StyleX、MIT）を採れる土台にもなる。
- 実装エージェントが最も正確に書ける UI 方式であり、宣言的なので回帰が減る。

### 2026-11-10 追補: Issue #7007（GUI タスク中心再設計）との分担（オーナー指示、PM 裁定）

オーナーは GUI の分かりにくさを問題視し、Issue #7007 に「タスク中心（タスクを作る→進み具合を見る→判断する→記録を見る。タスクは #3431 の request-task）への組み替え」をまとめた。#7007 は React 移行と同時に進めるのが最も安いとしている。二重作業を避けるため、次のとおり分担する。

- 本 SPEC は引き続き描画層の置き換え（ビルド工程・React 基盤・段階移行の仕組み・xterm 保全・性能）を受け持つ。Out of Scope（状態モデル設計変更・デザインシステム採否）は変えない。Astryx 採否はこの追補では決めない。
- #7007 が作り直す面（Works 上部の指標ダッシュボード、ステータスバー、タブタイトル、通知一覧、エラー表示）は、現行の見た目を React へ 1 対 1 で移植しない。移行順の plan では、これらの面を「#7007 の新しい面として React で新規に作る」扱いにし、旧面は新しい面が出来た時点で許可リストから外す。
- UI 文言は英語が正である（#7007 言語前提）。移行で文言を足す場合も英語で書く。

## 対象外

- デザインシステム（meta/astryx 等）の採用可否。React 移行後に別 Issue でオーナー裁定を取る。
- 状態モデル（ストア・購読・push の取り込み）の設計変更。Issue #5016 の成果をそのまま使い、本 SPEC は描画層だけを置き換える。
- WebSocket のイベント契約（wire）の変更。
- モバイル（Issue #6476）の画面実装。部品の共有は可能にするが、モバイル面そのものは Issue #6476 が扱う。
- Rust バックエンドの GUI crate 化（Tauri 等への移行）。

## 用語

- **状態モデル**: Issue #5016 で導入した単一ストア。push イベントはまずここを更新する。
- **React 面**: React コンポーネントとして描画される UI 面。状態モデルを `useSyncExternalStore` 相当の購読で読む。
- **未移行面**: 従来の命令的描画のまま残っている面。
- **島（island）**: 未移行面の中に React 面を差し込むためのマウント点。
- **命令的ホスト**: React の管理外で DOM を直接持つ部品（xterm 端末ペイン、Canvas 等）を React から ref 経由で扱うための薄い境界。
- **フロントエンド成果物**: ビルド工程が生成し、Rust の実行ファイルに埋め込まれる JS / CSS。

## 振る舞い

### ユーザーシナリオと受け入れシナリオ

1. 利用者は gwt を起動し、React に移行済みの面と未移行の面が混在した状態でも、すべての面を従来どおり操作できる。
2. 利用者がエージェント窓を複数開いたまま push が高頻度で届いても、端末の入力・表示の遅延が移行前より悪化しない。
3. 開発者（実装エージェント）は新しい UI 面を React コンポーネントとして追加でき、状態モデルを経由しない DOM 直書きは CI で拒否される。
4. 利用者はネットワークに接続していなくても gwt の GUI を使える（実行時に外部から JS を取得しない）。
5. 開発者は Node を入れた環境で、Rust のビルドと同じ手順でフロントエンド成果物を再現でき、CI は成果物がソースと一致しないことを検出する。

## 機能要件

- FR-001: React（19 系の安定版）を GUI の描画層として導入し、Issue #5016 の状態モデルを唯一の入力として描画する。
- FR-002: フロントエンドのビルド工程を導入する。依存はロックファイルで固定し、同じ入力から同じ成果物が生成される。埋め込む成果物はリポジトリに入れ（Rust だけを組み立てる人は Node を要しない）、ソース1ファイルにつき1つの読める塊として、パスの順に並べる。塊の中身はそのソースだけで決まる。
- FR-003: フロントエンド成果物は Rust の実行ファイルに埋め込まれ、実行時に外部ネットワークから JS / CSS を取得しない。
- FR-004: 未移行面と React 面が共存できる島の仕組みを提供し、面ごとに段階移行できる。
- FR-005: xterm 端末ペインなど React 管理外の部品は命令的ホストとして包み、React の再描画で端末の状態（スクロールバック、選択、フォーカス、入力）が失われない。
- FR-006: 全 UI 面を React 面へ移行する。移行対象と順序を plan に列挙する。
- FR-007: 状態モデルを経由しない DOM 直書きを新規に追加できないことを、Issue #5016 AC-12 の lint を React 前提に更新して保証する。
- FR-008: 既存のテスト基盤（node テスト、Playwright の headed E2E、埋め込み Web テスト）を React 面でも動かし、CI の必須ゲートとして維持する。
- FR-009: 依存パッケージのライセンスと既知の脆弱性を CI で検査する。
- FR-010: 開発者向けドキュメントに、React 面の書き方・状態モデルの購読方法・命令的ホストの使い方を記載する。

## 受け入れ基準

### 成功基準

- 全 UI 面が React 面になり、未移行面の許可リストが空になる。
- 移行前後で、端末入力から表示までの遅延と、高頻度 push 時の CPU 使用量が悪化しない（同じ測り方で比較）。
- 同じ状態を読む 2 つの面が食い違う不具合が、移行後の面で再発しない。

### 受け入れ基準

- AC-1: React 19 系の安定版で描画される面が少なくとも 1 つあり、その面は Issue #5016 の状態モデルだけを入力にしている（push ペイロードを直接読まない）。
- AC-2: クリーンな checkout から、ロックファイル固定の依存でフロントエンド成果物を生成でき、2 回生成した成果物がバイト一致する。CI はソースと埋め込み成果物の不一致を検出して落ちる。別々のソースを変えた2つの枝は、成果物でもぶつからずに合わさり、合わさった成果物は作り直した成果物とバイト一致する。
- AC-3: 起動した gwt の GUI が、外部ネットワークへの JS / CSS 取得を 1 件も行わない（オフラインで全面が描画される）。macOS / Windows / Linux の配布物すべてで成り立つ。
- AC-4: 未移行面と React 面が同時に存在する状態で、全面の既存 E2E が通る（段階移行の各 Phase で未移行面が壊れない）。
- AC-5: React の再描画が起きても、xterm 端末ペインのスクロールバック・選択範囲・フォーカス・入力中の文字が失われない（headed E2E で実測）。
- AC-6: 移行前の基準と同じ測り方で、端末入力から表示までの遅延と、高頻度 push 時の GUI の CPU 使用量が悪化していない。比較結果を記録する。測り方、基準の版、判定の値は `docs/perf/issue-6943/README.md` に従う。
- AC-7: 全 UI 面が React 面に移行し、未移行面の許可リストが空になる。
- AC-8: 状態モデルを経由しない DOM 直書き（React 外での `appendChild` / `innerHTML` 等を含む）を新規に追加した変更は CI で落ちる。
- AC-9: 依存パッケージのライセンス検査と脆弱性検査が CI の必須ゲートとして動き、許可しないライセンスや既知の重大な脆弱性があれば落ちる。
- AC-10: 開発者向けドキュメントに React 面の追加手順・状態モデルの購読・命令的ホストの使い方が記載されている。
- AC-11: dark / light 両テーマで、移行した各面の headed E2E が通る。
- AC-12: `cargo fmt` / `cargo clippy --all-targets --all-features -- -D warnings` / `cargo test -p gwt --all-features` とフロントエンドの全テストがワークスペース全体で通る。
- AC-UX1: 移行順の plan に、#7007 が作り直す面とその扱い（1 対 1 移植しない）が列挙され、最初の React 面の候補に #7007 の Home（判断待ち件数を最上部に出す面）が含まれている。

## 非機能要件

なし

## 依存仕様

- Issue #5016（SPEC: フロントエンドに共有状態モデルとプル形式の描画を入れる）— Out of Scope で本 SPEC を別 Issue と定めた親。本仕様は Issue #5016 の状態モデルを唯一の入力とするが、#5016 の仕様ファイルは本移行バッチの対象外（本文がコメント格納のため）のため、フロントマターの depends_on には入れていない。
- Issue #4777（エージェント窓のタブ／分割化）
- Issue #4499（Issues の Kanban 化）
- Issue #6476（モバイルから安全に gwt を操作する）
- `crates/gwt/web/`、`crates/gwt/src/embedded_web_tests.rs`、`crates/gwt/playwright/tests/`
- <https://github.com/meta/astryx>（参考: React 19 + StyleX のデザインシステム）

### 影響範囲（2026-11-09 PM 調査、origin/develop 2af1efd1c2 時点）

未完の UI 作業を React 版として作り直す／付け替える Issue（各 Issue の該当項目は本 SPEC の土台（AC-2・AC-3・AC-8・AC-9）着地後に React 面として実装する）:

- Issue #5016: UI-T1〜T5、T-9c〜9f（状態モデル側の AC-14・15・18 は vanilla のまま継続）
- Issue #4777: AC-41・51〜61・66〜77・83〜88、WR-1〜4（作業中の PR #6611 は競合を解いて先に着地させる）
- Issue #3431: AC-UTASK-011〜014（PM の Tasks 画面）
- Issue #3340: STOP/INTR 表示と停止窓への入力再開の UI（T-100〜110、T-201〜219）
- Issue #2970: AC-034〜041（Usage の週次別表示）
- Issue #6476: PC とモバイルの共有 UI（部品共有の対象）
- Issue #6211、#3922、#3200（US-49）、#5333、#6929、#6932 / #6627、#6730（xterm は命令的ホスト）、#3355

検証・CI・埋め込み・性能の仕組みが変わる Issue: #3143、#5390、#5561、#5379、#3820（AC-6 の比較基準）、#5170（CI 所要）、#5082（npm ビルドが Heavy 扱いで直列化）。

変更が必要な基盤（本 SPEC の土台で扱う）:

- `crates/gwt/src/embedded_web.rs`（ファイル単位の include_str! マニフェスト）
- `.github/workflows/release.yml` / `build.yml`（Node なし、5 ターゲット＋MSI＋macOS）、`coverage.yml` の Node 20 と test/lint の Node 22 の不一致
- `crates/gwt/src/cli/verify_derivation.rs`（.tsx/.jsx 未対応、package.json / lockfile が other 扱い、frontend 変更で node テストとビルドが走らない）
- `crates/gwt/src/cli/pr/mod.rs`（headed E2E の必須判定）
- `scripts/check-pull-render.mjs`、`crates/gwt/web/__tests__/unused-code.test.mjs`（acorn・*.js のみ、JSX 非対応）
- `crates/gwt/src/embedded_web_tests.rs`（ソース文字列の contains 検査 672 件）と `__tests__` 107 ファイル中 78 ファイルのソース readFileSync 依存
- `scripts/check-frontend-bundle.sh`、`scripts/run-frontend-unit-tests.sh`、`scripts/run-node-tests-with-linkedom.sh`
- `crates/gwt/playwright/tests/_helpers/embedded-frontend.ts`（40 spec が web を生で配信）、Playwright 1.49.1 固定
- `scripts/check-release-flow.sh`、`scripts/test_release_assets.cjs`、`main.rs` と `protocol.rs` の bootstrap 経路前提
- `crates/gwt/src/web_protocol_enums.rs`（protocol-enums.js 生成）、`crates/gwt/web/vendor/`（xterm・highlight）、`deny.toml`（Cargo のみ）
- browser-check スキルの手順

## 変更履歴

- v1 r1（2026-12-03）：Issue #6943 から移行（初版）。移行対象は本文の spec artifact のみで、tasks artifact は移行していない。
- v1 r5（2026-12-25）：AC-6 の測り方、基準の版、判定の値を `docs/perf/issue-6943/README.md` に置き、AC-6 から指した。
- v1 r6（2026-12-26）：成果物をソース1ファイルごとの塊にした（FR-002、AC-2）。全体を縮めた1つの塊では、別々の画面を変えた枝が毎回ぶつかり、検査と写真のやり直しが続いていたため。
