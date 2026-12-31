---
id: project-tab-management
title: プロジェクトタブ管理 — マルチプロジェクト・タブ切替・最近のプロジェクト
area: gui
version: 7
revision: 2
status: current
depends_on: []
issues:
  - 2013
supersedes_issues:
  - 2013
---

# プロジェクトタブ管理 — マルチプロジェクト・タブ切替・最近のプロジェクト

> 転記注記：出典は Issue #2013 のコメントに格納された SPEC 本体（2026-06-16 の `artifact:spec`、issuecomment-4718595334）。本体に 2026-06-16 Update（Project switching UX と quiet Agent notifications）と 2026-06-17 Update（Project chrome consolidation）を含む。原典の成功基準 SC-001〜SC-016 は AC-001〜AC-016 へ、NFR-001〜NFR-003 は NF-001〜NF-003 へ対応づけた。FR-001〜FR-026 は原典 ID を保持する。原典の plan 成果物は転記対象外。
>
> 原典内の supersession：本体の FR-012（close 確認は running agent がある場合のみ）は、2026-06-16 Update の FR-018（running count に関わらず常時確認）で置き換えられた。同様に本体の AC-006（原典 SC-006）は 2026-06-16 Update の AC-010（原典 SC-010）で置き換えられた。いずれも原文どおり転記し、各所に注記を付けた。原典の「実装詳細」節（永続化モデル・保存境界）は設計節へ写した。

## 目的と対象範囲

本仕様は、project tab 管理と `~/.gwt/session.json` に保存される session state を定義する。gwt の GUI は複数のリポジトリやディレクトリを同時に扱うため、ブラウザのタブに類似した project tab を持つ。重要なのは保存境界であり、**tab/recent/active のようなアプリ全体の session state** と、**各プロジェクト固有の workspace state** を分離する必要がある。各タブの workspace 本体は #2020 が責務を持ち、`~/.gwt/projects/<repo-hash>/workspace.json` に保存される。

## 対象外

- 各タブの workspace 本体の永続化（#2020 の範囲。本仕様は session 側の保存境界のみを持つ）。
- restore 時の process window の自動再起動の抑止（#2020 側の責務）。

## 用語

- **session state**：`tabs`、`active_tab_id`、`recent_projects` からなるアプリ全体の状態。`~/.gwt/session.json` に保存される。
- **状態ピル**：project tab 左側に表示する Agent 状態の短い英字ラベル（`BLOCK N` / `START N` / `RUN N`）。

## 振る舞い

### US-1: 新しいプロジェクトを tab として開ける (P0) -- done

1. Given: GUI が起動済みで tab が 0 個以上ある / When: ユーザーが Open Project を実行して有効な directory を選ぶ / Then: 新しい tab が作成され、その tab が active になる。
2. Given: 選択した path が Git repo の subdirectory である / When: プロジェクトを開く / Then: `project_root` は repo root として解決され、tab title には選択 directory 名を使う。
3. Given: 同じ project が既に tab として開かれている / When: 同じ path を再度開く / Then: 重複 tab は作られず、既存 tab が active になる。

### US-2: tab を切り替えたり閉じたりできる (P0) -- done

1. Given: 複数 tab が開いている / When: 別の tab をクリックする / Then: active tab が切り替わり、対応する workspace が表示される。
2. Given: active tab で Launch Wizard が開いている / When: 別 tab に切り替える / Then: Launch Wizard は閉じられる。
3. Given: active tab を閉じる / When: close を実行する / Then: 隣接 tab が active になり、最後の 1 tab を閉じた場合は project picker を表示する。
4. Given: 対象 tab 配下に agent preset（`Agent` / `Claude` / `Codex` のいずれか、または `agent_id` が設定された window）で `WindowState::Running` の window が 1 個も存在しない / When: 該当 tab の close（`×`）を実行する / Then: 確認ダイアログを表示せず、従来どおり即座に tab と紐付く window runtime を停止して tab を閉じる（注記：このシナリオは 2026-06-16 Update の US-7 で常時確認へ置き換えられた）。
5. Given: 対象 tab 配下に agent preset で `WindowState::Running` の window が 1 個以上存在する / When: 該当 tab の close（`×`）を実行する / Then: 警告型 modal「Close project tab?」を表示し、`N running agent(s) will be stopped:` の数値および agent 名（max 3 件 + "and N more"）を提示する。modal の `[Cancel]`（default focus、`Esc` / overlay click も同等）で操作を取り消し、`[Close anyway]`（destructive スタイル）で初めて従来の close 経路を実行する。

### US-3: 再起動後に session と各 project workspace を復元できる (P0) -- in-progress

1. Given: `~/.gwt/session.json` に tabs, active_tab_id, recent_projects が保存されている / When: gwt を起動する / Then: session state から tab 一覧を復元する。
2. Given: 復元対象の各 tab に対応する `~/.gwt/projects/<repo-hash>/workspace.json` がある / When: session restore を行う / Then: 各 tab の workspace は対応する project-scoped file から別途読み込まれる。
3. Given: 旧 `~/.gwt/poc/terminal/workspace.json` が残っている / When: 起動時 migration を行う / Then: `session.json` と project-scoped `workspace.json` に分割保存される。

### US-4: 最近のプロジェクトを再オープンできる (P1) -- done

1. Given: tab が 0 個で project picker が表示されている / When: recent project をクリックする / Then: 該当 path のプロジェクトが新しい tab として開く。
2. Given: recent projects が 200 件ある / When: 新しい project を記録する / Then: 一番古い 1 件だけが外れ、200 件が残る。

### US-5: project tab で処理中 Agent の有無を把握できる (P1)

project tab の左側 indicator で、その tab 内に現在処理中・起動中・ブロック中の Agent があるかを一目で知りたい。Index health の有効/無効は project tab 上では判断材料として弱く、Agent の状態ピル（BLOCK / START / RUN）の方が tab 切替時の優先度判断に直結する。

1. Given: 対象 tab に Agent / Claude / Codex window があり、その runtime state が `Running` である / When: project tab bar を表示する / Then: tab title 左側に `RUN N` の状態ピルが表示され、N は該当 tab 内の running Agent 数を示す。
2. Given: 対象 tab に `Starting` / legacy `NotStarted` の Agent window があり、`Error` / `Running` の Agent window が無い / When: project tab bar を表示する / Then: tab title 左側に `START N` の状態ピルが表示される。
3. Given: 対象 tab に `Error` の Agent window が 1 つ以上ある / When: project tab bar を表示する / Then: tab title 左側に `BLOCK N` の状態ピルが表示され、`START` / `RUN` より優先される。
4. Given: 対象 tab の Agent window が `Idle` / `Waiting` / `Stopped` のいずれかである、または Agent window が存在しない / When: project tab bar を表示する / Then: tab title 左側の状態ピルは表示されない。
5. Given: ユーザー環境が `prefers-reduced-motion: reduce` である / When: 対象 tab に表示対象の Agent state がある / Then: 状態ピルは文字・色・リムで状態を示し、連続点滅 animation には依存しない。

### US-6: Project switching stays internal but becomes keyboard- and list-driven (P0)（2026-06-16 Update）

ブラウザタブに頼らず内蔵 Project Tabs で複数 Project を素早く切り替えたい。左右のショートカットは同一 Project 内の Window 切替として残し、Project 間移動は上下のショートカットで分離したい。

1. Given: 複数 Project tab が開いている / When: `Shift+Cmd+↑`（Windows/Linux は `Ctrl+Shift+↑`）を押す / Then: 前の Project tab へ切り替わる。
2. Given: 複数 Project tab が開いている / When: `Shift+Cmd+↓`（Windows/Linux は `Ctrl+Shift+↓`）を押す / Then: 次の Project tab へ切り替わる。
3. Given: 端の Project tab が active / When: 前/次ショートカットを押す / Then: Project tab selection は循環する。
4. Given: Project tab が 0 または 1 個、入力欄フォーカス中、modal 表示中、またはキーリピート中 / When: Project 切替ショートカットを押す / Then: 何も送信しない。
5. Given: 上部 Project chrome が表示されている / When: `Projects` ボタンまたは `Shift+Cmd+P` を使う / Then: Project Switcher が開き、Open Projects と Recent Projects を選択できる。

### US-7: Project close always confirms (P0)（2026-06-16 Update）

Project tab close は影響範囲が大きいため、running Agent の有無に関わらず確認してから閉じたい。

1. Given: 対象 Project に running Agent がない / When: close（`×`）を実行する / Then: 通常確認 modal を表示し、Confirm でのみ `close_project_tab` を送信する。
2. Given: 対象 Project に running Agent がある / When: close（`×`）を実行する / Then: destructive warning として running Agent 一覧を表示し、Confirm でのみ `close_project_tab` を送信する。
3. Given: close 確認 modal が表示中 / When: Cancel / Esc / backdrop click / Then: `close_project_tab` は送信されず modal を閉じる。

### US-8: Long-running Agent completion notifications are quiet and contextual (P1)（2026-06-16 Update）

短い Stop や現在見ている Agent 完了では通知されず、見ていない間に長時間 Running だった Agent が完了・停止した時だけ気づきたい。

1. Given: Agent が 5 分未満 Running した / When: `Running -> Idle` / `Stopped` / `Error` に変わる / Then: 完了通知を出さない。
2. Given: document が visible かつ focus 中 / When: 5 分以上 Running した Agent が完了・停止する / Then: 完了通知を出さない。
3. Given: document が hidden または focus 外で、Agent が 5 分以上 Running している / When: `Running -> Idle` になる / Then: `Turn complete` 通知を出し、Project Switcher に未読完了バッジを残す。
4. Given: document が hidden または focus 外で、Agent が 5 分以上 Running している / When: `Running -> Error` または `Stopped` になる / Then: `Agent stopped/error` 通知を通常完了とは別カテゴリで出し、Project Switcher に未読停止/異常バッジを残す。
5. Given: Browser Notification permission が granted / When: 通知条件を満たす / Then: app 内 toast に加えて OS 通知を出す。Permission が未許可なら OS 通知は出さない。
6. Given: 通知許可が未決定 / When: Project Switcher または Settings の明示操作がない / Then: `Notification.requestPermission()` を呼ばない。
7. Given: 未読通知のある Project を開く、または Project Switcher で該当 Project を選択する / When: Project が active になる / Then: その Project の未読完了/停止バッジを既読にする。

### US-9: 上部 project chrome を単一「Projects ▾」に統合する (P0)（2026-06-17 Update）

上部に並ぶ複数の project コントロール（Projects Switcher / Open Project split button）を 1 つの「Projects ▾」にまとめ、切替・最近・新規取り込み（Open Folder / Clone）を一箇所で行いたい。ユーザーが上部の「Projects」ボタンと「Open Project」スプリットボタンの違いに混乱した（"Open" が「開く操作（動詞）」と「開いている状態（形容詞）」で二義、"Recent" が複数メニューに重複、開いているプロジェクトがタブ列と Switcher で二重表示）ことが背景。Phase 7 で確定した Project Switcher を土台に統合し、独立した Open Project split button（Issue #2684）を撤去する。本 Update は #2684 の split-button UI を supersede する（Clone from GitHub への到達性は統合メニュー内で維持する）。

1. Given: project tab が 1 個以上開いている / When: 上部 project chrome を表示する / Then: 単一の `Projects ▾` ボタンのみが表示され、独立した Open Project split button は存在しない。
2. Given: `Projects ▾` を開く / When: メニューを表示する / Then: `OPEN`（開いている tab）/ `RECENT`（再オープン候補）/ 区切り / `Open Folder…` / `Clone from GitHub…` をこの順で表示する。
3. Given: メニューの `OPEN` 行をクリックする / When: 選択する / Then: `select_project_tab` を送信し、その tab が active になる。
4. Given: メニューの `RECENT` 行をクリックする / When: 選択する / Then: `reopen_recent_project` を送信し、該当 path を新しい tab として開く。
5. Given: メニューの `Open Folder…` をクリックする / When: 実行する / Then: 既存のネイティブフォルダダイアログ（`OpenProjectDialog`）を起動する。
6. Given: メニューの `Clone from GitHub…` をクリックする / When: 実行する / Then: 既存の clone modal を開く。
7. Given: project chrome が表示されている / When: `Shift+Cmd+P`（Win/Linux は `Ctrl+Shift+P`）を押す / Then: `Projects ▾` メニューが開閉する。`Shift+Cmd+↑/↓` の project 切替と `Shift+Cmd+←/→` の window focus cycle は回帰しない。

### US-10: Open Folder をキーボードで一発起動できる (P1)（2026-06-17 Update）

統合により 2 クリック化した Open Folder を、これまでの一発オープン（Issue #2684 のプライマリ半分）と同等の速さでキーボードから起動したい。

1. Given: 通常状態（入力欄に focus が無く、modal 非表示）/ When: `Cmd+O`（Win/Linux は `Ctrl+O`）を押す / Then: Open Folder ダイアログを直接起動する。
2. Given: 入力欄 focus 中 / modal 表示中 / キーリピート中 / When: `Cmd+O` を押す / Then: 何も起動しない（既存 hotkey guard に従う no-op）。

### US-11: 0 タブ時の picker 用語を統合メニューに揃える (P2)（2026-06-17 Update）

1. Given: open tab が 0 個 / When: project picker（`#project-picker`）を表示する / Then: 取り込みボタンの語句は `Open Folder…` / `Clone from GitHub…` であり、統合メニューと一致する。

### エッジケース

- `dunce::canonicalize` による path 正規化後に重複判定する。
- 無効な path を開こうとした場合は `ProjectOpenError` を返し、現在状態を維持する。閉じているプロジェクトのページ（`/p/<key>`）を開いた時は、FR-028 に従う。
- 対応する `workspace.json` が存在しない tab は空 workspace で開く。
- 旧単一 workspace payload には tab metadata がないため、起動対象の `project_root` を fallback target として 1 tab 化する。
- restore 時、process window の自動再起動は #2020 側で抑止する。
- project tab activity indicator は状態ピルとして扱い、優先度は `BLOCK`（Error）> `START`（Starting / legacy NotStarted）> `RUN`（Running）とする。`Idle` / `Waiting` / `Stopped` はピルを表示しない。
- Index health は dedicated Index window / health surface 側で扱い、project tab の状態ピルでは表示しない。

## 機能要件

- **FR-001**: `PersistedSessionState` は `tabs: Vec<PersistedSessionTabState>`, `active_tab_id: Option<String>`, `recent_projects: Vec<RecentProjectEntry>` を保持する。
- **FR-002**: `PersistedSessionTabState` は `id`, `title`, `project_root`, `kind` を保持し、workspace payload を内包しない。
- **FR-003**: session state は `~/.gwt/session.json` に保存する。
- **FR-004**: `OpenProjectDialog` / `ReopenRecentProject` で project tab を開く。既存 tab と同一 path の場合は新規作成せず既存 tab にフォーカスする。（廃止済み：設計正本 #7007 項目 1 の決定「アプリ内タブは採用しない」により、この行のうち「アプリ内タブ」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-005**: `SelectProjectTab` は active tab を切り替え、別 tab の Launch Wizard を閉じる。（廃止済み：設計正本 #7007 項目 1 の決定「アプリ内タブは採用しない」により、この行のうち「アプリ内タブ」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-006**: `CloseProjectTab` は tab と紐づく window runtime を停止し、隣接 tab へのフォールバックまたは project picker 表示を行う。
- **FR-007**: recent projects は最大 200 件を保持し（閉じたプロジェクトは、ここからだけ一覧と検索に出るため）、新規追加時に重複を除去して先頭に挿入する。
- **FR-008**: 起動時は `session.json` を読み込んだ後、各 tab の workspace を #2020 の `load_restored_workspace_state(project_root)` でロードする。
- **FR-009**: 旧 `PersistedAppState` または旧単一 `PersistedWorkspaceState` を含む `~/.gwt/poc/terminal/workspace.json` は、起動時 migration で `session.json` と project-scoped `workspace.json` に分割する。
- **FR-010**: `AppStateView` は `tabs`, `active_tab_id`, `recent_projects` を保持し、frontend protocol の surface は維持する。
- **FR-011**: `ProjectTabView` は `running_agent_count: u32` と `running_agents: Vec<RunningAgentSummary { display_name: String, branch: Option<String> }>` を露出する。`running_agents` は `cli::pane::is_agent_pane` 相当の判定（`agent_id.is_some()` または `preset` が `Agent` / `Claude` / `Codex`）かつ `WindowState::Running` の window を集計する。
- **FR-012**: project tab の close（`×`）は `running_agent_count == 0` のとき従来どおり `CloseProjectTab` を即時 dispatch し、`running_agent_count > 0` のときは確認 modal を経由して、`[Close anyway]` 押下時のみ `CloseProjectTab` を dispatch する。`CloseProjectTab` 本体の挙動（window stop + tab 削除 + active fallback）は本 amendment では変更しない（注記：2026-06-16 Update の FR-018 で置き換えられた）。
- **FR-013**: project tab 左側の indicator は tab 内の Agent / Claude / Codex window runtime state を集約し、`Error` があれば `BLOCK N`、`Starting` / legacy `NotStarted` があれば `START N`、`Running` があれば `RUN N` の優先度で状態ピルとして表示しなければならない。`Idle` / `Waiting` / `Stopped` はピルを表示しない。（廃止済み：設計正本 #7007 項目 1 の決定「アプリ内タブは採用しない」により、この行のうち「アプリ内タブ」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-014**: project tab 状態ピルは Index health（`ProjectIndexStatus`）を表示してはならない。Index health は dedicated Index window / health surface が owner とする。
- **FR-015**: project tab 状態ピルは短い英字ラベル・数・色・リムで状態を示し、連続点滅 animation に依存してはならない。`prefers-reduced-motion: reduce` でも情報量は変わらない。
- **FR-016**: Project 切替ショートカットは `Shift+Cmd+↑/↓`（Windows/Linux は `Ctrl+Shift+↑/↓`）とし、既存 `Shift+Cmd+←/→` window focus cycle を変更してはならない（2026-06-16 Update）。（廃止済み：設計正本 #7007 項目 1 の決定「アプリ内タブは採用しない」により、この行のうち「アプリ内タブ」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-017**: Project Switcher は既存 `AppStateView.tabs`, `active_tab_id`, `recent_projects`, `ProjectTabView.running_agent_count`, `running_agents` から描画し、backend protocol を追加しない（2026-06-16 Update）。
- **FR-018**: Project tab close は running count に関わらず frontend confirm modal を経由しなければならない（2026-06-16 Update。FR-012 を置き換える）。
- **FR-019**: Agent completion notification は frontend の runtime state transition を観測し、`Running -> Idle` を turn complete、`Running -> Stopped/Error` を stopped/error として分類しなければならない（2026-06-16 Update）。
- **FR-020**: 通知対象は document hidden または focus 外、かつ Running 継続 5 分以上の場合に限る（2026-06-16 Update）。
- **FR-021**: Browser Notification permission はユーザー操作なしに要求してはならない。OS 通知は permission granted 時のみ補助的に出す（2026-06-16 Update）。
- **FR-022**: 未読通知状態は frontend session-local state とし、永続化しない（2026-06-16 Update）。
- **FR-023**: 上部 project chrome は単一の `Projects ▾` とし、独立した Open Project split button（`#open-project-group`）を撤去しなければならない（2026-06-17 Update）。（廃止済み：設計正本 #7007 項目 1 の決定「アプリ内タブは採用しない」により、この行のうち「アプリ内タブ」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-024**: `Projects ▾` メニューは `OPEN`（open tabs）/ `RECENT` / `Open Folder…` / `Clone from GitHub…` を持ち、既存 `AppStateView` / `ProjectTabView` から描画し、backend protocol を追加してはならない（FR-017 を継承。2026-06-17 Update）。（廃止済み：設計正本 #7007 項目 1 の決定「アプリ内タブは採用しない」により、この行のうち「アプリ内タブ」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-025**: `Cmd+O`（mac）/ `Ctrl+O`（Win/Linux）は Open Folder ダイアログを起動し、既存 hotkey guard（入力欄 focus / modal 表示 / キーリピート）に従わなければならない。Clone はメニュー経由のみとする（2026-06-17 Update）。（2026-12-26 一部置き換え：押すと、OS の窓でなく、プロジェクトを足す画面へ進む。起動しない条件は変わらない。specs/gui/first-run-setup.md FR-044）
- **FR-026**: 0 タブ picker（`#project-picker`）と `Projects ▾` メニューの取り込みアクション語句は `Open Folder…` / `Clone from GitHub…` に統一しなければならない（2026-06-17 Update）。（2026-12-26 に置き換え：0 タブの画面には取り込みのボタンを置かず、「プロジェクトを開く」への入り口だけを置く。後継は gui-full-refresh の FR-015。削除せず明記して残す）
- **FR-027**: 起動時に最近のプロジェクトから外すのは、フォルダーが消されたと分かるものだけとする（入れ物のフォルダーを読めて、中にほかのものがある時）。外付けディスクを外したなどで一時的に見えないものは残す（#1678 の片付けの範囲を定める）。（2026-12-26 追記：前に開いていたプロジェクトは、FR-029 の間だけ残す）
- **FR-028**: 閉じているプロジェクトのページを開いて、フォルダーを開けなかった時は、そのページに、プロジェクトの名前、開けなかった理由、探した場所、次にすることを出す。理由は、フォルダーが動いた・名前が変わった・消された、入れ物（外付けディスクやネットワークの場所）が見えない、読むことを許されていない、フォルダーはあるが開けない（起きたことの文も出す）、ほかのプロジェクトを開く順番が先に来た（場所は出さない）、の 5 つを分ける。次にすることは、「Open its folder…」（今ある場所を選んで開く）と「Look again」（もう一度見る）を、理由に合わせて並べる。場所は、そのプロジェクト自身のページにだけ送る。gwt が知らないページ（知らない key）には、今までどおり場所も名前も出さない。
- **FR-029**: gwt を始めた時、前に開いていたプロジェクトのフォルダーが消された・動いたと分かる時（FR-027 と同じ見分け方）は、開かずに、閉じたプロジェクトとして 1 回だけ一覧に残す。入れ物ごと見えない時は、今までどおり開いたままにする。どちらも、保存した記録は消さない。
- **FR-030**: 最近のプロジェクトは、フォルダーを最後に読めた時の key を一緒に覚える。フォルダーが見えない間も、ページの住所は変わらない。見えるようになって key が変わっていた時は、待っているページを新しい住所へ移す。

## 受け入れ基準

- **AC-001**: 複数 project tab を同時に保持できる（原典 SC-001）。（廃止済み：設計正本 #7007 項目 1 の決定「アプリ内タブは採用しない」により、この行のうち「アプリ内タブ」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **AC-002**: tab の select / close / reopen recent が期待どおり動く（原典 SC-002）。
- **AC-003**: 再起動後に `session.json` から tab と recent projects が復元される（原典 SC-003）。
- **AC-004**: 各 tab の workspace が対応する `projects/<repo-hash>/workspace.json` から読み込まれる（原典 SC-004）。
- **AC-005**: 旧 `~/.gwt/poc/terminal/workspace.json` からの migration が `session.json` と project-scoped `workspace.json` を生成する（原典 SC-005）。
- **AC-006**: project tab close（`×`）は agent 起動中（`running_agent_count > 0`）のときだけ確認 modal を表示し、agent 起動なしのときは即時 close する。modal の `[Cancel]` は WebSocket message を送信せず、`[Close anyway]` で初めて `CloseProjectTab` を dispatch する（原典 SC-006。注記：2026-06-16 Update の AC-010 で置き換えられた）。
- **AC-007**: project tab 状態ピルは Agent lifecycle を `BLOCK N` / `START N` / `RUN N` の短い英字ラベルで表示し、`Idle` / `Waiting` / `Stopped` / agent なしでは表示されない（原典 SC-007）。（廃止、2026-12-27 に明記：アプリの中のタブは無く、返事を待つ件数と動いている担当の数は、プロジェクトの一覧の行に出す。FR-013 の廃止、specs/gui/project-list-screen.md FR-005）
- **AC-008**: Index health の ready / repairing / error は project tab 状態ピルに影響しない（原典 SC-008）。（廃止、2026-12-27 に明記：アプリの中のタブと、その状態の印が無いので、検索の索引の状態が混ざる場所も無い。FR-013 の廃止、#7007）
- **AC-009**: Project 切替ショートカットと Project Switcher で Project 間移動でき、window 切替ショートカットは回帰しない（原典 SC-009、2026-06-16 Update）。（廃止済み：設計正本 #7007 項目 1 の決定「アプリ内タブは採用しない」により、この行のうち「アプリ内タブ」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **AC-010**: Project tab close は running なしでも確認 modal を表示し、Cancel 系操作では close を送信しない（原典 SC-010、2026-06-16 Update）。
- **AC-011**: 5 分未満または表示中/focus 中の Agent 完了では通知が出ない（原典 SC-011、2026-06-16 Update）。
- **AC-012**: 5 分以上かつ非表示/focus 外の Agent 完了・停止・異常で、分類された app 内通知と Project Switcher 未読バッジが表示される（原典 SC-012、2026-06-16 Update）。（一部置き換え、2026-12-27 に明記：プロジェクトを切り替える欄の未読の印は無く、未読はお知らせのベルと一覧に出す（5 分以上動いた担当が、見ていない間に終わった時に知らせることは有効）。FR-024 の廃止、specs/gui/notification-toast-center.md FR-009・FR-033）
- **AC-013**: Notification permission が granted でない場合でも app 内 toast と未読バッジで機能が成立する（原典 SC-013、2026-06-16 Update）。（一部置き換え、2026-12-27 に明記：プロジェクトを切り替える欄の未読の印は無く、未読はお知らせのベルに出す（通知の許可が無くても、右下の札とお知らせの一覧で分かることは有効）。specs/gui/notification-toast-center.md FR-009・FR-027・FR-038）
- **AC-014**: 単一の `Projects ▾` から switch / reopen recent / Open Folder / Clone がすべて成立する（原典 SC-014、2026-06-17 Update）。（廃止済み：設計正本 #7007 項目 1 の決定「アプリ内タブは採用しない」により、この行のうち「アプリ内タブ」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **AC-015**: Open Project split button 撤去後も Clone from GitHub に常時到達でき、Issue #2684 の到達性 goal を回帰させない（原典 SC-015、2026-06-17 Update）。
- **AC-016**: `Cmd+O` / `Ctrl+O` で Open Folder を一発起動でき、取り込みアクションの語句が picker と統合メニューで一貫する（原典 SC-016、2026-06-17 Update）。（2026-12-26 一部置き換え：一押しで開くのは、プロジェクトを足す画面）
- **AC-017**: 入れ物のフォルダーごと見えないプロジェクトと、空のマウント先にあったプロジェクトは、起動後も一覧に残る。消したフォルダーのプロジェクトは一覧から外れる（FR-027。検証方法：自動テスト）。
- **AC-018**: フォルダーが動いた・消えたプロジェクトのページを開くと、理由、探した場所、「Open its folder…」と「Look again」が出る。入れ物が見えない時は、つなぐよう伝え、「Look again」が先に並ぶ。知らない key のページには、場所が出ない。別のプロジェクトに順番を取られたページも、待ったままにならない（FR-028。検証方法：`cargo test -p gwt project_route`、frontend のテスト、ブラウザのテスト）。
- **AC-019**: 開いていたプロジェクトのフォルダーを消して gwt を始め直すと、閉じたプロジェクトとして一覧に出て、その次に始めた時に外れる。作業の場所だけが消えたプロジェクトと、入れ物ごと見えないプロジェクトは、開いたままになる（FR-029。検証方法：自動テスト）。
- **AC-020**: フォルダーが見えない間も同じ住所で理由が出て、フォルダーが戻った後に「Look again」を押すと、そのプロジェクトが開く（FR-030。検証方法：自動テスト）。

## 非機能要件

- **NF-001**: tab 切替は同期的に完了し、UI 上の workspace 切替が即座に反映される（原典 NFR-001）。
- **NF-002**: tab/recent/active の保存は各 tab 操作後に自動実行される（原典 NFR-002）。
- **NF-003**: session file と workspace file は責務を分離し、複数プロジェクトの layout を単一ファイルに混在させない（原典 NFR-003）。

## 依存仕様

- ワークスペース永続化（#2020）：各タブの workspace 本体（`~/.gwt/projects/<repo-hash>/workspace.json`）の owner。起動時は本仕様が `session.json` を読み込んだ後、各 tab の workspace を #2020 の `load_restored_workspace_state(project_root)` でロードする（未転記）。
- Canvas ワークスペース（#2008）：project tab が表示する workspace の owner（未転記・未判定）。

## 設計

永続化モデル（原典「実装詳細」節）：

```text
PersistedSessionState
  ├── tabs: Vec<PersistedSessionTabState>
  │     ├── id: String (project-{UUID})
  │     ├── title: String
  │     ├── project_root: PathBuf
  │     └── kind: ProjectKind { Git | Bare | NonRepo }
  ├── active_tab_id: Option<String>
  └── recent_projects: Vec<RecentProjectEntry>
        ├── path: PathBuf
        ├── title: String
        └── kind: ProjectKind
```

保存境界：

- `~/.gwt/session.json` は本仕様の owner。
- `~/.gwt/projects/<repo-hash>/workspace.json` は #2020 の owner。
- frontend に送る `AppStateView` / `ProjectTabView` は従来どおり workspace を含むが、backend では session file と workspace file を合成して生成する。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #2013 から転記。本体（2026-06-16）に 2026-06-16 Update と 2026-06-17 Update を含む。FR-012／AC-006 が FR-018／AC-010 で置き換えられたことを各所に注記した。
- v7 r1（2026-12-26、#7007、全体のモックの反映）：意味変更。0 タブの画面の取り込みのボタンを、「プロジェクトを開く」への入り口に替えた（FR-026）。
- v2 r1（2026-12-10、#8149）：設計正本 #7007 で廃止・不採用と決まった機能に関わる要件 9 行に「廃止済み」と明記した（行の全体ではなく、当該の機能に関わる部分が対象）（オーナー裁定 2026-12-10「削除も履歴への分離もせず、廃止済みと明記して仕様に残す」）。対象：FR-004、FR-005、FR-013、FR-016、FR-023、FR-024、AC-001、AC-009、AC-014。文面は変えていない。
- v3 r1（2026-12-25、#8153）：最近のプロジェクトから外す条件（FR-027・AC-017）を定めた。
- v4 r1（2026-12-26、#7007）：意味変更。フォルダーが動いた・消えたプロジェクトで、理由と次にすることを出すようにした（FR-028〜FR-030、AC-018〜AC-020）。同じ日に作った 2 つの形を 1 つにまとめた。
- v5 r1（2026-12-26、#7007）：意味変更。`Cmd+O` / `Ctrl+O` は、プロジェクトを足す 1 つの画面へ進む（FR-025・AC-016。中身は specs/gui/first-run-setup.md FR-044）。
- v6 r1（2026-12-26、#7007）：意味変更。閉じたプロジェクトが13件目から一覧と検索に出なくなっていたので、残す数を 200 件にした（FR-007）。
- v7 r2（2026-12-27、#8149）：意味を変えない整理。今の決定で古くなった受け入れ基準 4 件に、置き換えの印を付けた（廃止 2 件：AC-007、AC-008。一部置き換え 2 件：AC-012、AC-013）。文面は変えていない。
