---
id: project-data-directory
title: プロジェクトデータディレクトリ統合 — projects/<repo-hash> 集約・PoC パス廃止・マイグレーション
area: core
version: 2
revision: 1
status: current
depends_on:
  - workspace-persistence
  - project-tab-management
  - coordination-domain
  - notification-error-bus
issues:
  - 2021
supersedes_issues:
  - 2021
  - 3524
---

# プロジェクトデータディレクトリ統合 — projects/<repo-hash> 集約・PoC パス廃止・マイグレーション

> 転記注記：出典は Issue #2021 の本文に格納された SPEC 本体（`artifact:spec`、ステータス completed）。原典の成功基準 SC-001〜SC-005 は AC-001〜AC-005 へ、NFR-001〜NFR-003 は NF-001〜NF-003 へ対応づけた。FR-001〜FR-013 は原典 ID を保持する。原典の tasks 節と、コメント側の plan / research / data-model / quickstart は転記対象外（quickstart / research は出典として Issue に残る）。

## 目的と対象範囲

gwt では、プロジェクトスコープのデータが `~/.gwt/` 配下の複数パスに散在していた。特に旧 GUI の `~/.gwt/poc/terminal/workspace.json` は、アプリ全体のタブ情報と各プロジェクトのワークスペース状態を単一ファイルに混在させており、複数プロジェクトの分離境界が弱かった。本仕様は保存境界を次のように固定する。

- プロジェクト単位で独立すべき active data は `~/.gwt/projects/<repo-hash>/` 配下へ集約する。
- アプリ全体で 1 つだけ持つべき GUI セッション状態は `~/.gwt/session.json` に保存する。
- 旧 PoC パス `~/.gwt/poc/terminal/workspace.json` は起動時 migration で分割し、成功後に削除する。
- removed Memo / notes は active project data として扱わない。

2026-05-10 の現行判断：プロジェクト単位で現在 active contract を持つデータは `~/.gwt/projects/<repo-hash>/` 配下に集約済みである。GUI セッション状態は global `~/.gwt/session.json` に分離し、旧 PoC workspace file は起動時 migration で session と project-scoped workspace に分割する。Memo / notes domain は #2007 と #2016 で removed となったため、本仕様の active contract から外す。既存の notes helper は legacy 互換の名残であり、現行 product surface の保存境界ではない。Memo または notes を再導入する場合は、本仕様を再開せず、Board / Knowledge Bridge / Workspace projection との責務分担を見直す新しい owner SPEC を作る。親 SPEC は #1784。

## 対象外

- removed Memo / notes の active data としての保存（#2007・#2016 で除去済み）。
- global data（cache / runtime / config / sessions）の path 変更。

## 用語

- **repo-hash**：プロジェクトスコープを識別するハッシュ。Git repo では repo hash、非 Git path では path hash（`project_scope_hash()`）。
- **active contract**：現行の製品面が実際に読み書きする保存境界。legacy 互換の名残は含まない。

## 振る舞い

### US-1: プロジェクトデータが 1 つの project directory に集約される (P0) -- completed

1. プロジェクトを開いて workspace 状態が保存されると、`~/.gwt/projects/<repo-hash>/workspace.json` に書き込まれる。
2. 構造化ログは `~/.gwt/projects/<repo-hash>/logs/gwt.log.YYYY-MM-DD` に書き込まれる。
3. coordination イベントの永続化は `~/.gwt/projects/<repo-hash>/coordination/` を使う。
4. Workspace current projection / journal は `~/.gwt/projects/<repo-hash>/workspace/current.json` と `workspace/journal.jsonl` を使う。

### US-2: アプリ全体の GUI セッション状態は global file に分離される (P0) -- completed

1. 複数の project tab が開かれている状態でセッション状態を保存すると、`session.json` に `tabs`, `active_tab_id`, `recent_projects` が保存される。（廃止済み：設計正本 #7007 項目 1 の決定「アプリ内タブは採用しない」により、この行のうち「アプリ内タブ」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
2. 再起動時の復元では、`session.json` からタブ一覧を読み、各タブの workspace は対応する project-scoped `workspace.json` から別途読み込む。

### US-3: 旧 PoC workspace file から透過的に移行できる (P0) -- completed

1. `~/.gwt/poc/terminal/workspace.json` に旧データがある状態で起動すると、`session.json` と `projects/<repo-hash>/workspace.json` に分割保存される。
2. 新しい project-scoped `workspace.json` が既に存在する場合は、既存の新ファイルを上書きしない。
3. 旧ファイルの書き戻し先がすべて正常に保存できた場合に限り、旧 `~/.gwt/poc/terminal/workspace.json` は削除される。

### US-4: global cache/runtime/config は従来どおり残る (P1) -- completed

1. `~/.gwt/cache/issues/<repo-hash>/<issue-number>/` の SPEC/Issue cache path は変更されない。
2. `~/.gwt/config.toml`, `~/.gwt/runtime/`, `~/.gwt/sessions/` の global path は変更されない。

### エッジケース

- `origin` を持たない非 Git ディレクトリでは `project_scope_hash(repo_path)` が path hash に fallback する。
- 旧 path と新 path の両方に workspace data がある場合は新 path を優先し、既存ファイルは上書きしない。
- 旧単一 workspace payload は repo-hash を持たないため、起動対象の `project_root` を fallback target として移行先を決める。
- `~/.gwt/projects/` や個別 project directory が存在しない場合は初回保存時に自動作成する。
- Memo / notes は removed のため、新規 active writer を持たない。

## 機能要件

- **FR-001**: `gwt_core::paths::gwt_projects_dir()` は `~/.gwt/projects/` を返す。
- **FR-002**: `gwt_core::paths::gwt_project_dir(repo_hash)` は `~/.gwt/projects/<repo-hash>/` を返す。
- **FR-003**: `gwt_core::paths::project_scope_hash(repo_path)` は、Git repo では repo hash、非 Git path では path hash を返す。
- **FR-004**: `gwt_core::paths::gwt_session_state_path()` は `~/.gwt/session.json` を返す。
- **FR-005**: GUI workspace 状態は `gwt_project_dir(hash).join("workspace.json")` に保存する。
- **FR-006**: GUI session 状態は `~/.gwt/session.json` に保存し、`tabs`, `active_tab_id`, `recent_projects` を保持する。
- **FR-007**: `session.json` の tab payload は workspace を内包せず、workspace は各プロジェクトの `workspace.json` から別ロードする。
- **FR-008**: 起動時 migration は旧 `~/.gwt/poc/terminal/workspace.json` を `session.json` と project-scoped `workspace.json` に分割して書き出す。
- **FR-009**: `gwt_core::paths::gwt_coordination_dir(repo_hash)` は `~/.gwt/projects/<repo-hash>/coordination/` を返す。
- **FR-010**: `gwt_core::paths::gwt_project_logs_dir(repo_hash)` は `~/.gwt/projects/<repo-hash>/logs/` を返す。
- **FR-011**: global data (`cache/`, `runtime/`, `config.toml`, `sessions/`) の path は変更しない。
- **FR-012**: Workspace current projection と journal は `~/.gwt/projects/<repo-hash>/workspace/` 配下に保存する。
- **FR-013**: removed Memo / notes は active project data contract から除外する。
- **FR-014**: `workspace.store_consolidate` は `project_root` を明示 param として受理し、未知 param を拒否する。apply authority は ambient `GWT_SESSION_ID` に束縛し、永続化された Session record の worktree から解決した project identity が対象と一致する場合のみ許可する。Session id を param から受け取らない（元 Issue #3524 の AC-1、着地形はコメント ID 5321957698）。
- **FR-015**: refusal は現行 manifest hash を返さない。dry run が審査記録 `project-state/store-consolidation-plan.json` を発行し、apply は hash・canonical identity・Session の一致を要求する。hash が disk と一致していても審査記録が無ければ `plan_not_issued` で落ちる（元 Issue #3524 の AC-2、同コメント）。
- **FR-016**: 移行は canonical と全 orphan の `project-state/works.lock` を sorted order で try-lock し、quarantine 移動から rebuild までを 1 トランザクションで保持する。busy は待たずに `WriterBusy` の refusal とする（元 Issue #3524 の AC-3、同コメント）。
- **FR-017**: 拒否は、安定した `reason_code` / `target.project_root` / `target.project_hash` / `retryable` / `detail` を持つ JSON を envelope の output に出し、exit 3 で返す（元 Issue #3524 の AC-4、同コメント）。
- **FR-018**: orphan の `works.json` の eventless 行も legacy metadata として引き継ぎ、readback で「入力に存在した Work id が 1 件も欠けていない」ことを検証する。欠けた場合は `readback_failed` で fail closed とする（元 Issue #3524 の AC-5、同コメント）。
- **FR-019**: `workspace_execution_container_same` は worktree_path 優先の identity 判定とし、same-origin + same-branch + 2 worktree で片方を失わない（元 Issue #3524 の AC-6、同コメント）。

## 受け入れ基準

- **AC-001**: GUI の tab/recent/active 状態が `~/.gwt/session.json` に保存される（原典 SC-001）。
- **AC-002**: 各プロジェクトの workspace が `~/.gwt/projects/<repo-hash>/workspace.json` に保存される（原典 SC-002）。
- **AC-003**: logs と coordination の path helper が `projects/<repo-hash>/` 配下を返す（原典 SC-003）。
- **AC-004**: 旧 `~/.gwt/poc/terminal/workspace.json` からの自動 migration が動作する（原典 SC-004）。
- **AC-005**: 関連 SPEC（#2020, #2013, #1924, #1974, #2007, #2016, #2359）の保存境界が現行状態と矛盾しない（原典 SC-005）。
- **AC-006**: 既存の分裂 store を、Work を 1 件も失わずに canonical store へ統合できる（元 Issue #3524 の成功基準 1。元は ID なし、転記時に付番）。
- **AC-007**: 移行は live writer と競合しない（元 Issue #3524 の成功基準 2。同上）。
- **AC-008**: 移行前に plan を読まずに apply することが構造的に不可能である（元 Issue #3524 の成功基準 3。同上）。
- **AC-009**: 判断不能ケースが構造化 `needs_human` として観測可能である（元 Issue #3524 の成功基準 4。同上）。

## 非機能要件

- **NF-001**: migration は起動時に同期的に行い、追加のユーザー操作を要求しない（原典 NFR-001）。
- **NF-002**: migration は冪等であり、既に新形式のファイルがある場合はそれを優先する（原典 NFR-002）。
- **NF-003**: 旧ファイル削除は、新しい保存先への書き込み成功後にのみ行う（原典 NFR-003）。

## 依存仕様

- ワークスペース永続化（`workspace-persistence`、#2020）：`projects/<repo-hash>/workspace.json` の owner。
- プロジェクトタブ管理（`project-tab-management`、#2013）：`session.json` の owner。
- Coordination ドメイン（`coordination-domain`、#1974）：`projects/<repo-hash>/coordination/` の owner。
- 通知・エラー基盤（`notification-error-bus`、#1924）：`projects/<repo-hash>/logs/` の owner。
- Workspace / Start Work（#2359、未判定）：`projects/<repo-hash>/workspace/current.json` と `journal.jsonl` の owner。未転記のため depends_on には入れず本文で言及する。
- プロジェクトメモストア（`project-memo-store`、#2007、retired）とメモウィンドウ（`memo-window`、#2016、retired）：removed のため active contract から除外する根拠。

## 設計

原典の `~/.gwt/` ディレクトリ構成（現行 active contract）：

```text
~/.gwt/
├── config.toml
├── session.json
├── cache/
├── runtime/
├── sessions/
└── projects/<repo-hash>/
    ├── workspace.json
    ├── workspace/
    │   ├── current.json
    │   └── journal.jsonl
    ├── coordination/
    └── logs/
```

global data の owner 対応：`config.toml`（グローバル設定、owner なし）、`session.json`（GUI セッション状態、#2013）、`cache/issues/<repo-hash>/<issue-number>/`（SPEC/Issue cache、#1930）、`runtime/`（検索 infrastructure、#1939）、`sessions/`（Agent session metadata、#1942）。

project-scoped active data の owner 対応：`projects/<repo-hash>/workspace.json`（GUI workspace 状態、#2020）、`projects/<repo-hash>/workspace/current.json`（Workspace current projection、#2359）、`projects/<repo-hash>/workspace/journal.jsonl`（Workspace summary journal、#2359）、`projects/<repo-hash>/coordination/`（Board / coordination、#1974）、`projects/<repo-hash>/logs/`（構造化ログ、#1924）。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #2021 から転記。2026-05-10 の completion reconciliation で paths::tests（24/24）、persistence::tests（18/18）、workspace_projection、coordination（41/41）、logging（18/18）、Memo removal（4件）の検証が記録されている。
- v1 r2（2026-12-08、#8149）：Issue #3524（project store の移行）を束ね、分裂 store の統合 operation `workspace.store_consolidate` の移行契約を FR-014〜FR-019・AC-006〜AC-009 として追記した（MIGRATION の再判定「統合、追記対象あり」）。要件の文面は元 Issue の着地形（コメント 5321957698）、受け入れ基準は本文の成功基準 1〜4。成功基準 5（実データの dry-run 検証）は一回限りの実測なので収録していない。NF-001（起動時に同期、ユーザー操作なし）は旧 PoC ファイルの移行を指し、FR-014〜FR-019 の明示 operation による移行には当たらない。
- v2 r1（2026-12-10、#8149）：設計正本 #7007 で廃止・不採用と決まった機能に関わる要件 1 行に「廃止済み」と明記した（行の全体ではなく、当該の機能に関わる部分が対象）（オーナー裁定 2026-12-10「削除も履歴への分離もせず、廃止済みと明記して仕様に残す」）。対象：（ID なし）。文面は変えていない。
