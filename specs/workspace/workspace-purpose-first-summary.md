---
id: workspace-purpose-first-summary
title: Work サマリーを PR タイトルから目的優先で表示する
area: workspace
version: 1
revision: 1
status: current
depends_on: []
issues:
  - 3075
supersedes_issues:
  - 3075
---

# Work サマリーを PR タイトルから目的優先で表示する

> 転記注記：出典は Issue #3075 の本文に格納された SPEC 本体（`artifact:spec`、本文格納型、ステータス completed。2026-06-17 Follow-up 3 件を含む）。原典に ID 付きの受け入れ基準はないため、ユーザーストーリー 1〜4 の受け入れを AC-001〜AC-004 へ、成功基準を AC-005〜AC-008 へ対応づけた。FR-001〜FR-006 は原典 ID を保持する。原典に非機能要件の節はないため、非機能要件は「なし」と明記する。原典の plan / tasks 節は転記対象外。本 SPEC は PR #3082・#3086 で配信され、2026-06-17 に Done クローズされた。as-built の purpose 解決優先順と 2026-07-28 の継承メモは差異注記として記録し、本文は原文どおり転記した。

## 目的と対象範囲

gwt の Work 表示サマリー（`summary` / `detail_summary`）は現在、「現在の実装状態」を優先して組み立てられている。特に、実装・レビュー・検証が進んだ Work では先頭に「実装完了・全テスト通過・レビュー準備完了」のような状態文が来て、Work そのものの目的が見えなくなる。さらに、サマリー更新ロジックは直近の `ProgressEvent` に寄りやすく、ブランチ名やブランチの tip コミット件名がそのまま表示されるケースがあり、同じ Work を見ても「これは何のための作業なのか」が伝わらない。

本変更の目的は、Work サマリーを「目的優先」に組み替え、各 Work が何を達成するために存在するのかを一目で示すことである。主情報源として PR タイトルを優先し、Work が PR を持たない場合も Issue 由来の目的をフォールバックとして使う。状態・進捗・検証結果は目的の下位に置き、目的が欠落する Work は branch 名や tip コミットにフォールバックする。

2026-06-17 Follow-up（同日、owner 指示）で、Board の Work 行と Start Work タブの Work リストのタイトルにも同じ目的優先ルールが適用された（タイトルの主文は Board body の1行目→PR タイトル→Issue タイトル→tip コミット件名の優先順）。同日さらに、進捗ログ（progress_summary）の表示形式として「これまで何をしていたか」の累積詳細が追加された。

## 対象外

原典の Out of Scope (v1) をそのまま保持する：

- Work に PR が存在しない／未解決の場合の PR 作成や PR メタデータ同期。
- 進捗イベントの発行・保存そのもの（本仕様は表示組み立てのみを変更する）。
- 状態（LifecycleStage / StatusCategory）の意味論の変更。

## 用語

- **purpose**: Work が何を達成するために存在するかを表す 1 行の目的文。PR タイトルが主情報源。
- **summary**: Work リスト・詳細に表示される 1 行サマリー。
- **detail_summary**: Work 詳細に表示される詳細サマリー。
- **progress_summary**: 「これまで何をしていたか」の累積詳細（2026-06-17 Follow-up）。最新の進捗イベントから導出される。
- **Board body summary**: Board エントリ本文由来のサマリー。progress_summary の正本ではなく、進捗ログが無い場合のフォールバック。

## 振る舞い

gwt を使う開発者として、各 Work が何のために存在するのかをリスト表示で即座に把握したい。状態文やブランチ名ではなく目的を先頭で読めることで、複数 Work の優先順位付けとレビュー対象の選択が速くなる。

1. **US-1 目的優先サマリー（P1）**: Given PR タイトルを持つ Work、When Work リスト／詳細が表示される、Then サマリー先頭は PR タイトル由来の目的文になり、状態文は目的の後に付随する。
2. **US-2 目的欠落時のフォールバック（P1）**: Given PR タイトルを持たない Work、When 表示される、Then Issue 由来の目的、なければ branch 名／tip コミット件名の順でフォールバックし、空欄にはならない。
3. **US-3 進捗の扱い（P2）**: Given 進捗イベントを持つ Work、When 表示される、Then 進捗は目的の下位（detail_summary 側）に置かれ、目的を上書きしない。
4. **US-4 タイトルへの同ルール適用（P2、2026-06-17 Follow-up）**: Given Board の Work 行／Start Work タブの Work リスト、When タイトルが表示される、Then Board body の1行目→PR タイトル→Issue タイトル→tip コミット件名の優先順でタイトルが決まる。

## 機能要件

- **FR-001**: Work サマリー（summary / detail_summary）の組み立ては purpose 優先とし、解決順序は PR タイトル → Issue 由来の目的 → branch 名／tip コミット件名とする。解決はバックグラウンドで非同期に行い、解決済み purpose はキャッシュして表示をブロックしない。
- **FR-002**: 状態・進捗・検証結果は purpose の下位に置き、purpose が存在する Work のサマリー先頭を状態文で置き換えてはならない。
- **FR-003**: 進捗由来の情報は detail_summary 側に配置し、summary の purpose を上書きしない。
- **FR-004**（2026-06-17 Follow-up）: Board の Work 行と Start Work タブの Work リストのタイトルは、Board body の1行目 → PR タイトル → Issue タイトル → tip コミット件名の優先順で決定する。
- **FR-005**（2026-06-17 Follow-up）: progress_summary は「これまで何をしていたか」の累積詳細を正本とし、最新の進捗イベントから導出する。Board body 由来の summary で progress_summary を上書きしてはならない（Board body summary は進捗ログが無い場合のフォールバックに留める）。
- **FR-006**（2026-06-17 Follow-up）: 本仕様の目的優先契約（FR-001〜FR-006）は Work 表示の正本であり、後続の表示再編 SPEC は本仕様を明示的に継承しなければならない（2026-07-28 継承メモ。下記の差異注記を参照）。

差異注記（as-built の解決優先順、原典 tasks の Delivery Status と PR #3082 / #3086 による）：配信時点の purpose 解決優先順は PR title → title-summary → **AI 磨き（polish）** → tip commit subject → branch である。原典 FR-001 の列挙（PR タイトル → Issue 由来 → branch／tip コミット）との差異は、Issue 由来が title-summary として具体化され、その後に AI 磨きの段が挿入された点にある。機能契約（目的優先・状態文の後置・フォールバックで空欄にしない）は維持されている。

差異注記（2026-07-28 継承メモ）：#3214 の Execution サーフェス再編（FR-037）が Board のタイトル表示を変更する場合、本仕様の FR-001 / FR-006 と 2026-06-17 Follow-up の契約（タイトル優先順・progress_summary の正本性）を明示的に引き継ぐ必要がある。監査時点の corpus 内で、この契約の唯一の正本は本仕様である。

## 受け入れ基準

- **AC-001**: ユーザーストーリー 1（US-1 目的優先サマリー）の受け入れを満たす。
- **AC-002**: ユーザーストーリー 2（US-2 目的欠落時のフォールバック）の受け入れを満たす。
- **AC-003**: ユーザーストーリー 3（US-3 進捗の扱い）の受け入れを満たす。
- **AC-004**: ユーザーストーリー 4（US-4 タイトルへの同ルール適用、2026-06-17 Follow-up）の受け入れを満たす。
- **AC-005**: PR タイトルを持つ Work のサマリー先頭が目的文になることを示す自動テストが GREEN（原典 成功基準）。
- **AC-006**: PR タイトルを持たない Work のフォールバック順序を示す自動テストが GREEN（原典 成功基準）。
- **AC-007**: 進捗イベントが summary の purpose を上書きしないことを示す自動テストが GREEN（原典 成功基準）。
- **AC-008**: `cargo test --workspace --all-features` / `cargo clippy --workspace --all-targets --all-features -- -D warnings` / `cargo fmt --all -- --check` が通過する（原典 成功基準）。

## 非機能要件

なし（原典に非機能要件の節はない。バックグラウンド解決とキャッシュの契約は FR-001 に含まれる）。

## 依存仕様

なし。その他の参照（front matter の depends_on には入れない）：#2359 Workspace / Start Work（未判定。Start Work タブの利用元）、workspace-projection-split（#3063、summary フィールドの保持元）、#3214 Execution サーフェス再編（未転記。FR-037 が本仕様の契約を引き継ぐ）。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #3075 から転記。ユーザーストーリーの受け入れ・成功基準へ AC 番号を付番した。
