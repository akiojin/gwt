---
id: board-entry-domain-api
title: Board エントリ構築の単一ドメイン API 化 — CLI/GUI 二重実装の解消
area: core
version: 1
revision: 1
status: current
depends_on:
  - coordination-domain
issues:
  - 3046
supersedes_issues:
  - 3046
---

# Board エントリ構築の単一ドメイン API 化 — CLI/GUI 二重実装の解消

> 転記注記：出典は Issue #3046 の本文に格納された SPEC 本体（`artifact:spec`、本文格納型、ステータス completed）。原典に ID 付きの受け入れ基準はないため、受け入れシナリオ 1〜5 を AC-001〜AC-005 へ、成功基準を AC-006〜AC-009 へ対応づけた。FR-001〜FR-008 は原典 ID を保持する。原典に非機能要件の節はないため、非機能要件は「なし」と明記する。原典の plan / tasks 節は転記対象外。本 SPEC は PR #3059 で develop へ配信され、2026-06-20 に Done クローズされた。

## 目的と対象範囲

2026-06-10 の gwt-arch-review（Critical 所見 C2 / Medium 所見 M1）で、Board エントリの構築ロジックが CLI（`crates/gwt/src/cli/board.rs`）と GUI（`crates/gwt/src/app_runtime/board.rs`）に二重実装されていることを確認した。`gwt-core::coordination` には素朴な `BoardEntry::new` + builder しかなく、投稿前の正規化・検証のオーケストレーションが両表面に分散している。

実害として既にドリフトが発生している。GUI は body を trim し空 body を拒否するが、CLI は raw body をそのまま投稿する（空白のみの body が投稿可能）。GUI は topics / owners / targets を GUI ローカル関数 `sanitize_board_list` で整形するが、CLI は未整形のまま渡す。CLI は session 由来の origin（branch / session_id / agent_id）を `session.branch.trim()` 等のフィールド直接参照（カプセル化素通り）で付与するが、この規則は CLI にしか存在しない。parent_id の trim → 空なら None 化も GUI のみである。

これは SPEC-1935（skill-system-and-hooks）で問題化した「複製ドリフト」と同型の構造であり、Board 仕様変更時に片側だけ更新される事故を防ぐため、構築・正規化・検証を gwt-core のドメイン API に一本化する。

## 対象外

原典の Out of Scope (v1) をそのまま保持する：

- audience 解決ポリシー自体の変更（`post_audience_for_gui` / `post_audience_for_session` / broadcast 規則はそのまま）
- Board provider（local / Slack / Teams）の選択・転送ロジック（board-threading-and-providers、#2959 の領域）
- `BoardEntry` / `CoordinationSnapshot` 等の公開型リネーム（M1 は module doc の規約明文化で対応）
- Board の表示・スレッド化・レーン UI

## 用語

- **Board エントリ (BoardEntry)**: Board に投稿される 1 件のメッセージ。author / kind / body / origin / mentions / audience 等を持つ。
- **ドラフト (BoardEntryDraft)**: 投稿前のエントリ入力一式。正規化・検証を経て BoardEntry になる。
- **正規化 (normalize)**: trim、空要素除去、重複排除など、入力を保存可能な形へ整える決定的変換。
- **origin**: エントリを投稿した session の出自情報（branch / session_id / agent_id）。空文字は「無し」として扱う。
- **表面 (surface)**: エントリ投稿の入口。CLI（`gwtd board post`）と GUI（Board ウィンドウ）の 2 つ。

## 振る舞い

gwt の開発者として、Board 投稿のセマンティクス（正規化・検証・origin 付与）を 1 箇所で変更したい。CLI と GUI の挙動が黙って乖離せず、agent / ユーザーがどちらの表面から投稿しても同じ入力が同じ形で Board に保存されるためである。

1. **空 body の拒否（表面間統一）**: `gwtd board post --kind status --body "   "` を実行すると、投稿は保存されずエラー（非 0 exit + 明確なメッセージ）になる。従来 GUI のみだった検証が CLI にも適用される。
2. **リスト整形の統一**: CLI から `--topics " a "` と空要素を含む入力で投稿すると、保存されたエントリの topics は GUI 投稿と同じ整形結果（trim 済み・空要素なし）になる。
3. **origin の空文字除去**: branch が空文字の session 文脈で CLI 投稿すると、保存されたエントリに origin_branch は付与されない（現行挙動の維持。ただし規則の所在が gwt-core に移る）。
4. **二重実装の解消**: CLI / GUI の投稿経路は共通のドラフト API を経由し、`BoardEntry::new` の直接呼び出しと GUI ローカル整形（`sanitize_board_list`）が投稿経路から消える。
5. **回帰なし**: 既存の Board 関連テスト（cli_test の board 系、app_runtime board 系、coordination 系）がすべて通過する。

## 機能要件

- **FR-001**: `gwt-core::coordination` に投稿入力一式を表す `BoardEntryDraft` 型を追加する。author（kind + 表示名）、entry kind、body、title、title_summary、parent_id、topics、owners、target_owners、mentions、audience、origin（branch / session_id / agent_id）を保持できる。
- **FR-002**: `BoardEntryDraft` の finalize は次の正規化・検証を一括適用して `BoardEntry` を返す: body trim + 空なら Err、parent_id trim + 空なら None、topics / owners / target_owners の trim・空要素除去、mentions の `normalize_board_mentions`、audience の `normalize_board_audience`、origin 各フィールドの trim + 空なら不付与。
- **FR-003**: title / title_summary は trim し、空になった場合は不付与とする。
- **FR-004**: CLI（`cli/board.rs` の Post 経路）はドラフト API 経由で投稿する。author 解決（coordination-domain、#1974 の synthetic agent identity 規則）と audience 解決（session scope / broadcast）は CLI 側の責務として残す。
- **FR-005**: GUI（`app_runtime/board.rs` の投稿経路）はドラフト API 経由で投稿する。author（User/"You"）、parent 存在検証、audience 解決（`post_audience_for_gui`）は GUI 側の責務として残し、GUI ローカルの `sanitize_board_list` は FR-002 の共通整形に置き換える。
- **FR-006**: CLI の session フィールド直接参照（`session.branch.trim()` 等）は、Session → origin 変換として 1 箇所に閉じる。
- **FR-007**: `coordination.rs` の module doc に Board / Coordination の命名規約（Board = エントリ・投稿層の語彙、Coordination = スナップショット・集約層の語彙）を明文化する（arch-review M1 対応）。
- **FR-008**: 空 body 拒否のエラーは CLI では非 0 exit + 明確なメッセージとして表面化する。

状態注記（実装時の確定事項、原典 tasks の実装メモより）：受け入れシナリオ 1 の `--kind note` は実在しない kind だったため `--kind status` に機械修正された（2026-06-12）。title/title_summary は従来「非空なら未 trim のまま保存」だったが、FR-003 により trim 済みで保存される（意図的な仕様統一）。CLI のリスト入力（topics/owners/targets）に重複排除が適用されるようになる（GUI と同一規則への統一）。

## 受け入れ基準

- **AC-001**: 受け入れシナリオ 1（空 body の拒否（表面間統一））の期待結果を満たす。
- **AC-002**: 受け入れシナリオ 2（リスト整形の統一）の期待結果を満たす。
- **AC-003**: 受け入れシナリオ 3（origin の空文字除去）の期待結果を満たす。
- **AC-004**: 受け入れシナリオ 4（二重実装の解消）の期待結果を満たす。
- **AC-005**: 受け入れシナリオ 5（回帰なし）の期待結果を満たす。
- **AC-006**: 受け入れシナリオ 1〜5 に対応する自動テストがすべて GREEN（検証方法：`cargo test -p gwt-core coordination` および `cargo test -p gwt --all-features` の board 系）（原典 成功基準）。
- **AC-007**: `BoardEntryDraft` の正規化・検証規則（空 body / trim / リスト整形 / origin 空文字 / mentions / audience）それぞれに対応する gwt-core 単体テストが存在する（原典 成功基準）。
- **AC-008**: `cargo test --workspace --all-features` / `cargo clippy --workspace --all-targets --all-features -- -D warnings` / `cargo fmt --all -- --check` がすべて通過する（原典 成功基準）。
- **AC-009**: CLI / GUI の投稿経路に `BoardEntry::new` 直接呼び出しと `sanitize_board_list` が残っていない（検証方法：grep で確認）（原典 成功基準）。

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

- coordination-domain（#1974）：CLI 投稿の synthetic agent identity 規則の owner。本仕様で位置は移さず維持する。
- その他の参照（front matter の depends_on には入れない）：board-threading-and-providers（#2959、Board provider の選択・転送とスレッド化の隣接領域、非重複）、skill-system-and-hooks（#1935、複製ドリフトの前例）、arch-review レポート 2026-06-10（所見 C2 / M1、Improvement Proposal 2）、PR #3042（CI ゲート全クレート化 — 本仕様の検証はこの拡張ゲートに乗る）。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #3046 から転記。受け入れシナリオ・成功基準へ AC 番号を付番した。
