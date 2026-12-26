---
id: lessons-semantic-search
title: Lessons セマンティック検索 — Repo-scoped scope · pinpoint watcher allowlist · skill parity
area: search
version: 3
revision: 2
status: current
depends_on:
  - semantic-search-infrastructure
  - skill-system-and-hooks
issues:
  - 2805
supersedes_issues:
  - 2805
---

# Lessons セマンティック検索 — Repo-scoped scope · pinpoint watcher allowlist · skill parity

> 転記注記：出典は Issue #2805 のコメントに格納された SPEC 本体（`artifact:spec`、コメント格納型、コメント ID 4495569715。本文は索引のみで、tasks は本文側にある）。v1 本体に 2026-05-20 Amendment（Memory 正本化）・2026-05-20 Amendment（memory writer）・2026-05-21 Amendment（Index Path Policy Allowlist）を加えた形が現行形である。原典に ID 付きの受け入れ基準はないため、v1 のシナリオ 1〜8 を AC-001〜AC-008 へ、v1 の成功基準 11 項目を AC-009〜AC-019 へ、Memory 正本化 Amendment のシナリオ 1〜6 を AC-020〜AC-025 へ、memory writer Amendment のシナリオ 1〜4 を AC-026〜AC-029 へ対応づけた。FR-001〜FR-032 は原典 ID を保持する。原典に非機能要件の節はないため、非機能要件は「なし」と明記する。原典の tasks 節とコメント側の plan は転記対象外。
>
> 差異注記：v1 の FR-017 とシナリオ 8 は「書き込み helper は導入されない」としたが、同日（2026-05-20）の memory writer Amendment が `gwtd memory add`（FR-027）を canonical writer として導入し、この契約は Amendment 側へ置き換えられた。また永続記憶の正本は Memory 正本化 Amendment（FR-019）で `tasks/lessons.md` から `tasks/memory.md` へ移り、`lessons` の名称は互換 alias として残る。本ファイルは v1 を原文どおり転記し、現行形は Amendment 群との併記で示す。

## 目的と対象範囲

AGENTS.md は再発防止策を `tasks/lessons.md` に「事象 / 原因 / 再発防止策」形式で蓄積することを必須化している。現状この知識は 5661 行 / 234 件の H2 section にまで膨らんでいるが、ChromaDB セマンティック検索インデックスの対象になっておらず、agent / 利用者は必要なときに過去 lesson を引けない。同種作業を始める前に lessons を確認するという AGENTS.md の Self-Improvement Loop は、発見経路が「ファイルを開いて読む」しか無いため事実上機能していない。

`gwt` は既に SPEC / Issue / Files(code) / Files(docs) の 4 スコープを `~/.gwt/index/<repo-hash>/` 配下に保持し、`multilingual-e5-base` 埋め込みで `chroma_index_runner.py` を経由した検索を提供している。新たな知識クラス（経験データ＝lessons）を 5 番目のスコープとして同パターンで追加することで、`gwt-search` の発見導線そのものを変えず lessons を含む統合検索を可能にできる。

直近の SPEC-2780（`gwtd issue spec create -f` での空 SPEC 罠）は、lessons.md に既に再発防止策が記録されていたにもかかわらず、検索できないために繰り返し問題化する典型例である。Lessons を検索可能にすることは、SPEC-2784 が `gwt-register-spec` で create→edit→roundtrip を構造化したのと同じ方向性の改善であり、知識を運用面でロックインする最後のピースになる。

書き込みは `tasks/lessons.md` への manual edit を維持し、検索インフラだけを追加する。同時に、4 つの既存 search 系 SKILL.md に残存する「TUI」表記（実体は `wry + tao + axum WebSocket + xterm.js` の WebView GUI、`ratatui` / `crossterm` 依存なし）を実態に合わせて統一する。新規 `gwt-lessons-search` skill を雛型からコピーする際に旧 TUI 表記が伝播するのを防ぐと同時に、隣接 skill の整合性も同一 SPEC スコープで閉じる。

2026-05-20 Amendment（Memory 正本化）の背景：v1 は `tasks/lessons.md` を検索可能にしたが、書き込みは manual edit のまま out-of-scope としていた。運用上は AGENTS.md / skill が lesson 追記を要求しているだけで、gwt の managed hooks は Board / Workspace 更新しか促していない。そのため、ユーザー修正・レビュー指摘・失敗から得た再発防止策を agent が記録し忘れる余地が残る。また、永続的な agent knowledge の名前としては `lessons.md` より `memory.md` が自然であり、post-mortem だけでなく設計判断・レビュー指摘・再発防止策を型付きで蓄積できる方が今後の検索導線に合う。

2026-05-20 Amendment（memory writer）の背景：reminder-only phase で memory は agent から見えるようになったが、依然として手作業のファイル編集が必要だった。gwt 自身がサポートされた更新経路を提供し、agent が再利用可能な lessons・判断・失敗パターン・workflow 修正を markdown append を毎回手で組まずに記録できるようにする。`tasks/memory.md` が canonical store であり続け、歴史的な `lessons` 名は互換 alias として保持される。

## 対象外

原典の Out of Scope をそのまま保持する：

- v1：`gwtd lesson add` などの書き込み helper（manual edit を維持）。※ memory writer Amendment で `gwtd memory add` が導入され、この項目は Amendment 側で置き換えられた（差異注記を参照）。
- v1：既存 lesson section の構造化リトロフィット（date prefix 無しの末尾 5 件への日付付与）。
- v1：arch-review / Board / lessons の責務再編。lessons の境界は post-mortem fix knowledge に固定し、Board / arch-review との重複整理は別 SPEC で扱う。
- v1：GUI 側の lessons リスト UI / 詳細ビュー。Settings.Index タブの health 表示（既存パターン）には含めるが、ブラウズ専用ビューは作らない。
- v1：AGENTS.md L38 / L43 見出し / L192 の本文 "TUI" 表記の修正。本 SPEC は search skill 4 つの TUI→GUI 統一に限定する。AGENTS.md 本文の見直しは別 SPEC または別 PR で扱う。
- v1：`.claude/skills/tui-design/` の存在意義見直し。`ratatui` 依存無しの skill が残っている件は別途。
- v1：`.claude/skills/gwt-arch-review/references/*.md` / `gwt-discussion/references/ddd-modeling.md` の例示中の TUI 言及。例示として残しても本 SPEC の目的は阻害しない。
- v1：`crates/gwt-core/src/logging/{housekeep,init,mod,event,ui_forwarder}.rs` の doc-comment 中 TUI 言及（5 箇所）。
- v1：`tasks/lessons.md` 中の過去 lessons の TUI 言及。歴史的記録として保持する。
- v1：既存 lesson の embedding 品質改善（chunk size tuning や cross-encoder rerank の導入）。
- Memory 正本化 Amendment：Automatic memory entry generation。Stop-block enforcement for memory update decisions。A GUI memory browser。Retrofitting all migrated lesson bodies into the typed memory format in this phase。
- memory writer Amendment：Automatic memory entry generation from conversation content。Editing or rewriting existing memory entries。GUI memory editor/browser。
- （2026-12-26 に一部置き換え：v1 と 2 つの Amendment が対象外とした、画面での一覧と、今ある記録の直しは、FR-036〜FR-042 で対象に入れた。担当が今ある記録を書き換える操作は、引き続き対象外とする）

## 用語

- **Lesson**: `tasks/lessons.md` 内の H2 section 単位の post-mortem 記録。形式は `## YYYY-MM-DD — title` + `### 事象 / ### 原因 / ### 再発防止策`。一部の末尾 section は date prefix を持たない。
- **Lessons scope**: ChromaDB index の 5 番目のスコープ。Files / Files-Docs / Specs / Issues と同列に並ぶ。`Scope::Lessons` enum バリアントで表現される。
- **Repo-scoped**: 同一 repo の全 worktree で 1 つの index を共有する寿命境界。物理パスは `~/.gwt/index/<repo-hash>/lessons/`。`Scope::Lessons::requires_worktree() = false`。Specs / Issues と同じ流儀で、現在の worktree の `tasks/lessons.md` を入力源とし、複数 worktree の rebuild は後勝ち。
- **Lesson chunk**: lessons.md を H2 section 単位で chunk 化したもの。`chroma_index_runner.py` の既存 `_chunk_spec_content` の H2 split + paragraph 再パック方式をそのまま流用する。1 chunk あたり最大 1800 文字。
- **Pinpoint allowlist**: `crates/gwt-core/src/index/watcher.rs` の `WATCHER_BUILTIN_SKIP_PREFIXES` に `tasks` が含まれている状態を維持しつつ、`tasks/lessons.md` だけを例外として watcher に通す方式。`tasks/todo.md` / `tasks/spec-*/` は引き続き skip される。
- **Full parity exposure**: default `gwt-search` merge に lessons を含め、`--lessons` flag で絞り込み、専用 skill `gwt-lessons-search` を `gwt-spec-search` / `gwt-issue-search` / `gwt-project-search` と同位置で提供する公開方針。
- **Search skill quartet**: 既存の `gwt-search` / `gwt-issue-search` / `gwt-project-search` / `gwt-spec-search` の 4 つ。本 SPEC では lessons 追加と並行して、これら 4 skill 内の TUI 表記を WebView GUI 実態に合わせて統一する。
- **Memory（正本化後）**: `tasks/memory.md` を canonical store とする型付き永続記憶（`Type` / `Context` / `Learning` / `Future Action`）。Memory 正本化 Amendment で導入された。

## 振る舞い

### v1 シナリオ

1. **default search に lessons が混ざる**: `gwt-search "spec section マーカー"` を実行すると、`specResults` / `issueResults` / `results`（files）に加えて `lessonResults` 配列が返り、その先頭付近に 2026-05-20 の section（`gwtd issue spec create -f` 罠）が含まれる。
2. **--lessons で絞り込み**: `gwt-search --lessons "tasks/lessons.md"` を実行すると `lessonResults` のみが返り、`specResults` / `issueResults` / `results` は空または非表示。各エントリは `{date, title, heading, chunk_idx, distance}` を含む。
3. **専用 skill / command**: `/gwt:gwt-lessons-search "watcher debounce"` を実行すると、`gwt-spec-search` と同じ UX で lesson 結果のみが返る。`.claude/skills/gwt-lessons-search/SKILL.md` には `gwtd resolution` / auto-build 説明 / `--n-results` 例 / 結果形式が記載されている。
4. **pinpoint watcher で live update**: gwt GUI app（`cargo run -p gwt --bin gwt`、WebView + axum WebSocket）を起動した状態で `tasks/lessons.md` の末尾に新 section を append し保存すると、debounce 後（数秒以内）に `index-lessons --mode incremental` が走り、新 section が検索結果に出現する。同時に `tasks/todo.md` と `tasks/spec-*/` への書き込みは watcher に拾われない。
5. **repo-scoped rebuild**: `gwtd index rebuild --scope lessons` が成功し、`gwtd index status` の出力に `lessons:` 行（healthy=true / document_count > 0 / repair_required=false）が表示される。`~/.gwt/index/<repo-hash>/lessons/chroma.sqlite3` が生成され、`~/.gwt/index/<repo-hash>/worktrees/<wt>/lessons/` は生成されない。
6. **auto-build on first search**: index が無い状態で `gwt-search --lessons "query"` を実行すると、runner が `phase=indexing` / `phase=complete` の NDJSON を stderr に流しながら inline で build し、結果を返す。
7. **隣接 skill 文言整合性**: 修正後、`grep -rn "TUI" .claude/skills/gwt-{search,lessons-search,issue-search,project-search,spec-search}/SKILL.md` がヒット 0 件になり、代わりに "gwt GUI" / "WebView" / "axum WebSocket" / "xterm.js" などの実態に即した語が用いられている。
8. **書き込み経路不変**: lessons の書き込みは依然として `tasks/lessons.md` への manual edit のみ。`gwtd lesson add` のような書き込み helper は導入されない。※ memory writer Amendment で置き換え済み（差異注記を参照）。

### Memory 正本化 Amendment のシナリオ

1. `tasks/memory.md` が存在するとき、`search-memory` を実行すると、runner は `tasks/memory.md` を index し、`{date, title, heading, chunk_idx, distance}` を含む `memoryResults` を返す。
2. `tasks/memory.md` が存在せず `tasks/lessons.md` だけが存在するとき、`search-memory` を実行すると、runner は legacy lessons content へ fallback し、それでも `memoryResults` を返す。
3. 両ファイルが存在し `tasks/lessons.md` が migration stub のとき、`search-memory` を実行すると、`tasks/memory.md` だけが index され、重複する stub content は含まれない。
4. 既存ユーザーが `gwt-search --lessons` または `/gwt:gwt-lessons-search` を呼ぶと、検索は memory alias 経由で引き続き動作する。
5. gwt-managed agent が UserPromptSubmit を受け、`tasks/memory.md` または legacy `tasks/lessons.md` が存在するとき、注入される reminder は、そのターンが durable learning・review correction・root-cause fix・prevention rule を生んだ場合にだけ memory を書くよう agent に伝える。
6. Stop が発火したとき、memory guidance は non-blocking reminder のままで、`StopBlock` を返すことは決してない。

### memory writer Amendment のシナリオ

1. `tasks/memory.md` のある repo で `gwtd memory add --date 2026-05-20 --type workflow --title "hook reminder" --context "..." --learning "..." --future-action "..."` を実行すると、`tasks/memory.md` に typed fields を持つ H2 entry がちょうど 1 件増え、コマンドは更新されたパスを表示する。
2. legacy `tasks/lessons.md` だけがある repo で `gwtd lessons add` を実行すると、`tasks/memory.md` が作成されて新しい entry を受け取り、legacy lessons file には append されない。
3. 必須 field のいずれかが空または欠けているとき、add command を実行してもファイルは変更されず、CLI は parse/validation error を返す。
4. hook reminders が発行されると、その文面は `gwtd memory add` を durable-memory 更新の優先経路として名指しする。

## 機能要件

- **FR-001**: `crates/gwt-core/src/index/paths.rs` の `Scope` enum に `Lessons` バリアントを追加し、`requires_worktree() = false`、`subdir() = "lessons"` を返すこと。`gwt_index_db_path` の repo-scoped 分岐（`Issues` / `Specs` 側）に `Lessons` を含め、`~/.gwt/index/<repo-hash>/lessons/` を返すこと。
- **FR-002**: `Scope` enum の他の callsite（match exhaustiveness）が `cargo build` で警告なく通ること。新規 enum 追加によりコンパイル漏れが残らないこと。
- **FR-003**: `crates/gwt-core/runtime/chroma_index_runner.py` に `V2_LESSONS_COLLECTION = "lessons"` を追加し、`_scope_collection_name("lessons")` が同定数を返すこと。
- **FR-004**: runner に `action_index_lessons_v2(project_root, repo_hash, worktree_hash, mode)` を実装し、`<project_root>/tasks/lessons.md` を読み込んで H2 単位で chunk 化（既存 `_chunk_spec_content` を流用）した上で、manifest 差分 + delete + upsert を行うこと。`worktree_hash` は無視可（repo-scoped）。
- **FR-005**: runner に `search-lessons` action を追加し、`action_search_v2` が `{"ok": True, "lessonResults": [...]}` を返すこと。`fetch_n` は spec と同じ 5x で over-fetch し、`(date, title)` 単位で chunk 重複を collapse すること。各エントリは少なくとも `{date, title, heading, chunk_idx, distance}` を含むこと。
- **FR-006**: runner の `parse_args` の `--action` choices に `index-lessons` / `search-lessons` を追加し、`--scope` choices に `lessons` を追加すること。`_dispatch_v2` が両 action を正しく分岐すること。
- **FR-007**: runner の `_scope_status_v2("lessons", ...)` が healthy / repair_required 判定を行うこと。lessons は chunk が複数あり得るため、`document_count < manifest_count` 条件は不使用とし、`document_count == 0 and manifest_count > 0` のみで unhealthy とする。
- **FR-008**: `crates/gwt/src/cli/index/` の `IndexScope` enum に `Lessons` を追加し、`parse_rebuild_scope("lessons")` が `IndexScope::Lessons` を返すこと。`gwtd index rebuild --scope lessons` が `index-lessons` runner action を起動すること。
- **FR-009**: `crates/gwt/src/cli/index/runtime.rs` の `rebuild_actions` に `{label: "lessons", action: "index-lessons", scope: None, needs_worktree_hash: false}` を追加し、`render_index_status` の scope iteration に `"lessons"` を含めて status を表示すること。
- **FR-010**: `crates/gwt-core/src/index/watcher.rs` の `is_ignored` で、`path` が worktree-relative の `tasks/lessons.md` と完全一致するときに `false` を即返すピンポイント例外を追加すること。`tasks/todo.md` / `tasks/spec-*/` は引き続き skip されること。
- **FR-011**: 新規 `.claude/skills/gwt-lessons-search/SKILL.md` を作成すること。雛型は `gwt-spec-search` SKILL.md を用いるが、コピー前に TUI 表記を WebView GUI 実態（`wry + tao + axum WebSocket`、`xterm.js`、`gwt GUI app` 等）に書き換えてから流用すること。frontmatter の `name` / `description`、`gwtd resolution` セクション、auto-build 説明、結果形式を含むこと。
- **FR-012**: 新規 `.claude/commands/gwt-lessons-search.md` を `.claude/commands/gwt-search.md` の形式（YAML frontmatter + 使用例）に揃えて作成すること。
- **FR-013**: `.claude/skills/gwt-search/SKILL.md` を更新し、(a) Quick reference / Filter options / Search commands sections に `--lessons` / `search-lessons` を追加、(b) default merge 説明に lessons を含める、(c) "Update lessons index" セクションを追加、(d) 現存する TUI 表記 6 件すべてを WebView GUI 実態に統一すること。
- **FR-014**: `.claude/skills/gwt-issue-search/SKILL.md`、`.claude/skills/gwt-project-search/SKILL.md`、`.claude/skills/gwt-spec-search/SKILL.md` 内の TUI 表記をすべて WebView GUI 実態（`gwt GUI` / `gwt app` / `WebView` / `axum WebSocket` / `gwt watcher` 等）に統一すること。動作説明（startup async refresh、per-worktree watcher、env var export、non-* fallback）の意味は変えないこと。
- **FR-015**: `crates/gwt-skills/` の skill / command registry（既存 `gwt-search` 登録パターンに沿う）に `gwt-lessons-search` と `.claude/commands/gwt-lessons-search.md` を登録し、materialize 時に各 worktree へ配信されること。
- **FR-016**: `AGENTS.md` の Self-Improvement Loop（L146-147 直後）に、`gwt-search --lessons` または `/gwt:gwt-lessons-search` で同種作業前に過去 lessons を引く運用を 1 文追加すること。
- **FR-017**: `tasks/lessons.md` への書き込みインタフェースは変更しないこと。`gwtd lesson add` 等の書き込み helper は導入しないこと。※ memory writer Amendment（FR-027）で置き換え済み。
- **FR-018**: runner 側で `tasks/lessons.md` が存在しない / 空ファイルの場合、`indexed=0` を返し ok を維持すること。malformed section（date prefix 無しの末尾 5 件など）は既存 `_chunk_spec_content` の `(intro)` fallback でハンドルし、エラーを発生させないこと。
- **FR-019**: `tasks/memory.md` を gwt-managed worktree の永続記憶の canonical source とする。既存 `tasks/lessons.md` の内容は `tasks/memory.md` へ移し、`tasks/lessons.md` は migration stub として `tasks/memory.md` を参照する。（Memory 正本化 Amendment）（置き換え、2026-12-25 に明記：覚えたことの正本は、リポジトリの中の `tasks/memory.md` ではなく、端末の `~/.gwt/projects/<repo-hash>/work-notes/memory.md` に移った。ブランチによらず、そのリポジトリのすべての worktree で共有する。後継は FR-033〜FR-035。削除せず明記して残す）
- **FR-020**: Memory entry は H2 section 単位で index し、新規記録の推奨形式は `Type` / `Context` / `Learning` / `Future Action` を含む typed memory とする。既存 lessons から移行した section は互換のため既存本文を保持してよい。（Memory 正本化 Amendment）
- **FR-021**: Runner は `tasks/memory.md` を優先して index し、存在しない場合のみ legacy `tasks/lessons.md` を fallback source として読む。両方ある場合、`tasks/lessons.md` stub は重複 index しない。（Memory 正本化 Amendment）（置き換え、2026-12-25 に明記：覚えたことの正本は、リポジトリの中の `tasks/memory.md` ではなく、端末の `~/.gwt/projects/<repo-hash>/work-notes/memory.md` に移った。ブランチによらず、そのリポジトリのすべての worktree で共有する。後継は FR-033〜FR-035。削除せず明記して残す）
- **FR-022**: Public search surface として `memory` を追加する。`search-memory` / `index-memory` / `--memory` / `gwt-memory-search` を canonical とし、既存 `search-lessons` / `index-lessons` / `--lessons` / `gwt-lessons-search` は互換 alias として維持する。（Memory 正本化 Amendment）
- **FR-023**: Repo-scoped memory index path は `~/.gwt/index/<repo-hash>/memory/` とする。legacy lessons action は同じ memory index を読む。（Memory 正本化 Amendment）（2026-12-25 補足：索引の置き場についての本行は有効。索引の元になるファイルは FR-033 の場所である）
- **FR-024**: Watcher は `tasks/memory.md` と legacy `tasks/lessons.md` のみを `tasks/` skip から allowlist する。`tasks/todo.md` / `tasks/spec-*/` は引き続き skip する。（Memory 正本化 Amendment）（置き換え、2026-12-25 に明記：覚えたことの正本は、リポジトリの中の `tasks/memory.md` ではなく、端末の `~/.gwt/projects/<repo-hash>/work-notes/memory.md` に移った。ブランチによらず、そのリポジトリのすべての worktree で共有する。後継は FR-033〜FR-035。削除せず明記して残す）
- **FR-025**: Managed hook は reminder-only で memory 更新判断を促す。UserPromptSubmit では agent-facing context、Stop では user-facing system message に memory reminder を含める。自動追記と Stop-block は導入しない。writer helper については FR-027 以降で扱う。（Memory 正本化 Amendment）
- **FR-026**: AGENTS.md と managed skills は `tasks/memory.md` を canonical として案内し、legacy lessons 名は互換導線として明記する。（Memory 正本化 Amendment）（置き換え、2026-12-25 に明記：覚えたことの正本は、リポジトリの中の `tasks/memory.md` ではなく、端末の `~/.gwt/projects/<repo-hash>/work-notes/memory.md` に移った。ブランチによらず、そのリポジトリのすべての worktree で共有する。後継は FR-033〜FR-035。削除せず明記して残す）
- **FR-027**: Add `gwtd memory add` as the canonical CLI writer for reusable project memory. It appends one H2 entry to `<repo>/tasks/memory.md` using the typed memory shape `Type`, `Context`, `Learning`, and `Future Action`.（memory writer Amendment）（置き換え、2026-12-25 に明記：覚えたことの正本は、リポジトリの中の `tasks/memory.md` ではなく、端末の `~/.gwt/projects/<repo-hash>/work-notes/memory.md` に移った。ブランチによらず、そのリポジトリのすべての worktree で共有する。後継は FR-033〜FR-035。削除せず明記して残す）
- **FR-028**: Add `gwtd lessons add` as a legacy alias that writes the same canonical `tasks/memory.md` entry. It must not append new content to the migration stub when `tasks/memory.md` exists.（memory writer Amendment）（置き換え、2026-12-25 に明記：覚えたことの正本は、リポジトリの中の `tasks/memory.md` ではなく、端末の `~/.gwt/projects/<repo-hash>/work-notes/memory.md` に移った。ブランチによらず、そのリポジトリのすべての worktree で共有する。後継は FR-033〜FR-035。削除せず明記して残す）
- **FR-029**: `gwtd memory add` accepts `--title`, `--context`, `--learning`, and `--future-action` as required flags, `--type` as an optional memory type defaulting to `lesson`, and `--date YYYY-MM-DD` as an optional deterministic date override. Without `--date`, it uses the local current date.（memory writer Amendment）
- **FR-030**: If `tasks/memory.md` does not exist, the command creates `tasks/` and initializes `tasks/memory.md` with the canonical header before appending the first entry.（memory writer Amendment）（置き換え、2026-12-25 に明記：覚えたことの正本は、リポジトリの中の `tasks/memory.md` ではなく、端末の `~/.gwt/projects/<repo-hash>/work-notes/memory.md` に移った。ブランチによらず、そのリポジトリのすべての worktree で共有する。後継は FR-033〜FR-035。削除せず明記して残す）
- **FR-031**: Empty required values are rejected before writing, and the command exits non-zero with a usage/invalid-value error.（memory writer Amendment）
- **FR-032**: Hook reminders and managed skills prefer the writer command (`gwtd memory add ...`) over direct markdown editing, while still allowing manual edits for unusual cases.（memory writer Amendment）

### 覚えたことの置き場（2026-12-25 追加）

- **FR-033**: 覚えたことの正本は、端末の `~/.gwt/projects/<repo-hash>/work-notes/memory.md` とする。worktree の中には書かず、Git で追跡しない。同じリポジトリのすべての worktree が同じファイルを使う。（現行の実装の動作。`crates/gwt-core/src/paths.rs`）
- **FR-034**: 読むときは FR-033 のファイルを使い、無い場合に限って、旧い置き場の `<repo>/.gwt/work/memory.md` を読む。書くときは、常に FR-033 のファイルへ書く。（同上）
- **FR-035**: チームで共有する決まりや結論の正本は、このファイルではなく、GitHub の Issue とリポジトリの仕様ファイルとする。（同上。「覚えたこと」を残すことは、オーナー発言 2026-12-24「覚えたことはあっても良いかも。」による）

### 画面で見て、直して、忘れさせる（2026-12-26 追加）

- **FR-036**: プロジェクトの設定に「Project memory」を置き、覚えたことを新しい順に出す。1 件ごとに、題、分かったこと、残したタスクの番号と日付を出し、起きた時の様子と次にすることは「More」で開く。決まった欄を持たない古い記録は、本文をそのまま出す。初めは 20 件を出し、続きは押した時に読む。
- **FR-037**: 一覧は、プロジェクトの設定を開いた時、つなぎ直した時、人が操作した時だけ読む。定期には読まない。21 件以上ある時は、書いた言葉をすべて含むものに絞れる。絞り込みと件数は、出していない分も含めて全件から求める。
- **FR-038**: 人は、題と各欄の言葉を直せる。変えた言葉のほかは、ファイルの中身を変えない。題が空になる直し、本文がすべて空になる直し、1 件が 2 件に分かれる直しは断り、書いた言葉を残して理由を出す。
- **FR-039**: 人が「Forget」を押した 1 件だけを、ファイルから外す。gwt と担当は、記録を自分から外さない。外した所には、その画面を開いている間「Undo」を残し、押すと元の場所へ元のまま戻す。
- **FR-040**: `memory.add` は、書いた担当のタスクが分かる時、`Task: #番号` の行を足す。分からない時は足さない。前からある記録には足さない。
- **FR-041**: 直しと忘れるは、FR-033 のロックを持ったまま、読んでから書き終える。押した後に担当がその記録を変えていた時は、何も変えずに断り、今の一覧を出す。読めないファイルには書かない。リポジトリの中の旧い置き場のファイルは変えない。
- **FR-042**: 検索の画面で、記憶の結果を開くと、プロジェクトの設定の「Project memory」で、その題の記録を出す。人が PM に伝えた決まりは、記憶とは別のものなので、ここでは開かない。

## 受け入れ基準

- **AC-001**: v1 シナリオ 1（default search に lessons が混ざる）の期待結果を満たす。（一部置き換え、2026-12-27 に明記：結果の配列の名前は `lessonResults` でなく `memoryResults` である。既定の検索に、覚えたことが混ざることは有効。FR-022）
- **AC-002**: v1 シナリオ 2（--lessons で絞り込み）の期待結果を満たす。（一部置き換え、2026-12-27 に明記：絞り込みの正式な名前は `--lessons` でなく `memory` で、結果の配列は `memoryResults` である。その範囲の結果だけが返ることは有効。FR-022）
- **AC-003**: v1 シナリオ 3（専用 skill / command）の期待結果を満たす。（廃止、2026-12-27 に明記：覚えたことだけを探す専用のスキルと命令は無い。検索のスキルは `gwt-search` 1 つで、範囲に `memory` を選ぶ。FR-022、#4741）
- **AC-004**: v1 シナリオ 4（pinpoint watcher で live update）の期待結果を満たす。（一部置き換え、2026-12-27 に明記：見張るファイルは `tasks/lessons.md` ではない。覚えたことの正本は、端末の `~/.gwt/projects/<repo-hash>/work-notes/memory.md` である。書いた後に自動で索引に入ることと、`tasks/todo.md` などを拾わないことは有効。FR-024・FR-033）
- **AC-005**: v1 シナリオ 5（repo-scoped rebuild）の期待結果を満たす。（一部置き換え、2026-12-27 に明記：範囲の名前と置き場の名前は `lessons` でなく `memory` である。リポジトリごとに 1 つの索引を持ち、作り直しと状態の表示ができることは有効。FR-022・FR-023）
- **AC-006**: v1 シナリオ 6（auto-build on first search）の期待結果を満たす。（一部置き換え、2026-12-27 に明記：範囲の名前は `lessons` でなく `memory` である。索引が無い時は、作り直しを裏に頼んで最大 30 秒待つ。初めての検索でも索引が作られることは有効。FR-022、specs/search/semantic-search-infrastructure.md FR-388・FR-445）
- **AC-007**: v1 シナリオ 7（隣接 skill 文言整合性）の期待結果を満たす。
- **AC-008**: v1 シナリオ 8（書き込み経路不変）の期待結果を満たす。※ FR-027 の導入後は memory writer Amendment のシナリオ群が現行の書き込み経路を定める。（廃止、2026-12-27 に明記：書き込みは、手での編集ではなく `memory.add` を優先する。覚えたことの正本は、端末の `~/.gwt/projects/<repo-hash>/work-notes/memory.md` である。FR-027・FR-032・FR-033）
- **AC-009**: `cargo test -p gwt-core --all-features -- index::paths` で `Scope::Lessons` の path 解決と `requires_worktree()` のテストが GREEN（原典 成功基準）。
- **AC-010**: `cargo test -p gwt-core --all-features -- index::watcher` で `tasks/lessons.md` が許可され `tasks/todo.md` / `tasks/spec-*/` が引き続き skip されることを assert するテストが GREEN（原典 成功基準）。（一部置き換え、2026-12-27 に明記：`tasks/lessons.md` を例外として通す部分は廃止。覚えたことの正本は、端末の `~/.gwt/projects/<repo-hash>/work-notes/memory.md` である。`tasks/todo.md` と `tasks/spec-*/` を拾わないことは有効。FR-024・FR-033）
- **AC-011**: `cargo test -p gwt --all-features` で `IndexScope::Lessons` の parse / rebuild action / render が新スコープを含むテストが GREEN（原典 成功基準）。（一部置き換え、2026-12-27 に明記：範囲の名前は `Lessons` でなく `Memory`（`memory`）である。読み取り、作り直し、表示を試験で固定することは有効。FR-022）
- **AC-012**: `python -m pytest crates/gwt-core/runtime/tests/test_repo_layout.py crates/gwt-core/runtime/tests/test_auto_build_fallback.py` が lessons cases 追加後も GREEN（原典 成功基準）。
- **AC-013**: `cargo clippy --all-targets --all-features -- -D warnings` および `cargo fmt -- --check` が成功（原典 成功基準）。
- **AC-014**: `gwtd index rebuild --scope lessons` 実行後、`gwtd index status` で `lessons: healthy=true document_count>=200 repair_required=false` が表示される（原典 成功基準）。（一部置き換え、2026-12-27 に明記：範囲の名前は `lessons` でなく `memory` である。覚えたことの正本は、端末の `~/.gwt/projects/<repo-hash>/work-notes/memory.md` である。件数は、そのファイルの中身による。作り直した後に状態が healthy になることは有効。FR-022・FR-033）
- **AC-015**: `gwt-search --lessons "spec section マーカー"` で 2026-05-20 の lesson（`gwtd issue spec create -f` 罠）が `lessonResults` の上位 5 件以内に出る（原典 成功基準）。
- **AC-016**: `gwt-search "section マーカー"` 無印実行で `specResults` / `issueResults` / `results` / `lessonResults` の 4 配列がすべて含まれる JSON が返る（原典 成功基準）。（一部置き換え、2026-12-27 に明記：結果の配列の名前は `lessonResults` でなく `memoryResults` である。範囲を選ばない検索で、覚えたことの配列も返ることは有効。FR-022）
- **AC-017**: `grep -rn "TUI" .claude/skills/gwt-{search,lessons-search,issue-search,project-search,spec-search}/SKILL.md` が exit 1 / マッチ 0 件で返る（"TUI" 表記が 5 skill から消えている）（原典 成功基準）。
- **AC-018**: gwt GUI app を起動した状態で `tasks/lessons.md` に新 section を append → 数秒以内に新 section が `gwt-search --lessons` の結果先頭付近に表れる（live watcher 検証）（原典 成功基準）。（一部置き換え、2026-12-27 に明記：見張るファイルと絞り込みの名前は変わった。覚えたことの正本は、端末の `~/.gwt/projects/<repo-hash>/work-notes/memory.md` である。絞り込みは `memory` である。書いた後に自動で検索に出ることは有効。FR-022・FR-033）
- **AC-019**: 5661 行 / 234 sections の cold start full rebuild 時間が `index-specs` と同程度（具体的には ≤ 60 秒、参考: 既存 spec index の典型実測）（原典 成功基準）。
- **AC-020**: Memory 正本化 Amendment シナリオ 1（`tasks/memory.md` が index され `memoryResults` が返る）を満たす。（一部置き換え、2026-12-27 に明記：索引の元は `tasks/memory.md` ではない。覚えたことの正本は、端末の `~/.gwt/projects/<repo-hash>/work-notes/memory.md` である。`memoryResults` が返ることは有効。FR-033・FR-034）
- **AC-021**: Memory 正本化 Amendment シナリオ 2（legacy lessons への fallback）を満たす。（廃止、2026-12-27 に明記：検索は `tasks/lessons.md` を読まない。端末の正本が無い時に限って、旧い置き場の `<repo>/.gwt/work/memory.md` を読む。FR-034）
- **AC-022**: Memory 正本化 Amendment シナリオ 3（stub の重複 index なし）を満たす。（廃止、2026-12-27 に明記：リポジトリの中の 2 つのファイルを読み分けることは無くなった。覚えたことの正本は、端末の `~/.gwt/projects/<repo-hash>/work-notes/memory.md` である。検索は 1 つのファイルだけを読むので、重なりは起きない。FR-021・FR-033・FR-034）
- **AC-023**: Memory 正本化 Amendment シナリオ 4（`--lessons` / `gwt-lessons-search` の alias 継続動作）を満たす。
- **AC-024**: Memory 正本化 Amendment シナリオ 5（UserPromptSubmit reminder の条件付き書き込み案内）を満たす。
- **AC-025**: Memory 正本化 Amendment シナリオ 6（Stop は non-blocking reminder のみで `StopBlock` を返さない）を満たす。
- **AC-026**: memory writer Amendment シナリオ 1（`gwtd memory add` で typed H2 entry が 1 件増え更新パスが表示される）を満たす。
- **AC-027**: memory writer Amendment シナリオ 2（`gwtd lessons add` が `tasks/memory.md` を作成し legacy へ append しない）を満たす。
- **AC-028**: memory writer Amendment シナリオ 3（必須 field の空・欠落でファイル無変更 + parse/validation error）を満たす。
- **AC-029**: memory writer Amendment シナリオ 4（hook reminder が `gwtd memory add` を優先経路として名指しする）を満たす。
- **AC-030**: 決まった欄を持つ記録と、古い自由な形の記録が、同じ一覧に新しい順で並ぶ。タスクの番号を押すと、そのタスクが開く。（検証方法：`cargo test -p gwt-core project_memory`、frontend のテスト）
- **AC-031**: 1 つの欄だけを直すと、ほかの行はバイト単位で変わらない。空の題、空の本文、`## ` で始まる行を含む直しは断られ、書いた言葉が画面に残る。（検証方法：同上）
- **AC-032**: 忘れさせた記録だけがファイルから消え、「Undo」で元のファイルと同じ中身に戻る。同じ中身の記録が 2 件ある時は、1 件だけが消える。（検証方法：同上）
- **AC-033**: 開いた後に変わった記録を直す、忘れさせると、何も変わらず、理由と今の一覧が出る。読めないファイルは、そのまま残る。（検証方法：`cargo test -p gwt project_memory`）
- **AC-034**: 21 件以上ある時に、絞り込みと続きの読み込みが、全件に対して働く。（検証方法：frontend のテストとブラウザのテスト）
- **AC-035**: 1440px と 390px の幅で、明暗とも、一覧、直す、忘れる、元に戻すがキーボードだけでもでき、横にあふれない。（検証方法：ブラウザのテスト）

## 非機能要件

なし（原典に非機能要件の節はない）。

## 依存仕様

- セマンティック検索基盤（`semantic-search-infrastructure`、#1939）：ChromaDB / multilingual-e5 / watcher / runtime contract の canonical SPEC。本仕様はその上に Lessons（→ Memory）スコープを追加する。2026-05-21 Amendment（Index Path Policy Allowlist）は、SPEC-1939 Phase 16 が owner の共有 Index path policy に `tasks/memory.md` を canonical allowlist entry として加え、`tasks/lessons.md` を互換 entry として残すものである（親 `tasks/` ディレクトリは project file search と watcher batching では引き続き deny、`tasks/todo.md` と `tasks/spec-*` は除外継続）。
- スキルシステムとフック（`skill-system-and-hooks`、#1935）：skill / command の registry と materialize 配信、managed hook reminder の基盤。
- SPEC 登録スキル（`spec-registration-skill`、#2784）：関連 SPEC。発見性改善の方向性を共有する。

## 変更履歴

- v3 r1（2026-12-26、#7007、全体のモックの反映）：意味変更。覚えたことを、人が画面で見て、直して、忘れさせられるようにした（FR-036〜FR-042、AC-030〜AC-035）。対象外としていた画面の一覧と直しを、対象に入れた。
- v1（2026-12-04、#8148）：Issue #2805 から転記。シナリオ群と成功基準へ AC 番号を付番した。v1 の書き込み helper 禁止（FR-017）が同日の Amendment で置き換えられた経緯と、正本の lessons.md → memory.md 移行を差異注記に記録した。
- v2 r1（2026-12-25、#8149）：意味変更。覚えたことの置き場を、現行の実装に合わせて `~/.gwt/projects/<repo-hash>/work-notes/memory.md` に改めた（FR-033〜FR-035 を追加し、FR-019・FR-021・FR-024・FR-026〜FR-028・FR-030 に置き換えを明記）。
- v3 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 15 件に、置き換えの印を付けた（AC-001、AC-002、AC-003、AC-004、AC-005、AC-006、AC-008、AC-010、AC-011、AC-014、AC-016、AC-018、AC-020、AC-021、AC-022）。元の文面は変えていない。
