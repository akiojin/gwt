---
id: launch-wizard
title: Launch Wizard（エージェント起動ウィザード）
area: gui
version: 23
revision: 1
status: current
depends_on:
  - frontend-protocol
  - repository-browser-window
  - settings-and-profiles
issues:
  - 2014
supersedes_issues:
  - 2014
  - 1288
  - 1317
  - 1489
---

# Launch Wizard（エージェント起動ウィザード）

> 転記注記：原典は Issue #2014 のコメント成果物（2026-10-02 に3部構成で再掲された spec 全文）。原典の基準 ID は原則そのまま保持した。ただし原典内で重複定義された ID が4組あり、後発側を付け替えた（対応は specs/MIGRATION.md の第4弾対応表に記録）：2026-05-11 節の FR-024〜FR-027 → FR-162〜FR-165、同節の SC-013 → AC-106、第3部 2026-06-10 節の FR-105・FR-106 → FR-166・FR-167、同節の SC-063・SC-064 → AC-107・AC-108。文字 ID の要件（2026-05-18 節の FR-A〜FR-G、2026-05-13 節の FR-PERF-001〜003）も転記時に番号を付番した（FR-168〜FR-174、FR-175〜FR-177）。同じく文字 ID の成功基準（SC-A〜SC-E、SC-PERF-001〜004）も付番した（AC-109〜AC-113、AC-114〜AC-117）。FR-143・FR-144 は原典でも定義がなく欠番のまま保持する。US 番号は原典自体が前後・重複している（US-17 が2節で使われ、US-16 が US-24 の後に現れる）ため、原典の節見出しと併せてそのまま転記した。成功基準（SC）は受け入れ基準（AC）へ移し、各行に原典 ID を併記した。計画コメント・完了照合コメントは要件として転記していない。 Issue #4825 superseding amendment 節の ID なし要件 4 件には FR-178〜FR-181 を転記時に付番した（v2）。

## 目的と対象範囲

gwt のエージェント起動は branch、agent、model、reasoning、runtime target、Docker service、execution mode など複数の依存パラメータを持つ。Launch Wizard はそれらを段階的に収集し、Agent または Shell の launch request を構築する GUI owner である。

本仕様は wizard state machine、QuickStart、focus existing session、shell target、frontend DTO、runtime host integration を対象とする。実際の agent process 起動と lifecycle は SPEC-1921（agent session lifecycle 系の仕様）が所有する。

現行実装は single-screen ではなく wizard flow を採用する。

追加の確定事項（原典の追記より）：

- Launch Agent は QuickStart を選ばない通常フォームでも、前回成功した Launch Agent の full profile を初期値として復元する。ブランチ選択自体はユーザーが現在選んだ branch を維持し、前回値は agent/model/runtime などのフォーム設定に限定する（2026-04-26）。
- Launch Wizard は Loading 中と Hydration 後で表示内容の高さが変わっても、header / summary / footer を本文スクロール領域から分離し、Launch ボタンがフォーム本文や Docker 関連表示と重ならない layout contract を維持する（2026-04-30）。
- Launch Wizard は GUI runtime 起動時に session metadata と agent option をメモリキャッシュし、OpenLaunchWizard 時は cache から QuickStart と previous profile を即時構築する。これにより起動直後の Loading と disabled Launch state を表示しない（2026-04-30）。
- Cached open path は selected branch の既存 worktree がある場合、その worktree を QuickStart root と Docker context detection に使う。また custom agent config が変わった場合は、memory cache だけでなく開いている Launch Wizard state も更新して frontend に再送する（2026-04-30）。

## 対象外

- single-screen 案（本仕様の現行スコープ外）。
- 実際の agent process 起動と lifecycle（SPEC-1921 が所有）。
- Windows Bun 配置の Claude Code stub 解決そのものの汎用プロセス起動計画（2026-07-15 Update で SPEC-1924 の共通 process plan へ委譲。本仕様は Launch Wizard の host-shell consumer 契約のみを所有する）。

## 用語

- **QuickStart**: saved sessions と live sessions から構築される高速起動エントリ。resume / start-new / focus を分岐する。
- **Phase 1 / Phase 2**: Two-Phase Runtime Resolution における段階。Phase 1 は worktree 未確定のまま Docker を決めない段階、Phase 2 は resolved worktree を authoritative source として runtime を決める段階。
- **draft**: 同一 Wizard 内で保持する agent ごとの一時設定（開いている間だけ有効）。
- **previous profile**: repo-local な最新 successful Launch Agent session metadata から読み取る前回プロファイル。
- **global agent preference**: local user の persisted session history から agent id ごとに導出する直近 launch preference（プロジェクトを跨ぐ）。
- **execution mode**: Normal / Continue / Resume の起動モード。Resume は agent 自身の interactive picker を開く。

## 振る舞い

### US-1: QuickStart による高速起動（P0）

ユーザーとして、過去セッション設定または live session を利用して最短で起動・再開・フォーカスしたい。

1. QuickStart entry がある場合、Launch Wizard は QuickStart から開始する。
2. live window がある entry は `Resume` ではなく `Focus` を提示する。
3. `Resume` は保存済み session metadata を使って launch request を構築する。
4. `Start new` は設定を復元しても既存 window を再利用せず、新規 launch を開始する。
5. QuickStart entry が無い場合、Wizard は BranchAction から開始する。

### US-2: ブランチと launch target を選択する（P0）

ユーザーとして、selected branch をそのまま使うか、新規 branch を作るか、さらに Agent と Shell のどちらを起動するかを選びたい。

1. `Use selected branch` は現在の branch を維持して次へ進む。
2. `Create new from selected` は branch prefix 選択と branch name 入力へ進む。
3. 空の branch name は reject される。
4. `LaunchTarget` は `Agent` と `Shell` の 2 つを提示する。
5. `Shell` を選んだ場合、agent 固有 UI は非表示になる。

### US-3: エージェント・モデル・推論・実行モードを選択する（P0）

（一部置き換え、2026-12-26 に明記：モデルと推論は選ばせない。後継は FR-183。担当も選ばせない。後継は FR-189。削除せず明記して残す）

ユーザーとして、agent 種別に応じた model / reasoning / version / permissions / fast mode を設定したい。

1. Claude / Codex / Gemini / GitHub Copilot を検出結果とともに表示する。保存済み custom agent がある場合は builtin の後ろに同じ候補 list で表示し、`display_name` を優先して見せる。（廃止済み：設計正本 #7007 項目 13 の決定「Custom Agents と Backends は廃止する」により、この行のうち「Custom Agents」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
2. model と reasoning は agent に応じた条件分岐で表示・非表示される。Codex の model 候補は Codex CLI の現行 `/model` 候補に合わせ、`gpt-5.5`, `gpt-5.4`, `gpt-5.4-mini`, `gpt-5.3-codex-spark` の順で表示する。`gpt-5.3-codex`、`gpt-5.2` など候補から外れた旧モデルは表示しない（この候補並びは後続の追記で更新される。2026-05-29・2026-06-10 の model 候補追記を参照）。
3. npm-backed agent では version 選択を提供する。
4. execution mode、skip permissions、Codex fast mode が launch config に反映される。
5. 利用不可の custom agent は候補行に残したまま `Unavailable` として表示し、submit はできない。（廃止済み：設計正本 #7007 項目 13 の決定「Custom Agents と Backends は廃止する」により、この行のうち「Custom Agents」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）

### US-4: Docker ランタイムを選択する（P1）

ユーザーとして、Docker Compose 環境がある場合に host 実行か Docker 実行か、service と lifecycle を選びたい。

1. Docker context が検出された場合のみ runtime target を表示する。
2. Docker service 数に応じて service selection を分岐する。
3. service status に応じて lifecycle option を分岐する。
4. Shell target でも Docker runtime を選択できる。

### US-5: Wizard の完了とナビゲーション（P1）

ユーザーとして、Back / Cancel で安全に戻り、完了時には launch または focus が正しく実行されてほしい。

1. Back は直前の step に戻り、選択状態を保持する。
2. 最初の step で Back した場合は `Cancelled` で閉じる。
3. Focus existing session は `FocusWindow` completion を返す。
4. Submit は branch validation を行ったうえで `LaunchWizardLaunchRequest` を返す。
5. Start-new path の新規 window は current canvas viewport の中央配置 contract に従う。

### US-6: 前回 Launch Agent 設定を通常フォームへ復元する（P1）

ユーザーとして、ブランチを選んだ後の Launch Agent フォームで前回指定した agent、model、Host/Docker などの設定を初期値として再利用したい。

1. 同じ repo で前回成功した Launch Agent session がある場合、QuickStart を選ばず通常フォームへ進んでも agent、model、reasoning、version、runtime target、Docker service/lifecycle、execution mode、permission/fast mode が初期値として復元される。
2. 復元しても selected branch / branch name は現在ユーザーが選択した branch のまま維持され、前回 session の branch へ置き換わらない。
3. 現在の Docker context に前回 service が存在しない場合、Launch Wizard は現在検出された suggested service または safe default に fallback し、無効な service を launch request に渡さない。
4. 現在の repo に Docker context が無い場合、前回 Docker runtime は Host に fallback し、Docker service/lifecycle step は表示されない。
5. 前回 model/version が現行 agent catalog から外れている場合、既存 QuickStart と同じ fallback policy で agent の既定値を使う。

### US-7: Hydration 後も Launch 操作を安定表示する（P1）

ユーザーとして、Loading 後に QuickStart / Docker / Advanced などの表示が増えても、Launch ボタンが他の表示に被らず常に操作できる状態で見えてほしい。

1. Launch Wizard が Loading 中の場合、footer の Launch ボタンは modal 下部の操作領域に表示される。
2. Hydration 後にフォーム本文が増えた場合、本文だけがスクロールし、Launch / Cancel の footer は本文に重ならない。
3. 狭い viewport でも modal shell の高さ上限内で本文スクロールと footer 表示が維持される。

### US-8: Launch Agent を Loading なしで即時操作する（P0）

ユーザーとして、Launch Agent を開いた瞬間に候補選択と Launch 操作を始めたい。

1. Branch list または issue launcher から Launch Wizard を開いた時、初期 `LaunchWizardView.is_hydrating` は `false` である。
2. Previous profile と QuickStart entries は runtime memory cache から構築し、OpenLaunchWizard ごとの session directory scan に依存しない。
3. Launch ボタンは現在フォームの validation error が無い限り、Loading 待ちで disabled にならない。
4. 新規 launch 成功後と session 停止後は memory cache が更新され、同じ app runtime 内の次回 open に最新状態が反映される。
5. Custom agent の追加・更新・削除後は、次回 Launch Wizard open で agent options cache が最新化される。（廃止済み：設計正本 #7007 項目 13 の決定「Custom Agents と Backends は廃止する」により、この行のうち「Custom Agents」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）

### エッジケース（基底）

- QuickStart entry があっても live session が無ければ `Resume` を維持する。
- 保存済み QuickStart/session metadata の model ID が現行 agent catalog から外れている場合、Launch Wizard はその値を launch request に渡さず、agent の既定 model 選択へ fallback する。
- Docker context が無い場合、runtime target / service / lifecycle step は全て skip する。
- Codex 以外へ切り替えた場合、Codex fast mode は無効化される。
- `resume_session_id` が無い `resume` は `continue` へ fallback する（基底の記述。2026-05-18 節で Execution Mode の Resume についてはこの fallback を撤廃し picker mode とする改訂がある）。
- Shell target では agent 固有 summary 項目を含めない。
- 前回設定復元は Launch Agent のフォーム値だけを対象とし、selected branch、linked issue、live window reuse、resume session id は復元しない。
- Hydration 後に QuickStart / Docker / Advanced の表示が増え、modal の高さ上限を超える場合でも、footer は本文スクロール領域に含めない。
- Runtime 起動中に新規 session が作成または停止された場合、Launch Wizard memory cache は app restart なしで次回 open に反映される。
- Custom agent config が変わった場合、次回 open の agent options は stale cache を使わない。

### US-9: Launch Agent は Project Index bootstrap を待たずに起動する（P0、2026-05-01）

Windows ユーザーとして、Project Index runtime や ChromaDB status の確認が数秒かかる場合でも、Launch Agent の PTY 起動がそれに引きずられないでほしい。

1. Launch Agent が worktree preparation を完了した時、Project Index bootstrap / Issue refresh / status probe が遅くても、LaunchComplete と PTY 起動は index 完了を待たずに進む。
2. background Project Index bootstrap が成功した時、ProjectIndexStatus と structured log に成功と所要時間が残る。
3. background Project Index bootstrap が失敗した時、Agent process 自体は起動可能であれば Agent 起動は失敗扱いにせず、ProjectIndexStatus と warning log に失敗詳細を残す。

エッジケース：`gwt index status` や `search-*` は従来どおり必要時に repair / auto-build できるため、Launch Agent は index freshness を起動前の必須条件にしない。background bootstrap が遅延しても terminal overlay に Launch progress として居座らない。

### US-10: Project Index status は対象プロジェクトだけに反映される（P0、2026-05-01）

Windows ユーザーとして、複数プロジェクトや連続 Agent 起動で background Project Index bootstrap が遅れて完了しても、別プロジェクトの status に上書きされないでほしい。

1. 2 つの project root で background bootstrap が起動し片方の status が先に返る時、ProjectIndexStatus は project root identity を含み、frontend は対象プロジェクトだけを更新できる。
2. 同じ project root の Agent launch が短時間に複数回走り bootstrap が既に実行中である時、新しい launch は重複 bootstrap を増やさず、Agent 起動完了を待たせない。
3. background bootstrap が失敗した時、error status も project root identity を含み、対象プロジェクトへだけ表示できる。

### US-11: SPEC/Issue ウィンドウから起動する時にブランチ名を自動 seed する（P1、2026-05-02）

ユーザーとして、SPEC または Issue の knowledge bridge window から Launch Agent を起動して新規ブランチを作る時、ブランチ名入力欄にあらかじめ「issue-{番号}」「spec-{番号}」が入った状態にしてほしい。

1. Issue ウィンドウから起動し BranchAction で `Create new` を選び BranchTypeSelect で `feature/` を選択すると、`branch_name` は `feature/issue-{number}` として LaunchWizardView に反映される。
2. SPEC ウィンドウから起動し同じ流れで `feature/` を選択すると、`branch_name` は `feature/spec-{number}` として反映される（title slug は含めない）。
3. Issue ウィンドウから起動して `bugfix/` を選択すると、`branch_name` は `bugfix/issue-{number}` になる。
4. Branches window 経由（linked_issue_kind が無い）で起動し `Create new` + `feature/` を選択すると、`branch_name` は従来どおり `feature/` だけで suffix の自動補完は発生しない。
5. seed が pre-fill された branch_name を user が編集した後に別の prefix へ切り替えると、user 編集後の suffix を保持したまま prefix だけ差し替わる。

エッジケース：linked_issue_number が None の経路では seed 生成は行わない。BranchAction で `Use selected` を選んだ場合は既存 branch を使うので seed 生成は発生しない。US-1〜US-10 の挙動は変更しない。

### US-12: Launch Agent の通常設定と Runtime 設定を分離する（P1、2026-05-07）

ユーザーとして、Launch Agent の `Advanced` に入っていた通常の起動設定を見つけやすい場所に置き直してほしい。

1. Launch Agent フォームで agent 固有設定を表示している時、version / permissions / fast mode のいずれかが利用可能であれば、それらは `Launch settings` section に表示される。
2. Docker context または runtime target が利用可能である時、runtime target / Docker service / Docker lifecycle は `Runtime` section に表示される。
3. Launch Agent フォームを表示する時、`Advanced` / `Show advanced` / `Hide advanced` の disclosure は表示されない。
4. backend の `LaunchWizardView` が同じ値を送る時、frontend が form を再描画しても launch request payload と action kind は従来と同じまま、表示 grouping だけが変わる。

### US-13: Agent 切替後に同一 Wizard 内の Agent 設定を復元する（P1、2026-05-07）

（一部置き換え、2026-12-26 に明記：モデルと推論は選ばせない。後継は FR-183。担当も選ばせない。後継は FR-189。削除せず明記して残す）

ユーザーとして、Launch Agent の通常フォームで agent を切り替えても、同じ Wizard を開いている間は agent ごとの入力内容を失わないでほしい。

1. Codex で model / reasoning / version / execution mode / skip permissions / Codex fast mode を設定し、Claude Code に切り替えてから Codex に戻ると、Codex の各設定は切替前の値に復元される。
2. Codex fast mode が有効な Codex draft がある時、Claude Code を選択して Launch しても、Claude Code の launch config に Codex fast mode は反映されず、Fast Mode UI も表示されない。
3. 切替先 agent に同一 Wizard 内の draft が無い時、その agent を初めて選択すると、model / reasoning / version / execution mode / permission / fast mode はその agent の safe default に正規化される。
4. Shell target を選択する時、Agent 固有設定は Shell launch request に混入しない。

エッジケース：Draft は現在開いている Launch Wizard 内だけで保持し、repo-local 永続設定や app restart 後の復元ストアは追加しない。Codex fast mode は Codex 以外の agent では view と launch config のどちらにも反映しない。previous profile / QuickStart 復元は開いた時点の初期値として維持し、agent 切替 draft はその上に同一 Wizard 内の一時状態として機能する。

### US-17（2026-05-11）: Agent 起動 preference を開発者ごとに復元する（P0）

（一部置き換え、2026-12-26 に明記：モデルと推論は選ばせない。後継は FR-183。担当も選ばせない。後継は FR-189。削除せず明記して残す）

ユーザーとして、agent 起動 preference をプロジェクトを跨いで再利用したい。

1. 同じ local user の `~/.gwt/sessions` に Codex の過去 launch がある時、別プロジェクトで Launch Agent を開いて Codex を選ぶと、Codex の直近 model / reasoning / version / execution mode / skip permissions / Codex fast mode が初期値として復元される。
2. 直近全体の launch が Claude Code である時、Codex を選んでも Claude Code の値ではなく Codex の直近 preference が復元される。
3. Codex fast mode が保存されている時、Claude Code など Codex 以外を選んでも Codex fast mode は表示・launch config に混ざらない。
4. previous session が Docker runtime や Docker service を使っている時、別プロジェクトで Launch Agent を開いても runtime target / Docker service / Docker lifecycle / Windows shell は global preference から復元されず、現在プロジェクトの検出結果と既定値を使う。
5. ある agent の履歴が無い時、その agent を選ぶと Launch Wizard は既存の agent defaults に fallback する。

### US-18: Host/Docker 切り替えを repo 単位で保存・復元する（P0、2026-05-12）

ユーザーとして、Launch Agent で選んだ Host / Docker の切り替え、Docker service、Docker lifecycle が同じ repo を再度開いたときに初期値として復元されてほしい。

1. 同じ repo の最後に成功した session が `runtime_target=Host` で残っている時、その repo で Launch Agent を再度開くと、Docker context が検出できる場合でも `runtime_target` の初期値は `Host` になる。
2. 同じ repo の最後の session が `runtime_target=Docker` かつ `docker_service=<S>` かつ `docker_lifecycle_intent=<L>` で残っている時、その repo で再度開き現在の Docker context にも `<S>` が存在すると、3値は session の値で復元される。（v11 で一部を置き換え、2026-12-27：`Restart` と `Recreate` は 1 回だけの指示なので復元せず、`Connect` として扱う。`specs/workspace/docker-devcontainer-ui.md` FR-018）
3. 同じ repo の最後の session が `runtime_target=Docker` で残っている時、その repo の compose 設定が削除されて Docker context が検出されないと、`runtime_target` は FR-013 と同じ規則で `Host` に正規化され、`docker_service` / `docker_lifecycle_intent` も適用されない。
4. 同じ repo の最後の session が `runtime_target=Docker` かつ saved `docker_service=<S>` で残っている時、現在の Docker context に `<S>` が無ければ FR-013 の正規化（suggested service → first service → Host fallback）に従う。
5. ある repo で Launch Agent を一度も成功させていない時、その repo で開くと `runtime_target` は Docker context 有無の既定（有 → Docker / 無 → Host）になる。

エッジケース：別 repo の session は本節の復元対象に含めない（cross-repo 復元は対象外）。Windows shell は本節の対象外で、repo-local previous profile からは復元しない。selected branch / linked issue / resume session id / live window focus state は引き続き復元対象外。Global agent preference（FR-162〜FR-165）は agent 識別系のみに作用し、本節の runtime/Docker 系には作用しない。

### US-PERF-1: Launch Wizard cold-open を Windows でも 1 秒以内に開く（P1、2026-05-13）

ユーザーとして、Windows GUI 上で Branch 起点 / Start Work 起点いずれの Launch Wizard も git.exe のシリアル起動を最小化した cold-open を体験したい。

1. Windows GUI 上で Branch 一覧から Launch Agent を起動する時、`branch_worktree_path` は `git branch --show-current` をスポーンせず `git rev-parse --git-common-dir` + `git worktree list --porcelain` だけで HEAD と linked worktree を解決する。
2. Windows GUI 上で Start Work から起動する時、`resolve_start_work_base_branch` は `origin/develop` / `origin/HEAD` / `origin/main` / `origin/master` を 1 回の `git for-each-ref` invocation で確認する。
3. Windows GUI 上で Start Work から `work/<timestamp>` を予約し 1 回目の候補が利用可能である時、`reserve_start_work_branch_name_for_project` は `refs/heads/<candidate>` と `refs/remotes/origin/<candidate>` を 1 回の `git for-each-ref` で確認し、追加の `show-ref` invocation は発生しない。
4. ProjectTabRuntime が既に作成済みである時、同じタブで Launch Agent / Start Work / Add Agent / Resume Workspace を続けて開いても、`gwt_git::worktree::main_worktree_root` の追加 spawn は発生せず、初回解決した値が `Arc<OnceLock<PathBuf>>` キャッシュから返る。

### US-19: Launch Agent open does not decide Docker before the target worktree is known（P0、2026-05-14）

Windows ユーザーとして、Launch Agent を開くだけで git/worktree/Docker/compose 探索に待たされず、実際に起動する worktree が確定してから runtime を選びたい。

1. Branches から Launch Agent を開き selected branch の worktree が未確定である時、初回 view は Docker runtime/service/lifecycle を表示せず、Docker detection / compose parse / worktree path fallback に依存しない。
2. Phase 1 で Continue する時、launch worktree が作成または既存 worktree として解決されると、その確定済み worktree path だけを authoritative source として Docker context を検出する。
3. resolved worktree に Docker 設定がある時、Phase 2 を表示すると Host/Docker、service、lifecycle を選べる。
4. resolved worktree に Docker 設定がない時、Phase 2 を表示すると Host runtime のみで Launch できる。
5. saved previous profile が Docker を指している時、resolved worktree に Docker 設定がなければ Host に fallback し、無効な Docker service を launch request に渡さない。

### US-20: Launch Wizard は visible dismiss control を一つにする（P2、2026-05-15）

ユーザーとして、Launch Agent / Start Work / Add Agent で同じ意味の `Close` と `Cancel` が同時に表示されないでほしい。

1. Launch Wizard が通常状態で開いている時、header に `Close` button は表示されず footer に `Cancel` が表示される。
2. Launch Wizard が open-error state で開いている時、header に `Close` button は表示されず footer に `Close` が表示される。
3. footer dismiss、backdrop click、または Esc を使う時、通常状態なら backend cancel、open-error state なら local close に合流し、既存の cancel semantics を維持する（ただし backdrop click の扱いは 2026-05-15 Flow Redesign の FR-044 で改訂され、Wizard backdrop click は dismiss を実行しない）。

### US-21: Launch Wizard は Quick Start fast path と Runtime 確認を分離する（P0、2026-05-15）

ユーザーとして、Launch Agent / Start Work Wizard の最初に Quick Start を確認し、保存済み profile で始められる場合は Agent 設定を繰り返したくない。一方で Runtime / Docker は実際の worktree 解決後の状態に依存するため、Quick Start でも最後に確認したい。

1. Quick Start entry がある時、Launch Wizard を開くと最初の画面は Quick Start / Running session / Manual setup の選択を表示する。
2. Quick Start entry を選択し footer の `Continue` を押すと、Agent / Model / Reasoning / Version / Permission の手動設定はスキップされる。
3. Quick Start entry を選択し worktree が解決されると、Runtime 確認画面だけが表示され、Host / Docker / service / lifecycle を確認してから `Launch` できる。
4. Running session を選択した時、footer の primary action は `Focus` になり、新規 launch flow には入らない。
5. Manual setup を選択し `Continue` すると、既存の branch / launch target / agent settings / launch settings を設定してから Runtime 確認へ進む。

### US-22: Launch Wizard は中央 modal の split layout で進捗を表示する（P0、2026-05-15）

ユーザーとして、Continue 後の worktree 作成や Runtime 解決中に画面が止まったように見えないでほしい。

1. Launch Agent または Start Work から Wizard を開く時、どちらも画面中央の同一 modal として表示され、Start Work だけ右 drawer にならない。
2. Wizard が開いている時、Wizard 外の backdrop をクリックしても Wizard は閉じず、backend cancel も local close も発火しない。
3. Wizard が開いている時、左側に progress rail、右側に現在の選択 / 設定 pane が表示される。
4. Continue 後に worktree / runtime 解決が進行中である時、left rail に stage と message が表示され、Back / Cancel / primary action は disabled になる。
5. runtime 解決が失敗した時、Wizard は閉じず、エラーと再操作可能な状態を表示する。

### US-23: Runtime 確認画面は設定フォームを再表示しない（P0、2026-05-15）

ユーザーとして、Manual setup 後の Runtime 確認画面では Host / Docker など実行環境だけを調整したい。

1. Manual setup を選択して Agent / Launch settings を入力し `Continue` 後に Runtime context が解決されると、Agent / Model / Version / Permissions / Fast Mode などの設定フォームは表示されず、既存選択は読み取り専用 summary として表示される。
2. Runtime context が解決された時、Runtime 確認画面の editable control は Runtime target / Docker service / Docker lifecycle に限定される。
3. Quick Start を選択し Runtime context が解決されると、Quick Start の Agent 設定フォームは表示されず、summary と Runtime controls だけを表示する。

### US-24: Settings で選んだ agent は Runtime confirmation 後も保持される（P0、2026-05-15）

ユーザーとして、Manual setup の Settings step で agent を明示的に切り替えた後、Continue で Runtime confirmation に進んでも、自分が選んだ agent が前回 Launch agent に巻き戻らずに保持されてほしい。

1. Wizard を開いた状態で previous launch profile が agent X の preference を持つ時、Settings step で agent を Y に切り替えて Continue を押すと、Runtime confirmation 解決後も `selected_agent_id` は Y のままで、PTY 起動時の `LaunchConfig.agent_id` も Y を反映する。
2. Wizard を開いて Settings step で agent を Y に切り替えた時、custom agent CRUD で agent options cache が refresh されて hydration が再実行されても、`selected_agent_id` は Y のまま保持される。
3. Wizard 初期 open 時の preferred agent 適用は変更せず、user が agent 選択を一度も触らずに Continue した場合は既存通り preferred agent（= X）が維持される。

### US-16: Execution Mode Resume は agent の interactive picker を起動する（P0、2026-05-18）

ユーザーとして、Launch Agent の Execution Mode で `Resume` を選んだ時、Quick Start で session id を指定するのではなく、選択中 agent 自身の interactive picker を起動してほしい。

1. Claude Code を選択中、Execution Mode `Resume` で Launch すると、`claude --resume` のみが起動引数に渡り、Claude Code の session picker UI が開く。
2. Codex を選択中、Execution Mode `Resume` で Launch すると、`codex resume` のみが起動引数に渡り、`--last` は付与されず Codex picker が開く。
3. Quick Start で `Resume` 候補を選択し Launch すると、従来通り `claude --resume <id>` / `codex resume <id>` のように saved session id が引数に渡る。
4. Execution Mode `Continue` を選択中、Launch すると `claude --continue` / `codex resume --last` のように agent の "continue last" 引数が渡る。

### US-17（2026-05-18）: Picker 非対応 agent では Execution Mode Resume option を非表示にする（P0）

ユーザーとして、session picker をサポートしない agent を選んでいる時、Execution Mode の `Resume` 選択肢を表示してほしくない。

1. Gemini / Opencode / Openclaw / Hermes など picker 非対応 agent を選択中、Launch Wizard を表示すると、`execution_mode_options` から `Resume` が除外され、Normal / Continue のみが表示される。
2. Claude Code または Codex を選択中、Launch Wizard を表示すると、`execution_mode_options` は Normal / Continue / Resume の 3 つを含む。
3. Execution Mode `Resume` を選択している状態から picker 非対応 agent へ切替えた時、`normalize_execution_mode` が走ると現在 mode は `Continue` に丸められる。
4. Custom agent の config に `supports_resume_picker = true` が設定されている時、その custom agent を選択すると `execution_mode_options` に `Resume` が含まれる（default は false）。（廃止済み：設計正本 #7007 項目 13 の決定「Custom Agents と Backends は廃止する」により、この行のうち「Custom Agents」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）

エッジケース（2026-05-18）：前回 successful Launch Agent session の `session_mode` が `Resume` であった場合、Wizard は `mode = "resume"`, `resume_session_id = None` で復元し、Execution Mode Resume = picker mode として開く（session id は再利用しない）。Execution Mode `Resume` を選択中に Quick Start 候補を再選択した場合、Quick Start 経路の `resume_session_id` が優先され、launch config に session id が付与される。picker 非対応 agent で前回 `SessionMode::Resume` profile が残っている場合、agent capability に合わせて `mode = "continue"` に正規化する。

### US-25: LINKED ISSUE は Issue Bridge 起動時のみ read-only 表示にする（P1、2026-05-20）

ユーザーとして、Launch Wizard の "Linked issue" セクションは Knowledge Issue Bridge から起動した時だけ、関連付けされている Issue 番号を read-only で確認できる形で表示してほしい。

1. Knowledge Issue Bridge の Issue カードから Launch Agent を起動した（`linked_issue_kind = Some(Issue)`, `linked_issue_number = Some(N)`）時、Manual setup フォームを表示すると "Linked issue" セクションが表示され、`Issue number: #N` テキストだけが読み取れて `<input>` 要素は描画されない。
2. Knowledge SPEC Bridge の SPEC カードから起動した（`linked_issue_kind = Some(Spec)`）時、Manual setup フォームを表示しても "Linked issue" セクションは描画されない。
3. Workspace card "Add Agent to This Work" を owner が `Issue #N` の状態で起動した（`linked_issue_kind = None`, `linked_issue_number = Some(N)`）時、"Linked issue" セクションは描画されない。
4. Branches window から branch を選んで直接 Launch Agent を起動した時、"Linked issue" セクションは描画されない。

### US-26: Knowledge Bridge Launch uses a dedicated branch worktree（P0、2026-05-20）

ユーザーとして、Issue / SPEC の Knowledge Bridge から Launch Agent した時、default integration branch の `develop` 上で agent が起動しないでほしい。Knowledge item に紐づく専用 branch/worktree で起動されることで、共有 branch を汚さず、同じ Issue/SPEC の再起動時も同じ作業場所へ戻れる（本 US の要件は第2部の冒頭に続く）。

受け入れシナリオ（原典第2部冒頭、原文のまま。要件は FR-060〜FR-064、受け入れは AC-033〜AC-035）：

1. Given Issue Bridge から Issue #N の Launch Agent を起動した, When Launch Wizard が開く, Then target branch は `work/issue-N` になり、Launch confirmation 後の agent working directory はその branch の worktree になる。
2. Given SPEC Bridge から SPEC #N の Launch Agent を起動した, When Launch Wizard が開く, Then target branch は `feature/spec-N` になり、Launch confirmation 後の agent working directory はその branch の worktree になる。
3. Given `work/issue-N` または `feature/spec-N` の worktree が既に存在する, When 同じ Knowledge item から Launch Agent する, Then 既存 worktree を再利用する。
4. Given target branch は存在するが worktree が存在しない, When Launch confirmation が実行される, Then その branch の worktree を作成して agent を起動する。
5. Given target branch が存在しない, When Launch confirmation が実行される, Then selected base branch から target branch を作成し、その worktree で agent を起動する。

### US-27: Worktree Action exposes Resume and Launch Agent separately（P0、2026-05-21）

ユーザーとして、Worktree / Branches surface で選択中の worktree に対して `Resume` と `Launch Agent` を明示的に使い分けたい。

1. Branches / Worktree row をダブルクリックすると、既存通り `Launch Agent` wizard が開く。
2. row を選択している時、toolbar / Worktree Action には `Resume` と `Launch Agent` の 2 つの action が並ぶ。
3. 選択 worktree / branch に複数の resumable session がある時、`Resume` action を押すと最終活動時刻が最も新しい session を直接復元する。
4. 選択 worktree / branch に複数の resumable session がある時、`Launch Agent` を開くと Quick Start / Resume 候補に複数 session が最新順で表示され、ユーザーが明示的に選択できる。
5. 選択 worktree / branch に resumable session がない時、`Resume` action を押すと branch notice に失敗理由を表示し、`Launch Agent` action は引き続き利用できる。
6. 最新 resumable session が既に live window として起動中である時、`Resume` action を押すと新規起動せず既存 window を restore / focus する。

### 2026-05-21 Follow-up: Windows Launch Agent Continue Worktree Resolution

Windows users launching an agent from Launch Wizard must be able to press `Continue` even when the initially active project root is not itself the selected branch worktree. Runtime/worktree resolution must find the target branch through Git worktree metadata before relying on current-branch probes（要件は FR-071〜FR-073、受け入れは AC-039〜AC-041）。

### US-28: Launch Wizard shows explicit start methods（2026-05-22）

ユーザーとして、Launch Wizard の最初の選択肢で「何が始まるのか」を一目で判断したい。

1. Launch Wizard を選択 branch/worktree で開く時、Start methods が表示されると "Quick start" copy ではなく "Start methods" として開始方法が表示される。
2. 直近 Launch Agent 設定がある時、"Configure and start" を選ぶと直近設定を引き継いだ設定フォームが開き、ユーザーは agent/model/runtime などを確認・変更して新しいセッションを開始できる。
3. 直近 Launch Agent 設定がある時、"Start with last settings" を選ぶと前回セッションを resume せず、直近設定を使って新しいセッションを開始する。
4. 選択 branch/worktree に複数の resumable session がある時、"Continue last session" は最新の 1 件だけを対象にし、古い session は候補として列挙しない。
5. 選択 branch/worktree に複数の live session がある時、"Focus running session" は最新の 1 件だけを対象にし、古い live session は候補として列挙しない。
6. resumable session または live session が無い時、対応する開始方法は disabled 表示となり、利用できない理由が分かる。
7. 各開始方法が表示される時、agent/model/runtime/session/focus 対象が短い summary と badge で判別できる。

### US-29: Runtime confirmation does not create a worktree（2026-05-22）

ユーザーとして、Launch Wizard の Runtime confirmation では対象 branch の worktree 作成を待たず、最終的な Launch 実行時にだけ worktree を作成または再利用してほしい。

1. target branch の worktree がまだ存在しない時、`Continue` を押して Runtime confirmation を表示しても `git worktree add` は実行されず、target branch の worktree directory も作成されない。
2. target branch の worktree がまだ存在しない時、Runtime confirmation で最終 `Launch` を押すと、既存の launch preparation が target branch の worktree を作成または再利用し、その worktree を agent working directory とする。
3. repo root / develop worktree に Docker compose/devcontainer 設定がある時、Runtime confirmation を表示すると worktree materialization なしで Docker runtime choices が表示できる。
4. target branch の既存 worktree がある時、Runtime confirmation を表示すると既存 worktree の Docker context を参照してよいが、新規 worktree は作成しない。

注記：本節は US-19／FR-036〜FR-039 の Two-Phase 方針（Phase 1 で worktree を解決してから Docker を決める）と緊張関係にある。原典は両方を現行として保持しており、転記もそのまま併記する。

### US-30: Chrome actions close or advance even after select interaction（2026-05-23）

ユーザーとして、Launch Wizard 内で select を操作した後でも、footer の `Create and Launch` / `Launch` / `Continue` / `Cancel` / `Back` が必ず反応してほしい。

1. select 操作で interaction guard が active になった時、footer の `Create and Launch` を押すと pending `launch_wizard_state` が flush され、Launch 成功後の close state が frontend に反映される。
2. select 操作で interaction guard が active になった時、footer の `Cancel` を押すと pending close state が処理され、backend wizard が既に破棄済みでも modal が残らない。
3. guard release によって wizard が既に閉じた時、chrome action handler が続行しても stale `submit` / `cancel` / `back` action を backend に追加送信しない。
4. native select dropdown を開いたまま state update が届く時、select の `change` / `focusout` / `Escape` で interaction が終わると既存どおり最新の deferred state だけが flush され、select commit は失われない。

### US-31: Start Work launch actions show immediate progress and visible failures（2026-05-23）

ユーザーとして、Start Work / Launch Wizard で `Launch Agent` や `Create and Launch` を押した直後に、操作が受け付けられたことと起動先が準備中であることを画面上で確認したい。

1. Start Work の Start methods が表示されている時、`Launch Agent`（`Configure and start`）を押すと button / modal は即座に busy state を表示し、guard が残っていても `use_start_method` が処理される。
2. Launch Wizard の最終確認で `Create and Launch` を押す時、backend が agent window を準備している間、modal は `Launching...` の busy state を表示し、新規 Agent window は `Launching...` / launch progress overlay を表示する。
3. launch completion が `Window not found` などで失敗した時、起動先 window が追跡できないと起動元 client に `LaunchWizardOpenError` が表示され、ユーザーは失敗理由を確認できる。
4. 起動中に user が Cancel / Close を押す時、frontend pending state が残っていても modal は stale disabled state に閉じ込められず、既存の cancel / local close contract が維持される。

### US-32: Windows host launches use shell-safe worktree paths（2026-05-25）

ユーザーとして、Windows 版で Start Work / Launch Agent を実行したとき、agent と shell が通常の drive/UNC path を cwd / `GWT_PROJECT_ROOT` として受け取ってほしい。

1. `git worktree list` や canonicalization が `\\?\E:\gwt\work\20260525-0919` を返す時、Start Work / Launch Agent が host process を準備すると `cwd` と `GWT_PROJECT_ROOT` は `E:\gwt\work\20260525-0919` になる。
2. PowerShell が `Microsoft.PowerShell.Core\FileSystem::\\?\E:\gwt\work\20260525-0919` を表示し得る path を受ける時、gwt が child process 用 path を構築すると provider prefix と verbatim prefix は削除される。
3. UNC verbatim path `\\?\UNC\server\share\work` が worktree path として流入する時、child process path は `\\server\share\work` になる。
4. Docker runtime launch が container cwd を使う時、Docker-specific `GWT_PROJECT_ROOT` は既存どおり保持される。

### US-33: Claude Code Fast mode can be enabled before launch（2026-05-27）

ユーザーとして、Launch Wizard で Claude Code を起動する時に Fast mode を最初から有効化したい。

1. Claude Code を選択し Fast mode を有効化する時、launch config を構築すると Claude Code process は session-local settings override として `fastMode=true` を受け取る。
2. Claude Code Fast mode を無効のまま起動する時、gwt は `fastMode=true` を注入しない。
3. Codex を選択し Fast mode を有効化する時、既存の Codex `service_tier=fast` contract は維持される。
4. Gemini など Fast mode 非対応 agent を選択する時、Fast mode control は表示されず、launch config にも反映されない。
5. Claude Code 側で Fast mode が組織設定・usage credits・rate limit により使えない時、agent process が起動しても gwt は launch failure にせず Claude Code の通常エラー/フォールバック表示に任せる。
6. Given Windows で windows_shell に PowerShell 7 または Windows PowerShell を選択し Claude Code の Fast mode を有効化する, When エージェントを起動する, Then claude プロセスは有効な fastMode 設定を受け取り `Error: Invalid JSON provided to --settings` で終了しない。（2026-06-10 Fix 節「受け入れシナリオ追加 (US-33)」、原文のまま。要件は FR-166・FR-167）
7. Given PS wrapper 経由の launch 引数に `"` を含む文字列がある, When PowerShell スクリプトが生成される, Then 引数は MSVCRT 互換エスケープ済みで子プロセスへ原文どおり届く。（2026-06-10 Fix 節「受け入れシナリオ追加 (US-33)」、原文のまま。要件は FR-166・FR-167）
8. Given Host runtime で Fast mode / ultracode を有効化する, When launch config が構築される, Then `--settings` の値は `~/.gwt/tmp/` 配下の JSON ファイルパスであり、ファイル内容は有効な JSON である。（2026-06-10 Fix 節「受け入れシナリオ追加 (US-33)」、原文のまま。要件は FR-166・FR-167）

### US-3 への追記（2026-05-29）: Claude 既定モデルラベルの追従（Opus 4.8）

> #8925 で版付きラベルを廃止した。現行の表示は FR-182 を参照。

Launch Wizard の Claude モデル候補先頭 `Default (...)` は Claude Code CLI の現行既定モデルを情報表示するラベルであり、`Default` 選択時は `--model` を渡さず CLI 既定に委ねる。Claude Code 本体の既定が Opus 4.8 へ更新されたため、ラベルと xHigh effort の説明文を Opus 4.8 に追従させる（後者の説明は 2026-06-10 の effort 既定追記で supersede される）。

1. Claude を選択したとき、モデル候補先頭は `Default (Opus 4.8)` と表示される。
2. xHigh effort の説明は `Opus 4.8 default` を指す（2026-06-10 追記で supersede）。
3. `Default (Opus 4.8)` を選択しても launch 引数に `--model` は含まれない。

### US-3 への追記（2026-05-29）: 設定コントロールの UI/UX 改善（表現要件）

US-3 は提示する選択肢を規定していたが、各入力をどの操作コントロールで表現するかは規定していなかった。本追記は入力ごとの操作パターンを明文化する。データソース（options の order・default・description）と各 `set_*` wizard action・送信値は不変であり、変更は frontend に閉じる。

設計原則：Reasoning は順序＋強度を持つ ordinal 値であり snap 付きスライダーで提示する。選択肢が少数で相互排他な入力は segmented control で提示する。真偽値はトグルスイッチで提示する。候補が多い / ラベルが長い入力は dropdown を維持する。新規コントロールは SPEC-2356 design token に準拠し dark / light 両テーマへ自動追従する。

1. Reasoning スライダー：reasoning を表示する agent では、Reasoning は ordinal 段階を snap するスライダーで提示され、選択段の `description` を直下にライブ表示する。段階数は agent / model に応じて変化する（Codex 4 段、Claude sonnet 4 段、Claude opus 6 段）。
2. Auto の分離：`Auto` を持つ場合、`Auto` はスライダーと分離したトグルとして提示する。`Auto` ON の間はスライダーを dim / disable し、OFF にすると直近に選んだ ordinal 段階へ戻す。Codex は `Auto` を持たないため Auto トグルを表示しない。`Auto` ON 時の送信値は `"auto"`、OFF 時はスライダー段階の `stored_value` であり、既存 `set_reasoning` を使う。
3. 件数適応コントロール：少数・短ラベルの相互排他入力（Target=Agent/Shell、Runtime target=Host/Docker、Windows shell、Execution mode）は segmented control で提示する。Model / Version / Docker service / Docker lifecycle は dropdown を維持する。Agent は builtin が少数（しきい値以内）のときは segmented、custom 追加等で件数しきい値を超えた場合は自動で dropdown に fallback する。
4. 真偽トグル：Skip permissions と Fast mode はトグルスイッチで提示する。内部は本物の `<input type="checkbox">` を保持し、視覚のみトグル化する。
5. アクセシビリティ：スライダーはネイティブ `range` の semantics を保ち、segmented は `role=radiogroup` + 矢印キー移動、トグルは内部 checkbox の semantics を維持する。既存の wizard focus trap・draft 同期・再描画フローを壊さない。
6. 不変条件：いずれのコントロールへ置換しても、agent / model 切替時の reasoning options 再構築、利用不可 custom agent の disabled 表示、launch request の送信値・契約は従来と同一である。

対象外（本追記）：レイアウト / 情報設計の再構成、progress rail の刷新。reasoning options の値・既定・段階数そのものの変更。

### US-34: Claude Code Ultracode を起動時に選択できる（2026-05-30）

（一部置き換え、2026-12-26 に明記：モデルと推論は選ばせない。後継は FR-183。担当も選ばせない。後継は FR-189。削除せず明記して残す）

ユーザーとして、Launch Wizard で Claude Code (Opus) を起動する時に、最上位 effort tier `ultracode` を選びたい。ultracode はモデルへ xhigh を送りつつ dynamic workflow orchestration を有効化する Claude Code 固有の session setting であり、effort level には含まれない。前提：利用可能なのは xhigh をサポートする Opus 4.7 / 4.8 のみ。Claude Code >= v2.1.154 かつ workflows 有効（`disableWorkflows:true` または env `CLAUDE_CODE_DISABLE_WORKFLOWS=1` で無効化される。キー不在=有効）。

1. Claude Code (Opus) を選択し、installed Claude Code が v2.1.154 以上かつ workflows 有効である時、Reasoning ステップを表示すると reasoning 候補に `Ultracode` が `Max` の下（最上位）に opt-in として表示される（既定は xHigh のまま）。
2. `Ultracode` を選択する時、launch config を構築すると Claude Code process は session-local `--settings` override で `ultracode=true` を受け取り、`CLAUDE_CODE_EFFORT_LEVEL` には `ultracode` を渡さない。
3. Fast mode と Ultracode を同時に有効化する時、launch config が構築されると `--settings` は単一 JSON `{"fastMode":true,"ultracode":true}` に統合される。
4. installed Claude Code が v2.1.154 未満、または workflows が無効、または model が Opus 以外である時、Reasoning ステップを表示しても `Ultracode` は候補に表示されない。
5. 過去 session が `reasoning=ultracode` を保存している時、その値が現在の agent/model で利用不可であれば Wizard は options 再検証で agent 既定値へ正規化し、launch config に ultracode を漏らさない。
6. 何らかの経路で Codex に `reasoning=ultracode` が渡る時、Codex の launch config を構築しても `-c model_reasoning_effort=ultracode` を送出せず reasoning override 自体を skip する。

対象外（本追記）：launch-build 時点での version 再 gating。project/local `.claude/settings.json` による workflows 無効の起動前検出。ultracode を既定 reasoning にすること。

### US-35: Claude Code latest launch avoids bunx package-link failure（2026-06-01）

ユーザーとして、Launch Wizard または startup restore で Claude Code の Version `latest` を起動する時、macOS/Linux で bunx の package-link / executable resolution failure によって Error pane にならず、Claude Code の端末出力へ到達してほしい。根本原因：Claude Code 2.1.159 の npm package は postinstall で platform-native binary を配置するが、bunx 1.3.11 では link failure が発生し、同環境で `npx --yes` は成功する。

1. macOS/Linux で Claude Code `latest` を起動する時、both `npx` and `bunx` are available であれば launch config は `npx --yes @anthropic-ai/claude-code@latest ...` を使う。
2. macOS/Linux で Claude Code `latest` を起動する時、`npx` is unavailable but `bunx` is available であれば launch config は fallback として `bunx @anthropic-ai/claude-code@latest ...` を使う。
3. macOS/Linux で Codex/Gemini/latest または custom Bunx agent を起動する時、既存の bunx-first behavior は維持される。
4. Windows host launch では既存の `.cmd` priority and npm `_npx` repair path are unchanged。

対象外（本追記）：bunx cache / temp directory の自動削除や修復。Windows runner selection / `_npx` repair logic の変更。

### US-36: Raw TTY remains the primary launch surface（2026-06-01）

ユーザーとして、Agent window が作成されて PTY / xterm に到達した後は、terminal の前面に launch progress / status detail overlay を被せず、CLI が出す raw TTY content をそのまま見たい。

1. Agent terminal window が `running` status と launch detail を受け取る時、terminal body を描画しても `.terminal-overlay` は visible にならず、xterm が前面に残る。
2. Agent terminal が pre-output startup failure になり `error` status と detail を受け取る時、`terminalHasOutput(windowId)` が false でも error detail overlay も表示されず、terminal surface は xterm のまま残る。
3. Agent terminal が一度でも output / pending output / snapshot を持った後に `error` / `stopped` status になる時、status が更新されても overlay は terminal content を覆わない。

対象外（本追記）：Docker Progress modal / Error modal の表示仕様変更。Agent launch backend protocol の新規 event 追加。`launch_runtime.rs` の package runner / PTY spawn behavior の変更。

### US-37: Runtime 確認画面から安全に戻れる（P0、2026-06-04）

ユーザーとして、Runtime 確認画面で選択を間違えたとき、Cancel して一からやり直すのではなく Back で設定に戻りたい。調査の結果、US-5 シナリオ1 が Runtime 確認画面で破れていることが判明した（`show_back_button()` の条件と `Back` handler の no-op）。runtime 解決は無副作用であり、実 worktree 作成・window 起動は `Launch` completion でのみ発生するため、ステップ間を Back / progress rail で自由に往復しても安全である。

1. runtime 解決後の確認画面で Back ボタンが表示される。
2. Back を押すと直前の設定 (Settings) に戻り、agent / model / runtime target / docker service / lifecycle の選択が保持される。
3. Settings で branch を変更しなければ、再び Runtime へ進んだとき再解決は発生せず選択は保持される。
4. Settings で branch を変更した場合のみ Runtime が再解決され、その際も runtime target 等のユーザー選択は Host にリセットされず保持される。

### US-38: 4入口 + Setup 3ステップの一貫したフロー（P1、2026-06-04）

ユーザーとして、ウィザードの入口と Setup フローが明確な段で構成され、各段で Back / Next が一貫し、progress rail から任意ステップへ移動できてほしい。

1. 入口は「新規設定して起動 (Setup) / 前回設定で即起動 / 最近のセッション / 実行中に合流」の4択を提示する。
2. Setup 選択時、ウィザードは Settings → Runtime → Confirm の3ステップで進む。
3. 各ステップで Back は1つ前のステップに戻り、選択状態を保持する。Settings からの Back は入口に戻る。
4. Confirm は読み取り専用サマリと Launch ボタンを提示し、Launch が唯一の実起動点である。
5. progress rail (Path / Settings / Runtime / Start) のクリックで、解決済み・到達可能なステップへ直接移動できる。未解決状態の Confirm へのジャンプは無視される。
6. Cancel はどのステップでも全選択を破棄してウィザードを閉じる (Back とは別物)。
7. 「前回設定で即起動」「最近のセッション」「実行中に合流」は Setup ステップを経由せず即座に起動 / 合流する。

対象外（本追記）：single-screen 案への移行。Settings ステップ内のフォーム項目のグルーピング刷新。QuickStart / Focus を wizard 外の別 UI に切り出すこと。17-variant `LaunchWizardStep` enum の破壊的削除（内部のフォーカス遷移として保持する）。

### US-39: Start Work opens the Launch Wizard shell immediately（P0、2026-06-07）

ユーザーとして、Project Bar または Command Palette の Start Work を押した直後に、backend の git/network 準備を待たず Start Work の Launch Wizard modal が表示されてほしい。

1. Start Work を押す時、frontend が `open_start_work` を送ると、backend `launch_wizard_state` を受信する前に `Start Work` modal shell が表示され、busy/pending 状態になる。
2. backend が `launch_wizard_state` を返す時、pending modal が開いていると pending 表示は実 wizard state に置き換わる。
3. backend が `launch_wizard_open_error` を返す時、pending modal が開いていると pending 表示は既存の error-only wizard modal に置き換わる。
4. Start Work open path で wizard state を構築する時、open 時点では `git fetch origin` / `origin/develop` 復元の network I/O を実行せず、final Launch materialization path で既存の Start Work remote preparation を行う。

対象外（本追記）：Agent terminal window 起動後の overlay / PTY 表示仕様変更。新規 backend protocol event の追加。Start Work branch naming semantics の変更。

### US-3 への追記（2026-06-10）: Claude モデル候補に Fable 5 を追加

> #8925 以降の表示順と既定ラベルは FR-182 を参照。

Claude Code v2.1.170 で新モデル Fable 5（model ID `claude-fable-5`、CLI alias `fable`）がリリースされ、Launch Wizard の Claude モデル候補に `fable` を追加し、Claude Code と同じ順序（`Default` の直後）で提示する。Fable 5 は Opus と同じ effort surface を持つため、reasoning は Opus と同じ effort ladder を共有する。既定モデル（`Default (Opus 4.8)`）は不変。

1. Claude を選択したとき、モデル候補は `Default (Opus 4.8)` / `fable` / `opus` / `sonnet` / `haiku` の順で表示される。
2. `fable` を選択して起動すると、launch 引数に `--model fable` が含まれる。
3. `fable` 選択時の reasoning には Opus と同じ effort ladder（Auto/Low/Medium/High/xHigh(default)/Max、Ultracode は `ultracode_supported` gate 付き）が提示される（xHigh default の記述は同日の effort 既定追記で supersede される）。
4. `fable` + reasoning（auto/ultracode 以外）で起動すると、`CLAUDE_CODE_EFFORT_LEVEL` が選択値で export される（既存挙動どおり）。

対象外（本追記）：frontend の変更（model/reasoning options は backend から動的レンダリング）。`gwt-core` usage/context-limit 周りの fable 専用扱い。fast mode のモデル別 gating。

### US-3 への追記（2026-06-10）: Claude 既定 effort の追従と Auto への変更

（一部置き換え、2026-12-26 に明記：モデルと推論は選ばせない。後継は FR-183。担当も選ばせない。後継は FR-189。削除せず明記して残す）

同日に2段の改訂がある。前段「Claude 既定 effort を Claude Code model defaults に追従」は reasoning 既定を `high` としたが、後段「Claude reasoning 既定を Auto（Claude Code 既定への委譲）に変更」がこれを supersede し、既定を Auto（`CLAUDE_CODE_EFFORT_LEVEL` 非 export）として effort 既定の解決を Claude Code 自身へ委譲する。2026-05-29 追記の「xHigh effort の説明は Opus 4.8 default を指す」も後段で supersede される。現行は後段：

1. Claude（opus / fable / sonnet）選択時、reasoning 既定は `Auto`（Auto トグル ON、スライダーは suspend 状態で中央段に park）。
2. Auto のまま起動すると `CLAUDE_CODE_EFFORT_LEVEL` は export されず、Claude Code が当該モデルの既定 effort を適用する。
3. Auto を OFF にするとスライダーが有効化され、明示選択した値が従来どおり export される。レベルの選択肢（xHigh/Max/Ultracode gate 含む）は不変。
4. Codex の reasoning 既定（medium）は対象外で不変。

### US-3 / Windows Launch への追記（2026-06-10）: Windows host shell wrapper で Bun Claude Code stub を直接実行しない

Windows host shell wrapper 経路では `claude` が shell 内で再解決され、Bun global shim または Claude Code wrapper package の stub `bin/claude.exe` が直接実行される場合があり、Windows が text stub を `.exe` としてロードしようとして Agent launch が止まる問題への対処（要件は FR-135〜FR-138）。

1. Windows Host runtime で `windows_shell` が有効な Claude Code launch を行うとき、gwt は shell wrapper を作る前に agent command を同じ Windows-aware resolver で正規化し、wrapper 内で `claude` / Bun shim が再解決されない。
2. Bun global install の stub が native binary ではなく placeholder text stub の場合、gwt は Windows native loader に渡さず、package の `cli-wrapper.cjs` または platform native optional binary へ迂回する。
3. `.bun/bin/claude.exe` のような Bun global bin shim が PATH 上に先にある場合でも、gwt は対応する global package root を解決し、Windows dialog ではなく terminal-visible launch behavior にする。
4. Bun 管理外の通常 `.exe`、npm `.cmd` shim、`npx.cmd` fallback、Program Files / scoop / winget の executable は従来どおりの挙動を維持する。

### 2026-06-10 追記: Docker launch の準備出力を agent terminal に全量ストリーム表示する（US-Docker-TTY）

受け入れシナリオ（原文のまま。要件は FR-139〜FR-142、受け入れは AC-093〜AC-095）：

1. Docker runtime で Launch Agent を実行すると、PTY 開始前の各準備コマンド（preflight probe / compose ps / compose up / イメージビルド / exec probe）の stdout・stderr 行が、実行中の agent window terminal に逐次表示される。
2. イメージビルドを伴う `docker compose up -d` の進捗行（BuildKit 出力）が terminal にリアルタイムで流れ、ユーザーは進捗を terminal だけで把握できる。
3. 準備ステージが失敗した場合、従来の `[gwt] Launch failed before PTY started.` 要約に加えて、直前までのコマンド出力が terminal に残っており、スクロールバックで原因を確認できる。
4. PTY 開始後の挙動（agent プロセスの入出力）は従来どおりで、準備出力はスクロールバック上に履歴として残る。
5. Console window docker tab / Logs Process facet への配信（SPEC-2809）は従来どおり維持される（二重配信であって移設ではない）。

### 2026-06-12 Fix: Windows PowerShell 7 npm Claude launch cwd and Ultracode option gating

受け入れシナリオ（原文のまま。要件は FR-145・FR-146）：

1. Windows Host + PowerShell 7 + npm-backed Claude Code launch で cwd が `//?/E:/...` として渡されても、spawn 前に drive path へ正規化され、CMD.EXE の UNC current directory warning を誘発しない。
2. Launch Wizard は Claude Code の opus-tier model (`default` / `opus` / `fable`) で selected version が `latest` かつ workflows enabled の場合、installed Claude Code の検出結果に依存せず Ultracode を表示する。
3. Launch Wizard は selected version が pinned semver の場合、Claude Code `2.1.154` 以上で Ultracode を表示し、`2.1.153` 以下または parse 不能な version では表示しない。
4. Launch Wizard は selected version が `installed` の場合、従来どおり installed Claude Code の capability detection を使う。
5. Workflows disabled の場合、selected version が `latest` / supported pinned / installed のいずれでも Ultracode を表示しない。
6. Ultracode は既存契約どおり Claude settings 経由で渡し、`CLAUDE_CODE_EFFORT_LEVEL` へ戻さない。

### 2026-06-13 Amendment: Execution Mode を Start methods へ移す

受け入れシナリオ（原文のまま。要件は FR-147〜FR-151、受け入れは AC-096〜AC-099）：

1. Launch Agent の `Configure and start` で Manual setup を開いた場合、Settings フォームに `Execution mode` field は表示されない。
2. Manual setup から Launch した場合、previous profile や open wizard draft が `Continue` / `Resume` を保持していても、新規 session (`SessionMode::Normal`) として起動する。
3. Start methods は `Continue last session` を正本導線として提供し、保存済み resumable session がある場合は exact resume id で再開する。
4. Start methods は picker-capable agent (Claude Code / Codex / opt-in custom agent) にだけ `Open session picker` を表示し、選択すると `SessionMode::Resume` かつ `resume_session_id = None` の launch request を作る。
5. picker 非対応 agent では `Open session picker` は無効または非表示となり、Manual setup 内に代替の `Resume` option は出ない。
6. `SetExecutionMode` protocol / DTO field は互換用に残すが、通常 frontend 操作からは送信されない。

### US-40: Launch Agent resolves a real base branch from canonical workspaces（2026-07-10、Issue #3272、Container workspace base branch resolution）

ユーザーは normal repository と container workspace のどちらを開いた場合でも、 Agent Kanban と Issue Monitor から Launch Agent を開始できる。gwt は実在する local branch だけを base に使い、unborn HEAD を暗黙作成せず、branch が無い場合は初期 commit が必要であることを説明する。（要件は FR-152〜FR-158、受け入れは AC-100〜AC-103）

受け入れシナリオ（原文のまま）：

1. Workspace home に child bare repository、bare HEAD=`main`、checked-out `develop` worktree がある場合、base branch は `develop` になる。
2. Normal repository の current branch が実在する場合、`develop` / `main` fallback より先に current branch を維持する。
3. Checked-out `develop` / `main` が無い container で bare HEAD=`master` が実在する場合、base branch は `master` になる。
4. Branch が 1 本もない bare repository では launch を続行せず、initial commit 作成を促す明示エラーを返す。
5. Normal repository の HEAD が unborn branch を指す場合、その名前を base に使用せず、他の実在 candidate が無ければ Scenario 4 と同じエラーを返す。
6. Normal repository が detached HEAD でも linked `develop` worktree が実在する場合、base branch は `develop` になる。
7. Project root として bare repository 自体が渡され、bare HEAD=`main` でも checked-out `develop` worktree が実在する場合、base branch は `develop` になる。
8. Repository metadata が壊れて branch の有無を確定できない場合、branch-zero error に置き換えず、原因となった Git error を返す。
9. Checked-out `develop` が無く、checked-out `main` worktree と実在 `main` branch がある場合、base branch は `main` になる。
10. HEAD が指す local ref が malformed / unreadable で Git が branch の有無を確定できない場合、`symbolic-ref` / ref enumeration の具体的 error を返し、branch-zero error に置き換えない。
11. Detached HEAD で checked-out `develop` / `main` は無いが、commit に解決可能な別名の local branch が実在する場合、initial commit を促さず、current/default base branch が選択できないことを示す error を返す。

エッジケース（原文のまま）：

- `Repository::open()` / `current_branch()` が失敗または branchless result を返しても、 child bare / worktree fallback を試す。
- Worktree entry が prunable、path missing、または対応する `refs/heads/*` が無い場合は candidate として使用しない。
- `refs/heads/*` が存在しても commit 以外の object にしか解決できない場合は candidate として使用しない。
- `git symbolic-ref --quiet` は detached を示す status 1 だけを branchless と扱い、それ以外の non-zero status は Git error として保持する。
- Local ref enumeration が success status と warning stderr を同時に返した場合も、壊れた ref を absence と誤分類せず Git error として扱う。
- Branch 名は既存の normalization を通し、空文字や remote-tracking name を返さない。

対象外（本追記、原文のまま）：

- Workspace layout、worktree 作成規則、branch naming の変更。
- Unborn/empty repository への initial commit または branch の自動作成。
- `main_worktree_root()` が外側 repository を誤認し得る既知の pathological nested case。

### 2026-07-15 Update（Issue #3290）: host-shell consumer migration

歴史的な FR-135〜FR-138 の executable-resolution semantics は SPEC-1924 の共通 process plan へ委譲され、本仕様は Launch Wizard の host-shell consumer 契約（FR-159・FR-160）のみを所有する。

受け入れシナリオ（原文のまま）：

1. Given cmd.exe、Windows PowerShell、PowerShell 7 の host-shell launch、When agent command を wrapper へ serialize する、Then central resolved plan の executable と全 arguments を一度だけ quote し、shell 内で PATH 再解決しない。
2. Given resolver が unsafe placeholder または safe target 不在を返す、When Launch Wizard が起動する、Then既存 terminal diagnostic に actionable error を表示し、window と OS loader dialog を発生させない。

### US-41 / AS-41: Manual Launch Holder Arbitration（2026-08-13、Issue #3547）

US-41（原文のまま）: A user opening manual `Launch Agent` can resolve an existing live holder without an error pane or an unsafe parallel writer.

AS-41（原文のまま）: Given the backend returns an exact local live-holder disposition, when the Launch Wizard renders the decision, then it shows holder identity and English `Stop and start successor`, `Move existing pane`, and `Cancel` actions inside the existing shared modal. Stop-and-start remains pending until backend stop acknowledgement and exact terminal proof; Move targets only the exact local `window_id`; Cancel closes with no mutation. Given a remote or Unknown holder, Stop and Move are disabled or omitted with an actionable reason. Given a stale action snapshot, the wizard refreshes classification and never targets another pane or launches speculatively.（要件は FR-161、受け入れは AC-105）

### Issue #4825 superseding amendment: Launch Wizard fast mode view contract

`LaunchWizardView` は汎用の `show_fast_mode` / `fast_mode` のみを公開し、退役した Codex 専用 wire field は公開しない。内部および永続化された Codex preference は引き続きサポートされる。Branch Cleanup の再接続契約では cleanup request に `operation_id` が必須となる（cleanup 本体は repository-browser-window が所有）。本仕様は launch interaction contract の owner として相互参照される。

受け入れシナリオ（原文のまま）：

1. Given a configured Codex Launch Wizard with Fast mode enabled, serialized View contains true generic Fast mode fields and neither retired key.
2. Given an open browser tab holding the old View shape, reloading obtains the current View and the Fast mode toggle remains visible, checked and editable; dark/light headed Chromium produce zero console/page errors.
3. Given a branch or workspace cleanup request without operation_id, deserialization fails with an operation_id diagnostic and no cleanup task starts.
4. Given a current cleanup operation, progress and results keep their identity; reconnect retrieves only the matching operation and reload enumerates the latest live operations.

対象外（本追記、原文のまま）：Persistent/session codex_fast_mode fields, legacy action names, force_filesystem_delete defaults, cleanup safety and deletion semantics, coordinator/discussion storage, and unused chrome localStorage keys are unchanged.

## 機能要件

- **FR-001**: Launch Wizard は QuickStart, branch selection, launch target, agent settings, Docker runtime, completion を段階的に扱う state machine を持つ
- **FR-002**: `LaunchWizardAction` は select/back/cancel/text submit/quick start apply/focus existing/branch target/launch target/agent config/runtime config/submit を表現できる
- **FR-003**: `LaunchWizardView` は現在 step、選択肢、条件付き表示 flag、launch summary を frontend に送る
- **FR-003a**: `LaunchWizardView.agent_options` は builtin agent に加えて config-backed custom agent を含み、builtin-first / custom-after の順序を維持する。利用不可 custom agent は view から除外せず unavailable 状態として表現する（廃止済み：設計正本 #7007 項目 13 の決定「Custom Agents と Backends は廃止する」により、この行のうち「Custom Agents」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-004**: QuickStart は saved sessions と live sessions を統合し、resume/start-new/focus を分岐する
- **FR-005**: branch create flow は `feature/`, `bugfix/`, `hotfix/`, `release/` をサポートする
- **FR-006**: Agent target では `LaunchConfig`、Shell target では `ShellLaunchConfig` を構築する
- **FR-007**: Docker context がある場合、runtime target / service / lifecycle を launch request に反映する
- **FR-008**: Focus existing session は `LaunchWizardCompletion::FocusWindow` を返す
- **FR-009**: Start-new path は visible bounds を受け取り、新規 window 配置 contract に従う
- **FR-010**: frontend/backend transport は `OpenLaunchWizard`, `LaunchWizardAction`, `LaunchWizardState` を canonical protocol とする
- **FR-011**: Launch Wizard は repo-local かつ branch-agnostic な最新 successful Launch Agent session metadata から full profile を読み取り、通常フォーム初期値へ適用する
- **FR-012**: 前回設定復元は selected branch、linked issue、resume session id、live window focus state を復元対象に含めない
- **FR-013**: 前回 Docker 設定は現在の Docker context と照合し、service が無効な場合は現在の suggested service、最初の service、または Host fallback に正規化する
- **FR-014**: Launch Wizard frontend は hydrated content の増減に関わらず、modal shell 内で本文のみをスクロール領域にし、footer の Launch / Cancel 操作領域を本文表示から分離する
- **FR-015**: App runtime は persisted sessions と agent options の Launch Wizard memory cache を持ち、OpenLaunchWizard は hydration event を待たずに previous profile と QuickStart を同期的に構築する
- **FR-016**: Launch 成功、session 停止、custom agent 変更は Launch Wizard memory cache の該当データを更新する（廃止済み：設計正本 #7007 項目 13 の決定「Custom Agents と Backends は廃止する」により、この行のうち「Custom Agents」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-017**: Selected branch に既存 worktree がある場合、Launch Wizard はその worktree を worktree_path と quick_start_root として使い、Docker context もその worktree から検出する
- **FR-018**: Custom agent 変更で agent options cache が更新された場合、開いている Launch Wizard state も refreshed cache で再同期し、LaunchWizardState を再送する（廃止済み：設計正本 #7007 項目 13 の決定「Custom Agents と Backends は廃止する」により、この行のうち「Custom Agents」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-019**: Agent launch preparation は Project Index bootstrap / Issue refresh / status probe の完了を待たずに `LaunchComplete` を送出する
- **FR-020**: Project Index bootstrap は background task として実行され、結果を ProjectIndexStatus と structured log で報告する
- **FR-021**: ProjectIndexStatus event は project root identity を含み、global broadcast されても受信側が対象プロジェクトを判別できる
- **FR-022**: Agent launch 後の Project Index bootstrap は project root 単位で in-flight dedup され、同じ root の重複 background task を作らない
- **FR-023**: Project Index status state は backend/frontend protocol 上の値を型で表現し、`ready` / `skipped` / `error` / `repair_required` の serde 値を維持する
- **FR-024**: `LaunchWizardContext` は `linked_issue_kind` (`Issue` / `Spec`) を保持し、`open_launch_wizard_for_branch` の呼び出し元から伝搬する。`KnowledgeKind::Issue` は `LinkedIssueKind::Issue`、`KnowledgeKind::Spec` は `LinkedIssueKind::Spec` に対応付ける
- **FR-025**: `BranchAction::CreateNew` または `BranchTypeSelect` で prefix を選択した時、`branch_name` が空または直前の prefix と同一であれば、`linked_issue_kind` と `linked_issue_number` から `{prefix}{kind}-{number}` を構築する。kind は `Issue` → `issue`、`Spec` → `spec` の小文字。title slug は含めない
- **FR-026**: Launch Wizard frontend は version / skip permissions / Codex fast mode を `Launch settings` section に描画する
- **FR-027**: Launch Wizard frontend は runtime target / Docker service / Docker lifecycle を `Runtime` section に描画する
- **FR-028**: Launch Wizard frontend は `Advanced` disclosure state を持たず、上記 section は利用可能な項目がある場合のみ描画する
- **FR-029**: Launch Wizard state machine は同一 Wizard 内で agent ごとの draft を保持し、agent 切替前に現在の model / reasoning / version / execution mode / skip permissions / Codex fast mode を保存し、切替先に draft があれば復元する（2026-12-10 のオーナー裁定により、Issue に担当を割り当てる起動では使わない。その起動は担当に設定した値で始める。specs/core/model-capability-mapping.md）（2026-12-25 のオーナー決定で置き換え：モデルと推論は復元しない。保存済みの値は消さず、読まない。ほかの項目の復元は変わらない。後継は FR-183。削除せず明記して残す）
- **FR-030**: Draft が無い agent を選択した場合、Launch Wizard は target agent の有効な既定値へ正規化し、直前 agent の非互換設定を引き継がない
- **FR-031**: Provider 固有の hidden draft 値は、対応していない agent の `LaunchWizardView` と launch request に反映しない
- **FR-162**: Launch Wizard は local user の persisted session history から agent id ごとの latest launch preference を導出する（原典 FR-024・2026-05-11 節。ID 重複のため付番変更）（2026-12-25 のオーナー決定で置き換え：モデルと推論は復元しない。保存済みの値は消さず、読まない。ほかの項目の復元は変わらない。後継は FR-183。削除せず明記して残す）
- **FR-163**: Agent preference の復元対象は model、reasoning、version、execution mode、skip permissions、Codex fast mode に限定する（原典 FR-025・2026-05-11 節。ID 重複のため付番変更）（2026-12-25 のオーナー決定で置き換え：モデルと推論は復元しない。保存済みの値は消さず、読まない。ほかの項目の復元は変わらない。後継は FR-183。削除せず明記して残す）
- **FR-164**: Agent preference は repo / branch を跨いで適用し、runtime target、Docker service/lifecycle、Windows shell、selected branch、linked issue、resume session id、live window focus state は復元対象に含めない（原典 FR-026・2026-05-11 節。ID 重複のため付番変更。なお runtime / Docker 系の除外は 2026-05-12 節で改訂され、repo-local previous profile path が runtime / Docker 系を担う）
- **FR-165**: 復元優先順は open Wizard draft、local user last-used agent preference、agent defaults とする（原典 FR-027・2026-05-11 節。ID 重複のため付番変更）（2026-12-25 のオーナー決定で置き換え：モデルと推論は復元しない。保存済みの値は消さず、読まない。ほかの項目の復元は変わらない。後継は FR-183。削除せず明記して残す）
- **FR-032**: Launch Wizard は repo-local 最新 successful Launch Agent session metadata から `runtime_target` / `docker_service` / `docker_lifecycle_intent` を復元し、通常フォーム初期値に適用する（v11 で一部を置き換え、2026-12-27：`Restart` と `Recreate` は復元しない。US-18 の 2 の注記）
- **FR-033**: Saved `runtime_target=Host` の場合、現在の Docker context の有無に関わらず初期 `runtime_target` を `Host` として表示する
- **FR-034**: Saved `runtime_target=Docker` の場合、現在 Docker context が無ければ `Host` に fallback し、context はあるが saved `docker_service` が現在の services に無ければ既存 FR-013 の正規化 (suggested → first → Host) に従う
- **FR-035**: Launch Wizard の `runtime_target` / `docker_service` / `docker_lifecycle_intent` の復元優先順は `open Wizard draft` → `repo-local previous session` → `docker context default (context 有 → Docker / 無 → Host)` とする
- **FR-175**: Start Work 経路は base 候補と reserved branch 候補のローカル / リモート ref 存在確認をそれぞれ 1 回の `git for-each-ref --format=%(refname) <ref...>` invocation で行う（原典 FR-PERF-001。転記時に付番）
- **FR-176**: Launch Wizard Branch 経路は `branch_worktree_path` から `git branch --show-current` の同期スポーンを取り除き、`WorktreeManager::list` の結果のみで HEAD/linked worktree を解決する（原典 FR-PERF-002。転記時に付番）
- **FR-177**: AppRuntime はプロジェクトタブごとに `gwt_git::worktree::main_worktree_root` の結果を `Arc<OnceLock<PathBuf>>` でキャッシュし、Launch / Start Work / Add Agent / Resume Workspace の各経路で再利用する（原典 FR-PERF-003。転記時に付番）
- **FR-036**: Launch Agent open path は Docker/devcontainer/compose detection と branch worktree fallback を行わず、memory cache と選択 branch metadata だけで Phase 1 view を返す
- **FR-037**: Runtime target / Docker service / Docker lifecycle は resolved worktree path が authoritative に確定した Phase 2 でのみ表示する
- **FR-038**: Phase 1 completion は process launch ではなく runtime resolution request を返し、backend が worktree を解決した後に same wizard session を Phase 2 へ進める
- **FR-039**: `project_root` fallback による Docker UI 表示は禁止する。Docker context は resolved worktree からのみ算出する
- **FR-040**: Launch Wizard frontend は header の visible text `Close` control を描画しない
- **FR-041**: Launch Wizard frontend は footer の dismiss control を唯一の visible dismiss button とし、通常状態は `Cancel`、open-error state は `Close` と表示する
- **FR-042**: Esc と backdrop click は footer dismiss と同じ close helper に接続し、backend protocol / Rust state machine は変更しない（backdrop click の dismiss は FR-044 で改訂）
- **FR-043**: Launch Wizard frontend は Launch Agent と Start Work のどちらでも centered `.modal-shell.is-wizard` を使い、Wizard 固有の `is-drawer` / `is-drawer-shell` 分岐を使ってはならない
- **FR-044**: Launch Wizard backdrop click は dismiss action を実行してはならない。閉じる操作は footer dismiss button と Esc に限定する
- **FR-045**: Launch Wizard は Quick Start / Manual setup / Focus の launch path selection を表現し、Quick Start path では agent 設定 steps を省略しなければならない
- **FR-046**: Quick Start path でも Runtime target / Docker service / Docker lifecycle は resolved worktree context 適用後に確認しなければならない
- **FR-047**: Launch Wizard view は left progress rail の steps / active stage / message / processing lock を frontend に提供しなければならない
- **FR-048**: Runtime resolution は Wizard を閉じずに progress state を先に返し、worktree 解決と Docker context 検出の完了後に同じ Wizard session へ Runtime context を適用しなければならない
- **FR-049**: Runtime resolution 中は Back / Cancel / primary action を disabled にし、Git worktree side effect の途中 cancel を提供しない
- **FR-050**: Quick Start / Running session / Manual setup の選択 UI は row/card selection とし、個別の Resume / Start new / Focus 実行ボタンを表示してはならない。実行は footer primary action に集約する
- **FR-051**: Launch Wizard frontend は Runtime confirmation state では Manual setup / Quick Start selection / Launch settings form を描画しない
- **FR-052**: Launch Wizard frontend は Runtime confirmation state でも `launch_summary` を読み取り専用 summary として表示し、ユーザーが最終設定を確認できるようにする
- **FR-053**: Runtime confirmation state の editable controls は Runtime target / Docker service / Docker lifecycle のみに限定する
- **FR-054**: `LaunchWizardState::apply_hydration` は user が wizard 中に確定した `agent_id` を `previous_profiles.preferred_agent_id` で上書きしてはならない。preferred agent identity の適用は wizard 初期化 (constructor) と `set_agent_id` 経由の明示的 agent 切替に限定する
- **FR-055**: `apply_hydration` は per-agent draft (model / reasoning / version / execution mode / skip permissions / Codex fast mode) の refresh を行ってよいが、その対象は現在選択されている agent_id の draft のみとする
- **FR-056**: Runtime confirmation 経路 (`apply_runtime_context`) と custom agent cache refresh 経路 (`AppRuntime::refresh_open_launch_wizard_from_cache` 相当) は、いずれの経路でも user 選択 agent identity を保持しなければならない（廃止済み：設計正本 #7007 項目 13 の決定「Custom Agents と Backends は廃止する」により、この行のうち「Custom Agents」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-168**: `launch_wizard` は Execution Mode `"resume"` を必ず `SessionMode::Resume` にマップし、`resume_session_id` が `None` でも `SessionMode::Continue` に silent downgrade しない (現実装の `crates/gwt/src/launch_wizard.rs:1277` を撤廃する)（原典 FR-A。転記時に付番）
- **FR-169**: `crates/gwt-agent/src/launch.rs` の Codex builder は `SessionMode::Resume` かつ `resume_session_id` が `None` のとき、引数 `resume` のみを push し `--last` を付与しない。Codex picker mode が成立する（原典 FR-B。転記時に付番）
- **FR-170**: `AgentId::supports_resume_picker(&self) -> bool` を新設し、ClaudeCode / Codex のみ `true` を返す。Custom agent は `CustomCodingAgent::supports_resume_picker: bool` (serde default `false`) で opt-in できる（原典 FR-C。転記時に付番）（廃止済み：設計正本 #7007 項目 13 の決定「Custom Agents と Backends は廃止する」により、この行のうち「Custom Agents」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-171**: `LaunchWizardView.execution_mode_options` は現在選択中 agent が picker 非対応のとき `"resume"` option を除外する。frontend は受け取った options をそのまま render する（原典 FR-D。転記時に付番）
- **FR-172**: `normalize_execution_mode` は agent capability を考慮し、選択中 mode が `"resume"` かつ現 agent が picker 非対応であれば `"continue"` に丸める。`resume_session_id` も `None` に揃える（原典 FR-E。転記時に付番）
- **FR-173**: `execution_mode_value_from_session_mode` は `SessionMode::Resume → "resume"` を返す。前回 profile に `Resume` が含まれる場合、Wizard は `mode = "resume"`, `resume_session_id = None` で復元する（原典 FR-F。転記時に付番）
- **FR-174**: `EXECUTION_MODE_OPTIONS[2].description` を `"Open the agent's session picker"` に更新する。`Continue` の description は現行のままで良い（原典 FR-G。転記時に付番）
- **FR-057**: Launch Wizard view は `linked_issue_kind == Some(LinkedIssueKind::Issue) && linked_issue_number.is_some()` のときのみ "Linked issue" セクションを描画する。それ以外 (`linked_issue_kind = Some(Spec)` / `None`) では描画しない
- **FR-058**: "Linked issue" セクションの value 部分は `<input>` 要素を含まず、label + プレーンテキスト (`Issue number: #N`) で read-only 表示する。値の変更 / クリア操作は frontend からは triggered しない
- **FR-059**: Backend の `LaunchWizardAction::SetLinkedIssue` / `LaunchWizardAction::ClearLinkedIssue` 経路は廃止せず、UI からは triggered されない state を維持する。既存ユニットテスト (line 7105-7108 周辺の `set/clear_linked_issue` action 単体テスト) は GREEN を保つ
- **FR-060**: Knowledge Bridge 起点の Launch Agent は current branch が `develop` / `main` / `master` と一致していても、その current project root を agent working directory として使ってはならない
- **FR-061**: Issue Bridge 起点の target branch は `work/issue-{number}`、SPEC Bridge 起点の target branch は `feature/spec-{number}` とする
- **FR-062**: target branch が既存の場合は branch を再作成せず、既存 worktree を優先し、worktree が無い場合だけ worktree を作成する
- **FR-063**: Knowledge Bridge 起点では Branch target selection をユーザーに表示せず、Launch Wizard は専用 branch を target として固定する
- **FR-064**: Knowledge Bridge 起点の linked issue/spec metadata は既存の `linked_issue_number` / `linked_issue_kind` contract を維持し、window title / linkage store / read-only Linked issue 表示の既存挙動を壊してはならない
- **FR-065**: Branches / Worktree toolbar は `Resume` と `Launch Agent` を別ボタンとして表示し、どちらも branch 未選択時は実行されてはならない
- **FR-066**: row ダブルクリックと modified Enter の activate path は `Launch Agent` を維持し、`Resume` へ変更してはならない
- **FR-067**: `Resume` action は選択 branch の persisted sessions から non-empty agent-native resume id を持つ候補だけを対象にし、`last_activity_at` / `updated_at` / `created_at` の順で最新候補を選ばなければならない
- **FR-068**: `Resume` action が live session と衝突する場合は、同じ session を二重起動せず既存 Agent window を focus しなければならない
- **FR-069**: Launch Agent Quick Start は同じ worktree / branch の複数 resumable session を最新順で表示できなければならない。従来の latest-per-agent 折りたたみだけに限定してはならない
- **FR-070**: resumable session がない場合、`Resume` action は visible branch notice を返し、Launch Agent wizard を開いて代替させてはならない
- **FR-071**: Launch runtime worktree resolution must not call `git branch --show-current` before checking `git worktree list` for the selected branch
- **FR-072**: The GUI launch runtime and `gwt-agent` launch preparation must share the same branch worktree resolution behavior for existing worktrees, stale worktrees, and new worktree creation
- **FR-073**: Runtime confirmation must preserve user-selected Execution Mode and agent settings when refreshed previous profiles arrive after `Continue`
- **FR-074**: Launch Wizard frontend は "Quick start" copy をユーザー向け表示から廃止し、開始方法の見出しを "Start methods" とする
- **FR-075**: Start methods は直接ボタンとして表示し、選択後に footer primary で確定する旧 Quick Start selection model に依存しない
- **FR-076**: Start methods は `Configure and start`, `Start with last settings`, `Continue last session`, `Focus running session` の 4 種類を表示できる
- **FR-077**: `Configure and start` は直近設定をフォーム初期値として引き継ぐが、session resume id と live window focus state は引き継がない
- **FR-078**: `Start with last settings` は直近設定を使って新規 Agent launch を開始し、session resume id を付与してはならない
- **FR-079**: `Continue last session` は選択 branch/worktree 内の最新 resumable session 1 件のみを対象にし、複数 session を一覧展開しない
- **FR-080**: `Focus running session` は選択 branch/worktree 内の最新 live session 1 件のみを対象にし、複数 live session を一覧展開しない
- **FR-081**: Start methods の各項目は、利用可能状態、短い summary、対象 session/window の判別情報、disabled reason を frontend に渡す
- **FR-082**: Launch Wizard Runtime confirmation は target branch の worktree materialization を行ってはならない
- **FR-083**: Runtime confirmation の Docker context は、既存 target worktree があればそれを使い、無ければ current project root / develop root を参照 path として使う
- **FR-084**: Final Launch は既存の `resolve_launch_worktree` / launch preparation path を維持し、target branch の worktree 作成・再利用・移動を担当する
- **FR-085**: Runtime confirmation の progress copy は worktree 作成を示唆せず、runtime context preparation を示す表現にする
- **FR-086**: Launch Wizard footer chrome actions は backend action を送る前に wizard interaction guard を解除し、pending state を flush しなければならない（v8 で置き換え：描き直しで欄が作り直されなくなったので、待たせる仕組みは無い。FR-187・FR-188）
- **FR-087**: Guard release の結果 `launchWizard` と `launchWizardOpenError` がどちらも無い場合、frontend は stale chrome action を backend に送ってはならない（v8 で置き換え：描き直しで欄が作り直されなくなったので、待たせる仕組みは無い。FR-187・FR-188）
- **FR-088**: `<select>` dropdown 保護の既存 contract は維持し、state update の destructive re-render は dropdown interaction 中だけ defer する（v8 で置き換え：描き直しで欄が作り直されなくなったので、待たせる仕組みは無い。FR-187・FR-188）
- **FR-089**: Start methods の direct action は frontend の wizard interaction guard を解除してから backend action を送信しなければならない（v8 で置き換え：描き直しで欄が作り直されなくなったので、待たせる仕組みは無い。FR-187・FR-188）
- **FR-090**: `use_start_method` / `submit` 送信中、frontend は modal busy state、disabled controls、progress cursor、英語の progress copy を即時表示しなければならない
- **FR-091**: Agent launch window が作成された場合、既存 `workspace_state` / `terminal_status` / `launch_progress` 経路で新規 Agent window の launch overlay が見えなければならない
- **FR-092**: async launch completion が tracked window を見つけられない場合、runtime は起動元 client に visible `LaunchWizardOpenError` を返さなければならない
- **FR-093**: 新規 public protocol event は追加せず、既存 `launch_wizard_state` / `launch_wizard_open_error` / `terminal_status` / `launch_progress` を再利用する
- **FR-094**: gwt は child process cwd / host launch env に渡す Windows path から PowerShell provider prefix と Windows verbatim prefix を正規化しなければならない
- **FR-095**: `git worktree list --porcelain` と `rev-parse --git-common-dir` 由来の worktree path は launch boundary に到達する前に child-process-safe path として保持されなければならない
- **FR-096**: Agent launch builder / launch preparation / GUI launch runtime / shell launch runtime は `working_dir` と `GWT_PROJECT_ROOT` を同じ正規化済み path に揃えなければならない
- **FR-097**: Windows PTY spawn は最終防衛線として `SpawnConfig.cwd` を正規化してから `CommandBuilder::cwd` に渡さなければならない
- **FR-098**: 正規化は通常の POSIX path、通常の Windows drive path、Docker container cwd を破壊してはならない
- **FR-099**: 正規化 helper は Unix の非 UTF-8 path bytes を lossless に保持し、Windows prefix として UTF-8 解釈できる入力だけを文字列変換してよい
- **FR-100**: Launch Wizard は Fast mode control を Codex 専用ではなく Claude Code / Codex の provider capability として表示しなければならない（2026-12-25 のオーナー決定で置き換え：Claude Code の Fast は利用クレジットから払うので、許可するまで使わない。Codex の速さの欄は変わらない。後継は FR-184。削除せず明記して残す）
- **FR-101**: Claude Code Fast mode 有効化は global user settings を編集せず、session-local `--settings` override で `fastMode=true` を渡さなければならない（Host runtime での渡し方は FR-167 でファイル渡し化される）
- **FR-102**: Codex Fast mode は既存の `-c service_tier=fast` contract を維持し、Claude Code 実装のために挙動を変えてはならない
- **FR-103**: Persisted session / previous profile / Start with last settings / Quick Start は Claude Code と Codex の Fast mode 選択を復元できなければならない（2026-12-25 のオーナー決定で置き換え：Claude Code の Fast は利用クレジットから払うので、許可するまで使わない。Codex の速さの欄は変わらない。後継は FR-184。削除せず明記して残す）
- **FR-104**: Fast mode 非対応 agent では hidden draft の値が launch config に漏れてはならない
- **FR-105**: Launch Wizard は reasoning options を snap 付きスライダーで提示し、スライダー index と `stored_value` を相互変換して既存 `set_reasoning` action に従来値を送らなければならない（2026-12-25 のオーナー決定で置き換え：起動画面では、gwt が熟練度を知っているツールの推論とモデルを選ばない。Issues の設定の画面では変わらない。後継は FR-183。削除せず明記して残す）
- **FR-106**: reasoning options に `auto` が含まれる場合のみ Auto トグルを表示し、ON で `"auto"` を、OFF で直近 ordinal 段階値を送らなければならない。`auto` を持たない agent では Auto トグルを表示してはならない（2026-12-25 のオーナー決定で置き換え：起動画面では、gwt が熟練度を知っているツールの推論とモデルを選ばない。Issues の設定の画面では変わらない。後継は FR-183。削除せず明記して残す）
- **FR-107**: 少数・短ラベルの相互排他入力は segmented control で提示し、`role=radiogroup` と `aria-checked` で選択状態を公開しなければならない
- **FR-108**: Agent 入力は候補件数がしきい値以内なら segmented、超過時は dropdown に fallback し、いずれの場合も利用不可候補を disabled 表示しつつ送信値契約を維持しなければならない
- **FR-109**: Skip permissions / Fast mode はトグルスイッチで提示し、内部 checkbox semantics と既存 `set_skip_permissions` / `set_fast_mode` 契約を維持しなければならない
- **FR-110**: 新規コントロール（slider / segmented / toggle）は SPEC-2356 design token のみでスタイルし、dark / light 両テーマで判読可能でなければならない
- **FR-111**: Launch Wizard は Claude Opus の reasoning 候補に opt-in の `Ultracode`（`stored_value="ultracode"`, `is_default=false`）を `Max` の後に提示しなければならない。既定は xHigh を維持する（2026-12-10 のオーナー裁定で置き換え：Ultracode は、対応する実行環境が使えるときだけ、エージェント設定の詳細項目として選べる（起動のその場では選ばない）。この行のうち食い違う部分は廃止済み。後継は agent-presets FR-015。削除せず明記して残す）（2026-12-25 のオーナー決定で置き換え：起動画面では、gwt が熟練度を知っているツールの推論とモデルを選ばない。Issues の設定の画面では変わらない。後継は FR-183。削除せず明記して残す）
- **FR-112**: `Ultracode` の表示は、選択 agent が Claude Opus であり、かつ installed Claude Code バージョン >= 2.1.154、かつ workflows 有効のときに限定しなければならない（いずれか不成立または判定不能なら非表示）。判定材料は FR-146 で selected version へ拡張される（2026-12-10 のオーナー裁定で置き換え：Ultracode は、対応する実行環境が使えるときだけ、エージェント設定の詳細項目として選べる（起動のその場では選ばない）。この行のうち食い違う部分は廃止済み。後継は agent-presets FR-015。削除せず明記して残す）
- **FR-113**: workflows 有効判定は env `CLAUDE_CODE_DISABLE_WORKFLOWS` と user global `~/.claude/settings.json` の `disableWorkflows` を参照する（キー不在=有効）。project/local settings の起動前判定は対象外
- **FR-114**: Claude Code の `ultracode` 有効化は global user settings を編集せず、session-local `--settings` override で `ultracode=true` を渡さなければならない。fast mode と併用時は単一 `--settings` JSON に統合する
- **FR-115**: `reasoning=ultracode` のとき `CLAUDE_CODE_EFFORT_LEVEL` を設定してはならない（ultracode は effort 値ではなく、xhigh はラベル単独で送られる）
- **FR-116**: Codex launch builder は `reasoning=ultracode` を受け取っても `model_reasoning_effort=ultracode` を送出してはならない（Claude 専用値のため override を skip する）
- **FR-117**: non-Windows の built-in Claude Code npm-backed launch (`latest` / semver) は `npx --yes` を `bunx` より優先しなければならない
- **FR-118**: non-Windows の Codex/Gemini/custom Bunx launch は既存の `bunx` priority を維持しなければならない
- **FR-119**: Windows package-runner priority (`bunx.cmd`, `bunx`, `npx.cmd`, `npx`) と `_npx` repair behavior は本変更で変更してはならない
- **FR-120**: Agent terminal overlay visibility は Agent terminal では常に無効でなければならない。status detail は xterm 前面の overlay ではなく status chip や logs に留める
- **FR-121**: `runtimeState === "running"` と `runtimeState === "error"` の detail は `.terminal-overlay.visible` を付けてはならない。表示が必要な状態は status chip / terminal banner / logs に委ねる
- **FR-122**: terminal overlay spinner は Agent terminal では動作してはならない
- **FR-123**: `show_back_button()` は runtime 確認画面（旧 `show_runtime_confirmation`）でも Back を非表示にしてはならない。Back は Path 入口以外の全フェーズで表示される
- **FR-124**: `Back` action は runtime 確認画面で no-op になってはならず、フェーズ単位で直前ステップへ戻さなければならない（Confirm → Runtime → Settings → Path）
- **FR-125**: Runtime → Settings の Back は runtime_target / docker_service / docker_lifecycle / 解決済み worktree・docker context を破棄してはならない。戻し遷移で `mark_runtime_context_unresolved()` の破壊的リセットを使ってはならない
- **FR-126**: ウィザードは明示的な WizardPhase（Path / SetupSettings / SetupRuntime / SetupConfirm）を持ち、`view()` の表示フラグを phase から導出しなければならない。17-variant `LaunchWizardStep` は Settings 内のフォーカス遷移として内部保持する
- **FR-127**: Confirm フェーズは読み取り専用サマリを提示し、実 launch（worktree 作成・window 起動）は Confirm の Launch でのみ発生しなければならない
- **FR-128**: progress rail のステップクリックは `goto_step` アクションを発行し、許可されたフェーズ間ジャンプを行えなければならない。Settings で branch を変更したまま Runtime / Confirm へジャンプした場合のみ無副作用の runtime 再解決を行う
- **FR-129**: 入口は ConfigureAndStart / StartWithLastSettings / ContinueLastSession / FocusRunningSession に対応する4択を提示し、即起動系3つは Setup 3ステップを経由してはならない
- **FR-130**: Cancel は全フェーズで `Cancelled` completion を返し、Back と区別されなければならない
- **FR-131**: Start Work command handler は `open_start_work` 送信と同じ turn で local pending wizard shell を表示しなければならない
- **FR-132**: local pending wizard shell は `launch_wizard_state` / `launch_wizard_open_error` / local close で必ず解除されなければならない
- **FR-133**: Start Work open path は remote/network I/O を行ってはならない。`origin/develop` の準備は final Launch materialization に残す
- **FR-134**: Start Work open path は work branch reservation を維持しつつ、base branch は canonical `origin/develop` として wizard state に渡さなければならない
- **FR-135**: Windows Host shell wrapper 適用前に、agent launch command は `gwt-terminal` の Windows spawn resolver と同等の command/arg-prefix 正規化を通らなければならない（executable-resolution semantics は 2026-07-15 Update で SPEC-1924 の共通 process plan へ委譲。本仕様は consumer 契約 FR-159・FR-160 を所有する）
- **FR-136**: Bun-managed Claude Code placeholder `bin/claude.exe` は direct execution せず、safe fallback target (`cli-wrapper.cjs` via node または native optional binary) に解決しなければならない
- **FR-137**: `.bun/bin/<name>.exe` global shim は対応する `.bun/install/global/node_modules/<package>` を探索し、既存の Bun package resolution と同じ保護を適用しなければならない
- **FR-138**: Resolver 共有化は `.cmd` / `.bat` wrapper、npx repair、non-Bun executable の既存挙動を変更してはならない
- **FR-139**: Docker runtime の agent launch 準備で実行される外部コマンド（docker probe、compose ps/up/restart、exec probe、bundle 準備）の stdout/stderr 行は、起動対象 agent window の terminal バッファへ逐次書き込まれなければならない
- **FR-140**: 準備出力の terminal 表示は SPEC-2809 の Process Console 配信を置き換えず、両 surface への並行配信としなければならない
- **FR-141**: 準備出力行は ANSI escape の除去・既存の redaction（secrets）適用後のテキストとして terminal に表示しなければならない
- **FR-142**: Host runtime の launch（PTY 即時開始）の既存挙動は変更しない
- **FR-166**: `build_powershell_command_script` は native コマンド引数を MSVCRT 互換エスケープで忠実に子プロセスへ届けなければならない。生成スクリプトは `$PSNativeCommandArgumentPassing = 'Legacy'` を最初に設定し、PS バージョン・ターゲット種別（.exe / .cmd）による挙動差を排除しなければならない（原典 FR-105・2026-06-10 PS quoting fix 節。ID 重複のため付番変更）
- **FR-167**: Host runtime の Claude Code session settings（fastMode / ultracode）は `~/.gwt/tmp/claude-settings-<toggles>.json` への materialize + ファイルパス渡しを正本とし、書込失敗時のみインライン JSON へフォールバックする。Docker runtime はインライン JSON を維持する（原典 FR-106・2026-06-10 PS quoting fix 節。ID 重複のため付番変更）
- **FR-145**: Windows child process path normalization must strip both backslash verbatim prefixes (`\\?\`) and slash verbatim prefixes (`//?/`) before launch runtime or PTY spawn hands cwd to a Windows child process（原典は番号のみ太字なしで記載）
- **FR-146**: Launch Wizard must evaluate Claude Ultracode availability from selected version + workflows capability, not only from installed-version detection captured at wizard hydration time
- **FR-147**: Manual setup の Launch Agent settings form は `Execution mode` control を表示してはならない
- **FR-148**: Manual setup launch は常に new session として `SessionMode::Normal` を使わなければならない
- **FR-149**: Start methods は `Open session picker` を picker-capable agent の開始方法として提供し、agent CLI picker mode (`Resume` with no id) を起動できなければならない
- **FR-150**: Existing exact resume (`resume_session_id` あり) と latest continue は Start methods / Resume Picker 側に集約し、Manual setup の設定項目としては扱わない（廃止済み：設計正本 #7007 項目 37,193 の決定「「セッションを選ぶ」画面（再開ピッカー）は作らない」により、この行のうち「「セッションを選ぶ」画面（再開ピッカー）」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-151**: 既存 protocol compatibility のため execution mode DTO/action は残し、old frontend / persisted profile の入力を受けても Manual setup の既定 launch semantics を壊してはならない
- **FR-152**: Base branch resolver は (1) project root が Git worktree の場合の実在 current branch、(2) usable worktree の `develop` then `main`、(3) child bare/main repository HEAD の実在 branch、の順で candidate を評価しなければならない。Branch 名は既存の normalization を通し、空文字や remote-tracking name を返さない
- **FR-153**: Resolver は candidate を返す前に対応する `refs/heads/<name>` が commit に解決可能であることを確認し、unborn HEAD や stale worktree branch を返してはならない
- **FR-154**: Container fallback は `main_worktree_root()` の child bare resolution を使用し、ancestor repository を探索する `Repository::discover()` を使用してはならない
- **FR-155**: Branch が 1 本も実在しない場合、resolver は `No branches exist in this repository; create an initial commit first` を返し、branch を自動作成してはならない
- **FR-156**: Agent Kanban launch、Issue Monitor manual launch、Issue Monitor autonomous launch は同じ resolver contract を共有し、caller 固有の分岐を追加してはならない（廃止済み：設計正本 #7007 項目 37,116,127,137,139 の決定「課題カンバン／キューボード…は…入れない／作業画面（カンバン含む）は廃止し」により、この行のうち「課題カンバン／キューボード・作業カンバン」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-157**: Resolver は fallback 順序を評価するために必要な Git operation が失敗した場合、その具体的 error を保持し、branch が無いと確認できない限り FR-155 の branch-zero error に置き換えてはならない
- **FR-158**: Candidate 枯渇後は local refs を status-aware に列挙し、commit に解決可能な branch がゼロと確認できた場合だけ FR-155 を返す。別名 branch が実在する場合は current/default base branch 不在の error、malformed ref がある場合は具体的 Git error を返さなければならない
- **FR-159**: Host-shell wrapper は SPEC-1924 の resolved process plan を受け取り、resolved executable と arguments を一度だけ quote/serialize する。shell 内 PATH 再解決を禁止する
- **FR-160**: resolve failure は既存 Launch Wizard/terminal diagnostic へ写像し、window または native loader dialog を発生させない
- **FR-161**: The frontend must render only typed backend dispositions and must not infer holder liveness or takeover permission from status strings. The decision reuses `.modal-backdrop`, `.modal-shell`, `.modal-header`, `.modal-body`, `.modal-footer`, the WAI-ARIA dialog/focus contract, Operator design/typography tokens, and the existing focus action. No raw color or independent overlay shell is permitted（Issue #3547。権限・terminal proof・successor behavior は SPEC-2359 W-34 が所有し、Issue Monitor delivery / retry は Issue #3548 の範囲で本仕様の対象外）
- **FR-178**: LaunchWizardView shall expose generic show_fast_mode and fast_mode fields only. It shall no longer serialize the Codex-only compatibility fields show_codex_fast_mode and codex_fast_mode. Internal and persisted Codex launch preferences remain supported（原典 Issue #4825 superseding amendment 節の Functional requirements。元は ID なし、転記時に付番）
- **FR-179**: The current frontend shall render and update Fast mode using the generic fields. Reload shall replace stale browser View state with the current authoritative backend View（原典 Issue #4825 superseding amendment 節の Functional requirements。元は ID なし、転記時に付番）
- **FR-180**: Branch and Workspace cleanup requests shall require operation_id. Missing operation_id shall be rejected during deserialization before cleanup begins. Cleanup tasks, tracked progress/results, reconnect and reload responses shall retain the same required identity（原典 Issue #4825 superseding amendment 節の Functional requirements。元は ID なし、転記時に付番）
- **FR-181**: Untagged cleanup compatibility is retired under PM Board 020cbe0d. It is a transient frontend protocol contract, not a persistent-data migration subject to the v9.72.1 floor（原典 Issue #4825 superseding amendment 節の Functional requirements。元は ID なし、転記時に付番）
- **FR-182**: 起動画面と実行環境設定のモデル候補は経由ツールごとに同じ一覧を使う。Claude Code は Default、Opus、Fable、Sonnet、Haiku の順で、既定はモデル指定なし、系列はバージョンを固定せず CLI が解決する。Codex は現行のカタログ順で各バージョンを選べる。過去の US-3 追記の版付き Default 表示と Fable の順序は本要件で置き換える（#8925）。（2026-12-25 のオーナー決定で置き換え：起動画面では、gwt が熟練度を知っているツールの推論とモデルを選ばない。Issues の設定の画面では変わらない。後継は FR-183。削除せず明記して残す）
- **FR-183**: 新しい作業を始める画面は、どの入口でも、熟練度の対応表にあるツール（specs/core/model-capability-mapping.md）のモデルと推論を選ばせない。課題が無い作業は、だれも決めていない時の熟練度と推論で始め、そのモデルと推論を画面に出す。「前回の設定で始める」も同じとする。続きから始める時は、その会話のモデルのままにする。対応表に無いツールは、つなぎ先を実行環境に保存できるようになるまで、今の欄を残す。
- **FR-184**: 追加の支払いになる速さは、設定で許可するまで、起動画面に出さず、保存済みの値でも使わない。
- **FR-185**: 起動画面から行う道具の導入、サインイン、更新は、選んでいる branch の名前を起動に渡さない。branch、worktree、リモートの branch は作らない。道具の更新は導入と同じ期限で止め、期限で止めたことを画面に返す。
- **FR-186**: FR-139 の準備出力は、その起動のために動かしたコマンドの行だけを、その window の terminal に書く。同時に準備している別の起動の行を混ぜない。
- **FR-187**: 起動画面の状態は1つの store に置き、React がその状態を描く。更新が届いても、選んでいる途中や書いている途中の欄は同じ要素のまま残り、開いた一覧は閉じず、フォーカスも動かない。更新を後回しにする仕組みは持たない。
- **FR-188**: 選んだ値は、gwt が返事をするまで画面に残る。gwt は答えた操作の数を画面へ渡し、画面はその数で返事がそろったかを決める。別の理由で送られた更新や、先に出ていた返事が後から届いても、前の値に戻さない。返事がそろった後と、つなぎ直した後の最初の更新からは、gwt の値を表示する。書いている文は、つながりが切れて戻った後も残る。
- **FR-189**: 課題に対する起動は、担当を選ばせない（specs/core/work-slots.md の FR-001・FR-002・FR-015）。最初の段は課題とツールとし、初めは「gwt が選ぶ」にする。gwt は、プロジェクトの順で、枠に余裕があって入っているツールを選ぶ。本人は、プロジェクトのツールを 1 つ選んでもよい。始められないツールは、一覧に残して理由を出し、選べない。（2026-12-29 のオーナー決定で一部置き換え：「gwt が選ぶ」は、枠の余裕ではなく、くじで選ぶ（specs/monitor/launch-resolver.md の FR-030）。削除せず明記して残す）
  - 作業枠は gwt が空いているものを取り、画面には出さない。空きが無い時は、どのツールも選べず、同時に動かす数がいっぱいであることと、できることを出す。
  - モデルと推論は、課題の熟練度から gwt が決める。選んだツールで始まる値を、行に出す。
  - 保存した設定を直す画面も、担当ではなくツールの一覧から選ぶ。前に保存した名前と性格は、消さずに残し、画面には出さない。
- **FR-190**: 手で始める画面で作業の内容を書くと、前にあった似た作業を最大 5 件出す。始めることは止めない。
  - 1 件ずつに、種類（前の作業、タスク、仕様、連絡）と題名を、画面の言葉で出す。
  - gwt に開く画面がある物には「Open」を出す。押すと起動の画面を閉じ、検索の結果を開く時と同じ所で開く。開く画面が無い物（タスクに結び付いていない前の作業など）は、題名だけを出し、押せるように見せない。
  - 「Open」で離れた時は、書いた内容を失わない。同じプロジェクトで次に手で始める画面を開くと、書いた内容が 1 度だけ戻り、gwt にも渡る。Cancel で閉じた時と、別のプロジェクトでは戻さない。
  - そのまま新しく始める時は、何も選ばずに進めばよい。
  - 内容を書かずに始めた時に、後から探し直して知らせることはしない。同じ作業が前にあるかは、PM がタスクを登録する時に確かめるため、担当が始まるたびに意味の検索を動かさない（移行元の記録 work-session-continuation の FR-418 は引き継がない。FR-416 はこの要件に置き換える）。
- **FR-191**: 課題の作業を始める前の、道具の許可の確かめが終わるまで、起動画面は閉じない。断られたら、書いた依頼文と選んだ値を残したまま、その画面に理由と直し方を出す。人が先に画面を閉じた時は、知らせで出す。進み具合の「Setup」を押すと、どの段からでも最初の選択に戻る。
- **FR-192**: 人が手で始める入り口（タスクの画面の「Start by hand」、タスクの「Start an agent」、ブランチの「Start here」、課題の無い作業の「Start an agent」）は、どれも同じ 1 枚の「Start by hand」を開く。選ぶのは、始める物（タスク、単発のタスク、端末だけ）、頼むこと、ツール（初めは「gwt picks」）、ブランチ（初めは新しく作る）、動かす場所だけとし、押した入り口の物を選んだ状態で開く。「Start」を 1 回押せば、途中で確かめ直さずに始まる。まだ始められない理由（空きが無い、待っているタスクが無い、頼むことが空、ツールの上限）は、ボタンの横に出す。「gwt picks」のままで始められるツールが 1 つも無い時は、ツールごとの理由を「Tool」の欄のすぐ下に並べる。理由の中の時刻は、人の読む形（「tomorrow at 16:38」）で出し、いつまでか分からない時は書かない。始められなかった理由と、すでに担当がいる時の選択も、同じ 1 枚の中に出す。Docker を選んだのに動かせない時は、このパソコンへ黙って切り替えず、理由を出す。段に分かれた起動の画面は、人が押す入り口からは開かない。
- **FR-193**（FR-192 の続き）: 順番待ちのタスクと、始められなかったタスクの「Launch now」も、同じ「Start by hand」を、そのタスクを選んだ状態で開く。始まる仕事は、順番が来た時に gwt が始めるのと同じ物とし（頼む文、仕様か課題かの扱い、結果をそのタスクに出すこと）、動かす場所は gwt が使う所を選んでおく。どこで動かすかがまだ届いていない時に押したら、届くのを待ってからその場所で始め、このパソコンで黙って始めない。読めなかった時は始めず、理由を出す。この画面では空きを待たず、席は gwt が自分で始める時と同じように決める。終わった担当の席も使う。どの席もふさがっている時は始められず、理由をそのタスクに出す。頼む文は、選んだブランチの今の様子に合わせる。画面の中でほかのタスクやほかの始め方に替えた時は、FR-192 の手で始める仕事になる。この 1 枚で選んだ動かす場所は、その 1 回だけに効く。「Start without Docker」（specs/workspace/docker-devcontainer-ui.md FR-034）も同じである。「プロジェクトが最後に動いた場所で動かす」と決めた候補は、この 1 回と、その会話の再開を数えない。設定は変えない。
- **FR-196**（FR-192 の続き）: 「Start by hand」が後から受け取る物（似た仕事の一覧、ブランチの読み込み）は、初めから場所を取っておき、届いても下の欄と「Start」の位置を動かさない。似た仕事が多い時は、その場所の中で送る。
- **FR-197**（FR-190、FR-192 の続き）: 似た仕事の一覧の 1 件は、名前を 2 行まで、種類と様子を 1 行で出し、「Open」は 1 行の字のまま読める幅を保つ。名前が本文そのままで来ても（題の無い前の作業など）、Markdown の記号（見出し、太字、コード）を外した短い 1 文にする。読み上げの「Open」も同じ名前を使う。
- **FR-194**（FR-192 の続き）: つなぐ先（`origin`）の無いプロジェクトでも、新しいブランチで始められる。土台は、リポジトリが今いる所とし、つなぐ先への読み込みと公開はしない。このプロジェクトのほかの作業フォルダーは、どれも同じプロジェクトの物として扱い、端末を開ける。main などの守られたブランチを選べないことは、つなぐ先の有無によらず変わらない。
- **FR-198**（FR-192 の続き）: 課題の無い作業には、gwt が題名を付ける。人が書いた依頼の、字のある最初の 1 行を、終わりの「。」や「.」を外し、60 字までに短くした物とし、始まった時から、左の一覧、「One-off tasks」、窓の題に出す。同じ題名が、お知らせ、スマホの一覧、PM の会話にも出るので、鍵やパスワードの形をした所は、短くする前に「…」に替える。前に課題があったブランチで始めた時も、この題名を使う。「… is running」のように gwt の状態の文と見分けられない依頼には付けず、ツールの名前で出す。課題の無い作業では、担当の `pane.name` と `workspace.update` はいつも断られるので、担当にはそれを頼まず、断られた事を人への報告に書かないよう伝える。断る決まりは変えない。
- **FR-195**: 手で始めた仕事（`work/issue-<番号>` のほかのブランチ）は、始めた時に GitHub へブランチを作らない。最初の push で、同じ名前のブランチができる。その push に、特別な書き方は要らない。何もせずに終わった仕事は、GitHub に何も残さない。タスクのブランチは、これまでどおり、始めた後に GitHub へ作る。まだ送っていないブランチの扱いは local-git-backend-domain FR-013 による。作業の記録をコミットして送るように伝える決まり（specs/skills/managed-hooks-v2.md）は、まだ送っていないブランチでも同じにし、GitHub に届かない時とは分ける

## 受け入れ基準

- **AC-001**: QuickStart resume / start new / focus existing が正しく completion へ到達する（原典 SC-001）
- **AC-002**: branch / launch target / agent settings / Docker runtime の step 分岐が実装どおりに動作する（原典 SC-002）
- **AC-003**: Shell target が agent 固有 UI を隠し、shell launch request を構築する（原典 SC-003）
- **AC-004**: frontend protocol と runtime host integration が current `crates/gwt` GUI runtime で安定している（原典 SC-004）
- **AC-005**: `launch_wizard::tests` と GUI integration tests が green を維持する（原典 SC-005）
- **AC-006**: Agent selection は builtin-first / custom-after を維持し、saved custom agent の unavailable 状態も UI 上で認識できる（原典 SC-006）（廃止済み：設計正本 #7007 項目 13 の決定「Custom Agents と Backends は廃止する」により、この行のうち「Custom Agents」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **AC-007**: 通常 Launch Agent フォームが前回 full profile を復元しつつ、現在選択した branch を維持する（原典 SC-007）
- **AC-008**: Loading 後に Launch Wizard のフォーム本文が増えても、Launch / Cancel footer が本文に被らず、本文だけがスクロールする（原典 SC-008）
- **AC-009**: Launch Wizard は cached previous profile を使って non-hydrating state を即時返し、Launch Agent open 直後から選択と Launch 操作が可能になる（原典 SC-009）
- **AC-010**: slow Project Index bootstrap を注入した regression test で、background task は呼ばれるが LaunchComplete/起動準備は bootstrap 完了を待たない（原典 SC-010）
- **AC-011**: regression test で LaunchComplete が ProjectIndexStatus より先に送出され、status payload に project root が含まれることを確認する（原典 SC-011）
- **AC-012**: regression test で同一 project root の concurrent bootstrap request が 1 回に dedup されることを確認する（原典 SC-012）
- **AC-013**: regression test で SPEC ウィンドウ起動時に `feature/spec-{n}`、Issue ウィンドウ起動時に `feature/issue-{n}` が `LaunchWizardView.branch_name` に現れることを確認する（原典 SC-013・2026-05-02 節）（一部置き換え、2026-12-27 に明記：仕様の Issue から始める時も `spec-` ではなく `issue-` の番号を使う（頭に `feature/` を選んだ時に `feature/issue-{n}` になることは有効）。specs/core/work-item-model-unification.md FR-004）
- **AC-014**: regression test で Branches window 経由（linked_issue_kind = None）の Launch Wizard が seed 機構の影響を受けず、既存の `feature/` だけで終わることを確認する（原典 SC-014）
- **AC-015**: frontend regression test で `Advanced` disclosure が消え、`Launch settings` と `Runtime` の source order と項目分離が固定される（原典 SC-015）
- **AC-016**: regression test で Codex → Claude Code → Codex の切替後に Codex の model / reasoning / version / execution mode / skip permissions / fast mode が復元されることを確認する（原典 SC-016）
- **AC-017**: regression test で Codex fast mode draft が存在しても Claude Code launch config に `codex_fast_mode` が入らないことを確認する（原典 SC-017）
- **AC-018**: regression test で saved `runtime_target=Host` のとき、Docker context が検出されていても初期 `runtime_target` が `Host` になることを固定する（原典 SC-018）
- **AC-019**: regression test で saved `runtime_target=Docker` + saved `docker_service` が現在 context に存在する場合、`runtime_target` / `docker_service` / `docker_lifecycle_intent` が session の値で復元されることを固定する（原典 SC-019）
- **AC-020**: regression test で Launch Agent open が Docker detection と worktree path lookup を呼ばずに `show_runtime_target=false` の view を返す（原典 SC-020）
- **AC-021**: regression test で Phase 1 Continue が worktree 解決後に Docker context を適用し、Runtime step へ進む（原典 SC-021）
- **AC-022**: regression test で resolved worktree に Docker 設定がない場合、saved Docker profile が Host fallback に正規化される（原典 SC-022）
- **AC-023**: frontend / embedded-web contract tests で `wizard-close-button` が存在せず、`wizard-cancel-button` だけが dismiss control として残ることを固定する（原典 SC-023）
- **AC-024**: frontend / embedded-web tests で Start Work と Launch Agent が centered modal を共有し、Wizard backdrop click で close helper が呼ばれないことを固定する（原典 SC-024）（廃止、2026-12-27 に明記：Start Work と Launch Agent の 2 つの入り口は無く、手で始める入り口はどれも同じ 1 枚の「Start by hand」を開く。FR-192）
- **AC-025**: Launch Wizard tests で Quick Start path が agent settings をスキップし、Runtime confirmation へ進むことを固定する（原典 SC-025）
- **AC-026**: AppRuntime tests で Continue 直後に runtime resolution progress state が返り、完了後に Runtime context が反映されることを固定する（原典 SC-026）
- **AC-027**: frontend tests で Quick Start 内の実行ボタンが消え、footer primary が `Continue` / `Focus` / `Launch` に切り替わることを固定する（原典 SC-027）（廃止、2026-12-27 に明記：始め方は、選んでから下のボタンで決めるのではなく、押すとすぐ進むボタンで出す。FR-075・FR-076、AC-045）
- **AC-028**: frontend / embedded-web contract tests で Runtime confirmation state に Agent / Model / Version / Permissions / Fast Mode controls が出ず、summary と Runtime controls だけが残ることを固定する（原典 SC-028）
- **AC-029**: Launch Wizard tests で「Settings step で agent を切り替えた後 `apply_runtime_context` を `previous_profiles: Some(...)` で実行しても `selected_agent_id` と `build_launch_config().agent_id` が user 選択 agent と一致する」ことを固定する（原典 SC-029）
- **AC-030**: 既存 `hydration_refresh_preserves_open_wizard_agent_settings_without_reapplying_preferences` test は GREEN を維持する（原典 SC-030）
- **AC-031**: regression test で `LaunchWizardView::show_linked_issue` が `linked_issue_kind = Some(Issue) && linked_issue_number = Some(N)` のときだけ `true`、`Some(Spec)` / `None` / `linked_issue_number = None` では `false` になることを assertion する（原典 SC-031）
- **AC-032**: embedded-web / frontend contract test で Issue Bridge 経路から開いた wizard DOM に `Issue number: #N` テキストが存在し `<input>` 要素が存在しないこと、SPEC Bridge / 非 Issue 経路で "Linked issue" セクションが DOM に存在しないことを assertion する（原典 SC-032）
- **AC-033**: regression test で Issue Bridge 起点 Launch Wizard が `work/issue-N` を target branch とし、Launch config に base branch と target branch が含まれることを確認する（原典 SC-033）
- **AC-034**: regression test で SPEC Bridge 起点 Launch Wizard が `feature/spec-N` を target branch とし、Launch config に base branch と target branch が含まれることを確認する（原典 SC-034）（一部置き換え、2026-12-27 に明記：仕様の Issue から始める時のブランチは `feature/spec-N` ではなく `work/issue-N` とする（元のブランチと作るブランチが起動の設定に入ることは有効）。specs/core/work-item-model-unification.md FR-004）
- **AC-035**: runtime resolution regression test で current branch が `develop` の project root から Issue/SPEC Launch しても、resolved worktree が current project root にならないことを確認する（原典 SC-035）
- **AC-036**: frontend contract test で Branches toolbar に `Resume` と `Launch Agent` が別 action として存在し、ダブルクリック activate が `open_launch_wizard` を維持することを確認する（原典 SC-036）（廃止、2026-12-27 に明記：ブランチの画面に「Resume」と「Launch Agent」の別のボタンは置かず、「Start here」から「Start by hand」の 1 枚を開く。FR-192）
- **AC-037**: backend regression test で選択 branch の複数 persisted sessions から最新 resumable session が選ばれること、resumable が無い場合は `BranchError` が返ることを確認する（原典 SC-037）
- **AC-038**: Launch Wizard Quick Start regression test で同一 agent / 同一 branch の複数 resumable sessions が複数候補として表示され、最新順になることを確認する（原典 SC-038）（廃止、2026-12-27 に明記：続けられる会話が複数あっても並べず、最新の 1 件だけを出す。FR-079、AC-042）
- **AC-039**: Given a selected branch is already checked out in another worktree, when Launch Agent `Continue` resolves runtime from a root where current-branch probing would fail, then the existing branch worktree is used and no `git branch --show-current` error is surfaced（原典 SC-039）
- **AC-040**: Given the same branch worktree scenario through the public `gwt-agent` preparation path, when launch worktree resolution runs, then it uses the existing worktree instead of returning a current-branch probe error or silently no-oping（原典 SC-040）
- **AC-041**: Given the user selects `Normal`, `Continue`, or `Resume` in the Launch Wizard settings step, when runtime context is confirmed and previous profiles refresh, then the selected execution mode remains unchanged（原典 SC-041）
- **AC-042**: Regression test で同一 branch/worktree の複数 resumable sessions が Start methods 上では最新 1 件に折りたたまれることを確認する（原典 SC-042）
- **AC-043**: Regression test で同一 branch/worktree の複数 live sessions が Focus method 上では最新 1 件に折りたたまれることを確認する（原典 SC-043）
- **AC-044**: Regression test で Start with last settings が new session launch として構築され、resume id を渡さないことを確認する（原典 SC-044）
- **AC-045**: Frontend / embedded-web contract test で "Start methods" 表示、4 つの直接ボタン、"Quick start" copy の不使用を確認する（原典 SC-045）
- **AC-046**: regression test で Runtime confirmation が branch-only / missing-worktree target に対して worktree directory を作成しないことを確認する（原典 SC-046）
- **AC-047**: regression test で Runtime confirmation が repo-root Docker context を worktree materialization なしで表示できることを確認する（原典 SC-047）
- **AC-048**: existing launch tests で final Launch の worktree materialization behavior が維持されることを確認する（原典 SC-048）
- **AC-049**: frontend contract test で Cancel / Back / Submit / Esc が guard release helper を経由することを確認する（原典 SC-049）（v8 で置き換え：AC-122・AC-123）
- **AC-050**: embedded-web contract test で配布 bundle の Launch Wizard chrome action wiring が guard release helper を含むことを確認する（原典 SC-050）（v8 で置き換え：AC-122・AC-123）
- **AC-051**: frontend contract test で Start methods direct button と final submit が busy state を表示し、二重送信を防ぐことを確認する（原典 SC-051）
- **AC-052**: frontend / embedded-web contract test で Start methods direct button が guard release helper を経由することを確認する（原典 SC-052）（v8 で置き換え：AC-122・AC-123）
- **AC-053**: runtime regression test で wizard submit が Agent placeholder window と `Launching...` status を返すことを確認する（原典 SC-053）
- **AC-054**: runtime regression test で missing tracked window の launch completion が起動元 client の `LaunchWizardOpenError` として surfaced されることを確認する（原典 SC-054）
- **AC-055**: core regression test で drive / UNC / PowerShell provider-qualified path の正規化と通常 path の no-op を確認する（原典 SC-055）
- **AC-056**: `gwt-agent` regression test で builder / launch environment が正規化済み `working_dir` と `GWT_PROJECT_ROOT` を生成することを確認する（原典 SC-056）
- **AC-057**: `gwt-git` regression test で worktree porcelain parser が verbatim path を正規化することを確認する（原典 SC-057）
- **AC-058**: focused Rust tests と full Rust verification が通過し、Windows 実機 smoke 未実施の場合は残リスクとして明示する（原典 SC-058）
- **AC-059**: Unix regression test で非 UTF-8 path bytes が `normalize_windows_child_process_path` を通っても同一 byte sequence として保持されることを確認する（原典 SC-059）
- **AC-060**: Focused launch-builder tests で Claude Code Fast mode 有効時のみ `--settings {"fastMode":true}` が argv に含まれることを確認する（原典 SC-060）。改訂（2026-06-10 PS quoting fix 節）：Host runtime では「`--settings <claude-settings ファイルパス>` が argv に含まれ、ファイル内容が `{"fastMode":true}`」と読み替える
- **AC-061**: Focused Launch Wizard tests で Claude Code / Codex の Fast mode 表示・復元・非対応 agent への漏れ防止を確認する（原典 SC-061）
- **AC-062**: Frontend contract test で Launch settings に provider-neutral `Fast mode` control が表示され、旧 `Codex fast mode` copy に依存しないことを確認する（原典 SC-062）（一部置き換え、2026-12-27 に明記：Codex は共通の「Fast mode」ではなく「Speed」の欄で選び、Claude Code の Fast は設定で許可するまで出さない（「Codex fast mode」の文に頼らないことは有効）。FR-100 の置き換え、FR-184）
- **AC-063**: Frontend unit test で reasoning スライダーの index↔`stored_value` 変換と Auto トグル分岐（ON=`auto` / OFF=直近段階）を確認する（原典 SC-063・2026-05-29 UI/UX 節）
- **AC-064**: Frontend unit test で件数適応ディスパッチ（しきい値以内=segmented / 超過=dropdown、custom agent fallback）とトグルの内部 checkbox 維持を確認する（原典 SC-064・2026-05-29 UI/UX 節）（廃止済み：設計正本 #7007 項目 13 の決定「Custom Agents と Backends は廃止する」により、この行のうち「Custom Agents」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **AC-065**: Playwright E2E で reasoning スライダー操作 → `set_reasoning` 送信値、Auto トグル、segmented 選択、トグル動作を live backend に対して確認する（原典 SC-065）（一部置き換え、2026-12-27 に明記：gwt が熟練度を知っているツールでは、推論を選ぶ欄を出さない（ほかの切り替えと選ぶ部品が働くことは有効）。FR-105・FR-106 の置き換え、FR-183）
- **AC-066**: headed ブラウザ視覚検証で Claude(opus/sonnet)/Codex/Gemini の切替に応じたコントロール出し分け（段数変化・Auto 出し分け・segmented↔dropdown 適応）と dark/light 両テーマ・キーボード操作を確認する（原典 SC-066）（一部置き換え、2026-12-27 に明記：gwt が熟練度を知っているツールではモデルと推論の欄を出さず、Gemini はツールから外した（両方のテーマとキーボードで使えることは有効）。FR-183、specs/core/agent-management.md の #4660 の節）
- **AC-067**: Focused launch-builder tests で `reasoning=ultracode` のとき argv に `--settings {"ultracode":true}` が含まれ、`CLAUDE_CODE_EFFORT_LEVEL` が含まれないこと、fast mode 併用時に単一 `{"fastMode":true,"ultracode":true}` になることを確認する（原典 SC-067）
- **AC-068**: Focused capability tests で version 抽出（`"2.1.156 (Claude Code)"` → 2.1.156）と workflows 有効判定（env / settings / 既定 enabled）と `supports_ultracode` の境界（2.1.153 不可 / 2.1.154 可 / disabled 不可）を確認する（原典 SC-068）
- **AC-069**: Focused Launch Wizard tests で Opus + 対応バージョン + workflows 有効でのみ `ultracode` が候補に含まれ、旧バージョン / workflows 無効 / Sonnet / Codex / 不明バージョンで除外されることを確認する（原典 SC-069）
- **AC-070**: headed ブラウザ視覚検証で Opus 選択時に `Ultracode` が `Max` の下に表示され、`CLAUDE_CODE_DISABLE_WORKFLOWS=1` 起動では非表示になることを確認する（原典 SC-070）（廃止、2026-12-27 に明記：Claude Code を始める画面では推論を選ばせないので、`Ultracode` の選択も出ない。FR-111・FR-112 の置き換え、FR-183）
- **AC-071**: Focused `gwt-agent` tests で Claude Code `latest` が `npx --yes` を選び、`npx` 不在時のみ `bunx` fallback することを確認する（原典 SC-071）（廃止、2026-12-27 に明記：`npx` や `bunx` を通して始めることはやめ、このパソコンに入れてある Claude Code だけを使う。specs/core/agent-management.md AS-1921-A・AC-1921-L1）
- **AC-072**: Focused `gwt-agent` tests で Codex `latest` が従来どおり `bunx` を選ぶことを確認する（原典 SC-072）（廃止、2026-12-27 に明記：`npx` や `bunx` を通して始めることはやめ、このパソコンに入れてある Codex だけを使う。specs/core/agent-management.md AS-1921-A・AC-1921-L1）
- **AC-073**: 実環境 smoke で `npx --yes @anthropic-ai/claude-code@latest --version` が成功し、`bunx @anthropic-ai/claude-code@latest --version` の既知 failure を再現できることを確認する（原典 SC-073）（廃止、2026-12-27 に明記：`npx` や `bunx` を通して始めることをやめたので、その 2 つの動きの違いを確かめる必要が無い。specs/core/agent-management.md AS-1921-A・AC-1921-L1）
- **AC-074**: JS contract test が `shouldShowOverlay` を常時 false として固定し、`runtimeState === "running"` と `runtimeState === "error"` のどちらでも overlay を表示しないことを確認する（原典 SC-074）
- **AC-075**: JS contract test が terminal status detail を xterm 前面 overlay に昇格しないことを確認する（原典 SC-075）
- **AC-076**: Existing xterm selection/copy behavior は terminal overlay に依存せず維持される（原典 SC-076）
- **AC-077**: Focused launch_wizard tests で、runtime 解決後 `view().show_back_button == true` を確認する（原典 SC-077）
- **AC-078**: Focused launch_wizard tests で、Runtime → Settings の Back 後に runtime_target / docker_service が保持されることを確認する（原典 SC-078）
- **AC-079**: Focused launch_wizard tests で、Back ×3 が Confirm → Runtime → Settings → Path と遷移し、Path で start methods が表示されることを確認する（原典 SC-079）
- **AC-080**: Focused launch_wizard tests で、`goto_step` による Settings / Runtime / Confirm 間ジャンプと、未解決時の Confirm ジャンプ無視を確認する（原典 SC-080）
- **AC-081**: Focused launch_wizard tests で、Confirm の Submit が `completion == Launch`（ResolveRuntime ではない）を返すことを確認する（原典 SC-081）
- **AC-082**: Focused launch_wizard tests で、branch 変更時のみ Runtime 再解決が起き（completion == ResolveRuntime）、不変時は再解決しない（completion == None）ことを確認する（原典 SC-082）
- **AC-083**: Focused launch_wizard tests で、各フェーズの Cancel が `Cancelled` を返すことを確認する（原典 SC-083）
- **AC-084**: protocol serde round-trip tests で `goto_step` / `next` アクションを確認する（原典 SC-084）
- **AC-085**: headed ブラウザ視覚検証で、Runtime 確認画面の Back 表示、progress rail クリックジャンプ、Confirm サマリ表示を確認する（原典 SC-085）
- **AC-086**: frontend contract test が Start Work command 送信前に pending wizard shell を開くことを確認する（原典 SC-086）（廃止、2026-12-27 に明記：Start Work の命令を送って待つ画面は無く、手で始める時は「Start by hand」の 1 枚が開き、「Start」を押した時に始まる。FR-192）
- **AC-087**: frontend contract test が pending wizard shell が real state/error/close で解除されることを確認する（原典 SC-087）
- **AC-088**: Rust regression test が `OpenStartWork` open path で `origin/develop` を fetch/restore しないことを確認する（原典 SC-088）（廃止、2026-12-27 に明記：Start Work を開く命令は無くなり、手で始める入り口は「Start by hand」の 1 枚にまとめた。FR-192）
- **AC-089**: Rust regression test が final Launch materialization では Start Work branch の `origin/develop` 準備を維持することを確認する（原典 SC-089）
- **AC-090**: Focused `gwt-terminal` tests が Bun Claude Code stub と `.bun/bin` shim を direct `.exe` execution にしないことを確認する（原典 SC-090）
- **AC-091**: Focused `gwt` launch-runtime tests が Windows host shell wrapper の内側 command が正規化済みであることを確認する（原典 SC-091）
- **AC-092**: Windows 実機 smoke で Start Work から Claude Code launch を試しても 16-bit dialog が表示されず、失敗時も terminal/log に診断が出る（原典 SC-092）
- **AC-093**: Focused tests が、Docker launch 準備コマンドの出力行が agent pane バッファに書き込まれることを確認する（原典 SC-093）
- **AC-094**: 実機で Docker runtime の Launch Agent を行うと、イメージビルド進捗が agent terminal に逐次表示され、完了後に agent セッションへ遷移する（原典 SC-094）
- **AC-095**: 準備ステージ失敗時、terminal のスクロールバックに失敗コマンドの出力が残っている（原典 SC-095）
- **AC-096**: Rust Launch Wizard tests が Manual setup の `show_execution_mode=false`、step flow の `ExecutionMode` skip、Manual launch の `SessionMode::Normal` を確認する（原典 SC-096）
- **AC-097**: Rust Launch Wizard tests が `Open session picker` start method の visibility と launch request (`SessionMode::Resume`, no id) を確認する（原典 SC-097）
- **AC-098**: Frontend contract tests が `Execution mode` field を settings form に描画しないことを確認する（原典 SC-098）
- **AC-099**: Fresh GUI で Launch Agent を開くと、Start methods から session-oriented actions を選べ、Manual setup は launch settings のみを表示する（原典 SC-099）
- **AC-100**: Focused Rust tests が Scenarios 1-11、unusable current branch fallback、non-commit ref rejection を tempdir の normal / child-bare + worktree fixture で検証する（原典 SC-100）
- **AC-101**: Existing Agent Kanban / Issue Monitor tests と Launch Wizard test suite が regress せず、unborn fixture は real commit を持つ fixture へ修正される（原典 SC-101）（廃止済み：設計正本 #7007 項目 37,116,127,137,139 の決定「課題カンバン／キューボード…は…入れない／作業画面（カンバン含む）は廃止し」により、この行のうち「課題カンバン／キューボード・作業カンバン」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **AC-102**: `cargo test -p gwt-core -p gwt --all-features`、full clippy、fmt check、`cargo build -p gwt --bin gwt --bin gwtd` が成功する（原典 SC-102）
- **AC-103**: Fresh isolated GUI で canonical workspace home を開き、Agent Kanban の Launch Agent と Issue Monitor launch が current-branch error なしに wizard/agent launch へ進むことをユーザーが確認する（原典 SC-103）（廃止済み：設計正本 #7007 項目 37,116,127,137,139 の決定「課題カンバン／キューボード…は…入れない／作業画面（カンバン含む）は廃止し」により、この行のうち「課題カンバン／キューボード・作業カンバン」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **AC-104**: actual cmd/Windows PowerShell/PowerShell 7 wrapper integration が resolved target 保持、unsafe plan 拒否、AC-092 no-dialog smoke を検証する（原典 SC-104）
- **AC-105**: Rust/frontend contract tests cover exact action payloads, unsupported-client fail-closed behavior, Cancel zero-mutation, stale target refresh, and shared modal/token/ARIA use. Fresh headed Chromium confirms narrow and normal layouts in dark/light themes with no console or page errors（原典 SC-105・Issue #3547）
- **AC-106**: Launch Wizard tests が agent ごとの global last-used preference 復元、cross-repo 復元、runtime 非復元、履歴なし fallback を固定する（原典 SC-013・2026-05-11 節。ID 重複のため付番変更）
- **AC-107**: launch_runtime focused tests で、`"` を含む引数の MSVCRT 互換エスケープ、`$PSNativeCommandArgumentPassing = 'Legacy'` 強制行、quote なし引数の不変性を確認する（原典 SC-063・2026-06-10 PS quoting fix 節。ID 重複のため付番変更）
- **AC-108**: launch-builder focused tests で、Host runtime の `--settings` が claude-settings ファイルパスになりファイル内容が期待 JSON であること、Docker runtime でインライン JSON が維持されることを確認する（原典 SC-064・2026-06-10 PS quoting fix 節。ID 重複のため付番変更）
- **AC-109**: regression test で Codex Execution-Resume の args が `["resume"]` (no `--last`)、Quick Start Resume が `["resume", "<id>"]`、Continue が `["resume", "--last"]` となることを assertion する（原典 SC-A。転記時に付番）
- **AC-110**: regression test で Claude Code Execution-Resume の args に `--resume` のみが含まれ session id が付かないこと、Quick Start Resume では `--resume <id>` となることを assertion する（原典 SC-B。転記時に付番）
- **AC-111**: Launch Wizard test で Gemini / Opencode 等 picker 非対応 agent を選択した state の `execution_mode_options` に `"resume"` value が含まれないこと、Claude Code / Codex では含まれることを assertion する（原典 SC-C。転記時に付番）
- **AC-112**: Launch Wizard test で Execution Mode `Resume` を選択中に picker 非対応 agent へ切替えた場合、`selected_execution_mode` が `"continue"` に丸まり `resume_session_id` が `None` になることを assertion する（原典 SC-D。転記時に付番）
- **AC-113**: Launch Wizard test で前回 profile が `SessionMode::Resume` のとき復元後 `selected_execution_mode == "resume"` かつ `resume_session_id is None` であることを assertion する（原典 SC-E。転記時に付番）
- **AC-114**: regression test で `resolve_start_work_base_branch_with` の bulk lookup closure が 1 回のみ呼ばれることを固定する（原典 SC-PERF-001。転記時に付番）
- **AC-115**: regression test で `reserve_start_work_branch_name_with_reservations` の closure が候補ごとに 1 回 (= 1 回の `git for-each-ref`) になることを固定する（原典 SC-PERF-002。転記時に付番）
- **AC-116**: regression test で `ProjectTabRuntime::main_worktree_root` が初回呼び出し以降は `main_worktree_root_cache` から返ることを固定する（原典 SC-PERF-003。転記時に付番）
- **AC-117**: Windows 実機の手動 GUI smoke で Branch 起点 / Start Work 起点いずれの Launch Wizard も 1 秒以内に表示される (体感計測)（原典 SC-PERF-004。転記時に付番）
- **AC-118**: 実行環境設定の入力候補は Claude Code では系列別名、Codex では版を含む識別子を使い、空欄はツール既定とする。候補にない保存値を一覧に追加したり表示時に書き換えたりしない。手入力と自動割り当ては維持する（#8925）。
- **AC-119**: Claude Code を選ぶと、モデルと推論の欄が無く、gwt が選んだ値が出る。前回に別のモデル、推論、Fast を保存していても、熟練度 2 のモデルと標準の推論で、Fast 無しで始まる。（検証方法：自動テスト）（FR-183・FR-184）
- **AC-120**: branch 名を入れた起動画面で道具の導入を選んだ時の起動要求に、branch も base branch も入らない。終わらない更新は、期限を過ぎると理由つきの失敗になる（FR-185）。
- **AC-121**: 2つの Docker 起動が同時に準備している時、それぞれの window に自分の起動の行だけが出る（FR-186）。
- **AC-122**: 一覧とスライダーで続けて選ぶ間に、前の値を持つ更新が届いても、選んだ値と欄の要素とフォーカスが変わらない。全部の返事が届いた後は、gwt の値が出る（FR-187、FR-188）。
- **AC-123**: branch 名を書いている途中で更新が届いても、つながりが切れて戻っても、書いた文が残り、起動した時にその名前が送られる（FR-188）。
- **AC-124**: 課題に対する起動の最初の段に、「gwt が選ぶ」とプロジェクトのツールが並び、担当の名前と性格がどこにも出ない。入っていないツールと上限のツールは、理由つきで押せない。選んだツールで起動要求が作られ、空いている枠が 1 つ使われる。空きが無い時は、次へ進めず、理由が出る。（検証方法：自動テストと画面のテスト）（FR-189）
- **AC-125**: 内容を書いて似た作業が出た時、開ける物だけに「Open」が並ぶ。押すと、起動の画面が閉じ、その物が開く。もう一度手で始める画面を開くと、書いた内容が戻って gwt にも渡り、その次に開いた時は空になる。別のプロジェクトでは空のまま始まる。（検証方法：自動テスト）（FR-190）
- **AC-126**: 課題に使えない道具で始めると、画面が開いたまま理由が出て、依頼文が残る。実行場所の段と確認の段から「Setup」を押すと、始め方の選択が出る。（検証方法：Rust 単体テスト）
- **AC-127**: 4 つの入り口のどれを押しても「Start by hand」が開き、押した物が選ばれている。「Start」の 1 回で、選んだツール、ブランチ、場所の起動要求が 1 つだけ作られ、始まると閉じる。空きが無い時は押せず、理由が出る。端末だけは空きが無くても開ける。失敗した時は、書いた物が残ったまま理由が出て、もう一度押せる。（検証方法：Rust 単体テストと画面のテスト）（FR-192）
- **AC-128**: 順番待ちのタスクの「Launch now」を押すと「Start by hand」が開き、そのタスクと、gwt が使う動かす場所が選ばれている。どの席にも記録がある時でも「Start」を押せて、席は gwt が決める。始められなかった時はそのタスクに出る。ほかのタスクに替えると、空きが無い時は押せない。Docker のプロジェクトで 1 回だけこのパソコンで始めても、次に gwt が自分で始める仕事は Docker で動く。（検証方法：自動テスト）（FR-193）
- **AC-132**: 単発のタスクの頼むことを書いてから、似た仕事が 5 件届いても、「Start」と「Branch」の位置が変わらない。（検証方法：WebKit での位置の比べ、frontend unit）（FR-196）
- **AC-134**: 見出し、太字、コードを含む 500 字ほどの本文を名前に持つ似た仕事が届いても、名前は記号の無い 120 字までの 1 文で、窓の幅 1272 と 390 のどちらでも「Open」が 1 行で読める。押すと、その仕事が開く。（検証方法：WebKit での見た目の確認、frontend unit）（FR-197）
- **AC-133**: どのツールも始められない時に「Start by hand」を開くと、一覧を開かなくても、ツールごとの理由が「Tool」の下に読める。始められるツールが 1 つでもある時、端末だけを始める時、空きが無い時は出さない。（検証方法：画面のテスト、WebKit での目視）（FR-192）
- **AC-135**: 「Start by hand」で課題の無い作業を始めると、左の一覧と「One-off tasks」の行に、依頼の最初の 1 行が題名として出る。その担当に届く案内には、題名と進み具合を書く命令が無い。課題のある担当に届く案内と、ほかの担当の投稿は変わらない。鍵やパスワードの形をした字は、題名に 1 字も出ない。（検証方法：自動テスト）（FR-198）
- **AC-129**: つなぐ先の無いプロジェクトで、新しいブランチの端末が、今いる所と同じ中身で開く。その作業フォルダーで、もう一度端末を開ける。（検証方法：Rust 単体テスト）（FR-194）
- **AC-130**: 「Start」を押した後、始まったことを知らせる途中の状態が届かずに終わっても、画面は閉じる。答えが来る前に接続が切れた時は、閉じずに書いた物を残し、Cancel を押せる。（検証方法：画面のテスト）（FR-192）
- **AC-131**: 手で始めた仕事のブランチは、始めた後も GitHub に無く、ただの `git push` で同じ名前でできる。送る前でも、作業の記録がコミットされていなければコミットするように、コミットしただけなら送るように伝える。何も記録していなければ、何も求めない。（検証方法：Rust 単体テスト）（FR-195）

## 非機能要件

- **NF-001**: step 遷移は同期的に処理され、frontend に即時反映される（原典 NFR-001）
- **NF-002**: QuickStart / agent detection / version metadata / previous profile は wizard 初期化時に取得し、step 遷移中に不要な I/O を増やさない（原典 NFR-002）
- **NF-003**: user-facing copy は英語のみとする（原典 NFR-003）
- **NF-004**: Launch Wizard layout は desktop / narrow viewport のどちらでも footer と本文の視覚的重なりを発生させない（原典 NFR-004）
- **NF-005**: Launch Wizard open path は session directory の反復 scan と disabled Loading/hydration state に依存しない（原典 NFR-005）
- **NF-006**: Windows で runner status が数秒かかっても、Agent PTY 起動の critical path に含めない（原典 NFR-006）
- **NF-007**: Project Index bootstrap orchestration は AppRuntime の巨大な launch flow に埋め込まず、launch path から呼び出せる小さな service として分離する（原典 NFR-007）
- **NF-008**: Seed の適用は user が `branch_name` を独自編集している場合（空でも prefix 同一でもない場合）には発生せず、user 入力を尊重する non-breaking な振る舞いとする（原典 NFR-008）

## 依存仕様

- frontend-protocol（LaunchWizardState / Action の wire 契約）
- repository-browser-window（Branches surface からの起動入口と Resume / Launch Agent アクション）
- settings-and-profiles（agent / model 候補と user 設定の基盤）
- 未転記の参照：SPEC-1921（agent process 起動と lifecycle の owner。親 SPEC-1784 傘下）、SPEC-1924（共通 process plan。FR-135〜FR-138 の委譲先）、SPEC-2356（design token / Drawer 等の UI 基盤）、SPEC-2359 W-34（holder arbitration の権限側）、SPEC-2809（Process Console 配信）。

## 変更履歴

- v23 r1（2026-12-30）：意味変更。課題の無い作業の題名を gwt が付け、担当には、いつも断られる書き込みを頼まないようにした（FR-198、AC-135）。前は、一覧に「Codex」「Claude Code」とだけ並んで見分けられず、担当が、断られた事を報告に書いていた。
- v21 r1（2026-12-29、#9052）：意味変更。「gwt が選ぶ」のツールを、くじで選ぶ形に合わせた（FR-189）。
- v20 r1（2026-12-29、本物の画面で見つけた事）：意味変更。どのツールも始められない時に、理由を「Tool」の下に出す（FR-192、AC-133）。前は「The reasons are below.」と出るだけで、理由は閉じた一覧の中にしか無く、時刻も機械の形だった。
- v12 r1（2026-12-26、#8153）：意味追加。手で始める画面に出る「前にあった似た作業」から、その物を開けるようにした（FR-190、AC-125）。移行元の記録 work-session-continuation の FR-416 をここへ引き取り、FR-418 は引き継がないと決めた。
- v9 r1（2026-12-25、#7007、#8149、オーナー決定）：意味変更。エージェントの登録をなくすのに合わせ、起動の画面から担当を選ぶ段を外し、ツールを選ぶ段に替えた（FR-189、AC-124）。
- v8 r1（2026-12-25、#9181）：意味変更。起動画面を React に移し、描き直しを後回しにする仕組みをなくした。FR-187・FR-188・AC-122・AC-123 を加え、FR-086〜FR-089 と AC-049・AC-050・AC-052 に「置き換え」を明記した。
- v7 r1（2026-12-25、#8153）：道具の導入で branch と worktree を作らないこと、更新の期限（FR-185・AC-120）、同時の Docker 起動の出力を分けること（FR-186・AC-121）を定めた。
- v6 r1（2026-12-25、#9052）：意味変更。人がモデル、熟練度、推論を選ばないオーナー決定を反映し、FR-183・FR-184・AC-119 を加え、食い違う要件に「置き換え」を明記した。
- v5 r2（2026-12-24、#9052）：FR-029 に、Issue に担当を割り当てる起動では使わないことと、参照先を加えた。

- v1 r1: Issue #2014 から初版転記（2026-10-02 再掲の3部構成 spec 成果物が原典）。重複 ID 4組の後発側を付け替え（FR-162〜FR-167、AC-106〜AC-108）、文字 ID（FR-A〜FR-G、FR-PERF-001〜003、SC-A〜SC-E、SC-PERF-001〜004）に番号を付番。FR-143・FR-144 は原典でも欠番。原典内の supersede 関係（effort 既定の3段、FR-042→FR-044、US-19 と US-29 の緊張関係、FR-101→FR-167）は注記として併記した。

- 束ね記録（2026-12-04、#8148 第16弾）: Issue #1317（Launch Agent のデフォルト設定保持（前回成功起動値））を本仕様へ束ねた。照合結果: #1317 の FR-001（表示時に保存済みデフォルト値を初期表示へ適用する）は、本仕様 US-6（前回 Launch Agent 設定を通常フォームへ復元する）と「前回成功した Launch Agent の full profile を初期値として復元する」契約に引き継がれている。FR-002・FR-003（保存は Launch 成功時にのみ行い、Close のみ・起動失敗・キャンセルでは更新しない）は、復元元が repo-local な最新 successful Launch Agent session metadata（previous profile）であるため、成功していない起動からは復元値が生まれない形で構造的に引き継がれている。FR-005（保存対象は起動オプション一式）は US-6 の復元対象（agent、model、reasoning、version、runtime target、Docker service/lifecycle、execution mode、permission/fast mode）に対応する。FR-006（`New Branch` 入力は保存対象外）は、本仕様 FR-012（前回設定復元は selected branch、linked issue、resume session id、live window focus state を復元対象に含めない）に引き継がれている。FR-007〜FR-009（保存データが不正・無効な場合のフォールバック）は、US-6 の受け入れシナリオ（前回 service が存在しない場合は suggested service または safe default へ、前回 Docker runtime は Host へ、前回 model/version が catalog 外の場合は agent の既定値へ）と FR-013 に引き継がれている。FR-004（GUI ローカルストレージへのバージョン付き・グローバル保存）は、保存先が repo-local な session metadata へ変わり、単位もグローバルから repo-local へ変更されたため、方式の置き換えとして引き継がない。#1317 は 2026-03-09 に「Superseded by Unity migration #1545」で閉じられたが、Unity 移行系列（#1539〜#1557）は不採用のため束ね先とはならず、現行仕様である本仕様を束ね先とする（目視判定）。
- 束ね記録（2026-12-04、#8148 第15弾）: Issue #1288（From Issue でブランチ名に prefix が二重表示される問題の修正仕様）を本仕様へ束ねた。照合結果: #1288 の FR-002・FR-003（launch 時に送信する branch 名は `{prefix}issue-{number}` 形式を維持し、`request.branch` と `request.createBranch.name` は同一の full branch name を使う）は、本仕様 FR-025（prefix 選択時に `{prefix}{kind}-{number}` を構築する契約）に引き継がれている。FR-001（prefix セレクトと `issue-<number>` の suffix 専用表示の分離）は、本仕様の seed pre-fill モデル（単一の branch_name 欄へ `{prefix}issue-{number}` を事前入力し、prefix 切替時はユーザー編集済みの suffix を保持して prefix だけを差し替える方式）へ置き換えられたため引き継がない。FR-004（prefix 未選択時の Launch 無効化）は、現行モデルでは prefix 選択が branch_name 構築の起点であり、未選択のまま不正な名前が送信される経路が無いため、前提の消滅により引き継がない。#1288 は 2026-03-09 に「Superseded by Unity migration #1544」で閉じられたが、Unity 移行系列（#1539〜#1557）は不採用のため束ね先とはならず、現行仕様である本仕様を束ね先とする（目視判定）。

- 束ね記録（2026-12-04、#8148 第22弾）: Issue #1489（AI エージェントモデル管理）を本仕様へ束ねた。照合結果: #1489 の FR-001（Launch UI は agent ごとにモデル候補を提示しなければならない）は、本仕様の agent 別モデル候補提示（Claude／Codex の候補と Default の扱い）に引き継がれている。FR-002（モデルカタログは launch UI 仕様側で再定義せず multi-agent 親仕様側で管理する）は、カタログの実体が本仕様に一本化された現行形へ置き換えられた（カタログ自体は本仕様に存続する）。FR-003 のモデルカタログ（Codex は gpt-5.4 を既定とし gpt-5.4／gpt-5.4-mini／gpt-5.3-codex-spark／gpt-5.3-codex／gpt-5.2 を候補とする）は、#1489 自身の追補（2026-04-24、Codex カタログ更新：既定を gpt-5.5 とし候補を gpt-5.5／gpt-5.4／gpt-5.4-mini／gpt-5.3-codex／gpt-5.3-codex-spark／gpt-5.2 とし、Default (Auto) は `--model` を渡さず CLI 既定に委ねる）を経て、本仕様の Codex モデル候補（`gpt-5.5`、`gpt-5.4`、`gpt-5.4-mini`、`gpt-5.3-codex-spark` の順）に後継形が存続している。同追補は実装証跡を `CODEX_MODEL_OPTIONS` と `launch_wizard::tests` と明記しており、本仕様がカタログの置き場であることを裏付ける。FR-009〜FR-012（Codex Fast mode の表示条件、`-c service_tier=fast` の付与、Fast mode 既定値の永続化と復元）は、本仕様 FR-100〜FR-104 と US-33 に引き継がれている（FR-102 が Codex Fast mode の既存 `-c service_tier=fast` contract の維持を明記し、FR-103 が persisted session／previous profile／Quick Start からの Fast mode 選択の復元を定める）。FR-004（Codex 既定モデルの version gate による解決）は、Default (Auto) で CLI 既定へ委ねる方式へ置き換えられたため引き継がない（#1489 自身の 2026-04-24 追補で確定）。FR-005（既存候補と保存済み model ID の後方互換維持）は、同追補で旧候補（gpt-5.2-codex 等）を候補から外すことが明示され置き換えられたため引き継がない。FR-006（実装は RED テストから開始する手順要件）は製品契約ではないため引き継がない。FR-007・FR-008（実効モデルが gpt-5.4 の場合の `model_context_window`／`model_auto_compact_token_limit` の context override）は、本仕様に同形の契約を確認できず、gpt-5.4 が既定・最上位モデルだった時代のモデル固有挙動であり既定解決が CLI 委ねへ移ったため引き継がない。#1489 は 2026-03-24 に「SPEC data migrated to local specs/ directory」で閉じられたが、これは旧ローカル specs/ への移行記録であり、現行のファイル方式の仕様管理（#8148）とは別物である。
- v2 r1（2026-12-08、#8149）：原典（Issue #2014 の spec コメント 5947078503・5947078703・5947078865）と照合し直した。切り詰められていた 2 行（FR-059、FR-168）を原典の全文へ差し替え、Issue #4825 superseding amendment 節の ID なし要件 4 件を FR-178〜FR-181 として追加した。振る舞いの節には、原典にあって落ちていた受け入れシナリオ 43 件（US-26 の 5 件、US-Docker-TTY の 5 件、US-33 追加分の 3 件、2026-06-12 Fix の 6 件、2026-06-13 Amendment の 6 件、US-40 の 11 件、Issue #3290 の 2 件、AS-41、Issue #4825 の 4 件）と US-40 のエッジケース 6 件・対象外 3 件、Issue #4825 の対象外を原文のまま足し、原典と食い違っていた US-40・US-41 のユーザーストーリーを原文へ直した。
- v3 r1（2026-12-10、#8149）：設計正本 #7007 で廃止・不採用と決まった機能に関わる要件 15 行に「廃止済み」と明記した（行の全体ではなく、当該の機能に関わる部分が対象）（オーナー裁定 2026-12-10「削除も履歴への分離もせず、廃止済みと明記して仕様に残す」）。対象：FR-156、AC-101、AC-103、FR-150、（ID なし）、FR-003a、FR-016、FR-018、FR-056、FR-170、AC-006、AC-064。文面は変えていない。
- v4 r1（2026-12-10、#8149）：2026-12-10 のオーナー裁定と食い違う FR-111・FR-112 に「置き換え」を明記した。 既存の文面は変えていない。
- v5 r1（2026-12-23、#8925）：起動と設定で共有するツール別モデル候補を FR-182・AC-118 に定めた。
- v10 r1（2026-12-26、#8149）：意味変更。モデルと担当を選ぶ昔のシナリオ（US-3・US-13・US-17・US-34）の頭に、FR-183・FR-189 への置き換えを明記した。文面は変えていない。
- v11 r1（2026-12-26、#7007）：意味変更。始められなかった時に、書いた内容が消えないようにした（FR-191、AC-126）。
- v13 r1（2026-12-26、#7007、全体のモックの反映）：意味変更。手で始める入り口を、段に分かれた起動の画面から、1 枚の「Start by hand」に替えた（FR-192、AC-127）。モデル、推論、速さ、権限、Docker のサービスは、この 1 枚では選ばない。保存済みの値は消さず、起動は今までと同じ決め方で使う。
- v14 r1（2026-12-27、#1936）：意味変更。US-18 と FR-032 の復元から、1 回だけの `Restart` と `Recreate` を外した。docker-devcontainer-ui の FR-018・AC-013 と逆だったためである。
- v14 r2（2026-12-27、#8149）：意味を変えない整理。今の決定で古くなった受け入れ基準 15 件に、置き換えの印を付けた（廃止 10 件：AC-024、AC-027、AC-036、AC-038、AC-070、AC-071、AC-072、AC-073、AC-086、AC-088。一部置き換え 5 件：AC-013、AC-034、AC-062、AC-065、AC-066）。文面は変えていない。
- v15 r1（2026-12-27、#7007、全体のモックとの比べ直し）：意味変更。タスクの「Launch now」で、段に分かれた起動の画面を開くのをやめ、「Start by hand」を開くようにした。1 枚で選んだ動かす場所を、その 1 回だけのものにした（FR-193、AC-128）。
- v16 r1（2026-12-27、#7007）：意味変更。「Launch now」の「Start」を、動かす場所が届く前に押した時の動きを決めた（FR-193）。Docker のプロジェクトのタスクが、このパソコンで始まることがあった。
- v17 r1（2026-12-27、#7007）：意味変更。つなぐ先の無いプロジェクトで、新しいブランチと、ほかの作業フォルダーの端末を開けるようにした（FR-194、AC-129）。すぐに終わった起動で「Start by hand」が閉じない不具合の受け入れ基準を足した（AC-130）。
- v18 r1（2026-12-28、#7670）：意味変更。手で始めた仕事のブランチを、最初の push まで GitHub に作らない（FR-195・AC-131）。何もせずに閉じた仕事の空のブランチが、GitHub に残っていた。
- v19 r1（2026-12-28、#7007、オーナーの決定）：意味変更。「Start by hand」で、似た仕事の一覧が後から出て「Start」の位置がずれ、別の欄を押すことがあった。初めから場所を取るようにした（FR-196、AC-132）。
