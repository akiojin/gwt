---
id: github-issue-pr-browsing
title: GitHub Issue/PR 閲覧 — 検索・詳細・PR ダッシュボード・Agent 起動
area: git
version: 7
revision: 1
status: current
depends_on: []
issues:
  - 1938
  - 8149
supersedes_issues:
  - 1938
  - 1922
---

# GitHub Issue/PR 閲覧 — 検索・詳細・PR ダッシュボード・Agent 起動

> 転記注記：出典は Issue #1938 の本文に格納された SPEC 本体（`artifact:spec`）であり、2026-04-15 Frontend Migration Note、2026-05-23 Follow-up、2026-06-16 Addendum、2026-06-20 Addendum を含む。本 SPEC は #1922（SPEC-4）の GITHUB 部分を分割したものである。原典の受け入れシナリオは AC-001〜AC-032 へ、成功基準 1〜7 は AC-033〜AC-039 へ対応づけた（対応は各行に原典番号を併記）。NFR-001 は NF-001 へ対応づけた。FR-001〜FR-025 は原典 ID を保持する（原典で FR-003・FR-004 は欠番）。
>
> 差異注記（2026-07-28 の棚卸しコメント）：(1) PR サーフェスが develop で恒久的に無効化されている。US-3（AC-011〜AC-015）/ FR-005 / FR-006 / FR-007 / AC-033（原典 成功基準 1）は「実装済み」と記録されているが、現行 develop の `crates/gwt/src/knowledge_bridge.rs` は `disabled_pr_view()` を返し、PR Bridge は cache-backed PR listing 待ちの空表示である。再有効化を別 Issue として起票するか、要件を取り下げるかの判断は未了。(2) 2026-06-16 Addendum の「SPEC lifecycle phases は SPEC Bridge が所有し Issue の列として表示しない」および 2026-05-23 Follow-up の「Issue / SPEC Bridge」表記（FR-019 / FR-020）は、#3273 FR-008（2ビュー分割の廃止と単一 Work Item ビューへの統合）と矛盾し、#3273 FR-008 が正本である。(3) 2026-06-20 Addendum の US-6 冒頭および FR-024 の前提で使われた「Workspace」語彙は、#3214 FR-036 によりユーザー向け概念が Intake / Issue / Execution に限定されたことで撤回済み。内容は原文どおり転記し、これらの食い違いを注記するに留める。
>
> 変更注記（v2、2026-12-07、変更要求ドラフト。未整理の点あり）：GUI 内の PR 一覧・詳細の閲覧経路は file-tree-console-surface-removal（#4174）の FR-009 で撤去済みである。これと食い違う PR ダッシュボードの受け入れ基準 AC-011〜AC-015 を欠番にした。PR の確認は GitHub Web に委ね、`pr.*` の JSON operation と PM／agent の PR 運用は維持される（#4174）。根拠：再構築計画 §9.2（#8149 の作業指示に転記された文面）の 5 番。
> 決着（v5、2026-12-24）：下の (1) と (2) は 2026-12-13 の裁定23 で決まった。PR ダッシュボードは復活させず、US-3・FR-005・FR-006・AC-011〜AC-015・AC-033 は「廃止済み」と明記して残す。PR の情報は、課題の詳細に従う読み取り専用の表示だけとする（FR-026）。FR-007 の `PrStatus` は `pr.*` の操作の側でも使われるため、廃止にはしない。v1 の差異注記 (1) の「再有効化するか、取り下げるか」も、これで閉じた。
> 未整理の点（v2 の時点の記録）：
> (1) US-3、FR-005・FR-006・FR-007、AC-033 も同じ PR ダッシュボードを指すが、§9.2 が名指ししたのは AC-011〜AC-015 だけである。同じ扱い（欠番）にするかを決める必要がある。FR-007（`PrStatus`）は `pr.*` 側でも使われ得る。
> (2) 課題詳細へ PR 情報を出す機能（計画 §9.3 の機能不足 B1）との関係。#4174 FR-009 は「Issue／SPEC の PR 番号は GitHub Web リンクとして残せる」とするのみで、課題詳細に何を出すか（番号とリンクだけか、状態・CI の要約までか）は決まっていない。決まれば新しい FR／AC として本仕様か課題詳細を所有する仕様へ追加する。
> (3) FR-010 と設計の節には PR ダッシュボードを描画経路の例として挙げた記述が残る。
> (4) v1 の差異注記 (1)（PR サーフェスが develop で無効化されている）は、本変更で「撤去済み」に置き換わる。

## 目的と対象範囲

gwt は GitHub と連携し、Issue 管理、PR 追跡、ブランチ連携を実現する。本仕様は、Issue の閲覧と検索、Markdown 付きの Issue 詳細表示、PR ダッシュボード、Issue 詳細からのエージェント起動、および GUI Knowledge Bridge からの cache-backed な Issue / PR の取り扱いを定める。

前提：現行実装では一部で `gh` CLI を内部利用するが、agent / user-facing canonical path は gwt の cache-backed surface と gwt-managed workflow である。UI は `~/.gwt/cache/issues/` と local linkage store を読んで表示し、render path で GitHub API を直接呼び出してはならない。managed hooks は direct Bash `gh issue` / `gh pr` / Issue/PR-focused `gh api` を block し得るため、本仕様ではそれらを supported user/agent surface ではなく内部実装詳細として扱う。

本仕様は GitHub Issue/PR cache、local linkage store、Issue 起点 launch contract の owner である（2026-04-15 Frontend Migration Note）。canvas 上の cache-backed Issue / PR bridge surface は #2010 が owner、Branches window から Issue/PR context を含む repo workflow presentation は #2009 が扱う。

## 対象外

- Git View とブランチ連携そのもの（#1937 の範囲）。
- canvas 上の Issue / PR bridge window の presentation（#2010 が owner。本仕様の cache-backed contract を再利用する）。

## 用語

- **cache-backed surface**：`~/.gwt/cache/issues/` を SOT として読み、render path で GitHub API を直接呼ばない UI 面。
- **local linkage store**：`~/.gwt/cache/issue-links/<repo_hash>.json`。Issue と linked branch / session の対応を repo 単位で保持する。
- **gwt-managed workflow**：gwt が提供する sync / launch / refresh 経路。direct `gh issue` / `gh pr` は含まない。

## 振る舞い

### US-1 (P0): Issue の閲覧と検索 — 実装済み

開発者として、ターミナルから離れることなくワークアイテムを管理できるよう、gwt 内から GitHub Issue を閲覧・検索したい。

- Issue 一覧にタイトル、番号、状態、ラベルが表示される。
- 検索によりタイトル/ラベル/番号/状態で Issue を絞り込める。
- gwt 起動時に `~/.gwt/cache/issues/` から Issue 一覧が populate される。
- Issues タブで `r` を押すと cache を再読み込みする。
- linked branch が存在する Issue 一覧行には件数 indicator が表示される。
- cache root を読めない場合、空一覧のままではなく load error が表示される。

### US-2 (P0): Markdown 付きの Issue 詳細表示 — 実装済み

開発者として、説明・コメント・関連リンクを読めるよう、Issue の詳細を Markdown としてレンダリングして閲覧したい。

- Issue 詳細が Markdown（見出し、リスト、コードブロック、リンク）としてレンダリングされる。
- ラベルが詳細ヘッダに表示される。
- Esc キー押下で Issue 一覧へ戻る。
- Issue 詳細に `Linked branches` セクションが表示され、branch が無ければ `None`、存在すれば branch 名一覧が表示される。

### US-3 (P1): PR ステータス、CI チェック、マージ状態の表示 — 廃止済み（v2 で GUI から撤去、裁定23 で復活させないことが確定）

開発者として、PR の進捗を把握できるよう、CI ステータスやマージ準備状況とともに自分の PR を表示する PR ダッシュボードタブが欲しい。

- 管理パネルのタブバーに PR ダッシュボードタブが現れる。
- PR 一覧にタイトル、番号、状態、CI ステータスアイコン、マージ状態が表示される。
- PR を選択すると CI チェックバッジ付きの詳細が表示される。
- PR 詳細にレビュー状態（承認済み、変更要求、保留中）が表示される。
- タブにフォーカスすると PR データが再読み込みされる。

### US-4 (P1): Issue 詳細からのエージェント起動 — 実装済み

開発者として、ある Issue にすぐ着手できるよう、Issue 詳細ビューからエージェントセッションを起動したい。

- Issue 詳細で Shift+Enter を押すとエージェント起動ウィザードが開く。
- エージェント起動時に Issue コンテキストが事前入力される。
- Issue 起点での起動は標準の新規ブランチウィザードフローの `BranchTypeSelect` に入り、`IssueSelect` に Issue 番号を事前入力した状態を維持し、手動ブランチ入力に進むのに AI 設定を必要としない。

### US-5 (P1): GUI Knowledge Bridge から Issue / PR を cache-backed に扱う

GUI 利用者として、canvas 上の Issue / PR bridge window から検索・詳細・更新・起動を扱いたい。direct `gh issue` / `gh pr` を前提にせず、TUI と同じ cache-backed path を使いたい。

- GUI の Issue / PR 一覧、詳細、検索、PR status 表示は `~/.gwt/cache/issues/` と local linkage store を読み、render path で GitHub API を直接呼ばない。
- refresh や status reload は gwt-managed sync を先に実行し、cache 更新後に GUI が再読込する。
- Issue 起点 launch、PR status refresh、関連 workflow action は gwt-managed path を使い、user-facing guidance に direct `gh issue` / `gh pr` を出さない。

### US-6 (P1): Issue detail から関連 Work / Agent / Session を確認する（2026-06-20 Addendum）

開発者として、Issue detail から Launch Agent した後、その Issue に紐付いた Work、起動 Agent、Agent tool session を表示のみで確認したい。Resume / Open Work などの操作導線は v1 の範囲外とし、既存 Workspace surface に任せる。（語彙についての差異注記参照）

- Issue detail からの successful launch は `Session.linked_issue_number`、repo-scoped issue-link store、Work start event を保存し、Work owner は `Issue #N` として復元できる。
- Issue 一覧は cache-backed render path のまま、local session ledger / WorkItems / issue-link store から related Work count と related Session count を表示できる。
- Issue detail は direct `linked_issue_number`、branch linkage、parseable Work owner のいずれかで関連 Work / Agent / Session を復元し、重複排除して新しい順に表示する。
- Issue detail の関連 Work / Agent / Session 表示は v1 では display-only とし、Resume / Open Work 操作ボタンを追加しない。
- failed / cancelled launch は Issue session history を作成せず、既存の UI error と structured launch log 経路で扱う。

### Workspace Home Issue Bridge Refresh（2026-05-23 Follow-up）

gwt-managed workspace home（`<workspace>/<repo>.git` + worktrees）を Recent Projects から開いた場合、workspace home 自体は Git worktree ではないが、子の bare repo が GitHub repo identity を持つ。Issue / SPEC Bridge の refresh と semantic search は、この workspace home を project root として受け取っても、内部 `gh` / index runner の cwd を Git 管理ディレクトリへ解決し、UI に `fatal: not a git repository` を表示してはならない。

- workspace home に child bare repo と worktree がある状態で Issue Bridge の Refresh を実行すると、cache sync は child bare repo または有効な worktree を cwd として使い、Issue 一覧を cache 経由で再描画する。
- workspace home を project root とする Issue / SPEC Bridge で semantic search が runner auto-build を伴って実行されると、runner は repo identity と検索 cwd を Git 管理ディレクトリから解決し、`gh issue list` の git root error を返さない。
- direct worktree を project root とする既存利用で refresh、search、phase label update を実行すると、既存と同じ repo-scoped cache / linkage store を使い、挙動は変わらない。

### GUI Issue Bridge list UX（2026-06-16 Addendum）

GUI Issue Bridge は本仕様が定義する cache-backed Issue browsing surface であり、その primary UI は Issue 語彙（Open / Closed / All の一覧と永続的な右 detail pane）を使わなければならない。SPEC lifecycle phases は SPEC Bridge が所有し、Issue の列として表示してはならない。（#3273 FR-008 との関係は差異注記参照）

- GUI Issue Bridge が cached Issue data から開くと、Issue rows（番号、タイトル、状態、ラベル、branch count、利用可能な update/search metadata）が見える。
- Issue row を選択すると、右 detail pane が cached Markdown detail と Launch Agent action を描画する。
- 完了した作業が必要な場合、Closed と All filters が closed Issues を明らかにし、Done lifecycle column は使わない。

## 機能要件

- **FR-001**: 検索/フィルタ機能を備えた Issue 一覧。
- **FR-002**: Markdown レンダリング付きの Issue 詳細。
- **FR-005**: 独立した管理タブとしての PR ダッシュボード: PR 一覧、CI チェックステータス、マージ状態、レビュー状態。（差異注記参照）（廃止済み：設計正本 #7007 項目 202 の決定「PR・チェック・レビューは、独立画面を作らず」により、この行のうち「PR・チェック・レビューの独立画面」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-006**: CI チェックバッジ付きの PR 詳細。（差異注記参照）（廃止済み：PR ダッシュボードは復活させない。設計者議論の結論の採用、2026-12-13、裁定23。削除せず明記して残す）
- **FR-007**: gwt-core::git::pr_status からの PR ステータス（PrStatus 構造体）。（差異注記参照）
- **FR-008**: GitHub integration の内部実装は GraphQL を主、REST をフォールバックとする。
- **FR-009**: Issue 詳細からの起動は標準の新規ブランチウィザードフローに従いつつ、Issue コンテキストと Issue 番号を事前入力する。
- **FR-010**: Issue/PR の取得と表示は `~/.gwt/cache/issues/` を SOT とする。UI レンダリングパス（一覧・詳細・PR ダッシュボード・検索・フィルタ）は cache のみを参照し、GitHub API を直接呼び出してはならない。API 呼び出しが発生するのは (a) gwt 起動時の同期（#1930 SPEC-12 FR-050）、(b) ユーザー明示の `gwt issue pull` 実行時のみ。手動更新時も API レスポンスは cache を経由してから UI に反映される一方向フロー `GitHub API → cache → UI` を厳格に守る。本 FR は前提変更（#1930 SPEC-12 による cache 基盤確立）により FR-001 の「gh CLI 経由」記述および FR-008 の API 呼出記述を上書きする。（原典ステータス：未実装 (現行 UI は一部直接呼出)）
- **FR-011**: Issues タブは gwt 起動時・Issues タブ表示時・`r` 押下時に `~/.gwt/cache/issues/` から一覧を再構築できなければならない。（読み替え、2026-12-26 に明記：`r` と Shift+Enter は旧い端末画面の操作である。今の画面は自動で読み直し、始めるのはボタンで行う。削除せず明記して残す）
- **FR-012**: Issues 一覧は local linkage store を参照して linked branch の件数 indicator を表示できなければならない。（一部置き換え、2026-12-26 に明記：ラベルと枝の数は、一覧の行には出さず、タスクの詳細に出す。後継は specs/gui/issue-window-sole-work-surface.md の FR-061。削除せず明記して残す）
- **FR-013**: Issue 詳細は local linkage store を参照して `Linked branches` に branch 名一覧を表示できなければならない。
- **FR-014**: Issue を選択した launch が成功した場合、UI 可視化用の local linkage store (`~/.gwt/cache/issue-links/<repo_hash>.json`) を更新しなければならない。
- **FR-015**: エージェント向けの canonical path は cache-backed UI / local cache / gwt-managed workflow とし、direct Bash `gh issue` / `gh pr` / Issue/PR 系 `gh api` は supported surface に含めない。（原典ステータス：未実装）
- **FR-016**: GUI の Issue / PR bridge surface (#2010 owner) は、本 SPEC が定義する cache-backed load/search/detail/status/launch contract を再利用し、parallel store や direct GitHub render path を追加してはならない。（原典ステータス：未実装）
- **FR-017**: GUI に見える refresh / status transition は `GitHub API -> cache -> GUI` の一方向フローに従い、manual refresh 完了後に cache を再読込して反映しなければならない。（原典ステータス：未実装）
- **FR-018**: GUI / agent-facing guidance は Issue / PR workflow を gwt-managed path で案内し、direct `gh issue` / `gh pr` を必須操作として要求してはならない。（原典ステータス：未実装）
- **FR-019**: Issue / SPEC Bridge の内部 GitHub sync は、project root が workspace home の場合に child bare repo / active worktree へ cwd を解決できなければならない。（#3273 FR-008 との関係は差異注記参照）
- **FR-020**: Issue / SPEC Bridge semantic search は、repo identity と runner cwd/project-root を分離し、workspace home project root でも runner auto-build が Git repo cwd で実行されなければならない。（同上）
- **FR-021**: UI に表示される project root と Recent Projects の workspace home 正規化は維持し、外部プロセス実行のためだけに cwd を変える。
- **FR-022**: Issue 起点 launch が成功した場合、`linked_issue_number` を Session ledger に保存し、issue-link store と Work start event が同じ Issue を指すようにしなければならない。
- **FR-023**: Issue / SPEC Bridge の list/detail payload は、GitHub API を直接呼ばず、local session ledger / WorkItems / issue-link store から関連 Work / Agent / Session の要約を付与できなければならない。
- **FR-024**: Issue detail の related Work / Agent / Session 表示は display-only とし、Resume / Open Work / lifecycle mutation を v1 では実行してはならない。（置き換え、2026-12-26 に明記：続きは、タスクの会話の画面から始められる。後継は specs/gui/task-conversation-screen.md。削除せず明記して残す）
- **FR-025**: Related session projection は重複した gwt session id / agent session id を collapse し、最新更新順で安定表示しなければならない。
- **FR-026**: PR の独立した一覧・詳細の画面は設けない。PR の情報は、課題の詳細の中で、その課題に従う読み取り専用の表示としてだけ見せる。課題の詳細から PR を操作（マージ、レビュー、再実行など）しない。どの項目（番号とリンク、状態、CI の要約など）を見せるかは、課題の詳細を持つ仕様が決める。（設計者議論の結論の採用、2026-12-13、裁定23。操作を置かないことは「読み取り専用」の帰結）

## 受け入れ基準

- **AC-001**: Issue 一覧にタイトル、番号、状態、ラベルが表示される（原典 AC-1.1）。（一部置き換え、2026-12-26 に明記：ラベルと枝の数は、一覧の行には出さず、タスクの詳細に出す。後継は specs/gui/issue-window-sole-work-surface.md の FR-061。削除せず明記して残す）
- **AC-002**: 検索によりタイトル/ラベル/番号/状態で Issue を絞り込める（原典 AC-1.2）。
- **AC-003**: gwt 起動時に `~/.gwt/cache/issues/` から Issue 一覧が populate される（原典 AC-1.3）。
- **AC-004**: Issues タブで `r` を押すと cache を再読み込みする（原典 AC-1.4）。（読み替え、2026-12-26 に明記：`r` と Shift+Enter は旧い端末画面の操作である。今の画面は自動で読み直し、始めるのはボタンで行う。削除せず明記して残す）
- **AC-005**: linked branch が存在する Issue 一覧行には件数 indicator が表示される（原典 AC-1.5）。（一部置き換え、2026-12-26 に明記：ラベルと枝の数は、一覧の行には出さず、タスクの詳細に出す。後継は specs/gui/issue-window-sole-work-surface.md の FR-061。削除せず明記して残す）
- **AC-006**: cache root を読めない場合、空一覧のままではなく load error が表示される（原典 AC-1.6）。
- **AC-007**: Issue 詳細が Markdown（見出し、リスト、コードブロック、リンク）としてレンダリングされる（原典 AC-2.1）。
- **AC-008**: ラベルが詳細ヘッダに表示される（原典 AC-2.2）。
- **AC-009**: Esc キー押下で Issue 一覧へ戻る（原典 AC-2.3）。
- **AC-010**: Issue 詳細に `Linked branches` セクションが表示され、branch が無ければ `None`、存在すれば branch 名一覧が表示される（原典 AC-2.4）。（一部置き換え、2026-12-27：branch が無い時は `None` と書かず、節ごと出さない。タスクの詳細は、中身のある節だけを並べる。）
- **AC-011**: 廃止済み（v2 で取り下げ、v5 で「欠番」の表記を改めた。裁定23）。v1 の文面：管理パネルのタブバーに PR ダッシュボードタブが現れる（原典 AC-3.1。差異注記参照）。
- **AC-012**: 廃止済み（v2 で取り下げ、v5 で「欠番」の表記を改めた。裁定23）。v1 の文面：PR 一覧にタイトル、番号、状態、CI ステータスアイコン、マージ状態が表示される（原典 AC-3.2。差異注記参照）。
- **AC-013**: 廃止済み（v2 で取り下げ、v5 で「欠番」の表記を改めた。裁定23）。v1 の文面：PR を選択すると CI チェックバッジ付きの詳細が表示される（原典 AC-3.3。差異注記参照）。
- **AC-014**: 廃止済み（v2 で取り下げ、v5 で「欠番」の表記を改めた。裁定23）。v1 の文面：PR 詳細にレビュー状態（承認済み、変更要求、保留中）が表示される（原典 AC-3.4。差異注記参照）。
- **AC-015**: 廃止済み（v2 で取り下げ、v5 で「欠番」の表記を改めた。裁定23）。v1 の文面：タブにフォーカスすると PR データが再読み込みされる（原典 AC-3.5。差異注記参照）。
- **AC-016**: Issue 詳細で Shift+Enter を押すとエージェント起動ウィザードが開く（原典 AC-4.1）。（読み替え、2026-12-26 に明記：`r` と Shift+Enter は旧い端末画面の操作である。今の画面は自動で読み直し、始めるのはボタンで行う。削除せず明記して残す）
- **AC-017**: エージェント起動時に Issue コンテキストが事前入力される（原典 AC-4.2）。
- **AC-018**: Issue 起点での起動は標準の新規ブランチウィザードフローの `BranchTypeSelect` に入り、`IssueSelect` に Issue 番号を事前入力した状態を維持し、手動ブランチ入力に進むのに AI 設定を必要としない（原典 AC-4.3）。（一部置き換え、2026-12-27 に明記：段に分かれた起動の画面でなく「Start by hand」の 1 枚を開き、ブランチの名前の頭を選ぶ段は通らない（課題を選んだ状態で開くこと、AI の設定が要らないことは有効）。specs/gui/launch-wizard.md FR-192）
- **AC-019**: GUI の Issue / PR 一覧、詳細、検索、PR status 表示は `~/.gwt/cache/issues/` と local linkage store を読み、render path で GitHub API を直接呼ばない（原典 AC-5.1）。
- **AC-020**: refresh や status reload は gwt-managed sync を先に実行し、cache 更新後に GUI が再読込する（原典 AC-5.2）。
- **AC-021**: Issue 起点 launch、PR status refresh、関連 workflow action は gwt-managed path を使い、user-facing guidance に direct `gh issue` / `gh pr` を出さない（原典 AC-5.3）。
- **AC-022**: workspace home に child bare repo と worktree がある状態で Issue Bridge の Refresh を実行すると、cache sync は child bare repo または有効な worktree を cwd として使い、Issue 一覧を cache 経由で再描画する（原典 2026-05-23 Follow-up 受け入れシナリオ 1）。
- **AC-023**: workspace home を project root とする Issue / SPEC Bridge で semantic search が runner auto-build を伴って実行されると、runner は repo identity と検索 cwd を Git 管理ディレクトリから解決し、`gh issue list` の git root error を返さない（同シナリオ 2）。
- **AC-024**: direct worktree を project root とする既存利用で refresh、search、phase label update を実行すると、既存と同じ repo-scoped cache / linkage store を使い、挙動は変わらない（同シナリオ 3）。
- **AC-025**: Given the GUI Issue Bridge opens from cached Issue data, then the user sees Issue rows with number, title, state, labels, branch count, and update/search metadata where available（原典 2026-06-16 Addendum シナリオ 1）。（一部置き換え、2026-12-26 に明記：ラベルと枝の数は、一覧の行には出さず、タスクの詳細に出す。後継は specs/gui/issue-window-sole-work-surface.md の FR-061。削除せず明記して残す）
- **AC-026**: Issue row を選択すると、右 detail pane が cached Markdown detail と Launch Agent action を描画する（同シナリオ 2）。
- **AC-027**: 完了した作業が必要な場合、Closed と All filters が closed Issues を明らかにし、Done lifecycle column は使わない（同シナリオ 3）。（廃止済み：設計正本 #7007 項目 117,154,218 の決定「課題画面に Close 済みの課題を出す切り替えは作らない」により、この行のうち「Closed 課題の表示切り替え・キャッシュ保持」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **AC-028**: Issue detail からの successful launch は `Session.linked_issue_number`、repo-scoped issue-link store、Work start event を保存し、Work owner は `Issue #N` として復元できる（原典 AC-6.1）。
- **AC-029**: Issue 一覧は cache-backed render path のまま、local session ledger / WorkItems / issue-link store から related Work count と related Session count を表示できる（原典 AC-6.2）。（一部置き換え、2026-12-27 に明記：関連する作業と会話の件数は一覧の行には出さず、関連するものはタスクの詳細で見る（手元の記録だけから作ることは有効）。specs/gui/issue-window-sole-work-surface.md FR-061）
- **AC-030**: Issue detail は direct `linked_issue_number`、branch linkage、parseable Work owner のいずれかで関連 Work / Agent / Session を復元し、重複排除して新しい順に表示する（原典 AC-6.3）。
- **AC-031**: Issue detail の関連 Work / Agent / Session 表示は v1 では display-only とし、Resume / Open Work 操作ボタンを追加しない（原典 AC-6.4）。（置き換え、2026-12-26 に明記：続きは、タスクの会話の画面から始められる。後継は specs/gui/task-conversation-screen.md。削除せず明記して残す）
- **AC-032**: failed / cancelled launch は Issue session history を作成せず、既存の UI error と structured launch log 経路で扱う（原典 AC-6.5）。
- **AC-033**: PR ダッシュボードタブが PR を CI ステータス、マージ状態、レビュー状態とともに一覧表示する（原典 成功基準 1。差異注記参照）。（廃止済み：設計正本 #7007 項目 202 の決定「PR・チェック・レビューは、独立画面を作らず」により、この行のうち「PR・チェック・レビューの独立画面」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **AC-034**: 既存の Issue 機能（US-1、US-2、US-4）すべてがリグレッションなく動作し続ける（原典 成功基準 2）。
- **AC-035**: Issues 一覧が cache から初期表示され、`r` で再読み込みされる（原典 成功基準 3）。（読み替え、2026-12-26 に明記：`r` と Shift+Enter は旧い端末画面の操作である。今の画面は自動で読み直し、始めるのはボタンで行う。削除せず明記して残す）
- **AC-036**: linked branch がある Issue は一覧で件数が見え、詳細で branch 名一覧を確認できる（原典 成功基準 4）。（一部置き換え、2026-12-26 に明記：ラベルと枝の数は、一覧の行には出さず、タスクの詳細に出す。後継は specs/gui/issue-window-sole-work-surface.md の FR-061。削除せず明記して残す）
- **AC-037**: NF-001 の性能目標が満たされる（原典 成功基準 5）。
- **AC-038**: agent-facing guidance と help text が direct Bash `gh issue` / `gh pr` ではなく cache-backed surface と gwt-managed workflow を正規経路として案内する（原典 成功基準 6）。
- **AC-039**: GUI の Issue / PR bridge surface が TUI と同じ cache-backed path を共有し、refresh 後に cache を経由して再描画される（原典 成功基準 7）。
- **AC-040**: GUI に PR だけの一覧・詳細の画面が無い。課題の詳細に出る PR の情報には、PR の状態を変える操作が無い（検証方法：画面の確認）。（FR-026）

## 非機能要件

- **NF-001**: Issue 検索は 1 秒以内に完了する（原典 NFR-001）。

## 依存仕様

- GitHub Issue ベース SPEC 管理（#1930）の cache 基盤（FR-010 の前提。#1930 は未判定のためファイル未作成）。
- Git View とブランチ連携（git-view-branch-linkage）：本仕様と対をなす Git 側の仕様。
- 作業アイテムモデル統一（#3273）FR-008：本仕様の一部記述に優先する正本（差異注記参照）。

## 設計

- PR ダッシュボードは既存の `gwt-core::git::pr_status` モジュールと `PrStatus` 構造体を利用する。
- GitHub API 呼び出しは gwt GitHub integration の内部実装詳細であり、必要に応じて GraphQL を主、REST をフォールバックとしてよい。ただし agent-facing workflow では direct Bash `gh issue` / `gh pr` を前提にしない。
- linked branch visibility は UI render 時に `gh issue develop --list` を直接呼ばず、repo hash ごとの local linkage store を読む。
- `gwt-spec` ラベル付き Issue も同じ linkage source を共有する。
- future GUI window は `~/.gwt/cache/issues/` と linkage store を読み、render path で direct API call を増やしてはならない（2026-04-15 Frontend Migration Note）。

## 変更履歴

- v5 r1（2026-12-24、#8149）：裁定23（2026-12-13）を反映した。AC-011〜AC-015 の「欠番」を「廃止済み」に改め、US-3・FR-006 にも同じ扱いを明記し、FR-026・AC-040 を足した。v2 の未整理の点 (1)・(2) を決着とした。(3) は残る（FR-010 と設計の節の、描画経路の例としての記述）。
- v4 r1（2026-12-10、#8149）：設計正本 #7007 で廃止・不採用と決まった機能に関わる要件 3 行に「廃止済み」と明記した（行の全体ではなく、当該の機能に関わる部分が対象）（オーナー裁定 2026-12-10「削除も履歴への分離もせず、廃止済みと明記して仕様に残す」）。対象：AC-027、FR-005、AC-033。文面は変えていない。
- v3 r1（2026-12-09、#8149）：原典（Issue #1938 本文の `artifact:spec`）と箇条単位で照合し、切り詰めのあった受け入れ基準 1 件（AC-025：和訳で原典の条件「where available」が落ちていた）を原典の全文（英語）に差し替えた。追加 0 件。ほかの行は原典と同文、欠落のない翻訳・書き換え、または差異注記どおりで変更なし。
- v2 r1（2026-12-07、#8149）：GUI 内の PR 閲覧の撤去（#4174 FR-009）に合わせ、PR ダッシュボードの AC-011〜AC-015 を欠番にした。US-3・FR-005〜FR-007・AC-033 の扱いと、課題詳細へ出す PR 情報（計画 §9.3 B1）は未整理（変更注記）。
- v1（2026-12-04、#8148）：Issue #1938 から転記。原典は本文格納型で、複数の Follow-up / Addendum を含む。2026-07-28 の棚卸しによる食い違い3件を差異注記として記録し、内容は原文どおりとした。
- v6 r1（2026-12-26、#8149）：意味変更。一覧の行に出すもの、旧い端末画面の操作、続きの始め方に、今の形を明記した。文面は変えていない。
- 束ね記録（2026-12-04、#8148 第29弾）: Issue #1922（SPEC-4: GitHub 統合 — Issue・PR・Git ビュー・ブランチ連携）を本仕様と git-view-branch-linkage（#1937）へ束ねた。根拠は #1922 自身のドメイン分割コメント（constitution.md の「各 SPEC は厳密に 1 カテゴリに属する」原則による分割の事後通知）で、US 単位の配分が明示されている。照合結果: #1922 の US-1（Issue の閲覧と検索）・US-2（Markdown 付きの Issue 詳細表示）・US-5（PR ステータス、CI チェック、マージ状態の表示）・US-6（Issue 詳細からのエージェント起動）と、FR-001（Issue 一覧）・FR-002（Markdown 詳細）・FR-005（PR ダッシュボード）・FR-006（PR 詳細）・FR-007（PrStatus）・FR-008（GraphQL 主／REST フォールバック）・FR-009（Issue 詳細からの起動）は本仕様（GITHUB ドメイン）が引き継ぐ。US-3・US-4 と FR-003・FR-004 は git-view-branch-linkage が引き継ぐ。#1922 は実装完了のうえ分割先 2 件の確定をもって COMPLETED クローズされたもので、不採用ではない。
- v6 r2（2026-12-27、#8149）：意味を変えない整理。今の決定で古くなった受け入れ基準 2 件に、置き換えの印を付けた（一部置き換え 2 件：AC-018、AC-029）。文面は変えていない。
- v7 r1（2026-12-27、#8149）：意味変更。枝の無い課題では、詳細に「Linked branches」の節を出さないことにした（AC-010）。空の節はほかにも出していない。
