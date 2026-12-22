---
id: project-memo-store
title: プロジェクトメモストア — repo-scoped ノート管理・永続化
area: core
version: 1
revision: 1
status: retired
depends_on: []
issues:
  - 2007
supersedes_issues:
  - 2007
---

# プロジェクトメモストア — repo-scoped ノート管理・永続化

> 転記注記：出典は Issue #2007 の本文に格納された SPEC 本体（`artifact:spec`）。原典自身が状態を「removed」と宣言しているため、本ファイルは status: retired として転記する。原典の成功基準 SC-001〜SC-003 は AC-001〜AC-003 へ、NFR-001〜NFR-003 は NF-001〜NF-003 へ対応づけた。FR-001〜FR-010 は原典 ID を保持する。
>
> 廃止の記録：2026-05-07 時点で Memo window は product surface から削除された。これに伴い project-scoped notes domain、canonical storage、create / update / delete / list API、GUI runtime bridge は active contract ではない。2026-05-10 の completion reconciliation によれば、SPEC-2016 が Memo surface、protocol/runtime events、notes-store bridge を撤去した。Memo または notes domain を再導入する場合は、この SPEC をそのまま再開せず、Board / Knowledge Bridge / workspace projection との重複を再評価して新しい owner SPEC を作る（原典の指示）。

## 目的と対象範囲

本仕様は、canvas GUI 上の Memo window が参照・更新する project-scoped notes domain を定義していた。window chrome や pane layout は frontend GUI owner が持ち、本仕様は memo data model・storage・mutation contract を持っていた。

現行も有効な契約は次の1点のみである：既存の legacy workspace JSON に `"preset": "memo"` が含まれていても restore failure にはせず、読み込み時に該当 window を drop する。

背景：現行 `poc/terminal` の `Memo` preset は mock content のみを表示しており、notes の実体は未定義だった。一方で GUI への本番移行では、Memo window も Branches や File Tree と同様に owner spec を持つ必要があった。メモは shell transcript や board 投稿とは異なり、repo に紐づく個人作業メモとして local-first で扱うのが自然である。

## 対象外

- Memo window の window chrome や pane layout（frontend GUI owner の範囲）。
- Memo / notes domain の再導入そのもの（再導入時は新しい owner SPEC を作る）。

## 用語

- **repo hash**：repo identity を表す識別子。メモの保存先は worktree path ではなく repo identity で決まる。
- **note**：`id`, `title`, `body`, `pinned`, `created_at`, `updated_at` を持つメモ entity。

## 振る舞い

以下はいずれも削除前の振る舞い（historical record）である。

### US-1: 開発者が repo 単位のメモを保持できる (P0) -- removed

1. 同じ repo hash を持つ worktree がある状態で Memo window を開くと、同じ note 集合が見える。
2. 別の repo を開いている状態で Memo window を開くと、別の memo 集合が表示される。
3. memo を更新して保存しても、repo 配下の git 管理ファイルは更新されない。

### US-2: 開発者が複数メモを整理できる (P0) -- removed

1. Memo window が開いている状態で note を作成すると、新しい note が追加される。
2. note が存在する状態で title / body / pinned 状態を更新すると、変更が保存される。
3. note が存在する状態で note を削除すると、一覧から消える。
4. 複数の note がある状態で一覧を表示すると、pinned first、その後 `updated_at` 降順で並ぶ。

### US-3: 開発者が壊れた local data でも作業を継続できる (P1) -- removed

1. memo storage が破損している状態で app を起動しても、app 全体は起動する。
2. memo storage の parse に失敗する状態で Memo window を開くと、読み込み失敗を user-facing に示せる。
3. recovery 後に保存し直すと、正常 state へ戻せる。

### エッジケース

- `~/.gwt/notes/` ディレクトリが存在しない場合、初回書き込み時に自動作成する。
- `notes.json` が空ファイル（0バイト）の場合、空の note 集合として扱い parse error にしない。
- 同時に複数プロセスから同じ `notes.json` へ書き込んだ場合、atomic replacement により最後の書き込みが勝つ。
- note body が非常に大きい（数 MB）場合でも、一覧取得時に body 全体を読み込む設計を許容する（v1）。
- repo hash の衝突が発生した場合、別 repo のメモが混在するリスクがあるが、v1 では許容する。

## 機能要件

- **FR-001**: memo domain は project-scoped でなければならず、worktree path ではなく repo identity で保存先を決定する。
- **FR-002**: canonical storage path は `~/.gwt/notes/<repo-hash>/notes.json` とする。
- **FR-003**: note entity は少なくとも `id`, `title`, `body`, `pinned`, `created_at`, `updated_at` を持たなければならない。
- **FR-004**: note body は local plain text または Markdown text として保持し、frontend は raw text を round-trip できなければならない。
- **FR-005**: domain は create / update / delete / list を提供しなければならない。
- **FR-006**: list は pinned first、その後 `updated_at` descending、最後に `id` の安定順で返さなければならない。
- **FR-007**: storage write は partial write を避けるため atomic replacement で行わなければならない。
- **FR-008**: parse error や validation error は domain error として返し、app process 全体を panic させてはならない。
- **FR-009**: memo domain は repo 配下ファイルや git metadata を変更してはならない。
- **FR-010**: GUI layer は memo の並び替えや保存規約を独自実装せず、本 domain contract を利用しなければならない。

## 受け入れ基準

- **AC-001**: Memo window の本実装がこの domain contract だけで note 一覧・更新・削除を扱える（原典 SC-001。削除前の基準）。
- **AC-002**: 同一 repo の複数 worktree から同じ memo 群を共有できる（原典 SC-002。削除前の基準）。
- **AC-003**: storage 破損時も GUI 全体は起動継続し、memo surface でエラーを扱える（原典 SC-003。削除前の基準）。

## 非機能要件

- **NF-001**: 空の repo でも memo storage は遅延作成できなければならない（原典 NFR-001）。
- **NF-002**: note 数が数百件規模でも一覧取得が体感的に即時であること（原典 NFR-002）。
- **NF-003**: storage schema 拡張時は backward compatible な読み込み経路を先に用意すること（原典 NFR-003）。

## 依存仕様

- Memo ウィンドウ（#2016）：Memo surface の owner であり、本仕様の撤去を行った仕様。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #2007 から転記。原典が removed を宣言しているため status: retired とした。廃止の経緯は冒頭の廃止の記録を参照。
