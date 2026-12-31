---
id: pr-management
title: PR 管理（PR ステータス表示とライフサイクル）
area: git
version: 7
revision: 1
status: current
depends_on: []
issues:
  - 1649
supersedes_issues:
  - 1649
---

# PR 管理（PR ステータス表示とライフサイクル）

> 転記注記：出典は Issue #1649 のコメント側に格納された spec artifact（`doc:spec.md`、コメント ID 4083133499）。原典のタイトルは「gwt-spec: PR 管理」で、MergeDialog、ReviewDialog、PR ステータス表示、チェックスイート監視を包含すると述べるが、要件として定義されている実体は、Issue #1607 で本 SPEC へ統合された PR ステータス表示の意味分離（`mergeUiState` の `checking` と `blocked` の分離）である。FR-001〜FR-004 は原典 ID を保持し、原典 NFR-001・NFR-002 は NF-001・NF-002 へ対応づけた。受け入れ基準は、シナリオ S1〜S4 を AC-001〜AC-004 へ、成功基準 SC-001〜SC-003 を AC-005〜AC-007 へ対応づけた。acceptance checklist（コメント側 artifact）4 件は SC-001〜SC-003 および NF-002 の検証と重なるため独立の AC とせず、この対応をここに記録する（原典のチェック欄は持ち越さない）。data-model（コメント ID 4083134720）は設計節へ転記した。plan／tasks／research／quickstart は転記対象外とし、出典に残す。意味分離の実装は #1607 で完了した（commit 9345d1f6、Rust／Svelte の回帰テストつき）。
>
> 差異注記：原典 FR-003 が UI 反映範囲として挙げる `PrStatusSection` および Sidebar／Worktree 系の Svelte コンポーネントは、現行製品にはその形では存在しない（対象フロントエンドは現行に無い）。バックエンドの合成規則（`compute_merge_ui_state`）自体の現行の消費者と意味分離の存続は、段0のコード照合で確認する。内容は原文どおり転記し、この食い違いを注記するに留める。
>
> 本仕様は #1644（Local Git Backend Domain）・#1643（GitHub 統合）から PR create／update／status／review lifecycle の所有者として参照される位置づけである。PR の監視面は pr-lifecycle-monitoring（#3835）が別に持つ。

## 目的と対象範囲

MergeDialog、ReviewDialog、PR ステータス表示、チェックスイート監視を包含する PR 管理機能を定める。操作フローは Assistant が Agent に指示する形式である。本仕様の核は、PR の `Blocked` 表示が「必須 CI 実行中」と「実際のブロック状態」を区別できないという Issue #1607 の指摘を受け、既存の `mergeUiState` 契約を維持したまま `checking` と `blocked` の意味を明確に分離することである。

責務境界は次のとおり。

- PR create／update／status／review lifecycle は本仕様の責務
- local branch／worktree inventory や local Git backend semantics は #1644 が正本
- GitHub discovery／version history 全般は #1643 と連携する

## 対象外

- local branch／worktree inventory と local Git backend の意味論（#1644 の範囲）
- GitHub Issue／Spec の discovery／search と version history の導線（#1643 の範囲）

## 用語

- **mergeUiState**：PR のマージ可能性を UI に表示するための合成状態。値集合は `merged`／`closed`／`checking`／`blocked`／`conflicting`／`mergeable`。
- **checking**：mergeability 未確定、retry 中、必須 checks 実行中を表す状態。
- **blocked**：実際のマージ阻害状態のみを表す状態。
- **mergeStateStatus**：GitHub が返す PR のマージ状態ステータス（`BLOCKED` 等）。

## 振る舞い

### S1: PR ステータス表示の意味分離（P0）

PR に必須 checks が設定されている状態で、必須 checks が `queued` または `in_progress` のときに PR 管理画面を開くと、主状態は `Checking merge status...` と表示され、`Blocked` にはならない。

### S2: 実ブロック状態の表示（P0）

PR で必須 checks が失敗している、または review が `CHANGES_REQUESTED` であるときに PR 管理画面を開くと、主状態は `Blocked` と表示される。

### S3: 既存状態の維持（P1）

PR が `MERGED`／`CLOSED`／`CONFLICTING`／`MERGEABLE` のいずれかであるとき、PR 管理画面または関連バッジの既存の意味と表示は維持される。

### S4: Retry 中の表示（P1）

mergeability 再取得の retry 中に PR ステータスを表示すると、主状態は `Checking merge status...` を維持し、merge 実行はできない。

## 機能要件

- **FR-001**: PR status 意味分離。`mergeUiState` の値集合は維持する。`checking` は mergeability 未確定、retry 中、必須 checks 実行中を表す。`blocked` は実際のマージ阻害状態のみを表す
- **FR-002**: BACKEND 合成ロジック。`mergeStateStatus=BLOCKED` 単体では `blocked` を確定しない。必須 checks が未完了で、失敗や `CHANGES_REQUESTED` が無い場合は `checking` を返す。必須 checks 失敗、`CHANGES_REQUESTED`、その他の明示的阻害は `blocked` を返す
- **FR-003**: UI 反映範囲。`PrStatusSection`、Sidebar/Worktree 系など `mergeUiState` を使う UI は同じ意味に揃える。文言が見えない箇所も badge class／挙動が同じ判定に従う（読み替え、2026-12-25：PR、チェック、レビューは独立した画面を作らず、課題の詳細の節に出す（#7007 項目202）。「Sidebar/Worktree 系」は、この節と読む。同じ判定にそろえることは有効）
- **FR-004**: 既存表示との互換。`merged`／`closed`／`conflicting`／`mergeable` の表示と操作条件は変更しない。`nonRequiredChecksWarning` の挙動は変更しない
- **FR-005**: 人の差し戻し。GitHub の review の判定が `CHANGES_REQUESTED` の間は、必須 checks と gwt の確認が通っていても、gwt は取り込みへ進めない。取り込みを待っている PR が差し戻されたら、自動の取り込みを解除し、確認の段階へ戻す。試行の回数は増やさず、PM に直し方を尋ねる。差し戻しが解けたら、確認をやり直さずに進め、解除した自動の取り込みを付け直すよう PM に頼む。新しい commit が来た PR は、先に gwt の確認をやり直す
- **FR-006**: 差し戻しは Review の行に「差し戻された」と出し、合格と出さない。取り込みを待つ PR について GitHub がまだ取り込めるかを答えていない間は、Merge の行に確かめている途中と出し、準備済みと出さない。この待ちは人への依頼に数えない（2026-12-27 追加）承認だけが足りない PR は、Merge の行とタスクの会話に、GitHub での承認を待っていること、承認されれば自動で取り込まれることを出す（specs/monitor/issue-monitor-autonomous-mode.md FR-019）。
- **FR-007**: 自分で動く担当（`launch_route: autonomous`）のプルリクエストは、人に聞かずに決めたことを、本文の `## Decided without asking` に 1 件 1 行、理由と一緒に書く。無い時は `None` と書く。書くのは担当とし、gwt は掲示板の文を本文へ写さない。プルリクエストは公開のことがあり、掲示板はそうではないため。
  - `pr.create` は、この節が無いか空の本文に、節と 1 文を足す。掲示板に記録がある時は件数だけ、無い時は「書いていない」ことを書く。作ることは止めず、担当に警告を返す。`None` と書いてあるのに掲示板に記録がある時も警告する。
  - 掲示板を読めない時は、どちらとも書かない。人が始めた担当の本文は変えない。
  - 書いてあったか（並べた、`None`、書いていない）を作業の記録に残し、`pr.edit` で足された時に改める。タスクの画面（[[task-conversation-screen]] FR-086）が読む。

## 受け入れ基準

- **AC-001**: Given: PR に必須 checks が設定されている When: 必須 checks が `queued` または `in_progress` の状態で PR 管理画面を開く Then: 主状態は `Checking merge status...` と表示され、`Blocked` にはならない（原典 S1）（一部置き換え、2026-12-27 に明記：PR の独立した画面は無く、課題の詳細の節に出す。終わっていない必須の検査は、`Checks` の行に名前と一緒に出す。取り込めないとは出さないことは有効。本仕様 FR-003、specs/gui/issue-window-sole-work-surface.md FR-053）
- **AC-002**: Given: PR で必須 checks が失敗している、または review が `CHANGES_REQUESTED` である When: PR 管理画面を開く Then: 主状態は `Blocked` と表示される（原典 S2）（一部置き換え、2026-12-27 に明記：PR の独立した画面と、`Blocked` の 1 語は無い。課題の詳細の節に、失敗した検査は `Checks` の行、差し戻しは `Review` の行で出す。本仕様 FR-003・FR-006、specs/gui/issue-window-sole-work-surface.md FR-053）
- **AC-003**: Given: PR が `MERGED` / `CLOSED` / `CONFLICTING` / `MERGEABLE` のいずれかである When: PR 管理画面または関連バッジを表示する Then: 既存の意味と表示は維持される（原典 S3）（一部置き換え、2026-12-27 に明記：PR の独立した画面とバッジは無く、課題の詳細の節の行で出す。4 つの状態の意味は変わらない。本仕様 FR-003・FR-004、specs/gui/issue-window-sole-work-surface.md FR-053）
- **AC-004**: Given: mergeability 再取得の retry 中である When: PR ステータスを表示する Then: 主状態は `Checking merge status...` を維持し、merge 実行はできない（原典 S4）（一部置き換え、2026-12-27 に明記：取り込めるかを GitHub が答えていない間は、課題の詳細の節の `Merge` の行に、確かめている途中と出す。その間に取り込めないことは有効。本仕様 FR-006、specs/gui/issue-window-sole-work-surface.md FR-053）
- **AC-005**: 必須 checks 実行中の PR が `Blocked` ではなく `Checking merge status...` と表示される（原典 SC-001）（一部置き換え、2026-12-27 に明記：`Checking merge status...` の文は使わず、終わっていない必須の検査を、課題の詳細の節の `Checks` の行に名前と一緒に出す。取り込めないとは出さないことは有効。本仕様 FR-003、specs/gui/issue-window-sole-work-surface.md FR-053）
- **AC-006**: 必須 checks 失敗または `CHANGES_REQUESTED` の PR は引き続き `Blocked` と表示される（原典 SC-002）（一部置き換え、2026-12-27 に明記：`Blocked` の 1 語は使わず、課題の詳細の節に、失敗した検査は `Checks` の行、差し戻しは `Review` の行で出す。本仕様 FR-003・FR-006、specs/gui/issue-window-sole-work-surface.md FR-053）
- **AC-007**: `MERGED`／`CLOSED`／`CONFLICTING`／`MERGEABLE` の既存挙動に回帰がない（原典 SC-003）
- **AC-008**: 必須 checks が成功し、gwt の確認も通った PR の review が `CHANGES_REQUESTED` のとき、取り込みへ進まず、理由が残り、試行の回数は変わらない。取り込み待ちの PR が差し戻されたときは、自動の取り込みを解除して確認の段階へ戻る。判定が変わると、次の見回りで取り込み待ちへ進み、自動の取り込みの付け直しを PM に頼む（検証方法：自動テスト）
- **AC-009**: 課題の詳細は、差し戻された PR の Review を合格と表示しない。取り込めるか未確定の PR の Merge を準備済みと表示しない（検証方法：自動テスト）
- **AC-010**: 承認だけを待つ PR の Merge に、承認を待っていることと、その後は自動で取り込まれることが出る。準備済みとは出ない（検証方法：自動テスト）
- **AC-011**: 掲示板に決定を 1 件残した担当が、節の無い本文でプルリクエストを作ると、本文には件数だけが足され、掲示板の文は入らず、警告が返る。`None` と書いた本文と、書き並べた本文は変わらない。ひな形のままの節は、書いていないものとして扱う（検証方法：自動テスト）

## 非機能要件

- **NF-001**: 外科的変更。新しい公開 enum 値を追加しない。既存 payload shape を壊さない（原典 NFR-001）
- **NF-002**: 検証性。Rust unit tests と Svelte component tests で状態分離を再現できること（原典 NFR-002）

## 依存仕様

- なし（local Git backend は #1644、GitHub discovery は #1643 の範囲であり、いずれも本文で言及する）

## 設計

原典 data-model（コメント ID 4083134720）の転記。

- `MergeUiState = merged | closed | checking | blocked | conflicting | mergeable` を維持する
- `PrStatusInfo.mergeUiState` と `PrStatusLite.mergeUiState` の payload fields は変更しない
- 意味の絞り込みのみを行う：
  - `checking`：retry／unknown／pending required checks
  - `blocked`：failed required checks／changes requested／explicit blocking state

## 変更履歴

- v1（2026-12-04、#8148）：Issue #1649 から転記。原典はコメント格納型（spec artifact 一式）。内容は原文どおりとし、ID の対応づけと UI 面の差異注記のみ行った。
- v2 r1（2026-12-08、#8149）：原典（Issue #1649 のコメント 4083133499）と箇条単位で照合した。Given／When の条件（「PR に必須 checks が設定されている」「PR 管理画面を開く」「PR 管理画面または関連バッジを表示する」「PR ステータスを表示する」）が落ちた要約になっていた AC-001〜AC-004 を、原典のシナリオ S1〜S4 の Given／When／Then の全文へ差し替えた。対象外から、原典に無い「PR のマージ管理の自動化（旧 Merge Sweep 系）の運用面」を外した。差し替え 4 件、追加 0 件。
- v3 r1（2026-12-25、#7007）：意味変更。FR-003 の Sidebar と Worktree 系の表示先を、課題の詳細の節に読み替えた。元の文面は変えていない。
- v4 r1（2026-12-26、#7007）：意味変更。人が GitHub で差し戻した PR と、取り込めるかが未確定の PR を、gwt の取り込みの判定と課題の詳細に反映した。FR-005、FR-006、AC-008、AC-009 を追加した。
- v5 r1（2026-12-26、#7007）：意味変更。FR-005 と AC-008 で、差し戻しが解けた時に、自動の取り込みの付け直しを PM に頼むことにした。解除したままになり、承認の後も取り込まれなかった。
- v5 r2（2026-12-26、#7007）：FR-006 の 2 つの状態を、タスクの会話の「Merge waits for」にも、だれを待っているかの文で出すようにした。意味は変えていない。
- v5 r3（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 6 件に、廃止または一部置き換えの印を付けた（AC-001、AC-002、AC-003、AC-004、AC-005、AC-006）。文面は変えていない。
- v6 r1（2026-12-27、#7007）：意味変更。承認だけを待つ PR を、課題の詳細とタスクの会話で、待っている相手とともに示す（FR-006、AC-010）。
- v7 r1（2026-12-29、#7007、オーナーの決定）：意味変更。自分で動く担当が、人に聞かずに決めたことをプルリクエストに書くことにした（FR-007、AC-011）。
