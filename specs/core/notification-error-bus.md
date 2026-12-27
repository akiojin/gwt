---
id: notification-error-bus
title: 通知・エラーバス — project-scoped ログ、通知、ランタイム診断イベントサーフェス
area: core
version: 4
revision: 1
status: current
depends_on: []
issues:
  - 1924
  - 8149
  - 8214
supersedes_issues:
  - 1924
---

# 通知・エラーバス — project-scoped ログ、通知、ランタイム診断イベントサーフェス

> 転記注記：出典は Issue #1924 のコメントに格納された SPEC 本体。旧版（2026-04-08、issuecomment-4229902432）は 2026-05-20 版（issuecomment-4494569486）に置き換えられており、本ファイルは 2026-05-20 版に 2026-07-15（US-16）・2026-08-29（US-17）・2026-11-03（#6678）の追記を統合した現行形を転記した。原典の SC-001〜SC-024 は AC-001〜AC-024 へ、AC-6678-SIZE／AC-6678-DELIVERY は AC-025／AC-026 へ対応づけた。原典では NFR-006 が2か所で使われていた（ProcessConsoleHub の ring buffer と、US-17 追記の duplicate writer 禁止）ため、後者を NF-007 とし、US-17 追記の NFR-007〜NFR-009 は NF-008〜NF-010 へ付け替えた。本体の NFR-001〜NFR-006 は NF-001〜NF-006 へ対応づけた。FR-026〜FR-057 と FR-6678 は原典の ID を保持した。
>
> 状態注記（2026-07-28 の Issue コメント issuecomment-5101171037 の記録）：FR-047／FR-048／SC-016／SC-017（本ファイルの AC-016／AC-017）は他に owner のない現行の未完要件である。Phase D のタスクはチェックボックス未チェックのまま実際には完了している。Tauri 前提は SPEC-2920 により撤回済み。

## 目的と対象範囲

gwt は project-scoped なログ、通知、ランタイム診断イベントサーフェスを提供する。エラーモーダルや Docker 進捗ダイアログからのテキスト選択・コピー、および `~/.gwt/projects/<repo-hash>/logs/gwt.log.YYYY-MM-DD` を正本とする project-scoped structured logging 基盤を含む。本仕様は通知・エラーバスドメインの owner であり、GUI 側は本仕様の contract 経由でログ metadata を再利用する。canonical log file の JSONL 読み戻し（Logs ウィンドウのスナップショット表示）も本ドメインに含まれ、独自の reader 実装を GUI 側に持たせない。さらに、外部プロセス（gh／git／docker／agent bootstrap／Python index runner）の stdout／stderr を観測可能にする `ProcessConsoleHub` も本ドメインに属する。canonical log は command lifecycle summary のみを保持し、行レベルストリームは ephemeral channel で配信する。

原典の状態記録：フェーズは in-progress。US-12（P1）implemented、US-13（P0）implemented（原典の見出しには planned とも記される）、US-14（P0）planned、US-15（P1）planned、US-16（P0）planned、US-17（P0）planned。

## 対象外

原典に明示の対象外はない。

## 用語

- **canonical log file**：`~/.gwt/projects/<repo-hash>/logs/gwt.log.YYYY-MM-DD`（Git origin がない場合は `project_scope_hash(path)` による `projects/<path-hash>/logs/`）。structured runtime log の唯一の保存先。
- **ProcessConsoleHub**：外部プロセスの行レベルストリームを kind ごとの ring buffer と broadcast で配信する仕組み。行レベル event は canonical log file には書かない。
- **machine sink**：project 未確定時の canonical sink である `~/.gwt/logs`（US-17 追記）。

## 振る舞い

### US-12: WebView ダイアログテキストの選択と明示コピー（P1）

開発者として、WebView のエラー／進捗ダイアログに表示されたテキストを OS 標準の選択・コピー操作で取得したい。これにより、再入力なしでバグレポートやチャットにエラーメッセージを貼り付けられる。

1. WebView のモーダルダイアログにエラー／進捗テキストが表示されているとき、ユーザーが通常のマウスドラッグまたはキーボード操作でテキストを選択すると、WebView／ブラウザ標準の選択ハイライトが表示される。
2. モーダルダイアログ内のテキストを選択しているとき、ユーザーが OS 標準のコピー操作を行うと、選択テキストがシステムクリップボードへコピーされる。
3. モーダルダイアログ内でシングルクリックした場合、gwt はクリップボードを自動変更しない。
4. 長いメッセージが折り返しまたはスクロール表示されている場合でも、DOM テキストとして選択でき、独自の vt100 座標変換を必要としない。
5. Docker 起動／進捗メッセージがターミナル overlay に表示されているとき、overlay message は WebView 標準選択を許可し、明示的な Copy ボタンから同じ clipboard writer でコピーできる。

設計ノート：旧 #1999／US-12 は ratatui 時代の `OverlaySelection`、overlay Rect、vt100 セル座標、mouseup 自動コピーを前提としていた。現在の production GUI は WebView であり、エラー／進捗ダイアログは DOM と CSS で表示されるため、正本は以下とする：(1) `.modal-shell` 系ダイアログは `user-select: none` を設定せず、ブラウザ標準のテキスト選択・コピーを使う。(2) モーダル内の mouseup では clipboard を自動変更しない。ユーザーの明示的な OS コピー操作を正本とする。(3) ターミナル pane の xterm 選択と auto-copy は terminal 専用の既存 contract として維持する。(4) ターミナル overlay の launch/progress/error message は `user-select: text` を許可し、明示的な Copy ボタンを表示する。(5) WebView 実装では `OverlaySelection`、overlay Rect、vt100 座標変換を再導入しない。

### US-13: project-scoped single structured log に統一する（P0）

開発者として、新しい診断機能や runtime event を追加しても、gwt の構造化ログが project ごとの canonical file に必ず集約されていてほしい。これにより、Logs window、README の案内、bug report 採取対象が常に一致する。

1. Git origin を持つ project で `gwt` を起動すると、GUI／CLI／hook／daemon/front-door 由来の `tracing` event は `~/.gwt/projects/<repo-hash>/logs/gwt.log.YYYY-MM-DD` に書き込まれる。
2. Git origin を持たない directory で `gwt` を起動すると、structured log event は `project_scope_hash(path)` による `~/.gwt/projects/<path-hash>/logs/gwt.log.YYYY-MM-DD` に書き込まれる。
3. 新しい診断機能を追加するとき、runtime log は独自の `.log`／`.jsonl` file を作らず、既存 `gwt_core::logging` pipeline に `tracing` event として流す。
4. Logs window を開くと、snapshot load または live append で canonical file と同じ entries が表示され、frontend 側に parallel log storage を持たない。

### US-14: canonical log file の安全な読み戻し（P0）

開発者として、Logs ウィンドウを開いたとき、`tracing_subscriber::fmt::json` で書かれた canonical log file をそのまま読み戻して時系列スナップショットを表示してほしい。一部の行が format 不一致や flush 途中で壊れていても、残りの正常な行を表示できる耐性が必要。

1. canonical log file に `{"timestamp":...,"level":"INFO","fields":{"message":...},"target":"..."}` 形式の JSONL が並んでいるとき、Logs ウィンドウを開くと全行が時系列でスナップショット表示され、`missing field id` 等のパースエラーで表示が空になることはない。
2. JSONL ファイル中に 1 行だけ format 不正な行（例：`{"foo":"bar"}`）が含まれる場合、snapshot load では正常な行は表示され、skipped 件数を含む Warning severity の通知が 1 件 UI に届く。
3. JSONL ファイルが存在しない、または空である場合、Logs ウィンドウを開いてもエラーモーダルにせず、空のスナップショットを表示する。
4. GUI 側（`crates/gwt/src/app_runtime`）や CLI／daemon が canonical log file を読みたい場合、独自の `serde_json::from_str` reader を書かず、`gwt-core::logging` が提供する公開 API を経由する。

### US-15: 外部プロセスのライフサイクルと行ストリームを分離して観測する（P1）

開発者として、gwt が起動するすべての外部プロセスについて、コマンド実行のライフサイクル（start／end／exit_code／duration／line counts）を canonical log file から後追いで grep できる状態と、stdout／stderr の各行を Logs ウィンドウで live に見られる状態の両方を欲しい。ただし行レベルのストリームを canonical log file には書き込まず、FR-031／FR-033（canonical file 単一・parallel writer 禁止）の不変条件は壊さない。

1. 外部プロセスが start すると、`tokio::process::Command` 経由の spawn 時に `tracing::info!(target = "gwt.process.summary", kind, command, args, …)` の start event が canonical log file に 1 件書き込まれる。
2. 外部プロセスが終了し exit code が確定すると、`tracing::info!(target = "gwt.process.summary", kind, command, exit_code, duration_ms, stdout_lines, stderr_lines)` の end event が canonical log file に 1 件書き込まれる。
3. プロセス実行中に stdout／stderr の行が emit されると、`ProcessConsoleHub` の kind ごと ring buffer に push され、`broadcast::Sender<ProcessLine>` を通じて Logs ウィンドウへ live forward されるが、canonical log file には書き込まれない。
4. gh が stderr に `Authorization: Bearer ghp_xxxxxxxxxxxx` を含む診断行を emit した場合、`ProcessConsoleHub` がその行を受け取ると、ring buffer 格納と broadcast 配信の両方で `Authorization`／`token=`／`gh_*`／`ghp_*`／`ghs_*` prefix を含む断片が `***redacted***` に置換された後の形のみが残り、`grep` で生 token を見つけられない。
5. Logs ウィンドウが閉じている間も外部プロセスが行を emit し続けると、ring buffer は kind ごとの上限（初期値 5000 行）を超えた古い行を破棄し、後で Logs ウィンドウを開いた時点で最新行を見られる。

### US-16: すべての runtime subprocess を安全な executable resolution 境界へ統合する（P0、2026-07-15 追記）

開発者として、PTY、capability/usage probe、agent detection、package runner、git/gh/docker 等の起動方式に関係なく、Windows の不正な shim や native-binary placeholder が OS loader に渡らない状態を保証したい。これにより、特定 caller の個別修正ではなく、共通境界によって「サポートされていない16ビットアプリケーション」ダイアログの再発を防ぐ。

1. `PATH` 上の `claude.exe` が postinstall 未実行の non-PE placeholder である場合、startup capability、usage User-Agent、AgentDetector、installed Codex version、package-runner preflight のいずれが実行されても、raw placeholder は OS loader に渡らず、package の JS/native entry へ解決されるか、actionable error で spawn 前に停止する。
2. 同じ command、effective `PATH`、env override、remove-env が std、tokio、PTY adapter に渡される場合、executable resolution を行うと 3 adapter は同じ program と argument prefix、または同じ pre-spawn error を返す。
3. npm の extensionless shim、`.cmd` wrapper、bun global shim、runtime + script wrapper が混在する場合、command を解決すると wrapper の runtime と script argument を保持し、最初に見つかった `.exe` だけで target を確定しない。
4. runtime production code に raw process constructor を追加した場合、static process-boundary gate を実行すると canonical adapter 実装以外の追加は CI で失敗する。
5. staged migration が完了した場合、runtime caller inventory を検査すると migration allowlist は 0 件であり、build script と test fixture は明示された非-runtime policy で別管理される。

エッジケース（US-16）：absolute path でも既存 `.exe/.com` が non-PE なら安全とはみなさず、spawn 前検証を行う。resolver は explicit env override と remove-env を反映した実際の child environment と同じ優先順を使う。resolution failure は fallback の裸名を OS に再委譲せず、元 command と remediation を含む error を返す。resolver 自体は ProcessConsoleHub に依存せず、各 adapter が summary/line logging を担当する。

### US-17: 起動方法と同時に開く project 数に依存せず、ログを発生元へ帰属させる（P0、2026-08-29 追記）

Finder／Dock／tray から GUI を起動した利用者として、project が未確定の診断は machine-level diagnostics に残り、project identity を持つイベントは active tab ではなく発生元 project の Logs に現れてほしい。これにより cwd `/` の hash store への全 project 混在を防ぎ、background task と複数 project tab の診断を誤帰属させない。本追記は Issue #3617 と PM 裁定 `1d6b2ff5` を正本化し、FR-029／FR-031／FR-032 と NF-003／NF-004（原典 NFR-003／NFR-004）の single-startup-writer 前提を置き換える。既存の project-scoped store 形式と JSONL 形式は維持する。

- **AS-17-1 — project 未確定 bootstrap**：cwd が `/` の GUI を isolated HOME で起動したとき、subscriber 初期化から project open までのイベントは `~/.gwt/logs` に保存され、`projects/<compute_path_hash("/")>/logs` は作成・更新されない。
- **AS-17-2 — project open 後の routing**：project A を登録して A の project scope を持つイベントを発生させると、イベントは A の store だけに保存され、machine sink や別 project store に複製されない。
- **AS-17-3 — switch と background concurrency**：A の background event と、選択後の B の foreground event が同時に発生しても、それぞれ A／B の store に保存される。active tab の切替だけで attribution は変化しない。
- **AS-17-4 — unknown／unscoped event**：project identity を持たないイベント、または未登録 scope を持つイベントは drop せず machine sink に保存され、任意 path への writer は作成されない。
- **AS-17-5 — writer uniqueness and shutdown**：同一 store を複数回登録しても writer は 1 個だけであり、異なる store は独立 writer を持つ。handle drop／process shutdown で全 WorkerGuard が flush される。
- **AS-17-6 — Logs reader facets**：project Logs は閲覧中 project の store のみを読み、live event も同じ project scope のみを受け取る。Global diagnostics facet は machine sink の snapshot/live event のみを表示し、reader 側で帰属を推測しない。
- **AS-17-7 — startup failure observability**：project 解決前の fatal startup error は machine sink へ flush され、Windows の早期 subscriber 初期化を維持する。

エッジケース追記（US-17）：cwd が `/`、存在しない path、または repository でない path でも、GUI bootstrap はその path を project identity と見なさない。同じ repository の main worktree と linked worktree は既存 `project_scope_hash` 契約に従って同じ project store を共有する。登録前または登録解除後の scope、破損した scope field、writer open failure は event drop や任意 path write に変換しない。machine sink への bounded fallback と non-recursive diagnostic を使用する。UTC 日付 rollover と retention は store ごとに独立して動作し、同一 store に duplicate writer を作らない。live UI receiver が閉じていても file routing は継続する。

### エッジケース（原典の記録）

- WebView のモーダル表示中にウィンドウリサイズが発生しても、選択座標を gwt 側 state として保持しないため stale selection state が残らない。
- 選択中にモーダルが閉じられても、DOM lifecycle により選択対象が消える。
- エラーメッセージに ANSI エスケープシーケンスが含まれる場合は、表示 layer が DOM text としてレンダリングする文字列がコピー対象になる。
- 非常に長いエラーメッセージで `.modal-shell` がスクロール可能になっても、ブラウザ標準の selection/copy に任せる。
- ターミナル overlay の message が空の場合、明示 Copy ボタンは hidden/disabled になり clipboard を変更しない。
- canonical log file の末尾行が flush 途中で改行されていない場合、未終端行は skip し残りの正常行は読み戻す。
- JSONL に未知の field（`span`／`spans` 等）が含まれる場合、ignore しつつ既知 field の deserialize は継続する。
- 高頻度プロセス（`git status` を workspace projection が毎秒実行する等）の line stream が ring buffer 上限を超えた場合、kind ごとの古い行が先に破棄される。
- `docker pull`／`git clone` の carriage-return progress line は live forward では preserve、ring buffer 格納時は CR で行分割する。
- detached spawn（原典記載の箇所：`crates/gwt/src/launch_runtime.rs`、`crates/gwt-agent/src/prepare.rs`）では stdout／stderr を `/dev/null` に捨てる代わりに `ProcessConsoleHub` 経由で broadcast する。process 終了は親プロセスから検知できないため summary は best-effort（`exit_code = None`）で良い。

### 設計

- GUI-Domain Split Note（2026-04-15）：#2011 が production frontend における Logs window と diagnostics presentation の owner になる。本仕様は project-scoped logs、notifications、runtime diagnostics event surface の owner として維持する。GUI 側は `~/.gwt/projects/<repo-hash>/logs/gwt.log.YYYY-MM-DD` と関連 metadata を本仕様の contract 経由で再利用し、parallel log storage を増やしてはならない。
- Log File Reader Contract（2026-05-20）：観測として、GUI Logs ウィンドウが `missing field 'id'` で snapshot load に失敗していた。直接原因は、writer（`tracing_subscriber::fmt::layer().json()` 標準の `{timestamp/level/target/fields}`）と reader（`id/severity/source/message` を必須化）の shape 不一致。`id` は in-process UI forwarder が atomic counter で生成する field で、disk には書かれない設計。決定（Proposal A 採用）：writer／canonical file format は FR-031〜FR-033 のまま不変とし、reader を on-disk shape に合わせる。adapter は `gwt-core::logging` に公開型として実装し、Logs window／将来の CLI／daemon が同じ reader を共有する（FR-035／FR-036／FR-037）。失敗耐性は parse 失敗行の skip + warn（FR-036／AC-010）とし、strict early-return は捨てる。既存 disk log file は migration 不要。
- Process Console Domain（2026-05-20）：本仕様が `gwt_core::process::ProcessKind`／`ProcessConsoleHub`／`ProcessLine`／`spawn_logged` の owner。canonical log への summary 書き込み、redaction policy、ring buffer サイズ管理を担当する。GUI 拡張は #2019 が Logs ウィンドウへの Process chip filter 追加と socket bridge を担当する。不変条件：line-level event は canonical log file に書かない（FR-040 で `fmt_layer` filter により抑制 + AC-013 で grep 0 件）。移行は Phase B（gh）→ Phase C（git）→ Phase D（docker／agent／runner）の順で既存 caller を `spawn_logged` 経由に切り替える。FR-039 の許可リストには Phase の進捗に応じて新しい caller を追加する。secret redaction は FR-041 の置換を ring buffer／broadcast 前に強制する。

## 機能要件

- **FR-026**: WebView のエラー／進捗モーダルは DOM テキストとして診断内容を表示し、`.modal-shell` でブラウザ標準のテキスト選択を妨げない。モーダル mouseup で clipboard を自動変更しない。
- **FR-027**: ターミナル overlay の launch/progress/error message は `user-select: text` と `pointer-events: auto` を持ち、明示的な Copy ボタンから shared clipboard writer を使って message text をコピーできる。（読み替え、2026-12-26 に明記：始まるまでの様子と失敗は、端末に重ねる窓ではなく、タスクの会話に普通の文で出る。専用の Copy ボタンは廃止。後継は specs/gui/task-conversation-screen.md。削除せず明記して残す）
- **FR-028**: WebView 実装は ratatui 由来の `OverlaySelection`、overlay Rect、vt100 座標変換を保持しない。選択対象の lifecycle は DOM/modal lifecycle に従う。
- **FR-029**（#2084）：`gwt` バイナリは `main()` 冒頭で起動時 project root から canonical log directory を解決し、`gwt_core::logging::init(LoggingConfig::new(canonical_log_dir))` を呼び出す。返却された `LoggingHandles` の `WorkerGuard` は `main` 終了まで保持する。※US-17 追記により、起動時 project root からの解決前提は FR-049〜FR-057 の registry 方式へ置き換えられた。
- **FR-030**（#2084）：ログの既定レベルは `info` とし、`RUST_LOG` 環境変数で任意の target（例：`gwt_input_trace=debug`）を debug/trace に昇格できる。`config.toml` の `log_level` 上書きは `RUST_LOG` 未設定時のみ有効とする。
- **FR-031**: canonical structured runtime log の保存先は `~/.gwt/projects/<repo-hash>/logs/gwt.log.YYYY-MM-DD` のみとし、Git origin がない場合は `project_scope_hash(path)` による `projects/<path-hash>/logs/` を使う。
- **FR-032**: GUI／CLI／hook／daemon/front-door のすべての `tracing` event は、起動時 project の同一 `LoggingHandles`／subscriber を通じて canonical file に書き込まれる。※US-17 追記により per-event routing（FR-051〜FR-053）へ置き換えられた。
- **FR-033**: 新しい診断機能や runtime event は独自の `.log`／`.jsonl` writer を追加してはならない。必要な情報は `tracing` target／fields／spans として canonical file に出力する。例外は、Developer Mode の「時間を限った採取」の書き出しだけとする（specs/core/developer-mode.md FR-011）。Developer Mode の詳細の段の記録は例外に含めず、canonical file に出力する。（例外はオーナー判断 2026-12-06、#8214）
- **FR-034**: Logs window は #1924 の canonical log file を読み、frontend 側や #2019 側に独自の永続 log model／storage を作らない。
- **FR-035**: `gwt-core::logging` は canonical log file の JSONL 行を読み戻す reader（`LogFileEntry` 型と `read_log_file` 関数）を公開する。`LogFileEntry` は `tracing_subscriber::fmt::json` の出力 shape（`timestamp / level / target / fields`）に一致し、`LogEvent` への変換時に以下を行う：`id` を読み出し順で auto-assign（in-memory のみ。disk には書き戻さない）；`level → severity`（LogLevel 既存の `from_tracing` 相当のマッピング）；`target → source`；`fields.message → message`（欠落時は空文字列）；`fields.detail → detail`（Option）；残りの fields は `LogEvent.fields` map に保持；未知の top-level field（`span`／`spans` 等）は `#[serde(default)]` で無視する。
- **FR-036**: canonical log file の読み戻し中に parse 失敗行が出ても全体読み込みを中断しない。失敗行は skip し、合計件数／file path を含む 1 件の Warning severity event として UI に返却する。空ファイル／未存在ファイル／末尾未終端行は error にせず空または部分結果として返す。
- **FR-037**: GUI／CLI／daemon を含めて canonical log file を読む全経路は FR-035 の reader 公開 API を経由する。独自の `serde_json::from_str::<LogEvent>` や JSONL parser を `crates/gwt/src/app_runtime` 等に再実装してはならない。
- **FR-038**: `gwt_core::process` は `ProcessKind` enum（`Gh`／`Git`／`Docker`／`AgentBootstrap`／`IndexRunner`）と `ProcessConsoleHub` 型を公開する。Hub は kind ごとに固定サイズ ring buffer（初期値 5000 行／kind）と `tokio::sync::broadcast::Sender<ProcessLine>` を保持する。Hub は `LoggingHandles` から取り出せる。
- **FR-039**: 外部プロセスを起動するすべての caller は `gwt_core::process::spawn_logged(kind, command_label, command)`（async）または同等の同期 wrapper を経由する。`Command::new(...)` + `.output()`／`.spawn()` を直接呼ぶ new caller を crates/gwt-core/process_console の許可リスト外で追加してはならない。Phase B〜D で既存 caller をすべて wrapper 経由に移行する。
- **FR-040**: `spawn_logged` は実行開始時と終了時に `tracing::info!(target = "gwt.process.summary", kind, command, args, exit_code, duration_ms, stdout_lines, stderr_lines)` を canonical log に emit する。stdout／stderr の各行は `tracing::trace!(target = "gwt.process.line", kind, stream, message)` として log subscriber に渡るが、`fmt_layer` の filter で canonical file への書き込みは抑制される（target prefix `gwt.process.line` は file writer から除外）。同時に `ProcessConsoleHub` の ring buffer に push と broadcast を行う。
- **FR-041**: `ProcessConsoleHub` は ring buffer 格納と broadcast 配信の前に redaction filter を適用し、`Authorization: ...`／`token=...`／`gh_[A-Za-z0-9]{16,}`／`ghp_[A-Za-z0-9]{16,}`／`ghs_[A-Za-z0-9]{16,}`／`ghu_[A-Za-z0-9]{16,}` の各 pattern を `***redacted***` に置換する。
- **FR-042**: `gwt-core` の process 下位層は、command、args、effective env、remove-env を入力とし、resolved program、argument prefix、diagnostic metadata、または pre-spawn error を返す単一の platform-aware resolver を所有する。（US-16）
- **FR-043**: Windows resolver は PATH/PATHEXT、extensionless npm shim、`.cmd/.bat`、bun-managed shim、runtime + script wrapper、native-binary placeholder、PE header を一貫して処理する。既存 non-PE `.exe/.com` を `CreateProcess` へ渡してはならない。（US-16）
- **FR-044**: std、tokio、PTY の各 process adapter は FR-042 の同一結果を消費し、argument prefix、cwd、stdio、env、remove-env、creation flags を失わない。`gwt-terminal` 固有 resolver は `gwt-core` の共通実装へ統合する。（US-16）
- **FR-045**: capability、usage、AgentDetector、installed Codex version、および 2 つの package-runner preflight 実装を最初の migration slice とし、すべて共通 resolver 経由へ切り替える。（US-16）
- **FR-046**: FR-039 の `spawn_logged`、`ProcessExecutor`、legacy `hidden_command` は raw PATH 解決を行わず、共通 resolver/adapter を利用する。観測契約と executable safety contract を別経路に分岐させない。（US-16）
- **FR-047**: runtime production caller における `std::process::Command`、`tokio::process::Command`、`portable_pty::CommandBuilder` の直接 construction と legacy `hidden_command` の新規使用を static gate で禁止する。canonical adapter 内の construction は migration allowlist に数えない。（US-16）（状態、2026-12-26 に明記：プロセスを直に作る呼び出しは、`clippy.toml` の禁止で CI が止める。削除せず明記して残す）
- **FR-048**: staged migration 完了条件は runtime caller allowlist 0 件とする。build script/test fixture の subprocess は runtime allowlist に混在させず、用途と検証範囲を static policy に明記する。（US-16）（状態、2026-12-26 に明記：プロセスを直に作る呼び出しは、`clippy.toml` の禁止で CI が止める。削除せず明記して残す）
- **FR-049**: GUI は startup cwd から project log store を推測せず、project 未確定期間の canonical sink として既存 `~/.gwt/logs` を初期化する。（US-17）
- **FR-050**: logging domain は machine と registered project scope を扱う process-wide registry を所有する。project registration は canonical `project_scope_hash` と store path を一度解決し、caller には opaque scope token を返す。（US-17）
- **FR-051**: structured event の reserved project scope は event 発生時に明示 field または current tracing span から確定する。direct event field が最内 span より優先し、identity が無い場合は machine scope とする。（US-17）
- **FR-052**: JSON formatter は現行 shape、filter、UTC rolling contract を維持し、1 event 分の完成した JSONL record を registry の 1 store へ配送する。reader は record 内容から別 store を推測・再配置しない。（US-17）
- **FR-053**: registry は machine sink と project store ごとに lazy non-blocking writer／WorkerGuard／retention state を 1 組だけ所有する。未登録 token から path を組み立ててはならない。（US-17）
- **FR-054**: project-aware AppRuntime operation と background task は scope token を発生境界で capture し、その tracing span を同期処理と async future に伝播する。active-tab writer の global swap を行わない。（US-17）
- **FR-055**: `LogEvent` と live broadcast は optional project scope を保持する。project Logs と Global diagnostics は scope を明示して snapshot/live event を選択し、既存 severity/query/process-kind filter と合成する。（US-17）
- **FR-056**: UI trace artifact と Logs snapshot の保存先は対象 window/tab の project store から解決し、process startup の固定 `log_dir` を参照しない。（US-17）
- **FR-057**: startup fatal path は全 writer の bounded flush を試み、既存の early initialization と fatal error observability を維持する。（US-17）
- **FR-6678**: Successful uncontended PM preference/receipt stages do not emit INFO events on every acquisition. Keep failure and contention diagnostics. Machine and project diagnostic log directories have a default total size ceiling of 2 GiB in addition to their existing age retention. Keep the current UTC dated JSONL filename and the existing Logs reader contract. Capacity enforcement must cover a single growing current-day file, preserve complete JSONL entries, and coordinate cooperating writers without tracing recursion. Unrelated files are outside cleanup. Existing production logs are not modified by development verification.（#6678、2026-11-03）
- **FR-8624**: 長く動く gwt の canonical log は、短い間に来た記録をまとめて、1 回の鍵と 1 回の書き込みで残す。待つのは最長 250 ミリ秒で、`ERROR` の記録が入った時、溜まった量が 256 KiB を超えた時、動き始めて 5 秒以内は待たない。待つのは記録専用のスレッドだけで、呼んだ側は待たない。書き込めなかった時は、まとめに入っていた件数を全部、失った数に足す。待ち列の上限と、あふれた時に落として数えることは変えない。
- **FR-8624a**: 時刻のほかが同じ `WARN` が 60 秒以内の間隔で続く時は、1 件目を書いた後、2、4、8、… 件目だけを書き、`fields.repeated` に何件目かを入れる。60 秒を超えて間が空いたら、新しい 1 件目として書く。ほかの段階の記録はまとめない。画面へ直接届く記録は変えない。

## 受け入れ基準

- **AC-001**: エラー／進捗モーダル内のテキストは WebView 標準の選択・OS コピー操作で取得できる。（検証方法：実機検証。原典 SC-001）
- **AC-002**: Docker 起動／進捗 message を含むターミナル overlay は text selection と明示 Copy ボタンを提供する。（検証方法：実機検証。原典 SC-002）（読み替え、2026-12-26 に明記：始まるまでの様子と失敗は、端末に重ねる窓ではなく、タスクの会話に普通の文で出る。専用の Copy ボタンは廃止。後継は specs/gui/task-conversation-screen.md。削除せず明記して残す）
- **AC-003**: モーダル内のシングルクリックや mouseup だけでは clipboard が自動変更されない。（検証方法：実機検証。原典 SC-003）
- **AC-004**: 折り返しテキストやスクロール可能なモーダル本文でも DOM text として選択できる。（検証方法：実機検証。原典 SC-004）
- **AC-005**: WebView モーダル閉鎖時に gwt 独自の overlay selection state は残存しない。（検証方法：実機検証。原典 SC-005）
- **AC-006**（#2084）：`gwt`／`gwtd` バイナリのいずれから起動しても、GUI／CLI／hook／daemon 由来の tracing イベントが `~/.gwt/projects/<repo-hash>/logs/gwt.log.YYYY-MM-DD` に書き込まれる（従来は gwt-tui のみカバー）。（検証方法：実機検証。原典 SC-006）
- **AC-007**: Git repo と non-repo path の両方で canonical project log dir が解決され、legacy `~/.gwt/logs/` に structured runtime log が新規出力されない。（検証方法：実機検証。原典 SC-007）※US-17 追記後は `~/.gwt/logs` は machine sink として正規の役割を持つ。
- **AC-008**: `crates/gwt`／`crates/gwt-core` の logging 初期化経路に `LoggingConfig::new(gwt_logs_dir())` が残っていない。（検証方法：コード確認。原典 SC-008）
- **AC-009**: README／README.ja／#2019／#2021 のログパス案内が #1924 の canonical log contract と一致している。（検証方法：ドキュメント確認。原典 SC-009）
- **AC-010**: Logs ウィンドウを開いたとき、canonical log file の全正常行が時系列スナップショット表示され、`missing field id` 等の shape 不一致でユーザー操作が中断しない。一部の行が壊れている場合は skipped 件数を 1 件の Warning として通知する。（検証方法：実機検証。原典 SC-010）
- **AC-011**: `crates/gwt/src/app_runtime` を含む GUI／CLI／daemon コードに canonical log file 用の `serde_json::from_str::<LogEvent>` 直接呼び出しが残っていない。（検証方法：コード確認。原典 SC-011）
- **AC-012**: gh／git／docker／agent／runner の 5 つの kind について `spawn_logged` 経由で起動され、canonical log file には `target = "gwt.process.summary"` の start／end event が、Logs ウィンドウには `target = "gwt.process.line"` の各行が live forward される。canonical log file size の増加率は `git status` を 60 秒間に 60 回トリガーするベンチマークで、機能導入前比 +20% 以内に収まる。（検証方法：ベンチマーク計測。原典 SC-012）
- **AC-013**: canonical log file を `jq 'select(.target == "gwt.process.line")' gwt.log.YYYY-MM-DD` で抽出した結果が 0 件であること（line-level event は ephemeral channel のみで配信され、ファイルには書かない）。（検証方法：コマンド確認。原典 SC-013）
- **AC-014**: 6 つの既知 probe site が invalid Claude placeholder fixture を OS loader に渡さず、redirect または pre-spawn error になる。（検証方法：テスト実行。原典 SC-014、US-16）
- **AC-015**: std/tokio/PTY adapter conformance test が shim、placeholder、env/remove-env fixture で同一結果を返す。（検証方法：テスト実行。原典 SC-015、US-16）
- **AC-016**: canonical adapter 外の raw process constructor を追加した fixture commit が static gate で失敗する。（検証方法：テスト実行。原典 SC-016、US-16）（状態、2026-12-26 に明記：プロセスを直に作る呼び出しは、`clippy.toml` の禁止で CI が止める。削除せず明記して残す）
- **AC-017**: runtime caller inventory の migration allowlist が 0 件になる。（検証方法：インベントリ確認。原典 SC-017、US-16）（状態、2026-12-26 に明記：プロセスを直に作る呼び出しは、`clippy.toml` の禁止で CI が止める。削除せず明記して残す）
- **AC-018**: Windows focused tests、workspace tests、clippy、rustfmt が成功し、git/gh/docker/update/browser opener の既存挙動に回帰がない。（検証方法：テスト実行。原典 SC-018、US-16）
- **AC-019**: isolated HOME + cwd `/` の real startup contract test が machine sink への記録と hash(`/`) project store 非作成を証明する。（検証方法：テスト実行。原典 SC-019、US-17）
- **AC-020**: A／B scope の interleaved event test が各 marker の exactly-one destination と active-tab 非依存を証明する。（検証方法：テスト実行。原典 SC-020、US-17）
- **AC-021**: registry concurrency test が同一 store writer uniqueness、異なる store の独立性、drop 時 flush を証明する。（検証方法：テスト実行。原典 SC-021、US-17）
- **AC-022**: AppRuntime／protocol test が project/global snapshot と live event の scope isolation を証明する。（検証方法：テスト実行。原典 SC-022、US-17）
- **AC-023**: headed Chromium で dark/light 両 theme の Logs scope control、project/global 切替、console/page error なしを確認する。（検証方法：実機検証。原典 SC-023、US-17）
- **AC-024**: full Rust/frontend/E2E matrix と coverage gate を通し、実行前後で実 HOME の `~/.gwt/projects` に hash(`/`) store が増えないことを確認する。（検証方法：テスト実行。原典 SC-024、US-17）
- **AC-025**: Controlled temporary-directory tests prove both accumulated dated files and one growing current-day log obey the configured internal size budget, including two cooperating writers.（検証方法：テスト実行。原典 AC-6678-SIZE、#6678）
- **AC-026**: Issue #6678 passes canonical verification and reaches origin/develop.（検証方法：マージ確認。原典 AC-6678-DELIVERY、#6678）
- **AC-8624**: 一緒に来た記録は 1 回で書かれ、終わる時に残らない。`ERROR` は待たずに書かれる。同じ `WARN` が 20 件続くと、1、2、4、8、16 件目だけが残り、数が入る。違う `WARN` と、ほかの段階の同じ記録は全部残る。書けなかったまとめは、件数の分だけ失った数が増える。（検証方法：`logging::batch`・`logging::writer` の試験。実機の CPU の比較は #8121 の計測で行う）

## 非機能要件

- **NF-001**: WebView 標準選択および明示 Copy ボタンの操作はユーザーが知覚できる遅延なく完了する（100ms 以内）。（測定条件：操作応答計測。原典 NFR-001）
- **NF-002**（#2084）：gwt バイナリの tracing subscriber 初期化は CLI dispatch 判定の直後・tokio runtime 構築前に行い、後続の CLI 処理や event loop も同一 subscriber を通じてログ出力できる状態にする。（測定条件：初期化順序の確認。原典 NFR-002）
- **NF-003**: `gwt_logs_dir()` は legacy path helper として残してよいが、structured logging 初期化の新規経路では使用しない。（測定条件：コード確認。原典 NFR-003）※US-17 追記により前提が置き換えられた（FR-049 参照）。
- **NF-004**: logging 初期化経路に legacy `~/.gwt/logs/` や parallel writer が再導入された場合、regression test または検証 gate で失敗させる。（測定条件：ゲート確認。原典 NFR-004）※US-17 追記により前提が置き換えられた。
- **NF-005**: `read_log_file` は典型的な日次ログ（数千〜数万行）を Logs ウィンドウ起動から 200ms 以内に snapshot 返却する（NF-001 既存の Logs window 起動感の上限と整合）。（測定条件：処理時間計測。原典 NFR-005）
- **NF-006**: `ProcessConsoleHub` の ring buffer は kind ごとに上限（初期値 5000 行）を持ち、上限を超えた古い行から破棄する。broadcast の受信側 lag は drop で許容する。（測定条件：実装確認。原典 NFR-006）
- **NF-007**: 同一 store への duplicate writer を禁止する。異なる store の writer が並行して存在することは許可する。（測定条件：registry テスト。原典 US-17 追記の NFR-006）
- **NF-008**: event hot path で Git command、repository discovery、path hash、filesystem canonicalization を実行しない。scope resolution は registration boundary で完了する。（測定条件：実装確認。原典 US-17 追記の NFR-007）
- **NF-009**: router failure は tracing を再入して recursive logging を起こしてはならず、event 順序と 1 event 1 destination を維持する。（測定条件：テスト実行。原典 US-17 追記の NFR-008）
- **NF-010**: machine/project reader と live filter の attribution は emission-time scope を唯一の正とし、active tab や表示時 cwd から補完しない。（測定条件：テスト実行。原典 US-17 追記の NFR-009）

## 依存仕様

- Logs window と diagnostics presentation は #2011（未転記）が owner であり、本仕様の contract を利用する。
- Logs ウィンドウへの Process chip filter 追加と socket bridge は #2019（未転記）が担当する。
- ログパス案内の整合先として #2021（未転記）がある。

## 変更履歴

- v2 r1（2026-12-24、#8149・#8214）：FR-033 に、Developer Mode の「時間を限った採取」の書き出しだけを例外とすることを明記した（オーナー判断 2026-12-06）。ほかの行は変えていない。
- v1 r1（2026-12-04）：Issue #1924 から転記。原典はコメント格納型で、現行形は 2026-05-20 版（issuecomment-4494569486）に US-16（2026-07-15）・US-17（2026-08-29）・#6678（2026-11-03）の追記を統合したもの。2026-07-28 の棚卸しコメント（issuecomment-5101171037）による状態注記（FR-047／FR-048／AC-016／AC-017 は他に owner のない現行の未完要件、Phase D タスクは実質完了、Tauri 前提は SPEC-2920 により撤回）を転記注記に記録した。番号の対応づけ（SC→AC、NFR→NF、NFR-006 重複の付け替え）は転記注記と `specs/MIGRATION.md` の対応表に記録した。内容の変更はしていない。
- v3 r1（2026-12-26、#8149）：意味変更。FR-047・FR-048 の今の状態と、端末に重ねる窓の読み替えを明記した。文面は変えていない。
- v4 r1（2026-12-27、#8624）：意味変更。canonical log の書き込みをまとめ、続く同じ警告を数にする（FR-8624、FR-8624a、AC-8624）。
