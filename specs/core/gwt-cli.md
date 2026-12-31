---
id: gwt-cli
title: GWT CLI — dual-mode binary、gwt hook、GitHub workflow parity
area: core
version: 4
revision: 2
status: current
depends_on: []
issues:
  - 1942
supersedes_issues:
  - 1942
---

# GWT CLI — dual-mode binary、gwt hook、GitHub workflow parity

> 転記注記：出典は Issue #1942 のコメントに再投稿された SPEC 本体（2026-11-14 再投稿、`artifact:spec`）。本体には本体部（US-1〜US-12、FR 群 A〜F、SC-1〜SC-10）と、日付付き Follow-up / Amendment が積み重なっている。原典の FR-001〜FR-110 と FR-3693 / FR-4309 / FR-4319 / FR-4488 は原典 ID を保持する（原典に欠番あり）。原典の成功基準 SC-1〜SC-10 は AC-001〜AC-010 へ、SC-021〜SC-034 は AC-011〜AC-024 へ、US-15 の無番号 Success Criteria は AC-025〜AC-028 へ、Follow-up の受け入れシナリオ（Windows native-close、#4309、#4488、#3693、#4319）は AC-029〜AC-036 へ対応づけた。原典のチェック付き AC（AC-4309-1 等）は AC-031〜AC-036 へ含め、チェック欄は持ち越さない。原典に非機能要件の独立節はないため、非機能要件は「なし」と明記する。
>
> 差異注記（2026-07-28 棚卸し記録、コメント c9）：FR-029 の「`gwt issue create --title ... -f ...` は live write を行う」という argv 形式は、現行の JSON-envelope 方針と乖離している。develop 現行の gwtd 入力契約は stdin JSON envelope のみで、argv は transport 選択以外拒否され、登録は `issue.create` / `issue.comment` JSON operation に統一されている。二重モード binary の設計自体は develop でも有効で乖離は FR-029 の文言に限定されるため、原文どおり転記した。
>
> 状態注記（US-14 の後継）：US-14（Headless / Browser-only launch）と 2026-05-20 Amendment は、2026-05-28 Amendment により SPEC #2920（Tray-only Browser Front Door）へ supersede された。FR-093 / FR-094 / FR-101 は #2920 で削除、FR-095〜FR-097 / FR-099 / FR-100 は #2920 で再定義、FR-098 は #2920 で維持。本仕様の他範囲（CLI dual-mode、hook ファミリー、parity、guardrail、family split、Windows subprocess 抑制）は影響を受けず継続する。

## 目的と対象範囲

`gwt` バイナリが TUI 起動と CLI 実行の二重モードを持ち、`gwt hook` サブコマンドファミリーで hook 機能を提供し、GitHub workflow の canonical surface として `gwt issue` / `gwt pr` / `gwt actions` を提供する CLI 契約を定める。あわせて、Windows 配布における front door の subsystem 契約、CliCommand の family 分割、`gwtd search` family と未知コマンド誘導、read-only GitHub CLI（#4309）、権限拒否 stderr の真実性（#4488）、誤った base の PR 復旧（#3693）、一時ファイル操作（#4319）を扱う。

## 対象外

- clap 導入（現行の手書き argv parser を維持。将来 migration は別 SPEC）。
- `gwt worktree *`、`gwt agent *` の実装（予約名前空間のみ、実装は各ドメイン SPEC に委譲）。
- hook の network 送信機能（forward hook は現状ローカル forward のみ）。
- hook config のユーザー編集 UI。
- shell completion スクリプト生成。
- `gwt issue` / `gwt pr` / `gwt actions` の内部 transport の固定（canonical surface は CLI contract であり、transport は follow-up refactor で変更可能）。
- #4309 amendment の範囲外：新規 mutation operation、budget cost accounting、GUI 変更。
- #4488 amendment の範囲外：identity gate 免除、monitor lifecycle/control operation、UI 変更、index repair。
- #3693 amendment の範囲外：merge operation、branch 削除、PR 作成/edit/Ready gate の弱体化、PM-only restrictions、GUI 変更、無関係な Host bridge failure の修復（repairs of unrelated Host bridge failures）。
- #4319 amendment の範囲外：cd policy、interpreter sandboxing、custom allowlist 設定、tool artifact 出力ディレクトリ変更。

## 用語

- **front door**：ユーザー／自動化が gwt へ入る単一入口。Windows では `gwt.exe` が GUI / CLI、`gwtd.exe` が headless automation を担う。
- **JSON envelope**：gwtd の stdin JSON による operation 入力契約。現行の canonical な write 経路。

## 振る舞い

- US-1: dual-mode 起動（P0、IMPLEMENTED）。`gwt` は引数で TUI / CLI を分岐する。
- US-2: サブコマンド規約（P0）。動詞→名詞→任意の階層、help は同順。
- US-3: `gwt hook` サブコマンドファミリー（P0）。
- US-4: settings.json 生成の更新（P0）。hook 呼び出しを `gwt hook` 形式で生成する。
- US-5: 既存 .mjs スクリプトの廃止（P1）。
- US-6: グローバルフラグ（P1）。
- US-7: 終了コード規約（P1）。
- US-8: 将来拡張余地（P2）。
- US-9: `gwt issue` parity（cache-first）（P0）。
- US-10: `gwt pr` / `gwt actions` parity（live-first）（P0）。
- US-11: GitHub CLI guardrail activation（P0、phase-gated）。
- US-12: CLI family boundary を独立して保守できる（P1）。
- US-14: Headless（browser-only）launch（P1）。2026-05-28 Amendment で SPEC #2920 へ supersede。
- US-15: `gwtd search` family（P0）。検索系 skill 名と subcommand の対応を他ファミリーと一貫させ、Python runner 直接呼び出しという例外構造による誤用クラスを構造的に消滅させる。未知 verb は exit 2 + did-you-mean を返す。

### Edge Cases（原典）

- **Windows**: `gwt hook` は PowerShell と cmd の両方から呼ばれる。stdin JSON 読み込みと終了コードの伝播が両方で正しく動くこと。
- **gwt バイナリが PATH にない**: hook 生成時に `which gwt` で確認し、見つからなければ `cargo run -p gwt-tui --` へフォールバックするか、明示的なエラーメッセージを出す (ユーザーが `npm install -g gwt` を実行するまで hook は非機能扱い)。
- **stdin が空**: hook イベントで stdin が空の場合、panic せず exit 0 (安全側)。
- **巨大な stdin**: Claude Code は command 引数を JSON に含める。MB 単位の入力でも OOM しない (ストリーミングではなく一度読みで OK)。
- **Hook event 名の大小文字**: Claude Code は `PreToolUse` (PascalCase) を送る。`gwt hook runtime-state` はこれを case-insensitive に受ける。
- **同時実行**: 並列で同じ runtime-state path に書き込む場合は atomic rename で競合回避 (現行 shell と同等の挙動)。
- **`forward` hook の owner 分離**: 本 SPEC では `HookKind::Forward` と initial handler surface を追加した。registration target、loopback-only transport、managed hook registration、non-gwt session の silent no-op 挙動は follow-up SPEC-2022/#2022 が owner で、PR #2082 と #2609 により実装・文書化済み。
- **block hook の matcher**: `block-bash-policy` は Bash コマンド文字列を解析するため matcher は `Bash` 固定。Edit / Write / 他の Claude Code tool イベントは検査対象ではない。Bash 以外の経路で worktree 外を変更されるリスクは本 SPEC スコープ外 (Claude Code 側の permission 機構で別途防御する想定)。
- **`block_git_dir_override` の防御範囲**: 環境変数経由 (`GIT_DIR=...`, `env GIT_DIR=...`, `export GIT_DIR=...`, `declare -x GIT_DIR=...`) のみ block する。`git --git-dir=...` flag 形式は Node 実装互換のため allow。flag 形式も封じたい場合は follow-up SPEC で別 hook を追加する判断とする。
- **Issue/SPEC read の鮮度**: `gwt issue view/comments/linked-prs` は cache-first を正とするが、`--refresh` は必ず live fetch を優先する。
- **PR / review-thread / Actions log の鮮度**: `gwt pr checks`、`gwt pr review-threads`、`gwt actions logs/job-logs` は stale cache を避けるため live-first とする。
- **Guardrail rollout 順序**: GitHub CLI policy は parity 完了と同じ change set でのみ有効化できる。replacement がない workflow を先に block する intermediate release は禁止。

## 機能要件

### FR 群 A: dispatch 層

- **FR-001**: `gwt` バイナリは argv[1..] の最初の要素で TUI/CLI を分岐する。分岐ロジックは `should_dispatch_cli()`（既存）に集約される。
- **FR-002**: CLI モードでは terminal raw mode を一切触らず、stdout/stderr/stdin を通常の process I/O として扱う。
- **FR-003**: `--help` と `-h` は任意階層で動作し、該当階層のサブコマンド一覧とフラグを表示する。

### FR 群 B: サブコマンド規約

- **FR-010**: トップレベル動詞は `issue`, `pr`, `actions`, `hook`、（予約: `worktree`, `agent`, `search`）。動詞はアルファベット順、ヘルプも同順で一覧する。
- **FR-011**: 第二階層は名詞（例: `spec`, `review-threads`, `block-bash-policy`）。
- **FR-012**: 第三階層は任意（例: `gwt issue spec create`、`gwt pr review-threads reply-and-resolve`）。
- **FR-013**: フラグは `--long-form` を正、`-s` は最頻出のみ短縮形を提供（例: `-f` for `--file`）。
- **FR-014**: 未知サブコマンドは exit 2 + stderr に usage、stdout は空にする。

### FR 群 C: hook サブコマンド

- **FR-020**: `gwt hook runtime-state <event>` — stdin を読まず、`$GWT_SESSION_RUNTIME_PATH` に status JSON を atomic write する。event 名は `PreToolUse`, `PostToolUse`, `SessionStart`, `Stop`, `UserPromptSubmit` を受け付ける。
- **FR-021**: `gwt hook block-bash-policy` — stdin JSON から `tool_name`, `tool_input.command` を取り、branch policy / cd policy / file-op policy / git-dir policy / GitHub CLI policy を順に評価し、最初の block 判定を返す。
- **FR-022**: `block-bash-policy` は既存 Node 実装互換の branch policy を保持し、interactive rebase against `origin/main`、branch switching、destructive `git branch`、`git worktree` をブロックする。
- **FR-023**: `block-bash-policy` は worktree 外への `cd` と、worktree 外への `mkdir`, `rmdir`, `rm`, `touch`, `cp`, `mv` をブロックする。
- **FR-024**: `block-bash-policy` は `GIT_DIR=` / `GIT_WORK_TREE=` の env override をブロックする。`git --git-dir=...` flag 形式は Node 実装互換のため allow とする。
- **FR-024a**: `block-bash-policy` は direct `gh issue ...`、`gh pr ...`、`gh run ...` を canonical agent workflow と見なさず block する。
- **FR-024b**: `block-bash-policy` は `gh api ...` のうち Issue/PR/review-thread/actions-log resource を読む・作成・更新する command も block する。対象には REST endpoint の `/issues`, `/pulls`, `/issues/comments`, `/pulls/comments`, `/pulls/reviews`, `/actions/runs`, `/actions/jobs`, `/actions/jobs/*/logs` 系、および GraphQL の `issue`, `issues`, `pullRequest`, `pullRequests`, `reviewThreads`, `addComment`, `addPullRequestReview`, `addPullRequestReviewComment`, `resolveReviewThread`, `updateIssue`, `updatePullRequest` など workflow graph を触る操作を含む。
- **FR-024c**: GitHub CLI policy が block を返す場合、stop reason は concrete `gwt` alternative を案内しなければならない。Issue/SPEC read は `gwt-search`、`~/.gwt/cache/issues/`、`gwt issue view`、`gwt issue comments`、`gwt issue linked-prs`、`gwt issue spec ...`。Issue write は `gwt issue create/comment`。PR workflow は `gwt pr current/view/comment/reviews/review-threads/checks`。Actions log は `gwt actions logs/job-logs` を案内する。
- **FR-024d**: `gh auth ...`, `gh repo ...`, `gh release ...` など Issue/PR/workflow resource を触らない GitHub CLI command は allow のままとする。
- **FR-024e**: GitHub CLI policy は parity-gated でなければならない。ある `gh` workflow を block する change set は、同じ change set でそれを代替できる `gwt issue` / `gwt pr` / `gwt actions` surface を ship しなければならない。replacement が無い intermediate release は許可しない。
- **FR-025**: `gwt hook forward <target>` — stdin JSON を `<target>` に forward する（現行 gwt-forward-hook.mjs のポート）。将来の gwt-tui 連携 webhook 用。
- **FR-026**: どの hook も block 判定時は stdout に `{"decision":"block","reason":"...","stopReason":"..."}` を書き、exit code 2 で終了する。許可時は exit 0、stdout 空。
- **FR-027**: hook 実行は side-effect 最小化。ファイル書込は runtime-state のみ。他の hook は判定だけ行う（読み取り専用）。

### FR 群 D: GitHub workflow parity

- **FR-028**: `gwt issue view <number>`、`gwt issue comments <number>`、`gwt issue linked-prs <number>` は cache-first とし、`--refresh` 指定時のみ live fetch を優先する。
- **FR-029**: `gwt issue create --title ... -f ...` と `gwt issue comment <number> -f ...` は live write を行い、成功後に `~/.gwt/cache/issues/` を同期更新する。（転記注記：本項の argv 形式は現行 JSON-envelope 方針と乖離。冒頭の差異注記を参照）
- **FR-030**: `gwt pr current`、`gwt pr view <number|url>`、`gwt pr comment <number> -f ...`、`gwt pr reviews <number>`、`gwt pr review-threads <number>`、`gwt pr checks <number>` は live-first とし、stale cache を正のソースにしない。
- **FR-031**: `gwt pr review-threads reply-and-resolve <number> -f ...` は live mutation で reply と resolve を一体で実行できる。
- **FR-032**: `gwt actions logs --run <id>` と `gwt actions job-logs --job <id>` は always live fetch で log を返す。
- **FR-033**: canonical user-facing GitHub workflow は `gwt issue` / `gwt pr` / `gwt actions` とし、internal transport として GitHub app / `gh` / direct HTTP を使うかは user-facing contract に含めない。

### FR 群 E: settings 生成

- **FR-040**: `crates/gwt-skills/src/settings_local.rs` は `.claude/settings.local.json` と `.codex/hooks.json` を生成する際、Node/shell 依存の代わりに `gwt hook <name>` を出力する。
- **FR-041**: runtime-state hook の正規形は `<absolute-bin> hook runtime-state <event>` とし、`GWT_MANAGED_HOOK=runtime-state` prefix は新規生成では使用しない。managed 判定は command 形状で行う。
- **FR-042**: PowerShell 環境（Windows）でも同じ `gwt hook` 呼び出しを生成し、`posix_runtime_hook_command` / `powershell_runtime_hook_command` の分岐を削除する。
- **FR-043**: 既存の .mjs 参照が hook config に残っていた場合、次回生成で自動的に `gwt hook` 形式に置き換わる（idempotent）。
- **FR-044**: 既存の 4 本構成（`block-git-branch-ops`, `block-cd-command`, `block-file-ops`, `block-git-dir-override`）や旧 marker 付き runtime command が hook config に残っていた場合、次回生成で `block-bash-policy` と marker なし runtime command へ置き換わる。

### FR 群 F: グローバルフラグと exit code

- **FR-050**: `--json` を `gwt` トップレベルまたは任意サブコマンドの最初の引数として受け取れる（両方対応）。
- **FR-051**: `--verbose` は RUST_LOG=info 相当のログを stderr に出す。
- **FR-052**: `--quiet` は stdout/stderr の情報メッセージを抑制し、エラーと明示的な出力のみ残す。
- **FR-053**: `--no-color` は ANSI エスケープを省略する。環境変数 `NO_COLOR=1` も同等に尊重する。
- **FR-054**: exit code は: 0=success, 1=domain error（spec not found, api error 等）, 2=usage/block, 130=Ctrl+C（SIGINT）。
- **FR-055**: top-level CLI dispatch は global flag handling、top-level verb selection、shared exit-code/error normalization に限定し、family-specific parsing/execution は dedicated module に属さなければならない。
- **FR-056**: shared CLI environment、IO、transport helper は狭い shared boundary に配置し、`issue` / `pr` / `actions` / `hook` family から再利用できる一方で、family 実装への逆依存を持ってはならない。
- **FR-057**: 各 command family は focused tests で個別に exercise できなければならず、root router internals や無関係な family module の import を前提にしてはならない。

### Windows front door（2026-04-27 / 2026-04-30 Follow-up）

- **FR-082**: Windows の `gwt.exe` は GUI subsystem でビルドされ、GUI route では console window を表示してはならない。
- **FR-083**: Windows の `gwt.exe` が CLI route に分岐する場合、可能な限り parent console に attach し、stdout / stderr / stdin を従来どおり使える状態にしてから `run_cli` へ委譲しなければならない。
- **FR-084**: Windows の `gwtd.exe` は console subsystem のまま維持し、hook、automation、headless CLI の出力契約を変えてはならない。
- **FR-085**: Windows の GUI route から起動される非対話 subprocess は、共通 process helper 経由で no-console/hidden 起動設定を受けなければならない。
- **FR-086**: no-console 化しても subprocess の stdout/stderr/exit status は従来通り取得し、失敗時は UI エラーまたは構造化ログへ調査可能な message を残さなければならない。
- **FR-087**: agent/shell の対話 PTY、ConPTY shim wrapper、UAC/installer UI は no-console helper の対象外とし、既存の user-interactive behavior を維持しなければならない。

### CliCommand family split（2026-05-01 Follow-up）

- **FR-088**: `crates/gwt/src/cli.rs` の `CliCommand` enum は family 別 nested enum（`Issue(IssueCommand)` / `Pr(PrCommand)` / `Actions(ActionsCommand)` / `Board(BoardCommand)` / `Hook(HookCommand)` / `Index(IndexCommand)` / `Discuss(DiscussCommand)` / `Plan(PlanCommand)` / `Build(BuildCommand)` / `Update(UpdateCommand)`）に再構成しなければならない。
- **FR-089**: 各 family enum は `crates/gwt/src/cli/<family>.rs` で `pub enum <Family>Command` として所有し、parse / run を同 module で完結させなければならない。
- **FR-090**: `run_cli` の dispatch は parent enum の variant を first-level match で family に分配し、family 内部 variant の解釈は family 側 module の第二段 match に委譲しなければならない。
- **FR-091**: family-nested 化後も全ての既存 CLI 動作（parse / dispatch / exit code / stdout/stderr 出力）は完全互換でなければならない。
- **FR-092**: `gwt --help` の出力には全 family の subcommand が並び、help 階層が family → subcommand の 2 段階で navigate できなければならない。

### US-14: Headless launch（2026-05-18 Follow-up、2026-05-28 に #2920 へ supersede）

- **FR-093**: `gwt` バイナリは引数 `serve` を `FrontDoorRoute::Headless(ServeArgs)` に解決し、wry / tao / WebView 初期化を skip して embedded server だけを serve しなければならない。（#2920 で削除）
- **FR-094**: `gwt --headless` flag は `gwt serve` と等価 alias として解釈され、同じ FrontDoorRoute / 同じ argv parse 結果を返さなければならない。（#2920 で削除）
- **FR-095**: `gwt serve` は `--bind <ip>`（default 127.0.0.1）、`--port <n>`（default 0 = random）、`--open` / `--no-open`（default `--open` = browser を自動起動）を受けなければならない。`--open` は backward compatibility のため no-op flag として残し、`--no-open` は明示的に browser auto-open を抑制する。（2026-05-20 Amendment で `--open` default false から反転。#2920 で tray-resident 文脈に再定義され、auto-open は default false に再逆転）
- **FR-096**: headless 経路でも既存 bootstrap（logging、AppRuntime、EmbeddedServer、watchers、startup checks、hook forward target setup、startup update check、project-index status check）は GUI 経路と同等に動作しなければならない。（#2920 で再定義）
- **FR-097**: headless server は browser 接続 0 でも agent / PTY を維持し、`Ctrl-C` / SIGINT / SIGTERM を受けて `app.stop_all_runtimes()` → board / workspace watchers shutdown → server shutdown を順に実行する graceful shutdown を持たなければならない。（#2920 で再定義）
- **FR-098**: embedded server は HTTP / WebSocket 全リクエストについて method / path / status / peer addr / user-agent / elapsed_ms を `tracing::info!(target: "gwt_access", ...)` で記録しなければならない。`/healthz` は `debug` に降格できる。WebSocket connect / disconnect も同 target で記録する。（#2920 で維持）
- **FR-099**: GUI single-instance lock は kind（`Gui` / `Headless`）を区別し、同一 (gwt_home, startup_dir) でも kind が異なれば並走を許可し、stderr に共存 warning を出さなければならない。同 kind の二重起動は従来通り拒否する。（#2920 で再定義）
- **FR-100**: 既存の `websocket_origin_authorized`（same-host check）と `/internal/hook-live` の bearer <redacted> は headless 経路でも維持されなければならない。新規認証層（session token / cookie / CSRF）は本 follow-up では追加しない。（#2920 で再定義）
- **FR-101**: macOS .app bundle の Finder 起動経路は従来通り GUI を開き、headless route には分岐してはならない。`should_dispatch_cli` には `serve` を追加せず、identification は `front_door_route` 側で完結させなければならない。（#2920 で削除）

### Windows GUI native-close bounded shutdown（2026-05-28 Follow-up）

- **FR-102**: GUI route の `CloseRequested` / internal `QuitApp` / `LoopDestroyed` cleanup は同じ shutdown coordinator を通り、cleanup が複数回要求されても idempotent でなければならない。
- **FR-103**: GUI native close は cleanup 開始前に bounded exit backstop を arm し、event-loop や cleanup 中の同期処理が詰まっても Windows process が無期限に残存しないようにしなければならない。
- **FR-104**: graceful path では `app.stop_all_runtimes()`、Board / Workspace projection watcher shutdown、daemon subscriber shutdown、embedded server shutdown を従来順序で実行し、PTY / agent 子孫を先に停止してから process exit へ進まなければならない。
- **FR-105**: shutdown path は開始 / 完了 / timeout を構造化ログに残し、Windows 実機で stuck close を調査できる証跡を残さなければならない。

### `gwtd search` family（2026-06-12 Amendment、US-15）

- **FR-106**: `should_dispatch_cli` は `search` をトップレベル verb として受理し、`gwt` / `gwtd` 両 binary で同一に dispatch しなければならない。
- **FR-107**: `gwtd search` は GUI と同一の検索実装（`search_project_index`）を流用し、runtime ensure・repo-hash 解決・auto-build・semantic / all_terms を CLI から透過利用できなければならない。
- **FR-108**: `gwtd search` は `--specs` / `--issues` / `--files` / `--files-docs` / `--memory` / `--board` / `--discussions` の scope flag、`--match-mode semantic|all_terms`、`--n-results <N>`、`--json` を受理し、scope flag 未指定時は GUI と同一の既定 scope merge で検索しなければならない。
- **FR-109**: 未知 verb のエラー経路は exit 2、stderr へ usage + did-you-mean（編集距離ベースの既知 verb 候補）を出力し、stdout には何も出力してはならない。
- **FR-110**: 検索系 5 skill（.claude / .codex 両系統）の正本手順は `gwtd search` とし、Python runner 直接呼び出しは「`gwtd search` が unknown command を返す旧 binary 向け fallback」として明示しなければならない。
- **FR-111**: `project_root` を受ける操作は、その値が今いる所と別のリポジトリを指す時、GitHub の読み書きと課題の手元の写しも、そのプロジェクトのものを使う。今いる所のリポジトリへ、代わりに問い合わせたり書いたりしない。指されたプロジェクトに使える GitHub のリポジトリが無い時は、理由つきの失敗にする。同じリポジトリの別の worktree や下のフォルダーを指す時は、何も変わらない。操作を始めた席の場所と権限の判定は変えない（Issue #5909）。

### #4309 amendment: read-only GitHub CLI（2026-09-14）

US-3 の read-blocking 例と parity-before-block 制限のうち、#4309 で明示承認された mutation list について supersede する。Primary Execution Owner は #4309、#4093 は reference-only、#4188 は actions.cancel の dependent owner。

- **FR-4309-1**: Allow issue view/list/status, pr view/list/checks/diff/status, run view/list/watch, REST GET and GraphQL queries; record allowed requests in the existing agent gh ledger.
- **FR-4309-2**: Block issue create/comment/close/reopen/edit/delete; pr create/edit/ready/draft/comment/merge/close/review/reopen; run rerun/cancel/delete; REST writes and GraphQL mutations. Reuse the existing API mutation-sink classifier. Messages name JSON-envelope operations, including pr.merge as ruled by the PM; operation implementation additions are outside this task.
- **FR-4309-3**: Apply normalized executable names to gh, gh.exe, absolute and relative paths. Preserve long PR/CI polling suppression.
- **FR-4309-4**: Update generated coordination guidance and gwt-verify/gwt-manage-pr (including Deliver references) to permit direct reads and require JSON-envelope mutations. Preserve Claude/Codex parity.

### #4488 amendment: truthful permission-denial stderr（2026-09-19）

Primary execution owner は #4488。ツール拒否された agent は実際の理由と実行可能な復旧手段を見なければならず、拒否のみから NeedsHuman park を推論してはならない。

- **FR-4488-1**: Permission-denial stderr uses the owning Issue's persisted autonomous phase. Only an observed NeedsHuman phase permits a parked-in-NeedsHuman assertion; an unknown state or a queued handoff does not. Preserve existing permission decisions, stdout envelope shape and exit codes.
- **FR-4488-2**: An identity denial presents workspace.update with both purpose and current_focus in the first 256 characters, and contains no stop instruction. Other denials preserve their own reason; human-judgment handoffs distinguish a queued request from a completed park.

### #3693 amendment: recover a PR with the wrong base

Primary execution owner は #3693。PR JSON operation surface の owner は本仕様であり、新規 SPEC は不要。

- **FR-3693-1**: pr.edit accepts optional params.base, including a base-only edit. Preserve title, body and add_labels editing and existing producing mutation authority. Reject empty base and edits with no supported fields.
- **FR-3693-2**: pr.close accepts required params.number and optional params.comment. A supplied comment is preserved as the closure reason. Closing does not produce a releaseable change and must remain available without fresh verification or producing mutation authority, just like existing PR containment operations. Do not delete a branch.
- **FR-3693-3**: register and expose both operations through the JSON/CLI contract; remove the PM capability declaration that pr.close is missing when it becomes implemented.

### #4319 amendment: temporary file operations

Primary execution owner は Issue #4319。file-operation hook は、任意の外部ファイルシステムアクセスを許可することなく、agent が検証成果物を保存し harness scratchpad を使えるようにしなければならない。

- **FR-4319-1**: Allow mkdir, rmdir, rm, touch, cp and mv operands inside the worktree or strictly below the OS temporary directory (TMPDIR/platform temp, and /tmp or /private/tmp on Unix), including session scratchpads. The temporary root itself remains protected.
- **FR-4319-2**: Resolve existing symlinks and parent traversal before granting an exception. Paths outside the allowed roots remain denied, including home, other projects and system paths.
- **FR-4319-3**: A refusal identifies the target and allowed roots and gives an executable example for preserving temporary artifacts; unrelated external artifacts require authorized access rather than a syntax workaround.
- **FR-4319-4**: This is a guard for recognized shell file commands, not an operating-system sandbox. Output redirection and arbitrary interpreter I/O remain outside this hook; the same authorized path policy applies to agents regardless of syntax. Do not recommend bypassing a refusal via Python or redirection.

## 受け入れ基準

- **AC-001**: `gwt hook runtime-state PreToolUse` が Node 実装と同一の JSON を `$GWT_SESSION_RUNTIME_PATH` に書き出し、既存テスト（もしあれば）をパスする（原典 SC-1）。
- **AC-002**: `.claude/hooks/scripts/gwt-*.mjs` と `.codex/hooks/scripts/gwt-*.mjs` が削除可能（grep で参照ゼロ）（原典 SC-2）。
- **AC-003**: 再生成された `.claude/settings.local.json` / `.codex/hooks.json` は Node に依存せず、`command -v gwt` が通れば動作する（原典 SC-3）。
- **AC-004**: Windows/macOS/Linux すべてで同じ `gwt hook` コマンドが動く（runtime-state hook が OS 分岐なしで書ける）（原典 SC-4）。
- **AC-005**: 新規ブランチの Claude Code セッションで、hook 発火後にセッション状態ファイルが正しく更新され TUI の Branches タブで Running → WaitingInput 遷移が観測できる（原典 SC-5）。（一部置き換え、2026-12-27 に明記：端末の中の画面（TUI）の Branches タブで見る部分と、Stop の後を WaitingInput とする部分は廃止。画面はブラウザーで開き、応答が正常に終わった Stop の後は Idle になる。状態のファイルが更新されることは有効。specs/core/runtime-daemon.md FR-024、specs/core/tray-only-browser-front-door.md FR-001）
- **AC-006**: CORE-CLI SPEC（本 Issue）が GitHub Issue として存在し、constitution.md の 13 ドメインに CORE-CLI が追加されている（原典 SC-6）。
- **AC-007**: `gwt issue view/comments/linked-prs` は cache-first、`gwt pr checks/review-threads` と `gwt actions logs/job-logs` は live-first であることがテストで固定される（原典 SC-7）。
- **AC-008**: direct `gh issue`, `gh pr`, `gh run`、workflow-focused `gh api` / `gh api graphql` は `block-bash-policy` で block される一方、`gh auth status`, `gh repo view`, `gh release list` は allow され、block reason は `gwt issue` / `gwt pr` / `gwt actions` と `gwt-search` / `~/.gwt/cache/issues/` へ誘導する（原典 SC-8。#4309 amendment により read 側の扱いは変更されている）。（一部置き換え、2026-12-27 に明記：`gh` で読むだけの命令も止める部分は廃止。読むだけの命令と GraphQL の query は通し、記録に残す。止めるのは書き込みだけである。書き込みを断る時に、代わりに使う操作を示すことは有効。FR-4309-1・FR-4309-2）
- **AC-009**: GitHub CLI guardrail を有効化した時点で、既存 skill の通常 workflow（`gwt-issue`, `gwt-pr`, CI/review 操作）に direct blocked `gh` command への依存が残っていない（原典 SC-9）。
- **AC-010**: `issue` / `pr` / `actions` / `hook` command の追加や変更で、root dispatcher 全体を読み替えなくても影響範囲が追える状態になっている（原典 SC-10）。
- **AC-011**: Windows build artifact の PE subsystem が `gwt.exe = GUI`、`gwtd.exe = CUI` であることを回帰テストまたは検証スクリプトで確認できる（原典 SC-021）。
- **AC-012**: `target/debug/gwt.exe issue spec list` など CLI route は GUI window を開かず、console に出力できる（原典 SC-022）。
- **AC-013**: Windows で Start Menu / Explorer から `gwt.exe` を起動しても、GWT window 以外に `git.exe` などの console/window が大量に表示されない（原典 SC-023）。
- **AC-014**: `gwt-git` / `gwt-agent` / `crates/gwt` の代表的な非対話 command path は、Windows no-console helper を通ることが regression test で確認できる（原典 SC-024）。
- **AC-015**: `cli.rs` が family-nested CliCommand 親 enum + 共通 dispatch のみに削減され、本体行数が 1000 行未満に収まる（元 2540 行）（原典 SC-025）。
- **AC-016**: 既存 CLI 動作の round-trip parse test と dispatch test が全 pass し、外部 caller（gwtd skills / hook settings 経路）との互換性が壊れない（原典 SC-026）。
- **AC-017**: 各 family file（`cli/issue.rs` / `cli/pr.rs` / `cli/actions.rs` / `cli/board.rs` / `cli/index.rs` / `cli/discuss.rs` / `cli/plan.rs` / `cli/build.rs` / `cli/update.rs`）が単一責務（1 family の parse + run）を持ち、200〜600 行の適正サイズに収まる（原典 SC-027）。
- **AC-018**: `gwt serve` / `gwt --headless` で起動した process は wry/tao を初期化せず、native window を開かずに embedded server を serve できる。`/healthz` が HTTP 200 を返す（原典 SC-028。US-14 は #2920 へ supersede 済み）。
- **AC-019**: `gwt serve` 起動中にブラウザからアクセスすると stderr と `~/.gwt/logs/<date>/` に access log entry が出力され、client IP / method / path / status が確認できる（原典 SC-029）。
- **AC-020**: 同一 (gwt_home, startup_dir) で `gwt`（GUI）と `gwt serve`（headless）が同時起動でき、両方の Web client から同じ AppRuntime 状態を観測できる。同 kind の二重起動は従来通り blocked（原典 SC-030）。（廃止、2026-12-27 に明記：画面の起動と `gwt serve` の区別は無くなり、1 人の利用者につき常駐の gwt は 1 つだけ動く。specs/core/tray-only-browser-front-door.md FR-011、#2920）
- **AC-021**: SIGINT / SIGTERM 受信時に PTY / watchers / server が graceful に shutdown し、zombie process / dangling lock file が残らない（regression test で固定する）（原典 SC-031）。
- **AC-022**: `cargo test -p gwt -p gwt-core --all-features` / `cargo clippy --all-targets --all-features -- -D warnings` / `cargo fmt --check` 全 pass。既存の GUI / Playwright / WebView e2e は無改変で pass し続ける（原典 SC-032）。
- **AC-023**: Windows MSI でインストールした `gwt.exe` を Start Menu shortcut からアイコン起動した際、`event_loop.run` 実行後も WebView2 の親 HWND が生存し、native WebView ウィンドウが表示される。HWND が回収されないことを compile-time に保証する regression test を `crates/gwt/tests/` に追加する（原典 SC-033。WebView 廃止により #2920 で恒久解消）。
- **AC-024**: `cargo run -p gwt -- serve`（引数なし）が既定ブラウザを自動起動し、`cargo run -p gwt -- serve --no-open` が browser 起動を抑制する。`--open` を明示した場合も browser を起動する（原典 SC-034。#2920 で default false に逆転）。（廃止、2026-12-27 に明記：`gwt serve` は使い方を示して終わる。起動してもブラウザーは自動では開かず、トレイのメニューか `gwt open` で開く。specs/core/tray-only-browser-front-door.md FR-001・FR-012、#2920）
- **AC-025**: `gwtd search --issues "<query>" --json` が JSON 結果を返す（実機確認）（原典 US-15 Success Criteria）。
- **AC-026**: `gwtd serach` 等の typo 実行で stderr に did-you-mean が出力され、stdout が空である（原典 US-15 Success Criteria）。
- **AC-027**: 検索系 5 skill の正本手順から Python runner 直接呼び出しが消え、fallback 節のみに残る（原典 US-15 Success Criteria）。（一部置き換え、2026-12-27 に明記：検索のスキルは 5 つでなく、`gwt-search` 1 つにまとめた。範囲は `specs`、`issues`、`files` などの名前で選ぶ。Python の runner を正本の手順で直接呼ばないことは有効。#4741）
- **AC-028**: parser / help / did-you-mean のユニットテストが追加され、全テスト・clippy・fmt・markdownlint が green（原典 US-15 Success Criteria）。
- **AC-029**: 1. Given Windows GUI `gwt.exe` に agent / PTY runtime が存在する、when native titlebar X を押す、then runtime cleanup が開始され、5 秒以内に `gwt.exe` と直下の WebView / PTY 子孫 process が残らない。2. Given cleanup 中に close / quit / loop-destroyed 相当の event が重複する、when shutdown coordinator が複数回呼ばれる、then cleanup は一度だけ実行され、二重 kill や panic を起こさない。3. Given graceful cleanup が event-loop thread で詰まる、when GUI native close が要求される、then backstop が timeout 後に process exit へ進み、無期限に常駐しない（原典 2026-05-28 Follow-up Acceptance Scenarios）。
- **AC-030**: 1. Given 再構成後の `CliCommand` enum、When 内容を確認する、Then 51 variants が flat に並ぶのではなく family 別 nested enum (10 family、各 family 1 variant) として整理されている。2. Given 各 family enum、When `crates/gwt/src/cli/<family>.rs` を確認する、Then `pub enum <Family>Command` を所有し parse / run も同 module に配置されている。3. Given family-nested 化後の CLI 動作、When 既存 CLI 動作 (`gwt --help` 出力 / `gwt issue spec list` / `gwt pr current` / `gwt board post --kind status` 等) を比較する、Then 全 caller が完全互換で動作する。4. Given 外部 caller (gwtd skills、hook settings、`/Applications/GWT.app/Contents/MacOS/gwtd` 経路など)、When 想定 command line を実行する、Then unchanged で動作する。5. Given family-nested 化を 1 PR でまとめて実施する、When PR 規模を確認する、Then `cli.rs` の差分は中程度 (推定 +500 / -1500 行) に収まり review 可能（原典 2026-05-01 Follow-up）。（一部置き換え、2026-12-27 に明記：引数の形の命令が前と同じに動く部分は廃止。gwtd は引数の形の命令を受けず、標準入力の JSON で操作を受ける。命令を family ごとに分け、family のファイルが持つことは有効。冒頭の差異注記）
- **AC-031**: #4309 AC-1 through AC-6 are proven by hook, ledger and generated-asset tests（原典 AC-4309-1。原典ではチェック済みで記録されていたが、チェック欄は持ち越さない）。
- **AC-032**: cargo test -p gwt-core -p gwt --all-features and cargo clippy --all-targets --all-features -- -D warnings pass; skill parity passes（原典 AC-4309-2。同上）。
- **AC-033**: #4488 AC-1 through AC-5 pass with in-NeedsHuman and outside-NeedsHuman regression tests（原典 AC-4488-1。原典では未チェックで記録されていた）。
- **AC-034**: Acceptance scenarios: a base-only main-to-develop edit reaches the GitHub transport; a PR can be closed with and without a comment; a terminally blocked execution may close a PR while producing edits remain rejected; recovery through JSON envelopes is covered by regression tests. Transport failures return failure rather than claiming recovery. Success criteria: #3693 AC-1 through AC-3 pass with parser, dispatch/gate and transport regression coverage, and the canonical verification matrix passes（原典 #3693 amendment Acceptance scenarios / Success criteria）。
- **AC-035**: Issue #4319 AC-1 through AC-5 are proven by focused hook tests and the documented policy（原典 AC-4319-1。原典ではチェック済みで記録されていたが、チェック欄は持ち越さない）。
- **AC-036**: Issue #4319 AC-6 passes through canonical verification and required CI, and source is delivered to develop（原典 AC-4319-2。同上）。
- **AC-037**: Given シェルから `gwt` を引数なしで起動、when バイナリが走る、then ratatui の TUI が起動する（原典 US-1 Acceptance Scenarios 1）。（廃止、2026-12-27 に明記：端末の中の画面（TUI）は無い。引数なしの `gwt` は、トレイに常駐する gwt を起動し、画面はブラウザーで開く。specs/core/tray-only-browser-front-door.md FR-001・FR-012、#2920）
- **AC-038**: Given `gwt issue spec 1930` を実行、when バイナリが走る、then TUI を起動せず argv を CLI ディスパッチに渡して stdout にセクション内容を出力して exit する（原典 US-1 Acceptance Scenarios 2）。（廃止、2026-12-27 に明記：gwtd は引数の形の命令を受けず、標準入力の JSON で操作を受ける。仕様の Issue は `issue.spec.read` で読む。冒頭の差異注記）
- **AC-039**: Given `gwt --help` を実行、when バイナリが走る、then 全トップレベルサブコマンド一覧を stdout に出力して exit 0 する（原典 US-1 Acceptance Scenarios 3）。
- **AC-040**: Given トップレベル名前空間 (`issue`, `pr`, `actions`, `hook`, 将来の `worktree`/`agent`/`search`)、when サブコマンドが階層化されている、then 動詞はトップレベル、名詞は第二階層に来る (例: `gwt issue spec create`, `gwt pr review-threads`)（原典 US-2 Acceptance Scenarios 1）。（廃止、2026-12-27 に明記：gwtd は引数の形の命令を受けず、標準入力の JSON で操作を受ける。操作の名前は `issue.spec.create` のように点でつなぐ。冒頭の差異注記）
- **AC-041**: Given `--json` グローバルフラグ、when 指定される、then 人間向けテキストではなく機械可読 JSON で stdout に出力する（原典 US-2 Acceptance Scenarios 2）。（廃止、2026-12-27 に明記：gwtd は引数の形の命令を受けず、標準入力の JSON で操作を受ける。答えは JSON で返すので、`--json` の指定は要らない。冒頭の差異注記）
- **AC-042**: Given `--help` 任意階層、when 付加される、then その階層で有効なサブコマンド/フラグを一覧する（原典 US-2 Acceptance Scenarios 3）。
- **AC-043**: Given 未知のサブコマンド、when 呼ばれる、then exit code 2、stderr に usage、stdout には何も出さない（原典 US-2 Acceptance Scenarios 4）。
- **AC-044**: Given Claude Code / Codex が PreToolUse event を発火、when settings が `gwt hook runtime-state PreToolUse` を呼ぶ、then stdin JSON を読まず、`$GWT_SESSION_RUNTIME_PATH` に `{"status":"Running","updated_at":"...","last_activity_at":"...","source_event":"PreToolUse"}` を atomic write する（原典 US-3 Acceptance Scenarios 1）。
- **AC-045**: Given Bash PreToolUse で `git rebase -i origin/main` を実行、when settings が `gwt hook block-bash-policy` を呼ぶ、then stdin JSON から command を抽出し、branch policy / cd policy / file-op policy / git-dir policy / GitHub CLI policy を順に評価し、最初の block 判定を stdout の decision JSON + exit code 2 で返す（原典 US-3 Acceptance Scenarios 2）。
- **AC-046**: Given 同 Bash で `cd /etc` (worktree 外への cd) を実行、when `gwt hook block-bash-policy` が呼ばれる、then cd をブロック、decision JSON + exit 2。worktree 内の `cd subdir` は allow（原典 US-3 Acceptance Scenarios 3）。
- **AC-047**: Given 同 Bash で `rm -rf /etc/foo` (worktree 外への絶対パス) を実行、when `gwt hook block-bash-policy` が呼ばれる、then rm をブロック。`mkdir <worktree>/new-dir` のように worktree 内の絶対パス、または `rm -rf target/` のように cwd 配下に解決される相対パスは allow（原典 US-3 Acceptance Scenarios 4）。
- **AC-048**: Given 同 Bash で `GIT_DIR=/other/.git git status` (env var 上書き) を実行、when `gwt hook block-bash-policy` が呼ばれる、then `GIT_DIR` 上書きをブロック。`git --git-dir=/other/.git status` のような flag 形式は本 SPEC では allow (Node 実装と互換)（原典 US-3 Acceptance Scenarios 5）。
- **AC-049**: Given 同 Bash で `gh issue view 1942`、`gh pr checks 1949`、`gh run view 123456789` のように canonical replacement が存在する GitHub workflow command を実行、when `gwt hook block-bash-policy` が呼ばれる、then direct GitHub CLI command を block し、stop reason では `gwt issue ...` / `gwt pr ...` / `gwt actions ...` と `gwt-search`、`~/.gwt/cache/issues/` を canonical alternative として案内する（原典 US-3 Acceptance Scenarios 6。#4309 amendment により read 側の扱いは変更されている）。（一部置き換え、2026-12-26 に明記：`gh` で読むだけの命令と GraphQL の query は通し、記録に残す。止めるのは書き込みだけである。後継は FR-4309-1。削除せず明記して残す）
- **AC-050**: Given 同 Bash で `gh api repos/akiojin/gwt/issues` または `gh api graphql -f query='query { repository(owner:\"akiojin\", name:\"gwt\") { pullRequest(number:1) { id } } }'` のように Issue/PR/review-thread/actions-log resource を直接読む command を実行、when `gwt hook block-bash-policy` が呼ばれる、then workflow-focused `gh api` / `gh api graphql` を block する（原典 US-3 Acceptance Scenarios 7。#4309 amendment により read 側の扱いは変更されている）。（一部置き換え、2026-12-26 に明記：`gh` で読むだけの命令と GraphQL の query は通し、記録に残す。止めるのは書き込みだけである。後継は FR-4309-1。削除せず明記して残す）
- **AC-051**: Given 許可対象のコマンド (`git branch --list`、`gh auth status`、`gh repo view`、`gh release list` 等)、when `gwt hook block-bash-policy` が呼ばれる、then exit 0 で通過する（原典 US-3 Acceptance Scenarios 8）。
- **AC-052**: Given `gwt hook` だけを引数なしで呼ぶ、when 実行、then 使用可能な hook 名一覧を stderr に表示して exit 2（原典 US-3 Acceptance Scenarios 9）。
- **AC-053**: Given `gwt hook forward` が呼ばれる、when 実行、then stdin を drain して silent に exit 0 を返す。本 SPEC では hook surface を追加し、registration target と live bridge の owner は follow-up SPEC-2022/#2022 が担う（原典 US-3 Acceptance Scenarios 10）。
- **AC-054**: Given Claude Code / Codex が任意の hook event を発火、when settings が event-level dispatcher を 1 回だけ呼ぶ、then dispatcher は既存の runtime-state / forward / policy / reminder / stop-check の順序を保ったまま同一 hook invocation 内で実行し、stdout には runtime が受け付ける単一の hook JSON または空出力だけを返す（原典 US-3 Acceptance Scenarios 11）。
- **AC-055**: Given gwt-tui が hook config を再生成、when 結果を見る、then どのエントリも `node .../gwt-block-*.mjs` を含まず、代わりに `gwt hook block-bash-policy` を含む（原典 US-4 Acceptance Scenarios 1）。（一部置き換え、2026-12-27 に明記：設定に `gwt hook block-bash-policy` を直接書く部分は廃止。イベントごとに 1 本の `hook event` だけを書き、その中で命令の検査も行う。`.mjs` を参照しないことは有効。AC-058）
- **AC-056**: Given 同上の runtime-state hook、when 結果を見る、then inline posix shell ではなく `gwt hook runtime-state <event>` を呼び、`GWT_MANAGED_HOOK=runtime-state` を含まない（原典 US-4 Acceptance Scenarios 2）。（一部置き換え、2026-12-27 に明記：設定に `gwt hook runtime-state <event>` を直接書く部分は廃止。イベントごとに 1 本の `hook event` だけを書き、その中で状態も記録する。shell の文と `GWT_MANAGED_HOOK=runtime-state` を含まないことは有効。AC-058）
- **AC-057**: Given PowerShell 環境 (Windows)、when hook が発火する、then 同じ `gwt hook runtime-state <event>` コマンドが Posix と同じ挙動で動作する (cross-platform 統一)（原典 US-4 Acceptance Scenarios 3）。
- **AC-058**: Given gwt-tui が hook config を再生成、when 結果を見る、then 各 hook event は managed command 1 本だけを持ち、event-level dispatcher 経由で runtime-state / forward / policy / reminder / stop-check を統合実行する（原典 US-4 Acceptance Scenarios 4）。
- **AC-059**: Given US-3 + US-4 が完了、when settings/hooks json が再生成済み、then .mjs スクリプトは 1 件も参照されていない (grep で確認)（原典 US-5 Acceptance Scenarios 1）。
- **AC-060**: Given .mjs ファイル群、when `git rm` で削除、then どのテストも失敗しない（原典 US-5 Acceptance Scenarios 2）。
- **AC-061**: Given 既存リポジトリからの移行、when 古い settings.json が .mjs を参照している、then 次回の hook 再生成で自動的に `gwt hook` 形式に置き換わる (手動編集不要)（原典 US-5 Acceptance Scenarios 3）。
- **AC-062**: Given 任意のサブコマンドに `--json`、when 実行、then stdout は人間向けフォーマットではなく JSON のみ（原典 US-6 Acceptance Scenarios 1）。（廃止、2026-12-27 に明記：gwtd は引数の形の命令を受けず、標準入力の JSON で操作を受ける。答えは JSON で返すので、`--json` の指定は要らない。冒頭の差異注記）
- **AC-063**: Given `--quiet`、when 実行、then 通常の進捗メッセージを抑制、エラーだけ stderr に出す（原典 US-6 Acceptance Scenarios 2）。（廃止、2026-12-27 に明記：gwtd は引数の形の命令を受けず、標準入力の JSON で操作を受けるので、`--quiet` の指定は無い。冒頭の差異注記）
- **AC-064**: Given `--no-color`、when 実行、then ANSI エスケープを含まないプレーンテキストを出力する（原典 US-6 Acceptance Scenarios 3）。（廃止、2026-12-27 に明記：gwtd は引数の形の命令を受けず、標準入力の JSON で操作を受けるので、`--no-color` の指定は無い。冒頭の差異注記）
- **AC-065**: Given 成功ケース、then exit 0（原典 US-7 Acceptance Scenarios 1）。
- **AC-066**: Given ドメインエラー (SpecNotFound, BodyTooLarge 等)、then exit 1（原典 US-7 Acceptance Scenarios 2）。
- **AC-067**: Given usage error (不明サブコマンド, 引数欠落)、then exit 2（原典 US-7 Acceptance Scenarios 3）。
- **AC-068**: Given hook の block 判定、then exit 2 + stdout decision JSON（原典 US-7 Acceptance Scenarios 4）。
- **AC-069**: Given Ctrl+C 中断、then exit 130（原典 US-7 Acceptance Scenarios 5）。
- **AC-070**: Given 現行トップレベル `gwt issue *` / `gwt pr *` / `gwt actions *` / `gwt hook *`、when 設計を見る、then 新規トップレベル動詞を追加することに阻害要因がない (clap やマニュアルディスパッチの両方に対応)（原典 US-8 Acceptance Scenarios 1）。
- **AC-071**: Given 新しい名前空間追加時、when 既存サブコマンドを呼ぶ、then 後方互換を壊さない (破壊的変更の場合は `!` で明示)（原典 US-8 Acceptance Scenarios 2）。
- **AC-072**: Given `~/.gwt/cache/issues/1942/` に warm cache がある、when `gwt issue view 1942` を実行、then まず cache を返し、`--refresh` が無い限り不要な live fetch を行わない（原典 US-9 Acceptance Scenarios 1）。
- **AC-073**: Given 同じ Issue の comment cache がある、when `gwt issue comments 1942` を実行、then cache-first で一覧を返し、`--refresh` で GitHub から更新する（原典 US-9 Acceptance Scenarios 2）。
- **AC-074**: Given `gwt issue linked-prs 1942` を実行、when linked PR summary が必要、then user-facing surface は `gwt issue` のままで、内部実装の transport は問わず summary を返す（原典 US-9 Acceptance Scenarios 3）。
- **AC-075**: Given `gwt issue create --title ... -f body.md` を実行、when 作成が成功、then live write 後に cache を同期更新する（原典 US-9 Acceptance Scenarios 4）。
- **AC-076**: Given `gwt issue comment 1942 -f note.md` を実行、when 投稿が成功、then live write 後に cache を同期更新する（原典 US-9 Acceptance Scenarios 5）。
- **AC-077**: Given current branch に PR が紐づく、when `gwt pr current` を実行、then branch に対応する PR metadata を live fetch して返す（原典 US-10 Acceptance Scenarios 1）。
- **AC-078**: Given `gwt pr create --base develop --title "..." -f pr-body.md` を実行、when 投稿が成功、then live write で PR を作成し、作成直後の PR metadata を返す（原典 US-10 Acceptance Scenarios 2）。
- **AC-079**: Given `gwt pr edit 1949 --title "..." -f pr-body.md` を実行、when 更新が成功、then live write で title/body/labels を更新し、更新後の PR metadata を返す（原典 US-10 Acceptance Scenarios 3）。
- **AC-080**: Given `gwt pr view 1949` を実行、when 詳細が必要、then title/state/url と workflow 判断に必要な PR metadata を live fetch して返す（原典 US-10 Acceptance Scenarios 4）。
- **AC-081**: Given `gwt pr checks 1949` を実行、when latest checks が必要、then stale cache を挟まず live fetch した結果を返す（原典 US-10 Acceptance Scenarios 5）。
- **AC-082**: Given `gwt pr review-threads 1949` を実行、when unresolved thread が必要、then thread state を live fetch して返す（原典 US-10 Acceptance Scenarios 6）。
- **AC-083**: Given `gwt pr review-threads reply-and-resolve 1949 -f response.md` を実行、when 投稿が成功、then live mutation で reply + resolve を完了する（原典 US-10 Acceptance Scenarios 7）。
- **AC-084**: Given `gwt actions logs --run 123456789` または `gwt actions job-logs --job 987654321` を実行、when log が必要、then always live fetch で log を取得する（原典 US-10 Acceptance Scenarios 8）。
- **AC-085**: Given `gwt issue view/comments/create/comment/linked-prs` が同じ release で利用可能、when `gh issue view 1942` または `gh api repos/akiojin/gwt/issues/1942` を実行、then hook は block し、stop reason で `gwt issue ...` を案内する（原典 US-11 Acceptance Scenarios 1）。（一部置き換え、2026-12-26 に明記：`gh` で読むだけの命令と GraphQL の query は通し、記録に残す。止めるのは書き込みだけである。後継は FR-4309-1。削除せず明記して残す）
- **AC-086**: Given `gwt pr current/create/edit/view/comment/checks/review-threads` が同じ release で利用可能、when `gh pr view 1949` または `gh api graphql -f query='query { repository(owner:\"akiojin\", name:\"gwt\") { pullRequest(number:1949) { id } } }'` を実行、then hook は block し、stop reason で `gwt pr ...` を案内する（原典 US-11 Acceptance Scenarios 2）。（一部置き換え、2026-12-26 に明記：`gh` で読むだけの命令と GraphQL の query は通し、記録に残す。止めるのは書き込みだけである。後継は FR-4309-1。削除せず明記して残す）
- **AC-087**: Given `gwt actions logs/job-logs` が同じ release で利用可能、when `gh run view 123456789` または Actions log を取る `gh api` を実行、then hook は block し、stop reason で `gwt actions ...` を案内する（原典 US-11 Acceptance Scenarios 3）。（一部置き換え、2026-12-26 に明記：`gh` で読むだけの命令と GraphQL の query は通し、記録に残す。止めるのは書き込みだけである。後継は FR-4309-1。削除せず明記して残す）
- **AC-088**: Given `gh auth status`、`gh repo view`、`gh release list` のように workflow parity の対象外な command、when hook が呼ばれる、then allow のままにする（原典 US-11 Acceptance Scenarios 4）。
- **AC-089**: Given parity が未実装の workflow、when corresponding `gh` command を実行、then no intermediate release may block that workflow. guardrail は same change set で canonical `gwt` replacement が入るまで inactive のままとする（原典 US-11 Acceptance Scenarios 5）。
- **AC-090**: Given 新しい `gwt issue` または `gwt pr` surface を追加する、when parsing と dispatch を実装する、then 変更は owning command-family module と薄い top-level route table に局所化される（原典 US-12 Acceptance Scenarios 1）。
- **AC-091**: Given `gwt actions` または `gwt hook` の挙動を更新する、when shared environment や transport helper を再利用する、then それらは小さな shared module に留まり、特定 family 実装へ逆依存しない（原典 US-12 Acceptance Scenarios 2）。
- **AC-092**: Given focused CLI tests を実行する、when ある family が regression を起こす、then その family は無関係な family internals を経由せずに exercise できる（原典 US-12 Acceptance Scenarios 3）。
- **AC-093**: Given `gwt serve` を実行、when バイナリが走る、then wry/tao の native window は開かず、`gwt browser URL: http://127.0.0.1:<port>/` を stderr に出して embedded server を serve し続ける（原典 US-14 受け入れシナリオ 1（旧）。2026-05-20 Amendment で新シナリオ 1 に改訂。US-14 は #2920 へ supersede 済み）。
- **AC-094**: Given `gwt --headless` を実行、when 引数 parse する、then `gwt serve` と同じ FrontDoorRoute (`Headless`) に解決し、同じ behavior を提供する（原典 US-14 受け入れシナリオ 2。US-14 は #2920 へ supersede 済み）。
- **AC-095**: Given `gwt serve --bind 0.0.0.0 --port 8787 --open`、when 実行する、then `0.0.0.0:8787` で listen し、`open` / `xdg-open` / `explorer` でデフォルトブラウザを起動する。`--open` の spawn が失敗しても URL を stderr に出すだけで server は継続する（原典 US-14 受け入れシナリオ 3。US-14 は #2920 へ supersede 済み）。
- **AC-096**: Given `gwt serve` 起動中、when 接続されたブラウザを閉じる、then agent / PTY は生存し続け、別タブから再接続できる。`Ctrl-C` / SIGINT / SIGTERM が `app.stop_all_runtimes()` と server shutdown を順に走らせる（原典 US-14 受け入れシナリオ 4。US-14 は #2920 へ supersede 済み）。
- **AC-097**: Given 同一 (gwt_home, startup_dir) で `gwt` (GUI) が起動中、when `gwt serve` を起動する、then 別の lock kind を取り両方が並走可能で、stderr に共存 warning を出す。同 kind の二重起動 (`gwt serve` を 2 回) は従来通り拒否する（原典 US-14 受け入れシナリオ 5。US-14 は #2920 へ supersede 済み）。
- **AC-098**: Given `gwt serve` 起動中にブラウザから接続、when access log を確認する、then `tracing::info!(target: "gwt_access", ...)` 経由で client IP / method / path / status / user-agent / elapsed_ms が stderr と `~/.gwt/logs/<date>/` に記録される。WebSocket connect / disconnect も同 target で記録される（原典 US-14 受け入れシナリオ 6。US-14 は #2920 へ supersede 済み）。
- **AC-099**: Given Finder / Start Menu / Dock からの GWT.app 起動、when 実行する、then 従来通り GUI WebView が開き、headless route は使われない (terminal 起動限定)（原典 US-14 受け入れシナリオ 7。US-14 は #2920 へ supersede 済み）。
- **AC-100**: Given `gwt serve` を実行、when バイナリが走る、then wry/tao の native window は開かず、`gwt browser URL: http://127.0.0.1:<port>/` を stderr に出して embedded server を serve し続け、`--no-open` が指定されていなければ既定ブラウザを自動起動して当該 URL を開く（原典 2026-05-20 Amendment 新シナリオ 1。#2920 で default false に逆転）。
- **AC-101**: Given `gwt serve --no-open` を実行、when バイナリが走る、then embedded server を serve し続けるが既定ブラウザは起動しない。`--no-open` と `--open` を同時に指定した場合、後着の flag が勝つ (右側優先)（原典 2026-05-20 Amendment シナリオ 3'。US-14 は #2920 へ supersede 済み）。
- **AC-102**: Given インデックス済み repo、when `gwtd search "<query>" --json` を実行する、then 既定 scope merge（GUI の `default_index_search_scopes` と同一）の検索結果が機械可読 JSON で stdout に出力され exit 0 する（原典 US-15 Acceptance Scenarios 1）。
- **AC-103**: Given scope filter、when `gwtd search "<query>" --issues`（または `--specs` / `--files` / `--files-docs` / `--memory` / `--board` / `--discussions`）を実行する、then 指定 scope のみが検索される（複数指定時は merge）（原典 US-15 Acceptance Scenarios 2）。
- **AC-104**: Given 厳密一致が必要、when `--match-mode all_terms` を付ける、then 全 term を含む strict 結果が返り、semantic suggestion は区別されて返る（原典 US-15 Acceptance Scenarios 3）。
- **AC-105**: Given 対象インデックス未構築、when `gwtd search` を実行する、then 既存 runner の auto-build フォールバックが構築後に検索を実行する（原典 US-15 Acceptance Scenarios 4）。（一部置き換え、2026-12-27 に明記：検索の runner がその場で索引を作る部分は廃止。無いか壊れた索引の作り直しを裏に 1 回だけ頼み、最大 30 秒待つ。間に合わなければ、後でやり直せる失敗（`INDEX_NOT_READY`）を返す。待つ間に直れば結果を返すことは有効。specs/search/semantic-search-infrastructure.md FR-388・FR-445）
- **AC-106**: Given 未知 verb（例: `gwtd serach`）、when 実行される、then exit 2、stderr に usage と既知 verb への did-you-mean 候補を出力し、stdout には何も出さない（US-2 シナリオ 4 整合）（原典 US-15 Acceptance Scenarios 5）。
- **AC-107**: Given 検索系 skill（gwt-search / gwt-spec-search / gwt-issue-search / gwt-project-search / gwt-memory-search）、when worktree に具現化される、then 正本手順は GWT_BIN 解決 → `"$GWT_BIN" search ...` であり、Python runner 手順は旧 binary（unknown command が返る場合）向け fallback として残る（原典 US-15 Acceptance Scenarios 6）。（一部置き換え、2026-12-27 に明記：5 つのスキルに分ける部分と、引数の形で検索を呼ぶ部分は廃止。スキルは `gwt-search` 1 つで、gwtd の `search` を JSON で呼ぶ。Python の runner の手順を正本にしないことは有効。冒頭の差異注記、#4741）
- **AC-108**: each read category passes and is accounted; each mutation category is denied with visible recovery guidance; executable variants agree; long polling remains denied; generated files contain the new guidance（原典 #4309 amendment Acceptance scenarios）。
- **AC-109**: deny a tool for an Issue outside NeedsHuman while another Issue is parked; no false park assertion appears. Deny for the actual parked owner; its state is accurately reported. Trigger identity denial; the recovery fields remain visible and no stop instruction appears. A pending question handoff must not assert a completed park（原典 #4488 amendment Acceptance）。
- **AC-110**: all six commands work in scratchpad/temp children (including quoted paths); a temporary root, traversal or symlink escape, and arbitrary external targets are denied; the refusal shows usable temp recovery（原典 #4319 amendment Acceptance scenarios）。
- **AC-111**: 別のリポジトリを `project_root` に書くと、GitHub への問い合わせはそのリポジトリだけに届く。origin が無いプロジェクトや、無いフォルダーを書くと、GitHub へは 1 件も届かず、理由が返る（FR-111）。

## 非機能要件

なし（原典に非機能要件の独立節はない。検証条件は各受け入れ基準に含まれる）。

## 依存仕様

- Tray-only Browser Front Door（#2920）：US-14 と引数なし GUI 経路の後継 owner。
- セマンティック検索基盤（semantic-search-infrastructure）：`gwtd search` が流用する検索実装の owner。
- スキルシステムとフック（skill-system-and-hooks）：hook 配布・settings 生成の連携先。
- Issue #4093：agent gh budget accounting（#4309 amendment では reference-only）。
- Issue #4188：actions.cancel の dependent owner。
- SPEC #4249：PM capability declaration（pr.close の欠落宣言は #3693 で実装された時点で除去）。
- Issue #2053：PTY / agent 子孫 cleanup（Windows native-close follow-up の前提）。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #1942 から転記。原典はコメント格納型（2026-11-14 再投稿）。FR-029 の argv 形式と現行 JSON-envelope 方針の乖離を差異注記として記録し、原文どおり転記した。
- v2 r1（2026-12-08、#8149）：原典（Issue #1942 のコメント 6871073395・6871073636）と箇条単位で照合した。要約だった受け入れ基準 3 件（AC-029・AC-030・AC-034）の文面を原典のシナリオ全文へ差し替え、転記されていなかった受け入れシナリオ 74 件（US-1〜US-12 の 56 件、US-14 の 7 件と 2026-05-20 Amendment の新シナリオ 1・シナリオ 3'、US-15 の 6 件、#4309／#4488／#4319 amendment の各 1 件）を AC-037〜AC-110 として原文で追加した。「Edge Cases（原典）」の 2 項目は原典に無かったため原典の 12 項目へ置き換え、対象外に落ちていた項目（#4488 の index repair、#3693 の PM-only restrictions と Host bridge failure の修復）を追記した。
- v3 r1（2026-12-26、#8149）：意味変更。読むだけの `gh` を止める受け入れ基準に、FR-4309-1 への置き換えを明記した。文面は変えていない。
- v4 r1（2026-12-26、#5909）：意味変更。`project_root` で別のプロジェクトを指した時、GitHub の読み書きもそのプロジェクトのものを使う（FR-111、AC-111）。
- v4 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 17 件に、置き換えの印を付けた（AC-005、AC-008、AC-020、AC-024、AC-027、AC-030、AC-037、AC-038、AC-040、AC-041、AC-055、AC-056、AC-062、AC-063、AC-064、AC-105、AC-107）。元の文面は変えていない。
