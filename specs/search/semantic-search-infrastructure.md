---
id: semantic-search-infrastructure
title: セマンティック検索基盤 — ChromaDB・e5 埋込・index lifecycle・resource governance
area: search
version: 2
revision: 1
status: current
depends_on: []
issues:
  - 1939
supersedes_issues:
  - 1939
  - 1927
  - 1928
---

# セマンティック検索基盤 — ChromaDB・e5 埋込・index lifecycle・resource governance

> 転記注記：出典は Issue #1939 のコメントに再投稿された SPEC 本体（2026-11-12 再投稿、コメント issuecomment-6812990179 / 6812990435 / 6812990618 / 6812990868。本文の節索引と一致することを確認済みで、これを登録済み現行版とする）。原典は本体（US-1〜US-6、FR-001〜、SC-001〜、NFR-001〜）に Phase 35〜71 の性能 Amendment 群と Issue 別 Addendum 群が積み重なった形である。機能要件は原典 ID（FR-001〜FR-426 と FR-6956。原典自体の欠番は FR-290〜FR-364）を保持し原典の出現順に転記した。成功基準と AS-19.1〜AS-19.3（SC-001〜SC-067 と AS-* 3件）は AC-001〜AC-070 へ通しで対応づけ、各行に原典 ID を併記した。Phase 71 の受け入れシナリオ AS-20〜AS-33 は原典 ID のまま受け入れ基準節（AC-062 の次）に置いた。Issue #4840 Addendum の AC-9 revised contract（原典 AC-9' / AC-9''）は、本仕様の AC 番号と紛れないよう AC-4840-9' / AC-4840-9'' として受け入れ基準節の末尾に置いた。Phase 69 の FR-371〜FR-378 は、原典が「当時の設計・未実装履歴として残す。競合する場合は Phase 70 を優先する」と注記しているため、その注記を各行に添えて転記した。非機能要件は原典に同番号の重複（NFR-011 / NFR-012 が Phase 70 系と別層で再出）があるため出現順に NF-001〜NF-017 へ対応づけ、原典の見出し名を併記した。末尾の Issue 別 Addendum（#3815、#4205、#4298、#4681、#4698、#4861、#4840、#5611、#6728、#6956、#6979）は、受け入れ基準が各 owner Issue 側にある契約文として「設計」節に要約転記した（FR-6956 は機能要件節に原典 ID で転記）。配送証跡の記録は要件ではないため転記対象外とし、状態注記に要約した。
>
> 検証済みの照合（2026-07-28 amendment request、コメント c9）：当該 amendment request の実体は 2026-11-12 再投稿版に取り込み済みであることを確認した。FR-399 / FR-400、NFR-011（Failure latency）、SC-053 / SC-054 が存在し、要求された Rust fast-fail 要件は FR-406 と AS-19.2 でカバーされる（healthy-store の query failure は typed non-retryable SEARCH_FAILED で、repair を開始しない。FR-400 は scope query exception 時の health 再確認）。
>
> 状態注記：本 Issue は 2026-06-20 に done で close され、2026-09-21 の PM 裁定で残件を #4527 へ分離して close された。2026-08-07 baseline 時点の残件は T-IDX-398（real E5 performance hard gate）と T-IDX-399（soak）の検証2件のみで、これらは #4527 側の計測・診断残件である。#6979 は owner Issue として OPEN のままで AC-2 / AC-3 は未測定（2026-11-12 時点の記録）。

## 目的と対象範囲

gwt のセマンティック検索基盤（ChromaDB と multilingual-e5 埋め込みによる SPEC・Issue・プロジェクトファイル・Board・Discussion の横断検索）の runtime contract、index lifecycle、自己修復と公開診断、host-wide な resource governance、atomic generation 公開、repair admission、性能 budget を定める。本仕様は #1927 の Search runtime 部分と #1928 の Phase 8 index lifecycle を統合した SEARCH ドメイン SPEC である。

## 対象外

- Knowledge Bridge / Index Window の consumer UX と project open responsiveness（SPEC #3170 が owner。本仕様は index runtime、resource governance、generation、repair admission、diagnostics を所有）。
- 埋め込みモデル自体の選定変更（#3815 Addendum の範囲外事項として明記）。
- tracked legacy index の推測による自動削除（#2790 の互換条件を満たす場合だけ扱う）。

## 用語

- **repo-hash**：`~/.gwt/index/<repo-hash>/` のスコープを決めるリポジトリ識別子。
- **generation**：原子的公開の単位となる index の版。active pointer で切り替える。
- **heavy lease / coordinator**：host 全体で重い index 処理を直列化する調停機構。
- **repair admission**：破損・陳腐化した index の修復を開始してよいかの判定経路。

## 振る舞い

- US-1: 検索ランタイムコントラクトの回復（P1、実装済み）。runner と venv の自己修復。
- US-2: インデックスライフサイクル（P0、実装済み、follow-up あり）。
- US-3: インデックス自己修復と公開診断（P0）。runner self-heal / status fields / audit logs まで完了（T-IDX-073..088）。
- US-4: インデックス内容品質の回復（P1）。payload quality + manifest count check 完了（T-IDX-084..088）。
- US-5: Index Health UX サーフェス（P1、実装済み。検証 follow-up は T-IDX-109..112）。
- US-6: Dedicated Index Search Window と Board Semantic Search（P0）。

### Current Baseline の層構造（原典の優先順位）

- **2026-08-14 Current Baseline（normative）**：Phase 71 の canonical repo base、worktree overlay、repo-scoped embedding CAS、atomic worktree view、host-wide refresh broker を Phase 70〜70d の上に追加する。Files / FilesDocs の検索意味論、legacy per-worktree index の可用性、Phase 70 の host-wide heavy owner・typed degradation・atomic generation 契約は維持する。Primary Execution Owner は Issue #3772（#3553 fresh successor）、本仕様は bundled-required design owner、Issue #3264 は reference-only predecessor、SPEC #3170 は consumer responsiveness の reference / handoff owner。production watcher 常駐という #3553 の原因仮説は current source では確認できず、実際の重複負荷源は worktree ごとの bootstrap、missing/corrupt repair、manual rebuild、search auto-build と source-change retry であり、Phase 71 はこれらの refresh admission を一本化する。
- **2026-08-07 Current Baseline（normative）**：Phase 70〜70d の host-wide coordinator、single search-multi、atomic generation、bounded cleanup、real-E5 batch correction、non-blocking consumer support が current architecture である。Phase 69 の T-IDX-370..380 と検証 checklist は Phase 70 により明示的に superseded された historical plan であり、未チェックでも active backlog に含めない。下位「状態」節の Phase 15 実装中や旧 follow-up 表記よりこの baseline を優先する。

## 機能要件

以下は原典の出現順の転記である（本体、Performance Amendment 群、Phase 35〜71、Issue 別 Addendum の順）。

- **FR-001**: gwt-search ランタイムアセットがリポジトリで追跡され、`~/.gwt/runtime/` にコピーされる。
- **FR-002**: ファイル検索の正規アクション名は `index-files` および `search-files` であり、`index` および `search` はエイリアスとして残す。
- **FR-003**: `index-issues` は `--project-root` と `--db-path` の両方を必須とする。
- **FR-004**: 検索スキルのドキュメントとコマンド例で正規のファイル検索アクション名を使用する。
- **FR-005**: 検索ランタイムの修復は、Python または依存関係のセットアップが失敗したときに警告のみのデグラデーションを使用する。
- **FR-006**: ブートストラップは Python 候補を実行してサポートされるランタイムであるか確認する。
- **FR-007**: ブートストラップは動作する Python 3.10+ Store/ランチャーエントリポイントを受け入れる。
- **FR-008**: 失敗ガイダンスは候補がまったく存在しない場合のみインストールを案内する。
- **FR-009**: バージョン付き `python3.x` 実行ファイルを発見する。
- **FR-010**: 起動時通知は安定したプロジェクトインデックスランタイム分類を使用する。
- **FR-011**: `gwt-project-search` が正規スタンドアロンスキル名である。
- **FR-012**: `gwt-file-search` は公開アセットとして配布されない。
- **FR-013**: `index-files` はコードコレクションとドキュメントコレクションに分割する。
- **FR-014**: コード中心のファイルコレクションは埋め込みスキルアセット等を除外する。
- **FR-015**: ワークスペース初期化は `~/.gwt/runtime/chroma_index_runner.py` を作成または修復する。
- **FR-016**: ワークスペース初期化は管理対象 venv を作成または修復する。
- **FR-017**: 既存リポジトリ起動時にも同じランタイム修復経路を実行する。
- **FR-018**: ランタイムブートストラップの失敗は警告通知へ格下げされる。
- **FR-019**: ブートストラップ失敗時の警告通知には安定した区分とユーザー向け詳細を含める。
- **FR-020**: すべてのベクトルインデックスデータは `~/.gwt/index/<repo-hash>/` 配下に集約される。
- **FR-021**: `repo-hash` は正規化済み origin URL の SHA256[:16] として計算される。
- **FR-022**: Issue インデックスは `~/.gwt/index/<repo-hash>/issues/` に格納され、Worktree から独立する。
- **FR-023**: SPEC index は `~/.gwt/index/<repo-hash>/specs/` に格納され、File index は `~/.gwt/index/<repo-hash>/worktrees/<wt-hash>/{files,files-docs}/` に格納される。
- **FR-024**: `notify` ウォッチャーが 2 秒デバウンス・100 パスバッチで増分再エンベディングをトリガーする。
- **FR-025**: Worktree bootstrap helper は watcher 開始と整合性チェックの起点になる。
- **FR-026**: `search-*` アクションは missing index に対する自動ビルドフォールバックと NDJSON 進捗出力を持つ。
- **FR-027**: `.lock` センチネルファイルによる排他/共有ロック保護を行う。
- **FR-028**: `intfloat/multilingual-e5-base` 埋め込みモデルと `passage:` / `query:` プレフィックスを使用する。
- **FR-029**: bootstrap/reconcile は孤立 Worktree インデックスディレクトリを削除する。
- **FR-030**: レガシー `$WORKTREE/.gwt/index/` は自動削除される。
- **FR-031**: `GWT_REPO_HASH` および `GWT_WORKTREE_HASH` 環境変数をエクスポートする。
- **FR-032**: 自動インデックスは常に有効であり、オプトアウト設定は提供しない。
- **FR-033**: `index-specs` は `~/.gwt/cache/issues/<repo-hash>/` の `gwt-spec` Issue cache のみを入力とし、repo-scoped な SPEC index を更新する。
- **FR-034**: `search-specs` は cache ベースの manifest diff を適用してから検索し、`worktree-hash` を必須としない。
- **FR-035**: health 判定は sqlite の存在だけでなく、scope ごとの必須コレクション、document count、manifest、有効な layout を検証する。
- **FR-036**: `search-files` / `search-files-docs` / `search-specs` は unhealthy scope を検出した場合、`--no-auto-build` が無い限り検索前に修復する。
- **FR-037**: `--no-auto-build` 指定時に scope が missing または unhealthy であれば、rebuild を行わず明示的エラーを返す。
- **FR-038**: `status` は各 scope について `exists`、`healthy`、`repair_required`、`document_count`、`reason`、`legacy_residue_detected`、`last_repair_at` を返す。
- **FR-039**: `files` と `files-docs` は独立に health 判定され、片方だけ欠落していても partial failure として扱える。
- **FR-040**: non-TUI の bootstrap 経路（desktop app startup、CLI bootstrap、agent worktree prepare）は同一の reconcile/self-heal helper を再利用する。
- **FR-041**: `files` payload は `path`、抽出説明、bounded な本文を含む richer document 形式に更新する。
- **FR-042**: `files-docs` payload は heading と本文断片を含み、docs relevance を改善する。
- **FR-043**: owner artifact から stale TUI crate 前提を除去し、GUI / CLI / agent surfaces に置換する。
- **FR-044**: 主要診断はログ専用ではなく公開 `status` 契約でも取得できる。
- **FR-045**: `gwt index status` / `gwt index rebuild` は、detached CLI でも flush される同期 JSONL audit event を `~/.gwt/projects/<repo-hash>/logs/gwt.log.YYYY-MM-DD` へ書き、runner stderr の NDJSON progress と scope health metadata を同じログファイルに統合する。
- **FR-046**: SPEC health は chunking による `document_count >= manifest_count` を許容しつつ、`document_count < manifest_count` を `count_mismatch` の unhealthy scope として報告する。
- **FR-047**: GUI ブートストラップは status 取得で `repair_required` を検出した直後に、unhealthy と判定された全 scope (issues/specs/files/files-docs) についてバックグラウンド自動 rebuild を起動する。FR-032 と整合してオプトアウト設定は提供しない。
- **FR-048**: 上部 badge と `ProjectIndexStatusState` は `ready` / `repairing` / `repair_required` / `error` / `checking` / `skipped` を表現する。`repairing` は黄系 + spinner、`error` は赤系（自動 rebuild 失敗）、`repair_required` は赤系（自動 rebuild 未起動 / 手動待ち）として区別する。
- **FR-049**: Settings ウィンドウに `Index` タブを追加し、`scope × worktree` のヘルステーブル、各セルの `last_repair_at` / `document_count` / `reason`、scope 単位 (`Rebuild scope`) と worktree 単位 (`Rebuild worktree`) の Rebuild ボタンを提供する。テーブルは status WebSocket イベント受信時にリアルタイム更新する。
- **FR-050**: worktree タブには対応 worktree の `files` / `files-docs` 集約ヘルスを反映する dot indicator を追加する。`issues` / `specs` は repo 共有のため worktree タブには反映しない。Superseded by SPEC-2013 FR-014/SC-008 for the project-tab dot surface: Index health is now owned by the dedicated Index window Health surface, and the project-tab dot reflects running Agent activity only.
- **FR-051**: 上部 badge は scope 集約状態だけを表示し、click で Settings の `Index` タブを直接開く。バッジ文言には scope 名・worktree 名を含めない。
- **FR-052**: 自動 rebuild は `(project_root, scope, worktree_hash)` 単位の in-flight 集合（`ProjectIndexBootstrapService` を拡張）で重複起動を抑制し、scope ごとに逐次起動して `.lock` 競合と I/O ピークを避ける。
- **FR-053**: status payload は `state` を `ready|repairing|repair_required|error|checking|skipped` enum で公開し、`repairing` 中は `repair_started_at` と進捗 (`scopes_done` / `scopes_total`) を含める。
- **FR-054**: `board` は repo-scoped index scope として `~/.gwt/index/<repo-hash>/board/` に格納され、`index-board` / `search-board` / `gwt index rebuild --scope board` / `status.board` を公開する。
- **FR-055**: Board index は `~/.gwt/projects/<repo-hash>/coordination/events.manifest.json` と segmented event history を入力とし、legacy `$PROJECT/.gwt/coordination` を fallback として読む。
- **FR-056**: Board search results は entry id、kind、author、title_summary、body preview、audience、topics、owners、distance を返し、GUI 側で Board audience scope に合わせて visibility filter を適用する。
- **FR-057**: GUI は `WindowPreset::Index` / `WindowSurface::Index` を持ち、Canvas/Add Window と command palette から dedicated Index window を開ける。
- **FR-058**: Settings ウィンドウから Index tab/panel を撤去し、`settings:open target=index` は dedicated Index window へ route する。
- **FR-059**: Index window は Search と Health の 2 tab を持ち、Search では scope toggles、Files/Docs worktree select、result list、preview detail、Open action を提供する。
- **FR-060**: `search_project_index` WebSocket request は query、request_id、scope list、optional worktree hash を受け、`project_index_search_results` または `project_index_search_error` を client-scoped に返す。
- **FR-061**: Index window Health tab は既存 health/rebuild table renderer を再利用し、Board を repo-shared row として表示する。
- **FR-074**: Startup bootstrap checks the GitHub Issue cache TTL before Issue index TTL. When the Issue cache is stale, bootstrap refreshes the cache from GitHub in the background and must not block the initial GUI startup.
- **FR-075**: The `issues` index metadata records a source cache fingerprint, source document count, and source cache refresh timestamp derived from the fields the Issue index actually embeds and exposes: number, title, body, state, and labels.
- **FR-076**: `status` and `search-issues` compare the current source cache fingerprint with the persisted `issues` index metadata. If they differ, `issues` is reported as `repair_required=true` with reason `source_cache_changed`, and the existing auto-build/rebuild path refreshes the index from cache.
- **FR-077**: Explicit Issue refresh/update actions (`gwtd issue view --refresh`, `gwtd issue comments --refresh`, `gwtd issue comment`, GUI manual refresh, and SPEC/Issue cache edits that refresh a snapshot) update the Issue search index immediately after the cache write when the source fingerprint changed.
- **FR-078**: Search/open hot paths must not invoke remote GitHub commands. They may read local cache fingerprints and local index metadata, then use existing local auto-build behavior when the source cache changed.
- **FR-079**: Startup remote refresh failures are fail-open. The application keeps using the existing cache/index, records a structured warning, and surfaces stale health through existing status diagnostics without blocking startup.
- **FR-062**: Define a shared Index path policy artifact that is consumed by both Rust and the Python runner. The policy owns built-in deny prefixes, allowlisted durable knowledge files, binary extensions, skipped file extensions, and the maximum file size used by file indexing.
- **FR-063**: Project-local ignore aggregation includes root `.gitignore`, nested `.gitignore` files, and `$GIT_DIR/info/exclude` resolved through `git rev-parse --git-path info/exclude`. Global user ignore files such as `core.excludesFile` are not part of the semantic index policy.
- **FR-064**: The filesystem watcher, read-only file tree/content path filtering, and runner file collection apply the same allowlist-before-deny-before-project-ignore ordering.
- **FR-065**: `tasks/lessons.md` and `tasks/memory.md` are durable knowledge allowlist entries even though `tasks/` remains denied by default. Other task artifacts such as `tasks/todo.md` and `tasks/spec-*` remain excluded.
- **FR-066**: The built-in deny list includes gwt-generated surfaces and common dependency/build/cache directories so generated artifacts do not trigger watcher batches or dominate semantic file search when the target project forgot to list them in `.gitignore`.
- **FR-067**: `search_project_index` accepts `match_mode` with values `semantic` and `all_terms`; missing values behave as `semantic` for compatibility.
- **FR-068**: `all_terms` parses whitespace-separated terms and quoted phrases as required lexical conditions. Japanese queries without spaces are treated as one term in v1.
- **FR-069**: Runner search actions accept the same match mode for all Index Search scopes: `issues`, `specs`, `memory`, `discussions`, `board`, `files`, and `files-docs`.
- **FR-070**: `all_terms` keeps strict results separate from semantic suggestions. Strict results satisfy every required term/phrase; suggestions do not claim strict matching.
- **FR-071**: Search results may expose `match_mode`, `matched_terms`, and `missing_terms` so GUI and agents can explain why a result was retained.
- **FR-072**: The Index window exposes a `Semantic` / `All terms` segmented control near the search field and includes concise matched-term evidence in result rows/details.
- **FR-073**: Generated `gwt-search` skill guidance documents when agents should use `all_terms` for high-precision multi-term lookup.
- **FR-080**: Startup and `FrontendReady` reconnect status checks must probe only the current worktree plus repo-shared scopes. They must never fall back to all active worktrees when the current worktree cannot be resolved.
- **FR-081**: Full all-worktree status is allowed only for an explicit Index Health request. It must be single-flight per project, reuse a short TTL cache, and skip sending `ProjectIndexStatus` when the serialized status payload is unchanged from the last emitted status for that project.
- **FR-082**: All-worktree status probing must have a bounded batch budget so a repository with many active worktrees does not monopolize CPU/I/O. When the table cannot be completed in one budget window, gwt reports a partial status with clear coverage metadata and schedules no immediate unbounded retry.
- **FR-083**: `ProjectIndexStatus` logs must summarize full-refresh work at the project level. Per-worktree status runner completion logs are debug-only unless the scope is unhealthy or the runner failed.
- **FR-084**: WebSocket receive dispatcher は、`workspace_state` / `active_work_projection` / `window_list` / `project_index_status` / `launch_wizard_state` などの idempotent state event を、無制限の streamed event backlog の末尾まで starvation させない。
- **FR-085**: `terminal_output` などの streamed event は相対順序と multiplicity を保持する。短い stream burst では既存通り streamed event が state event より先に flush され、端末入力エコーの体感遅延を増やさない。
- **FR-086**: Dispatcher は default で bounded streamed chunk を持ち、chunk 超過時は最新 idempotent state を挿入してから残りの streamed event を続ける。per-frame budget による defer は維持する。
- **FR-087**: Unit tests は、数百件規模の streamed backlog でも `workspace_state` が bounded index 以内に配送されること、streamed event の相対順序が崩れないこと、短い stream の既存優先挙動が維持されることを証明する。
- **FR-088**: Successful `POST /internal/hook-live` responses with status `204` are treated as high-frequency internal control traffic. They must not be emitted as production INFO `gwt_access` records.
- **FR-089**: Successful hook-live records must not consume slots in the in-memory access log ring, so a burst of internal hook forwarding cannot evict operator-relevant browser/LAN access entries.
- **FR-090**: Non-successful hook-live responses, including unauthorized or malformed requests, remain visible through the access log path so failed or suspicious access remains diagnosable.
- **FR-091**: Public browser assets, WebSocket upgrades, attachment upload requests, OAuth callbacks, and other non-hook-live access records keep the existing access log behavior.
- **FR-092**: `RuntimeHookEventKind::RuntimeState` は browser 向け `BackendEvent::RuntimeHookEvent` として broadcast しない。mapped Agent window の状態更新は既存の `WindowState` / `TerminalStatus` によって維持する。
- **FR-093**: `RuntimeHookEventKind::CoordinationEvent` は Board refresh の frontend trigger として引き続き browser へ broadcast する。
- **FR-094**: hook daemon publish path、active window lookup、auto-close、status recompute、failed/unknown hook observability は既存の domain behavior を変えない。
- **FR-095**: 大量の `RuntimeState` hook burst では browser-delivered `runtime_hook_event` が 0 件になり、hook-live body fan-out の WebSocket/dispatch work を少なくとも 10x 削減する。
- **FR-096**: When a `RuntimeState` hook maps to an active window but the hook-derived state and composed window state are unchanged, gwt must not persist workspace state or emit duplicate `WindowState` / `TerminalStatus` browser events.
- **FR-097**: The first `RuntimeState` transition to a new composed state must still persist and emit `WindowState` / `TerminalStatus` so browser chrome remains correct.
- **FR-098**: Structural states such as `Stopped` / `Error` must still run auto-close and active-work projection behavior when they first change the composed state.
- **FR-099**: `CoordinationEvent` delivery remains governed by Phase 22 and must not be affected by duplicate RuntimeState suppression.
- **FR-100**: Ready `terminal_output` chunks are buffered per Agent window and flushed through xterm at most once per scheduled browser frame for normal burst sizes.
- **FR-101**: Terminal output batching preserves per-window isolation, chunk order, multiplicity, and TextDecoder streaming semantics. It does not coalesce across Agent windows.
- **FR-102**: Batching must not bypass the existing initial-fit gate: output received before a terminal runtime exists or before `runtime.isReady` remains held in `pendingOutputMap` / `deferredWrites` and only enters the batcher after the terminal is ready.
- **FR-103**: `terminal_snapshot` reset/write remains authoritative for the window. Any queued streaming batch for that window must be cleared or drained before snapshot reset so older stream bytes cannot land after the snapshot.
- **FR-104**: Window teardown clears any queued terminal output for that window so a delayed animation frame cannot write into a disposed xterm runtime.
- **FR-105**: `renderAppState()` must not call `renderActiveWorkOverview()` on the `workspace_state` hot path.
- **FR-106**: The `active_work_projection` receive case remains the only normal owner that mutates `activeWorkProjection` and redraws the Active Work overview.
- **FR-107**: Board current-workspace audience updates continue to derive their IDs after both `workspace_state` and `active_work_projection` changes.
- **FR-108**: `renderAppState()` must skip full `renderProjectTabs()` when the incoming tab shell key is unchanged from the currently rendered tab shell key.
- **FR-109**: The tab shell key includes tab order, tab id, tab title, tab project root, and `active_tab_id`. It intentionally excludes workspace window geometry and viewport state.
- **FR-110**: Runtime status dot updates continue through `applyStatus()` / `refreshProjectTabDots()` and must not require a full Project Tabs render on every `workspace_state`.
- **FR-111**: Any added, removed, reordered, renamed, re-rooted, or active-tab-changed project tab still triggers a full Project Tabs render immediately.
- **FR-112**: `renderProjectPicker()` must not call `renderRecentProjects()` while the picker is hidden because an active project tab exists.
- **FR-113**: The visible picker still renders Recent Projects when no active project tab exists.
- **FR-114**: The Open Project split menu continues to render current Recent Projects when the menu is opened, even if hidden picker renders were skipped.
- **FR-115**: Re-rendering Recent Projects must be guarded by a recent-project key so unchanged lists do not rebuild the same DOM repeatedly.
- **FR-116**: `renderWorkspace()` must apply viewport changes before evaluating any window-shell skip guard.
- **FR-117**: `renderWorkspace()` must skip general window reconciliation when the workspace window render key is unchanged.
- **FR-118**: The workspace window render key includes active tab identity, active window ids/order, all project window ids, visibility/group state, title/role/runtime shell fields, geometry/minimize/maximize/z-index, preset, and tab membership fields.
- **FR-119**: The workspace window render key intentionally excludes workspace viewport state so viewport-only payloads update the canvas transform without rebuilding windows.
- **FR-120**: Window add/remove/reorder, focus/z-index, geometry, status, title, preset, tab group, or active tab changes still trigger normal window reconciliation immediately.
- **FR-121**: Unchanged-key viewport updates may still schedule maximized-window local sync when a visible maximized window exists, because maximized fill is viewport-relative.
- **FR-122**: `renderWindowList()` must skip rebuilding the open panel rows when the computed window-list render key is unchanged.
- **FR-123**: The window-list render key includes open/closed state, active tab identity, server-provided `window_list` entry identity/order, active workspace window identity/order, display title inputs, role/runtime/status fields, geometry, minimized/maximized state, z-index, preset, agent color, and tab grouping fields used by the rendered rows.
- **FR-124**: The window-list render key intentionally excludes workspace viewport state so viewport-only `workspace_state` payloads do not rebuild the list.
- **FR-125**: Closing the Window List panel still updates `hidden` and `aria-expanded` immediately even when the row key is unchanged.
- **FR-126**: Opening the Window List panel forces or invalidates the key so the panel renders current rows before requesting the backend window list.
- **FR-127**: Incoming `window_list` events still refresh the panel when the server entry list changes.
- **FR-128**: `renderAppVersion()` must skip label DOM writes when the formatted app version label is unchanged.
- **FR-129**: `renderProjectPicker()` must skip project picker class/error DOM writes when its visible state, error text, and visible Recent Projects key are unchanged.
- **FR-130**: The project picker key must include the Recent Projects key only while the picker is visible, so hidden active-project workspace payloads do not rebuild hidden picker content.
- **FR-131**: `renderProjectOnboarding()` must skip onboarding visibility/title/copy DOM writes when the active tab kind/project root onboarding key is unchanged.
- **FR-132**: `updateActionAvailability()` must skip action button disabled writes when active-tab availability is unchanged, while still closing the Window List when availability changes to no active tab.
- **FR-133**: Static project chrome keys must exclude workspace viewport/window geometry state so viewport-only `workspace_state` payloads do not rewrite unchanged chrome DOM.
- **FR-134**: `ensureWindow()` must track a per-window render key and return before unchanged per-window DOM writes once the element exists and preset/body mounting is valid.
- **FR-135**: The per-window key must include the DOM inputs used by `ensureWindow()`: display title/tooltip inputs, role/runtime/status fields, detail text, agent color, geometry/minimized/maximized/z-index, preset, tab grouping fields, and viewport-relative maximized fill inputs.
- **FR-136**: The per-window key must keep visible maximized windows responsive to viewport changes by including the viewport-dependent maximized geometry when a window is maximized and not minimized.
- **FR-137**: New windows, preset changes, removed windows, and hidden/visible transitions must continue to mount, unmount, and reveal through the existing reconciliation path.
- **FR-138**: Status/detail changes for a single window must update that window immediately without rewriting unchanged sibling windows.
- **FR-139**: Removing a window must clear its per-window render key so a later reused id or remount cannot inherit stale DOM state.
- **FR-140**: `focusWindowLocally()` must return without class writes when the requested window is already focused and its element already has the `focused` class.
- **FR-141**: When focus changes, `focusWindowLocally()` must remove `focused` from the previous focused element and add it to the next focused element without iterating every mounted window.
- **FR-142**: If the requested focused element was remounted or lacks the `focused` class, `focusWindowLocally()` must reapply the class even when `focusedId` already matches.
- **FR-143**: If the previous focused window has already been removed, focus updates must not throw and must still focus the requested element when present.
- **FR-144**: `renderWorkspace()` must keep clearing `focusedId` when there is no valid topmost active window.
- **FR-145**: `applyStatus()` must track a per-window runtime status key and return before chip/label/overlay/telemetry/window-list/project-tab-dot writes when normalized runtime state, effective detail, preset, and runtime visibility are unchanged.
- **FR-146**: The runtime status key must include normalized runtime state, effective detail text, preset/runtime-status visibility, and the derived agent telemetry state.
- **FR-147**: A changed runtime state or detail must still update `windowRuntimeStateMap`, `detailMap`, the visible status chip/title/overlay, Operator telemetry, Window List rows, and project tab dots.
- **FR-148**: Status events for windows that are not mounted must still update the runtime/detail maps and refresh dependent list/tab-dot surfaces only when the runtime status key changes.
- **FR-149**: Removing a window must clear its runtime status key with the other per-window render/runtime state.
- **FR-150**: Preset/body remounts must not inherit stale runtime status DOM state; preset/runtime visibility changes must invalidate the runtime status key.
- **FR-151**: Operator telemetry updates must pass through a stable counts key and skip `applyTelemetryCounts()` when the counts payload is unchanged.
- **FR-152**: The counts key must include active, idle, blocked, done, agents, branches, git, hooks, and layers values when present so all Status Strip and Sidebar telemetry cells remain correct.
- **FR-153**: `recomputeOperatorTelemetry()` must continue to aggregate agent state and Active Work projection counts as before, but unchanged aggregate counts must not rewrite DOM.
- **FR-154**: Branch list telemetry must use the same guarded telemetry path so repeated identical `branch_entries` payloads do not rewrite the Git layer count.
- **FR-155**: Changed telemetry counts must still update the Status Strip, Sidebar layer live state, and layer counters immediately.
- **FR-156**: `terminal_output` handling MUST enqueue encoded chunks into the existing terminal output batcher without running base64 decode or `TextDecoder.decode()` inside the WebSocket receive path.
- **FR-157**: The terminal output batcher MUST support a per-flush chunk merge hook so callers can defer decode/merge work until the scheduled flush while preserving per-window chunk order.
- **FR-158**: Snapshot replay and initial-fit deferred output semantics MUST remain unchanged: hidden/not-ready terminals still buffer encoded chunks and replay them only after the initial fit handshake succeeds.
- **FR-159**: A burst of repeated `terminal_output` messages for one ready window SHOULD schedule one flush and zero receive-path decode calls before that flush, while genuine output still appears in xterm in order.
- **FR-160**: Decode batching MUST keep the existing per-frame output size budget so very large output bursts continue over later frames instead of creating an unbounded long task.
- **FR-161**: The embedded browser verification MUST simulate at least 500 streamed WebSocket events before a project tab switch request and verify that the tab switch reaches the latest `workspace_state` without waiting for all streamed events to drain.
- **FR-162**: The measurement MUST exercise the real embedded frontend, real `WebSocket` message event path, and real Project Tabs DOM. It MUST NOT use the direct `__gwt_test_inject` receive bypass for the measured events.
- **FR-163**: The gate MUST record a click-to-active-tab latency metric and fail if the measured tab switch exceeds a conservative browser responsiveness ceiling under the synthetic burst.
- **FR-164**: The burst size and bounded-stream policy MUST demonstrate at least a 10x starvation-margin relationship between total streamed backlog and the dispatcher chunk that may precede idempotent state.
- **FR-165**: The test MUST preserve existing Project Tabs behavior: many tabs remain switchable, actions remain visible, and the Agent activity dot remains independent of Index health.
- **FR-166**: The Project Tabs browser verification MUST start an app UI trace before the 500-event `terminal_output` WebSocket burst and stop it after the tab switch settles, collecting dispatcher timing, long-task, and rAF-gap entries through the existing `ui-trace` profiler.
- **FR-167**: The verification MUST fail when a `long_task` or `raf_gap` entry exceeds the conservative responsiveness budget during the measured burst window.
- **FR-168**: The verification MUST sample browser heap usage before and after the measured burst when Chromium exposes heap metrics, and MUST record unsupported memory APIs explicitly rather than pretending memory was measured.
- **FR-169**: The test MUST assert a bounded heap-drift budget when heap metrics are available, proving the interaction does not accumulate unbounded per-event browser state.
- **FR-170**: The trace stop payload MUST be sent through the same frontend socket send path used by the production UI trace command, so the measurement exercises production diagnostics wiring instead of a direct test-only profiler bypass.
- **FR-171**: The measured scenario MUST preserve the Phase 36 tab-switch latency and 10x starvation-margin assertions.
- **FR-172**: `PersistDispatcher::enqueue()` MUST skip a snapshot that is semantically identical to the currently pending latest snapshot, without advancing enqueue/completion counters or extending the coalesce deadline.
- **FR-173**: After a snapshot writes successfully, later identical snapshots with the same session path, session state, workspace paths, and workspace states MUST be treated as no-op and MUST NOT perform another disk write.
- **FR-174**: A snapshot that previously failed to write MUST remain retryable; duplicate suppression MUST only use successfully persisted snapshots or the currently pending latest snapshot.
- **FR-175**: Any changed session state, workspace state, session path, workspace path, or workspace ordering MUST enqueue and persist normally.
- **FR-176**: Existing coalesce, `wait_idle()`, and `Drop` drain semantics MUST remain intact for genuinely pending snapshots.
- **FR-177**: `WorkspaceState::update_viewport()` MUST report whether the viewport actually changed and MUST leave state untouched when the incoming viewport equals the stored viewport.
- **FR-178**: `AppRuntime::update_viewport_events()` MUST return no outbound events and MUST NOT call `persist()` when the active tab already stores the incoming viewport.
- **FR-179**: A changed viewport MUST continue to update the active tab, enqueue persistence, and broadcast `workspace_state` exactly once.
- **FR-180**: The no-op guard MUST use the stored `CanvasViewport` semantic value (`x`, `y`, `zoom`) and MUST NOT suppress real pan or zoom changes.
- **FR-181**: Existing geometry update, stale geometry resync, and arrange/focus behavior MUST remain unchanged.
- **FR-182**: `createViewportPersistThrottle.schedule()` MUST skip a payload that is semantically identical to the currently pending viewport without clearing/restarting the existing timer.
- **FR-183**: After a viewport payload has been dispatched successfully by the throttle, later identical payloads MUST be no-ops until `x`, `y`, or `zoom` changes.
- **FR-184**: `flushNow()` MUST still send a genuinely changed pending viewport immediately, and MUST remain a no-op when no changed payload is pending.
- **FR-185**: The duplicate guard MUST compare viewport semantic values (`x`, `y`, `zoom`) rather than object identity, because the app mutates viewport objects during interaction.
- **FR-186**: Existing tail debounce and max-wait behavior for genuinely changing pan/zoom gestures MUST remain intact.
- **FR-187**: `zoomCanvasAt()` MUST compute the next clamped viewport before mutating `viewport` and MUST compare it against the current viewport by semantic values (`x`, `y`, `zoom`).
- **FR-188**: When the clamped zoom operation produces the same `x`, `y`, and `zoom`, `zoomCanvasAt()` MUST return before `recordLocalViewportEdit()`, `applyViewport()`, and `persistViewport()`.
- **FR-189**: A real zoom change MUST continue to update the viewport, apply the stage/grid transform, record the local edit guard, and schedule persistence exactly as before.
- **FR-190**: The no-op guard MUST preserve zoom anchoring math for changed zoom values and MUST NOT suppress pan or non-zoom viewport changes.
- **FR-191**: The comparison MUST use numeric viewport fields, not object identity, so it works even when a fresh next viewport object is constructed.
- **FR-192**: `createSocketReceiveDispatcher.handle()` MUST NOT call `JSON.parse()` synchronously for string WebSocket `message` data.
- **FR-193**: The dispatcher MUST still expose the event kind in `ws_message` trace metadata for string messages without parsing the full payload.
- **FR-194**: Full JSON parsing for string messages MUST happen only in the scheduled flush path or `flushNow()` path, before calling `receive()`.
- **FR-195**: Coalescing MUST still collapse idempotent string-message kinds to the latest occurrence before parsing full payloads, so repeated `workspace_state` strings do not all pay full parse cost.
- **FR-196**: Parsed payload inputs passed through `enqueue()` or direct object `handle()` calls MUST keep existing behavior and ordering semantics.
- **FR-197**: Existing streamed-event ordering, bounded streamed-before-state behavior, parse/receive trace metadata, error isolation, and budget deferral semantics MUST remain intact.
- **FR-198**: The UI trace profiler MUST expose an active-state query that returns true only while a trace capture is running.
- **FR-199**: UI trace wiring MUST expose the active-state query to callers without forcing them to call `record()` just to discover trace state.
- **FR-200**: `createSocketReceiveDispatcher()` MUST accept an optional trace-active predicate and MUST skip `onTrace` callback calls while it returns false.
- **FR-201**: Dispatcher trace fields for `ws_message`, `ws_receive`, `ws_flush_start`, `ws_flush_defer`, and `ws_flush_end` MUST be constructed lazily only when tracing is active.
- **FR-202**: When tracing is active, existing trace event kinds and sanitized field semantics MUST remain intact for the browser budget gate.
- **FR-203**: If no trace-active predicate is supplied, dispatcher unit-test behavior MUST remain compatible with direct `onTrace` use.
- **FR-204**: `createTerminalOutputBatcher()` MUST schedule at most one global flush callback for all pending windows in the same frame.
- **FR-205**: Per-window chunk order, per-window write isolation, and `maxCharsPerFlush` chunk budgeting MUST remain unchanged.
- **FR-206**: If a window still has chunks after one flush because of `maxCharsPerFlush`, the batcher MUST schedule exactly one follow-up global flush.
- **FR-207**: `flushNow(windowId)` MUST still synchronously drain the selected window and stale scheduled global callbacks MUST no-op safely.
- **FR-208**: `clear(windowId)`, `pendingCount()`, and `pendingWindowCount()` MUST continue to report/drop per-window state correctly.
- **FR-209**: `createTerminalOutputBatcher()` MUST expose a bounded default maximum number of pending windows written by one scheduled flush.
- **FR-210**: When more windows are pending than the per-frame window budget, one flush MUST write only the first budgeted windows in insertion order and MUST schedule exactly one follow-up global flush.
- **FR-211**: Per-window chunk order, per-window isolation, and `maxCharsPerFlush` chunk budgeting MUST remain unchanged.
- **FR-212**: `flushNow(windowId)` MUST still synchronously drain the selected window regardless of the per-frame window budget.
- **FR-213**: `clear(windowId)`, stale scheduled frames, `pendingCount()`, and `pendingWindowCount()` MUST continue to behave correctly across follow-up frame scheduling.
- **FR-214**: `createTerminalOutputBatcher()` MUST expose a bounded default aggregate character budget for one scheduled flush.
- **FR-215**: When pending multi-window output would exceed the aggregate frame character budget, the flush MUST stop after the last budget-fitting window/chunk group and schedule exactly one shared follow-up flush.
- **FR-216**: The aggregate budget MUST be soft for a single oversized chunk: chunks MUST NOT be split merely to satisfy the aggregate frame budget.
- **FR-217**: Per-window ordering, per-window isolation, `maxCharsPerFlush`, `maxWindowsPerFlush`, `flushNow(windowId)`, `clear(windowId)`, `pendingCount()`, and `pendingWindowCount()` MUST remain intact.
- **FR-218**: The default aggregate budget MUST prevent the Phase 45 default from multiplying to 8 × `DEFAULT_MAX_CHARS_PER_FLUSH` in one callback.
- **FR-219**: The frontend MUST route non-immediate terminal `fitTerminal()` requests through a shared scheduler instead of creating one independent `requestAnimationFrame` callback per terminal window.
- **FR-220**: The scheduler MUST bound the number of terminal fits performed in one scheduled frame and schedule exactly one follow-up frame while pending fits remain.
- **FR-221**: Multiple pending fits for the same window MUST coalesce to one fit; if any request needs geometry persistence, the coalesced fit MUST preserve `persist=true`.
- **FR-222**: Existing fit behavior MUST remain unchanged once a fit is executed: visibility gating, xterm activation sequence, geometry persistence, and viewport refresh semantics stay owned by `fitTerminal()` / existing callers.
- **FR-223**: Host resize and render/maximized geometry fit paths MUST use the shared scheduler so resize/render fan-out no longer scales as one callback or one immediate fit per visible terminal in a single frame.
- **FR-224**: The frontend MUST route routine terminal viewport refresh requests through a shared scheduler instead of storing one independent refresh frame per terminal runtime.
- **FR-225**: The scheduler MUST coalesce multiple refresh requests for the same terminal window to one pending refresh.
- **FR-226**: The scheduler MUST bound the number of `terminal.refresh()` calls performed in one scheduled frame and schedule exactly one follow-up frame while refreshable windows remain pending.
- **FR-227**: If a window becomes ineligible before the shared refresh runs, the scheduler MUST mark that runtime as pending so the existing visible/rearm path can refresh it later without spinning.
- **FR-228**: Immediate activation/snapshot recovery paths MAY keep using `forceTerminalViewportRefresh()` because those paths complete readiness or snapshot correctness; routine output/scroll/visibility refresh scheduling MUST use the shared budgeted path.
- **FR-229**: `createTerminalOutputBatcher()` MUST allow callers to provide a write eligibility predicate evaluated before chunk selection, decode, merge, or `write()`.
- **FR-230**: If a pending window is not eligible, a scheduled flush MUST leave that window's chunks queued, MUST NOT call `mergeChunks()` or `write()`, and MUST NOT spin by scheduling another frame solely for ineligible work.
- **FR-231**: Eligible windows in the same flush MUST continue to drain within the existing per-window and aggregate frame budgets while ineligible windows remain queued.
- **FR-232**: The batcher MUST expose a way to re-arm already queued output when a hidden terminal becomes visible, using the same budgeted scheduled flush path instead of a synchronous full drain.
- **FR-233**: `app.js` MUST wire terminal output eligibility to the existing terminal viewport visibility predicate so project-tab hidden/minimized/tab-hidden terminals defer output writes, and hidden-to-visible transitions MUST re-arm pending terminal output before viewport activation.
- **FR-234**: When a scheduled flush finds a pending terminal window ineligible for writes, the batcher MUST mark that window quiesced and leave its chunks queued.
- **FR-235**: While a window is quiesced, additional `enqueue(windowId, text)` calls for that same window MUST NOT schedule another flush solely for that hidden work.
- **FR-236**: Quiesced hidden windows MUST NOT block scheduling or draining for other pending windows that are write-eligible.
- **FR-237**: `schedulePending(windowId)` MUST clear the quiesced state for that window and re-enter the normal budgeted scheduled flush path when queued chunks exist.
- **FR-238**: `clear(windowId)` and `flushNow(windowId)` MUST clear any quiesced state for the selected window so stale hidden state cannot affect later output.
- **FR-239**: `createTerminalOutputBatcher()` MUST drain queued chunks without calling `Array.prototype.shift()` on the pending chunk array.
- **FR-240**: The head-index queue MUST preserve per-window chunk ordering, per-window isolation, `maxCharsPerFlush`, `maxWindowsPerFlush`, and `maxTotalCharsPerFlush` behavior.
- **FR-241**: After chunks are consumed, the batcher MUST release consumed references by deleting empty entries or compacting the pending array when the consumed prefix is large enough.
- **FR-242**: `pendingCount(windowId)`, `pendingCount()`, and `pendingWindowCount()` MUST report only unconsumed chunks.
- **FR-243**: `flushNow(windowId)`, `clear(windowId)`, quiesced hidden windows, and `schedulePending(windowId)` MUST continue to behave as in Phases 49-50.
- **FR-244**: `renderWorkspace()` MUST NOT call `requestAnimationFrame()` directly for maximized viewport sync on every unchanged `workspace_state`.
- **FR-245**: Maximized viewport sync scheduling MUST coalesce duplicate requests so at most one sync frame is pending at a time.
- **FR-246**: Full workspace reconciliation, unchanged workspace-state fast path, and host resize fan-out MUST all preserve the existing maximized local-fill semantics and MUST NOT persist maximized geometry back to the backend from this sync path.
- **FR-247**: The coalesced sync MUST continue to call the existing maximized sync body so terminal maximized windows still route visual fits through the shared terminal fit scheduler when their local fill actually changes.
- **FR-248**: Removing or changing maximized state MUST leave no stale pending-frame handle that suppresses a later valid sync request.
- **FR-249**: `renderWorkspace()` MUST compare the current viewport with the result of `viewportSyncState.applyServerViewport()` before calling `applyViewport()`, and MUST also know whether the viewport DOM has ever been applied.
- **FR-250**: If the applied server viewport values are unchanged and the viewport DOM has already been applied, `renderWorkspace()` MUST keep the viewport state current but MUST NOT call `applyViewport()`, reset the raster timer, rewrite the grid, or emit an apply-viewport trace.
- **FR-251**: If the applied server viewport values differ, or if this is the first viewport DOM application, `renderWorkspace()` MUST assign the new viewport before calling `applyViewport()` and MUST preserve the existing workspace window fast path ordering.
- **FR-252**: Local pan/zoom paths MUST continue to call `applyViewport()` immediately after local viewport changes and continue to use the existing no-op guard for clamped zoom.
- **FR-253**: Maximized window sync scheduling MUST remain available after the viewport no-op guard, so unchanged workspace renders with visible maximized windows still enter the Phase 52 coalesced scheduler when needed.
- **FR-254**: `ensureWindow()` MUST compute `windowElementRenderKey(windowData)` at most once per invocation.
- **FR-255**: When a mounted window changes, `ensureWindow()` MUST store the previously computed `nextWindowElementKey` after DOM/status normalization instead of recomputing the key.
- **FR-256**: The unchanged per-window key guard MUST continue to return before title, role badge, tab strip, class/style/status, and terminal fit work.
- **FR-257**: Changed windows MUST preserve the existing order: compute key, pass the guard, update DOM/status/fit inputs, then store the computed key.
- **FR-258**: The key contents and maximized-fill semantics MUST remain unchanged; Phase 54 only removes duplicate key computation.
- **FR-259**: `renderWindowList()` MUST check `windowListOpen` and return from the closed state before calling `windowListRenderKey()`.
- **FR-260**: The closed fast path MUST still hide `windowListPanel`, set `windowListButton` `aria-expanded="false"`, and reset the cached render key to a stable closed sentinel so a later open forces a fresh render.
- **FR-261**: When `windowListOpen` is true, `renderWindowList()` MUST continue to compute `windowListRenderKey()` and reuse the existing unchanged-key guard before rebuilding the list DOM.
- **FR-262**: Opening the Window List after closed-state workspace updates MUST render from the latest `activeWorkspace()` and `windowListEntries`, not from a stale closed key.
- **FR-263**: Closing the Window List because there is no active project tab MUST still clear `windowListEntries` and leave the panel hidden without performing window-list key generation.
- **FR-264**: `renderAppState()` MUST NOT compare Board workspace id arrays with `JSON.stringify()` in the workspace-state hot path.
- **FR-265**: Active Work projection ids MUST be derived and cached when `active_work_projection` events arrive, then reused by `deriveCurrentProjectWorkspaceIds()` during later workspace renders.
- **FR-266**: Board workspace id sync MUST compare a stable key and call `refreshBoardCurrentWorkspaceId()` only when the effective id set changes.
- **FR-267**: When there are no cached active Work ids, `deriveCurrentProjectWorkspaceIds()` MUST preserve the existing workspace agent fallback and active status filter.
- **FR-268**: Board composer, render, and load paths MUST continue to receive the current workspace id array so audience selection behavior is unchanged.
- **FR-269**: `workspaceWindowsRenderKey()` MUST NOT call `JSON.stringify()` in the workspace-state hot path.
- **FR-270**: `workspaceWindowsRenderKey()` MUST avoid `windows.map()` / nested object construction for key generation and instead append primitive fields directly into a stable key buffer.
- **FR-271**: The generated key MUST continue to include active tab identity, active workspace window ids, all mounted project window ids, and every window shell field currently used by the reconciliation guard.
- **FR-272**: The generated key MUST continue to ignore viewport-only state so Phase 53's viewport no-op path and Phase 52's maximized sync fast path remain effective.
- **FR-273**: Full workspace reconciliation, stale mounted-window cleanup, tab-group visibility, geometry persistence, focus activation, and maximized-fill semantics MUST remain unchanged; Phase 57 changes only the internal key construction method.
- **FR-274**: `renderWorkspace()` MUST NOT build active workspace ids with `workspace.windows.map(...)` before visibility classification.
- **FR-275**: `renderWorkspace()` MUST build active workspace window ids with a direct loop into a `Set` and reuse that same set for topmost focus checks.
- **FR-276**: `renderWorkspace()` MUST pass active and all-project window id sets to `classifyProjectWindowVisibility()` so the classifier does not rebuild those sets on the workspace reconciliation hot path.
- **FR-277**: `classifyProjectWindowVisibility()` MUST preserve its existing array input contract for other callers while using provided set inputs directly when present.
- **FR-278**: Hidden-vs-removed classification, stale mounted window cleanup, inactive project terminal retention, visible window transitions, focus reset, and terminal activation semantics MUST remain unchanged.
- **FR-279**: `projectTabsRenderKey()` MUST NOT call `JSON.stringify()` in the `workspace_state` hot path.
- **FR-280**: `projectTabsRenderKey()` MUST avoid `tabs.map()` and nested object construction for key generation.
- **FR-281**: The generated key MUST continue to include `active_tab_id` and each tab's `id`, `title`, and `project_root` in tab order.
- **FR-282**: The generated key MUST continue to ignore workspace geometry, window contents, viewport, runtime status, and terminal output so non-tab updates do not redraw the Project Tabs shell.
- **FR-283**: `renderAppState()` Project Tabs gating, `renderProjectTabs()` DOM behavior, tab switching, empty-tab rendering, and project-tab health/activity indicators MUST remain unchanged.
- **FR-284**: `renderAppState()` MUST resolve `activeProjectTab()` once for the static project chrome / workspace render pass and pass that tab to Project Picker, action availability, Project Onboarding, and Workspace rendering.
- **FR-285**: `projectPickerRenderKey()` and `actionAvailabilityRenderKey()` MUST accept the already-resolved active tab so the workspace-state hot path does not re-scan `appState.tabs` for those keys.
- **FR-286**: `projectPickerRenderKey()` MUST NOT call `JSON.stringify()` and MUST preserve the existing key inputs: picker visibility, `projectError`, and the Recent Projects key only while the picker is visible.
- **FR-287**: `projectOnboardingRenderKey()` MUST NOT call `JSON.stringify()` and MUST preserve the existing key inputs: visible state, tab `kind`, and `project_root` while visible.
- **FR-288**: Direct non-hot-path calls such as `project_open_error` handling MUST remain compatible and still render from the current active tab when no tab argument is supplied.
- **FR-289**: Project Picker visibility/error rendering, action disabled state, Window List closed reset, Project Onboarding copy, workspace rendering, and Board workspace id sync MUST remain unchanged.
- **FR-365**: The Index Search tab MUST show an abnormal-first health summary near the search controls. The summary surfaces ready scope count plus warning/error scope names only; detailed per-cell metadata and Rebuild actions remain Health-tab-only.
- **FR-366**: The Search tab MUST remain usable while project index health is `repair_required`, `repairing`, or `error`. Degraded health is represented as an inline warning with a Health tab action, not by disabling scopes, hiding results, or showing modal/alert-style interruption.
- **FR-367**: Index empty states MUST use concise state-and-next-action copy. The Index window MUST NOT offer an Open Project call-to-action when project context is unavailable.
- **FR-368**: The Health tab MUST show compact summary cards above the existing health table. The table remains the source of truth for scope/worktree detail and Rebuild controls.
- **FR-369**: When Health data is unavailable for a known project root, the empty state MUST include a Refresh status action. When no project root is available, the empty state remains informational and MUST NOT send refresh or open-project actions.
- **FR-370**: The UI refinement MUST use Operator Design System tokens and existing Index/Settings frontend surfaces; no backend protocol or Rust status serialization changes are in scope.
- **FR-371**: Project Index の background bootstrap / auto-repair / search auto-build は、同一 repo で重い embedding/index runner を原則 1 本だけ実行しなければならない。後続要求は重複起動せず、同一 job へ合流するか queue される。（原典注記・Phase 70 冒頭：「Phase 69 の FR-371〜FR-378 と T-IDX-370〜T-IDX-380 は当時の設計・未実装履歴として 残す。本 Phase はその目的を継承し、2026-07-15 の実機調査で判明した cross-process、 cross-repo、crash safety の不足を補う。両者が競合する場合は Phase 70 を優先する。」）
- **FR-372**: repo-shared scope (`issues`, `specs`, `memory`, `discussions`, `board`, `works`) の repair は、異なる `.intake-*` / worktree から要求されても repo 単位で single-flight 化されなければならない。（原典注記・Phase 70 冒頭：「Phase 69 の FR-371〜FR-378 と T-IDX-370〜T-IDX-380 は当時の設計・未実装履歴として 残す。本 Phase はその目的を継承し、2026-07-15 の実機調査で判明した cross-process、 cross-repo、crash safety の不足を補う。両者が競合する場合は Phase 70 を優先する。」）
- **FR-373**: worktree-scoped scope (`files`, `files-docs`) の repair は、repo 予算内で直列化され、同一 `(scope, worktree_hash)` の重複要求は coalesce されなければならない。（原典注記・Phase 70 冒頭：「Phase 69 の FR-371〜FR-378 と T-IDX-370〜T-IDX-380 は当時の設計・未実装履歴として 残す。本 Phase はその目的を継承し、2026-07-15 の実機調査で判明した cross-process、 cross-repo、crash safety の不足を補う。両者が競合する場合は Phase 70 を優先する。」）
- **FR-374**: `search` JSON operation / agent-facing `gwt-search` の `auto_build=true` 経路は、scope 数に比例して無制限に Python runner を fanout してはならない。必要な repair がある場合は runner 予算に従って待機し、検索結果の正確性を優先する。（原典注記・Phase 70 冒頭：「Phase 69 の FR-371〜FR-378 と T-IDX-370〜T-IDX-380 は当時の設計・未実装履歴として 残す。本 Phase はその目的を継承し、2026-07-15 の実機調査で判明した cross-process、 cross-repo、crash safety の不足を補う。両者が競合する場合は Phase 70 を優先する。」）
- **FR-375**: runner 予算待ちの検索は、古い index で黙って成功してはならない。待機後に最新 repair 済み index で検索するか、timeout 時に明示的な retry 可能エラーを返す。（原典注記・Phase 70 冒頭：「Phase 69 の FR-371〜FR-378 と T-IDX-370〜T-IDX-380 は当時の設計・未実装履歴として 残す。本 Phase はその目的を継承し、2026-07-15 の実機調査で判明した cross-process、 cross-repo、crash safety の不足を補う。両者が競合する場合は Phase 70 を優先する。」）
- **FR-376**: background runner は user-facing 操作性を優先し、GUI / agent input / terminal output の hot path を HOT 化させない。初回 index や repair の完了時間が伸びることは許容する。（原典注記・Phase 70 冒頭：「Phase 69 の FR-371〜FR-378 と T-IDX-370〜T-IDX-380 は当時の設計・未実装履歴として 残す。本 Phase はその目的を継承し、2026-07-15 の実機調査で判明した cross-process、 cross-repo、crash safety の不足を補う。両者が競合する場合は Phase 70 を優先する。」）
- **FR-377**: Launch Wizard / Start Work / Workspace resume / intake cleanup の hot path は、branch / session 数に比例して `rev-parse`, `show-ref`, `status` を連打してはならない。既存の tab-level main-worktree-root cache と bulk ref lookup を優先して使う。（原典注記・Phase 70 冒頭：「Phase 69 の FR-371〜FR-378 と T-IDX-370〜T-IDX-380 は当時の設計・未実装履歴として 残す。本 Phase はその目的を継承し、2026-07-15 の実機調査で判明した cross-process、 cross-repo、crash safety の不足を補う。両者が競合する場合は Phase 70 を優先する。」）
- **FR-378**: CPU diagnostics と project logs は、active Python runner 数、queued/coalesced runner job 数、Git spawn budget の主要カウンタを smoke verification で確認できる粒度で記録しなければならない。（原典注記・Phase 70 冒頭：「Phase 69 の FR-371〜FR-378 と T-IDX-370〜T-IDX-380 は当時の設計・未実装履歴として 残す。本 Phase はその目的を継承し、2026-07-15 の実機調査で判明した cross-process、 cross-repo、crash safety の不足を補う。両者が競合する場合は Phase 70 を優先する。」）
- **FR-379**: model をロードする、または index へ書き込む heavy runner は repo、worktree、 GUI、CLI、Agent processを越えて host 全体で最大1 logical runner treeとする。
- **FR-380**: `~/.gwt/runtime/index-coordinator/` 配下の kernel-mediated file lock と versioned ticketで cross-process 調整する。ticket / JSON state は診断用であり、排他の真実は kernel lockとする。
- **FR-381**: venv launcher、native Python child、その子孫を1 logical runner treeとして 所有・計測・終了する。
- **FR-382**: repo-shared key は `(repo_hash, scope)`、worktree key は `(repo_hash, scope, worktree_hash)` とする。fingerprintは keyに含めず最新状態へ coalesceし、caller離脱と shared job cancellationを分離する。
- **FR-383**: priority は interactive search、manual rebuild、background bootstrap / repair の順、同一 priorityは受付順とする。PID と process start identityで stale ownerを判定する。
- **FR-384**: runner は controlled one-shot とし、versioned batch requestで複数scopeの repair と searchを1 process / 1 model loadで実行する。既存 actionは互換 wrapperとして残す。
- **FR-385**: ML / numeric library import 前に thread環境を設定する。backgroundは intra-op 最大2、interactiveは最大4、inter-opは1、tokenizer並列は無効とする。backgroundは Windows Below Normal または Unix nice 10 とし、対応環境では affinityも適用する。
- **FR-386**: Rust側は child handleを保持し、stdout / stderrを実行中にdrainする。終了時は 協調停止を最大5秒待ち、その後 Windows Job Object または Unix process group単位で process treeを終了する。
- **FR-387**: healthy / stale scopeは verified active generationから検索する。成功 payloadへ 加算的に `stale_scopes` と `refresh_queued` を追加し、refreshをsingle-flight化する。
- **FR-388**: missing / corrupt scopeは最大30秒 repairを待つ。未完了時は終了コード75と `error_code=INDEX_NOT_READY`、`retryable=true`、`reason`、`waited_ms`、 `retry_after_ms`、`affected_scopes` を返す。
- **FR-389**: background embeddingは最大16 documentごとにcheckpointする。interactive request待機時は batch境界で heavy slotを解放し、continuationを再queueする。
- **FR-390**: rebuildは別 staging generationへ構築し、source / model / schema / document count / smoke検証後に `active.json` を atomic replaceする。live DBの resetは禁止し、 active、直前healthy、最新resumable stagingを保持し、放棄後24時間を超えたものだけGCする。
- **FR-391**: stable ID と content hashで追加・変更・削除を判定し、未変更embeddingを 再利用する。full rebuildは missing、corrupt、model / schema incompatibility、明示的 manual forceに限定する。
- **FR-392**: lock順は target job、host-wide heavy、active generationの順に固定する。 target / heavy / publish取得後に TTL、fingerprint、manifest、healthを再検証し、先行jobが 完成済みならskipする。status / probeは heavy lock取得中に実行しない。
- **FR-393**: successful probeを runner hash、requirements hash、venv / Python identity単位で 24時間永続cacheする。key変更または失敗時だけ再probeする。all-worktree statusは1 batch actionで処理する。
- **FR-394**: Issue remote refreshを repo単位でsingle-flight化し、lock取得後にTTLとsource fingerprintを再確認する。search hot pathからremote GitHub accessを行わない。
- **FR-395**: Git情報を操作単位の repo snapshotとして集約し、root、common dir、worktree list、bulk refsを各最大1回とする。statusはworktree単位で10秒cacheし、同時2件以下とする。
- **FR-396**: health pollerは coordinator登録済みPIDとancestryだけを通常refreshし、全OS process reconciliationは60秒ごとに制限する。状態変化時または15秒heartbeat時だけ broadcastし、subscriberが無い場合は送信しない。
- **FR-397**: diagnosticsとproject logへ logical runner ID、target、state、priority、CPU / memory / thread budget、generation、Git spawn count、poll durationを記録する。
- **FR-398**: batch protocol、success payload、status payloadはversionedかつ加算的にする。 legacy action / indexを直ちに削除せず lazy migrationし、upgrade時の一斉rebuildを禁止する。
- **FR-399**: `search-multi` はprecomputed query embeddingをChromaへ渡す境界で各scalarを Python native finite `float`へ正規化する。document embedding pathは既存Chroma変換を維持し、 全documentへの追加Python allocationを導入しない。
- **FR-400**: `search-multi` のscope query exceptionは再度scope healthを確認する。storeが healthyならtop-level typed `SEARCH_FAILED`としてbounded/redacted errorを返し、missingまたは corruptが確認された場合だけscope stateへ分類する。query vector全体をdiagnosticへ展開しない。
- **FR-401**: GUI Project Index searchはsurface-local latest-only single-flightを持つ。 request IDでcurrent responseだけを適用し、in-flight中の変更は最新signature 1件へ上書きし、 completion後に一度だけ送る。legacy wire shapeは変更しない。
- **FR-402**: discussions semantic index は同じ日付付き proposal から複数 chunk を生成する場合、各 chunk に安定かつ一意な record ID を割り当てる。単一 chunk の既存 ID 形式は維持する。
- **FR-403**: GUI hook front-door は managed hook assets と daemon endpoint の同期準備だけを行い、server listener / browser URL の公開前に Project Index bootstrap、GitHub Issue cache refresh、embedding repair を実行してはならない。Project Index startup は既存の background ProjectIndexBootstrapService を唯一の GUI owner とする。
- **FR-404**: Canonical semantic search with blocking automatic build disabled must enqueue host-coordinated repair for missing/corrupt targets before returning typed `INDEX_NOT_READY`. It must preserve the current single-heavy-owner and stale-while-revalidate contracts.
- **FR-405**: Interactive search subprocesses must use the shared process lifecycle boundary with a 30-second deadline, captured output, no terminal forwarding, and process-tree termination/reaping on timeout or cancellation. Spawn, transport, timeout, and unstructured termination map to retryable `SEARCH_UNAVAILABLE`.
- **FR-406**: Failure classification must parse structured stdout before stderr progress. `SEARCH_FAILED` is reserved for a structured, healthy-store, non-retryable query failure and must not queue repair.
- **FR-407**: The canonical result contract must allow a consumer to preserve cache-backed/local exact results while carrying only typed availability metadata. Raw runner diagnostics remain internal. Existing legacy actions and clients remain compatible.
- **FR-408**: Files / FilesDocs をrepo-scoped immutable Canonical Base Snapshotとworktree-scoped immutable Overlayへ分離し、Worktree Viewがexact pairをpinする。global base pointerの更新だけで既存viewを切り替えない。
- **FR-409**: Base / Overlay / View descriptorはlayout schema、index schema、scope、source identity、model contract、document contract、manifest digest、writer protocolを持つ。互換性が一致しないartifactを同じviewまたはCAS reuseへ混在させない。
- **FR-410**: Embedding CAS keyはembedding contractとexact final model input bytesのfull digestとする。truncated raw file hash、mtime、sizeだけをvector identityに使わない。CASはbuild専用でありsearch corpusとして直接queryしない。
- **FR-411**: Overlayはlogical path単位のupsertとtombstoneを保持する。deleteはtombstone、renameは旧path tombstone + 新path upsert、scope移動は旧scope shadow + 新scope upsertとして扱う。
- **FR-412**: Files / FilesDocs のbase / overlay pairとcomplete Shadow Setを1つのWorktree View descriptorに束ね、checksum検証後にheadをatomic replaceする。generation外manifest / metaは再生成可能なprojectionとする。
- **FR-413**: Searchはoverlayをauthoritativeとし、Shadow Setでbase候補を除外した後にraw distanceでunion / dedup / stable sortする。shadowされたbase top-kはprogressive bounded backfillし、match modeとdistance roundingはunion後に適用する。
- **FR-414**: Refresh Brokerをrefresh admissionの唯一のownerとする。base target keyはrepo / scope、overlay target keyはrepo / scope / worktreeとし、fingerprintをkeyへ含めずlatest Desired Snapshotへcoalesceする。
- **FR-415**: background dirty intentは最後の変更から30秒quiet後にadmitする。quiet中はdeadlineとepochだけを更新し、running中はfollow-up stateを1件だけ保持する。interactive / manualは同target jobへjoin / elevateしてquietを前倒しできる。
- **FR-416**: startup / FrontendReadyはmodel-free statusとrepo base admissionだけ、Agent launchはoverlay registrationだけを行う。status / probeはread-onlyとし、search / manual / repair / watcherを含む全entrypointはRefresh Broker経由とする。
- **FR-417**: document build、query searchを問わずmodel loadまたはencodeを行うprocessはPhase 70 host-wide heavy leaseとpriority ticketを取得する。`search-multi` のquery encodeを例外にしない。
- **FR-418**: background buildは最大16 document quantumでcheckpointとhigher-priority確認を行い、interactive pending時にCAS / staging progressを確定してheavy leaseを返す。search完了後はimmutable snapshotから再開する。
- **FR-419**: Phase 71 layoutはlegacy per-worktree path外へadditiveに保存する。既存action / argvはlegacy semanticsを維持し、v2は新protocolまたは明示layout versionでのみ起動する。probe responseへのcapability追加はadditiveとする。
- **FR-420**: migrationはlegacy serving、snapshot、base staged、overlay staged、verified、dual activeの順とし、cutover前failure / source driftではlegacyまたは既存viewを維持する。unfingerprinted legacy vectorをcanonical CASへpromotionしない。
- **FR-421**: Reader fallbackはcompatible active view、compatible previous view、compatible healthy legacy、typed not-readyの順とする。baseだけ、overlayだけ、異なるcontractのpairを部分提供しない。corrupt artifactはhead修復後にquarantineする。
- **FR-422**: GC mark setは全headのactive / previous closure、live reader lease、live migration / continuationから導出する。reachable artifactは削除禁止とし、mutable refcountを唯一の真実にしない。hard disk capはreachable dataを破壊せずdiagnostic pressureを返す。
- **FR-423**: worktree削除はgraceとlease確認後にview / overlayを削除できるがshared base / CASはreachabilityで判定する。live worktreeのlegacy indexはexplicit purgeまたはmin-supported-version gateまで自動削除しない。
- **FR-424**: immutable source snapshotをrunner inputとし、live worktreeをbuild中に読み続けない。publish時にDesired Snapshotが変わっていればheadを切り替えず、完成済みCAS entryを保持してfollow-upを1件だけscheduleする。
- **FR-425**: diagnosticsはdirty event / target、quiet reset、admitted / coalesced / follow-up refresh、queue depth、heavy owner、yield / preemption、requested / computed / cache-hit embedding、base / overlay / tombstone count、GUI dispatch / search latencyをcross-platformで報告する。Windowsでは`ps`依存を使用しない。
- **FR-426**: Files と FilesDocs は同じdelivery sliceでv2へ移行する。片方をlegacy eager pathに残してworktree fan-outを温存する中間releaseを作らない。

- **FR-6956**: A failed background refresh must retain its pending intent and diagnostic but must not automatically claim the same immutable input again. A changed source snapshot or explicit manual/interactive request can restore admission. A newer unchanged epoch alone cannot restore it. A new input arriving while a claim fails must remain eligible.

### #7007 設計項目からの統合（2026-12-05、バッチ B17）

- **FR-427**: 検索の「意味で探す」の基盤は、現行のままローカルとする。意味検索の埋め込みは現行実装のまま端末ローカルで作る（モデルは intfloat/multilingual-e5-base、ベクトルの置き場は ChromaDB のローカル保存（chroma.sqlite3）で、書き込みは Python ランナー経由）。外部の埋め込み API は使わず、プロジェクトの内容を外部へ送らない（#7007 項目184。項目15の基盤の確定）

## 受け入れ基準

- **AC-001**: `gwt-search` ドキュメントがファイル検索コントラクトとして `search-files` / `index-files` を参照する。（原典 SC-001）
- **AC-002**: `index-issues` のコマンド例が `--project-root "$GWT_PROJECT_ROOT"` を含む。（原典 SC-002）
- **AC-003**: 共有ランナーまたは管理対象 venv を削除して gwt を再起動すると、ランタイムの自己修復がトリガされる。（原典 SC-003）
- **AC-004**: Windows において動作する Python エントリポイントが Python 3.10+ を報告する場合に受け入れられる。（原典 SC-004）
- **AC-005**: 壊れているか古すぎる Python 候補のみが存在する場合、ランタイム失敗の詳細を表面化する。（原典 SC-005）
- **AC-006**: 適切な Python が利用できない場合、インストールガイダンスを表面化する。（原典 SC-006）
- **AC-007**: `gwt-project-search` が正規スラッシュコマンドとして利用可能である。（原典 SC-007）
- **AC-008**: `gwt-file-search` のアセットが配布に含まれない。（原典 SC-008）
- **AC-009**: 実装ファイルコレクションからスキルアセット等が除外される。（原典 SC-009）
- **AC-010**: `search-files` が実装ファイルを返し、`search-files-docs` がドキュメントを返す。（原典 SC-010）
- **AC-011**: runner を削除して再起動すると自動再作成される。（原典 SC-011）
- **AC-012**: venv を削除または破損させて再起動すると自動修復される。（原典 SC-012）
- **AC-013**: Windows Store / launcher の Python が受け入れられる。（原典 SC-013）
- **AC-014**: 古すぎる Python 候補しかない場合、ランタイム問題を正確に報告する。（原典 SC-014）
- **AC-015**: Python 候補が存在しない場合、インストール方法を説明する。（原典 SC-015）
- **AC-016**: レガシー `$WORKTREE/.gwt/index/` が自動削除される。（原典 SC-016）
- **AC-017**: インデックスなしの新規シェルで `search-files` を実行すると自動ビルドが行われ成功する。（原典 SC-017）
- **AC-018**: SPEC cache 更新後に次の `gwt-spec-search` クエリが repo-scoped SPEC index から新しい内容を返す。（原典 SC-018）
- **AC-019**: bootstrap/reconcile で孤立 index ディレクトリが削除される。（原典 SC-019）
- **AC-020**: Issue インデックスリフレッシュが非同期で起動をブロックしない。（原典 SC-020）
- **AC-021**: 並行 runner プロセスが flock で直列化される。（原典 SC-021）
- **AC-022**: repo-scoped `specs/` DB が存在しなくても issue cache から `search-specs` が SPEC を返す。（原典 SC-022）
- **AC-023**: plain Issue と `gwt-spec` Issue が混在していても SPEC index は `gwt-spec` のみ取り込む。（原典 SC-023）
- **AC-024**: bootstrap/reconcile で live worktree 配下に残るレガシー `specs/` と `manifest-specs.json` が削除される。（原典 SC-024）
- **AC-025**: sqlite だけ存在し `files_code` 件数 0 の壊れた index に対して、`search-files` は silent empty success を返さず修復または明示的エラーに進む。（原典 SC-025）
- **AC-026**: `status` が `healthy=false` と `repair_required=true` を scope ごとに返す。（原典 SC-026）
- **AC-027**: `files` が healthy でも `files-docs` が欠落している場合、partial unhealthy として報告される。（原典 SC-027）
- **AC-028**: owner artifact に stale TUI crate 実装ファイル参照が残らない。（原典 SC-028）
- **AC-029**: gwt index status と gwt index rebuild --scope files-docs を実行すると、~/.gwt/projects/<repo-hash>/logs/gwt.log.YYYY-MM-DD に project_index_status / project_index_rebuild / project_index_runner_progress の JSONL event が残り、同じ実行で index.log への新規追記は発生しない。（原典 SC-029）
- **AC-030**: SPEC manifest より Chroma record 数が少ない破損状態では `gwt index status` が `specs` を `count_mismatch` / `repair_required=true` として報告し、manifest より多い chunked record は healthy のまま扱う。（原典 SC-030）
- **AC-031**: 不健全 scope を仕掛けたリポジトリで GUI を起動すると、上部 badge が `Index: repairing` (黄+spinner) → 完了で `Index: ready` (緑) に遷移する。（原典 SC-031）
- **AC-032**: 自動 rebuild が失敗するケース（disk full / ChromaDB 構築エラー等）で GUI を起動すると、`Index: error` (赤) に遷移し、click で Settings.Index が開き手動リトライできる。（原典 SC-032）
- **AC-033**: Settings の `Index` タブで `scope × worktree` テーブルが描画され、scope 単位および worktree 単位の `Rebuild` で個別修復が走る。rebuild 完了は WebSocket 経由でテーブル更新に反映される。（原典 SC-033）
- **AC-034**: 複数 worktree の片方だけが `files` / `files-docs` 不健全のとき、worktree タブの dot indicator が当該 worktree のみ赤になる。`issues` / `specs` のみ不健全のときはどの worktree タブにも dot を出さない。Superseded by SPEC-2013 SC-008: Index health ready/repairing/error must not affect the project-tab Agent activity dot.（原典 SC-034）
- **AC-035**: 上部 badge を click すると、状態が `repair_required` / `error` / `repairing` のどれであっても Settings.Index タブが直接開く。（原典 SC-035）
- **AC-036**: Add Window modal と command palette から Index window を開け、Settings ウィンドウには Index tab が残らない。（原典 SC-036）
- **AC-037**: `search_project_index` request が `board` と `files-docs` scope を含めて deserialize され、result event は typed target (`issue` / `spec` / `lesson` / `board` / `file`) を serialize する。（原典 SC-037）
- **AC-038**: `search-board` は Board coordination history から entry を index/search し、status payload は `board` scope health を返す。（原典 SC-038）
- **AC-039**: Index Health tab は `board` row を含む repo-shared scopes と per-worktree `files` / `files-docs` を同じ table で表示し、Rebuild 操作を dispatch できる。（原典 SC-039）
- **AC-040**: フロントエンド bundle は `search_project_index` / `project_index_search_results` / dedicated `index-search-root` を含み、`buildSettingsTab("index"` を含まない。（原典 SC-040）
- **AC-041**: 複数repoを含む同時10要求で heavy owner、encode、generation publishの同時数が それぞれ1を超えない。（原典 SC-041）
- **AC-042**: Windows実機で CPU 220% / 420%、thread 2 / 4、inter-op 1、RSS 2.5 GiB、 private memory 5 GiBの各hard gateを満たす。（原典 SC-042）
- **AC-043**: 8-scope agent searchが1 runner tree、1 model load、1 query encodeで完了する。（原典 SC-043）
- **AC-044**: background中のforegroundがp95 2秒 / 最大5秒でslotを取得し、backgroundが checkpointから再開する。ready search は cold 25 秒 / warm 8 秒を満たす（Issue #4698）。（原典 SC-044）
- **AC-045**: stale searchは鮮度情報付き結果を返し、missing / corrupt timeoutは30〜31秒で 終了コード75のretryable errorを返してsilent empty successを発生させない。（原典 SC-045）
- **AC-046**: build / publish境界のkill、disk full、source変更、owner crash後も直前のhealthy generationを検索できる。（原典 SC-046）
- **AC-047**: sourceの一部変更では変更recordだけを再embeddingし、full rebuildをFR-391の 許可条件に限定する。（原典 SC-047）
- **AC-048**: probe、all-worktree status、Issue refreshの同時要求で重複Python / remote処理を 起動しない。（原典 SC-048）
- **AC-049**: Wizard、Start Work、Workspace resumeでFR-395のGit process上限を満たす。（原典 SC-049）
- **AC-050**: 15分soakでterminal input / echoがp95 100 ms / p99 250 ms / 最大1秒、 `SelectProjectTab`がp95 500 ms / 最大2秒を満たし、WebSocket disconnect、lossless drop、orphan runner、破損したactive generationが0件である。（原典 SC-050）
- **AC-051**: runtime pollがp95 50 ms / 最大100 msで、Windows diagnosticsがlauncherと native childを1 logical jobとして正しく集計する。（原典 SC-051）
- **AC-052**: legacy indexを検索可能なままlazy migrationし、起動直後の一斉rebuildがない。（原典 SC-052）
- **AC-053**: real NumPy scalar fixtureを使う2-scope `search-multi`が1 query encodeで成功し、 precomputed query embeddingの全scalarがnative `float`である。（原典 SC-053）
- **AC-054**: healthy storeへinjected query failureを与えても`corrupt`/`INDEX_NOT_READY`にならず、 error reasonは固定上限内でvector値を列挙しない。（原典 SC-054）
- **AC-055**: held first search中のA→B→C deterministic frontend testでbackend sendはAとCの2件、 visible resultはCだけになる。（原典 SC-055）
- **AC-056**: real runner smoke、Python focused/full、frontend focused/full、SPEC #3170 combined-load Playwrightとfresh GUI確認がPASSする。（原典 SC-056）
- **AC-057**: 長い Discussion TODO 内に同一の見出しだけを持つ chunk が複数あっても Chroma upsert に duplicate ID を渡さず、discussions index の rebuild と search が成功する。（原典 SC-057）
- **AC-058**: cold isolated HOME で remote Issue refresh が遅延しても、browser URL と HTTP 200 はその remote latency から独立して先に利用可能になる。（原典 SC-058）
- **AC-059**: managed hook assets と daemon endpoint の front-door 契約、frontend-ready 後の background index status / refresh、remote failure の fail-open warning は維持される。（原典 SC-059）
- **AC-060**: Given an Issue or SPEC scope is missing or corrupt and the caller disables blocking automatic build, when canonical semantic search runs, then coordinated repair is queued before typed retryable `INDEX_NOT_READY` is returned; the call does not wait for repair and does not report silent empty success.（原典 AS-19.1 (US-12)）
- **AC-061**: Given the interactive runner cannot spawn, its transport is unavailable, it emits no structured terminal outcome, or it exceeds 30 seconds, when the attempt completes, then the entire process tree is terminated and reaped and the consumer receives typed retryable `SEARCH_UNAVAILABLE`. A healthy-store query failure remains typed non-retryable `SEARCH_FAILED` and never starts repair.（原典 AS-19.2 (US-12)）
- **AC-062**: Given a runner exits non-zero after emitting progress on stderr and a structured diagnostic on stdout, when the result is classified, then structured stdout is authoritative and bounded backend diagnostics remain available for logs; progress text is not promoted into a user-facing protocol field.（原典 AS-19.3 (US-12)）
- **AS-20**: F records の同一 canonical tree と N worktree を初期化したとき、base embedding compute は1回であり、identical worktree の overlay compute は0である。各 worktree が1件だけ異なる場合の総 compute は unique base inputs と unique overlay inputs の和に比例し、N × F にならない。（原典 AS-20 — Shared base cost）
- **AS-21**: 別 worktree、別 path、または後続 generation が同じ exact embedding input を要求したとき、compatible Embedding CAS entry を再利用する。path を含む payload が変わる rename は別 input として扱う。（原典 AS-21 — Exact payload reuse）
- **AS-22**: base file を削除すると tombstone が旧 path を完全に隠す。rename は旧 path tombstone と新 path upsertとして atomic view に公開され、旧 path は結果へ戻らない。（原典 AS-22 — Delete and rename）
- **AS-23**: file policy により record が Files と FilesDocs の間を移動しても、両 scope は同じ Worktree View head で切り替わり、二重結果または一時的欠落を公開しない。（原典 AS-23 — Scope movement atomicity）
- **AS-24**: query embedding は1回だけ計算し、overlay と pinned base を同じ raw distance contract で検索する。完全な Shadow Set で base を除外し、必要件数が揃うまで base candidate を有界に backfillし、union後に match mode、dedup、ranking、limit、最終 distance rounding を適用する。（原典 AS-24 — Search merge correctness）
- **AS-25**: canonical ref が移動して新 base が公開されても、既存 Worktree View は rebase が verified になるまで旧 base generation を pin し、base と overlay の incompatible pair を混在させない。（原典 AS-25 — Pinned base stability）
- **AS-26**: staging、base publish、overlay publish、view head replace の各境界で crash、disk full、corrupt artifact が発生しても partial viewを公開しない。reader は compatible active view、previous view、healthy legacy index、typed `INDEX_NOT_READY` の順に選択する。（原典 AS-26 — Crash and corruption fallback）
- **AS-27**: pre-Phase-71 binary と Phase-71 binary が同じ repo / runtime を利用しても、legacy action は legacy layout semantics を維持し、v2 は明示 protocol のみで有効になる。旧 reader は v2 headをdowngradeせず、新 reader は incompatible viewをopen/resetしない。（原典 AS-27 — Mixed-version safety）
- **AS-28**: active / previous view、その base / overlay closure、reader lease、migration / continuation が参照する artifact は年齢や disk pressureで削除しない。unreferenced staging / quarantine だけをTTL後に削除し、Windows delete failure は後続 sweep で再試行する。（原典 AS-28 — Reachability GC）
- **AS-29**: 同一 target へ quiet period 中または running 中に多数の変更が到着しても、target state は1件に畳まれ、running 中は follow-up dirty state 1件だけを保持する。event ごとの runner、thread、queue entryを作らない。（原典 AS-29 — Edit storm coalescing）
- **AS-30**: build と `search-multi` が同時に要求されても model load / document encode / query encode を行う logical runner tree はhost全体で最大1本である。interactive search は最大16 document境界でbackgroundをyieldさせ、完了後backgroundは同じ staging / CAS checkpointから再開する。（原典 AS-30 — Search heavy admission）
- **AS-31**: upgrade直後はhealthy legacy indexを提供し続け、base migrationはrepo単位で1件、overlay migrationはworktree target単位でcoalesceする。verified Worktree View のatomic publish前にlegacyを削除せず、起動時のN worktree eager rebuildを発生させない。（原典 AS-31 — Lazy additive migration）
- **AS-32**: status / probe はread-onlyでrunnerを起動しない。startup、Agent launch、search、manual rebuild、repair、将来の watcher はrunnerを直接spawnせずRefresh Brokerへintentを送る。（原典 AS-32 — Read-only status and unified entrypoints）
- **AS-33**: Windows / POSIX diagnostics はlogical runner treeのCPU、RSS / private memory、queue、coalesce、heavy owner、base / overlay / CAS hit、search preemption、GUI dispatch / search latencyを報告し、Phase 70 NFRのhard gateを自動判定できる。（原典 AS-33 — Observable resource gate）
- **AC-063**: 20 worktree × 8 base records、各worktree 1 unique changeのfake-model testでcomputed embeddingsは8 + 20以下であり、160にならない。identical overlayと2回目refreshはcompute 0である。（原典 SC-060）
- **AC-064**: delete、rename、low-score overlay shadow、shadowed top-k backfill、all-terms、Files / FilesDocs移動のdifferential search testで旧path / base text漏出と重複が0件である。（原典 SC-061）
- **AC-065**: base / overlay / view publish各境界のkill・disk-full・corruption・model/schema mismatchでactive / previous / legacy fallbackが成立し、partial viewを0件とする。（原典 SC-062）
- **AC-066**: pre-Phase-71 actionとv2 actionを同じruntimeで実行するmixed-version testで双方のlayoutが破壊されず、v2は明示protocolなしに有効化されない。（原典 SC-063）
- **AC-067**: 1,000 dirty eventsのdeterministic testでquiet中startは0、running中follow-upは1以下、queue depthはdistinct target数以下、同target concurrent runnerは0である。（原典 SC-064）
- **AC-068**: concurrent build / search testでheavy active maxは1、query encodeは1、interactiveはPhase 70 deadline内にslotを取得し、backgroundはcheckpointから再開する。（原典 SC-065）
- **AC-069**: reachable GC、reader lease、shared base、worktree削除、quarantine TTL、Windows delete retryのtestでreachable generationの削除は0件である。（原典 SC-066）
- **AC-070**: 4 Agent / 2 repo / large projectの15分自動soakとWindows headed 30分soakでPhase 70 CPU / memory / latency gate、WebSocket disconnect 0、lossless drop 0、orphan runner 0、corrupt view 0を満たす。（原典 SC-067）

### #7007 設計項目からの統合（2026-12-05、バッチ B17）

- **AC-071**: 意味検索の埋め込みが端末ローカルで作られ（モデル intfloat/multilingual-e5-base、ベクトルは ChromaDB のローカル保存 chroma.sqlite3、書き込みは Python ランナー経由）、外部の埋め込み API への送信が発生しない。（検証方法：実装確認）（#7007 項目184）

### #4840 AC-9 revised contract（PM decision d99f71c6-71ae-4f66-a201-fe4d1e3f3942）

- **AC-4840-9'**: finite quantum は既存16-document cooperative checkpoint を主機構、Rust hard deadline を backstop とする。backstop 後も次回の continuation が継続可能でなければならない。（原典 AC-9'）
- **AC-4840-9''**: 既知の budget interruption と crash を区別する。選択した方法と理由を #4840 に記録し、判別不能なら既存 repair stop を維持する。（原典 AC-9''）

## 非機能要件

- **NF-001**: heavy runner treeはhost全体で常時1本以下とする。（原典 NFR-001 — Resource isolation）
- **NF-002**: Windowsの1 logical coreを100%とした5秒平均で backgroundは 220%以下、interactiveは420%以下とする。（原典 NFR-002 — CPU budget）
- **NF-003**: logical heavy runner treeはRSS 2.5 GiB以下、private memory 5 GiB以下とする。（原典 NFR-003 — Memory budget）
- **NF-004**: foreground slot取得はp95 2秒以下 / 最大5秒とする。ready な index 検索は、model 初期化（依存 import と weight load）を含む cold を 1 回 25 秒以下、 それを除く warm を 1 回 8 秒以下とする（Issue #4698。定義と根拠は後段の Issue #4698 節）。（原典 NFR-004 — Search latency）
- **NF-005**: terminal input / echoはp95 100 ms以下、p99 250 ms以下、 最大1秒、`SelectProjectTab`はp95 500 ms以下、最大2秒とする。（原典 NFR-005 — Interaction latency）
- **NF-006**: runtime health pollはp95 50 ms以下、最大100 msとする。（原典 NFR-006 — Poll budget）
- **NF-007**: 15分 soakでWebSocket disconnect、lossless drop、orphan runner、 破損active generationを0件とする。（原典 NFR-007 — Reliability）
- **NF-008**: 8-scope検索でもrunner tree、model load、query encodeを 各1回とし、scope数に比例したprocess / thread / memory fan-outを禁止する。（原典 NFR-008 — Search scalability）
- **NF-009**: Git subprocessはbranch、session、intake数に比例して増加せず、 FR-395の固定上限を満たす。（原典 NFR-009 — Git scalability）
- **NF-010**: 既存CLI action、GUI client、legacy indexを維持し、追加fieldを 理解しないclientも従来の成功payloadを処理できる。（原典 NFR-010 — Compatibility）
- **NF-011**: healthy indexに対するquery/runtime contract failureは30秒repair deadlineへ入らず、runner終了後ただちにtyped errorとなる。（原典 NFR-011 — Failure latency）
- **NF-012**: 1 surfaceから同時に起動するsemantic search processは1以下、 queued intentは最新1件以下とする。（原典 NFR-012 — Request boundedness）
- **NF-013**: 同じbaseとD件以下の固有差分を持つN worktreeのembedding computeはunique base inputs + unique overlay inputsに比例し、N × base record countに比例しない。（原典 NFR-011 — Worktree scalability）
- **NF-014**: queue stateとrunner start数はdirty event数ではなくdistinct target数に比例し、同一targetのrunning ownerは常時1以下である。（原典 NFR-012 — Refresh boundedness）
- **NF-015**: publish / migration / recoveryの全境界でdeleted、shadowed、旧scope recordの漏出、同一logical pathの重複、partial base/overlay viewを0件とする。（原典 NFR-013 — Search consistency）
- **NF-016**: Phase 70のCPU、memory、thread、foreground acquisition、warm search、interaction latency hard gateをquery encodeを含む全model workへ適用する。（原典 NFR-014 — Resource governance）
- **NF-017**: pre-Phase-71 reader / actionのlegacy availabilityを維持し、upgrade直後のeager rebuild、shared head downgrade、incompatible collection resetを禁止する。（原典 NFR-015 — Compatibility）

## 設計

末尾の Issue 別 Addendum の契約要約（受け入れ基準は各 owner Issue が正本）：

- **#3815（2026-08-31、normative）**：`issues` scope の公開 health が `healthy=false` または `repair_required=true` で、理由が `source_cache_changed` または indexed document shortage の場合、その generation は canonical duplicate preflight の検索結果として信頼しない。automatic repair が許可されれば coordinated repair admission を経て fresh generation を再検索し、期限内に完了しなければ affected scope・positive retry delay・waited duration を持つ retryable `INDEX_NOT_READY` を返す。interactive search は repair を一度だけ queue し、古い結果を返さず typed not-ready を即時に返す。TTL 期限切れのみの healthy scope は既存 stale-while-revalidate 契約を維持する。埋め込みモデル、ranking、files/files-docs v2 layout、Phase 71 Refresh Broker、host-wide heavy lease、GUI surface は変更しない。
- **#4205**：キャッシュ未同期の空 build を成功として公開せず、同じ読み取り snapshot から投入件数と fingerprint を生成する。再構築の実件数と期待件数を比較し、残る count_mismatch は失敗とする。同一状態での自動試行は1回を上限とし、手動 repair まで停止状態と理由を保持する。issues runner に実行時間の上限を設け、失敗や取消後も lease を返す。健全な manifest がある場合は incremental を選び embedding 再利用 helper へ接続する。受け入れは #4205 本文 AC-1〜6 とコメント 5611663823 の AC-7〜10。
- **#4298（2026-09-14）**：core index watcher には production caller が無い（前提の明記）。macOS では worktree index watcher は native FSEvents stream に worktree-root target directory の除外を登録してから開始し、除外の install 失敗時は watcher 起動を失敗させる。diagnostics.cpu は host_cpu（fseventsd snapshot、sample_count、sample_interval_ms、任意 warning）を追加し、同一 PID が3回すべて有限 CPU 100 超の場合だけ warn する。Spotlight 除外は owner 管理の設定であり、README 英日両言語に案内を置く。受け入れは AC-1〜AC-4（AC-4 は #3882 へ移管された timing-test を除く新条件）。
- **#4681**：watcher テストの OS 配送期限除去。target 除外は実 FSEvents API への root/target 除外登録成功と Start 前の順序を直接検証する。製品動作や timeout 延長は対象外。
- **#4698（normative）**：one-shot search の所要時間目標。Cold（公開 search attempt 全体）は1回25秒以下（`route:search`）、Warm（model 初期化時間を差し引いた残り）は1回8秒以下（`route:search.warm`）。runner の `search-multi` 成功 payload は加算 field `model_load_ms` を返し、旧 runner では warm sample を記録せず値を捏造しない。NFR-004 の foreground slot 取得 p95 2秒 / 最大5秒は別指標として維持する。受け入れは #4698 AC-1〜AC-5。
- **#4861（normative）**：sentence-transformers を 5.6.0 に固定し、検索 runtime の最低 Python を 3.10 とする。bootstrap 候補から 3.9 を除外する。pin、bootstrap 判定、診断、境界テスト、README は同一配送とする。chromadb/portalocker pin、モデル ID/revision、既存 index 形式、検索意味論は変更しない。
- **#4840（normative）**：background refresh の自己再投入禁止と有限資源契約。refresh 完了通知は read-only status projection のみを行い、startup bootstrap / new desired epoch / automatic repair を再投入しない。host refresh claim は同時1件、background claim は60秒 quantum を上限とし、background settle 後に claim 実行時間と同長の休止を設ける（長期占有率50%以下）。AC-9' として finite quantum は既存16-document cooperative checkpoint を主機構、Rust hard deadline を backstop とする。受け入れは #4840 AC-1〜6 / 8〜10（AC-7 / AC-11 は PM decision で取り下げ）。
- **#5611**：FR-390 の実装補足。Windows の staging→generation rename は os5/os32 のみ最大1.03秒待って再試行し、上限超過は旧 active pointer と元 error 本文を保持する。
- **#6728**：FR-390 / FR-422 retention の精緻化。publication 時に scope は新しい active と直前 generation のみを保持し、未参照の完了 artifact は zero budget で回収する。live reader / pin は保護し、到達可能なデータはサイズによらず保持する。10GB whole-host 目標は観測基準であり live data の eviction 権限ではない。
- **#6956**：failed background refresh の不変入力への自動再 claim 禁止（要件本体は FR-6956）。cooperative budget yield は continuation であり failed rebuild ではない。Runtime namespace GC は共有の cross-platform lock-contention classifier を使う。
- **#6979**：Incremental refresh performance and background I/O、content-addressed file records、immutable Issue record membership、resident refresh contract、Windows background resource contract 等の slice 群。owner の受け入れ基準（changed-only writes、matched one-hour trace で writes 1/10 以下かつ refresh p95 5秒以下、refresh 中の Monitor/GUI deadlines）が正本であり、File / Issue の record reuse slice は配送済みだが AC-2 / AC-3 は未測定のまま保持される（2026-11-12 記録）。Windows background mode では FR-385 を保つため background mode 進入後に Below Normal を適用し、CPU class 0x4000 と I/O priority 0 を同時に満たす。

## 依存仕様

- 検索ランタイムの前身：#1927（Search runtime）+ #1928（Phase 8 index lifecycle）を本仕様へ統合済み。
- Knowledge Bridge / Index Window（#3170）：consumer UX と project open responsiveness の owner。
- Workspace / Start Work（#2359）：`works` semantic scope の cross-reference（US-80/US-81）。
- GWT CLI（gwt-cli）：`gwtd search` family が流用する検索実装の公開面。
- スキルシステムとフック（skill-system-and-hooks）：gwt-search 等の検索系 skill の配布面。
- 計測・診断の残件：#4527（T-IDX-398 / T-IDX-399 の分離先）。
- 実行 owner Issue 群：#3772（Phase 71）、#3815、#3882、#4205、#4298、#4305（host-pressure）、#4527、#4681、#4698、#4840、#4861、#5611、#6728、#6956、#6979。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #1939 から転記。原典はコメント格納型（2026-11-12 再投稿）。SC/AS→AC の通し対応づけと NFR の重複番号の出現順対応づけを行い、対応は転記注記に記録した。2026-07-28 amendment request の取り込み済みを照合して転記注記に記録した。末尾 Addendum 群は契約要約として設計節へ転記した。
- 束ね記録（2026-12-04、#8148 第29弾）: Issue #1927（SPEC-9: インフラ）の US-8（検索ランタイムコントラクトの回復、SEARCH ドメイン）を本仕様へ束ねた。根拠は #1927 自身のドメイン分割コメントで、配分先として #1939 が明示されており、本仕様の目的節にも「#1927 の Search runtime 部分と #1928 の Phase 8 index lifecycle を統合した SEARCH ドメイン SPEC」と明記されている。#1927 の残りの US も全て後継が確定している（US-1 は release-flow、US-2 は docker-devcontainer-ui、US-3〜US-7 は skill-system-and-hooks へ束ね）。
- 束ね記録（2026-12-04、#8148 第29弾）: Issue #1928（SPEC-10: プロジェクトワークスペース — 初期化・クローン・マイグレーション）の Phase 8（index lifecycle、FR-017〜FR-029。ChromaDB、watcher、e5、index lifecycle）を本仕様へ束ねた。根拠は #1928 自身のドメイン分割コメントで、配分先として #1939 が明示されている。#1928 の US-1〜US-5（ワークスペース初期化の CORE-TUI ドメイン）は workspace-initialization（#1934）へ束ね済みであり、#1928 の範囲は全て後継が確定した。#1928 は COMPLETED クローズされたもので、不採用ではない。
- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B17 として、項目184 を統合し、FR-427・AC-071 を追記した。対応表は specs/MIGRATION.md を参照。
- v2 r1（2026-12-08、#8149）：原典（Issue #1939 のコメント 6812990179 / 6812990435 / 6812990618 / 6812990868）の現行版に ID つきで定義されていながら v1 に無かった 164 件を原文のまま追加した（Phase 35〜60 の FR-156〜FR-289 が 134 件、2026-07-04 Index Window Follow-up の FR-365〜FR-370 が 6 件、Phase 69 の FR-371〜FR-378 が 8 件〔原典の Phase 70 優先の注記つき〕、Phase 71 の AS-20〜AS-33 が 14 件、Issue #4840 の AC-9 revised contract が 2 件〔AC-4840-9' / AC-4840-9''〕）。原典の行の折り返し位置で切り詰められていた 46 件（FR-379〜FR-401 のうち 23 件、AC-041〜AC-056 のうち 13 件、NF-002〜NF-012 のうち 10 件）の本文を原典の全文へ差し替えた。転記注記の「欠番あり」を事実（原典の欠番は FR-290〜FR-364）に直した。既存 ID の付け替えはない。
