---
id: post-restart-session-authority
title: 再起動後に Session の正規割当が失われ、workspace の更新が権威なしで拒否される
area: core
version: 1
revision: 1
status: current
depends_on:
- workspace-persistence
issues:
- 4940
supersedes_issues:
- 4940
---

# 再起動後に Session の正規割当が失われ、workspace の更新が権威なしで拒否される

> 転記注記: 原典は Issue #4940 の本文格納型 SPEC（spec=本文、plan=コメント ID 5955459540）。原典は FR を持たず、症状・PM 裁定（2026-10-03）・AC-1〜AC-7 で構成されるため、転記時に FR-001〜FR-006 を付番した（MIGRATION.md の付番対応表に記録。内容・確定状態は変えない）。原典 AC-1〜AC-7 を AC-001〜AC-007 へ対応づけた（原典のチェック欄は持ち越さない。原典では全件チェック済み）。本文末尾の tasks 成果物は転記対象外。状態注記: Issue は完了クローズ（第 1 巡は PR #4949、AC-6／AC-7 の巡は PR #5307 で配送）。AC-3 は前提の実測が誤りだったため 2026-10-03 に #4944 へ移管された（本ファイルでは移管先を明記して残す）。AC-5 は 2026-10-03 に PM 裁定で改訂された現行形を転記する。

## 目的と対象範囲

gwt を再起動したあと、生きている Session に対する workspace の更新（`workspace.ensure` → `workspace.update` → `build.verify`）が `Session assignment authority is ambiguous` で拒否される。再起動のたびに PM の作業が止まるため、再起動後も正規割当（canonical assignment）が保持され、更新経路が権威なしで拒否されないことを定める。

## 対象外

- readiness の障壁そのもの（#4944 が owner。本仕様の AC-3 はそこへ移管された）
- 汚染された projection の修復手順そのもの（症状の一部として記録するが、修復の契約は本仕様の範囲外）
- #2359（workspace-persistence / Start Work。未判定として別途扱う）

## 用語

- **canonical assignment**: Session と Work の正規の割当。`workspace.ensure`／`workspace.update` の権威の根拠になる
- **汚染（corrupted）**: projection の状態が壊れ、割当が失われた状態

## 振る舞い

症状（原典の記録）:

```text
再起動後、Session に対する workspace.ensure → workspace.update → build.verify が
"Session assignment authority is ambiguous" で拒否される
status は当該 Session を active と返し holder も生存しているのに、verify は通らない
汚染修復が、稼働中の別 Work の canonical assignment まで消してしまうことがある
```

- 再起動後も、生きている Session の canonical assignment は保持され、ensure → update → verify が権威なしで拒否されずに通る。
- 汚染修復や projection の再構築は、稼働中の別 Work の canonical assignment を削除しない。
- 権威が成立しない場合の拒否文は、PM が実際に実行できる操作を名指しする。
- 再起動直後に複数の窓を同時に launch しても、各窓の update／build が 5 分以内に通る。readiness の期限を超えた launch は、原因が Monitor 行と `errors.list` に残る。

## 機能要件

- **FR-001**: 再起動後も生きている Session の canonical assignment を保持し、ensure → update → verify が権威なしで拒否されずに通る（元は ID なし、転記時に付番。原典 AC-1 の規範内容）。
- **FR-002**: status が active／holder 生存を返す Session については、verify／update の権威が同時に成立する（2 つの面が矛盾する答えを返さない）（元は ID なし、転記時に付番。原典 AC-2 の規範内容）。
- **FR-003**: 汚染修復・projection の再構築は、稼働中の別 Work の canonical assignment を削除しない。修正の対象範囲は core の projection 層における割当の保持とする（`projection.rs`／`persistence.rs`／`agent_project_state.rs`）（元は ID なし、転記時に付番。原典の PM 裁定 2026-10-03 と AC-4 の規範内容）。
- **FR-004**: 権威が成立しない場合の拒否文は、PM が実際に実行できる操作を名指しする。新しい操作は追加しない（既存の救済は `workspace.work_prune`）（元は ID なし、転記時に付番。原典 AC-5 の改訂後の規範内容）。
- **FR-005**: 再起動直後に複数の窓を同時に launch しても、PM の介入なしに各窓の update／build が 5 分以内に通る（元は ID なし、転記時に付番。原典 AC-6 の規範内容。2026-10-08 の 3 回目の再発で追加）。
- **FR-006**: readiness の期限を超えて起動できない窓は、その原因を Monitor 行と `errors.list` に記録する（元は ID なし、転記時に付番。原典 AC-7 の規範内容。2026-10-08 追加）。

## 受け入れ基準

- **AC-001**: 再起動後も、生きている Session に対する ensure → update → verify が、権威なしで拒否されずに通る（検証方法：原典 AC-1）。
- **AC-002**: status が active／holder 生存を返す Session については、verify／update の権威が同時に成立する（検証方法：原典 AC-2）。
- **AC-003**: 未解決の外部コミットがある Work でも、readiness の障壁が PM の介入なしに解けること。本基準は前提の実測が誤りだったため本仕様から外れ、#4944 が owner になった（移管の経緯: 「未解決の外部コミット」とされたものは約 65 秒で解消する in-flight 状態であり（`project_transport.rs:1293`）、恒常的な障壁ではなかった）（検証方法：原典 AC-3 の移管記録）。
- **AC-004**: 汚染修復や projection の再構築が、稼働中の別 Work の canonical assignment を削除しない（検証方法：原典 AC-4）。
- **AC-005**: 権威が成立しない場合の拒否文が、PM が実際に実行できる操作を名指しする。新しい操作は追加しない（検証方法：原典 AC-5。2026-10-03 PM 裁定で改訂。既存の救済操作は `workspace.work_prune`）。
- **AC-006**: 再起動直後に複数の窓を同時に launch しても、PM の介入なしに各窓の update／build が 5 分以内に通る（検証方法：原典 AC-6。2026-10-08 の 3 回目の再発で追加）。
- **AC-007**: readiness の期限を超えて起動できない窓は、その原因が Monitor 行と `errors.list` に記録される（検証方法：原典 AC-7。2026-10-08 追加）。

## 非機能要件

なし（原典に独立した非機能要件の節はない。AC-006 の 5 分は受け入れ基準側の数値）。

## 依存仕様

- workspace-persistence（#3214。workspace の永続化と Start Work の契約）

関連 Issue: #4904／#4852（同系統の再発記録）、#4944（AC-3 の移管先。readiness の障壁の owner）。

## 設計

原典の PM 裁定（2026-10-03）: 修正の対象範囲は core の projection 層（`projection.rs`／`persistence.rs`／`agent_project_state.rs`）における割当の保持に限る。配送: 第 1 巡は PR #4949、AC-6／AC-7 の巡は PR #5307（2026-10-12 マージ）。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #4940 から転記（#8148 第13弾）。転記時に FR-001〜FR-006 を付番。AC-3 の #4944 への移管と AC-5 の改訂は原典の記録どおりに残した。
