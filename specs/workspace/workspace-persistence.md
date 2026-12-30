---
id: workspace-persistence
title: ワークスペース永続化 — スキーマ・復元・マイグレーション・pause ルール
area: workspace
version: 5
revision: 1
status: current
depends_on:
  - project-tab-management
issues:
  - 2020
supersedes_issues:
  - 2020
---

# ワークスペース永続化 — スキーマ・復元・マイグレーション・pause ルール

> 転記注記：出典は Issue #2020 の本文に格納された SPEC 本体（`artifact:spec`）。原典の成功基準 SC-001〜SC-005 は AC-001〜AC-005 へ、NFR-001〜NFR-003 は NF-001〜NF-003 へ対応づけた。FR-001〜FR-008 は原典 ID を保持する。原典の tasks 節は転記対象外。コメント側に残る PoC 期の旧版仕様（2026-04-15、`~/.gwt/poc/terminal/workspace.json` 単一ファイルに `PersistedAppState` として保存する形）は、本文版で project-scoped 分割（セッション状態は #2013、workspace 本体は本仕様）に置き換え済みであり、旧版のセッション／タブ部分は project-tab-management（#2013）が引き継ぐ。v1 で本文版を転記し、v2 でキャンバス配置に関する部分を廃止した。

## 目的と対象範囲

プロジェクトごとに永続化対象のウィンドウの状態を保存し、再起動後にプロセスの起動と分けて復元する。本仕様は **project-scoped な workspace state** だけを責務とする。アプリ全体の tab/recent/active 状態は #2013 が管理し、`~/.gwt/session.json` に保存する。各タブに対応する workspace 本体は `~/.gwt/projects/<repo-hash>/workspace.json` に分離して保存する。横断 SPEC として全ウィンドウ SPEC に影響する。親 SPEC は #1784。

### 新 GUI での適用範囲（B-13、#8615）

新 GUI は自由配置キャンバスを固定レイアウトに置き換えた（[新 GUI 対応表の workspace-persistence 行](../../docs/design/issue-7007/spec-coverage.md#L162)・[自由配置の置き換え先](../../docs/design/issue-7007/spec-coverage.md#L480)）。以下では旧 ID と条文を残し、「廃止済み」は明記した部分だけに適用する。旧配置を含むデータの読み込み互換は維持し、要件や仕様の廃止を理由に既存データを削除しない。

前回開いていたプロジェクトの起動時ロードとプロセス起動の分離は [project-per-browser-tab](../core/project-per-browser-tab.md) の FR-033・AC-031 でも求められる。後継の受け入れ基準と再起動をまたぐ復元試験がそろうまで、廃止部分以外の要件は本仕様で現行として維持する。

## 対象外

- アプリ全体の tab/recent/active 状態の保存（#2013 の範囲）。
- Agent 系 window の exact session resume の判定（persistence load 後の委譲先は SPEC-1921。下記の Clarification を参照）。

## 用語

- **project-scoped workspace state**：プロジェクト単位で分離された workspace の永続化状態。`PersistedWorkspaceState` として保存される。
- **repo-hash**：プロジェクトを識別するスコープハッシュ。非 Git directory では path hash にフォールバックする（`project_scope_hash()`）。
- **pause ルール**：restore 時に process window（Shell / Agent 系）を自動再 spawn せず、`Exited` に正規化する規則。

## 振る舞い

### US-1: プロジェクトごとの workspace を自動保存できる (P0)

1. ある project tab 上でウィンドウ位置・サイズ・z-order を変更すると、対応する `~/.gwt/projects/<repo-hash>/workspace.json` に保存される。（**廃止済み**：位置・サイズ・z-order の保存。新 GUI の固定レイアウトへの移行による。出典は上記「新 GUI での適用範囲」参照）
2. canvas viewport の offset / zoom を変更すると、同じ project-scoped `workspace.json` に保存される。（**廃止済み**：viewport の保存。新 GUI の固定レイアウトへの移行による。出典は上記「新 GUI での適用範囲」参照）
3. 別の project tab の workspace を保存しても、他プロジェクトの `workspace.json` を上書きしない。

### US-2: 再起動後に workspace を安全に復元できる (P0)

1. `workspace.json` に viewport とウィンドウ群が保存されている状態で gwt を再起動すると、同じ viewport とウィンドウ配置が復元される。（**廃止済み**：viewport とウィンドウ配置の復元。新 GUI の固定レイアウトへの移行による。出典は上記「新 GUI での適用範囲」参照）
2. `workspace.json` に Shell / Agent window が含まれている場合、restore 用ロードではそれらの window status は `Exited` に正規化され、自動再起動しない。
3. 対応する `workspace.json` が存在しない場合、空の workspace state にフォールバックする。

### US-3: 旧 schema / 旧保存先から互換復元できる (P1)

1. `viewport`, `minimized`, `maximized`, `pre_maximize_geometry` がない旧 payload は、`serde(default)` により不足フィールドが default 埋めされて読み込める。
2. 旧 `~/.gwt/poc/terminal/workspace.json` がある場合、起動時 migration で project-scoped `workspace.json` に分割保存される。
3. 破損した JSON は読み込み側へエラーが返され、呼び出し元がフォールバックや通知を決定できる。

### エッジケース

- `workspace.json` が存在しない場合は `empty_workspace_state()` を返す。
- 非 Git directory では `project_scope_hash()` が path hash にフォールバックし、保存先を決定する。
- restore では process window を再起動せず、状態だけ復元する。
- migration 時に既存の新 `workspace.json` がある場合は上書きしない。

### 2026-05-27 Clarification: Agent Exact Restore Delegation

本仕様は project-scoped workspace persistence と、復元された process window を stopped placeholder に正規化する安全側の既定を引き続き所有する。Shell window は常にこの paused-placeholder ルールの対象である。Agent 系 window（`Agent`, `Claude`, `Codex`）は persistence load の後に SPEC-1921 へ委譲される：exact な provider session id と一致する lifecycle 証拠が存在する場合、AppRuntime は stopped placeholder を same-session resume launch に置き換えてよい。そうでない場合は stopped placeholder が残り、Continue / latest / new-session へのフォールバックは許可されない。

## 機能要件

- **FR-001**: `PersistedWorkspaceState` は `viewport`, `windows`, `next_z_index` を保持する。（**廃止済み**：配置用の `viewport`・`next_z_index` の保持のみ。`windows` の状態保持は現行。新 GUI の固定レイアウトへの移行による。出典は上記「新 GUI での適用範囲」参照）
- **FR-002**: `PersistedWindowState` は `id`, `title`, `preset`, `geometry`, `z_index`, `status`, `minimized`, `maximized`, `pre_maximize_geometry`, `persist` を保持する。（**廃止済み**：配置用の `geometry`・`z_index`・`minimized`・`maximized`・`pre_maximize_geometry` の保持のみ。他のフィールドは現行。新 GUI の固定レイアウトへの移行による。出典は上記「新 GUI での適用範囲」参照）
- **FR-003**: `workspace_state_path(project_root: &Path)` は `~/.gwt/projects/<repo-hash>/workspace.json` を返す。
- **FR-004**: `load_workspace_state(path)` はファイル未存在時に `empty_workspace_state()` を返す。
- **FR-005**: `load_restored_workspace_state(project_root)` は project-scoped `workspace.json` を読み込み、process window を `Exited` に正規化して返す。
- **FR-006**: `save_workspace_state(path, state)` は保存先 directory を作成し、pretty JSON で `workspace.json` を書き出す。
- **FR-007**: schema 拡張で追加したフィールドは `serde(default)` または同等の default 関数で後方互換を維持する。
- **FR-008**: 旧 PoC `workspace.json` の migration は #2013 の session migration と連動し、project-scoped `workspace.json` を生成する。
- **FR-009**: 起動時と project を開く時、`workspace.json` または `session.json` の中身が読めない場合は、そのファイルを同じ場所の `<名前>.unreadable-<一意の値>` へ移し、記録に残して、空の状態で続ける。読めない 1 件のために gwt 全体の起動や他の project の復元を止めない。移せない場合は、次の保存で唯一の控えを上書きしないように、エラーで止める。中身ではなく、開くことや読むことに失敗した場合は、すぐに直ることがあるので、移す前に 1 秒ほど読み直す。`agent-names.jsonl` の読めない行は、その行だけを飛ばし、ファイルはそのまま残す。端末共通の担当数の設定（`machine-state/agent-settings.json`）が読めない場合は、保存のたびに残す控えの値で続ける。控えも読めない場合は、上限が分からないので自動起動を止めたままにし、画面からの明示の設定で直せるようにする。
- **FR-010**: プロジェクトの作業の記録（`project-state/current.json`）を読めた時、gwt は 10 分に 1 回までの間隔で、その控えを同じ場所に取る。記録が JSON として読めなくなった時は、控えがいつの物かを示して「Go back to a copy…」を出す。
  - gwt は自分では戻さない。人が押し、控えより後に書いた分が無くなることを確かめた時だけ戻す。戻すのは、その時に見せていた控えだけである。別の控えに替わっていた時と、gwt とのつながりが切れている時は、何も変えずにそう伝える。
  - 戻す前に、読めない記録を別の名前で同じ場所に残し、残ったことを読み直して確かめる。残せない時は何も変えない。
  - 新しい版の gwt が書いた形や、読むこと自体の失敗には、戻す入り口を出さない。`works.json` は出来事の記録から作り直せるため、控えを取らない。

## 受け入れ基準

- **AC-001**: workspace が `~/.gwt/projects/<repo-hash>/workspace.json` に保存される（原典 SC-001）。
- **AC-002**: `load_restored_workspace_state()` 経由の restore で process window が自動再起動しない（原典 SC-002）。
- **AC-003**: 旧 payload でも新フィールドが default 埋めされて読み込める（原典 SC-003）。
- **AC-004**: 非 Git path でも project-scoped 保存先が安定して決まる（原典 SC-004）。
- **AC-005**: `persistence::tests` の互換・restore・path テストが通過する（原典 SC-005）。
- **AC-006**: 異なる状態を保存した 2 プロジェクトを開いたまま gwt を終了し、再起動すると、各プロジェクトの状態が混在せずに復元される。復元ロード直後の Shell・Agent は `Exited` で、ロード自体はプロセスを起動しない。（検証方法：再起動前の保存内容と再起動後の各プロジェクトの状態を照合し、#1921 の再開判定とは分けて起動の有無を確認する）
- **AC-007**: 2 つの project のうち 1 つの `workspace.json` が壊れていても、もう 1 つの project はウィンドウつきで復元され、壊れたファイルの中身は別名で残る（FR-009）。
- **AC-008**: 保存ファイルを読むことに一時的に失敗しても、読み直しで元の状態が戻り、ファイルは移されない（FR-009）。
- **AC-009**: 途中で切れた記録を、控えに戻せる。読めない記録の中身は別名でそのまま残る。控えが無い時、別の版の形の時は、記録を変えない。画面では、確かめる前に何も送られず、戻せなかった時は理由が出る。（検証方法：Rust の単体テスト、frontend unit）（FR-010）

## 非機能要件

- **NF-001**: 保存単位は project-scoped であり、複数プロジェクトの workspace が単一ファイルに混在しない（原典 NFR-001）。
- **NF-002**: restore は layout/state の復元と process 再起動を分離し、起動時に追加プロセスを増やさない（原典 NFR-002）。（**廃止済み**：layout の復元のみ。状態復元とプロセス起動の分離は現行。新 GUI の固定レイアウトへの移行による。出典は上記「新 GUI での適用範囲」参照）
- **NF-003**: schema 追加時も既存 `workspace.json` を読み込める後方互換を維持する（原典 NFR-003）。

## 依存仕様

- プロジェクトタブ管理（`project-tab-management`、#2013）：`~/.gwt/session.json`（tab/recent/active）の owner。旧 PoC workspace の migration は本仕様の workspace 分割と連動する。
- エージェント管理（#1921、未転記）：Agent 系 window の exact restore 委譲先。front matter の depends_on には未転記のため入れず、本文（Clarification）で言及する。

## 設計

原典の永続化モデル（旧データの読み込み用に廃止済みの配置フィールドも示す。現行の保持要件は FR-001・FR-002 に従う）：

```text
PersistedWorkspaceState
  ├── viewport: CanvasViewport { x, y, zoom }
  ├── windows: Vec<PersistedWindowState>
  │     ├── id: String
  │     ├── title: String
  │     ├── preset: WindowPreset
  │     ├── geometry: WindowGeometry
  │     ├── z_index: u32
  │     ├── status: WindowProcessStatus
  │     ├── minimized: bool
  │     ├── maximized: bool
  │     ├── pre_maximize_geometry: Option<WindowGeometry>
  │     └── persist: bool
  └── next_z_index: u32
```

- `~/.gwt/session.json` は #2013 が owner であり、tab/recent/active だけを持つ。
- `~/.gwt/projects/<repo-hash>/workspace.json` は本仕様が owner であり、プロジェクト別の workspace 状態を持つ。

## 変更履歴

- v3 r1（2026-12-24）：意味変更。FR-009 と AC-007 を追加。読めない保存ファイルが 1 つあっても gwt の起動と他の project の復元を続ける。
- v2 r1（2026-12-14、B-13、#8615）：US-1・US-2、FR-001・FR-002、NF-002 のキャンバス配置部分を廃止。プロジェクト別の永続化と旧データの互換性を維持し、再起動時の復元を AC-006 に明記した。

- v1（2026-12-04、#8148）：Issue #2020 から転記。本文版（project-scoped 分割後の現行形）を正とし、PoC 期の旧版仕様（2026-04-15 コメント、単一ファイル `PersistedAppState` 形式）は本文版に置き換え済みとして記録する。2026-05-10 の completion reconciliation で project-scoped path・missing-file default・schema 互換・legacy PoC migration split・上書き guard・legacy Memo drop・restore pause・process 自動起動境界が検証済み（persistence::tests 18/18、restored_process_window 2/2）。
- v4 r1（2026-12-25）：意味変更。FR-009 に、読むことの一時的な失敗では保存ファイルを移さないことを足し、AC-008 を追加した。
- v5 r1（2026-12-27、#7007）：意味変更。読めなくなった作業の記録を、人が押した時だけ控えに戻せるようにした（FR-010・AC-009）。
