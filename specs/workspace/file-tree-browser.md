---
id: file-tree-browser
title: ファイルツリーブラウザ — リポジトリファイルツリードメイン
area: workspace
version: 3
revision: 2
status: current
depends_on: []
issues:
  - 2006
supersedes_issues:
  - 2006
---

# ファイルツリーブラウザ — リポジトリファイルツリードメイン

> 転記注記：出典は Issue #2006 のコメントに格納された SPEC 本体（2026-05-18 の `artifact:spec`、issuecomment-4475891612）であり、本体（2026-04-15）＋2026-05-16 Amendment（File Content Domain）＋2026-05-18 Amendment（File Content Write Domain）を含む。原典の成功基準 SC-001〜SC-010 は AC-001〜AC-010 へ、NFR-001〜NFR-008 は NF-001〜NF-008 へ対応づけた。FR-001〜FR-022 は原典 ID を保持する（FR-008・FR-015 は Phase 2 amendment による限定緩和後の文面を採る）。

## 目的と対象範囲

本仕様は GUI の File Tree window が利用する repository browser domain を定義する。window interaction や canvas 上の見せ方は frontend GUI owner（#2009）が持ち、本仕様は filesystem traversal・filtering・safety contract、および file content の読取り・書込み domain contract を持つ。

背景：現行 `poc/terminal` には read-only file tree 実装があり、repo root からの lazy load、`.gitignore` 尊重、危険な path escape の拒否まで含めた PoC が動いている。frontend を本番へ昇格するにあたり、この振る舞いを window mock ではなく独立 domain として固定し、GUI 側と責務分離する必要がある。

## 対象外

- File Tree window の GUI 統合と簡易編集の見せ方（#2009 の Phase 2 amendment が持つ。本仕様は backend の write domain を持つ）。
- Phase 3 以降の backlog：syntax highlighting に伴う部分 save 最適化、hex insert / delete（size 可変編集）、file rename / delete / create、multi-file undo (cross-file)。
- 2026-05-16 Amendment は Phase 2 backlog（同 amendment の対象外）として、簡易テキスト編集・hex 編集のほかに syntax highlighting と in-file 検索を挙げていた。この 2 つは 2026-05-18 Amendment の write domain に含まれない。

## 用語

- **tree deny rule**：FR-005 の既定除外 prefix と FR-004 の `.gitignore` による除外規則。file content の読み書きにも同じ規則を適用する。
- **expected_metadata**：読取り時に得た mtime / size。save 時に再取得した値と比較し、不一致なら Conflict とする楽観的競合検出の材料。

## 振る舞い

### US-1: 開発者が repo の構造を安全に閲覧できる (P0) -- done

1. repo root が指定されている状態で root load を実行すると、repo root 配下の entry が返る。
2. directory entry が存在する状態で directory を展開すると、その配下だけが返る。
3. `..` や絶対 path が入力される状態で traversal を試みると、repo 外への参照は拒否される。

### US-2: 開発者がノイズの少ない tree を見られる (P0) -- done

1. `.gitignore` が存在する状態で file tree を読み込むと、`.gitignore` に一致する path は既定で除外される。
2. 既知ノイズ path が存在する状態で file tree を読み込むと、`.git`, `target`, `node_modules` などは既定で除外される。
3. entry 一覧が返される状態で sort すると、directory first、その後 file が name 順で並ぶ。

### US-3: 開発者が GUI から安定した tree contract を受け取れる (P1) -- done

1. entry が返される状態で内容を確認すると、`name`, `path`, `kind` を持つ。
2. kind フィールドが存在する状態で値を確認すると、少なくとも `directory` と `file` を区別できる。
3. GUI 側で描画する状態で filter 処理を行うと、GUI 側は filter ルールを再実装せずに済む。

### US-4: 開発者がテキストファイルの内容を安全に読み取れる (P0)（2026-05-16 Amendment）

1. UTF-8 のテキストファイルの内容読取りを実行すると、encoding=`utf-8` と decode した文字列が返る。
2. Shift-JIS / EUC-JP / UTF-16 のテキストファイルの内容読取りを実行すると、encoding が自動判定され、decode した文字列が返る。
3. encoding 判定信頼度が低い、または NUL byte を含むファイルの内容読取りを実行すると、`binary` 判定が返り、text decode は行わない。
4. tree 既定除外 (.git, target, node_modules 等) または .gitignore で除外されている path の内容読取りを試みると、`denied` error が返り、内容は返らない。

### US-5: 開発者がバイナリファイルを 16 進数で確認できる (P0)（2026-05-16 Amendment）

1. バイナリファイルの hex chunk read を実行すると、offset, bytes 配列, total size が返り、frontend が `00000000  00 11 AA BB CC DD EE FF  |......|` 形式へ整形できる。
2. 大きなバイナリファイルの hex chunk read を range 指定で実行すると、その range のみが返り、全体を一度に読み込まない。
3. hex フォーマット契約の結果を確認すると、1 行 = 16 bytes（frontend で整形）という前提で domain は raw bytes と total size を返す。

### US-6: 開発者が巨大ファイルで GUI を凍らせない (P0)（2026-05-16 Amendment）

1. file size > text 上限（既定 5 MiB）の text 内容読取りを実行すると、`too_large` error が size 情報付きで返り、内容は返らない。
2. file size > binary 上限（既定 10 MiB）の hex chunk read を実行すると、`too_large` error が size 情報付きで返り、内容は返らない。
3. 上限は設定可能で、設定値を変更すると後続の読取り判定に反映される。

### US-7: 開発者がテキストファイルを安全に保存できる (P0)（2026-05-18 Amendment）

> 廃止済み（2026-12-25 に明記）：ファイルの書き込みは撤去した（#4174）。原典の記録として残す。

1. UTF-8 のテキストファイルを編集して `save_text_file` を呼ぶと、UTF-8 で書き込まれ、BOM 有無、newline (LF/CRLF) は読取り時の値が保持される。
2. Shift-JIS / EUC-JP / UTF-16 のテキストファイルを編集して save を呼ぶと、読取り時に検出した encoding で再エンコードして書き込まれる。
3. 読取り時に保存していた mtime / size を save 直前に再取得して不一致なら、`Conflict { current_mtime, current_size }` error を返し、disk は変更されない。
4. 書込み先が read-only の状態で save を呼ぶと、`ReadOnly` error を返す。
5. 書込み中に disk full / I/O 失敗で一時ファイルが部分的に書かれても、atomic rename は実行されず、`IoError` を返し、元ファイルは無傷で残る。
6. tree deny rule (.git / .gwt / .gitignore 対象等) の path へ save を呼ぶと、`Denied` error を返す（race condition 防止のため write 直前に再評価）。

### US-8: 開発者がバイナリファイルの 1 byte を書き換えできる (P1)（2026-05-18 Amendment）

> 廃止済み（2026-12-25 に明記）：ファイルの書き込みは撤去した（#4174）。原典の記録として残す。

1. バイナリファイル + (offset, byte) で `write_binary_byte` を呼ぶと、その offset の 1 byte が書き換えられ、ファイルサイズは不変。
2. offset がファイルサイズを超える状態で write を呼ぶと、`OutOfRange` error を返す。
3. hex byte write は read-only / Denied / Conflict / IoError を text save と同じ error variant で返さなければならない。

### エッジケース

- symlink が repo 外を指している場合、traversal は拒否される。file content read でも path 解決時点で `denied` error とする。
- `.gitignore` に記載はないが空の directory のみが残る場合、空 directory も entry として返す。
- repo root 自体が symlink で指されている場合、canonical path で解決してから traversal する。
- 非 UTF-8 ファイル名を含む entry が存在する場合、lossy 変換でエラーにせず表示する。
- permission denied で読めない directory は error entry として返し、他の sibling 読み込みを中断しない。
- 巨大ファイル（上限超）は text/binary とも `too_large` error。
- encoding 判定信頼度が低い text は binary 扱い（`binary` 判定）。
- file が読取り中に削除/置換された場合は `io_error` を recoverable に返す。
- 0 byte ファイルは encoding=`utf-8` で空文字列を返す（text）または empty bytes（binary chunk read）。
- UTF-8 BOM (EF BB BF) は decode 時に剥がし、encoding=`utf-8` として扱う。UTF-16 LE BOM (FF FE) と UTF-16 BE BOM (FE FF) は decode 時に剥がし、encoding=`utf-16le` / `utf-16be` として扱う。
- 元ファイルが UTF-8 BOM 付きで読まれた場合は save 時に BOM を再付与する。元ファイルが CRLF newline だった場合は save 時に LF → CRLF へ復元する（mixed の場合は dominant な方を採用）。
- 編集中に Shift-JIS で再エンコード不可能な文字が含まれた場合は `EncodingFallback { lost_chars: usize }` を warn として返し、選択肢は呼出側で確定する。
- 元ファイルが symlink の場合、save は target ファイル本体に対して atomic rename を行う（symlink を壊さない）。
- atomic write の tmp ファイル名は `.<orig>.gwt-edit-tmp.<pid>.<random>` 形式で、衝突しても idempotent に retry できる。
- 同 directory に書込み権限がない（tmp ファイル作成不可）場合は `IoError` を返し、元ファイルは無傷。
- 0 byte 書込み（空ファイル化）は許可し、newline は default LF として扱う。

## 機能要件

- **FR-001**: file tree domain は repo root と relative directory を入力として受け、read-only entry list を返さなければならない。
- **FR-002**: canonical root の外側を指す path、`..` を含む path、absolute path、root/prefix component を含む path は拒否しなければならない。
- **FR-003**: directory target が存在しない場合と file を directory として読もうとした場合は明示的な error を返さなければならない。
- **FR-004**: `.gitignore` を尊重しなければならない。
- **FR-005**: 既定除外 prefix は少なくとも `.git`, `.claude`, `.codex`, `.gemini`, `.gwt`, `tasks`, `target`, `node_modules`, `dist`, `build`, `.next`, `.nuxt` を含まなければならない。
- **FR-006**: entry contract は少なくとも `name`, `path`, `kind` を返さなければならない。
- **FR-007**: sort order は directory first、その後 case-insensitive name order、同値時は case-sensitive tiebreaker とする。
- **FR-008**: domain は filesystem を変更してはならない。ただし Phase 2 amendment で定義した write API（text / binary 1-byte replace）に限定して許可する。file rename / delete / create は Phase 2 でも禁止維持（原典 Phase 1 文面からの限定緩和）。（2026-12-25 に明記：Phase 2 で許した書き込みの例外は廃止済み。filesystem を変更しないという本文だけが有効。gui/repository-browser-window FR-075）
- **FR-009**: GUI layer は ignore rule と sort rule を独自実装せず、本 domain が返す結果を描画しなければならない。
- **FR-010**: file content domain は repo root + relative file path を入力として受け、text decode 結果または binary 判定を返さなければならない。
- **FR-011**: text decode は UTF-8 (BOM 検出含む), UTF-16 LE/BE (BOM 検出), Shift-JIS, EUC-JP を自動判定し、判定信頼度が一定閾値以上の場合のみ text として扱う。判定不能・NUL byte 検出時は `binary` 判定とする。
- **FR-012**: binary chunk read は (path, offset, length) を入力として、bytes 配列と total size を返さなければならない。offset と length は file size 範囲内に正規化される。
- **FR-013**: text 内容読取りには既定上限 (5 MiB) を超えると `too_large` error を返さなければならない。binary chunk read は単一 chunk あたり既定上限 (10 MiB) を超えると `too_large` error を返さなければならない。上限値は設定可能。
- **FR-014**: tree deny rule (FR-005 既定除外 + FR-004 .gitignore) は file content read にも適用し、tree に表示されない path への読取りは `denied` error を返さなければならない。
- **FR-015**: file content read API は filesystem を変更してはならない。Phase 2 では FR-008 の緩和と同じく、`write_text_file` / `write_binary_byte` のみ filesystem を変更する（原典 Phase 1 文面からの限定緩和）。（2026-12-25 に明記：Phase 2 で許した書き込みの例外は廃止済み。filesystem を変更しないという本文だけが有効。gui/repository-browser-window FR-075）
- **FR-016**: error variant は少なくとも `denied`, `too_large`, `io_error`, `not_a_file` を区別できなければならない。GUI 側は variant に応じた notice を表示する。
- **FR-017**: file content domain は `write_text_file(root, path, text, encoding, newline, expected_mtime, expected_size)` を実装し、atomic write (tmp + rename) で書き込まなければならない。encoding と newline は読取り時の値を保持する。（廃止済み、2026-12-25 に明記：ファイルの書き込みは製品から撤去した（#4174）。ファイルは読むだけとする。gui/repository-browser-window FR-075。削除せず明記して残す）
- **FR-018**: `write_text_file` は呼出側から `expected_mtime` / `expected_size` を受け、書込み直前に metadata を再取得して不一致なら `Conflict` error を返さなければならない。（廃止済み、2026-12-25 に明記：ファイルの書き込みは製品から撤去した（#4174）。ファイルは読むだけとする。gui/repository-browser-window FR-075。削除せず明記して残す）
- **FR-019**: `write_binary_byte(root, path, offset, byte, expected_mtime, expected_size)` は単一 byte を offset 位置に replace し、file size を変更してはならない。offset 範囲外は `OutOfRange` error。（廃止済み、2026-12-25 に明記：ファイルの書き込みは製品から撤去した（#4174）。ファイルは読むだけとする。gui/repository-browser-window FR-075。削除せず明記して残す）
- **FR-020**: 書込み API は tree deny rule (FR-005 既定除外 + FR-004 .gitignore) を呼出時点で再評価し、tree に出ない path への write は `Denied` error を返さなければならない。（廃止済み、2026-12-25 に明記：ファイルの書き込みは製品から撤去した（#4174）。ファイルは読むだけとする。gui/repository-browser-window FR-075。削除せず明記して残す）
- **FR-021**: 書込み API は read-only file を検出して `ReadOnly` error を返さなければならない (chmod は触らない)。（廃止済み、2026-12-25 に明記：ファイルの書き込みは製品から撤去した（#4174）。ファイルは読むだけとする。gui/repository-browser-window FR-075。削除せず明記して残す）
- **FR-022**: error variant は少なくとも `Denied`, `Conflict`, `ReadOnly`, `IoError`, `OutOfRange`, `TooLarge`, `EncodingFallback` を区別できなければならない。（廃止済み、2026-12-25 に明記：ファイルの書き込みは製品から撤去した（#4174）。ファイルは読むだけとする。gui/repository-browser-window FR-075。削除せず明記して残す）

### ブランチの画面が使う範囲（2026-12-25）

- **FR-023**: 現行の製品での利用者は、ブランチの画面の「Files」（specs/gui/repository-browser-window.md FR-087・FR-088）だけであり、読み取りの FR-001〜FR-010・FR-013・FR-014・FR-016 を使う。根になるのは、そのプロジェクトの Git に登録されたワークツリーだけとし、頼まれるたびに登録を確かめる。書き込み（FR-017〜FR-022）と 16 進の読み取り（FR-012）は、使う画面が無いので作らない。
- **FR-024**: 秘密を置く慣習のあるファイル（`.env` と `.env.*`。ひな形の `.env.example`・`.env.sample`・`.env.template` を除く）は、Git が追跡していても tree deny rule に含める。
- **FR-025**: 文字として出すのは、UTF-8 と、BOM のある UTF-16 とする。ほかの文字コード（FR-011 の Shift-JIS・EUC-JP）は、判定に使う部品を加えるまで、文字ではないファイルとして理由を出す。誤った文字に化けさせない。
- **FR-026**: 1 階層の一覧は 2,000 件までとし、超えた分があることを示す。

## 受け入れ基準

- **AC-001**: File Tree GUI が本 domain のみで root load / expand / error 表示を実装できる（原典 SC-001）。
- **AC-002**: repo 外 path 参照が防がれ、frontend に path validation を重複実装しなくて済む（原典 SC-002）。
- **AC-003**: `.gitignore` と既定除外により source tree の可読性が維持される（原典 SC-003）。
- **AC-004**: File Tree window GUI が本 domain のみで text 表示 / binary 判定 / hex chunk 読取り / size error / deny error を実装できる（原典 SC-004）。（一部置き換え、2026-12-27 に明記：File Tree の窓は無く、文字でないファイルを 16 進で表示することもしない。ファイルは、ブランチの画面の「Files」で読む。文字の表示、文字でないファイルの判定、大きすぎる時と読めない時の扱いは有効。specs/gui/file-tree-console-surface-removal.md、specs/gui/repository-browser-window.md FR-087）
- **AC-005**: 日本語プロジェクトの Shift-JIS / EUC-JP ファイルが binary 扱いされず text として表示できる（原典 SC-005）。
- **AC-006**: GB 級のファイルを開いても GUI が凍らず、`too_large` で明示的に止まる（原典 SC-006）。
- **AC-007**: text 編集 → save → 再 open でファイル内容が完全に保持される (encoding / newline / BOM)（原典 SC-007）。（廃止済み、2026-12-25 に明記：ファイルの書き込みは製品から撤去した（#4174）。ファイルは読むだけとする。gui/repository-browser-window FR-075。削除せず明記して残す）
- **AC-008**: 外部プロセスがファイルを変更した状態で save を試みると、conflict が検出され disk は変更されない（原典 SC-008）。（廃止済み、2026-12-25 に明記：ファイルの書き込みは製品から撤去した（#4174）。ファイルは読むだけとする。gui/repository-browser-window FR-075。削除せず明記して残す）
- **AC-009**: hex byte write でファイルサイズが変わらない（原典 SC-009）。（廃止済み、2026-12-25 に明記：ファイルの書き込みは製品から撤去した（#4174）。ファイルは読むだけとする。gui/repository-browser-window FR-075。削除せず明記して残す）
- **AC-010**: tree に表示されない path への write が deny rule で拒否される（原典 SC-010）。（廃止済み、2026-12-25 に明記：ファイルの書き込みは製品から撤去した（#4174）。ファイルは読むだけとする。gui/repository-browser-window FR-075。削除せず明記して残す）

## 非機能要件

- **NF-001**: root load と一階層の expand は日常的な repo サイズで体感的に即時であること（原典 NFR-001）。
- **NF-002**: deny path は panic ではなく recoverable error として扱うこと（原典 NFR-002）。
- **NF-003**: GUI からの lazy load 呼び出しは idempotent に扱えること（原典 NFR-003）。
- **NF-004**: text decode と encoding 自動判定は 5 MiB ファイルで体感的に即時 (< 200 ms 目安) であること（原典 NFR-004）。
- **NF-005**: binary chunk read は viewport 単位の partial read に対応し、巨大ファイルでも GUI を block しないこと（原典 NFR-005）。
- **NF-006**: text save は 5 MiB ファイルで体感的に即時 (< 300 ms 目安) であること（原典 NFR-006）。
- **NF-007**: hex byte write は single byte read-modify-write で 100 MiB 級のファイルでも体感的に即時 (< 50 ms 目安) であること（原典 NFR-007）。
- **NF-008**: atomic write の tmp ファイルが残留した場合、次回の write で安全に上書きできること (file lock を取らない)（原典 NFR-008）。

## 依存仕様

- File Tree window（#2009）：GUI 統合と簡易編集の見せ方の owner。本仕様の domain contract を利用する。
- Workspace lifecycle（#2359）：worktree cleanup との整合は #2009 が持つ。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #2006 から転記。原典はコメント格納型で、本体＋2026-05-16／2026-05-18 の両 Amendment を含む。
- v1 r2（2026-12-08、#8149）：原典（Issue #2006 のコメント 4475891612）と箇条単位で照合した。機能要件・受け入れ基準・非機能要件の差し替え 0 件、追加 0 件。対象外に、2026-05-16 Amendment の Phase 2 backlog のうち落ちていた 2 項目（syntax highlighting、in-file 検索）を追記した。
- v2 r1（2026-12-25、#8149）：意味変更。ファイルの書き込みの撤去（#4174）に合わせ、US-7・US-8、FR-017〜FR-022、AC-007〜AC-010 に「廃止済み」と明記し、FR-008・FR-015 の書き込みの例外を外した。
- v3 r1（2026-12-25、#7007）：意味変更。ブランチの画面で使う範囲を FR-023〜FR-026 として加えた。`.env` を隠す規則は起草時に加えた。AC-005（Shift-JIS・EUC-JP の表示）は、文字コードの部品を加えていないので未達のまま残る。
- v3 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 1 件に、置き換えの印を付けた（AC-004）。元の文面は変えていない。
