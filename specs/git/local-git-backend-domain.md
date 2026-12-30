---
id: local-git-backend-domain
title: Local Git Backend Domain（Ref / Worktree・Inventory・Cleanup）
area: git
version: 4
revision: 1
status: current
depends_on: []
issues:
  - 1644
supersedes_issues:
  - 1644
---

# Local Git Backend Domain（Ref / Worktree・Inventory・Cleanup）

> 転記注記：出典は Issue #1644 のコメント側に格納された spec artifact（`doc:spec.md`、コメント ID 4083139439。2026-03-21 の domain topology rewrite と 2026-03-24 の責務境界 refresh を経た現行形）。FR-001〜FR-012 は原典 ID を保持し、原典 NFR-001〜NFR-005 は NF-001〜NF-005 へ対応づけた。受け入れ基準は、User Story 1〜5 の Acceptance Scenarios 14 件を AC-001〜AC-014 へ、成功基準 SC-001〜SC-005 を AC-015〜AC-019 へ、acceptance checklist（コメント ID 4083140936）8 件を AC-020〜AC-027 へ対応づけた（原典のチェック欄は持ち越さない）。data-model（コメント ID 4083140563）は設計節へ転記した。plan／research／quickstart／tasks は転記対象外とし、出典に残す。Issue は COMPLETED でクローズされ、実装は releases v8.13.0（#1686）・v8.15.0（#1702）・v9.0.0（#1994）に収録された。
>
> 本仕様は #1647（プロジェクト管理）・#1643（GitHub 統合）・#1649（PR 管理）から local Git backend の正本として参照される位置づけであり、転記済み仕様の本文照合でも本ドメインの契約（ref inventory／worktree instance／invalidation）の引き継ぎ先は確認できなかった（workspace-initialization（#1934）は本 SPEC を「未転記」と明記して参照する）。このため独立ファイルとして転記する。Branches window の表示契約は repository-browser-window（#2009）が持ち、本仕様はその背後の backend domain を定める。

## 目的と対象範囲

本仕様は gwt の local Git backend の正本である。GitHub API を必要としないローカルリポジトリ状態の振る舞い、すなわち git CLI のラッピング、ref inventory、worktree projection、branch inventory の snapshot／detail hydration、cache／invalidation、cleanup／protection／gone／divergence の解決、worktree の materialization／focus ルールを定める。shell は backend の真実を定義せず、本ドメインの projection を消費する。

所有範囲は次のとおり。

- local branch／ref／worktree の inventory と projection の意味論
- GitHub API を必要としない local Git state の読み書き
- branch inventory の snapshot／detail hydration、cache、invalidate のルール
- worktree materialization の create／focus／ambiguity のルール
- cleanup の安全性、protection、gone／divergence、display name のフォールバック入力、安定した worktree identity

## 対象外

- GitHub Issue／Spec 検索、バージョン履歴、release／tag の取得（#1643 の範囲）
- PR の作成／更新／状態／レビューのライフサイクル（#1649 の範囲）
- Worktree-Issue linkage の正本と exact issue cache の永続化（#1714 の範囲）
- プロジェクトの open／close／create／switch の orchestration（#1647 の範囲）
- workspace shell の構成、canvas／browser のレイアウト、ウィンドウ復元（#1654 の範囲）

## 用語

- **ref inventory**：local refs と remote refs を統一的に列挙する inventory。実体化済み worktree とは別概念。
- **worktree instance**：実体化された worktree を表すドメイン概念で、display name・issue linkage・tool usage・divergence・gone／current／protected／safety を保持または解決できる。
- **projection**：ref inventory の `local`／`remote`／`all` の見え方、および worktree instance の射影。
- **hydration**：inventory snapshot に対して detail（display name、linkage、safety 等）を後から解決して付与すること。
- **canonical name**：同名の local／remote ref を 1 つの inventory entry として扱う際の正規化されたブランチ名。

## 振る舞い

### User Story 1 - Browse local / remote / all refs as inventory（P0）

開発者として、実体化済み worktree とは別に、local refs と remote-only refs を統一 inventory として検索・絞り込みしたい。同じ repo で `Local`、`Remote`、`All` を切り替え、projection ごとに意図した ref 集合だけが見える。

### User Story 2 - Resolve refs to worktree actions（P0）

開発者として、選択した ref に対して、新規 worktree を作るか既存 worktree を開くかを一貫したルールで決めたい。remote-only ref、local ref without worktree、local ref with existing worktree の 3 パターンで、resolution が `create`／`focus`／explicit choice に分岐する。

### User Story 3 - Keep worktree meaning in the domain（P0）

開発者として、display name、issue linkage、safety、tool usage などを shell ではなく worktree domain から一貫して引きたい。worktree instance projection を読み出し、display-name fallback、divergence、tool usage、safety が同じ projection から得られる。display name の解決順は「手動 display_name → issue linkage → AI summary → branch name」である。

### User Story 4 - Provide stable worktree identity for execution sessions（P0）

開発者として、agent／terminal execution が branch 文字列ではなく worktree instance identity を参照できるようにしたい。worktree から起動した agent／terminal session の metadata が stable worktree identity を持ち、shell がその id だけで parent relation を解決できる。

### User Story 5 - Provide reusable local Git backend services to adjacent specs（P0）

開発者として、shell・project lifecycle・PR／GitHub 連携が local Git backend の正本を再定義せず、同じ projection／invalidation ルールを再利用できるようにしたい。Branch Browser 表示、project open、PR status 参照、issue cache 連携の代表変更を分類したとき、local Git backend 変更は常に本仕様に帰属できる。

### Edge Cases

- same-name local/remote ref がある場合、`All` projection は 1 つの canonical inventory entry で `hasLocal`／`hasRemote` を区別する
- upstream が gone の local branch は inventory と worktree instance の両方で `isGone` を保持するが、即 cleanup 候補とは同一視しない
- gwt が作り、まだ一度も GitHub に送っていない branch は、gone ではない。Git はどちらも `[gone]` と答えるので、作った時に付けた印で見分ける（FR-013）
- local branch に worktree が複数あるなど 1 ref → multiple instances の状態を検出した場合、domain は ambiguity を明示し、暗黙に 1 つを選ばない
- remote-only ref は inventory に存在しても worktree instance projection へ昇格してはならない
- display name、issue linkage、tool usage が欠けても branch name fallback で projection を維持しなければならない
- shell maximize/restore や tab switching は local Git backend refresh policy の owner ではなく、この domain を request する consumer に留まる
- issue linkage／exact cache miss は #1714 の責務であり、この domain が GitHub lookup semantics の owner になってはならない

## 機能要件

- **FR-001**: domain は `ref inventory` と `worktree instance` を別概念として持たなければならない
- **FR-002**: ref inventory は `local`、`remote`、`all` の projection を提供しなければならない
- **FR-003**: remote-only refs は worktree instance を持たず、inventory 上の存在として扱わなければならない
- **FR-004**: selected ref に対して `create worktree`／`focus existing worktree` の解決ルールを定義しなければならない
- **FR-005**: worktree instance は display name、issue linkage、tool usage、divergence、gone／current／protected／safety を保持または解決できなければならない
- **FR-006**: cleanup／branch protection／PR linkage の判定は worktree instance を単位に行わなければならない
- **FR-007**: shell（#1654）は branch truth を重複実装せず、本 domain projection を参照しなければならない
- **FR-008**: execution session から参照できる stable worktree identity を提供しなければならない
- **FR-009**: same-name local/remote refs の canonicalization ルールを projection に明示しなければならない
- **FR-010**: GitHub API を必要としない local Git backend responsibilities は本 spec で定義されなければならない
- **FR-011**: domain は inventory snapshot、worktree projection、action resolution、detail hydration、cache invalidation の reusable backend interface を定義しなければならない
- **FR-012**: #1654、#1647、#1649、#1714、#1643 は adjacent owner または consumer として本 domain を参照し、local Git behavior を再定義してはならない
- **FR-013**: gwt が作った branch には、作った時に「まだ GitHub に無い」と印を付ける。GitHub にあると分かった時（gwt が送った、`origin` の追跡する ref がある）に、印を消す。消された branch の ref を片付ける fetch の前にも確かめる。印のある branch は、追跡先が無くても gone と判定せず、片付けの候補にしない。送ったことを見ていない時は、残す方へ倒す。統合先に入っているかの判定は変えない

## 受け入れ基準

- **AC-001**: local refs と remote refs が存在する状態で inventory mode を `Local` にすると、local refs だけが表示される（原典 US1 シナリオ 1）（読み替え、2026-12-26 に明記：`Local`／`Remote`／`All` の切り替えは画面に無い。手元のブランチの一覧と、GitHub にだけあるブランチの一覧（On GitHub only）を分けて出す。後継は specs/gui/repository-browser-window.md。削除せず明記して残す）
- **AC-002**: Given local refs と remote refs が存在する、When inventory mode を `Remote` にする、Then remote-only refs を含む remote projection が表示される（原典 US1 シナリオ 2）（読み替え、2026-12-26 に明記：`Local`／`Remote`／`All` の切り替えは画面に無い。手元のブランチの一覧と、GitHub にだけあるブランチの一覧（On GitHub only）を分けて出す。後継は specs/gui/repository-browser-window.md。削除せず明記して残す）
- **AC-003**: 同じ canonical branch 名の local/remote ref がある状態で inventory mode を `All` にすると、identity を壊さない統合 projection として表示できる（原典 US1 シナリオ 3）（読み替え、2026-12-26 に明記：`Local`／`Remote`／`All` の切り替えは画面に無い。手元のブランチの一覧と、GitHub にだけあるブランチの一覧（On GitHub only）を分けて出す。後継は specs/gui/repository-browser-window.md。削除せず明記して残す）
- **AC-004**: remote-only ref を選択して open action を行うと、worktree create flow が提案される（原典 US2 シナリオ 1）
- **AC-005**: local branch に既存 worktree instance がある状態で open action を行うと、既存 worktree instance が返される（原典 US2 シナリオ 2）
- **AC-006**: local branch はあるが realized worktree がない状態で open action を行うと、worktree create flow が提案される（原典 US2 シナリオ 3）
- **AC-007**: worktree instance がある状態で display name を解決すると、「手動 display_name → issue linkage → AI summary → branch name」の順で決まる（原典 US3 シナリオ 1）（一部置き換え、2026-12-26 に明記：呼び名に AI の要約は使わない。削除せず明記して残す）
- **AC-008**: cleanup を検討する際、safety は protected／current／agent-running／change／unpushed／pr-state を含めて判定できる（原典 US3 シナリオ 2）
- **AC-009**: issue linkage または tool usage が更新されたとき、shell は worktree projection の再構築におけるこの domain 更新だけを見ればよい（原典 US3 シナリオ 3）
- **AC-010**: Given worktree から agent/terminal が起動される、When session metadata を記録する、Then 参照先 worktree instance を安定して特定できる（原典 US4 シナリオ 1）
- **AC-011**: Given branch display name が変わる、When session relation を再評価する、Then branch label ではなく worktree identity を使うため親 relation は壊れない（原典 US4 シナリオ 2）
- **AC-012**: Given Branch Browser が ref inventory を必要とする、When backend projection を参照する、Then shell ローカル merge ロジックではなく `#1644` の projection を使う（原典 US5 シナリオ 1）
- **AC-013**: Given project open または manual refresh が repo state invalidation を起こす、When backend refresh policy を決める、Then invalidation reason と refresh boundary は `#1644` で定義される（原典 US5 シナリオ 2）
- **AC-014**: Given PR/GitHub 機能が local branch/worktree context を必要とする、When local Git state を参照する、Then adjacent spec は `#1644` の振る舞いを消費し、再定義しない（原典 US5 シナリオ 3）
- **AC-015**: Branch Browser が本仕様の domain projection だけで `Local / Remote / All` を表示できる（原典 SC-001）（読み替え、2026-12-26 に明記：`Local`／`Remote`／`All` の切り替えは画面に無い。手元のブランチの一覧と、GitHub にだけあるブランチの一覧（On GitHub only）を分けて出す。後継は specs/gui/repository-browser-window.md。削除せず明記して残す）
- **AC-016**: remote-only ref と realized worktree instance を混同しない（原典 SC-002）
- **AC-017**: worktree create/focus の判断ルールがテストで固定される（原典 SC-003）
- **AC-018**: display name／safety／cleanup／linkage の正本が shell 側へ漏れない（原典 SC-004）
- **AC-019**: 代表的な backend change の owner が一意に分類できる（branch inventory/perf/cache/invalidate = 本仕様、project open orchestration = #1647、issue cache sync = #1714、GitHub search/version history = #1643、PR lifecycle = #1649）（原典 SC-005）
- **AC-020**: 本仕様が GitHub-free local Git backend behavior の canonical owner として定義されている（原典 acceptance checklist）
- **AC-021**: adjacent specs が local Git backend concerns を本仕様へ委譲している（原典 acceptance checklist）
- **AC-022**: `Local / Remote / All` が ref inventory behavior として定義されている（原典 acceptance checklist）（読み替え、2026-12-26 に明記：`Local`／`Remote`／`All` の切り替えは画面に無い。手元のブランチの一覧と、GitHub にだけあるブランチの一覧（On GitHub only）を分けて出す。後継は specs/gui/repository-browser-window.md。削除せず明記して残す）
- **AC-023**: remote-only refs が worktree instances として扱われない（原典 acceptance checklist）
- **AC-024**: same-name local/remote refs が ambiguity なく canonical identity を保つ（原典 acceptance checklist）
- **AC-025**: worktree create/focus resolution rules が明示されている（原典 acceptance checklist）
- **AC-026**: worktree display name／linkage／safety が domain-owned のままである（原典 acceptance checklist）
- **AC-027**: shell consumers が Sidebar 固有の前提なしに domain を使える（原典 acceptance checklist）
- **AC-028**: Given gwt が作り、コミットのある branch をまだ送っていない、When 片付けの候補を調べる、Then gone にも候補にもならない。送った後に GitHub で消えると、だれが送った物でも gone になる（FR-013）

## 非機能要件

- **NF-001**: domain projection は Sidebar の有無に依存してはならない（原典 NFR-001）
- **NF-002**: local/remote/all projection は branch identity を壊さず、同名 ref の扱いを曖昧にしてはならない（原典 NFR-002）
- **NF-003**: worktree instance projection は cleanup、popup detail、canvas card、session edge の共通正本にならなければならない（原典 NFR-003）
- **NF-004**: ownership boundary は正確かつ非重複でなければならず、同じ local Git backend concern を複数 spec の canonical scope に置いてはならない（原典 NFR-004）
- **NF-005**: local Git backend cache/invalidation は shell 固有の UI レイアウトや GitHub online availability を前提にしてはならない（原典 NFR-005）

## 依存仕様

- なし（adjacent owner／consumer は #1654・#1647・#1649・#1714・#1643 で、いずれも未転記のため depends_on には入れず本文で言及する）

## 設計

原典 data-model（コメント ID 4083140563）の転記。

### Ref inventory

- `BranchRefEntry`：`id`、`canonicalName`、`hasLocal`、`hasRemote`、`localName?`、`remoteName?`、`upstream?`、`ahead`、`behind`、`divergenceStatus`、`isCurrent`、`isGone`
- `BranchBrowserFilterMode`：`local`、`remote`、`all`
- `RefInventorySnapshot`：`projectPath`、`generatedAt`、`entries`、`primaryBranch`

### Worktree instance

- `WorktreeInstance`：`id`、`path`、`branchName`、`commit`、`isCurrent`、`isProtected`、`isGone`、`displayName?`、`linkedIssue?`、`lastToolUsage?`、`safetyLevel`
- `BranchInventoryDetail`：`branchId`、`displayName?`、`linkedIssue?`、`lastToolUsage?`、`safetyLevel?`

### Local Git backend services

- `InventoryInvalidationReason`：`repoStateChanged`、`worktreeCreated`、`worktreeDeleted`、`branchMetadataChanged`、`manualRefresh`
- consumer request → `RefInventorySnapshot | WorktreeInstance | BranchInventoryDetail`

### Resolution rules

- selected ref → `ExistingWorktreeInstance | CreateWorktreeAction`
- execution session → `worktreeInstanceId`

原典 plan（コメント ID 4083139701）の要約：backend の実装面は `crates/gwt-tauri/src/commands/branches.rs`、`cleanup.rs` と project／shell フローから消費される local Git helpers。shell／project／PR の consumer が branch inventory や refresh policy の偶発的な owner にならないことが前提である。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #1644 から転記。原典はコメント格納型（spec artifact 一式）。内容は原文どおりとし、ID の対応づけのみ行った。
- v2 r1（2026-12-08、#8149）：原典（Issue #1644 のコメント 4083139439）と箇条単位で照合し、Given／When の句が落ちていた受け入れ基準 6 件（AC-002・AC-010〜AC-014）の文面を原典の Acceptance Scenario の全文へ差し替えた。追加 0 件。
- v3 r1（2026-12-26、#8149）：意味変更。一覧の切り替えと呼び名の順に、今の形を明記した。文面は変えていない。
- v4 r1（2026-12-28、#7670）：意味変更。まだ送っていない branch を、GitHub で消された branch と分けた（FR-013・AC-028）。gwt は作った時に追跡先の名前だけを決めるため、送れなかった branch の、ここにしか無いコミットが、終わった物として片付けに出ていた。
