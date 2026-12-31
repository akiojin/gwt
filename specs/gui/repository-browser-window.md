---
id: repository-browser-window
title: リポジトリブラウザウィンドウ — ブランチ一覧・ファイルツリー閲覧
area: gui
version: 13
revision: 1
status: current
depends_on:
  - git-view-branch-linkage
  - file-tree-browser
  - launch-wizard
  - worktree-cleanup
issues:
  - 2009
  - 8069
supersedes_issues:
  - 2009
---

# リポジトリブラウザウィンドウ — ブランチ一覧・ファイルツリー閲覧

> 転記注記：出典は Issue #2009 のコメントに再投稿された SPEC 本体（2026-10-02、`artifact:spec` 全2部、issuecomment-5947081177／5947081316）。本体に 2026-05-07 Cross-reference、2026-05-16／05-18／05-20／05-22／06-01（2件）／06-08（2件）の各 Amendment と Issue #4825 superseding amendment を含む。原典の成功基準 SC-001〜SC-037 は AC-001〜AC-037 へ、NFR-001〜NFR-013 は NF-001〜NF-013 へ対応づけた。FR-001〜FR-072 は原典 ID を保持する。
>
> 差異注記：2026-07-28 の棚卸しコメント（issuecomment-5101163168）により、Branches window の mount が到達不能であることが記録されている（`presetSurface` が "work" を返し、FR-003／FR-004／FR-005／FR-016／FR-018 は到達不能なコード内にのみ実装されている）。完成させるか削除するかの判断は未決で、cleanup ロジック自体は Work surface 経由で存続している。内容は原文どおり転記し、ここに差異を記録する。（2026-12-25 更新：全体のモックに合わせ、キャンバスの Branches window と File Tree window は作り直さず、1 つの「ブランチの画面」にまとめる。入口・表示・片付け・ファイル閲覧は FR-077〜FR-094 が現行であり、キャンバスの窓を前提とする FR-001〜FR-018・FR-022〜FR-041・FR-046〜FR-058・FR-064〜FR-072 と、対応する受け入れ基準は、画面としては作らない。片付けの実行中の進み・再接続・結果の契約 FR-042〜FR-045・FR-059〜FR-063・FR-073・FR-074 は、ブランチの画面でもそのまま使う。どこからも開けないまま残っていたキャンバスの Branches window の一覧の画面側の実装は、#9183 で撤去した。`load_branches`／`branch_entries` の受け口は backend に残る）
>
> 原典内の supersession：FR-011 は Phase 1（2026-05-16）で再確認され、Phase 2（2026-05-18）で限定的に緩和されたため、現行形で転記し履歴を注記した。FR-054 の「手動 Refresh で回復」は FR-064 で、FR-053 は FR-065 で、FR-052 は FR-066 で、FR-005 と US-2 シナリオ2 は FR-070 で、それぞれ更新された。FR-059 の「operation_id は optional で未指定時は backend が生成する」は Issue #4825 amendment で supersede され、cleanup request では operation_id が必須になった（FR-060〜FR-063 の tracking と stale-event isolation は有効のまま）。いずれも各所に注記を付けた。

## 目的と対象範囲

本仕様は、#1784 の子 SPEC として repo 由来の閲覧 window（Branches window と File Tree window）を定義する。branch list data は Git ビュー・ブランチ連携（#1937）が、file tree domain はファイルツリーブラウザ（#2006）が所有する。Launch Wizard 関連の責務は Launch Wizard（#2014）に移管済み。

所有サーフェス：Branches window、File Tree window、Branch selection UI、Branch cleanup modal / result flow。

背景：現行 frontend では Branches window と File Tree window が canvas 上の window として動いている。frontend を本番へ昇格するにあたり、これらの repo 由来の閲覧 window を #1784 親 SPEC から分離し、ブランチ閲覧・cleanup・ファイルツリー閲覧に集中した GUI 契約として固定する必要がある。加えて、canvas 全体の wheel handler と window 内スクロールの優先順位、cleanup 実行中の応答性、remote-tracking branch の安全な解決条件に加え、Branches 一覧が即時に表示され loading を出したまま inventory と cleanup metadata を段階的に hydrate できること、base branch を常に先頭固定したうえで通常 branch が newest-first で安定していることを明文化する必要がある。さらに cleanup の `Safe` は「ローカル base branch が最新であること」ではなく、「cleanup execution branch が canonical base branch に実質的に merge 済みであること」を意味し、gwt の通常 branch workflow（remote branch 作成 → local tracking branch materialize）に合わせて canonical remote base を優先して判定しなければならない。

## 対象外

- branch list data のドメイン契約（#1937 の範囲）、file tree / file content のドメイン契約（#2006 の範囲）。
- Launch Wizard の launch settings 編集 UI（#2014 へ移管済み）。
- Workspace lifecycle signal と cleanup candidate prompt（SPEC-2359 が owner。本仕様は Branches window presentation、Branch Cleanup confirmation/result UI、destructive branch/worktree cleanup execution semantics を持ち、Workspace cleanup は Branch Cleanup の guardrails と実行を再利用する。2026-05-07 Cross-reference）。
- File Tree の Phase 3 以降の backlog：syntax highlighting、in-file 検索（Ctrl+F）、viewer pane の word wrap toggle / minimap、hex insert / delete（size 可変編集）、file rename / delete / create、multi-file undo（cross-file）。
- Issue #4825 superseding amendment の対象外（原典）：Persistent/session codex_fast_mode fields, legacy action names, force_filesystem_delete defaults, cleanup safety and deletion semantics, coordinator/discussion storage, and unused chrome localStorage keys are unchanged.

## 用語

- **inventory / hydrated**：branch 一覧の2段階表示。`inventory` は即時描画用、`hydrated` は cleanup metadata 解決済み state（フロントエンドプロトコル FR-024 と同じ契約）。
- **canonical base branch**：cleanup の merge 判定に使う基準 branch。execution branch の upstream remote に対する `develop` → `main` → `master` を優先する（FR-019）。
- **execution branch**：cleanup の実行対象として解決された local branch。remote-tracking row は upstream 完全一致の場合にのみ写像される（FR-006）。
- **last-known**：切断時に保持する直前の hydrate 済み cleanup 情報（FR-065）。

## 振る舞い

### US-1: 開発者が branch 一覧を素早く確認・絞り込み・選択できる (P0) -- in-progress

1. Given Branches window を開く / When 内容を確認する / Then window は即座に表示され、loading indicator を出しつつ他 window を固めずに branch inventory を描画できる。
2. Given branch inventory が表示されている / When cleanup metadata の計算が続いている / Then branch rows は表示を維持したまま cleanup badge/detail が後から hydrate される。
3. Given branch 一覧が表示されている / When 内容を確認する / Then local / remote の `main` / `master` / `develop` は `main` → `master` → `develop` の順で先頭固定され、同じ base 名では local row が remote row より先に並ぶ。
4. Given branch 一覧が表示されている / When base branch 以外の内容を確認する / Then branch は `last_commit_date` 降順の newest-first で並ぶ。
5. Given branch 一覧が表示されている / When `Local` / `Remote` / `All` filter を切り替える / Then 表示対象だけが変わり、backend の base-branch-first / newest-first ordering contract は変わらない。
6. Given branch 一覧が表示されている / When branch を single click する / Then 選択状態だけが変わる。
7. Given branch 一覧が表示されている / When branch を double click する / Then shared Launch Wizard が selected branch を引き継いで開く。
8. Given Branches window に縦スクロールが必要な branch 一覧が表示されている / When mouse wheel または trackpad scroll を使う / Then branch list がスクロールし、scroll 端でも canvas pan は始まらない。

### US-2: 開発者が安全に branch cleanup を実行できる (P0) -- in-progress

1. Given cleanable branch rows が表示されている / When cleanup toggle を使う / Then selected count と availability badge が更新される。
2. Given blocked branch（protected/current HEAD/active session/remote-tracking without local）がある / When cleanup selection を試みる / Then selection されず、理由が inline notice と detail に表示される（注記：protected base branch の local 削除可否は FR-070 で更新された）。
3. Given cleanup metadata がまだ hydrate 中の branch row がある / When cleanup selection を試みる / Then destructive action はまだ許可されず loading / unavailable copy が表示される。
4. Given remote-tracking row がある / When cleanup target を解決する / Then local branch の upstream がその remote ref と完全一致する場合にだけ local execution branch へ写像され、その row は execution branch の availability を継承する。
5. Given local `develop` が stale で `origin/develop` には feature branch が取り込まれている / When cleanup availability を表示する / Then local row と remote-tracking row は `Safe` になり、detail は `merged to origin/develop` を表示する。
6. Given gwt 管理外で作られた upstream を持たない local branch がある / When cleanup availability を表示する / Then local base に merge 済みでも `Safe` にはせず、`Risky` と `no upstream` detail を表示する。
7. Given cleanup confirm modal を開いている / When local cleanup を実行する / Then per-branch result が返り、branch list は同じ async loading contract で再読込される。
8. Given delete-remote を有効にして upstream がある branch を cleanup する / When cleanup を実行する / Then local cleanup 後に remote delete を試み、success / partial / failed が分かる。remote delete が遅延または失敗した場合も local cleanup 成功を失わず、backend-side timeout は per-branch partial result として表示される。
9. Given cleanup 実行中に backend error / socket close / backend-side timeout が発生する / When modal を確認する / Then frontend の固定短時間 timer で推測 failure を出さず、backend event または connection loss を結果確定 signal として扱い、`running` で固まらず再試行可能な状態に戻る。
10. Given cleanup 実行中 / When UI を操作する / Then tao event loop は block されず、window 全体が無応答にならない。

### US-3: 開発者が repo tree を閲覧できる (P0) -- in-progress

> 読み替え（2026-12-25）：「File Tree window」はブランチ画面の中のファイルの閲覧部と読む（FR-075・FR-076）。

1. Given File Tree window を開く / When 内容を確認する / Then repo root が表示される。
2. Given directory entry がある / When expand する / Then 子 entry を lazy load できる。
3. Given File Tree window / When 操作を試みる / Then 現時点では編集操作や rename は提供されない。
4. Given File Tree window に縦スクロールが必要な tree が表示されている / When mouse wheel または trackpad scroll を使う / Then file tree list がスクロールし、scroll 端でも canvas pan は始まらない。

### US-4: 開発者が失敗を window 単位で把握できる (P1) -- planned

1. Given branch inventory より後の cleanup hydration が失敗する / When window を確認する / Then 既存 rows は残したまま inline notice で失敗を表示する。
2. Given 初回 branch load そのものが失敗する / When window を確認する / Then window 単位の inline error として表示される。
3. Given cleanup modal が open で失敗が起きる / When modal を確認する / Then modal 上で結果を確認できる。
4. Given inline error が表示されている / When retry する / Then 正常表示へ戻せる。

### US-5: 開発者が File Tree を Worktree 単位で開ける (P0) -- planned（2026-05-16 Amendment）

> 置き換え（2026-12-25 に明記）：File Tree の独立した窓は撤去した（#4174、#7007 の廃止一覧）。後継は FR-075・FR-076。原典の記録として残す。

背景：File Tree window は現状 `tab.project_root` を暗黙固定で使い、左ペインの directory tree のみを描画している。Worktree ごとに作業中のファイル内容が異なる前提では、File Tree window をタブから独立させ、worktree picker → 左 directory tree / 右 file content viewer の構成へ拡張する必要がある。本 amendment は GUI 契約（picker modal、split viewer、hex viewer、size error、worktree lifecycle 整合）を所有する。file content read / binary 判定 / encoding 自動判定 / size limit は #2006 amendment が domain として所有する。

1. Given File Tree window を新規に開く / When window が初期化される / Then 即座に Worktree Picker modal が表示され、tree は picker を閉じるまで描画されない。
2. Given Worktree Picker modal が表示されている / When 一覧を確認する / Then gwt が管理する全 workspace（work/* worktree）と bare main repo が一覧表示される。
3. Given Worktree Picker modal が表示されている / When worktree を選択する / Then modal が閉じ、その worktree を root として File Tree が描画される。
4. Given 2 つ以上の worktree を同時に File Tree で見たい / When File Tree window をもう 1 つ開く / Then 個別の picker を経て別 worktree を表示できる。
5. Given Worktree Picker modal を表示中 / When キャンセル/閉じる操作を行う / Then File Tree window は中身を空状態（`Select a worktree to browse`）として残り、後で picker を再起動できる。

### US-6: 開発者が左右分割の File Tree window で内容を確認できる (P0) -- planned（2026-05-16 Amendment）

> 置き換え（2026-12-25 に明記）：File Tree の独立した窓は撤去した（#4174、#7007 の廃止一覧）。後継は FR-075・FR-076。原典の記録として残す。

1. Given Worktree が選択され File Tree が描画されている / When 左ペインで file entry を選択する / Then 右ペインに当該 file の内容（text または binary notice）が表示される。
2. Given 左右ペインの境界 splitter / When splitter を drag する / Then 比率が変わり、当該 window では次回以降も同じ比率で復元される。
3. Given window 幅が一定閾値未満（480 px 目安）になる / When layout を確認する / Then 自動で左右レイアウトから上下 stack レイアウトへ切替わる（上=tree、下=viewer）。
4. Given 右ペインに何も選択していない / When viewer を確認する / Then `Select a file to view` という placeholder が表示される。
5. Given 左右ペイン上で plain wheel を回す / When スクロール挙動を確認する / Then FR-013 と同様、各ペイン内に scroll が留まり canvas pan へ委譲されない。

### US-7: 開発者がテキスト/バイナリを適切な viewer で確認できる (P0) -- planned（2026-05-16 Amendment）

> 読み替え（2026-12-25）：「File Tree window」はブランチ画面の中のファイルの閲覧部と読む（FR-075・FR-076）。

1. Given UTF-8 / UTF-16 / Shift-JIS / EUC-JP のテキストファイル / When 右ペインで内容を表示する / Then text 表示モードで内容がそのまま読める。encoding 名は viewer header に表示される。
2. Given バイナリファイル（`binary` 判定）/ When 右ペインで viewer を確認する / Then `Cannot display as text` notice と `View as hex` ボタンが表示され、内容は自動表示されない。
3. Given バイナリファイル / When `View as hex` を押す / Then `00000000  00 11 AA BB CC DD EE FF  |......|` 形式（offset 8 桁 + 16 bytes/行 + ASCII サイドバー）で表示される。
4. Given hex viewer で表示中 / When ファイルが大きい（chunk 上限内）/ Then 仮想スクロールで viewport 分のみ表示する（将来拡張可能）。Phase 1 は全 chunk を一度に表示してよいが、size limit（10 MiB）で頭打ちする。
5. Given text mode 表示中の binary 判定ファイル / When `View as text` を押そうとする / Then binary 判定では text mode は無効化される（グレーアウト）。
6. Given text モード / When 表示中の text encoding を確認する / Then viewer header に検出 encoding（`UTF-8`, `Shift-JIS` 等）が表示される。

### US-8: 開発者が巨大ファイル/拒否ファイルでも GUI を凍らせない (P0) -- planned（2026-05-16 Amendment）

> 読み替え（2026-12-25）：「File Tree window」はブランチ画面の中のファイルの閲覧部と読む（FR-075・FR-076）。

1. Given file size > text 上限（既定 5 MiB）/ When text 表示を試みる / Then `File too large (NN MB). Open in external tool.` notice が表示され、内容は表示されない。`View as hex` も同様（10 MiB 超で同じ拒否）。
2. Given tree に表示されない path（#2006 deny rule 対象）/ When file content load を試みる / Then `Access denied` notice が表示され、内容は表示されない。
3. Given 表示中のファイルが外部から削除された / When viewer を確認する / Then `File no longer available` notice + 手動 reload ボタンが表示される。

### US-9: 開発者が worktree lifecycle と整合した File Tree を扱える (P1) -- planned（2026-05-16 Amendment）

> 置き換え（2026-12-25 に明記）：File Tree の独立した窓は撤去した（#4174、#7007 の廃止一覧）。後継は FR-075・FR-076。原典の記録として残す。

1. Given File Tree window が worktree A を表示中 / When worktree A が cleanup により削除される / Then 当該 File Tree window に `Worktree no longer available` notice が表示され、`Pick another worktree` ボタンで再 picker できる。
2. Given File Tree window が worktree A を表示中 / When 他の worktree B の cleanup が完了する / Then worktree A の File Tree は影響を受けず継続表示される。
3. Given Worktree picker modal を開いている / When worktree が cleanup により消える / Then picker 一覧は最新状態に更新され、消えた worktree は表示されない。

### US-10: 開発者がテキストファイルを編集して Save できる (P0) -- planned（2026-05-18 Amendment）

> 廃止済み（2026-12-25 に明記）：ファイルの編集・保存は撤去した。ファイルは読むだけとする（FR-075）。原典の記録として残す。

背景：Phase 1 amendment（2026-05-16）で FR-011 を「Phase 1 では read-only / Phase 2 で限定的な簡易テキスト編集を別途追加する予定」と明文化した。本 Phase 2 amendment はその「限定許可」を確定させ、File Tree window の viewer 内でテキスト編集と hex byte 編集（replace only）を許可する。rename / delete / create は Phase 2 でも禁止維持。書込み domain は #2006 Phase 2 amendment が所有し、本 SPEC は GUI edit affordance（dirty marker / Save / Discard modal / Conflict modal / read-only バッジ / undo）を所有する。

1. Given text viewer で読み込み済み / When キー入力で内容を変更する / Then dirty marker（●）が viewer header に表示され、Save ボタンが active になる。
2. Given dirty 状態 / When Ctrl+S（macOS は Cmd+S）または Save ボタンを押す / Then `save_file_content(mode="text")` が発行され、成功すると dirty marker が消えて Saved notice が短時間表示される。
3. Given Save 中 / When 他の操作を試みる / Then Save 完了まで Save ボタンと viewer 入力は disabled（race 回避）。
4. Given save が `Denied` / `ReadOnly` / `IoError` で失敗 / When error 応答を受ける / Then 対応する notice が viewer header に表示され、dirty 状態は維持される。
5. Given text viewer 内で Ctrl+Z / Cmd+Z を押す / Then ブラウザネイティブの undo が動作する（textarea native）。

### US-11: 開発者が外部変更との conflict を解決できる (P0) -- planned（2026-05-18 Amendment）

> 廃止済み（2026-12-25 に明記）：ファイルの編集・保存は撤去した。ファイルは読むだけとする（FR-075）。原典の記録として残す。

1. Given dirty 状態 + 外部で同 file を変更 / When Save を押す / Then Conflict modal が表示され、Overwrite / Reload / Cancel から選ぶ。
2. Given Conflict modal で Overwrite を選ぶ / When 確定する / Then `expected_metadata` を最新の disk metadata に置き換えた上で再 Save する。
3. Given Conflict modal で Reload を選ぶ / When 確定する / Then 編集内容を捨てて disk の最新を viewer に再読込する（dirty クリア）。
4. Given Conflict modal で Cancel を選ぶ / When 確定する / Then modal を閉じて何もせず、viewer は dirty 状態のまま維持される。

### US-12: 開発者が dirty を保持したまま他の操作に進める前に確認できる (P0) -- planned（2026-05-18 Amendment）

> 廃止済み（2026-12-25 に明記）：ファイルの編集・保存は撤去した。ファイルは読むだけとする（FR-075）。原典の記録として残す。

1. Given dirty 状態 / When 左ペインで別のファイルを click する / Then Discard modal が表示され、Save / Discard / Cancel から選ぶ。
2. Given dirty 状態 / When Worktree Picker を開こうとする / Then 同じ Discard modal が表示される。
3. Given dirty 状態 / When File Tree window を close する / Then 同じ Discard modal が表示される。close は modal で Save または Discard が選ばれた時のみ進む。Cancel ならば window はそのまま開く。
4. Given Discard modal で Save を選ぶ / When 通常の save flow が走る / Then 成功時に元の遷移が継続する。失敗時は modal を再表示し遷移は止まる。

### US-13: 開発者がバイナリファイルの 1 byte を hex で書き換えできる (P1) -- planned（2026-05-18 Amendment）

> 廃止済み（2026-12-25 に明記）：ファイルの編集・保存は撤去した。ファイルは読むだけとする（FR-075）。原典の記録として残す。

1. Given hex viewer / When 任意の byte cell を click する / Then 16 進 2 桁の入力 affordance が起動し、有効な hex（0-9 a-f A-F）のみ受け付ける。
2. Given hex byte 変更が確定 / When dirty marker が立ち、Save ボタンが active になる / Then `save_file_content(mode="hex", hex_offset, hex_byte)` 経由で disk に書込み。
3. Given hex viewer 内で Ctrl+Z / When 押す / Then custom undo stack で直前の hex 変更が取り消される。redo（Ctrl+Shift+Z / Cmd+Shift+Z）も同じ stack を使う。
4. Given Save 後 / When 再 open する / Then 変更した byte だけが置き換わり、ファイルサイズは不変。

### US-14: 開発者が read-only file を誤って編集しない (P1) -- planned（2026-05-18 Amendment）

> 廃止済み（2026-12-25 に明記）：ファイルの編集・保存は撤去した。ファイルは読むだけとする（FR-075）。原典の記録として残す。

1. Given read-only file（permissions.readonly=true）/ When viewer に読み込む / Then viewer header に "read-only" バッジが表示され、textarea は disabled、Save ボタンも disabled。
2. Given read-only file の hex viewer / When byte cell を click する / Then 入力 affordance は起動しない。

### US-15: 開発者が cleanup 実行中の対象 branch を把握できる (P0) -- planned（2026-05-20 Amendment）

背景：Branch Cleanup は backend の完了 event を source of truth として扱うため、長時間の cleanup でも false timeout は出さない。一方で running modal は対象件数だけを表示しており、どの branch を削除中か分からない。また `git worktree remove --force` が `Directory not empty` などで失敗した場合、ユーザーは cleanup を完了するための明示的な強制導線を持たない。

1. Given 複数 branch を選択して cleanup を実行する / When running modal を確認する / Then `Cleaning 2 of 5: work/foo` のように現在の branch と index / total が表示される。
2. Given cleanup が branch ごとに進む / When backend progress event が届く / Then modal は対象 branch の pending / running / done / failed state を更新する。
3. Given cleanup が完了する / When result event が届く / Then 既存の per-branch result summary と branch list refresh が維持される。

### US-16: 開発者が残骸 worktree を明示 opt-in で強制削除できる (P0) -- planned（2026-05-20 Amendment）

1. Given confirm modal で `Force remove remaining worktree files` を有効にする / When cleanup を実行する / Then request は `force_filesystem_delete=true` を backend へ送る。
2. Given `force_filesystem_delete=false` / When `git worktree remove --force` が `Directory not empty` で失敗する / Then cleanup は failed result を返し、filesystem fallback は実行しない。
3. Given `force_filesystem_delete=true` / When Git cleanup が filesystem residue で失敗する / Then backend は Git が登録している target worktree path に限定して recursive delete → `git worktree prune --expire now` → `git branch -D` を実行する。
4. Given protected / current HEAD / active session / remote-only / non-`work/*` branch / When force mode が有効でも / Then cleanup は従来通り blocked され、filesystem fallback は実行されない。

### US-17: 開発者が branch 行から直接 Resume / Launch できる (P0) -- planned（2026-05-22 Amendment）

背景：Branches window の上部 toolbar に `Resume` / `Launch Agent` / `Clean Up` が横並びで置かれているため、branch-specific action と list-level cleanup action が同じ操作群に見える。さらに `Repository branches · double-click to launch` の説明は、明示 button を提供している現行 UI では不要で、行操作の discoverability を逆に下げている。本 amendment は Branches window の presentation / interaction を整理する。`Local` / `Remote` / `All` は filter として上部に残す。`Resume` / `Launch` は各 branch row に常時表示する branch-specific action とし、`Clean Up` は cleanup toggle で選択された branch 群に対する list-level selection action として上部 toolbar に残す。

1. Given Branches window を開く / When branch rows を確認する / Then 各行の右端に compact text action `Resume` と `Launch` が表示される。
2. Given branch に resumable session がある / When `Resume` を押す / Then 既存の `resume_branch_latest_agent` flow がその branch name で実行される。
3. Given branch に resumable session が無い / When 行を見る / Then `Resume` は disabled で、title / aria-label から理由が分かる。
4. Given branch row の `Launch` を押す / When 操作する / Then shared Launch Wizard がその branch name を引き継いで開く。
5. Given branch row を double-click する / When 操作する / Then 従来通り Launch Wizard を開く shortcut は維持される。ただし説明 copy には double-click 操作を表示しない。

### US-18: Cleanup は branch selection に対する list-level action として分離される (P0) -- planned（2026-05-22 Amendment）

1. Given Branches window の toolbar を確認する / When 操作群を見る / Then `Local` / `Remote` / `All` filter と `Clean Up` selection action は上部に残る。
2. Given cleanup toggle で branch を選択していない / When toolbar を見る / Then `Clean Up` は disabled または非実行状態を示す。
3. Given cleanup toggle で N 件を選択した / When toolbar を見る / Then `Clean Up (N)` として selected count が表示される。
4. Given `Resume` / `Launch` row actions が表示されている / When toolbar を見る / Then branch-specific action は toolbar から消えており、cleanup action と混在しない。

### US-19: 開発者が branch detail check の状態と次操作を把握できる (P0) -- planned（2026-06-01 Amendment）

背景：Branches list は inventory を先に表示し、cleanup safety / cleanup detail を後から hydrate する。現在は hydration 中断や connection loss 時に上部 notice と row の `unknown` badge が分離しており、ユーザーが「branch 一覧は読めるが cleanup safety はまだ未検証」という状態を把握しづらい。

1. Given branch inventory が表示され cleanup hydration が続いている / When Git Branches tab を見る / Then 上部 status summary は `Checking branch details` を表示し、branch names は使用可能だが cleanup safety は確認中であることを説明する。
2. Given cleanup hydration 中に WebSocket connection loss が発生した / When Git Branches tab を見る / Then 既存 rows は残り、上部 status summary は `Branch detail check interrupted` と Refresh 再試行導線を表示する。
3. Given cleanup hydration が未完了または中断している branch row がある / When row を見る / Then cleanup badge / detail は `unknown` だけでなく `checking` または `Safety unknown` として、cleanup action が未検証である理由を示す。
4. Given cleanup safety が未検証の row で cleanup toggle を押す / When 操作する / Then destructive selection は行われず、notice は checking / refresh required のどちらかを明示する。

### US-20: 開発者が branch detail check の進行中状態を視覚的に把握できる (P0) -- planned（2026-06-01 Follow-up Amendment）

背景：Branch detail check の状態 copy は追加されたが、checking 中の進行感が静的で、ユーザーが「今まさに確認中」と気付きにくい。Animation は checking 中の status summary と row-level badge に限定し、中断・未検証・エラー状態は静的に保つ。

1. Given branch inventory が表示され cleanup hydration が続いている / When Git Branches tab を見る / Then `Checking branch details` summary は控えめな progress animation を表示する。
2. Given cleanup safety が未確認の branch row がある / When checking 中に row を見る / Then `checking` badge は小さな pulse animation で未完了状態を示す。
3. Given branch detail check が中断または safety unknown になった / When Git Branches tab を見る / Then interrupted summary と `Safety unknown` badge は静的表示となり、進行中と誤認させない。
4. Given OS/browser が reduced motion を要求している / When Git Branches tab を見る / Then checking animation は停止し、copy と color だけで状態を伝える。

### US-21: 開発者が cleanup 中の一時切断後も実結果を確認できる (P0) -- planned（2026-06-08 Amendment）

背景：Branch Cleanup は Git の削除処理を backend worker で続行し、WebSocket は進捗と最終結果を UI へ届ける通知経路である。現在は cleanup running 中に WebSocket が一時切断されると frontend が選択中 branch 全件を `Connection lost while cleaning up branches` の failed result に置き換える。実際には local branch deletion が完了している場合でも、final result が切断前の client_id 宛てに送られて reconnect 後の UI に届かないため、ユーザーは Git 削除失敗と誤解する。

1. Given Branch Cleanup が running 中 / When WebSocket が一時切断される / Then UI は per-branch failed result を合成せず、reconnecting / interrupted 状態として running modal を保持する。
2. Given cleanup worker が切断中も進行している / When frontend が reconnect して `frontend_ready` になる / Then backend は cleanup operation の最新 status を replay し、UI は running/progress/final result のいずれかへ復元する。
3. Given cleanup worker が reconnect 前に完了している / When frontend が reconnect する / Then modal は backend の final result を表示し、`Connection lost while cleaning up branches` の全件 failed にはならない。
4. Given 古い operation の progress/result が遅れて届く / When frontend の active operation_id と一致しない / Then UI は stale event を無視する。

### US-22: 開発者が detail-check 中断後に手動操作なしで一覧を読み続けられる (P0) -- planned（2026-06-08 Amendment）

背景：Branches list は inventory を先に表示し cleanup safety を後から hydrate する。現行の FR-052〜FR-058 は detail-check の中断・connection loss 時に上部 `Branch detail check interrupted` summary を表示し、手動 Refresh で回復する設計（FR-054）になっている。しかしこの「切断」はネットワーク断ではなく、各 WebSocket client の 64-slot 送信キュー（`CLIENT_QUEUE_CAPACITY`）が terminal output 等で飽和した際にサーバーが client を evict することで発生する（設計通りのバックプレッシャー保護）。多数 branch の重い hydration 中に evict→reconnect が頻発し、かつ branch list は reconnect replay（`build_frontend_sync_events`）に含まれないため自己回復せず、interrupted summary が頻繁に残って branch 内容の把握を妨げる。本 amendment は、FR-059〜FR-063 が cleanup operation result に確立した reconnect-safe replay 方針を branch list detail-check hydration にも適用し、(a) reconnect 時の detail-check 自動再取得（自己回復）、(b) 切断時の last-known cleanup 情報保持（全 row の `Safety unknown` 化の停止）、(c) interrupted summary の非ブロッキング化を定める。あわせて、安全に cleanup 可能な branch の一括選択・絞り込み導線と、protected base branch（`main`/`master`/`develop`）の local 削除可・remote 削除保護ポリシーを定める。

1. Given branch inventory + cleanup hydration が済んだ Branches window がある / When WebSocket が一時切断される / Then 既存の cleanup badge / detail は直前の hydrate 値を保持し、全 row が `Safety unknown` に落ちてはならない。
2. Given detail-check が中断している / When frontend が reconnect して `frontend_ready` になる / Then open 中の Branches window は手動 Refresh なしで detail-check を自動再取得し、通常 ~1 秒以内に interrupted 状態を解消する。
3. Given detail-check が中断している / When 中断中に Branches を見る / Then interrupted の通知は branch 一覧を覆い隠さない非ブロッキングな inline retry 表示とし、branch 名・metadata は読める状態を維持する。
4. Given 初回 hydration がまだ一度も完了していない branch がある（last-known が無い）/ When 中断する / Then その row のみ静かな `checking` / `Safety unknown` を表示し、destructive cleanup は未検証として許可しない。
5. Given 古い branch load の `branch_entries` event が遅れて届く / When 現在の active load と一致しない / Then UI は stale event を無視する。

### US-23: 開発者が安全な branch をまとめて整理できる (P0) -- planned（2026-06-08 Amendment）

1. Given cleanup hydration 済みの branch rows がある / When toolbar の `Select all safe` を押す / Then availability=`safe` の row のみが cleanup 選択へ一括追加され、`risky` / `blocked` / protected base branch は選択されない。
2. Given `Select all safe` で N 件選択された / When toolbar を見る / Then 既存の `Clean Up (N)` selection count / confirm modal flow がそのまま機能する。
3. Given cleanable filter を有効にする / When 一覧を見る / Then cleanup 可能（safe / risky）な branch のみ表示され、Local/Remote/All filter と base-branch-first/newest-first ordering（FR-018）は退行しない。
4. Given cleanable filter 有効中 / When base branch（先頭固定）を見る / Then protected base branch は filter で隠さず、cleanup 可否は row ごとに表示する。

### US-24: 開発者がローカル base branch を削除でき、リモート base branch は保護される (P0) -- planned（2026-06-08 Amendment）

1. Given local の protected base branch（`main`/`master`/`develop`）が current HEAD でも active session でも他 worktree checkout でもない / When cleanup availability を見る / Then その local row は `Risky` として cleanup 選択可能になり、detail は base branch である注意を示す。
2. Given protected base branch を cleanup 対象に選ぶ / When confirm modal を見る / Then `Also delete matching remote branches` トグルは強制的に無効化され、remote 削除を選べない。
3. Given protected base branch を含む cleanup を実行する / When 実行系が走る / Then local 削除のみ行われ、delete-remote フラグの有無に関わらず remote（`git push --delete`）は実行されない。
4. Given local protected base branch が current HEAD / active session / 他 worktree checkout のいずれか / When cleanup availability を見る / Then 従来通り `Blocked` のままで、理由（current HEAD / active session / checked out elsewhere）を示す。
5. Given `Select all safe` を押す / When protected base branch がある / Then base branch は `Risky` 分類のため一括選択の対象外で、誤って base branch を選ばない。

### エッジケース

- branch が 1 件もない bare repository の場合、Branches window は空状態メッセージを表示する。
- remote branch のみが存在し local branch がない場合、remote branch を表示するが cleanup は blocked とする。
- 同じ short name の branch が複数 remote に存在する場合、cleanup は upstream 完全一致の row だけを local execution branch に解決する。
- 同じ base branch が local と複数 remote に存在する場合、local row を先頭にし、remote row は remote 名で安定して並べる。
- local `develop` / `main` / `master` が stale でも、execution branch の canonical remote base が merge 済みなら `Safe` とする。
- gwt 管理外で upstream を持たない local branch は、local base に merge 済みでも cleanup 上は `Risky` とし、`no upstream` を表示する。
- cleanup hydration が inventory 後に失敗した場合、表示済み rows は維持し、loading spinner を止めて notice を出す。
- File Tree window で expand 中に network / disk エラーが発生した場合、展開中の directory にエラー表示し他の展開済み node は維持する。
- Branches window と File Tree window を同時に開いた状態で repo が変更された場合、各 window が独立してリロードできる。
- branch 名に特殊文字（スラッシュ、スペース等）が含まれる場合、正しくエスケープして表示する。
- Branches / File Tree 上の plain wheel scroll は surface 内に留まり、scroll 不可時も canvas pan へ委譲せず no-op とする。
- Ctrl/Cmd + wheel は scrollable window 上でも canvas zoom を優先する。
- cleanup 実行中に socket reconnect が発生しても stale `running` state を残さない。
- worktree picker を開いた瞬間に worktree 一覧が空（newly cloned repo）→ `No worktrees available` placeholder と `Create workspace from Start Work` 誘導（2026-05-16 Amendment）。
- worktree picker を選択中に該当 worktree が削除 → 選択しても error に転じ、picker を再表示（2026-05-16 Amendment）。
- File Tree window 内で viewer pane の比率が極端（< 10%）→ 自動で 30%/70% に reset（2026-05-16 Amendment）。
- text 内容が極端に長い 1 行（例：minified JS）→ 横スクロール + word wrap トグルを将来追加（Phase 1 は plain horizontal scroll）（2026-05-16 Amendment）。
- hex viewer 表示中に file が読み直された → 同じ offset 範囲を再 fetch して表示更新（2026-05-16 Amendment）。
- encoding が判定不能（信頼度低）で binary 扱い → text mode は disabled、hex のみ（2026-05-16 Amendment）。
- viewer header に encoding バッジ表示中に encoding が再判定で変わる場合 → 新 encoding を反映（rare）（2026-05-16 Amendment）。
- ファイルが極端に大きい（size 制限内だが MiB 級）→ textarea 描画は plain text のまま、large editing でも 1 sec 以内で dirty marker が立つこと（2026-05-18 Amendment）。
- 編集中に worktree が cleanup された → 既存の `Worktree no longer available` notice + Save ボタン disabled。dirty は内部に残し、worktree 復活時に再 Save 試行できる（2026-05-18 Amendment）。
- 編集中に viewer mode を text → hex に切替えた → Discard modal を出す（mode 切替も dirty 廃棄に該当）（2026-05-18 Amendment）。
- text mode で改行コードを変えるべきでない場合（CRLF protect）→ header に "CRLF" バッジを出して可視化（2026-05-18 Amendment）。
- 同じファイルを 2 つの window で編集中 → 警告なし。Save 時に mtime conflict modal が出る（2026-05-18 Amendment）。
- Ctrl+S / Cmd+S は viewer pane に focus がある時のみ trigger する（他の window の input を奪わない）（2026-05-18 Amendment）。
- queue overflow による evict→reconnect が連続発生 → 自動 re-hydrate は最新 load のみ有効化し、stale な `branch_entries` を無視する（FR-067）（2026-06-08 Amendment）。
- last-known 保持中に実 cleanup 状態が変化 → 次の hydrated event で上書きする。保持はあくまで暫定表示で、確定 signal は backend hydrated event とする（2026-06-08 Amendment）。
- reconnect 時に大きな terminal snapshot を再フラッシュして再飽和 → detail-check 自己回復は最新 reconnect を起点に再試行し、running cleanup の reconnect-safe 経路（FR-059〜FR-063）と競合しない（2026-06-08 Amendment）。
- protected base branch が他 worktree で checkout 済み → git が削除を拒否するため `Blocked` を維持する（2026-06-08 Amendment）。
- local `main` 削除後に base branch 解決が必要な操作 → 既存の canonical base fallback（FR-019）が remote base を使い、機能を退行させない（2026-06-08 Amendment）。

## 機能要件

- **FR-001**: Branches window は branch browsing、filtering、cleanup entry、shared Launch Wizard entry に責務を限定し、launch settings 編集 UI を持ち込んではならない。
- **FR-002**: Branch row は少なくとも branch 名、local/remote scope、HEAD 状態、upstream、ahead/behind、last commit date、cleanup availability を表示できなければならない。
- **FR-003**: Branches window は `Local` / `Remote` / `All` filter を提供しなければならない。
- **FR-004**: Branches window は single click selection と double click wizard entry を提供しなければならない。
- **FR-005**: cleanup selection は safe / risky / blocked metadata と blocked reason を surface 上で示さなければならない。`Safe` は cleanup execution branch が canonical base branch に merge 済みであることを意味し、`Risky` は未 merge または `no upstream` のような注意付き cleanup を意味する（注記：protected base branch の扱いは FR-070 で更新された）。
- **FR-006**: remote-tracking row は、対応する local branch の upstream が当該 remote ref と完全一致する場合に限り cleanup execution branch へ解決し、解決後は execution branch の availability と merge target を継承しなければならない。
- **FR-007**: cleanup flow は confirm modal、optional remote delete、per-branch result reporting を提供しなければならない。
- **FR-008**: cleanup 実行と post-cleanup reload は UI を無応答にせず、backend error / backend-side timeout / socket loss を recoverable modal state として扱わなければならない。frontend は固定短時間 timer で cleanup failure を確定せず、backend result event を通常の結果確定 signal としなければならない。
- **FR-009**: File Tree window は #2006 の entry contract をそのまま使い、frontend 独自の path filtering や sorting を実装してはならない。（読み替え、2026-12-25：「File Tree window」はブランチ画面の中のファイルの閲覧部と読む。読み方の定めは有効。FR-075・FR-076）
- **FR-010**: File Tree window は directory expand/collapse と lazy load を提供しなければならない。（読み替え、2026-12-25：「File Tree window」はブランチ画面の中のファイルの閲覧部と読む。読み方の定めは有効。FR-075・FR-076）
- **FR-011**: File Tree window は Phase 2 では text edit + hex 1 byte replace の 2 つに限定して edit を許可するが、rename / delete / create は Phase 2 でも禁止維持。Phase 3+ で再評価する（注記：原典の当初文面は「read-only とし、edit、rename、delete、create は提供しない」。2026-05-16 の Phase 1 amendment で再確認され、2026-05-18 の Phase 2 amendment で本形へ限定的に緩和された）。（廃止済み、2026-12-25 に明記：ファイルの編集・保存は製品から撤去した。ファイルは読むだけとする。後継は FR-075。削除せず明記して残す）
- **FR-012**: branch load / cleanup / file tree load 失敗は recoverable UI state として扱い、window 再読込を可能にしなければならない。
- **FR-013**: Branches window と File Tree window の scroll surface 上では、plain wheel 入力を surface 内に留め、scroll 不可時も canvas pan へ委譲してはならない。
- **FR-014**: Ctrl/Cmd + wheel は repo browser window 上でも canvas zoom 契約を維持しなければならない。
- **FR-015**: user-facing copy は英語のみとする。
- **FR-016**: Branches window は load / refresh / post-cleanup reload のすべてで window を即座に表示し、loading state を出したまま branch inventory を段階表示できなければならない。
- **FR-017**: cleanup metadata は branch inventory 後に background worker で hydrate し、未完了 row では cleanup action を許可してはならない。
- **FR-018**: Branches list は local / remote の `main` / `master` / `develop` を `main` → `master` → `develop` の順で先頭固定し、同じ base 名では local row を remote row より先に並べなければならない。base branch 以外は `last_commit_date` 降順の newest-first で並び、同値時は stable tie-break を使わなければならない。
- **FR-019**: cleanup の canonical base branch は execution branch の upstream remote に対する `develop` → `main` → `master` を優先し、その remote に canonical base ref が存在しない場合に限り `origin/develop` → `origin/main` → `origin/master` へフォールバックしなければならない。
- **FR-020**: gwt 管理外で upstream を持たない local branch は canonical remote base を確定できないため `Safe` にしてはならず、`Risky` と `no upstream` detail を表示しなければならない。
- **FR-021**: cleanup detail / confirm modal は `merged to origin/develop` のように actual merge target ref を表示し、`main` / `develop` の抽象ラベルへ丸めてはならない。
- **FR-022**: File Tree window は新規 open 時に必ず Worktree Picker modal を表示し、選択完了まで tree / viewer は描画してはならない（2026-05-16 Amendment）。（置き換え、2026-12-25 に明記：オーナー決定（#4174）と設計正本 #7007 の廃止一覧により、File Tree の独立した窓は製品から撤去した。ファイルの中身はブランチ画面の中で読む。後継は FR-075・FR-076。削除せず明記して残す）
- **FR-023**: Worktree Picker modal の母集団は gwt が管理する全 workspace（work/* worktree）と bare main repo とし、現タブの project_root に限定してはならない（2026-05-16 Amendment）。（置き換え、2026-12-25 に明記：オーナー決定（#4174）と設計正本 #7007 の廃止一覧により、File Tree の独立した窓は製品から撤去した。ファイルの中身はブランチ画面の中で読む。後継は FR-075・FR-076。削除せず明記して残す）
- **FR-024**: File Tree window は単一 window 内で左 directory tree pane / 右 file content viewer pane を持ち、その間に resizable splitter を提供しなければならない。比率は window 単位で永続化する（2026-05-16 Amendment）。（置き換え、2026-12-25 に明記：オーナー決定（#4174）と設計正本 #7007 の廃止一覧により、File Tree の独立した窓は製品から撤去した。ファイルの中身はブランチ画面の中で読む。後継は FR-075・FR-076。削除せず明記して残す）
- **FR-025**: window 幅が閾値（既定 480 px）未満の場合は自動で上下 stack layout（上=tree、下=viewer）に切替えなければならない（2026-05-16 Amendment）。（置き換え、2026-12-25 に明記：オーナー決定（#4174）と設計正本 #7007 の廃止一覧により、File Tree の独立した窓は製品から撤去した。ファイルの中身はブランチ画面の中で読む。後継は FR-075・FR-076。削除せず明記して残す）
- **FR-026**: 右 viewer pane は text mode と hex mode を持ち、#2006 amendment の domain 応答に従って自動でモードを決定しなければならない。`binary` 判定では text mode は無効化される（2026-05-16 Amendment）。（読み替え、2026-12-25：「File Tree window」はブランチ画面の中のファイルの閲覧部と読む。読み方の定めは有効。FR-075・FR-076）
- **FR-027**: hex viewer は `00000000  00 11 AA BB CC DD EE FF  |......|` 形式（offset 8 桁、16 bytes/行、ASCII サイドバー）で表示しなければならない。Non-printable バイトは `.` で表示する（2026-05-16 Amendment）。（読み替え、2026-12-25：「File Tree window」はブランチ画面の中のファイルの閲覧部と読む。読み方の定めは有効。FR-075・FR-076）
- **FR-028**: viewer header は読み込み中 file の relative path、size（human-readable）、検出 encoding（text モード時）または `binary` 表示を含まなければならない（2026-05-16 Amendment）。（読み替え、2026-12-25：「File Tree window」はブランチ画面の中のファイルの閲覧部と読む。読み方の定めは有効。FR-075・FR-076）
- **FR-029**: viewer pane は #2006 amendment の `denied` / `too_large` / `io_error` / `not_a_file` error variant に応じて明確な notice（`Access denied`, `File too large (NN MB). Open in external tool.`, `File no longer available`, `Not a file`）を表示しなければならない（2026-05-16 Amendment）。（読み替え、2026-12-25：「File Tree window」はブランチ画面の中のファイルの閲覧部と読む。読み方の定めは有効。FR-075・FR-076）
- **FR-030**: 表示中 worktree が cleanup により削除された場合、File Tree window は inline error + `Pick another worktree` ボタンを表示し、他 window や canvas 全体を壊してはならない（2026-05-16 Amendment）。（置き換え、2026-12-25 に明記：オーナー決定（#4174）と設計正本 #7007 の廃止一覧により、File Tree の独立した窓は製品から撤去した。ファイルの中身はブランチ画面の中で読む。後継は FR-075・FR-076。削除せず明記して残す）
- **FR-031**: viewer pane 上の plain wheel scroll は当該 pane 内に留め、scroll 端でも canvas pan へ委譲してはならない（FR-013 と同方針）（2026-05-16 Amendment）。（置き換え、2026-12-25 に明記：オーナー決定（#4174）と設計正本 #7007 の廃止一覧により、File Tree の独立した窓は製品から撤去した。ファイルの中身はブランチ画面の中で読む。後継は FR-075・FR-076。削除せず明記して残す）
- **FR-032**: text viewer は editable な textarea を備え、入力で内容が変わると per-window dirty state を true にする。dirty marker（●）を viewer header に表示する（2026-05-18 Amendment）。（廃止済み、2026-12-25 に明記：ファイルの編集・保存は製品から撤去した。ファイルは読むだけとする。後継は FR-075。削除せず明記して残す）
- **FR-033**: Save action は Save ボタンと Ctrl+S（Cmd+S on macOS）の双方で trigger できなければならない。Save 中は Save ボタンと viewer 入力を disabled にして race を防ぐ（2026-05-18 Amendment）。（廃止済み、2026-12-25 に明記：ファイルの編集・保存は製品から撤去した。ファイルは読むだけとする。後継は FR-075。削除せず明記して残す）
- **FR-034**: dirty 状態でファイル / worktree / window 遷移を試みた場合、Discard modal（Save / Discard / Cancel）を必須表示し、Cancel または Save 失敗時は遷移を中止しなければならない（2026-05-18 Amendment）。（廃止済み、2026-12-25 に明記：ファイルの編集・保存は製品から撤去した。ファイルは読むだけとする。後継は FR-075。削除せず明記して残す）
- **FR-035**: Save 時に backend が `Conflict { current_mtime, current_size }` を返したら、Conflict modal（Overwrite / Reload / Cancel）を表示しなければならない。modal の Overwrite では最新 metadata を `expected_metadata` に上書きして再 Save し、Reload では disk の最新を再読込して dirty をクリアする（2026-05-18 Amendment）。（廃止済み、2026-12-25 に明記：ファイルの編集・保存は製品から撤去した。ファイルは読むだけとする。後継は FR-075。削除せず明記して残す）
- **FR-036**: read-only file（`metadata.permissions().readonly() == true`）は viewer に "read-only" バッジを表示し、textarea / hex byte 入力 / Save ボタンを disabled にしなければならない（2026-05-18 Amendment）。（廃止済み、2026-12-25 に明記：ファイルの編集・保存は製品から撤去した。ファイルは読むだけとする。後継は FR-075。削除せず明記して残す）
- **FR-037**: hex viewer は byte cell click で 16 進 2 桁入力を受け付け、replace only（size 不変）で書き換えなければならない。insert / delete は提供しない（2026-05-18 Amendment）。（廃止済み、2026-12-25 に明記：ファイルの編集・保存は製品から撤去した。ファイルは読むだけとする。後継は FR-075。削除せず明記して残す）
- **FR-038**: hex viewer の undo / redo は per-file の custom stack で実装し、Ctrl+Z / Cmd+Z で undo、Ctrl+Shift+Z / Cmd+Shift+Z で redo を受け付けなければならない。textarea（text mode）の undo はブラウザ native に委ねる（2026-05-18 Amendment）。（廃止済み、2026-12-25 に明記：ファイルの編集・保存は製品から撤去した。ファイルは読むだけとする。後継は FR-075。削除せず明記して残す）
- **FR-039**: viewer header は `encoding`, `newline (LF/CRLF)`, `size` の badge を表示し、dirty 中は更に `●` marker を追加しなければならない（2026-05-18 Amendment）。（廃止済み、2026-12-25 に明記：ファイルの編集・保存は製品から撤去した。ファイルは読むだけとする。後継は FR-075。削除せず明記して残す）
- **FR-040**: Save 成功時は `Saved` notice を 2 秒程度 viewer header に表示し、`mtime` / `size` を最新値に更新して以降の Conflict 検査に使わなければならない（2026-05-18 Amendment）。（廃止済み、2026-12-25 に明記：ファイルの編集・保存は製品から撤去した。ファイルは読むだけとする。後継は FR-075。削除せず明記して残す）
- **FR-041**: viewer pane 内の Ctrl+S / Cmd+S は viewer pane に focus がある時だけ trigger し、他 window の input を奪ってはならない（FR-013/014 scroll routing と同方針）（2026-05-18 Amendment）。（廃止済み、2026-12-25 に明記：ファイルの編集・保存は製品から撤去した。ファイルは読むだけとする。後継は FR-075。削除せず明記して残す）
- **FR-042**: Branch Cleanup は running 中に backend から branch 単位の progress event を送り、modal は current branch、index / total、branch ごとの state を表示しなければならない（2026-05-20 Amendment）。
- **FR-043**: `RunBranchCleanup` / `RunWorkspaceCleanup` は `force_filesystem_delete` を optional wire field として受け取り、未指定時は `false` に default しなければならない（2026-05-20 Amendment）。
- **FR-044**: force filesystem cleanup は explicit checkbox が有効な場合に限り実行でき、対象は validated `work/*` execution branch の Git-registered worktree path に限定しなければならない（2026-05-20 Amendment）。
- **FR-045**: locked worktree は force mode 時に Git の二重 force（`git worktree remove --force --force`）を使えるが、protected / current HEAD / active session / non-workspace guard を迂回してはならない（2026-05-20 Amendment）。
- **FR-046**: Branches toolbar は `Repository branches` heading、`Local` / `Remote` / `All` filter、refresh、cleanup selection action を表示しなければならない。double-click の説明 copy は表示してはならない（2026-05-22 Amendment）。
- **FR-047**: `Resume` / `Launch` は各 `BranchListEntry` row の branch-specific action として常時表示し、toolbar-level selected branch action としては表示してはならない（2026-05-22 Amendment）。
- **FR-048**: `BranchListEntry` wire payload は resume availability を表現できなければならない。resumable session が無い branch の `Resume` action は disabled とし、UI は理由を title / aria-label で示さなければならない（2026-05-22 Amendment）。
- **FR-049**: `Launch` row action と double-click shortcut はどちらも shared Launch Wizard を同じ branch name で開かなければならない（2026-05-22 Amendment）。
- **FR-050**: `Clean Up` は cleanup toggle の selected branch count に基づく list-level action として維持し、Resume / Launch row actions とは DOM と visual grouping を分離しなければならない（2026-05-22 Amendment）。
- **FR-051**: Branch rows は Branches window 自体の狭幅 / minimized state に応じて layout を切り替え、metadata は branch text を圧迫せず下段へ逃がし、upstream / date / cleanup detail は縦方向に 1 文字ずつ崩れず ellipsis で省略しなければならない。`Resume` / `Launch` row actions は狭幅時も操作可能な位置に残す（2026-05-22 Amendment）。
- **FR-052**: Branches surface は branch load state を上部 status summary として表示し、inventory 未取得、hydration checking、hydration interrupted、hydration error を区別しなければならない（2026-06-01 Amendment。注記：interrupted 表示の非ブロッキング化は FR-066 で更新された）。
- **FR-053**: hydration checking / interrupted / failed の row-level cleanup state は `UNKNOWN` や `Cleanup status unavailable` のみで表現してはならず、ユーザーが cleanup safety 未検証と分かる copy を表示しなければならない（2026-06-01 Amendment。注記：last-known 保持は FR-065 で更新された）。
- **FR-054**: connection loss 後に inventory rows がある場合、Rows は残し、Refresh で再試行できる状態へ戻さなければならない（注記：2026-06-08 Amendment の FR-064 で「reconnect 時の自動再取得」へ supersede され、手動 Refresh は明示再試行手段として残る）。
- **FR-055**: user-facing copy は英語のみとし、status summary は原因、取得済み範囲、次操作を短く示さなければならない（2026-06-01 Amendment）。
- **FR-056**: Branches surface の checking status summary は、`data-branch-status="checking"` の時だけ progress animation を表示しなければならない（2026-06-01 Follow-up Amendment）。
- **FR-057**: Row-level `checking` cleanup badge は checking 中だけ pulse animation を表示し、`Safety unknown` / interrupted / error 状態には animation を適用してはならない（2026-06-01 Follow-up Amendment）。
- **FR-058**: `prefers-reduced-motion: reduce` では Branch detail check animation を無効化しなければならない（2026-06-01 Follow-up Amendment）。
- **FR-059**: `RunBranchCleanup` / `RunWorkspaceCleanup` は optional `operation_id` を受け取り、未指定時は backend が operation id を生成して progress/result に含めなければならない（注記：Issue #4825 amendment で supersede され、Branch and Workspace cleanup requests は operation_id が必須になった。欠けた operation_id は deserialization の段階で cleanup 開始前に拒否される）。
- **FR-060**: backend は Branch Cleanup operation の running/progress/final result を window id + operation id 単位で短期保持し、reconnect 後の frontend へ replay できなければならない（2026-06-08 Amendment）。
- **FR-061**: cleanup progress/result/error は切断前 client_id のみに依存して失われてはならず、operation store 更新後に connected clients へ届けられなければならない（2026-06-08 Amendment）。
- **FR-062**: frontend は running cleanup 中の socket close を immediate failure として確定してはならず、reconnect 後に `sync_branch_cleanup` で operation status を取得しなければならない（2026-06-08 Amendment）。
- **FR-063**: frontend は cleanup event の `operation_id` が現在の active operation と一致しない場合、その event を stale として無視しなければならない（2026-06-08 Amendment）。
- **FR-064**: reconnect（`frontend_ready`）時、open 中の Branches window は detail-check hydration を自動再要求し、interrupted 状態を手動 Refresh なしで解消しなければならない。これは FR-054 の「手動 Refresh で回復」を superseding し、手動 Refresh は明示再試行手段として残すのみとする（2026-06-08 Amendment）。
- **FR-065**: connection loss 時、直前に hydrate 済みの cleanup availability / detail を保持し、全 row を `Safety unknown` に落としてはならない。last-known が無い初回 hydration 中断の row に限り `checking` / `Safety unknown` を表示する（FR-053 を更新）（2026-06-08 Amendment）。
- **FR-066**: detail-check の interrupted status summary は branch 一覧を覆い隠すブロッキング表示にしてはならず、branch 名・metadata を読める非ブロッキングな inline retry 表示としなければならない（FR-052 を更新）（2026-06-08 Amendment）。
- **FR-067**: branch detail-check の reconnect 自己回復は、現在の active load と一致しない `branch_entries` event を stale として無視できなければならない（FR-063 と同方針）（2026-06-08 Amendment）。
- **FR-068**: Branches toolbar は `Select all safe` action を提供し、availability=`safe` の row のみを cleanup 選択へ一括追加しなければならない。`risky` / `blocked` / protected base branch を含めてはならない（2026-06-08 Amendment）。
- **FR-069**: Branches window は cleanup 可能（`safe` / `risky`）な branch のみ表示する cleanable filter を提供しなければならない。既存 `Local`/`Remote`/`All` filter と ordering contract（FR-018）を退行させてはならない（2026-06-08 Amendment）。
- **FR-070**: protected base branch（`main`/`master`/`develop`）は local cleanup の対象として選択可能（`Risky` 扱い）とし、remote delete を強制的に無効化しなければならない。current HEAD / active session / 他 worktree checkout の場合は `Blocked` を維持する（FR-005 と US-2 シナリオ2 を更新）（2026-06-08 Amendment）。
- **FR-071**: cleanup 実行系は protected base branch 名に対する remote delete（`git push --delete`）を、delete-remote フラグの有無に関わらず実行してはならない（多層防御）（2026-06-08 Amendment）。
- **FR-072**: `Select all safe` は protected base branch を `Risky` 分類により対象外とし、誤って base branch を一括選択してはならない（2026-06-08 Amendment）。
- **FR-073**: Branch and Workspace cleanup requests shall require operation_id. Missing operation_id shall be rejected during deserialization before cleanup begins. Cleanup tasks, tracked progress/results, reconnect and reload responses shall retain the same required identity（Issue #4825 superseding amendment。元は ID なし、転記時に付番）。
- **FR-074**: Untagged cleanup compatibility is retired under PM Board 020cbe0d. It is a transient frontend protocol contract, not a persistent-data migration subject to the v9.72.1 floor（Issue #4825 superseding amendment。元は ID なし、転記時に付番）。

### ファイルの閲覧（2026-12-25 追加）

- **FR-075**: worktree のファイルは、ブランチ画面の中で読むだけとする。編集、保存、改名、作成、削除の操作を置かない。独立したファイルの窓も置かない。（specs/gui/file-tree-console-surface-removal.md、#7007 の設計の照合表 第4部「ブランチ画面内の読み取り専用閲覧として内蔵するのが正」）
- **FR-076**: ブランチ画面の閲覧部は、選んでいるブランチの worktree を対象にする。読める大きさを超えたファイル、読むことを拒むパス、読めなくなったファイルは、理由を示して止まり、画面のほかの部分を止めない。（FR-029 の定めを閲覧部へ引き継ぐ）
### ブランチの画面（全体のモックの反映、2026-12-25）

全体のモックのブランチの画面を、現行の製品の画面として定める。#7007 の項目130（この端末のものであることの明示）は git-view-branch-linkage の FR-008 が正本である。

- **FR-077**: 左の案内の「This computer」の組に「Branches」を置き、押すと、開いているプロジェクトのブランチの画面を出す。画面は上から「Branches」「On GitHub only」「Worktrees」「Files」の 4 つの節からなり（「On GitHub only」は FR-095）、縦に 1 本で読める。先頭の説明で、この端末のリポジトリの一覧であること、`work/issue-*` が課題の作業に当たること、開始待ちの課題はブランチだけで作業がまだ無いことを示す。複数プロジェクトの切り替えは、プロジェクトごとに画面を開く今の作りでは出さない。
- **FR-078**: 「Branches」は、この端末のリポジトリにあるローカルブランチを、FR-018 の順（`main`・`master`・`develop` を先頭、残りは新しい順）で並べる。行には、名前、最後のコミットの日、追跡先、進み（↑）と遅れ（↓）、ブランチ名から分かる課題番号、使える操作を出す。追跡先が無い行は「No upstream (not pushed yet)」、追跡先が消えた行は「Upstream is gone」と出し、進みと遅れに数字を出さない。gwt が作り、まだ GitHub に送っていないブランチは、追跡先が無い行とする（local-git-backend-domain FR-013）。
- **FR-079**: 課題番号を押すと、その課題を課題の画面で開く。番号は `work/issue-<番号>` と `work/issue-<番号>-…` からだけ読み、推測しない。
- **FR-080**: ブランチの行の操作は 1 つにする。そのブランチでエージェントが動いていれば「Open conversation」でその端末を開く。動いていなければ、共有ブランチ（`main`・`master`・`develop`）は「Start here」、ほかは「Continue」とし、どちらも起動の画面を、そのブランチを選んだ状態で開く。押しただけでは何も起動しない。ただし PM のブランチ（`pm/resident`）は、どのタスクの物でもないので、「The PM's own」と印を付け、操作を置かない。GitHub だけにある物の一覧にも出さない（2026-12-26）。
- **FR-081**: ワークツリーのあるブランチの行を選ぶと、そのワークツリーのファイルが「Files」に出る。表示中の行には「Showing files」の印を付ける。ワークツリーの無いブランチには「No worktree」と出し、選べる行にしない。最初に出すのは、PM の場所ではない最初のワークツリーとする（2026-12-26）。
- **FR-082**: 「Worktrees」は、Git に登録されたワークツリーを 1 行ずつ並べ、場所、ブランチ、使っているエージェント、片付けられない理由を出す。場所は、プロジェクトのフォルダーの中なら相対の形で、外なら全体を出す。bare リポジトリの本体は行に出さない。
- **FR-083**: 一覧を開いた時に調べるのは、1 回の Git の問い合わせで全体が分かるものだけとする（元の場所、このプロジェクトを開いている場所、フォルダーが見つからない、固定、ブランチが無い、`work/` で始まらない、エージェントが動いている、統合先に入っていない）。どれかに当たる行は選べず、理由を出す。当たらない行は「Merged」とだけ出し、まだ調べていない「安全」や「片付けられる」とは表示しない。
- **FR-084**: 選んだワークツリーの片付けは、確認画面を出す前に、worktree-cleanup の判定で 1 件ずつ調べる（読むだけで、何も変えない）。確認画面は、片付けるものと、残すもの（理由つき）を分けて出す。片付けられるものが 1 件も無ければ、実行のボタンを出さない。調べている間は進み（「Checking 2 of 5…」）を出す。
- **FR-085**: 確認画面は、ローカルのブランチも消えることを文で示す。GitHub のブランチも消すかは利用者が選び、最初は選ばない。未コミットの変更を消して片付ける選択肢は出さない（worktree-cleanup FR-007 の残す条件を、画面から緩めない）。
- **FR-086**: 片付けの実行は worktree-cleanup FR-016〜FR-018 の判定と消し方を使い、実行した時にもう一度調べる。進み、再接続、結果は、課題の画面の片付けと同じ確認画面を使う。終わったら一覧を読み直す。
- **FR-087**: 「Files」は、選んだワークツリーのフォルダーとファイルを、フォルダーは開いた時に 1 階層ずつ読む。選んだファイルは行番号つきで、読み取り専用で出し、パスをコピーできる。編集・保存・16 進の表示は、この画面では提供しない。
- **FR-088**: ファイルの一覧と中身は、file-tree-browser の規則（隠す場所、`.gitignore`、リポジトリの外の拒否、大きさの上限）に従う。読めない時は、理由（中身を出さない場所、文字ではない、大きすぎる、もう無い）を中身の場所に出す。
- **FR-089**: 読み直すのは、画面を開いた時、「Refresh」を押した時、片付けが終わった時、「Check GitHub」を押した時（FR-096）だけとする。定期の問い合わせはしない。古い応答が後から届いても、新しい表示を上書きしない。読み直しに失敗した時は、前の一覧を残して理由を出す。
- **FR-090**: 50 件を超える節は、最初の 50 件と、残りの件数つきの「Show all」を出す。調べる対象や件数の表示は、全件で数える。
- **FR-091**: 幅 760px 以下では、行を縦に積み、フォルダーの一覧を中身の上に置く。どの幅でも画面は横にあふれない。長い行のファイルだけは、中身の枠の中で横に送れる。
- **FR-092**: ワークツリーの無い `work/` のブランチは、統合先に入っているものだけを「Branches」の一覧で選べる。片付けの調べ・確認・実行は FR-084〜FR-086 と同じものを使い、ワークツリーと一緒に選べる。
- **FR-093**: 「Worktrees」の節に、完了したタスクの作業の場所を自動で片付けるか（worktree-cleanup FR-001・FR-002）の、このプロジェクトの選択を置く。選択肢は、この端末の設定に従う（今の値を添える）、切る、知らせるだけ、自動で片付ける、の 4 つ。自動で片付けるを選んだ時は、消えるものと残るものを示して確かめてから保存する。直近の結果（消した・片付けられる・残した・失敗と、その理由）を新しい順に出す。選ばなければ、既定は切ったままとする。端末全体の値の変更は、設定の画面の所掌とする。
- **FR-094**: ほかの画面は、作業ツリーとファイルを指定してこの画面を開ける。そのときは一覧を読んでから、指定のワークツリーを選び、親のフォルダーを順に開き、ファイルの中身を見える所に出す。場所の書き方が違うワークツリーは、ブランチの名前で見分ける。そのワークツリーがもう読めなければ、別のワークツリーの同じ名前のファイルを代わりに出さず、読めないことを中身の場所に出す。
- **FR-095**: 「On GitHub only」は、`origin` にあって、この端末に同じ名前のブランチも、それを追跡するブランチも無いものを、新しい順に並べる。行には、名前、最後のコミットを書いた人と日、統合先に入っていれば「Merged」、ブランチ名から分かる課題番号、「Start here」を出す。`main`・`master`・`develop` と、`origin` 以外のリモートは出さない（work-session-continuation FR-443・FR-447）。リポジトリが `origin` を持たないプロジェクトでは、この節を出さない。
- **FR-096**: 「On GitHub only」の中身は、この端末が最後に取り込んだリモート追跡ブランチから作る。画面を開いただけでは GitHub に問い合わせず、一覧のための Git の呼び出しも増やさない。GitHub を見に行くのは、利用者が「Check GitHub」を押した時の `git fetch origin --prune` の 1 回だけとし、最後に見に行った日時を節に出す。分からない時は、分からないと出す。見に行けなかった時は、前の一覧を残して理由を出す。待つのは 60 秒までとする。
- **FR-097**: 「Start here」は、そのブランチを選んだ起動の画面を開くだけで、押しただけでは何も起動しない。起動すると、そのブランチ自体の続きになる（work-session-continuation FR-440・FR-441）。一覧が古く、起動する時にそのブランチがこの端末にも GitHub にも無ければ、同じ名前の新しいブランチを作らず、無くなったことを示して止まる。`work/` で始まるブランチは、これまでどおり統合先から作り直す。
- **FR-098**: 片付けるブランチかワークツリーを 1 つでも選ぶと、選んだ数、選択を外すボタン、「Clean up N…」を、画面の下に留まる 1 本の帯に出す。帯は、どちらの一覧を見ていても見える。調べられなかった理由も、その帯に出す。何も選んでいない時は、帯を出さない。（承認済みのモックとの違いを直す、2026-12-26）
- **FR-099**: gwt が worktree を強制で片付ける前に取っておいた変更（worktree-cleanup FR-024）が 1 つでもあれば、「Worktrees」と「Files」の間に「Saved before a cleanup」を出す。全体の数と、新しい順に 20 件まで、写しごとに元のブランチ、取っておいた時刻、元のコミット、変わったファイルの数と名前（開いた時）を出す。20 件を超えたら、出しているのが全体のうち何件かを書く。写しごとの「Copy command」は、新しいブランチとして戻す命令を写すだけで（写せない時は、手で写せるように命令をその場所に出す）、画面からは何も変えず、写しを消す操作も置かない（消す時は FR-106 の画面から行う）。読めなかった時は、ほかの一覧を出したまま、読めなかったことをその場所に書く。1 つも無ければ、節ごと出さない。（#8069）

### 消せる物の一覧（2026-12-31 追加、#8807・#8069）

終わった仕事が残した物は、ブランチの画面で 1 件ずつ選ばなければ、消せるかどうかも大きさも分からない。何が消せるかを、選ぶ前に 1 つの画面で見られるようにする。

- **FR-100**: ブランチの画面の「Worktrees」に「What can be cleared」を置き、押すと、消せる物の一覧の画面を出す。画面は「Folders of finished tasks」「Build caches」「Changes saved before a cleanup」「Projects not used for 180 days」の 4 つの節からなり、左の案内では「Branches」が選ばれたままになる。先頭に、消せる物の数と、測れた大きさの合計を 1 行で出す。調べている間は、何件目かを出し、調べ終わる前に「消せる物は無い」とは出さない。読めなかった節がある時は、全部ではないことを添える。
- **FR-101**: 「Can be cleared」と出すのは、1 件ずつ調べて、すべての条件を満たした物だけとする。フォルダーは worktree-cleanup FR-007（FR-084 と同じ調べ）、取っておいた変更は worktree-cleanup FR-026、プロジェクトの置き場は project-data-directory FR-023 の条件を使う。未コミットの変更、無視されていない未追跡のファイル、`origin` の取り込み先に無いコミットのどれかがある物と、調べられなかった物は、消せる物に数えない。残る物は、理由を付けて折りたたみ、数を出す。まだ調べていない物は「Not checked yet」と出す。
- **FR-102**: 大きさは、消せると分かったフォルダーだけを、分かった後に測る。残るフォルダーは、利用者が「Measure them too」を押した時だけ測る。大きさには、ビルドの控えを含み、控えがある時はその分を別に添える。大きさの数え方と負荷は FR-108 に従う。測れない時は「Size unknown」と出し、合計に入れない。
- **FR-103**: 調べと計測は、画面を開いた時、「Check again」を押した時、切れた接続が戻った時だけ始める。フォルダーと取っておいた変更は、1 件ずつ順に聞く。画面を離れるか接続が切れたら、続きを聞かない。取っておいた変更は新しい順に 200 件、使っていないプロジェクトは使っていない日数の長い順に 200 件までを出し、全体の数を書く。50 件を超える節は FR-090 に従う。スマートフォンのページには、まだ出さない。
- **FR-104**: 画面を開いて調べるだけでは、何も消さない。（一部置き換え、2026-12-31 に明記：以前は、消す操作を置かなかった。FR-105・FR-106 で、利用者が許した時だけ消せるようにした）
- **FR-105**: 消す操作は、利用者がこの画面の「Let this screen clear things」をオンにした時だけ出す。既定はオフとし、設定が読めない時もオフとして扱う。オンにする前に、1 件ずつ選んで消すこと、消す直前に調べ直すこと、この計算機のすべてのプロジェクトに効くことを見せ、確かめる。オフの間は、選ぶ欄も消すボタンも出さず、バックエンドも、取っておいた変更の削除、ビルドの控えの削除、プロジェクトの置き場の退避を断る。設定は `~/.gwt/config.toml` の `[worktree_cleanup]` の `clear_from_list` に書き、ほかの記載は変えない。スマートフォンのページと PM の操作からは変えられない。
- **FR-106**: オンの時、選べるのは「Can be cleared」の行だけとする。どの操作も、件数を書いた確認を通してから動く。
  - フォルダー：FR-083 と同じ確認画面と消し方を使う（worktree-cleanup FR-020）。
  - 取っておいた変更：worktree-cleanup FR-027 の条件で、1 件ずつ調べ直してから消す。残った物は、理由を付けて残る側へ移す。ひとりでに消すまでの日数（worktree-cleanup FR-028）も、この節で選ぶ。
  - 使っていないプロジェクト：project-data-directory FR-023 の退避をする。消さずに移すこと、場所を空けるには移した先を自分で消すことを、確認と結果に書く。「Select all」は、出しきれない分も含めた全部を選ぶ。一覧を読んだ後に中身が変わっていたら、何も移さずに断る。
  消えた行は一覧から外し、残りは調べ直さない。操作の途中で画面を離れても、結果は次に開いた時に出す。gwt とつながっていない間に押した操作は、後から送らずに断る。操作の間は「Check again」を押せない。
- **FR-107**: 「Build caches」は、Cargo のビルドがワークツリーの直下に残した `target` フォルダーを、ワークツリーごとに 1 行で出す。フォルダーごと片付けられないワークツリー（未コミットの変更や、統合先に無いコミットがあるもの）の控えも、消せる物に入る。控えを消しても、仕事は失われないためである。次のどれかに当たる控えは残し、理由を出す。調べられない時も残す。
  - リポジトリの元のフォルダー、PM のフォルダー、このプロジェクトを開いている gwt と実行中の `gwtd` のフォルダー、共有のブランチ（`main`・`master`・`develop` と、統合先のブランチ）のワークツリーにある。
  - 担当が動いている、担当の起動の準備中である、保存された担当の窓が開いたままである。プロセスの作業フォルダーか実行ファイルがその中にある。検証が使っている。Cargo がその中でビルドしている。
  - `target` がシンボリックリンクである。Cargo の印（`CACHEDIR.TAG` か `.rustc_info.json`）が無い。Git が無視していない、または中に追跡しているファイルがある。中に別のワークツリーがある。
- **FR-108**: 大きさは「消すと空く見込み」として数える。ディスクで占めている分を数え、名前が 2 つ以上あるファイルは 1 回だけ、すべての名前がその中にある時だけ数える。シンボリックリンクはたどらない。Windows では名前ごとに数え、macOS では中身を共有する写しも別に数えるので、実際に空く分より多く出ることがある。画面では「about」を付ける。数えるのは画面を開いている間だけとし、画面を離れたら途中でやめる。画面は 1 件ずつ聞き、バックエンドは一度に 1 つだけ、働く時間が全体の 5 分の 1 ほどになるように休みながら読む。控えの一覧を出す時は、プロセスと開いた窓をまとめて 1 回だけ調べ、大きさは数えない。1 件ずつの調べでは、Git への問い合わせと計測だけをし、プロセスは調べ直さない。フォルダーごと測った時に分かった控えの大きさは、もう一度数えない。先頭の合計では、フォルダーごと消せるワークツリーの控えを二重に数えない。選んだ物の空く見込みを消すボタンの横に、今の空き容量を「Build caches」の節に出す。
- **FR-109**: ビルドの控えは、FR-105 をオンにした時だけ、選んで、数と空く見込みを書いた確認を通してから消せる。1 件ずつ順に消し、何件目かを出す。大きさを測ってから、検証と担当の起動を止める排他を取り、その中で FR-107 をもう一度すべて調べ、続けて消す。消すのはそのワークツリーの `target` だけとし、ほかのファイル、ブランチ、記録は変えない。消えた分は一覧から外して今の空き容量を出し直し、残った物は理由を付けて残る側へ移す。Cargo の印は最後に消し、途中で終わっても、残りをもう一度選べるようにする。消せなかった部分があれば、一部が残ったことと、残りの大きさを出す。途中で接続が切れたら、次の 1 件からは消さない。

## 受け入れ基準

- **AC-001**: Branches window の責務が branch browsing / filter / selection / cleanup / shared wizard entry に固定される（原典 SC-001）。（廃止、2026-12-27 に明記：キャンバスの Branches window は作らず、1 つの「ブランチの画面」で、一覧、片付け、起動の入口、ファイルの閲覧を扱う。冒頭の差異注記、FR-077〜FR-097）
- **AC-002**: remote-tracking cleanup が別 remote を追う local branch を誤って削除しない（原典 SC-002）。
- **AC-003**: cleanup flow が safe / risky / blocked を一貫して表示し、結果 modal と branch list refresh が同期する（原典 SC-003）。
- **AC-004**: File Tree window の GUI owner と domain owner（#2006）が分離される（原典 SC-004）。
- **AC-005**: repo 由来の window 群が #1784 親 spec から切り出され、専用 acceptance scenario を持つ（原典 SC-005）。
- **AC-006**: Branches / File Tree の wheel scroll が canvas pan に奪われず、scroll 端でも canvas は動かず window 内の挙動として完結する（原典 SC-006）。（廃止、2026-12-27 に明記：キャンバスと、その上の Branches window と File Tree window は無くしたので、スクロールを奪い合う相手が無い。冒頭の差異注記、#7007）
- **AC-007**: Branches window は inventory と cleanup metadata を段階表示しても他 window を固めない（原典 SC-007）。
- **AC-008**: Branches list が base-branch-first と newest-first を組み合わせた順序で安定して表示される（原典 SC-008）。
- **AC-009**: local base が stale でも canonical remote base が merge 済みなら false `Risky` を出さず、`Safe` と actual merge target ref を表示する（原典 SC-009）。
- **AC-010**: File Tree window が worktree picker → split viewer → text/hex 切替まで一貫した UX で動作する（原典 SC-010、2026-05-16 Amendment）。（置き換え、2026-12-25 に明記：オーナー決定（#4174）と設計正本 #7007 の廃止一覧により、File Tree の独立した窓は製品から撤去した。ファイルの中身はブランチ画面の中で読む。後継は FR-075・FR-076。削除せず明記して残す）
- **AC-011**: 複数 worktree を同時に確認でき、各 File Tree window は他 window の lifecycle 変化に巻き込まれない（原典 SC-011、2026-05-16 Amendment）。（置き換え、2026-12-25 に明記：オーナー決定（#4174）と設計正本 #7007 の廃止一覧により、File Tree の独立した窓は製品から撤去した。ファイルの中身はブランチ画面の中で読む。後継は FR-075・FR-076。削除せず明記して残す）
- **AC-012**: 巨大ファイルや deny rule 対象 path を選んでも GUI が凍らず、明示的な notice で止まる（原典 SC-012、2026-05-16 Amendment）。（読み替え、2026-12-25：「File Tree window」はブランチ画面の中のファイルの閲覧部と読む。読み方の定めは有効。FR-075・FR-076）
- **AC-013**: 日本語プロジェクトの Shift-JIS / EUC-JP ファイルが text viewer で読める（原典 SC-013、2026-05-16 Amendment）。（読み替え、2026-12-25：「File Tree window」はブランチ画面の中のファイルの閲覧部と読む。読み方の定めは有効。FR-075・FR-076）
- **AC-014**: 編集 → Ctrl+S → 再 open で内容が完全に保持される（encoding / newline / BOM）（原典 SC-014、2026-05-18 Amendment）。（廃止済み、2026-12-25 に明記：ファイルの編集・保存は製品から撤去した。ファイルは読むだけとする。後継は FR-075。削除せず明記して残す）
- **AC-015**: 外部変更があるファイルへの Save が Conflict modal で安全に解決できる（原典 SC-015、2026-05-18 Amendment）。（廃止済み、2026-12-25 に明記：ファイルの編集・保存は製品から撤去した。ファイルは読むだけとする。後継は FR-075。削除せず明記して残す）
- **AC-016**: dirty 状態を保持したまま遷移を試みると Discard modal で必ず確認できる（原典 SC-016、2026-05-18 Amendment）。（廃止済み、2026-12-25 に明記：ファイルの編集・保存は製品から撤去した。ファイルは読むだけとする。後継は FR-075。削除せず明記して残す）
- **AC-017**: read-only file は誤って dirty にならない（原典 SC-017、2026-05-18 Amendment）。（廃止済み、2026-12-25 に明記：ファイルの編集・保存は製品から撤去した。ファイルは読むだけとする。後継は FR-075。削除せず明記して残す）
- **AC-018**: hex byte 編集が常にサイズ不変（原典 SC-018、2026-05-18 Amendment）。（廃止済み、2026-12-25 に明記：ファイルの編集・保存は製品から撤去した。ファイルは読むだけとする。後継は FR-075。削除せず明記して残す）
- **AC-019**: Branch Cleanup running modal で「現在削除中の branch」と全体進捗が分かる（原典 SC-019、2026-05-20 Amendment）。
- **AC-020**: `Directory not empty` は通常 mode では失敗として見え、force checkbox 有効時だけ validated worktree path の残骸削除で復旧できる（原典 SC-020、2026-05-20 Amendment）。
- **AC-021**: Branches window の上部 toolbar から Resume / Launch が消え、filter / cleanup / refresh の意味が明確になる（原典 SC-021、2026-05-22 Amendment）。（廃止、2026-12-27 に明記：Branches window の上の操作の列は作らない。ブランチの画面では、起動の操作を行に、片付けの操作を選んだものに対して置く。冒頭の差異注記、FR-080・FR-084）
- **AC-022**: 各 branch row で Resume / Launch の対象 branch が視覚的に明確で、Resume 不可 branch では押せない状態と理由が分かる（原典 SC-022、2026-05-22 Amendment）。（廃止、2026-12-27 に明記：行の Resume と Launch は置かず、行の操作は「Open conversation」「Start here」「Continue」のどれか 1 つだけとする。冒頭の差異注記、FR-080）
- **AC-023**: Cleanup selection count と modal flow は既存挙動を維持し、row action 追加によって cleanup toggle の操作性が退行しない（原典 SC-023、2026-05-22 Amendment）。（廃止、2026-12-27 に明記：Branches window の選択と確認の流れは作らない。ブランチの画面で、選んだものを 1 件ずつ調べてから、片付けるものと残すものを確認画面に出す。冒頭の差異注記、FR-084〜FR-086）
- **AC-024**: Branches window を最小化 / 狭幅化しても、branch 名と upstream/date が縦に潰れず、row actions と metadata の意味が読み取れる（原典 SC-024、2026-05-22 Amendment）。（廃止、2026-12-27 に明記：Branches window の最小化と狭い幅の形は作らない。ブランチの画面は、幅 760px 以下で行を縦に積み、どの幅でも横にあふれない。冒頭の差異注記、FR-091）
- **AC-025**: Branch detail check 中と中断時に、上部 status summary だけで現在状態と次操作が分かる（原典 SC-025、2026-06-01 Amendment）。（廃止、2026-12-27 に明記：ブランチごとの詳しい調べの状態を上に出す形は作らない。一覧は 1 回の問い合わせで読み、読めなかった時は前の一覧を残して理由を出す。冒頭の差異注記、FR-083・FR-089）
- **AC-026**: row-level cleanup badge / detail が `checking` / `Safety unknown` などの意味ある状態を表示し、destructive cleanup の未検証状態が誤解されない（原典 SC-026、2026-06-01 Amendment）。（廃止、2026-12-27 に明記：行ごとの `checking` と `Safety unknown` の札は作らない。片付けられない行には理由を、残りの行には「Merged」とだけ出し、まだ調べていないものを安全とは表示しない。冒頭の差異注記、FR-083）
- **AC-027**: Branches row actions、filter、refresh、cleanup selection count、narrow row layout は既存挙動を維持する（原典 SC-027、2026-06-01 Amendment）。（廃止、2026-12-27 に明記：Branches window は撤去した。行の操作、片付け、狭い幅の形は、ブランチの画面の決まりに従う。冒頭の差異注記、#9183、FR-077〜FR-091）
- **AC-028**: Branch detail check 中は上部 summary と row badge の動きで進行中と分かる（原典 SC-028、2026-06-01 Follow-up Amendment）。（廃止、2026-12-27 に明記：上の要約と行の札の動きは作らない。片付ける前の調べの進みは「Checking 2 of 5…」のように文で出す。冒頭の差異注記、FR-084）
- **AC-029**: 中断・未検証・エラー状態は静的で、進行中と誤認しない（原典 SC-029、2026-06-01 Follow-up Amendment）。（廃止、2026-12-27 に明記：行の札の動きと静止を分ける表示は作らない。読めなかった時は、前の一覧を残して理由を文で出す。冒頭の差異注記、FR-089）
- **AC-030**: reduced motion 環境では animation が停止し、既存 copy と layout は維持される（原典 SC-030、2026-06-01 Follow-up Amendment）。（廃止、2026-12-27 に明記：調べの間の動く表示は作らず、進みは文で出すので、止める動きが無い。冒頭の差異注記、FR-084）
- **AC-031**: Cleanup 中の一時接続断が Git 削除失敗として誤表示されない（原典 SC-031、2026-06-08 Amendment）。
- **AC-032**: reconnect 後に backend の実 cleanup result が modal に表示される（原典 SC-032、2026-06-08 Amendment）。
- **AC-033**: stale cleanup event が別 operation の UI を上書きしない（原典 SC-033、2026-06-08 Amendment）。
- **AC-034**: detail-check 中断は reconnect 後に手動 Refresh なしで自動回復し、branch 内容が読めなくなる時間を最小化する（原典 SC-034、2026-06-08 Amendment）。（廃止、2026-12-27 に明記：後から 1 件ずつ埋める詳しい調べは、一覧では行わない。一覧は 1 回の問い合わせで読み、読み直しに失敗した時は前の一覧を残して理由を出す。冒頭の差異注記、FR-083・FR-089）
- **AC-035**: 切断時に既存 cleanup badge / detail が保持され、全 row が `Safety unknown` 化しない（原典 SC-035、2026-06-08 Amendment）。（廃止、2026-12-27 に明記：行ごとの安全の札は作らない。読み直しに失敗した時は、前の一覧をそのまま残して理由を出す。冒頭の差異注記、FR-089）
- **AC-036**: `Select all safe` と cleanable filter により、安全 branch を素早く一括 cleanup できる（原典 SC-036、2026-06-08 Amendment）。（廃止、2026-12-27 に明記：`Select all safe` と、片付けられるものだけを出す絞り込みは作らない。選んだものは、確認画面を出す前に 1 件ずつ調べ、片付けるものと残すものに分ける。冒頭の差異注記、FR-083・FR-084）
- **AC-037**: local `main` / `develop` が cleanup 選択可・remote 保護で、誤って remote base branch を削除しない（原典 SC-037、2026-06-08 Amendment）。（一部置き換え、2026-12-27 に明記：端末の `main` と `develop` は、片付けの対象として選べない。GitHub の共有ブランチを誤って消さないことは今も有効。冒頭の差異注記、FR-083・FR-092）
- **AC-038**: ブランチ画面で選んだブランチの worktree のファイルを一覧と中身で読め、編集・保存・改名・作成・削除の操作がどこにも無い（検証方法：画面の表示確認。FR-075・FR-076）。

Issue #4825 superseding amendment の受け入れシナリオ（cleanup 部分）：

- Given a branch or workspace cleanup request without operation_id, deserialization fails with an operation_id diagnostic and no cleanup task starts.
- Given a current cleanup operation, progress and results keep their identity; reconnect retrieves only the matching operation and reload enumerates the latest live operations.

（LaunchWizardView の generic fast mode fields に関する同 amendment のシナリオは Launch Wizard（#2014）側に記録した。）

### ブランチの画面（全体のモックの反映、2026-12-25）

- **AC-039**: 案内の「Branches」から画面が開き、ローカルブランチの追跡先・進み・遅れ・課題番号と、ワークツリーの場所・使っているエージェント・残す理由が出る。（検証方法：自動テスト。FR-077〜FR-083）
- **AC-040**: 課題番号で課題が、「Open conversation」で動いている端末が、「Start here」と「Continue」でそのブランチを選んだ起動の画面が開く。（検証方法：自動テスト。FR-079・FR-080）
- **AC-041**: 統合先に入っているが未コミットの変更があるワークツリーを選ぶと、確認画面では「残すもの」に理由つきで出て、実行しても消えない。調べただけでは、ワークツリーもブランチも変わらない。（検証方法：一時のリポジトリでの自動テスト。FR-084〜FR-086）
- **AC-042**: 確認画面に、未コミットの変更ごと消す選択肢が無い。GitHub のブランチを消す選択は、最初は外れている。（検証方法：自動テスト。FR-085）
- **AC-043**: 片付けた後、一覧から行が消え、残したものは理由が結果に出る。（検証方法：自動テスト。FR-086）
- **AC-044**: ファイルを選ぶと、行番号つきの中身が出る。`.git`、`.env`、無視されたファイル、ワークツリーの外を指すシンボリックリンク、このプロジェクトのものではない場所は、一覧に出ず、直接頼んでも拒否する。（検証方法：自動テスト。FR-087・FR-088）
- **AC-045**: 画面を開いたままにしても、利用者の操作と片付けの完了のほかに問い合わせをしない。（検証方法：自動テスト。FR-089）
- **AC-046**: 幅 1440・1024・390・360px で横にあふれず、文字と操作が読める。（検証方法：各幅の画像。FR-091）
- **AC-047**: 何も選んでいないプロジェクトでは、自動の片付けは切れている。自動を選んでも、確かめるまで保存しない。保存するとこのプロジェクトだけが変わり、結果の一覧に理由が出る。（検証方法：自動テスト。FR-093）
- **AC-048**: 検索の結果からファイルを開くと、探したワークツリーのそのファイルが、フォルダーを開いた状態で見える所に出る。ワークツリーが無くなっていれば、その理由が出る。（検証方法：自動テスト、各幅の画像。FR-094）
- **AC-049**: `origin` にだけあるブランチが、書いた人と日つきで新しい順に出る。この端末にあるもの、追跡されているもの、共有ブランチ、ほかのリモートは出ない。（検証方法：一時のリポジトリでの自動テスト。FR-095）
- **AC-050**: 画面を開いても GitHub に問い合わせない。「Check GitHub」で、別の場所から上げたブランチが増え、消えたブランチが無くなる。届かない時は、前の一覧と理由が残る。（検証方法：自動テスト。FR-096）
- **AC-051**: 「Start here」で、そのブランチを選んだ起動の画面が開く。もう無いブランチを起動しても、ブランチは作られない。（検証方法：自動テスト。FR-097）
- **AC-052**: 行を選ぶと、その行を見ているまま「Clean up N…」が見えて押せる。調べている間は、同じ所に進みが出る。（検証方法：frontend unit、headed E2E。FR-098）
- **AC-053**: 未コミットの変更を取っておくと、ブランチの画面に、元のブランチ、時刻、ファイルの名前が出る。「Copy command」は戻す命令を写し、バックエンドには何も頼まない。取っておいた物が無い時は、節が出ない。（検証方法：自動テスト、各幅の画像。FR-099）
- **AC-054**: 判定を覚えているブランチだけの一覧では、判定のための git の起動は 1 回である。gwt を起動し直した後も同じで、判定の結果は変わらない。（NF-014）（検証方法：git の起動の数を数える自動テスト）
- **AC-055**: gwt が作り、まだ GitHub に送っていないブランチの行は、「Upstream is gone」ではなく「No upstream (not pushed yet)」と出る。（FR-078）
- **AC-056**: 「What can be cleared」を押すと画面が開き、「← Branches」で戻れる。取り込み済みで中もきれいなフォルダーは、大きさと「Can be cleared」が出る。未コミットの変更があるフォルダーは、理由つきで残る側に出る。調べ終わるまで、どの行も消せるとは出ず、先頭の行は何件目かを出す。（検証方法：frontend unit、headed E2E。FR-100・FR-101）
- **AC-057**: フォルダーの大きさは、`target/` を足すとその分だけ増える。このプロジェクトのワークツリーではない場所を指すと、測らずに断る。残るフォルダーは、押すまで測らない。（検証方法：一時のリポジトリでの自動テスト、frontend unit。FR-102）
- **AC-058**: 画面を開いて、調べ、測り、離れても、ワークツリー、ブランチ、取っておいた変更、プロジェクトの置き場のどれも変わらない。離れた後と切れた後は、次の 1 件を聞かない。接続が戻ると、初めから調べ直す。（検証方法：自動テスト、frontend unit。FR-103・FR-104）
- **AC-060**: 何も設定していない時、画面に選ぶ欄と消すボタンが出ない。その状態で、取っておいた変更の削除と置き場の退避をバックエンドに直接頼んでも、断られて何も変わらない。確認で「Cancel」を選ぶとオフのまま変わらない。オンにすると、消せる行にだけ選ぶ欄が出る。（検証方法：自動テスト、frontend unit、headed E2E。FR-105）
- **AC-061**: 選んだ取っておいた変更は、確認の後に消え、調べ直して残った物は理由つきで残る側に出る。選んだプロジェクトの置き場は、移した先が結果に出て、一覧が読み直される。選んだフォルダーは、ブランチの画面と同じ確認画面を通る。（検証方法：frontend unit、headed E2E。FR-106）
- **AC-062**: 控えがあるワークツリーだけが「Build caches」に出て、1 件ずつ調べて大きさが出る。未コミットの変更があるワークツリーの控えは消せる側に、担当が動いているワークツリーの控えは理由つきで残る側に出る。先頭の合計は、フォルダーごと消せるワークツリーの控えを 1 回だけ数える。（検証方法：一時のリポジトリでの自動テスト、frontend unit、headed E2E。FR-107・FR-108）
- **AC-063**: 控えを消しても、同じワークツリーの未コミットの変更と未追跡のファイル、ほかのワークツリーの控えは変わらない。スイッチがオフの時は断られる。担当が動いている、起動の準備中、検証中、ビルド中、プロセスが中で動いている、印が無い、追跡しているファイルがある、元のフォルダーである、のどれかなら、直接頼んでも残り、理由が返る。（検証方法：一時のリポジトリでの自動テスト。FR-107・FR-109）
- **AC-064**: 選んだ控えは、確認の後に 1 件ずつ消え、空く見込みと、消えた数と大きさが出る。残った物は理由が出る。途中で接続が切れると、次の 1 件は頼まれない。（検証方法：frontend unit、headed E2E。FR-109）
- **AC-059**: 幅 1440・1024・390・360px で横にあふれず、文字と操作が読める。（検証方法：各幅の画像。FR-100）

## 非機能要件

- **NF-001**: branch list と file tree は一般的な repo サイズで初回表示が体感的に即時であること（原典 NFR-001）。
- **NF-002**: branch selection と cleanup selection は誤爆しにくい安定した interaction であること（原典 NFR-002）。
- **NF-003**: Branches / File Tree は canvas 上の他 window と同じ focus/persistence 契約に従うこと（原典 NFR-003）。
- **NF-004**: window 内スクロールの修正は terminal scrollback、canvas zoom、canvas pan の既存操作を退行させないこと（原典 NFR-004）。
- **NF-005**: cleanup 実行は branch 数に比例した per-branch reporting を返し、途中失敗を silent にしないこと（原典 NFR-005）。
- **NF-006**: branch load の background worker は tao event loop を block せず、inventory と hydration の両段階で UI を操作可能に保つこと（原典 NFR-006）。
- **NF-007**: Worktree Picker modal の一覧表示は worktree 数が 100 件以下の通常規模で体感的に即時（< 100 ms）であること（原典 NFR-007、2026-05-16 Amendment）。
- **NF-008**: viewer pane の text/hex render は 5 MiB ファイルでも入力遅延を起こさないこと（原典 NFR-008、2026-05-16 Amendment）。
- **NF-009**: splitter drag は 60 fps を目安にスムーズで、drag 中も text/hex render を block しないこと（原典 NFR-009、2026-05-16 Amendment）。
- **NF-010**: 入力から dirty marker 表示までの遅延は 16 ms（1 frame）以下を目標とする（原典 NFR-010、2026-05-18 Amendment）。
- **NF-011**: Save action から完了 notice 表示までは 5 MiB ファイルで 500 ms 以内を目標とする（原典 NFR-011、2026-05-18 Amendment）。
- **NF-012**: Discard / Conflict modal の表示は既存の modal frame contract（SPEC-2356）に従い、focus trap と Esc キャンセルを維持しなければならない（原典 NFR-012、2026-05-18 Amendment）。
- **NF-013**: detail-check の reconnect 自己回復は手動操作なしで、通常 repo 規模で ~1 秒以内に interrupted 表示を解消すること（原典 NFR-013、2026-06-08 Amendment）。
- **NF-014**: 片付けてよいかの判定を覚えているブランチは、git に聞き直さない。ブランチとリモート追跡ブランチの先頭は、一覧 1 回につき git を 1 回だけ起動してまとめて読み、ブランチの数に比例した起動をしない。名前だけを使う一覧（始める画面の候補）では、判定そのものを行わない。

## 依存仕様

- Git ビュー・ブランチ連携（`git-view-branch-linkage`、#1937）：branch list data の domain owner。
- ファイルツリーブラウザ（`file-tree-browser`、#2006）：file tree / file content domain の owner。File Tree window はその entry contract と content/write domain を利用する。
- Launch Wizard（`launch-wizard`、#2014）：移管先。Branches window の double click / `Launch` row action は shared Launch Wizard を開く。
- ワークツリーの片付け（`worktree-cleanup`、#5767）：ブランチの画面の片付けが使う、消す条件と残す条件の正本。
- ワークスペース初期化（`workspace-initialization`、#1934）：protected branch 定義（main 保護）と整合する（2026-06-08 Amendment の cross-reference）。
- Workspace lifecycle（SPEC-2359）：worktree cleanup signal の owner。Workspace cleanup は本仕様の Branch Cleanup guardrails と実行を再利用する（未転記）。
- フロントエンドプロトコル（`frontend-protocol`、#2012）：`BranchEntries` の wire 契約（phase の単調遷移、cleanup payload の machine-readable な merge target ref）を持つ。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #2009 から転記。本体（2026-10-02 再投稿）に 2026-05-07 Cross-reference と 2026-05-16／05-18／05-20／05-22／06-01（2件）／06-08（2件）の各 Amendment、Issue #4825 superseding amendment を含む。Branches window mount が到達不能である差異（2026-07-28 記録）を差異注記として記録し、FR-011 の緩和履歴と FR-052〜FR-054／FR-059 の supersession を各所に注記した。
- v2 r1（2026-12-08、#8149）：原典（Issue #2009 のコメント 5947081177・5947081316）と箇条単位で照合し、Issue #4825 superseding amendment の機能要件のうち転記されていなかった 2 件（cleanup の required identity の保持、untagged cleanup compatibility の退役）を FR-073・FR-074 として原文で追加した。同 amendment の Out of scope を対象外へ原文で追記した。差し替え 0 件。
- v3 r1（2026-12-25、#8149）：意味変更。File Tree の独立した窓と編集・保存の撤去（#4174、#7007）に合わせ、ファイルの閲覧をブランチ画面の中の読むだけの部分として FR-075・FR-076・AC-038 に定めた。US-3・US-5〜US-14、FR-009〜FR-011・FR-022〜FR-041、AC-010〜AC-018 に、廃止・置き換え・読み替えを明記した。閲覧部はまだ製品に無い。
- v4 r1（2026-12-25、#7007、全体のモックの反映）：Branches window と File Tree window を 1 つの「ブランチの画面」にまとめ、FR-077〜FR-093・AC-039〜AC-047 を加えた。冒頭の差異注記で未決だった「完成させるか削除するか」は、これで決めた。モックとの違いは次の 3 つ。未コミットの変更ごと消す選択肢は、worktree-cleanup の残す条件を緩めるので置かない。片付けられるかどうかは、件数の多いリポジトリでの負荷を避けるため、一覧ではなく選んだ後に調べて出す。プロジェクトの切り替えは、画面がプロジェクトごとなので置かない。
- v4 r2（2026-12-25、#7007）：検索の結果からファイルを開くための FR-094・AC-048 を加えた。
- v4 r3（2026-12-25、#9183）：作らないと決めた Branches window の一覧のうち、画面側に残っていた到達不能な実装を撤去したことを、冒頭の差異注記に書いた。振る舞いの変更はない。
- v5 r1（2026-12-26、#7007、全体のモックの反映）：GitHub にだけあるブランチの節を加え、FR-095〜FR-097・AC-049〜AC-051 を定めた。モックとの違いは、いつの一覧かが分かるように、最後に見に行った日時と「Check GitHub」を置くこと。起動する時に、もう無いブランチを新しく作ってしまう動きを直した。
- v6 r1（2026-12-26、#7007、2回目の通し歩き）：意味変更。FR-080・FR-081 に、PM のブランチの扱いを足した。普通のブランチと同じに並び、「Continue」を押せたためである。
- v7 r1（2026-12-26、#7007）：意味変更。選んだ行を片付ける操作を、どの行からも見える所に置いた（FR-098・AC-052）。
- v7 r2（2026-12-27、#8149）：意味を変えない整理。今の決定で古くなった受け入れ基準 16 件に、廃止または一部置き換えの印を付けた（AC-001、AC-006、AC-021、AC-022、AC-023、AC-024、AC-025、AC-026、AC-027、AC-028、AC-029、AC-030、AC-034、AC-035、AC-036、AC-037）。元の文面は変えていない。
- v8 r1（2026-12-27、#8069）：意味変更。片付けの前に取っておいた変更を、ブランチの画面で見て、戻す命令を写せるようにした（FR-099・AC-053）。見つける道が、片付けの結果の文と `worktree.saved_work` しか無かった。
- v9 r1（2026-12-27、#8121）：意味変更。片付けの判定のための git の起動を、ブランチの数に比例させない規則を加えた（NF-014・AC-054）。判定を覚えていても、ブランチ 1 本と土台 1 つごとに 4 回起動していたためである。
- v10 r1（2026-12-28、#7670）：意味変更。まだ送っていないブランチを、GitHub で消されたブランチと同じ「Upstream is gone」で出さない（FR-078・AC-055）。
- v10 r2（2026-12-29、#6476）：意味を変えない整理。画面の言葉「This machine」を、ほかの画面と同じ「This computer」にそろえた（FR-077）。
- v11 r1（2026-12-31、#8807、#8069）：意味変更。消せる物を 1 つの画面で見られるようにした（FR-100〜FR-104・AC-056〜AC-059）。消す操作は、この版では足していない。モックに無い画面なので、左の案内は変えず、ブランチの画面から開く。
- v12 r1（2026-12-31、#8807、#8069）：意味変更。利用者が許した時だけ、消せる物の一覧から消せるようにした（FR-104 の一部置き換え、FR-105・FR-106・AC-060・AC-061）。既定はオフのまま。
- v13 r1（2026-12-31、#8807）：意味変更。ワークツリーごとの大きさにビルドの控えの分を添え、控えだけを選んで消せるようにした（FR-100・FR-102・FR-105 の一部変更、FR-107〜FR-109・AC-062〜AC-064）。フォルダーごとは片付けられないワークツリーでも、占めている分のほとんどは控えであるため。既定はオフのまま。
