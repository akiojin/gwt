---
id: pm-pane-self-delivery-guard
title: PM pane の自己宛配信ガード — PM と実装 agent の区別・自己裁定の拒否・陳腐化 escalation の再配信停止
area: pm
version: 1
revision: 1
status: current
depends_on: []
issues:
  - 4274
supersedes_issues:
  - 4274
---

# PM pane の自己宛配信ガード — PM と実装 agent の区別・自己裁定の拒否・陳腐化 escalation の再配信停止

> 転記注記: 原典は Issue #4274 の本文格納型 SPEC（spec=本文、plan=コメント ID 5642780284）。FR-001〜FR-008 は原典 ID を保持し、原典 AC-1〜AC-9 を AC-001〜AC-009 へ対応づけた（原典 AC の並びは AC-9 が AC-8 より前に記載されているが、本転記では番号順に並べた。原典のチェック欄は持ち越さない）。原典の成功基準は設計節へ要約転記した。原典に独立した非機能要件の節はないため「なし」と明記する。状態注記: Issue は完了クローズし、PR #4289 で develop へ配信済み。

## 目的と対象範囲

PM pane・PM delivery・自動起票エスカレーションの 3 つの surface は、PM pane を実装 agent pane と区別していない。その結果、PM が自分自身を配信先・エスカレーション先・観測対象として扱える状態になっている（実測: `pm.message.send` で principal と target が同一セッションのまま verified になった記録、PM 自身の `workspace.ensure` 拒否が自動起票されて PM 窓の題名になる記録）。本仕様は、自己宛配信の拒否、配信由来の区別可能な提示、PM 由来拒否の自動起票除外、pane の役割の機械可読化、主題セッションが置き換わった escalation の再配信停止を定める。

## 対象外

- `pm.message.send` の喪失と `unverified` 契約（#3897 が所有）
- `workspace.ensure` 拒否そのものの根本原因（#3441 / #4029 が所有）
- `--help` への operation 列挙（#4061 が所有）
- PM pane の再起動・復旧導線

## 用語

- **PM pane**: 常駐 PM agent が動作する Agent window。実装は行わず、裁定・起票・観測を担う。
- **実装 agent pane**: Issue Monitor が claim/slot 経路で起動した Agent window。
- **PM delivery**: `pm.message.send` による PM 専用の pane 入力投入。PM の特権であり、durable receipt に記録される。
- **自動起票エスカレーション**: operation 拒否を検知した gwt が Board へ自動投稿する仕組み（Issue #3655 AC-2）。本文は「PM 側での代行、または設定・ツール側の修正が必要です」と PM へ宛てて書かれる。

## 振る舞い

- シナリオ 1（PM が自分に裁定を送ってしまう）: PM が `pane.list` を読み、拒否バナーを題名に持つ窓を「停止した実装 agent」と判断して `pm.message.send` で裁定を送る。その窓が PM 自身だった場合、現在は成功する。受け入れ: 自セッションを宛先とする `pm.message.send` は拒否され、receipt に `refused` と理由が残る。
- シナリオ 2（戻ってきた自分の文章がユーザー発言に見える）: 投入された文章は PM のプロンプトに user prompt として現れ、オーナーの指示と自分が書いた裁定を区別する手掛かりが本文中に無い。受け入れ: PM delivery 由来の入力は、PM 自身にもオーナー発言と区別できる形で提示される。
- シナリオ 2b（陳腐化した escalation が繰り返し PM のプロンプトに現れる）: 主題セッションが既に置き換えられている escalation が、異なる切り出し位置で繰り返し PM のプロンプトに現れる。受け入れ: 主題セッションが置き換わった escalation は再配信対象から外れる。
- シナリオ 3（PM 窓が実装 agent として棚卸しに並ぶ）: PM 自身の `workspace.ensure` 失敗が自動起票され、その本文が PM 窓の題名になり、PM が自分自身に「PM が代行せよ」と依頼する形になる。受け入れ: PM pane で起きた operation 拒否は PM 宛エスカレーションとして自動起票されない。`pane.list` は PM pane をその役割込みで提示する。

## 機能要件

- **FR-001**: `pm.message.send` は、`target_session_id` が呼び出し元の `principal_session_id` と一致する場合に拒否する。拒否は receipt に残す。
- **FR-002**: `pm.message.send` は、宛先 window が PM pane である場合に拒否する。セッション id が一致しない場合（PM 再起動後など）も役割で判定する。
- **FR-003**: 拒否は `refused` として返し、`reason` に自己宛である旨と対象 window id を含める。silent no-op にしない。
- **FR-004**: PM delivery によって投入された入力は、受信側の文脈でオーナー発言と区別可能な形で提示される。
- **FR-005**: 自動起票エスカレーション（#3655 AC-2）は、PM pane 自身で発生した operation 拒否を対象から除外する。
- **FR-006**: `pane.list` の各行は、その pane が PM pane か実装 agent pane かを機械可読に返す。
- **FR-007**: 既存の durable receipt 形式は維持し、`refused` 記録を追加できる形で拡張する。
- **FR-008**: escalation は、その主題であるセッションが superseded / 終端になった時点で再配信対象から外れる。未解決のまま無期限に PM pane へ再投入されない。

## 受け入れ基準

- **AC-001**: `pm.message.send` で `target_session_id == principal_session_id` の場合、operation は `refused` を返し、pane へ入力を投入しない（検証方法：原典 AC-1）。
- **AC-002**: 宛先 window が PM pane の場合、セッション id が一致しなくても `refused` を返す（検証方法：原典 AC-2）。
- **AC-003**: 拒否時の receipt に `status: refused` と、自己宛である旨・対象 window id を含む `reason` が記録される（検証方法：原典 AC-3）。
- **AC-004**: 実装 agent pane 宛の `pm.message.send` は従来どおり成功する（回帰させない）（検証方法：原典 AC-4）。
- **AC-005**: PM delivery 由来の入力は、受信側でオーナー発言と区別できる形で提示される（検証方法：原典 AC-5）。
- **AC-006**: PM pane で発生した operation 拒否は Board へ自動起票されない。実装 agent pane の自動起票は従来どおり動作する（検証方法：原典 AC-6）。
- **AC-007**: `pane.list` の各行が pane の役割（PM / 実装 agent）を機械可読に返す（検証方法：原典 AC-7）。
- **AC-008**: 上記を固定する回帰テストが追加され、`cargo test -p gwt-core -p gwt --all-features` と `cargo clippy --all-targets --all-features -- -D warnings` が PASS する（検証方法：原典 AC-8）。
- **AC-009**: 主題セッションが superseded / 終端になった escalation は再配信されない。PM pane へ同一 escalation が繰り返し投入されないことを回帰テストで固定する（検証方法：原典 AC-9）。

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

なし。関連する既存 Issue: #3655（自動起票エスカレーションの owner）、#3897（PM delivery の喪失と unverified 契約）、#3441 / #4029（本件の発端となった workspace.ensure 閉路）。一次証跡は `project-state/pm-delivery-receipts.jsonl`。

## 設計

原典の成功基準: `cargo test -p gwt-core -p gwt --all-features` と `cargo clippy --all-targets --all-features -- -D warnings`。自己宛 `pm.message.send` が `refused` を返す回帰テスト、PM pane 由来の operation 拒否で Board 自動起票が発生しないことを検証するテスト、`pane.list` の役割フィールドを検証するテストが PASS すること。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #4274 から転記（#8148 第11弾）。
