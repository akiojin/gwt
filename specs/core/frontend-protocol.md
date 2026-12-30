---
id: frontend-protocol
title: フロントエンドプロトコル — WebSocket イベント契約・トランスポート・状態同期
area: core
version: 5
revision: 1
status: current
depends_on: []
issues:
  - 2012
supersedes_issues:
  - 2012
---

# フロントエンドプロトコル — WebSocket イベント契約・トランスポート・状態同期

> 転記注記：出典は Issue #2012 のコメントに格納された SPEC 本体（`artifact:spec`、issuecomment-4249624532）。本体に US-10／US-11 の各節と 2026-05-25／05-28（2件）／06-01／06-04／07-06 の各 Amendment を含む。原典の成功基準 SC-001〜SC-037 は AC-001〜AC-037 へ、NFR-001〜NFR-008 は NF-001〜NF-008 へ対応づけた。FR-001〜FR-085 は原典 ID を保持する。原典の plan 成果物（Phase 0〜11）は転記対象外。
>
> 差異注記：FR-006 と FR-033 は WindowPreset の一覧に `memo` を含むが、Memo ウィンドウは #2016（2026-05-07 判断）で製品面から除去され、`memo` は legacy workspace JSON の互換値（deserialize 専用）としてのみ残る。内容は原文どおり転記し、ここに差異を記録する。
>
> 原典の artifact には SC-010 の直後に重複した断片（SC-010 末尾の繰り返し）が含まれていた。転記では SC-010 を1回だけ記載した。また US-2 のシナリオ番号は原典で 1・2・3・5・4 の順に振られていたため、出現順のまま 1〜5 に振り直した。

## 目的と対象範囲

本仕様は、gwt の現行 GUI runtime の WebSocket プロトコル（イベント契約・トランスポート・状態同期）を定義する。バックエンド境界は `crates/gwt/src/protocol.rs` と `crates/gwt/src/main.rs`、frontend asset は `crates/gwt/web/index.html` である。バックエンドはワークスペース状態・ターミナルプロセス・ファイルツリー・ブランチ一覧・Launch Wizard を管理し、フロントエンドはユーザー操作をイベントとして送信し、バックエンドからの状態更新を受信して描画する。

プロトコルは JSON ベースの tagged union（`serde(tag = "kind", rename_all = "snake_case")`）で設計されており、フロントエンドからバックエンドへの `FrontendEvent`（17 種）とバックエンドからフロントエンドへの `BackendEvent`（10 種）で構成される。ターミナル出力・スナップショットのバイナリデータは base64 エンコーディングで JSON に埋め込まれる。

マルチクライアント対応として、同一バックエンドに複数の WebSocket クライアントが接続可能であり、イベントは Broadcast（全クライアント）または Client（特定クライアント）にディスパッチされる。

現行コードでは `embedded_web_*` 系の frontend behavior contract test が `crates/gwt/src/main.rs` に置かれているため、本仕様は event schema だけでなく repo browser / canvas 境界や clipboard / focus など protocol に依存する frontend behavior contract も owner とする。

## 対象外

- 各ウィンドウの GUI 振る舞いそのもの（各ウィンドウ SPEC の範囲。本仕様は wire 契約と protocol に依存する frontend behavior contract を持つ）。
- repo browser の UX（#2009 が owner。本仕様は cross-surface の wheel/event contract を持つ）。

## 用語

- **FrontendEvent / BackendEvent**：WebSocket 上のイベント型。`serde(tag = "kind", rename_all = "snake_case")` の internally tagged union。
- **fast-path**：`TerminalInput` を tao event loop を経由せず PTY writer へ直接書き込む配送経路（FR-046〜FR-049）。
- **delivery class**：イベントの配送方針の分類（`streamed`, `idempotent_latest`, `snapshot`, `ephemeral_status`, `error`, `best_effort_daemon`）。
- **tombstone**：nullable singleton state の「現在は存在しない」ことを明示する payload（例：`LaunchWizardState` の `wizard: null`）。

## 振る舞い

### US-1: フロントエンド初期同期 (P0) -- planned

フロントエンドとして、WebSocket 接続後に `FrontendReady` を送信すると、現在のアプリケーション状態（タブ一覧・ウィンドウ配置・ターミナルスナップショット・Launch Wizard 状態）を受信できる。これにより、ページリロードやブラウザタブ追加時に即座に正しい画面を表示できる。

1. Given: バックエンドが起動済みで、プロジェクトタブとウィンドウが存在する / When: フロントエンドが WebSocket 接続を確立し `{"kind": "frontend_ready"}` を送信する / Then: バックエンドは接続したクライアントのみに以下を返す：`WorkspaceState`（全タブ・全ウィンドウ・最近のプロジェクト一覧）、各プロセスウィンドウの `TerminalStatus`（status + detail）、各実行中ターミナルの `TerminalSnapshot`（base64 エンコードされたスクリーン内容）、アクティブな Launch Wizard があれば `LaunchWizardState`。
2. Given: バックエンドにターミナルウィンドウが存在するが、スクリーン内容が空の場合 / When: フロントエンドが `FrontendReady` を送信する / Then: 空のスナップショットは送信されず、`WorkspaceState` と `TerminalStatus` のみ返される。
3. Given: 実行中ターミナルの右端付近に wide glyph を含む行があり、直前に narrower width への geometry 同期が起きている / When: 新しいクライアントが `FrontendReady` を送り `TerminalSnapshot` を受信する / Then: バックエンドは snapshot 生成で panic せず、収まらない trailing wide glyph は省略されてもよい。

### US-2: ウィンドウライフサイクル管理 (P0) -- planned

ユーザーとして、フロントエンドからウィンドウの作成・フォーカス・ジオメトリ変更・クローズを行うと、バックエンドが状態を更新し、全クライアントに `WorkspaceState` をブロードキャストする。

1. Given: アクティブなプロジェクトタブが存在する / When: フロントエンドが `{"kind": "create_window", "preset": "shell"}` を送信する / Then: バックエンドは新しいウィンドウを作成し、プロセスウィンドウの場合は PTY を起動し、全クライアントに `WorkspaceState` をブロードキャストする。プロセス起動時には `TerminalStatus` もブロードキャストされる。
2. Given: ウィンドウ "tab1::shell-1" が存在する / When: フロントエンドが `{"kind": "focus_window", "id": "tab1::shell-1"}` を送信する / Then: バックエンドはフォーカスを切り替え、z_index を更新し、全クライアントに `WorkspaceState` をブロードキャストする。
3. Given: ウィンドウ "tab1::shell-1" が存在する / When: フロントエンドが `{"kind": "update_window_geometry", "id": "tab1::shell-1", "geometry": {...}, "cols": 80, "rows": 24}` を送信する / Then: バックエンドはジオメトリを更新し、ターミナルウィンドウの場合は PTY のサイズも変更し、全クライアントに `WorkspaceState` をブロードキャストする。
4. Given: ターミナルの右端付近に wide glyph を含む行が存在する / When: フロントエンドが narrower width を含む `update_window_geometry` を送信する / Then: バックエンドは vt100 画面状態を安全に narrower width へ移し、後続の `TerminalSnapshot` / redraw / erase で panic しない。
5. Given: ウィンドウ "tab1::shell-1" が存在する / When: フロントエンドが `{"kind": "close_window", "id": "tab1::shell-1"}` を送信する / Then: バックエンドはウィンドウを削除し、関連する PTY プロセスを終了し、全クライアントに `WorkspaceState` をブロードキャストする。

### US-3: ターミナル入出力ストリーミング (P0) -- planned

ユーザーとして、フロントエンドでキー入力を行うと PTY プロセスに転送され、PTY からの出力が base64 エンコードされてリアルタイムにフロントエンドへ配信される。

1. Given: ターミナルウィンドウ "tab1::shell-1" が Running 状態 / When: フロントエンドが `{"kind": "terminal_input", "id": "tab1::shell-1", "data": "ls\n"}` を送信する / Then: バックエンドは PTY プロセスの stdin にデータを書き込む。
2. Given: ターミナルウィンドウ "tab1::shell-1" の PTY プロセスが出力を生成する / When: PTY から stdout データが読み取られる / Then: バックエンドは全クライアントに `{"kind": "terminal_output", "id": "tab1::shell-1", "data_base64": "<base64>"}` をブロードキャストする。
3. Given: ターミナルウィンドウ "tab1::shell-1" の PTY プロセスが終了する / When: プロセスの終了が検出される / Then: バックエンドは全クライアントに `TerminalStatus`（status: "exited"、detail: 終了コード情報）と更新された `WorkspaceState` をブロードキャストする。

### US-4: プロジェクトタブ操作 (P0) -- planned（廃止済み：設計正本 #7007 項目 1 の決定「アプリ内タブは採用しない」により、この行のうち「アプリ内タブ」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）

ユーザーとして、プロジェクトタブの選択・追加・クローズを行い、各タブが独立したワークスペース（ウィンドウ群とビューポート）を持つ。

1. Given: 複数のプロジェクトタブが存在する / When: フロントエンドが `{"kind": "select_project_tab", "tab_id": "project-2"}` を送信する / Then: バックエンドはアクティブタブを切り替え、全クライアントに `WorkspaceState` をブロードキャストする。（廃止済み：設計正本 #7007 項目 1 の決定「アプリ内タブは採用しない」により、この行のうち「アプリ内タブ」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
2. Given: プロジェクトタブ一覧の「最近のプロジェクト」にパスが表示されている / When: フロントエンドが `{"kind": "reopen_recent_project", "path": "/Users/user/project"}` を送信する / Then: バックエンドは指定パスのプロジェクトをタブとして開き、全クライアントに `WorkspaceState` をブロードキャストする。（廃止済み：設計正本 #7007 項目 1 の決定「アプリ内タブは採用しない」により、この行のうち「アプリ内タブ」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
3. Given: フロントエンドでプロジェクト追加 UI を開く / When: フロントエンドが `{"kind": "open_project_dialog"}` を送信する / Then: バックエンドはネイティブのフォルダ選択ダイアログを表示し、選択されたパスでプロジェクトタブを作成する。（廃止済み：設計正本 #7007 項目 1 の決定「アプリ内タブは採用しない」により、この行のうち「アプリ内タブ」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
4. Given: プロジェクトタブ "project-2" が存在する / When: フロントエンドが `{"kind": "close_project_tab", "tab_id": "project-2"}` を送信する / Then: バックエンドはタブと関連ウィンドウ・プロセスを全て終了し、全クライアントに `WorkspaceState` をブロードキャストする。（廃止済み：設計正本 #7007 項目 1 の決定「アプリ内タブは採用しない」により、この行のうち「アプリ内タブ」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）

### US-5: ビューポート・配置操作 (P1) -- planned

（廃止、2026-12-26 に明記：自由配置のキャンバスは無い。画面は固定の並びである（設計正本 #7007）。削除せず明記して残す）

ユーザーとして、キャンバスのビューポート（パン・ズーム）を更新したり、ウィンドウを自動配置（Tile / Stack）したりできる。

1. Given: アクティブなプロジェクトタブが存在する / When: フロントエンドが `{"kind": "update_viewport", "viewport": {"x": 100.0, "y": -50.0, "zoom": 1.5}}` を送信する / Then: バックエンドはビューポート状態を更新し、永続化する。
2. Given: 複数のウィンドウが存在する / When: フロントエンドが `{"kind": "arrange_windows", "mode": "tile", "bounds": {"x": 0, "y": 0, "width": 1920, "height": 1080}}` を送信する / Then: バックエンドは指定 bounds 内でウィンドウをグリッド配置し、全クライアントに `WorkspaceState` をブロードキャストする。
3. Given: 複数のウィンドウが存在する / When: フロントエンドが `{"kind": "arrange_windows", "mode": "stack", "bounds": {...}}` を送信する / Then: バックエンドはウィンドウをオフセット付きで重ねて配置し、全クライアントに `WorkspaceState` をブロードキャストする。

### US-6: フォーカスサイクル (P1) -- planned

ユーザーとして、キーボードショートカットでウィンドウ間のフォーカスを前後に巡回できる。

1. Given: 複数のウィンドウが存在し、一つがフォーカスされている / When: フロントエンドが `{"kind": "cycle_focus", "direction": "forward", "bounds": {...}}` を送信する / Then: バックエンドは z_index 順で次のウィンドウにフォーカスを移動し、全クライアントに `WorkspaceState` をブロードキャストする。
2. Given: 複数のウィンドウが存在する / When: フロントエンドが `{"kind": "cycle_focus", "direction": "backward", "bounds": {...}}` を送信する / Then: バックエンドは z_index 順で前のウィンドウにフォーカスを移動する。

### US-7: ファイルツリー操作 (P1) -- planned

（廃止、2026-12-26 に明記：ファイルツリーの窓は無い。ファイルはリポジトリの画面で見る。後継は specs/gui/repository-browser-window.md。削除せず明記して残す）

ユーザーとして、FileTree ウィンドウでリポジトリのディレクトリ内容を閲覧できる。

1. Given: FileTree ウィンドウ "tab1::file-tree-1" が存在する / When: フロントエンドが `{"kind": "load_file_tree", "id": "tab1::file-tree-1", "path": null}` を送信する / Then: バックエンドはプロジェクトルートのエントリ一覧を返す `FileTreeEntries` イベントをブロードキャストする。
2. Given: FileTree ウィンドウが存在する / When: フロントエンドが `{"kind": "load_file_tree", "id": "tab1::file-tree-1", "path": "src"}` を送信する / Then: バックエンドは指定サブディレクトリのエントリ一覧を返す。
3. Given: 存在しないパスが指定された場合 / When: フロントエンドが不正なパスで `load_file_tree` を送信する / Then: バックエンドは `FileTreeError` イベントを返す。

### US-8: ブランチ一覧と Launch Wizard (P1) -- planned

ユーザーとして、Branches ウィンドウでブランチ一覧を取得し、選択したブランチで Launch Wizard を起動してエージェントウィンドウを作成できる。

1. Given: Branches ウィンドウ "tab1::branches-1" が存在する / When: フロントエンドが `{"kind": "load_branches", "id": "tab1::branches-1"}` を送信する / Then: バックエンドはまず `phase: "inventory"` の `BranchEntries` を返し、cleanup metadata 解決後に `phase: "hydrated"` の `BranchEntries` を返す。
2. Given: Branches ウィンドウが存在し、ブランチ "feature/test" が利用可能 / When: フロントエンドが `{"kind": "open_launch_wizard", "id": "tab1::branches-1", "branch_name": "feature/test"}` を送信する / Then: バックエンドは Launch Wizard を初期化し、`LaunchWizardState` イベントをブロードキャストする。
3. Given: Launch Wizard がアクティブ / When: フロントエンドが `{"kind": "launch_wizard_action", "action": {"Submit": {}}}` を送信する / Then: バックエンドはウィザード設定に基づいてエージェントウィンドウを作成し、`WorkspaceState` と `LaunchWizardState`（wizard: null）をブロードキャストする。
4. Given: ブランチ一覧取得に失敗する場合 / When: フロントエンドが `load_branches` を送信する / Then: バックエンドは `BranchError` イベントを返す。

### US-9: 入力 latency が出力負荷から独立 (P0) -- implemented (#2087)

ユーザーとして、複数のターミナルウィンドウ（Codex / Claude / Shell 等）が同時に大量の stdout バーストを出している状況でも、アクティブペインへのキー入力が詰まらずに PTY へ即時到達してほしい。

1. Given: 複数のターミナルウィンドウが同時に高頻度の stdout バースト（TUI 再描画相当）を生成している / When: ユーザーがいずれかのペインにキーを打鍵する / Then: `FrontendEvent::TerminalInput` は単一 tao event loop 上の `UserEvent::RuntimeOutput` FIFO の後方にキューイングされず、WebSocket 受信 tokio async task から lock-free PTY writer registry 経由で対象 pane の PTY writer へ直接書き込まれる。
2. Given: ユーザーが打鍵したときに PTY writer registry に該当 window_id が登録されていない（未起動・起動競合・停止直後）/ When: fast-path が registry miss を検知する / Then: 従来の `UserEvent::Frontend` proxy → `terminal_input_events` → `pane.lock()` → `pty.write_input` 経路に fallback し、未知 runtime の場合は既存の挙動どおり空のイベントリストが返る。
3. Given: fast-path で PTY write が I/O エラーを返した / When: WS 受信 task がエラーを検知する / Then: 同一の `FrontendEvent::TerminalInput` を event loop に転送して `handle_runtime_status(Error)` によるエラー broadcast 経路に合流させる。

### US-10: Event delivery policy catalog (P0) -- planned

ユーザーとして、GUI の状態同期・ターミナル出力・daemon 経由イベントがそれぞれ適切な配送方針で扱われ、イベント追加時に順序保証・latest-wins・best-effort の違いが実装者の記憶に依存しないことを期待する。

1. Given: `BackendEvent` に新しい variant または high-risk state event が追加される / When: protocol contract test が実行される / Then: その event kind には `streamed`, `idempotent_latest`, `snapshot`, `ephemeral_status`, `error`, `best_effort_daemon` のいずれかの delivery class と backpressure policy が明示される。
2. Given: WebSocket inbound queue に `terminal_output` と `workspace_state` が同一 frame 内で溜まる / When: frontend dispatcher が flush する / Then: streamed event は到着順を維持し、idempotent event は最新値に collapse され、streamed event が idempotent render の後ろで遅延しない。
3. Given: Workspace / Active Work / Runtime Hook のように複数 UI surface を更新する mutation が発生する / When: backend が outbound events を組み立てる / Then: required surface set が単一 orchestration helper で生成され、`WorkspaceState` と `ActiveWorkProjection` の片方だけを送り忘れる partial emission を contract test が検出できる。

### US-11: Developers can attach arbitrary regular files to an Agent by dropping them on the terminal (P0)（2026-05-25 Amendment）

As a developer, I want to drop text, image, archive, and binary files onto a Codex / Claude / Agent terminal so the running agent receives a stable file reference it can read.

背景：現在の GUI は Agent terminal への image paste をサポートし、clipboard image bytes を worktree 配下に保存して agent-visible な file reference を terminal に注入する。ユーザーは image だけでなく任意の regular file でも同じ workflow が必要である。Browser drag-and-drop は dropped file の名前と bytes を公開するが、信頼できる元の絶対パスは公開しない。Native WebView drag-and-drop は host runtime 経由で local file paths を提供できる。そのため本機能は1つのユーザー体験を2つの取得経路で定義する：利用可能な場合は native path reference、browser file bytes しか得られない場合は inline upload fallback。

1. Given an Agent terminal window is running in native WebView, when the user drops one or more regular files onto the terminal body, then gwt injects a single-line file reference into that terminal without copying host-visible files unnecessarily.
2. Given the same Agent terminal is accessed through browser/headless mode, when the user drops one or more regular files, then gwt stores the uploaded bytes under the active worktree and injects agent-visible file references.
3. Given an Agent session runs in Docker or any runtime whose agent-visible project root differs from the host worktree path, when a dropped file must be copied into the worktree, then the injected path uses the agent-visible project root rather than the host-only path.
4. Given a dropped file is a directory, missing path, unreadable path, or an inline payload above the configured attachment size limit, when the drop is processed, then gwt does not inject a partial or misleading terminal input and records a recoverable diagnostic.
5. Given existing image paste behavior, when a user pastes an image, then the current image-specific prompt text and storage compatibility remain intact while sharing the new attachment storage primitives internally.

### Browser Agent-window file drop regression（2026-05-28 Amendment）の受け入れシナリオ

背景：generic file-drop attachment 機能は browser/headless inline upload path を既に定義しているが、browser 実装は DOM drop handlers を terminal root にだけ配線している。実際にはユーザーは表示されている Agent window body や chrome 隣接の terminal area にファイルを drop して無反応になる。browser drag-and-drop は信頼できる元の絶対パスを公開できないため、この regression は既存の inline upload contract を維持し、frontend の hit area と failure feedback を拡張する。

1. Given a running Codex / Claude / Agent window is accessed through the browser UI, when the user drops one or more regular files anywhere inside that Agent window body, then gwt sends the existing `attach_files` event with inline bytes and the backend stores them under `.gwt/drop-files/` before injecting agent-visible paths into the terminal.
2. Given the user drops a file onto a Shell or other non-Agent terminal window, when the browser drop is handled, then gwt does not send `attach_files` and shows a failure alert instead of silently doing nothing.
3. Given browser file reading fails, the selection is empty, or the frontend size/count guard rejects the drop, when the drop is handled, then gwt shows a failure alert and does not inject a partial terminal input.
4. Given existing terminal text selection, Kanban D&D, and window-tab docking, when the user performs those gestures, then the Agent-window file drop handler does not intercept non-file drags or unrelated drop targets.

### Unified drop-file storage and visible attachment progress（2026-05-28 Amendment）の受け入れシナリオ

背景：browser Agent-window file drop regression fix は基本的な D&D 挙動を復旧したが、follow-up UX review で3つの残件が見つかった。第一に、image paste は依然として新 image を `.gwt/paste-images/` に保存し `Image file: /.../.gwt/paste-images/...` のような絶対パスを注入する一方、generic file D&D は `.gwt/drop-files/` に保存する。第二に、browser D&D は inline/base64 JSON payload と固定の frontend limits を使うため、大きいファイルが拒否されるか payload 全体をメモリに materialize する必要がある。第三に、大きいファイルが upload または worktree へ copy される間、terminal input が現れるまで UI が idle に見える。設計は `.gwt/drop-files/` を D&D と paste の単一の worktree-local attachment staging area とする。`.gwt/` は gwt-managed な `.git/info/exclude` block に既に書かれているため、そこに stage されたファイルは worktree と一緒に破棄でき、別途 cleanup path は不要である。Browser upload は file body を backend へ stream し、browser UI に upload/copy progress を表示しなければならない。

1. Given a user pastes an image into a running Agent terminal, when gwt saves the image, then the saved file is created under `.gwt/drop-files/` and the injected prompt uses a relative path such as `Image file: .gwt/drop-files/<file>`.
2. Given a user drops a local file in Host runtime native mode, when the active agent can read the worktree, then gwt copies the file into `.gwt/drop-files/` and injects only the relative staged path, never the original absolute host path.
3. Given a user drops or pastes a large file in the browser UI, when the upload takes noticeable time, then the browser displays attachment progress and does not show the previous fixed-size rejection alert.
4. Given upload, copy, or attach fails, when no complete staged file can be attached, then gwt shows an error state and does not inject a partial terminal prompt.
5. Given `.git/info/exclude` contains the gwt-managed `.gwt/` pattern, when a worktree containing `.gwt/drop-files/` is removed by Git, then ignored staged attachment files do not block removal.

### FrontendReady nullable singleton recovery（2026-06-01 Amendment）の受け入れシナリオ

背景：重い launch や terminal output burst により、遅い WebSocket client が bounded な `ClientHub` queue から evict され再接続することがある。再接続 path は input latency とメモリ上限を守るための想定挙動だが、recovery snapshot は authoritative でなければならない。そのため nullable singleton UI surface には positive state だけでなく明示的な tombstone event が必要である。

1. Given a client missed a `LaunchWizardState` close event and reconnects, when it sends `FrontendReady`, then the backend replies to that client with `LaunchWizardState` carrying `wizard: null` so the stale Launch Wizard modal closes.
2. Given a Launch Wizard is still active when a client reconnects, when it sends `FrontendReady`, then the backend replies with the current `LaunchWizardState` carrying the active wizard.
3. Given the client event queue overflows under heavy output or launch processing, when the client reconnects, then the bounded queue behavior may disconnect the stale client but the reconnect sync must restore all latest-wins singleton surfaces without relying on the dropped frame.

### End-to-end attachment progress and Unicode filenames（2026-06-04 Amendment）の受け入れシナリオ

背景：Phase 8 は streaming browser upload と visible な attachment progress surface を追加したが、現在の progress は browser request body だけをカバーする。frontend が `attach_files` または `paste_image_uploaded` を送った後は、backend staging/copy と terminal injection が相関する acknowledgement なしに行われるため、attachment がまだ copy/inject 中でも UI が clear され得る。日本語ファイル名も、attachment staging の sanitization が ASCII-only で読み取れる Unicode basename 文字を除去するため認識しづらい。follow-up は `.gwt/drop-files/` を単一 staging area として維持しつつ、すべての drop/paste operation を browser upload から backend copy/staging、terminal injection まで観測可能にする。Progress は global toast ではなく対象 Agent window に anchor し、どの Agent がファイルを扱っているか識別できるようにする。

1. Given a user drops a large file onto a running Agent window, when the browser upload, backend staging/copy, and terminal injection run, then the target Agent window shows one correlated progress surface that advances through upload, staging, injecting, and attached states.
2. Given backend staging or terminal injection fails, when no complete prompt can be injected, then the target Agent window shows a failed state and gwt does not inject a partial terminal prompt.
3. Given a file named `資料 日本語.txt`, when it is dropped or uploaded into an Agent window, then the staged `.gwt/drop-files/` path and injected prompt preserve a readable Unicode basename while still preventing path traversal and unsafe control characters.
4. Given multiple Agent windows are visible, when files are dropped on one window, then only that window shows the progress for the matching operation.
5. Given an older frontend sends attachment events without an operation id, when the backend processes them, then existing attachment behavior continues and no protocol failure occurs.

### Agent input latency trace split and echo SLA（2026-07-06 Amendment）の受け入れシナリオ

背景：Agent window が大量の `terminal_output` / `workspace_state` / `active_work_projection` を受けているとき、キー入力が数十秒遅れる、または入力を受け付けていないように見えるケースがある。既存 US-9 / FR-046〜049 / AC-008（原典 SC-008）は `TerminalInput` が tao event loop FIFO に詰まらず PTY writer へ到達することを定義済みだが、ユーザー体感では PTY 到達と visible echo 表示を分離して観測できないと原因分類できない。本 amendment は `TerminalInput` wire schema を変更せず、frontend `terminal.onData`、WebSocket recv/fast-path、`terminal_output` receive/flush、xterm write/visible echo を同一入力試行として分類できる trace と regression coverage を追加する。SPEC-2008 / SPEC-1919 は terminal host/runtime 関連参照で、主 owner は本仕様の WebSocket dispatch/backpressure contract とする。

1. Given 複数 Agent / terminal window が高頻度 `terminal_output` と idempotent state broadcast を受けている, When ユーザーが active Agent window にキー入力する, Then `onData -> ws_recv -> fast_path_write` の PTY 到達 latency と `onData -> visible echo` の表示 latency が別メトリクスとして記録され、どちらが詰まったか分類できる。
2. Given 合成負荷 Playwright が `terminal_output`, `workspace_state`, `active_work_projection` を大量注入する, When テストが入力を発生させる, Then PTY 到達は fallback 常態化なしで bounded latency に収まり、echo 表示も数十秒単位で遅れない。
3. Given fast-path が registry miss / write error / lock poison で fallback する, When latency trace を確認する, Then fallback は入力試行と関連付けられ、失敗分類が UI echo 遅延と混同されない。
4. Given 実アプリで Agent window が大量出力中, When 手動 smoke を実行する, Then `gwt_input_trace` と saved UI trace を採取し、合成負荷の結果と同じ分類軸で確認できる。

### エッジケース

- **不正な JSON**：フロントエンドから不正な JSON またはスキーマ不一致のメッセージを受信した場合、バックエンドはエラーをログに記録し、接続を切断しない。該当メッセージは無視される。
- **存在しないウィンドウ ID**：`terminal_input`, `focus_window`, `close_window` 等で存在しない ID が指定された場合、空のイベントリストを返す（エラーイベントは発生しない）。
- **存在しないタブ ID**：`select_project_tab` で存在しない ID が指定された場合、変更なしで `WorkspaceState` をブロードキャストする。
- **プロジェクトオープン失敗**：ディレクトリが存在しない場合やアクセス権がない場合、`ProjectOpenError` イベントがブロードキャストされる。
- **WebSocket 切断**：クライアントが切断した場合、`ClientHub.unregister()` でクライアントを除去し、他クライアントへの配信に影響しない。
- **ターミナル出力の base64 サイズ**：大量出力時もバイト列全体を base64 エンコードして送信する。フロントエンドでのデコード失敗はフロントエンド側の責務。
- **FrontendReady の重複送信**：同一クライアントが複数回 `FrontendReady` を送信した場合、毎回スナップショットを含む完全な同期レスポンスが返される（冪等）。
- **Launch Wizard の同時操作**：Launch Wizard はアプリケーション全体で 1 つのみアクティブ。新しい Wizard を開くと既存の Wizard が置き換えられる。
- **ファイルツリーのパストラバーサル**：`../` 等でリポジトリルート外にアクセスしようとするパスは `PermissionDenied` エラーとして拒否される。
- **BranchEntries の phase 遷移**：1 回の `load_branches` 要求に対する `BranchEntries.phase` は `inventory` → `hydrated` の単調遷移とし、inventory 後の失敗は `BranchError` で補足する。
- **TerminalInput fast-path / fallback 切替**：PTY writer registry への登録と解除は pane 起動・停止・`handle_runtime_status` の未知 runtime 経路で一貫して同期される。fast-path が registry miss / write error / registry lock poisoned のいずれかを検知した場合のみ proxy fallback に切替え、エラー処理は既存経路（`handle_runtime_status`）が担当する。
- **fast-path 経路の観測**：`RUST_LOG=gwt_input_trace=debug` で `ws_recv` / `fast_path_write` / `fast_path_miss` / `fast_path_write_err` / `fast_path_lock_poisoned` / `ws_dispatch`（fallback）の各 stage を layer 別に確認できる。
- Browser `File.name` can contain only a basename and must never be treated as an absolute path（2026-05-25 Amendment）。
- Empty file attachments are allowed and still produce a readable copied file when inline bytes are available（2026-05-25 Amendment）。
- Dropping multiple files where any item is invalid fails the whole drop for v1; no partial prompt is injected（2026-05-25 Amendment）。
- Directory drop and recursive import are out of scope for this amendment（2026-05-25 Amendment）。

## 機能要件

### FrontendEvent（フロントエンド → バックエンド、17 種）

> 2026-12-25 補足：この節の一覧は、転記のとき（初めの 27 種）のままで、いまの全件ではない。イベントの全件は `crates/gwt/src/protocol.rs` を正とし、本仕様は個々のイベントの追加では改版しない。

- **FR-001**: `FrontendReady` — ペイロードなし。フロントエンドが接続後に送信し、初期同期を要求する。バックエンドはリクエスト元クライアントのみに `WorkspaceState`, `TerminalStatus`, `TerminalSnapshot`, `LaunchWizardState` を返す。
- **FR-002**: `OpenProjectDialog` — ペイロードなし。ネイティブのフォルダ選択ダイアログを表示し、選択されたパスでプロジェクトタブを追加する。ダイアログキャンセル時はイベントなし。（廃止済み：設計正本 #7007 項目 1 の決定「アプリ内タブは採用しない」により、この行のうち「アプリ内タブ」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-003**: `ReopenRecentProject` — ペイロード：`path: String`。最近のプロジェクト一覧から選択されたパスでプロジェクトタブを再オープンする。（廃止済み：設計正本 #7007 項目 1 の決定「アプリ内タブは採用しない」により、この行のうち「アプリ内タブ」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-004**: `SelectProjectTab` — ペイロード：`tab_id: String`。アクティブなプロジェクトタブを切り替える。（廃止済み：設計正本 #7007 項目 1 の決定「アプリ内タブは採用しない」により、この行のうち「アプリ内タブ」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-005**: `CloseProjectTab` — ペイロード：`tab_id: String`。指定タブとその全ウィンドウ・プロセスを終了する。（廃止済み：設計正本 #7007 項目 1 の決定「アプリ内タブは採用しない」により、この行のうち「アプリ内タブ」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-006**: `CreateWindow` — ペイロード：`preset: WindowPreset`。アクティブタブに新しいウィンドウを作成する。WindowPreset は `shell`, `claude`, `codex`, `agent`, `file_tree`, `branches`, `settings`, `memo`, `profile`, `logs`, `issue`, `spec`, `board`, `pr` のいずれか（差異注記：`memo` は #2016 で除去済みで legacy 互換値としてのみ残る）。（2026-12-25 補足：`file_tree`・`memo`・`pr` は、保存済みの状態を読むためだけに残る値で、新しい窓は作らない。`spec` を含む窓の種類の現在の一覧は `crates/gwt/src/preset.rs` を正とする）
- **FR-007**: `FocusWindow` — ペイロード：`id: String`。ウィンドウ ID は `<tab_id>::<raw_id>` 形式。指定ウィンドウにフォーカスを移動し、z_index を最前面に更新する。
- **FR-008**: `CycleFocus` — ペイロード：`direction: FocusCycleDirection`, `bounds: WindowGeometry`。`direction` は `forward` または `backward`。z_index 順でフォーカスを巡回する。
- **FR-009**: `UpdateViewport` — ペイロード：`viewport: CanvasViewport`。キャンバスのパン・ズーム状態を更新する。`CanvasViewport` は `{x: f64, y: f64, zoom: f64}`。（廃止済み、2026-12-25 に明記：自由に置けるキャンバスと窓の自由な配置は廃止し、画面の配置は固定にした（#7007 の廃止一覧）。このイベントと型は、いまの `crates/gwt/src/protocol.rs` に無い。削除せず明記して残す）
- **FR-010**: `ArrangeWindows` — ペイロード：`mode: ArrangeMode`, `bounds: WindowGeometry`。`mode` は `tile`（グリッド配置）または `stack`（オフセット重ね配置）。`bounds` は配置対象の矩形領域。（廃止済み、2026-12-25 に明記：自由に置けるキャンバスと窓の自由な配置は廃止し、画面の配置は固定にした（#7007 の廃止一覧）。このイベントと型は、いまの `crates/gwt/src/protocol.rs` に無い。削除せず明記して残す）
- **FR-011**: `UpdateWindowGeometry` — ペイロード：`id: String`, `geometry: WindowGeometry`, `cols: u16`, `rows: u16`。ウィンドウの位置・サイズを更新し、ターミナルウィンドウの場合は PTY のサイズを `cols` x `rows` に変更する。（廃止済み、2026-12-25 に明記：自由に置けるキャンバスと窓の自由な配置は廃止し、画面の配置は固定にした（#7007 の廃止一覧）。このイベントと型は、いまの `crates/gwt/src/protocol.rs` に無い。削除せず明記して残す）
- **FR-012**: `CloseWindow` — ペイロード：`id: String`。ウィンドウの削除と関連プロセスの終了を行う。
- **FR-013**: `TerminalInput` — ペイロード：`id: String`, `data: String`。UTF-8 文字列を PTY プロセスの stdin に書き込む。
- **FR-014**: `LoadFileTree` — ペイロード：`id: String`, `path: Option<String>`。`path` が `null` の場合はプロジェクトルート、それ以外はルート相対パスのディレクトリエントリを取得する。（廃止済み、2026-12-25 に明記：File Tree の窓は撤去し、このイベントも通信から外した（specs/gui/file-tree-console-surface-removal.md FR-005）。ブランチ画面でファイルを読むための通信は、作るときに定める（gui/repository-browser-window FR-075・FR-076）。削除せず明記して残す）
- **FR-015**: `LoadBranches` — ペイロード：`id: String`。プロジェクトの Git ブランチ一覧を取得する。
- **FR-016**: `OpenLaunchWizard` — ペイロード：`id: String`, `branch_name: String`。Branches ウィンドウから Launch Wizard を開始する。
- **FR-017**: `LaunchWizardAction` — ペイロード：`action: LaunchWizardAction`。Launch Wizard の操作を送信する。`LaunchWizardAction` は `Select`, `Back`, `Cancel`, `SubmitText`, `ApplyQuickStart`, `FocusExistingSession`, `SetBranchMode`, `SetBranchType`, `SetBranchName`, `SetAgent`, `SetModel`, `SetReasoning`, `SetRuntimeTarget`, `SetDockerService`, `SetDockerLifecycle`, `SetVersion`, `SetExecutionMode`, `SetSkipPermissions`, `SetCodexFastMode`, `Submit` のいずれか。（一部置き換え、2026-12-25 に明記：人はモデルと推論を選ばない（オーナー決定 2026-12-25「人がモデル選択をする必要はないと思いました」）。`SetModel` と `SetReasoning` を画面から送る部分は廃止済み。実装にはまだ残っており、外すのは起動の画面の変更に合わせる。削除せず明記して残す）

### BackendEvent（バックエンド → フロントエンド、10 種）

> 2026-12-25 補足：この節の一覧は、転記のとき（初めの 27 種）のままで、いまの全件ではない。イベントの全件は `crates/gwt/src/protocol.rs` を正とし、本仕様は個々のイベントの追加では改版しない。

- **FR-018**: `WorkspaceState` — ペイロード：`workspace: AppStateView`。`AppStateView` は `{tabs: ProjectTabView[], active_tab_id: Option<String>, recent_projects: RecentProjectView[]}`。各 `ProjectTabView` は `{id, title, project_root, kind, workspace: WorkspaceView}`。`WorkspaceView` は `{viewport: CanvasViewport, windows: PersistedWindowState[]}`。（廃止済み：設計正本 #7007 項目 1 の決定「アプリ内タブは採用しない」により、この行のうち「アプリ内タブ」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-019**: `TerminalOutput` — ペイロード：`id: String`, `data_base64: String`。PTY プロセスからの差分出力を base64（standard alphabet、パディングあり）でエンコードした文字列。リアルタイムストリーミング用。
- **FR-020**: `TerminalSnapshot` — ペイロード：`id: String`, `data_base64: String`。vt100 スクリーンバッファの全内容を base64 エンコードした文字列。`FrontendReady` 時の初期同期と、`LoadTerminalSnapshots`（FR-089）への返事で使い、頼んだクライアントのみに送信する。snapshot 生成は直前の geometry shrink で right-edge wide glyph が収まらなくなった場合でも panic してはならず、収まらない glyph は省略されてもよい。
- **FR-021**: `TerminalStatus` — ペイロード：`id: String`, `status: WindowProcessStatus`, `detail: Option<String>`。`status` は `starting`, `running`, `ready`, `exited`, `error` のいずれか。`detail` はプロセスのコマンドライン情報や終了理由。
- **FR-022**: `FileTreeEntries` — ペイロード：`id: String`, `path: String`, `entries: Vec<FileTreeEntry>`。`FileTreeEntry` は `{name: String, path: String, kind: "directory" | "file"}`。ディレクトリ優先・アルファベット順にソート済み。（廃止済み、2026-12-25 に明記：File Tree の窓は撤去し、このイベントも通信から外した（specs/gui/file-tree-console-surface-removal.md FR-005）。ブランチ画面でファイルを読むための通信は、作るときに定める（gui/repository-browser-window FR-075・FR-076）。削除せず明記して残す）
- **FR-023**: `FileTreeError` — ペイロード：`id: String`, `path: String`, `message: String`。ファイルツリーの読み込みに失敗した場合のエラー。（廃止済み、2026-12-25 に明記：File Tree の窓は撤去し、このイベントも通信から外した（specs/gui/file-tree-console-surface-removal.md FR-005）。ブランチ画面でファイルを読むための通信は、作るときに定める（gui/repository-browser-window FR-075・FR-076）。削除せず明記して残す）
- **FR-024**: `BranchEntries` — ペイロード：`id: String`, `phase: "inventory" | "hydrated"`, `entries: Vec<BranchListEntry>`。`phase = "inventory"` は branch inventory の即時描画用、`phase = "hydrated"` は cleanup metadata 解決済み state を表す。`BranchListEntry` は `{name, scope: "local" | "remote", is_head, upstream: Option<String>, ahead: u32, behind: u32, last_commit_date: Option<String>, cleanup_ready: bool, cleanup: BranchCleanupInfo}` を含む。`BranchCleanupInfo` は `{availability: "safe" | "risky" | "blocked", execution_branch: Option<String>, merge_target: Option<{kind: "main" | "develop" | "gone", reference: String}>, upstream: Option<String>, blocked_reason: Option<"protected_branch" | "current_head" | "active_session" | "remote_tracking_without_local" | "unknown">, risks: Vec<"unmerged" | "remote_tracking">}` を含み、`merge_target.reference` は actual merge target ref を運び frontend copy で abstract label に丸めてはならない。repo browser contract に従って newest-first にソート済み。
- **FR-025**: `BranchError` — ペイロード：`id: String`, `message: String`。ブランチ一覧の取得に失敗した場合のエラー。
- **FR-026**: `ProjectOpenError` — ペイロード：`message: String`。プロジェクトのオープンに失敗した場合のエラー。
- **FR-027**: `LaunchWizardState` — ペイロード：`wizard: Option<Box<LaunchWizardView>>`。`null` の場合は Wizard が非アクティブ。`LaunchWizardView` はウィザードの全ステップ状態・選択肢・サマリーを含む。

### 共通型

- **FR-028**: `WindowGeometry` — `{x: f64, y: f64, width: f64, height: f64}`。キャンバス座標系でのウィンドウの位置とサイズ。（廃止済み、2026-12-25 に明記：自由に置けるキャンバスと窓の自由な配置は廃止し、画面の配置は固定にした（#7007 の廃止一覧）。このイベントと型は、いまの `crates/gwt/src/protocol.rs` に無い。削除せず明記して残す）
- **FR-029**: `CanvasViewport` — `{x: f64, y: f64, zoom: f64}`。デフォルト値は `{x: 0.0, y: 0.0, zoom: 1.0}`。（廃止済み、2026-12-25 に明記：自由に置けるキャンバスと窓の自由な配置は廃止し、画面の配置は固定にした（#7007 の廃止一覧）。このイベントと型は、いまの `crates/gwt/src/protocol.rs` に無い。削除せず明記して残す）
- **FR-030**: `ArrangeMode` — `"tile"` | `"stack"`。ウィンドウ自動配置のモード。（廃止済み、2026-12-25 に明記：自由に置けるキャンバスと窓の自由な配置は廃止し、画面の配置は固定にした（#7007 の廃止一覧）。このイベントと型は、いまの `crates/gwt/src/protocol.rs` に無い。削除せず明記して残す）
- **FR-031**: `FocusCycleDirection` — `"forward"` | `"backward"`。フォーカス巡回の方向。
- **FR-032**: `WindowProcessStatus` — `"starting"` | `"running"` | `"ready"` | `"exited"` | `"error"`。ウィンドウのプロセスライフサイクル状態。
- **FR-033**: `WindowPreset` — `"shell"` | `"claude"` | `"codex"` | `"agent"` | `"file_tree"` | `"branches"` | `"settings"` | `"memo"` | `"profile"` | `"logs"` | `"issue"` | `"spec"` | `"board"` | `"pr"`。14 種のウィンドウプリセット（差異注記：`memo` は #2016 で除去済みで legacy 互換値としてのみ残る）。（2026-12-25 補足：`file_tree`・`memo`・`pr` は、保存済みの状態を読むためだけに残る値で、新しい窓は作らない。`spec` を含む窓の種類の現在の一覧は `crates/gwt/src/preset.rs` を正とする）
- **FR-034**: `ProjectKind` — `"git"` | `"bare"` | `"non_repo"`。プロジェクトのリポジトリ種別。

### トランスポート

- **FR-035**: 全イベントは JSON テキストメッセージとして WebSocket フレームで送受信する。バイナリフレームは使用しない。
- **FR-036**: FrontendEvent / BackendEvent ともに `serde(tag = "kind", rename_all = "snake_case")` による internally tagged union でシリアライズする。discriminator フィールドは `"kind"`。
- **FR-037**: base64 エンコーディングは standard alphabet + パディング（`base64::engine::general_purpose::STANDARD`）を使用する。対象は `TerminalOutput.data_base64` と `TerminalSnapshot.data_base64`。

### ディスパッチ

- **FR-038**: `OutboundEvent` は `DispatchTarget::Broadcast`（全クライアント配信）または `DispatchTarget::Client(ClientId)`（特定クライアント配信）のいずれかのターゲットを持つ。
- **FR-039**: `FrontendReady` への応答（`WorkspaceState`, `TerminalStatus`, `TerminalSnapshot`, `LaunchWizardState`）は `DispatchTarget::Client` で接続要求元のみに送信する。
- **FR-040**: 状態変更を伴う操作（ウィンドウ作成/削除/移動、タブ操作、配置変更等）の `WorkspaceState` は `DispatchTarget::Broadcast` で全クライアントに送信する。
- **FR-041**: `TerminalOutput` は常に `DispatchTarget::Broadcast` で全クライアントに送信する。

### 接続管理

- **FR-042**: WebSocket エンドポイントは `GET /ws` で提供する。axum の `WebSocketUpgrade` でハンドシェイクする。
- **FR-043**: 各クライアント接続は UUID v4 で識別する。`ClientHub` が `HashMap<ClientId, mpsc::UnboundedSender<String>>` で管理する。
- **FR-044**: クライアントの切断（`Message::Close` 受信、WebSocket エラー、送信失敗）時に `ClientHub.unregister()` で登録を解除する。
- **FR-045**: 再接続時は新しいクライアント ID が割り当てられ、`FrontendReady` による完全同期で状態を復元する。サーバー側にセッション固定の仕組みはない。geometry shrink 直後の terminal でも再接続同期は panic せずに完了しなければならない。

### TerminalInput fast-path dispatch

- **FR-046**: WebSocket 受信 tokio async task は `FrontendEvent::TerminalInput` を専用 fast-path でディスパッチする。fast-path は lock-free な `PtyWriterRegistry`（`Arc<RwLock<HashMap<String, Arc<PtyHandle>>>>`）から window_id で `Arc<PtyHandle>` を取得し、tao event loop を経由せずに `PtyHandle::write_input` を直接呼び出す。
- **FR-047**: fast-path が registry miss（未登録 window_id）、`PtyHandle::write_input` エラー、または registry の `RwLock` poisoned のいずれかを検知した場合、同一の `FrontendEvent::TerminalInput` を従来どおり `UserEvent::Frontend` として proxy に送出し、`terminal_input_events` → `pane.lock()` → `pty.write_input` 経路および `handle_runtime_status` によるエラー処理に合流させる。
- **FR-048**: `PtyWriterRegistry` は pane lifecycle と一貫して同期される。pane 起動完了時に `Pane::shared_pty()` から得た `Arc<PtyHandle>` を登録し、`stop_window_runtime` および `handle_runtime_status` の未知 runtime fallback 経路で登録を解除する。登録/解除の順序は `runtimes.insert` の直前と `runtimes.remove` の直前で行い、fast-path が解放済みの PTY に書き込む窓を最小化する。
- **FR-049**: `Pane::shared_pty(&self) -> Arc<PtyHandle>` は pane の内部 `Arc<PtyHandle>` の clone を返す。この clone は `Mutex<Pane>` の guard を保持しないため、reader thread が `pane.lock()` で vt100 parse を行っている最中でも write 側は競合しない。

### Event delivery policy catalog

- **FR-050**: `BackendEvent` の配送方針は内部 catalog で定義し、wire JSON の `kind` / payload shape は変更しない。
- **FR-051**: frontend coalescing の分類は backend catalog と同じ語彙で検証され、`terminal_output` のような streamed event は coalescing 対象に含めない。
- **FR-052**: 複数 surface にまたがる backend mutation は named orchestration helper を優先し、direct `vec![workspace_state_broadcast()]` は単一 surface 更新または既存互換 path に限定する。

### Generic file drop attachments（2026-05-25 Amendment）

- **FR-053**: `FrontendEvent` must support a generic file attachment event for terminal windows. Each item must represent either a native host path or inline file bytes with filename, MIME type, size, and base64 data.
- **FR-054**: Native GUI mode must use the WebView host drag/drop signal to capture file paths and route them to the terminal under the drop point without relying on browser `File.name` as a path.
- **FR-055**: Browser/headless mode must use DOM drag/drop on terminal roots and send inline bytes for regular files because original absolute paths are not available from the web platform.
- **FR-056**: Backend attachment handling must only target active Agent terminal sessions. Non-agent terminal windows and unknown windows must ignore the event without injecting input.
- **FR-057**: Host native paths may be referenced directly only when they are valid regular files and the active agent can read the same host path. Otherwise, gwt must copy bytes into `.gwt/drop-files/` under the session worktree and inject the agent-visible copied path（注記：2026-05-28 Amendment の FR-067 で Host native 経路も copy へ統一された）。
- **FR-058**: Multiple attachments from one drop must be injected as one terminal input payload with no trailing newline, so the user can review or edit before submitting.
- **FR-059**: Attachment storage must sanitize filenames, avoid collisions with a generated token, and reject empty or over-limit inline payloads. The default inline/copy limit follows the existing binary content limit unless a later settings SPEC makes it configurable.
- **FR-060**: Terminal D&D affordances must not interfere with existing Kanban D&D, window tab docking D&D, canvas pan, or terminal text selection/copy behavior.（廃止済み：設計正本 #7007 項目 37,116,127,137,139 の決定「課題カンバン／キューボード…は…入れない／作業画面（カンバン含む）は廃止し」により、この行のうち「課題カンバン／キューボード・作業カンバン」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）

### Browser Agent-window file drop regression（2026-05-28 Amendment）

- **FR-061**: Browser/headless file drop handling must accept files dropped anywhere in a running Codex / Claude / Agent window body, not only directly over `.terminal-root`.
- **FR-062**: Browser/headless file drop handling must keep using the existing inline `attach_files` payload. It must not treat browser `File.name` as an absolute host path.
- **FR-063**: Browser/headless file drop failures must be visible to the user through an alert. Success must remain non-blocking: the injected terminal input is the success signal.
- **FR-064**: Browser/headless file drop handlers must ignore non-file drags so Kanban D&D, window-tab docking, canvas pan, and terminal text selection/copy remain unaffected.（廃止済み：設計正本 #7007 項目 37,116,127,137,139 の決定「課題カンバン／キューボード…は…入れない／作業画面（カンバン含む）は廃止し」により、この行のうち「課題カンバン／キューボード・作業カンバン」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）

### Unified drop-file storage（2026-05-28 Amendment）

- **FR-065**: New D&D and paste attachment files must be staged under `.gwt/drop-files/`. `.gwt/paste-images/` must not be used for new image paste writes.
- **FR-066**: Terminal prompts for staged attachments must use worktree-relative paths. The image prompt prefix may remain `Image file:`, but the path after it must be relative.
- **FR-067**: Native Host file D&D must copy regular files into `.gwt/drop-files/` instead of injecting original absolute host paths.
- **FR-068**: Browser D&D / paste upload must avoid base64 inline JSON for new large-file transfers and must not enforce the old fixed per-file/total frontend size caps.
- **FR-069**: Browser UI must show visible upload/copy/attach progress for attachment transfers that do not complete immediately, with user-visible error state on failure.
- **FR-070**: gwt must rely on the existing managed `.git/info/exclude` `.gwt/` pattern for cleanup behavior and protect that contract with regression coverage rather than adding duplicate `.gwt/drop-files` cleanup code.

### FrontendReady nullable singleton recovery（2026-06-01 Amendment）

- **FR-071**: `FrontendReady` must include explicit tombstone payloads for nullable latest-wins singleton state owned by the backend, starting with Launch Wizard state.
- **FR-072**: `LaunchWizardState` remains an idempotent latest-wins event; `wizard: null` is a meaningful current-state payload, not an omitted event.
- **FR-073**: `ClientHub` must remain bounded for this patch. Queue overflow may evict a lagging client, but the eviction path must be observable through diagnostics and recoverable through `FrontendReady` sync.

### End-to-end attachment progress and Unicode filenames（2026-06-04 Amendment）

- **FR-074**: Attachment-producing frontend events must accept an optional operation id so browser upload, backend staging/copy, and terminal injection can be correlated end-to-end.
- **FR-075**: Backend attachment handling must emit `attachment_progress` events for queued, staging/copy byte progress, injecting, attached, and failed states. The event must include window id, operation id, file index/count, display filename, and byte counters when known.
- **FR-076**: Backend file staging/copy must report byte-level progress for regular files with known sizes instead of using an opaque one-shot copy path.
- **FR-077**: The browser UI must render attachment progress inside the target Agent window. It must not show a Cancel action for this flow.
- **FR-078**: Attachment filename sanitization must preserve safe Unicode basename characters, including Japanese text, while stripping path separators, control characters, reserved traversal names, and characters that would make the staged path unsafe.
- **FR-079**: Existing attachment events without operation id remain accepted for compatibility; those events may use a backend-generated operation id for progress emission.

### Agent input latency trace split and echo SLA（2026-07-06 Amendment）

- **FR-080**: Frontend input trace must assign a non-content input sequence to each `terminal.onData` send attempt and must not record typed text, payload bytes, or prompt content.
- **FR-081**: Backend `gwt_input_trace` must preserve the same correlation key across `ws_recv`, `fast_path_write`, `fast_path_miss`, `fast_path_write_err`, `fast_path_lock_poisoned`, and `ws_dispatch` where available.
- **FR-082**: UI trace must record WebSocket receive flush timing, terminal output batch queue/flush timing, and xterm write completion timing without storing terminal payload text.
- **FR-083**: Synthetic latency tests must classify PTY arrival latency separately from visible echo latency.
- **FR-084**: The fix must not change `FrontendEvent::TerminalInput`, `BackendEvent::TerminalOutput`, or the public WebSocket payload shape unless a later SPEC explicitly approves a protocol change.
- **FR-085**: Manual smoke evidence must include both backend `gwt_input_trace` and frontend UI trace, or explicitly explain which trace channel is unavailable and why.

### PM の操作権限と gwtd 経由の原則（2026-12-05、#7007 項目159 の統合）

- **FR-086**: gwt の全ての操作は、gwtd の型つき操作として用意する。画面だけ・手作業だけの操作は残さない。PM はその全部を実行できる権限を持つ（#7007 項目159）（2026-12-26 補足：プロジェクトの担当を動かすコンテナは `project.container_use.set` で、利用者の確認の後に変える。PM のツールとモデルは launch-resolver FR-025 で決まるので、変える操作は持たず、PM が替え方を案内する）
- **FR-087**: ユーザーの固定指定の保護は残す。PM がユーザーの固定指定に触れる変更を行うときは、直接は変えず判断待ちへ回す（#7007 項目159）
- **FR-088**: 例外として、プロジェクトの開始・停止は人の操作のみとし、PM は提案までとする（#7007 項目62(4)・Issue #7663）。起動・立て直しについては、PM の権限は型つき操作で Monitor へ依頼できる形で持つ（#7007 項目219の読み替え）（#7007 項目159）

### 端末の画面だけの取り直し（2026-12-30、#8631）

- **FR-089**: `LoadTerminalSnapshots` — ペイロード：`ids: Vec<String>`。名前を挙げた端末のうち、頼んだ接続のプロジェクトにある物の `TerminalSnapshot` だけを、頼んだクライアントに返す。起動できなかった担当の端末には、失敗の説明の画面を返す。ほかのプロジェクトの端末と、画面の無い端末には、何も返さない。画面は、端末のセッションが替わった時と、捨てた出力の後の画面が要る時（terminal-emulation FR-036）に、これを使う。プロジェクト全体の取り直し（`FrontendReady`）は、接続が新しい時と、接続を作り直す時だけにする。担当が1人始まるたびに、開いている画面の全部が、設定まで読み直していたため。

## 受け入れ基準

- **AC-001**: protocol.rs で定義された全 17 種の FrontendEvent と全 10 種の BackendEvent が本 SPEC に文書化されている（原典 SC-001）。（廃止、2026-12-27 に明記：本仕様の一覧は初めの 27 種のままで、全件ではない。イベントの全件は `crates/gwt/src/protocol.rs` を正とする。機能要件の「FrontendEvent」の節の 2026-12-25 の補足）
- **AC-002**: 全イベントのペイロード型・フィールド名・シリアライズ形式が実装コードと一致している（原典 SC-002）。（廃止、2026-12-27 に明記：イベントの形は `crates/gwt/src/protocol.rs` を正とし、本仕様の一覧は転記した時の記録である。機能要件の「FrontendEvent」の節の 2026-12-25 の補足）
- **AC-003**: base64 エンコーディングの対象フィールド・エンジン仕様が明記されている（原典 SC-003）。
- **AC-004**: マルチクライアント時の Broadcast / Client ディスパッチルールが全イベントについて定義されている（原典 SC-004）。
- **AC-005**: 接続・切断・再接続時のセマンティクスが定義されている（原典 SC-005）。
- **AC-006**: 共通型（WindowGeometry, CanvasViewport, ArrangeMode, FocusCycleDirection, WindowProcessStatus, WindowPreset, ProjectKind）の全バリアントが列挙されている（原典 SC-006）。（一部置き換え、2026-12-27 に明記：自由に置けるキャンバスを無くしたので、`WindowGeometry`、`CanvasViewport`、`ArrangeMode` は無い。ほかの共通の型は有効で、今の値は `crates/gwt/src/protocol.rs` などのコードを正とする。FR-028〜FR-030、#7007）
- **AC-007**: エッジケース（不正 JSON、存在しない ID、パストラバーサル等）の挙動が定義されている（原典 SC-007）。
- **AC-008**: 複数ペイン同時の高頻度 stdout バースト下でも、`TerminalInput` の WS 受信から PTY write 開始までの latency が output FIFO 深さに比例して増加しない。計測は `gwt_input_trace` の `fast_path_write` stage が `ws_recv` に対して 1:1 近傍を保つこと、および `ws_dispatch`（fallback 経路）の発生率が有意に 0 に近いこと（原典 SC-008）。
- **AC-009**: fast-path が失敗する経路（registry miss / write error / lock poisoned）では、従来の proxy → event loop 経路が代替として機能し、handle_runtime_status(Error) による UI 通知を失わない（原典 SC-009）。
- **AC-010**: BranchEntries.cleanup.merge_target は abstract target label ではなく machine-readable な actual merge target ref（kind + reference）を wire で運び、repo browser frontend は merge_target.reference を cleanup copy にそのまま使える（原典 SC-010）。
- **AC-011**: event policy contract tests が、主要 `BackendEvent` の delivery class と frontend coalescing allowlist の対応を検証する（原典 SC-011）。
- **AC-012**: runtime hook / workspace projection / title sync の grouped emission tests が、必要な UI surface event の欠落を検出する（原典 SC-012）。
- **AC-013**: Native WebView file drop of regular files into an Agent terminal injects agent-readable file references without adding a newline（原典 SC-013、2026-05-25 Amendment）。
- **AC-014**: Browser/headless file drop stores uploaded files under `.gwt/drop-files/` and injects copied paths visible to the agent（原典 SC-014、2026-05-25 Amendment）。
- **AC-015**: Existing image paste tests continue to pass with unchanged user-facing prompt text（原典 SC-015、2026-05-25 Amendment）。
- **AC-016**: Focused frontend tests prove terminal drop handling accepts arbitrary file types and does not capture unrelated D&D surfaces（原典 SC-016、2026-05-25 Amendment）。
- **AC-017**: A browser E2E test proves file drop on Agent window body sends inline `attach_files`（原典 SC-017、2026-05-28 Amendment）。
- **AC-018**: Browser E2E or focused frontend tests prove non-Agent drops and frontend validation failures alert instead of silently no-oping（原典 SC-018、2026-05-28 Amendment）。
- **AC-019**: Existing native WebView and terminal-root file drop contracts remain green（原典 SC-019、2026-05-28 Amendment）。
- **AC-020**: Image paste tests prove new images are saved under `.gwt/drop-files/` and prompt paths are relative（原典 SC-020、2026-05-28 Amendment）。
- **AC-021**: Native Host file drop tests prove original absolute paths are not injected（原典 SC-021、2026-05-28 Amendment）。
- **AC-022**: Browser E2E or focused frontend tests prove progress UI appears for delayed uploads and clears on success（原典 SC-022、2026-05-28 Amendment）。
- **AC-023**: Failure tests prove upload/copy errors leave no partial terminal input（原典 SC-023、2026-05-28 Amendment）。
- **AC-024**: Managed exclude tests prove `.gwt/` remains present in `.git/info/exclude` and covers `.gwt/drop-files/` cleanup behavior（原典 SC-024、2026-05-28 Amendment）。
- **AC-025**: Backend tests prove `FrontendReady` emits `LaunchWizardState(wizard: null)` when no wizard is active（原典 SC-025、2026-06-01 Amendment）。
- **AC-026**: A reconnect-style regression test proves a stale wizard is cleared by the authoritative sync payload（原典 SC-026、2026-06-01 Amendment）。
- **AC-027**: Existing delivery policy and queue overflow tests remain green while documenting the bounded queue plus reconnect recovery contract（原典 SC-027、2026-06-01 Amendment）。
- **AC-028**: Protocol tests prove `attach_files`, `paste_image_uploaded`, and `attachment_progress` handle operation ids while preserving legacy event compatibility（原典 SC-028、2026-06-04 Amendment）。
- **AC-029**: Backend tests prove staging/copy emits byte progress and failure events before any terminal prompt is injected（原典 SC-029、2026-06-04 Amendment）。
- **AC-030**: Backend tests prove Japanese filenames are preserved in staged `.gwt/drop-files/` paths and prompts（原典 SC-030、2026-06-04 Amendment）。
- **AC-031**: Browser E2E or focused frontend tests prove the progress UI is scoped to the target Agent window and reaches attached or failed without a Cancel button（原典 SC-031、2026-06-04 Amendment）。
- **AC-032**: Existing file drop, image paste, non-Agent drop, and terminal focus restoration regressions remain green（原典 SC-032、2026-06-04 Amendment）。
- **AC-033**: Synthetic Playwright load test proves active Agent input does not stall for seconds while terminal output and idempotent state broadcasts are queued（原典 SC-033、2026-07-06 Amendment）。
- **AC-034**: Trace assertions prove every measured input is categorized as PTY-arrival latency, echo-render latency, fallback, or dropped-before-ready（原典 SC-034、2026-07-06 Amendment）。
- **AC-035**: Frontend unit/contract tests prove terminal output batching and WebSocket dispatch preserve input/echo observability and do not log payload text（原典 SC-035、2026-07-06 Amendment）。
- **AC-036**: Manual smoke against a live checkout records backend and frontend trace evidence for an Agent window under output load（原典 SC-036、2026-07-06 Amendment）。
- **AC-037**: Existing US-9 fast-path tests and attachment progress behavior remain green（原典 SC-037、2026-07-06 Amendment）。
- **AC-038**: 画面から行える全ての操作に対応する gwtd の型つき操作が存在し、PM が型つき操作でそれらを実行できる。ユーザーの固定指定に触れる変更は PM から直接行われず判断待ちへ回り、プロジェクトの開始・停止は PM から実行できない（提案のみ）（検証方法：操作一覧と型つき操作の対応確認）（#7007 項目159）。
- **AC-039**: 担当が始まり、窓にセッションが付いた時、開いている各画面は、その端末の `load_terminal_snapshots` を1回だけ送り、`frontend_ready` も、設定の問い合わせも送らない。端末には、始まりからの出力が欠けずに出る。（検証方法：自動テスト。FR-089）

## 非機能要件

- **NF-001**: WebSocket メッセージのシリアライズ / デシリアライズは serde_json を使用し、追加のフレーミングプロトコルを導入しない（原典 NFR-001）。
- **NF-002**: `ClientHub` は `Arc<Mutex<HashMap>>` で保護され、複数の tokio タスクから安全にアクセスできる（原典 NFR-002）。
- **NF-003**: ターミナル出力のストリーミングは、PTY 読み取りスレッドからイベントループへの通知 → `ClientHub.dispatch()` のパスで行い、バックプレッシャーは `mpsc::UnboundedSender` の特性に依存する（原典 NFR-003）。
- **NF-004**: 不正な JSON メッセージはログ出力のみで処理し、接続を維持する（resilient parsing）（原典 NFR-004）。
- **NF-005**: ヘルスチェックエンドポイント `GET /healthz` を提供し、サーバーの稼働状態を確認可能にする（原典 NFR-005）。
- **NF-006**: `TerminalInput` の WebSocket 受信から PTY write 開始までの latency は、他のウィンドウの `TerminalOutput` バースト量に依存してはならない。単一 tao main thread 上の `UserEvent::RuntimeOutput` FIFO キュー深さに比例する input starvation を構造的に許容しない（原典 NFR-006）。
- **NF-007**: fast-path の PTY write は tokio worker thread 上で `std::sync::Mutex`（`PtyHandle.writer`）を短時間のみ保持する。数バイト〜数十バイトの write + flush が typical で µs オーダー。`Mutex<Pane>` は保持しないため、reader thread 側の vt100 parse と競合しない（原典 NFR-007）。
- **NF-008**: Rx / reactive extension 系の新規 dependency は導入しない。イベント安全性は domain-specific policy と focused contract tests で担保する（原典 NFR-008）。

## 依存仕様

- リポジトリブラウザウィンドウ（`repository-browser-window`、#2009）：repo-browser UX の owner。本仕様は cross-surface の wheel/event contract を持ち、FR-024 の cleanup payload 契約は #2009 の frontend が利用する。
- Launch Wizard（`launch-wizard`、#2014）：`LaunchWizardState` / `LaunchWizardAction` の payload 内部の owner。本仕様は wire 上のイベント種別と配送契約を持つ。
- フロントエンド統合（#1784）：親 SPEC（未判定）。

## 設計

原典「実装詳細」節：

### JSON シリアライズ形式

FrontendEvent と BackendEvent はともに serde の internally tagged union を使用する：

- タグフィールド：`"kind"`
- 命名規則：`snake_case`（例：`FrontendReady` → `"frontend_ready"`, `CreateWindow` → `"create_window"`）

FrontendEvent の例：

```json
{"kind": "create_window", "preset": "shell"}
{"kind": "terminal_input", "id": "project-1::shell-1", "data": "ls\n"}
{"kind": "update_viewport", "viewport": {"x": 100.0, "y": -50.0, "zoom": 1.5}}
{"kind": "arrange_windows", "mode": "tile", "bounds": {"x": 0, "y": 0, "width": 1920, "height": 1080}}
{"kind": "cycle_focus", "direction": "forward", "bounds": {"x": 0, "y": 0, "width": 1920, "height": 1080}}
```

BackendEvent の例：

```json
{"kind": "terminal_output", "id": "project-1::shell-1", "data_base64": "bHMgLW..."}
{"kind": "terminal_snapshot", "id": "project-1::shell-1", "data_base64": "c2NyZW..."}
{"kind": "terminal_status", "id": "project-1::shell-1", "status": "running", "detail": "/bin/zsh"}
{"kind": "file_tree_entries", "id": "project-1::file-tree-1", "path": "src", "entries": [{"name": "main.rs", "path": "src/main.rs", "kind": "file"}]}
{"kind": "workspace_state", "workspace": {"tabs": [...], "active_tab_id": "project-1", "recent_projects": [...]}}
```

### ウィンドウ ID 体系

ウィンドウ ID はタブ ID とウィンドウ固有 ID を `::` で連結した複合キー：

- 形式：`<tab_id>::<raw_id>`（例：`project-1::shell-1`, `project-2::claude-1`）
- `raw_id` はプリセットの `id_prefix` + 連番（例：`shell-1`, `claude-2`, `file-tree-1`）
- フロントエンドからの全ウィンドウ操作はこの複合 ID を使用する

### base64 エンコーディング

- エンジン：`base64::engine::general_purpose::STANDARD`（RFC 4648 standard alphabet + パディング `=`）
- `TerminalOutput`：PTY プロセスからの差分バイト列をそのままエンコード
- `TerminalSnapshot`：`vt100::Parser::screen().contents()` の全スクリーン内容をバイト列化してエンコード

## 変更履歴

- v1（2026-12-04、#8148）：Issue #2012 から転記。本体に US-10／US-11 と 2026-05-25／05-28（2件）／06-01／06-04／07-06 の各 Amendment を含む。`memo` preset の除去（#2016）を差異注記として記録し、原典 artifact の重複断片（SC-010 末尾）と US-2 のシナリオ番号の乱れを転記時に整理した。
- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B18 として、項目159（全ての操作は gwtd 経由とし、PM は全ての変更が可能とする）を統合し、FR-086〜FR-088・AC-038 を追記した。対応表は specs/MIGRATION.md を参照。
- v2 r1（2026-12-10、#8149）：設計正本 #7007 で廃止・不採用と決まった機能に関わる要件 12 行に「廃止済み」と明記した（行の全体ではなく、当該の機能に関わる部分が対象）（オーナー裁定 2026-12-10「削除も履歴への分離もせず、廃止済みと明記して仕様に残す」）。対象：FR-060、FR-064、US-4、（ID なし）、FR-002、FR-003、FR-004、FR-005、FR-018。文面は変えていない。
- v3 r1（2026-12-25、#8149）：意味変更。無くなった画面（自由配置のキャンバス、File Tree）の行に「廃止済み」を、人がモデルと推論を選ぶ操作（FR-017）に置き換えを明記した。イベントの一覧の正本を `crates/gwt/src/protocol.rs` とした。文面は変えていない。
- v4 r1（2026-12-26、#8149）：意味変更。廃止した画面の操作のシナリオ（US-5・US-7）に、廃止を明記した。文面は変えていない。
- v4 r2（2026-12-26、#7518）：意味を変えない明確化。FR-086 に、コンテナの設定を変える操作と、PM のモデルを変える操作を持たない理由を書いた。
- v4 r3（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 3 件に、置き換えの印を付けた（AC-001、AC-002、AC-006）。元の文面は変えていない。
- v5 r1（2026-12-30、#8631）：意味変更。端末の画面だけを取り直す `LoadTerminalSnapshots`（FR-089、AC-039）を足し、FR-020 の「`FrontendReady` 専用」を改めた。
