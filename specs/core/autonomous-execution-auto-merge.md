---
id: autonomous-execution-auto-merge
title: 自動実行を CI 通過による自動マージまで完結させる — 配信の最終ゲートを自動テストへ移す
area: core
version: 3
revision: 2
status: current
depends_on: []
issues:
  - 4326
  - 8149
supersedes_issues:
  - 4326
  - 4327
  - 4217
---

# 自動実行を CI 通過による自動マージまで完結させる — 配信の最終ゲートを自動テストへ移す

> 転記注記: 原典は Issue #4326 の本文格納型 SPEC（spec=本文、plan=コメント ID 5664415242、tasks=コメント ID 6395543916）。基底（2026-09-14）に 2026-10-23 の再オープン追加要件（FR-D1〜FR-D6・AC-D1〜AC-D6）を含む統合状態を転記する。FR-001〜FR-006 と FR-D1〜FR-D6 は原典 ID を保持し、原典 AC-1〜AC-8 を AC-001〜AC-008 へ、AC-D1〜AC-D6 を AC-009〜AC-014 へ対応づけた（原典のチェック欄は持ち越さない）。原典の成功基準は設計節へ要約転記した。原典に独立した非機能要件の節はないため「なし」と明記する。状態注記: Issue は完了クローズ。再オープン追加要件は PR #6323 で配信済み。
>
> 束ね注記（#4327）: Issue #4327 は、PM が `issue.spec.create` を二重に実行して生じた重複であり、spec section が空で内容を持たない。PM コメント（2026-09-14、コメント ID 5664404005）が「重複のため close します。正本は Issue #4326 です」と明示して not planned でクローズされた。理由は不採用ではなく重複であるため、独立ファイルは作らず本仕様へ束ねた。なお #4327 のタイトルにあった `pr.merge` の新設は、オーナー裁定「そもそも自動マージが有効になっていれば良いだけ。CI でテストが通れば自動的にマージされれば良い」を受けて撤回済みであり、本仕様でも対象外である。

## 目的と対象範囲

`auto-merge.yml` は既に「CI が通ったら自動マージする」を実装している（`gh pr merge --auto --merge`、`--auto` は GitHub が必須チェックの通過を待ってマージする指定）。つまり仕組みは揃っており、唯一の障害は自動実行の PR が Draft のまま置かれることである。Draft のままになる理由は AGENTS.md の規定（「自動化するのは PR 作成までで、マージ判断はオーナーに残す」「`deferred (autonomous execution)` の PR は Ready にしない」）と、`pr.ready` がそれを強制するコードにある。

オーナー裁定（2026-09-14、複数回）: 「自動実行ではマージまで自動で終わらせて欲しい。中途半端にされても面倒」「すでに PR が出ている時点で視覚確認は不要」「そもそも自動マージが有効になっていれば良いだけ。CI でテストが通れば自動的にマージされれば良い」「そのテストをしっかりと作成すれば良い」。

設計の転換点: 現行規定は「人間の目視を配信の最終ゲートにする」。本仕様は「自動テストを配信の最終ゲートにする」へ移す。GUI 変更の品質は、agent 自身が実行する headed E2E（実 Chromium、dark / light 両テーマ、console / page error ゼロ）で担保する。これは既に `Agent Visual Check` として AGENTS.md に規定され、実行もされている。その結果を信頼して配信することが変更点である。

## 対象外

- `auto-merge.yml` そのものの変更（既に要件を満たしている）
- `pr.merge` operation の新設（自動マージで足りるため不要。#4327 の同名提案もオーナー裁定で撤回済み）
- CodeRabbit レビューゲートの変更
- 手動起動の配信範囲の自動拡大（人間の確認を必須にしない変更は下記の追加要件 FR-D4 が上書きする）

## 用語

- **自動実行（autonomous execution）**: `launch_route: autonomous` で起動された実行。Issue Monitor 経由の起動が該当する。
- **deferred (autonomous execution)**: 旧規定で自動実行の PR 本文に記録された `User Verification Result` の値。この値を理由に PR は Draft に留め置かれた。
- **headed E2E**: agent 自身が実 Chromium で実行する E2E。dark / light 両テーマ、console / page error ゼロを条件とする。

## 振る舞い

- シナリオ 1（自動実行がマージまで到達する）: Issue Monitor が Issue を起動する。agent が実装し、`gwt-verify --mode pre-pr` が PASS、GUI 変更があれば agent 自身の headed E2E も PASS する。agent は Ready で PR を作成する。CI が緑になり `auto-merge.yml` がマージする。オーナーの操作は発生しない。
- シナリオ 2（既存の `deferred` PR が解放される）: 2026-09-14 時点で `deferred (autonomous execution)` を持つ open PR が 3 件（PR #4287 / PR #4218 / PR #4190、いずれも 28 時間滞留）。移行処理により Ready 化され、CI 緑でマージされる。
- シナリオ 3（テストが落ちれば止まる）: `gwt-verify --mode pre-pr` の FAIL、agent の headed E2E の FAIL、CI の FAILURE は従来どおり配信を止める。止める根拠がテスト結果になるだけで、ゲートは弱まらない。
- シナリオ 4（手動起動）: `launch_route: manual` の扱いは FR-D4（2026-10-23 追加要件）が基底の AC-007 を上書きする。追加シナリオは FR-D1〜FR-D6 と AC-009〜AC-014 を参照。

## 機能要件

- **FR-001**: `launch_route: autonomous` の実行では、agent は Ready PR を作成する。`User Verification Result` に `deferred (autonomous execution)` を書かない。UI surface があれば `Agent Visual Check: pass` を必須、無ければ `n/a`。
- **FR-002**: `pr.ready` / `pr.create` から `deferred (autonomous execution)` による拒否を撤去する。
- **FR-003**: 既存の `deferred` PR を Ready 化できる移行経路を提供する。
- **FR-004**: AGENTS.md と `crates/gwt-skills/src/coordination_guidance.rs` の「自動化するのは PR 作成まで」「マージ判断はオーナーに残す」を「自動実行は CI 通過による自動マージまで完結する」へ置き換える。canonical source は 1 箇所。
- **FR-005**: 自動実行が停止してよい条件を列挙する。`gwt-verify --mode pre-pr` の FAIL、agent の headed E2E の FAIL、CI の FAILURE、既知 blocker、Ready PR Gate の他条件。オーナーの視覚確認の不在は停止理由にしない。
- **FR-006**: GUI 変更を含む自動実行では headed E2E の実行と PASS を必須とし、未実行のまま Ready にできないことを検証する。テストが唯一のゲートになる以上、そのテストの実行を省略できてはならない。
- **FR-D1**: （2026-10-23 再オープン追加）JSONの `draft:true` または argv `--draft` による PR 作成を、Draft 禁止と非 Draft での回復方法を説明して拒否する。正常な非 Draft 作成は維持する。
- **FR-D2**: `pr.draft` を JSON envelope、argv、help、operation catalog、skill 文書の利用可能操作から削除する。`pr.ready` は既存 Draft の回復に残す。
- **FR-D3**: direct-write hook は `gh pr create --draft` / `gh pr ready --undo` を Draft 禁止として拒否し、削除済み `pr.draft` へ誘導しない。
- **FR-D4**: UI 変更を含む manual / autonomous の双方で、人間の確認の不在のみを PR 作成・Ready の拒否理由にしない。`User Verification Result` は任意の記録欄で、オーナーが明示的に確認を要求した時のみ workflow 上必須にする。自動テスト・fresh 証跡・UI の実測 headed Chromium dark/light PASS・Agent Visual Check・CI/レビュー保護は維持する。agent の確認を人間の confirmed と偽らない。本要件は旧 AC-007 の一律な manual confirmed 必須を上書きする。
- **FR-D5**: 登録済み PM が既存 Draft を検出した時、当該 PR の正確な head/owner/worktree に結びつく fresh で完全な検証証跡を使って `pr.ready` を実行できる。証跡の session が PM 本人と異なることだけでは拒否しない。通常 agent や別 head の証跡には権限を広げない。
- **FR-D6**: Draft-first を要求する回復案内を撤去し、未検証作業はローカルで修復・検証してから非 Draft を作成する。AGENTS.md と配信 skill/generated guidance を Draft 禁止に揃える。
- **FR-007**: 起動経路を実行側が確実に判別できる。判定を環境変数（`GWT_AUTONOMOUS_EXECUTION` / `GWT_CONTINUE_WORK_READY_TOKEN`）の有無に依存させず、起動経路を実行記録に持たせる（元 Issue #4217 の FR-002）。
- **FR-008**: 視覚検証が省かれた PR は、その事実が PR 本文と実行記録に明示される。「確認した」と偽らない（元 Issue #4217 の FR-003。原典の「`confirmed` とも `n/a` とも区別できる第 3 の値」の部分は、FR-001 と食い違うため収録していない）。
- **FR-009**: プロジェクトを停止したら、そのプロジェクトの未完の自動マージ（CI の通過を待って自動でマージされる状態の PR）も即時に止まる。停止の後に CI が通っても、その PR はマージされない。PR、ブランチ、変更は消さない。（オーナー裁定 2026-12-13、裁定38）
- **FR-010**: 自動マージだけを止める専用の操作や画面は設けない。自律実行の全体のオンとオフは、プロジェクトの開始と停止だけが決める（specs/monitor/issue-monitor-autonomous-mode.md FR-084、#7007 項目142）。2026-12-10 01:46 のオーナー裁定「既定はオン」が決めたのは既定の値だけである。（専用の画面を作らないことはオーナー裁定 2026-12-13、裁定38。全体のオンとオフとの優先関係は、設計者議論の結論を採用した裁定33）
- **FR-011**: 自動実行では、見た目や検証を確かめる人がいないこと、またはそのために PR を作れないことだけを理由にした `execution.blocked` を断る。データの削除の可否など、人にしか決められないことの確認を待つ場合は受け付ける。担当自身の `Agent Visual Check` の結果は断る理由にしないが、同じ文章にあるほかの確認待ちを見逃す理由にもしない（元 Issue #4217 の AC-6）。

現行の実装がプロジェクトの停止で自動マージを止めるかは、この改版では確かめていない。

### 未決事項

1. 停止で止めた自動マージを、プロジェクトの再開で自動で戻すか、PM または利用者の操作で戻すか。
2. 止める対象に、gwt が起動した実行のほかの経路で作られた PR（利用者が自分で作り、自動マージを付けたもの）を含めるか。

## 受け入れ基準

- **AC-001**: `launch_route: autonomous` の実行が Ready PR を作成し、`deferred (autonomous execution)` を記録しない（検証方法：原典 AC-1）。
- **AC-002**: `pr.ready` が `deferred (autonomous execution)` を理由に拒否しない（検証方法：原典 AC-2）。
- **AC-003**: 既存の `deferred` PR を Ready 化できる移行経路がある（検証方法：原典 AC-3）。
- **AC-004**: AGENTS.md と `coordination_guidance.rs` が「自動実行は CI 通過による自動マージまで完結する」に統一され、生成される SKILL.md に反映される（検証方法：原典 AC-4）。
- **AC-005**: 自動実行が停止してよい条件が列挙され、オーナーの視覚確認の不在がその中に含まれない（検証方法：原典 AC-5）。
- **AC-006**: GUI 変更を含む自動実行で、headed E2E が未実行または FAIL のとき Ready にできないことを回帰テストで固定する（検証方法：原典 AC-6）。
- **AC-007**: `launch_route: manual` では従来どおり `confirmed` を要求することを回帰テストで固定する（検証方法：原典 AC-7。ただし本基準は FR-D4 により上書きされている）。（廃止、2026-12-27 に明記：手で始めた実行でも、人の確認が無いことだけを理由に PR の作成や Ready を断らない。FR-D4）
- **AC-008**: `cargo test -p gwt-core -p gwt --all-features` と `cargo clippy --all-targets --all-features -- -D warnings` が通る（検証方法：原典 AC-8）。（一部置き換え、2026-12-27 に明記：develop 向けの PR の検査では、`cargo test` の代わりに全体のテストを含む coverage を動かし、Clippy も CI の検査で確かめるが、どちらも通ることは有効。specs/ci/pr-ci-throughput.md FR-023）
- **AC-009**: `pr.create` の `draft:true` および argv `--draft` は理由付きで拒否され、通常作成は非 Draft になる（検証方法：原典 AC-D1）。
- **AC-010**: `pr.draft` は JSON/argv/help/skill の利用可能操作から消え、`pr.ready` は残る（検証方法：原典 AC-D2）。
- **AC-011**: `gh pr create --draft` / `gh pr ready --undo` は hook で Draft 禁止として拒否される（検証方法：原典 AC-D3）。
- **AC-012**: 人間の UI 確認が無いことだけでは Draft 化・配信拒否をせず、任意の `User Verification Result` と独立した自動/実測 headed UI ゲートを維持する。オーナー明示要求時の確認 workflow は残る（検証方法：原典 AC-D4）。
- **AC-013**: PM は正確な対象 PR の fresh 証跡で既存 Draft を Ready にでき、別 session 所有だけで拒否されない。不正・stale・別 head 証跡は拒否する（検証方法：原典 AC-D5）。
- **AC-014**: AC-009〜AC-013 の回帰テストが PASS し、AGENTS.md/skill/generated guidance の Draft 関連記述が禁止へ統一される（検証方法：原典 AC-D6）。
- **AC-015**: 起動経路を実行記録から判別できる。環境変数の有無に依存させない（検証方法：元 Issue #4217 の AC-2）。
- **AC-016**: 視覚検証を省いた事実が PR 本文と実行記録に明示される。「確認した」と偽らない（検証方法：元 Issue #4217 の AC-3。第 3 の値の部分は収録していない）。
- **AC-017**: 自動マージが有効で CI の通過を待っている PR があるプロジェクトを停止し、その後に CI を通しても、PR は開いたままマージされない。PR・ブランチ・変更は残る（検証方法：隔離したリポジトリでの試験、または GitHub の応答を模した自動テスト）。（FR-009）
- **AC-018**: 画面に、自動マージだけを止める操作が無い（検証方法：画面の確認）。（FR-010）
- **AC-019**: 自動実行で、見た目や PR のためのユーザー確認待ちを理由にした `execution.blocked` は断られ、データ削除の可否のユーザー確認待ちは記録される。`Agent Visual Check` を含む文でも同じ結果になる（検証方法：断る判定の自動テスト）。（FR-011）

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

なし。関連する既存 Issue: #4001（自動実行時の視覚確認の扱いを定めた 2026-09-06 のオーナー裁定。本仕様が上書きする）、#4217（`launch_route` による起動経路判定）、PR #4287 / PR #4218 / PR #4190（本仕様着地時に解放される既存の `deferred` PR）。

## 設計

原典の成功基準: `cargo test -p gwt-core -p gwt --all-features` が通ること。`cargo clippy --all-targets --all-features -- -D warnings` が通ること。自動実行を 1 件走らせ、オーナーの操作なしに Ready PR 作成 → CI 緑 → マージまで到達すること。既存の `deferred` PR 3 件が Ready 化され、CI 緑でマージされること。headed E2E を実行していない GUI 変更が Ready にできないことを確認すること。追加成功基準（2026-10-23）: 既存の PR parser/JSON/hook/Ready/CI-delivery の関連 Rust テスト、gwt-skills と実生成物 contract、strict Clippy・fmt・文書 lint を実行して PASS すること。UI ゲートの保持は既存 headed 証跡 fixture で検証し、不要な新規 GUI 実装を行わない。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #4326 から転記（#8148 第11弾）。2026-10-23 再オープン追加要件（FR-D1〜FR-D6・AC-009〜AC-014）を含む統合状態を転記し、重複 Issue #4327 を束ねた。
- v1 r2（2026-12-08、#8149）：Issue #4217（launch_route と視覚検証ゲート）を束ね、起動経路の記録と判別（元 FR-002）、視覚検証を省いた事実の明示（元 FR-003 の一部）を FR-007・FR-008、AC-015・AC-016 として追記した（MIGRATION の再判定「統合、追記対象あり」）。元 FR-001（Draft PR で settle）と元 FR-004（deferred の PR は Ready にならない）は、FR-001・FR-002・FR-D1〜FR-D6 で廃止済みのため収録していない。未整理：元 FR-005／AC-5（deferred の PR を一覧できる）は、現行の `pr.list` の `deferred_user_verification` が自動実行の値では false を返すことと向きが合わないため、採否の判断が出るまで収録していない。
- v3 r1（2026-12-25、#4217）：自動実行が人の確認待ちで止まることを断る範囲を FR-011・AC-019 に書いた。人にしか決められないことの確認待ちは断らない。
- v2 r1（2026-12-24、#8149）：オーナー裁定38（2026-12-13）を FR-009・FR-010、AC-017・AC-018 に入れた。全体のオンとオフの優先関係（裁定33 の G-1）を FR-010 に書き、裁定の文面から決まらない 2 点を未決事項に置いた。
- v3 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 2 件に、廃止または置き換えの印を付けた（AC-007、AC-008）。
