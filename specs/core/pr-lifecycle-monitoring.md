---
id: pr-lifecycle-monitoring
title: PR ライフサイクル監視 — 作成からマージまでの状態を PM が一元的に把握する
area: core
version: 9
revision: 1
status: current
depends_on: []
issues:
  - 3835
supersedes_issues:
  - 3835
---

# PR ライフサイクル監視 — 作成からマージまでの状態を PM が一元的に把握する

> 転記注記: 原典は Issue #3835（題名「SPEC: 【#3781 後継】PR ライフサイクル監視 — 分類を機械化し、全緑 Draft の Ready 化まで PM が自動で進める」、2026-09-01 起票、本文の最終更新 2026-10-19）の本文格納型 SPEC（spec=本文、tasks=本文、plan=コメント ID 5486519121）。本文には 2026-09-11 の Spec Addendum（オーナー裁定 案 A、AC-12〜AC-17）と、後から追記された「Issue #4141」「Issue #5108」「Issue #5735」の各節（FR-5735、AC-5735-1〜AC-5735-4 を含む。Issue #5735 の起票は 2026-10-18）が含まれ、本転記はその統合状態を転記する。FR-001〜FR-008 と FR-5735 は原典 ID を保持し、原典 AC-1〜AC-17 を AC-001〜AC-017 へ対応づけた。原典 AC-5735-1〜AC-5735-4 は ID を保持する。原典のチェック欄は持ち越さない。現在の原典では AC-1・AC-2・AC-11 がチェック済み、AC-3〜AC-10・AC-12〜AC-17・AC-5735-1〜AC-5735-4 は未チェックである（tasks 側は T-4141-3 と T-5735 系を除きチェック済み）。Issue は completed でクローズ済み（2026-09-21）。原典の「Issue #4141」「Issue #5108」の節は FR／AC の番号を持たない散文であり、振る舞いへ原文で転記した。v3 で Ready 化の条件と成功基準を改訂した。原典に用語（ユビキタス言語）の節と独立した非機能要件の節はないため「なし」と明記する。設計は plan（コメント ID 5486519121）から転記した。

## 目的と対象範囲

Issue #3781 で PR ライフサイクル監視を PM の定型業務にしたが、PM が判断に必要な情報を `pr.list` が返さないため、毎周回 PM が git を手で叩いて補完している。本仕様は不足情報を API 側に持たせ、PM が既存の Draft を Ready に戻せる条件を定める。

現状の欠陥（2026-08-31 実測）。open PR 3 件（#3726 / #3598 / #3593）を PM が棚卸しした際に必要だった手作業は次のとおり。

| 不足情報 | PM が代わりにやったこと |
| --- | --- |
| head branch が返らない | `pr.list` / `pr.view` のどちらにも head ref が無い。#3726 の owner を特定するため、remote の `work/*` を 789 本列挙し、tip commit の subject を PR title と照合して `work/issue-3712` だと突き止めた |
| owner Issue が返らない | `closing_issues` が 3 件とも空。PR 本文の `Closes #N` が無い PR では owner が辿れず、誰を再起動すべきか分からない |
| CONFLICTED の中身が返らない | `mergeable: CONFLICTING` としか分からない。PM が `git merge-tree --write-tree --name-only` を手で実行して衝突ファイルを列挙した（#3593 は 13 ファイル、#3726 は 10 ファイル、#3598 は 4 ファイル） |
| base からの遅れが返らない | #3726 が 265 コミット遅れであることは `git rev-list --count` を叩いて初めて分かった |
| CI summary が誤解を招く | `ci: PENDING` は SKIPPED があるだけで全緑のことがある。個別 state を数えないと判別できない（#3831 が実例） |

この手作業は毎周回発生し、しかも `gh` 系コマンドは PM セッションで hook により禁止されているため、代替経路の発明に時間を取られる。

2026-09-11 の Spec Addendum（オーナー裁定）の根拠となった 2026-09-10 の実測: open PR 25 本（BEHIND 20 / CONFLICTED 4 / IN-PROGRESS 1）、全チェック緑 18 本（BEHIND でないのは #4246 の 1 本のみ）、最長滞留は PR #4144 の 27 時間・50 サイクル無変化、CI 実行中 0 本。「Draft で作って終わり」になり、次の一手を打てる主体が存在しなかった。agent は規約で Ready 化せず、PM は権限未定かつ `update-branch` の手段も無く、オーナーは何が確認待ちかを列挙できない（`deferred_user_verification` 未実装）。

## 対象外

- auto-merge workflow の挙動変更（ラベルを見ない件）は別 owner。
- CI 自体の安定化（flake 対策）は本仕様の範囲外。
- （2026-09-11 追加）マージそのものの自動化は含めない。本仕様は Ready 化までを担当し、実際のマージは `auto-merge.yml` と既存の保護ルールに委ねる。

## 用語

なし（原典に用語の節はない）。

## 振る舞い

- シナリオ 1（マージ停止の維持）: 停止目的で Draft にした PR は、CI とレビューが全て通っても PM が Ready に戻さない。停止解除の明示指示を受けたら、最新の head で条件を再確認してから `pr.ready` を実行する。
- シナリオ 2（conflict の中身が最初から分かる）: CONFLICTED の PR について、`pr.list` が衝突ファイル一覧と base からの遅れコミット数を返す。PM は git を叩かずに「機械的に解けるか / 設計判断が要るか」を判定し、後者はユーザーへ提案する。
- シナリオ 3（owner 不在 PR の担当が分かる）: PR から head branch と owner Issue が返るため、PM は `work/issue-N` から owner を即座に特定し、その Issue を requeue して再起動できる。
- シナリオ 4（誤って生きた作業を閉じない）: PM は PR を close しない。stale / 全面 conflict の PR は分類と根拠を添えてユーザーへ提案し、裁定を待つ。
- 成功基準: PM は open PR の棚卸しに git コマンドを使わず、停止中の Draft を維持する。停止されていない既存の Draft は、条件が揃えば担当 agent の復帰を待たずに Ready 化する。PM は PR を勝手に close しない。
- PR は、検証後に原則 Ready で作成する。マージは各リポジトリの CI と保護規則に委ね、agent は auto-merge を有効にも無効にもしない（`specs/monitor/issue-monitor-autonomous-mode.md` の FR-018）。人が止めるために Draft にした PR は、人が止めるのをやめるまで Draft のままにする。
- 2026-09-11 の裁定にある `deferred` はユーザーの視覚確認を経ていないという記録であり、マージ停止やその解除を示さない。視覚確認の条件は AC-012・AC-013 に従う。
- Issue #4141 の節（既存 PR 状態フィールドの正当性）: StatusContext は state、CheckRun は status/conclusion から共通 CI 判定を行う。SUCCESS / SKIPPED / NEUTRAL は成功、実行中や結果欠落は PENDING、空 rollup は UNKNOWN とし、一覧と詳細の判定を一致させる。SKIPPED 自体ではなく StatusContext の conclusion 欠落が恒久 PENDING の原因である。closing refs が空の場合は branch 由来 owner の GitHub state を一括取得し、PR updatedAt に依存せず一覧 TTL ごとに再確認する。owner 取得は既存 hydration 枠の内数として通常最大 31 call（legacy list fallback 時 32）、TTL 内 0 call を維持し、GraphQL 実 cost/remaining を既存 BudgetLedger で精算する。定常 light read は owner 再確認により 1→2 call となる。個別 CI 件数集計や期待チェック網羅性に基づく Ready 判定はこの修正の対象外。実装対象は `crates/gwt-git/src/pr_status.rs`。
- 2026-09-29 の AC-11 実測証跡（Issue #4529）: <https://github.com/akiojin/gwt/issues/4529#issuecomment-5877867780>。PM が実 PR 3 件を `pr.list` 行のみで triage、補完 git/gh 呼び出し 0 回。原因診断は測定区間外。
- Issue #5108 の節（`pr.checks` の要約と明細の一致）: 既存の CI individual-state 契約を `pr.checks` に適用する。要約は表示する check 明細の同じ snapshot から既存集計で導出し、QUEUED / IN_PROGRESS / PENDING / WAITING / REQUESTED があれば PENDING と未完了件数を返す。未完了行すべての required metadata が既知なら required の未完了件数も表示し、不明な未完了行がある場合は件数を省略して推測しない。GitHub mergeStateStatus を Merge 表示の正本とし、BLOCKED / BEHIND / UNSTABLE を MERGEABLE と表示しない。`gh pr checks` の exit 8 は未完了結果として読み取る。canonical JSON envelope は同じ summary / ci_status / merge_status / check_counts を data に返し、既存 output の text は保持する。受け入れ基準と配送 owner は Issue #5108 の AC-1〜4。本修正は読み取り要約だけを対象とし、PM guidance / Ready 判定 / merge queue / auto-merge / GUI / 共通 CI classifier を変更しない。required membership を知るためだけの追加 GitHub read は行わない。

## 機能要件

- **FR-001**: `pr.list` / `pr.view` が head branch 名を返す。
- **FR-002**: owner Issue を返す。`closing_issues` が空の場合は head branch 名からの導出（`work/issue-N` → #N）を fallback として使い、導出したことを示す。
- **FR-003**: CI 状態は summary だけでなく individual state の集計（SUCCESS / FAILURE / SKIPPED / IN_PROGRESS の件数）を返す。同じ workflow の同じ名前の検査に、より新しい実行があるとき、古い CANCELLED は数えない。一覧・詳細・完了の確かめ・自動の配達の関門で同じ扱いにする。関門は、同じ名前の必須の検査が複数あるとき、1 つでも失敗か未完了なら通さない。
- **FR-004**: `mergeable` が CONFLICTING の PR について、衝突ファイル一覧と base からの遅れコミット数を返す。
- **FR-005**: `lifecycle` の `READY_TO_PROMOTE` は CI とレビュー等の条件を満たした Draft の分類とする。分類だけでマージ停止は解除されない。
- **FR-006**: PM は停止目的の Draft を自動 Ready 化の対象から除外し、停止解除の明示指示を待つ。停止中でない `READY_TO_PROMOTE` の PR は、行が `pr.ready` を示す時（FR-010）に PM が `pr.ready` を実行する。停止目的の Draft は、一度 Draft に戻され、その後に Ready へ戻っていない PR とする（GitHub の PR の履歴で、最後の切り替えが Draft への変更であること）。`pr.list` はその PR を `READY_TO_PROMOTE` にせず、`ready_to_promote_blocker` に `held_as_draft` を返す。まだ読めていないときは `draft_hold_unknown` とし、停止していないとは見なさない。解除は、人が GitHub で Ready にするか、PM にそう頼むことである。最初から Draft で作られた PR でも、本文、コメント、オーナーの言葉に止める意図があれば、PM は同じに扱う。
- **FR-007**: conflict 解消と PR の close は PM の自動処置に含めない。分類と根拠を添えた提案までとし、実行はユーザー裁定後とする。
- **FR-008**: 提案フォーマットを定める。最低限「PR 番号 / owner Issue / 停滞日数 / 衝突ファイル数 / 遅れコミット数 / 推奨」を含める。
- **FR-009**: base が進んだだけの PR（`BEHIND`）は、base の保護規則が最新の base の取り込みを求める時だけ同期する。`pr.list` の行が `required_status_checks_strict: false` か、`leave:` で始まる `default_action` を返す時は、そのままマージに進む。求めているかが分からない時は同期する。担当へのスキルと案内は、`BEHIND` を衝突（`CONFLICTING`、`DIRTY`）と同じ扱いにしない。
- **FR-010**: PM が `pr.ready` を実行できるかは、PR を作った担当の証明で決める。証明は、gwt が管理する課題の枝であること、その課題の担当の Session と作業ツリーが分かること、枝と先端が PR と同じで未提出のソースが無いこと、その先端の検証記録と許可がそろっていることである。`pr.list` と `pr.ready` は同じ判定を使う。証明できない `READY_TO_PROMOTE` の行は、分類を変えずに `default_action_executable` を false にし、`default_action_operation` を持たず、`blocker` に理由の種類、`fallback` に理由と担当側の回復方法を返す。`pr.ready` も同じ文で断り、GitHub を変えない。理由の種類は、確かめられない（`producer_unmanaged_head`、`producer_unknown`、`producer_evidence_missing`）と、確かめて合わない（`producer_mismatch`、`producer_head_mismatch`、`producer_evidence_refused`）を分ける。先端の一致だけでは担当の証明にしない。PM は、行が `pr.ready` を示すまで実行も再試行もしない。レビューの未解決の指摘、見えない文字、隔離した失敗の参照先は、実行の直前に `pr.ready` が GitHub を読んで確かめる。
- **FR-5735**: （Issue #5735: PR inventory freshness）Live inventory uses the current open PR set and excludes rows explicitly marked MERGED/CLOSED. Cached rows lacking a state remain compatible. A budget-throttled snapshot is visibly stale on every row, cannot recommend an executable owner relaunch or PR mutation, and cannot establish that a branch has no open PR. Stale reads do not advance lifecycle history. TTL reuse and existing GitHub budget limits remain unchanged.

## 受け入れ基準

- **AC-001**: `pr.list` / `pr.view` が head branch 名を返す（検証方法：原典 AC-1）。
- **AC-002**: owner Issue を返す。`closing_issues` が空の場合は head branch の `work/issue-N` から導出し、導出元（確定 / 推測）を戻り値で区別できる（検証方法：原典 AC-2）。
- **AC-003**: CI は individual state の集計を返し、SKIPPED のみで summary が PENDING になる状態を全緑と区別できる（検証方法：原典 AC-3）。
- **AC-004**: `mergeable` が CONFLICTING の PR について、衝突ファイル一覧と base からの遅れコミット数を返す（検証方法：原典 AC-4）。
- **AC-005**: 衝突計測は CONFLICTING の PR にのみ実行され、GitHub API リクエストを消費しない（検証方法：原典 AC-5）。
- **AC-006**: `lifecycle` に `READY_TO_PROMOTE`（Draft かつ FAILURE 0 かつ IN_PROGRESS 0 かつ CodeRabbit 完了 かつ unresolved thread 0）が追加される（検証方法：原典 AC-6）。（一部置き換え、2026-12-27 に明記：CodeRabbit のレビューの完了は `READY_TO_PROMOTE` の条件に入れないが、ほかの条件は有効。#7810）
- **AC-007**: 同じ全緑の Draft でも、停止中は PM が `pr.ready` を実行せず、明示解除後は最新の head が AC-006・AC-012 を満たす場合にのみ実行する（検証方法：`pm_guidance.rs` と parity テストで停止中、解除後の成功、解除後のチェック失敗を比較する）。停止中の PR の行は、`default_action_operation` を持たない。Ready にする条件が 1 つでも残る Draft の行も同じである（検証方法：`pr_status.rs` の自動テスト）。
- **AC-008**: PM 契約に PR を close する operation を追加しない（検証方法：原典 AC-8）。（一部置き換え、2026-12-27 に明記：許可を受けて PR を閉じる操作は用意したが、PM が自分の判断で PR を閉じないことは有効。#4249（specs/pm/pm-self-completion-operations.md AC-019）、FR-007）
- **AC-009**: 提案フォーマット（PR 番号 / owner Issue / 停滞日数 / 衝突ファイル数 / 遅れコミット数 / 推奨）が定義され parity テストで固定される（検証方法：原典 AC-9）。
- **AC-010**: `pr.list` の毎周回リクエスト数が本修正の前後で増えていない（検証方法：原典 AC-10）。
- **AC-011**: 実データの open PR 棚卸しで、PM が git コマンドを一切実行せずに分類できる（検証方法：原典 AC-11）。
- **AC-012**: Ready 化の機械的な必要条件を `READY_TO_PROMOTE` の定義に統合する。全条件が機械的に判定可能であること: 個別チェックに FAILURE 0 / queued・in_progress 0 / `mergeable == MERGEABLE`（BEHIND でない）/ unresolved review thread 0 / PR 本文に `Agent Visual Check: pass` または `n/a (no UI surface)`（検証方法：原典 AC-12）。
- **AC-013**: `User Verification Result: deferred (autonomous execution)` の PR も、停止中でなく、AC-006・AC-012 を満たせば Ready 化できる。`deferred` 単独を Ready 化の拒否理由にしない。ただし `Agent Visual Check: fail(...)` の PR は Ready 化しない（UI 変更が未検証のため）（検証方法：原典 AC-13）。
- **AC-014**: `pr.list` が `deferred_user_verification` を返す。現状は返らず、`include: ["body"]` を渡しても body すら返らない（2026-09-11 実測）。オーナーが「いま何が視覚確認待ちか」を列挙できること（検証方法：原典 AC-14）。
- **AC-015**: `pr.update_branch`（または同等）を PM surface から実行できる。BEHIND は AC-12 の阻害要因であり、解消手段が無ければ AC-7 は永久に発動しない。衝突がある場合は拒否して CONFLICTED を返す（検証方法：原典 AC-15）。
- **AC-016**: `update-branch` は直列化する。1 本マージすると open PR 全部が BEHIND に戻るため、`READY_TO_PROMOTE` に最も近い 1 本から順に処理し、fan-out しない（検証方法：原典 AC-16）。
- **AC-017**: `default_action_executable` は、実際に呼び出せる operation が存在する場合にのみ true を返す。2026-09-10 時点では `update-branch` に対して true を返すが、該当 operation は存在しない（検証方法：原典 AC-17）。
- **AC-018**: 担当へのスキル（`gwt-manage-pr`）と生成する案内（`gwt-coordination`）が、`BEHIND` の同期を FR-009 の条件の時だけに指示し、条件の無い base の取り込みを指示しない。求めている時と分からない時は、`BEHIND` を止まっている状態として扱い、同期へ進める。スキルの例のコマンドは、`gwtd` が実際に返す形の応答からこの行き先を選び、衝突を（`BEHIND` と同時でも）push だけに進めず、失敗の応答の時と、PR の状態、開いている PR の競合の値、base に無いコミットの数のどれかを読めない時は、push も PR の作成もせずに止まる。終わった PR の競合の値では行き先を決めない。開いている PR が無い時は、base に無いコミットがあれば作成へ、無ければ作業なしとする（検証方法：`managed_assets_contract_test` の `a_behind_pr_is_synchronized_only_when_the_base_requires_it` と `the_pr_routing_snippets_read_the_response_gwtd_prints`）。
- **AC-019**: 管理対象外の枝（先端は検証済みのコミットと同じ）、担当が分からない課題の枝、先端が違う枝、先端が読めない行、検証記録が合わない PR の `READY_TO_PROMOTE` の行は、`pr.ready` を示さず、FR-010 の `blocker` と `fallback` を返す。`pr.ready` を実行しても同じ文で断られ、Ready 化もコメントも 0 件である。担当、枝、先端、検証記録がそろった PR の行は `pr.ready` を示し、実行すると Ready になる（検証方法：`cli/pr/mod.rs` の `the_listed_promotion_and_the_pm_ready_gate_agree_on_the_producer` と `registered_pm_readies_a_draft_using_the_producing_sessions_evidence`、PM の案内は `contract_promotes_ready_to_promote_drafts_without_asking`）。
- **AC-5735-1**: Refresh replaces the old set, removes merged/closed PRs, and includes newly opened PRs.（検証方法：原典 AC-5735-1）
- **AC-5735-2**: Throttled cache rows expose stale provenance and a non-executable recovery action; lifecycle history is unchanged.（検証方法：原典 AC-5735-2）
- **AC-5735-3**: Stale inventory reports unlanded branch stocktake as unknown rather than false has_open_pr or zero branches; fresh/cache-within-TTL stocktake remains available.（検証方法：原典 AC-5735-3）
- **AC-5735-4**: Existing TTL zero-call and hydration/budget tests pass; verified source is included by origin/develop.（検証方法：原典 AC-5735-4）

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

なし。原典の「依存」の節: Issue #4141 — `ci_status` が SKIPPED を PENDING に数える。これを直さないと AC-12 の「FAILURE 0 / 実行中 0」判定が集計から導けない。本仕様の前提条件。Issue #4248 — 集計と権威ある行の不一致（同系統）。原典の「吸収する既存 Issue」の節: Issue #3540（PR 作成後の delivery 監視が無主化する）— FR-005 / FR-006 が bounded polling 到達後の引き取り手を定める。

## 設計

原典 plan（コメント ID 5486519121）から転記する。

- 方針: もっともシンプルな解として、新しい監視ループを作らず、既に PM が毎周回呼んでいる `pr.list` の戻り値を厚くするだけにする。PM 側の手作業（git 直叩き）は、すべて「返ってこない情報を自分で取りに行く」ことが原因なので、返せば消える。採用理由: 呼び出し回数を増やさず、PM 契約の変更も 1 箇所で済むため。
- 取得層（`crates/gwt/src/cli/pr/`）: 既存の PR 取得に head branch と individual check state を追加する。GitHub API から 1 回で取れるため追加リクエストは発生させない。
- 導出層: owner Issue を `closing_issues` → head branch の `work/issue-N` パターンの順で解決する。導出元を戻り値に含め、推測であることを呼び出し側が区別できるようにする。
- 衝突計測層: `mergeable == CONFLICTING` のときだけ `git merge-tree --write-tree --name-only` 相当を実行し、衝突ファイル一覧と `rev-list --count` の遅れ数を返す。CONFLICTING でない PR には実行しない（コスト対策）。plan は `crates/gwt-core` に置くとしていたが、実装は `crates/gwt-git/src/merge_conflict.rs` に置いた（原典 tasks の 2026-09-19 実装メモ。PR 状態の計測であり `pr_status.rs` と同じ crate に置く方が依存が素直なため）。
- 分類層: `lifecycle` に `READY_TO_PROMOTE` を追加する。判定は「Draft かつ FAILURE 0 かつ IN_PROGRESS 0 かつ CodeRabbit 完了 かつ unresolved thread 0」。
- 契約層（`crates/gwt-skills/src/pm_guidance.rs`）: 分類とは別に FR-006 の停止・解除を確認してから `pr.ready` を実行する。close / conflict 解消の提案フォーマットを記載する。
- GraphQL 予算への配慮: `pr.list` は PM が毎周回呼ぶため、リクエスト数を増やさないことを設計制約とする。individual check state と head branch は既存クエリのフィールド追加で取れる。衝突計測はローカル git のみで行い、API を消費しない。Issue #3821 が扱う GraphQL 予算枯渇と衝突しないことを確認する。
- 権限の境界（FR-007 の構造的保証）: PM が close できてしまう経路を作らないため、`pr.close` 相当を PM 契約に追加しない。提案は Board / 会話への出力に留め、実行 operation を持たせない。
- リスク: 衝突計測のコスト（大きなリポジトリで `merge-tree` が遅い可能性がある。CONFLICTING の PR にのみ実行し、件数は通常 1 桁なので許容範囲と判断する。計測が閾値を超えた場合はファイル一覧を省略して件数のみ返す）。owner 導出の誤り（branch 名からの導出は推測であり、branch 名が規約から外れた PR では誤る。導出元を戻り値に含めることで、PM が推測と確定を区別できるようにする）。
- 2026-09-11 Plan Addendum（PM の Ready 権限、オーナー裁定 A）: 既存の「取得層 / 導出層 / 衝突計測層」に手を入れず、判定層と実行層を 1 つずつ足す。判定層は `READY_TO_PROMOTE` の述語に AC-12 の条件を統合する。入力は個別チェックの state・mergeable・unresolved thread・PR 本文の Agent Visual Check 行のみで、すべて `pr.list` / `pr.checks` の戻り値で足りる。実行層は `pr.update_branch` を追加し、BEHIND を解消できるようにする。GitHub の Update branch 相当で、衝突時は実行せず CONFLICTED を返す。新しい監視ループを作らない方針は維持する。
- 実装順（Plan Addendum）: Issue #4141（`ci_status` の SKIPPED 誤算入）を先に直す。AC-12 の「FAILURE 0 / 実行中 0」を集計から導くため、集計が正しくないと判定層が書けない。
- 直列化の置き場所（Plan Addendum）: AC-16 の直列化は PM 側の定型業務（`pm_guidance.rs`）に置く。operation 自体は 1 本ずつ実行するだけにし、「次にどれを update するか」の選択を guidance が持つ。理由: 1 本マージするたびに全 PR が BEHIND に戻るため、選択はその時点の状態に依存し、operation 側に固定できない。
- 自動実行でも Ready PR Gate を満たしてから Ready で作成する。マージは既存の保護ルールと `auto-merge.yml` に委ねる。
- Issue #5735 の計画: prevent stale PR inventories from producing false PM actions while preserving budget-aware cache reuse. Use explicit stale degradation because it preserves the zero-call TTL and refusal contract. Add state filtering to the existing light query without extra calls. Skip stale history/branch classification, expose unknown branch stocktake in JSON, and retain fresh recovery. Preserve public `parse_pr_inventory_json_with` behavior for consumers that classify MERGED PRs; filter terminal rows only at the actual live inventory `parse_inventory_rows` and `cache.items` boundaries.

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #3835 から転記（#8148 第10弾）。Addendum（2026-09-11）と FR-5735 追補（2026-09-07）を含む統合状態を転記。
- v2 r1（2026-12-08、#8149）：機能要件・受け入れ基準ほかを原典（Issue #3835 の本文、設計は plan のコメント 5486519121）から転記し直した。v1 の文面は、番号は原典と同じだが内容が原典と異なっていた（FR-001〜FR-008 と FR-5735 の 9 件すべて、AC は AC-015 を除く 20 件、および目的・対象外・用語・振る舞い・依存仕様。転記注記の plan コメント ID と FR-5735 追補の日付も原典と合っていなかった）。
- v3 r1（2026-12-17）：akiojin 名義の PR 作成時に auto-merge を有効化し、停止目的の Draft は明示解除まで自動 Ready 化から除外する（FR-005・FR-006、AC-007・AC-012・AC-013）。
- v4 r1（2026-12-25、#3835）：意味変更。FR-003 に、取り消された古い検査と、同じ名前の検査が複数あるときの扱いを加えた。場所ごとに扱いが違い、置き換えられた古い実行だけで CI の失敗と見ていたためである。
- v5 r1（2026-12-26、#3835）：意味変更。PR の作成時に agent が auto-merge を有効化する決まりを外した。マージを各リポジトリの CI と保護規則に委ねる決まり（issue-monitor-autonomous-mode の FR-018）と逆だったためである。
- v6 r1（2026-12-27、#3835）：意味変更。FR-006・AC-007 に、停止目的の Draft の見分け方と、`pr.list` の返し方を書いた。実装には見分ける手段が無く、人がマージを止めるために Draft へ戻した PR も、検査が通ると PM が Ready にしていた。条件が残る Draft の既定の動きが `pr.ready` だった所も直した。
- v6 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 2 件に、廃止または置き換えの印を付けた（AC-006、AC-008）。
- v7 r1（2027-01-02、#9971）：意味追加。base が進んだだけの PR を同期する条件を定めた（FR-009、AC-018）。`pr.list` と PM の案内は Issue #5169 でこの扱いになっていたが、担当へのスキルは条件を見ずに取り込みを指示していた。直近 25 本の PR の base 同期 38 回のうち、衝突があったのは 5 回だった（Issue #5170 の記録）。
- v8 r1（2027-01-02、#9971）：意味追加。スキルの例のコマンドが、実際の応答から行き先を選ぶことを加えた（AC-018）。例は `pr.current` の JSON 全体を平文として読んでいて、同期が要る PR も衝突した PR も push だけに進めていた（PR #9981 の独立レビュー）。衝突と `BEHIND` が同時の時、`gwtd` の表示は `BEHIND` だけで、衝突を隠していた。取り込み済みの PR の後の新しいコミットを作業なしと答え、コミットが無いのに作成へ進む例も、スキルの定めに合わせた。
- v9 r1（2027-01-02、#9983）：意味追加。PM が `pr.ready` を実行できるかを、担当の証明で決めることにした（FR-010、AC-019、FR-006）。`pr.list` は CI とレビューだけを見て `pr.ready` を勧め、`pr.ready` は担当を証明できず断っていたので、見回りのたびに同じ操作が勧められていた（PR #9865、#9862、#9860）。
