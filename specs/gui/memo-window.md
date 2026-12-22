---
id: memo-window
title: メモウィンドウ — ノート一覧・編集・pin・repo-scoped 管理
area: gui
version: 1
revision: 1
status: retired
depends_on:
  - project-memo-store
issues:
  - 2016
supersedes_issues:
  - 2016
  - 2010
---

# メモウィンドウ — ノート一覧・編集・pin・repo-scoped 管理

> 転記注記：出典は Issue #2016 の本文に格納された SPEC 本体（`artifact:spec`）。原典自身が状態を「removed」と宣言しているため、本ファイルは status: retired として転記する。原典の成功基準 SC-001〜SC-004 は AC-001〜AC-004 へ、NFR-001・NFR-002 は NF-001・NF-002 へ対応づけた。FR-001〜FR-005 は原典 ID を保持する。
>
> 廃止の記録：2026-05-07 の現行判断により、Memo ウィンドウは product surface ではないため GUI / protocol / runtime / notes store から削除された。`memo` preset は legacy workspace JSON を壊さず読み込むための互換値としてのみ残し、restore 時には該当 window を drop する。新規 Add window、WebSocket `create_window`、frontend unit registry、README の利用者向け導線には Memo を表示しない。2026-05-10 の completion reconciliation で、Memo surface・protocol/runtime events・notes-store bridge が残っていないことが確認された。Memo を再導入する場合は、この SPEC をそのまま再開せず、現行 canvas / Board / Knowledge Bridge との責務分担を再検討する（原典の指示）。

## 目的と対象範囲

本仕様は、GUI canvas workspace 上の Memo ウィンドウ（ノート一覧表示・編集・pin 操作・UX）を定義していた。ドメインロジック（ノートモデル・永続化・repo-scoped ストレージ）はプロジェクトメモストア（#2007）が所有し、本仕様は GUI ウィンドウとしての振る舞いのみを責務とした。backend のメモストア cache / API を再利用し、frontend 側に独自の永続データモデルを作らないことが前提だった。

現行も有効な契約は次の1点のみである：`memo` preset は legacy workspace JSON の互換値としてのみ残り、restore 時には該当 window を drop する。

## 対象外

- ノートのドメインモデル・永続化・repo-scoped ストレージ（プロジェクトメモストア #2007 の範囲）。
- Memo / notes domain の再導入そのもの（再導入時は責務分担を再検討して新しい owner SPEC を作る）。

## 用語

- **repo-scoped**：ノートの所属が worktree path ではなく repo identity で決まること。定義はプロジェクトメモストア（#2007）に従う。

## 振る舞い

以下はいずれも削除前の振る舞い（historical record）である。

### US-1: 開発者が Memo ウィンドウでノート一覧を閲覧できる (P1) -- removed

1. Memo ウィンドウを開いたとき、現在のリポジトリに紐づくノートが一覧表示される。
2. ノートが存在しない場合、空状態のメッセージが表示される。
3. pin されたノートが一覧の上部に表示される。

### US-2: 開発者が Memo ウィンドウでノートを作成・編集できる (P1) -- removed

1. 新規作成操作を実行したとき、編集可能な空のノートが生成される。
2. ノートを選択して編集したとき、変更が即座に保存される。
3. ノートを pin / unpin したとき、一覧での表示順が即座に反映される。

### エッジケース

- ノートの編集中に backend との通信が切断された場合、ローカル変更を保持し再接続時に同期する。
- 同一ノートを複数の canvas セッションで同時編集した場合の競合ハンドリング。
- リポジトリを切り替えた場合、ノート一覧が新しいリポジトリのものに切り替わること。

## 機能要件

- **FR-001**: Memo ウィンドウは #2007 のメモストア cache / API を使用し、frontend 側に独自のノートモデルを持たない。
- **FR-002**: ノート一覧は repo-scoped で表示し、pin されたノートを優先表示する。
- **FR-003**: ノートの作成・編集・削除・pin / unpin 操作を提供する。
- **FR-004**: ノート編集の変更は即座に永続化する。
- **FR-005**: ウィンドウは canvas workspace の共通 contract（move / focus / arrange / stack / persistence）に準拠する。

## 受け入れ基準

- **AC-001**: Memo ウィンドウでノート一覧の閲覧ができる（原典 SC-001。削除前の基準）。
- **AC-002**: ノートの作成・編集・削除ができる（原典 SC-002。削除前の基準）。
- **AC-003**: pin / unpin 操作で一覧の表示順が反映される（原典 SC-003。削除前の基準）。
- **AC-004**: canvas workspace の共通 window contract に準拠している（原典 SC-004。削除前の基準）。

## 非機能要件

- **NF-001**: ノート一覧の表示は backend cache の読み込み完了後 200ms 以内に描画する（原典 NFR-001。削除前の要件）。
- **NF-002**: ウィンドウの user-facing copy は英語のみとする（原典 NFR-002）。

## 依存仕様

- プロジェクトメモストア（`project-memo-store`、#2007）：ノートのドメイン owner であり、本仕様と同時に retired として転記した。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #2016 から転記。原典が removed を宣言しているため status: retired とした。廃止の経緯は冒頭の廃止の記録を参照。
- 束ね記録（2026-12-04、#8148 第30弾）: Issue #2010（GUI SPEC: Knowledge Workspace Windows）を本仕様と profile-window（#2015）・knowledge-bridge-window（#2017）へ束ねた。根拠は #2010 本文自身の SUPERSEDED 宣言（#2015・#2016・#2017 への分割）とクローズコメント（issuecomment-4249404025）で、クローズ理由は分割による後継への移行であり不採用ではない。照合結果: #2010 本文に固有の FR／AC は無く（分割宣言と tasks のみ）、Memo ウィンドウ分（ドメイン所有 #2007）は本仕様（retired）が引き継ぎ、ドメイン所有の対応は本仕様の depends_on（project-memo-store）に残る。
