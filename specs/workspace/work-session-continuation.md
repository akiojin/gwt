---
id: work-session-continuation
title: Workspace / Start Work — Work・Session・投影・継続の内部モデル
area: workspace
version: 14
revision: 1
status: current
depends_on: []
issues:
  - 2359
  - 8149
supersedes_issues:
  - 2359
---

# Workspace / Start Work — Work・Session・投影・継続の内部モデル

> 位置づけの確定（2026-12-10、オーナー裁定）：本ファイルは「移行元の記録」である。Issue #2359 の内容を原文どおりに残したもので、再設計（#8149）の正本は新しく起こす仕様の側に置く。本ファイルの中にある矛盾や古い契約（下の差異注記を含む）は、本ファイルの中では解決しない。必要なものは新仕様の側で別途起草する。実装や判断の根拠として本ファイルの条文を使う場合は、新仕様に同じ定めがあるかを先に確かめること。
>
> 転記注記：出典は Issue #2359 のコメントに格納された SPEC 本体（`artifact:spec`、6 分割。issuecomment-7436439206・7436439423・7436439661・7436439912・7436440136・7436440339、2026-12-05 書き込み）。Issue 本文の index マップが指す版であり、これを現行形とした。全文は約 28 万字で、US-51 から始まり、約 90 の追補・配送記録が積まれている。Issue は open で、改訂が続いている。
>
> 転記していない範囲（要判断）：原典の基底（US-1〜US-50、未判定リストの記録では FR-001〜317 相当）は 2026-05-06 のコメント（issuecomment-4386026751、約 13 万字）にあり、現在の index マップからは指されていない。現行版に現れる FR の番号は 318 以降である。現行版の「2026-08-07 Current Baseline（normative）」は「最も古い US／FR の記述から現在の挙動を推測してはならない」と述べている。基底を旧版として扱うか、本ファイルへ加えるかは決めておらず、基底は転記していない。
>
> 転記の方法：原典の `##` 節を 1 単位として保ち、節の中の項目を ID の種類で固定見出しへ機械的に振り分けた（FR → 機能要件、SC・AC・AS → 受け入れ基準、それ以外 → 振る舞い）。文面は原文どおりで、原典の空でない行がすべて 1 回ずつ現れることを機械検査した。変えたのは見出しの階層（1 段下げ）と、連続する空行・行末の空白だけである。ID は原典のものを保持し、SC・AS を AC へ振り直していない。原典には同じ番号が別の節で再利用されている FR がある（FR-405〜FR-412・FR-444）。節の見出しと合わせて読むこと。
>
> 位置づけ（2026-12-07、#8149）：#2359 は未判定リストで「基底と追補群の差し替え関係の統合確定が先」とされていた。機能は現行コードに残っており（`workspace.*` 17 operation、`crates/gwt/src/start_work.rs`、`crates/gwt-core/src/workspace_projection/`）、specs/ の 21 ファイルが #2359 を参照しているが所有するファイルが無かった。再判定では「Work モデル・Start Work・投影／store に分割する案」も挙げたが、1 Issue を 1 ファイルへ移す既存の作法に合わせ、本ドラフトは分割していない。
>
> 差異注記（2026-12-07 の照合）：
> (1) 原典自身が古い記述の失効を宣言している。Current Baseline によれば、初期の「Work = branch／単一エージェント」の前提と Inspection 専用の Resume は、後の複数セッション／generation と producing continuation の追補に置き換えられた。置き換えられた節も原文どおり残してある。
> (2) FR-384・FR-389（close 系イベントは home 永続のみで、他環境の close は伝播しない）は条文と実装がずれている。agent の `workspace.update` が status を done にすると、Git 追跡の保存先と端末の終了ログの両方に同じイベントが書かれ、取り込み側が Git 上の close 系を捨てる（`crates/gwt-core/src/workspace_projection/persistence.rs:4654-4658`・`:6914-6932`、`crates/gwt-core/src/work_events_intake.rs:1240-1243`。行番号は `8547574e6a` 時点。#8149 のコード事実確認）。「伝播しない」は実装どおりだが、「home 永続のみ」は成り立っていない。条文と実装のどちらを直すかは未決。
> (3) ユーザー向けの語彙。Current Baseline によれば、Workspace → Work／Execution の名称と画面の再設計は #3214（autonomous-work-model）の所有で、内部の `workspace.*` 互換 operation と永続台帳は残ってよい。原典の古い節にある画面・語彙の記述は現行の画面を表さない。
> (4) 個々の FR が現行コードで成り立つかは、(2) 以外は確認していない。原典には配送記録や PM の追記に由来する節が含まれ、仕様ではなく履歴であるものがある。

## 目的と対象範囲

ブランチを意識しない作業開始（Start Work）と、内部で永続する Work・Session・投影・継続の権限を定める。原典の「2026-08-07 Current Baseline（normative）」による所有範囲は次のとおり（原文は「振る舞い」の同名の節）。

- 内部の永続的な Work／Session／projection／continuation authority
- 内部の `workspace.*` 互換 operation と永続台帳

## 対象外

原典の Current Baseline による。

- ユーザー向けの Issue／Execution の語彙と画面の再設計（#3214）
- governance のポリシー（#3393）
- Execution の証跡ゲート（#3248）

## 用語

原典の現行版に独立した用語の節はない。用語の定義は各節の本文にある（Workspace → Work → Session の 3 層は「2026-06-08 Update」、generation と continuation は Phase W-24 以降の節など）。

## 振る舞い

原典の本文のうち、要件・基準の ID を持たない部分（ユーザーストーリー、背景、エッジケース、設計メモ、配送記録）を、原典の節ごとに原文どおり置く。

### 冒頭（US-51〜US-53、原典に節見出しなし）

#### US-51: 全ウィンドウ起動サイズ統一 (P0) — PROPOSED

ユーザーとして、すべてのウィンドウが同じサイズで起動してほしい。エージェントウィンドウとそれ以外のウィンドウでサイズが異なるのは混乱する。

**Acceptance Scenarios:**

1. Given 任意の WindowPreset, when 新規ウィンドウを起動する, then 初期サイズは 720×420 である。
2. Given 非エージェントウィンドウ (FileTree, Board, Knowledge, Work 等), when 起動する, then 自動最大化されず 720×420 のフローティングウィンドウとして表示される。
3. Given ユーザーが手動で最大化する, when Maximize ボタンを押す, then 最大化は引き続き機能する（起動時の自動最大化のみ廃止）。

#### US-52: Internal Workspace → Work enum 統一 (P1) — PROPOSED

開発者として、内部 Rust enum variant 名が user-facing text と一致していてほしい。`WindowPreset::Workspace` と `WindowSurface::Workspace` は `Work` に rename し、serialized string も `"workspace"` → `"work"` に統一する。

**Acceptance Scenarios:**

1. Given Rust ソースコード, when `WindowPreset::Workspace` または `WindowSurface::Workspace` を検索する, then 存在しない (全て `Work` に rename 済み)。
2. Given serialized strings (id_prefix, as_str, title_slug), when `"workspace"` を検索する, then `"work"` に変更済み。
3. Given 既存の保存済みワークスペースに `workspace-0` ID のウィンドウがある, when ロードする, then 正しく `Work` preset として復元される (backward compatibility)。
4. Given frontend JS, when preset/surface 文字列を検索する, then `"workspace"` ではなく `"work"` が使用されている。

#### US-53: Active Works 複数表示 (P0) — PROPOSED

ユーザーとして、キャンバス上で動いている割当済み Work を複数の `Active Works` として把握したい。フォーカス中ウィンドウや単一 current projection だけが Active Work として表示されると、並行して配置した Agent window / Work の状態を誤解する。

**Acceptance Scenarios:**

1. Given live Agent window が Work に割当済みで複数 Work ID に分かれている, when Sidebar / Work window を表示する, then `Active Works` は Work ID 単位で複数行を表示する。
2. Given 複数 live Agent window が同じ Work ID に割当済み, when `Active Works` を表示する, then 1 Work 行にまとめ、行内または詳細に assigned live agents を表示する。
3. Given live Agent window が Work に未割当, when `Active Works` を表示する, then その Agent は `Active Works` に混ぜず `Unassigned Agents` キューに表示する。
4. Given Board Work filter / telemetry が active work context を参照する, when 複数 active Work が存在する, then 単一 current Work 前提ではなく active Work IDs 全体を対象にし、Work count と Agent count を混同しない。

### 2026-05-26 Update: Work identity is branch-derived and single-agent (Phase W-8 / US-54, US-55)

#### US-54: Work = branch/worktree identity (P0)

ユーザーとして、Work を branch/worktree 上の作業単位として一貫して理解したい。Work ID が focus window や任意 UUID によって変わると、Active Works、Board filter、Resume / Launch の挙動を誤解する。

**Acceptance Scenarios:**

1. Given branch/worktree が判明している live Agent, when Active Works を表示する, then Work は branch/worktree identity から導出され、Work ID は `work-<branch-slug>-<hash8>` で安定している。
2. Given 既存保存データに UUID または legacy `workspace-*` ID が残っている, when branch/worktree が判明する, then 表示・新規保存の正本は branch-derived Work ID に正規化される。
3. Given 同じ branch/worktree に Assigned と Unassigned の live Agent metadata が混在する, when Active Works を投影する, then branch/worktree が判明する Agent は Work に含まれ、Unassigned Agents は branch/worktree 不明の live Agent だけを表示する。

#### US-55: One live Agent per Work (P0)

ユーザーとして、同じ Work に同時に複数 Agent が起動しないでほしい。既存 Agent が動いている Work で Launch / Resume / Add Agent を押した場合は、新規起動ではなく既存 Agent window に戻りたい。

**Acceptance Scenarios:**

1. Given branch/worktree に live Agent が存在する, when `Launch Agent`, `Resume`, or `Add Agent` is invoked for the same Work, then no new Agent process/window is spawned and the existing Agent window is restored/focused.
2. Given live Agent が stopped/error/completed になった, when Launch / Resume is invoked for the same branch/worktree, then a new Agent can be started.
3. Given same branch/worktree の live Agent が Work ID 未補完で存在する, when another launch path targets the same Work, then the live Agent is still treated as the Work owner and is focused instead of spawning another Agent.

#### US-56: Work terminology complete (P1)

開発者として、ユーザー向け概念だけでなくドメイン型・protocol・CLI の正本名も Work に統一されていてほしい。legacy `workspace` は既存データや旧 CLI 入力を読む adapter 境界だけで受け付け、新規生成・保存・表示には使わない。

**Acceptance Scenarios:**

1. Given production Rust/JS source, when domain model, protocol DTO, CLI primary command, and UI copy are inspected, then canonical names use Work / work rather than Workspace / workspace.
2. Given legacy serialized data or legacy CLI input contains `workspace`, when loaded, then it is accepted only through compatibility adapters and normalized to canonical Work data before normal processing.
3. Given new data is saved or new UI/protocol payloads are produced, when inspected, then canonical Work naming is used.

### 2026-06-01 Update: Agent title updates use canonical Project State identity (Phase W-10 / US-57)

#### US-57: Agent title update reaches the live Agent window (P0)

ユーザーとして、Agent pane から `gwtd workspace update --agent-session $GWT_SESSION_ID --title-summary X` が実行されたら、保存先 Project State と live Agent window の登録先が分裂せず、同じ Agent window titlebar が `X` に更新されてほしい。worktree repo hash と Workspace Home / Project State root が異なる gwt-managed layout でも、title update が別 Project State に書かれて visible title が変わらない状態を再発させない。

**Acceptance Scenarios:**

1. Given gwt-managed Workspace Home から linked worktree の Agent window が起動している, when Agent pane 内で `gwtd workspace update --agent-session <id> --title-summary "Project State Identity"` を実行する, then canonical Project State の same session record に title が保存され、live Agent window の `dynamic_title` が同じ値に更新される。
2. Given legacy session TOML に canonical Project State root がない, when workspace update / hook reminder が session id を解決する, then session worktree から owning Workspace Home Project State root を導出し、worktree-hash Project State ではなく live window 登録先を更新する。
3. Given split state が存在し、worktree-hash Project State には newer title があり、Workspace Home Project State には same session + window_id がある, when update path runs, then newer `title_summary` / `current_focus` は canonical Project State record に repair merge され、以降の writes は canonical root に集約される。

### 2026-06-02 Update: Agent window title shows the work purpose, not the raw prompt (Phase W-11 / US-58, US-59)

#### US-58: Window title reflects the work purpose, not the raw prompt (P0)

ユーザーとして、Agent window のタイトルには入力した生プロンプトではなく**作業の目的（purpose / work scope）**が表示されてほしい。現状は UserPromptSubmit のたびに生プロンプトを文字列処理でタイトル化しており、「あなたの目的は何ですか」「#2947 [MERGED draft=false ...」のように生プロンプトがそのままタイトルに出てしまう。目的が明確に決まっていない間も中立ラベルのまま放置されるのではなく、それっぽい暫定の目的が表示され、目的が定まった瞬間に更新されてほしい。

**Acceptance Scenarios:**

1. Given Agent window で初回プロンプトを送信する, when UserPromptSubmit hook が走る, then hook は `title_summary` / `current_focus` に生プロンプト由来の値を書き込まず、生プロンプトはタイトルにもツールチップにも表示されない。
2. Given Agent が未だ目的を設定していない（`title_summary` が空）, when window title を表示する, then 表示は「① agent が設定した目的 → ② linked Issue/SPEC title → ③ 中立ラベル (agent 種別 / Untitled)」の fallback 順で解決され、生プロンプトは決して使われない。
3. Given 新しい Agent window で `title_summary` が空, when UserPromptSubmit hook が走る, then 「応答する前に最初のアクションとして暫定の目的を title-summary に設定せよ」という imperative な reminder が（board reminder が無い turn でも）注入され、設定が済むまで毎 UserPromptSubmit で再注入される。Agent はそれに従って初回ターンでそれっぽい暫定の目的を設定し、タイトルがその暫定の目的を表示する。
4. Given Agent が既に暫定の目的を `title_summary` に設定済み, when 目的が確定して Agent が同じ `title_summary` を更新する, then Agent 自身の refine 更新が反映され、タイトルが確定値に置き換わる（生プロンプトを書く非 agent writer は撤去済みのため、自動 clobber は発生しない）。
5. Given 旧 hook が生プロンプトから生成した `title_summary` / `current_focus` が Project State に残っている, when 新バージョンで一度だけ migration が走る, then 既存の `title_summary` / `current_focus` はクリアされて表示 fallback と agent 再設定に委ねられ、schema version guard により以降の起動で再クリアされない。

#### US-59: current-focus follows the same scope/activity separation (P1)

開発者として、`current_focus` も生プロンプトではなく「現在のフェーズ / アクティビティ」を表してほしい。coordination_guidance の定義（title-summary = 作業スコープ、current-focus = phase/activity）に揃え、hook が生プロンプトを `current_focus` に書き込まないようにする。

**Acceptance Scenarios:**

1. Given UserPromptSubmit hook が走る, when `current_focus` を見る, then hook は生プロンプトを `current_focus` に書き込まない。
2. Given Agent が `gwtd workspace update --current-focus` で現在の作業内容を設定する, when tooltip / Workspace の「現在のフォーカス」を表示する, then その agent 設定値が表示され、未設定時はタイトルにフォールバックする。

### 2026-06-04 Update: Work 概念・体験の再設計 — Work = agent session + lifecycle (Phase W-12 / US-60〜US-66)

> **Supersede note:** 本 Phase は US-53/54/55 の「Work = branch/worktree identity・1 Work に複数 live Agent を group 化」モデルを、「**Work = agent session 単位・1 agent : 1 Work・明示 lifecycle**」モデルへ更新する。branch/worktree/PR は Work の裏方 metadata となり、Active Works 一覧は agent session 単位で表示される。Work identity の正本は agent session に移り、branch-derived grouping（FR-326/331）と「同一 Work 重複起動防止」（US-55/FR-332）は本 Phase の single-agent モデルに合わせて「同一 agent session の重複起動防止」として再定義する。

#### US-60: Work ≡ agent session + lifecycle (P0)

ユーザーとして、Work を「1 つの agent セッションの作業」として理解したい。1 agent = 1 Work とし、Work は purpose（取り組む Issue/SPEC または作業目的）を主役に、branch/worktree/PR は裏方 metadata として持つ。Work は明示的な lifecycle（Active / Paused / Done / Discarded）を持つ。

**Acceptance Scenarios:**

1. Given live agent session, when Work を表示する, then 1 つの agent session が 1 つの Work として表され、purpose（Issue/SPEC ref または作業目的）が主表示、branch/worktree/PR は副次 metadata として表示される。
2. Given agent が稼働中, when Work の lifecycle を見る, then state は `Active`。
3. Given agent が停止し PR/branch が生存している, when Work の lifecycle を見る, then state は `Paused`。
4. Given Paused な Work, when 同じ agent session を resume する, then 同じ Work へ復帰し state は `Active` に戻る。
5. Given 同じ branch/worktree に複数 agent を起動する, when Work を表示する, then それぞれ別の Work として表示される（1 agent : 1 Work）。

#### US-61: 手動 close lifecycle (P0)

ユーザーとして、agent が停止しても Work を勝手に一覧から消さないでほしい。Work は私が明示的に **Done**（完了）または **Discard**（破棄）するまで `Paused` として一覧に残り続ける。

**Acceptance Scenarios:**

1. Given agent が停止した Work, when 一覧を表示する, then その Work は `Paused` として残り、自動的には消えない。
2. Given Paused な Work, when ユーザーが `Done` を選ぶ, then Work は `Done` として close され、Active 一覧から外れる（永続コアには closed 記録が残る）。
3. Given Paused な Work, when ユーザーが `Discard` を選ぶ, then Work は `Discarded` として close され、Active 一覧から外れる。
4. Given close 済み（Done/Discarded）の Work, when 監査/履歴を参照する, then 永続コアに close 種別・時刻・理由が残っている。

#### US-62: Work surface への集約 (P0)

ユーザーとして、Work 情報をサイドバーではなく Canvas の専用 Work surface で一覧したい。サイドバーは Layers / Quick だけの軽量な構成にし、Active Works セクションは撤去する。

**Acceptance Scenarios:**

1. Given GUI を表示する, when サイドバーを見る, then `Active Works` セクションは存在せず、サイドバーは Layers / Quick のみを表示する。
2. Given 複数の Work が存在する, when Work surface（Canvas）を開く, then 全 Work が lifecycle（Active/Paused）付きで一覧表示され、各 Work に `Done` / `Discard` アクションがある。
3. Given Work 情報の重複表示, when 各 surface を確認する, then Work の正本一覧は Work surface に集約され、サイドバー・Status strip 等は最小 indicator のみ（または非表示）になる。

#### US-63: Work cleanup は worktree のみ削除 (P1)

ユーザーとして、Work を close（Done/Discard）したとき、worktree だけが削除され、branch と PR は git に残ってほしい。誤って未マージ作業の branch を消したくない。

**Acceptance Scenarios:**

1. Given Work を Done / Discard で close する, when cleanup が走る, then worktree のみが削除され、local branch と PR は git に残る。
2. Given Work に live agent が存在する, when cleanup を試みる, then cleanup は block される（既存 `PruneSkipReason::ActiveAgent` を踏襲）。
3. Given close 済み Work の branch, when git を確認する, then branch/PR は履歴として参照可能なまま残っている。

#### US-64: Work state は repo-local 追跡 + 永続コア/揮発ランタイムの 2 層 (P1)

開発者として、Work state を repo-local（`.gwt/` 配下、git 追跡）に保存し、変化の速さで 2 層に分けたい。永続コア（追跡）と揮発ランタイム（非追跡・home）を分離する。

**Acceptance Scenarios:**

1. Given Work state, when 永続化先を確認する, then 永続コア（Work ID / agent session id / purpose / lifecycle + 確定履歴 / title / git(branch,worktree) / PR / board_refs / created・updated / closed）は repo-local（`.gwt/` 配下）に git 追跡で保存される。
2. Given 揮発ランタイム（current focus / next action / agent runtime state / live window / usage）, when 永続化先を確認する, then home 配下（非追跡）に保存され、git にコミットされない。
3. Given 横断 Work 一覧, when 一覧を構築する, then 永続コア（骨格）に揮発ランタイムを `work_id` で join し、live window/session 照合で Active を判定する（live 照合契約を維持）。
4. Given repo-local 追跡で branch 分岐が起きうる, when 横断一覧を構築する, then conflict 回避方式（append-only event log の union merge か専用 state branch 集約か）は plan で確定し、複数 worktree から一貫した一覧が得られる。

#### US-65: Work と Board は独立ストレージ + 相互リンク (P1)

開発者として、Work current state と Board は責務を分離したまま相互リンクで繋ぎたい。Board（append-only event log・共有・author）と Work current state（mutable snapshot・project-scoped・owner）を統合せず、ID リンクで cross-reference する。

**Acceptance Scenarios:**

1. Given Work と Board, when ストレージを確認する, then Board は `.gwt/coordination/`（append-only・共有）、Work current state は独立ストレージに保存され、一方を他方の source にしない（FR-008 / 2026-05-07 lesson を維持）。
2. Given ある Work の coordination 履歴を引く, when リンクを辿る, then `board_refs` / `board_entry_id` 経由で Board entry を参照できる。
3. Given Board projection, when Work current state を導出する, then Board を Work current state の唯一の真実にせず、live session 照合を必ず挟む。

#### US-66: Workspace → Work 命名統一の完遂 (P1)

開発者として、FR-334 の「canonical naming は Work」を実装で完遂したい。enum/UI ラベルだけでなく、domain struct / module / CLI / storage / protocol、そして **agent guidance** の `Workspace` 命名を Work に統一し、legacy `workspace` は migration/adapter 境界のみとする。

**Acceptance Scenarios:**

1. Given agent guidance（`coordination_guidance.rs` と生成 SKILL.md / hook reminder）, when 内容を確認する, then 「Workspace を update しろ」ではなく Work 命名で current state 更新を指示する。
2. Given domain struct / module / CLI / storage / protocol, when canonical 名を確認する, then `WorkspaceProjection` 等の canonical 名・`gwtd workspace` CLI・`.gwt/workspace/` storage・`WorkspaceState` protocol は Work 命名に統一されている（legacy は adapter のみ）。
3. Given 既存の `~/.gwt/.../workspace/` データや legacy CLI 入力, when 読み込む, then migration/adapter 境界で受理し canonical Work データへ正規化する。

### 2026-06-08 Update（改訂 2026-06-09）: 統合 Workspace サーフェスと Workspace → Work → Session 3層モデル（Phase W-13 / US-67）

> **Correction note（2026-06-09）:** 本 Phase 初版、および「W-12 はドリフト / 実装は W-8（branch 由来 Work・1 Work 複数 agent）」とした改訂版は **撤回する**。実装を精査した結果（`crates/gwt/src/app_runtime/mod.rs` の `event.agent_session_id = session.session_id`、`session` は `ActiveAgentSession`、`session_id` は launch 時に確定する gwt session id）、**投影 / event の "agent_session_id" という名前のフィールドは実体として gwt session id（= 1 launch）を保持する**ことが判明した。したがって W-12 の「1 agent_session_id : 1 Work」は実体として「1 gwt-session : 1 launch : 1 Work」であり、本モデルと一致する。**W-12（FR-348）はドリフトではなく据置とする。** technical な agent（`AgentId` = Codex / Claude / Gemini = ツール種別）は Work ではなく、Work が使うツールである。

#### 確定モデル（3層）

- **Workspace（= Branch / worktree, 作業場所, 永続）**: 作業が行われる「場」。branch と 1:1（ローカル branch が消えても永続）。lifecycle = Active / Paused / Done / Discarded。linked SPEC / Issue / PR を持つ。コード実体は `WorkspaceWorkItem`（＋ `WorkspaceProjection`）。

- **Work（= 1 launch, 作業）**: その場で行う活動の単位 ＝ 1 回の launch。Resume は同じ Work（gwt session を再利用し agent_session_id を差し替える）。1 Workspace に複数 Work（順番に起動・同時 active 最大 1）。各 Work は agent（ツール種別）を使って実行される。投影上のキーは gwt session id（命名上 "agent_session_id"）。

- **Session（= agent-tool 会話 session）**: Work の中の会話 session 単位。Claude Code / Codex は `/clear`・context 上限・resume fork で別 UUID に分裂しうる。コード実体は Session TOML の `agent_session_id` ＋ forward-only な `session_history`。

#### US-67: 統合 Workspace サーフェスと Work → Session 表示（P1） — IMPLEMENTED

ユーザーとして、Work と Branches を別タブ・別ウィンドウではなく 1 つの融合 Workspace サーフェス（List + Detail）で見たい。左に未 close（Active + Paused）の Workspace 一覧、右に選択 Workspace の詳細（Work → Session・branch・PR・lifecycle）を一体表示し、各 Work 配下にその会話 Session を時系列で見たい。

**Acceptance Scenarios:**

1. Given 融合サーフェスを開く, when 表示する, then Work / Git Branches の別タブ切替は存在せず、単一の List + Detail である。
2. Given 永続 Workspace（live agent 無し・Paused 含む）, when 一覧する, then `.gwt/work` 由来で表示され、live agent の有無に依存しない。
3. Given 選択した Workspace の Work, when 詳細を表示する, then 各 Work 配下にその Session（agent-tool 会話 UUID）が時系列で並び、最新（active）が強調される。
4. Given 1 Workspace に複数 Work（launch）, when 表示する, then Work ごとに見出しで区切る。Work が 1 つの場合は見出しを省く（Session 主体表示）。
5. Given 永続 Workspace（live agent 無し）, when 詳細を表示する, then 旧「No assigned agents」誤表示ではなく、永続データ由来の Work / Session を表示する。
6. Given agent-tool の会話分裂（同一 launch 内の複数 UUID）, when 表示する, then 各 UUID が個別 Session として時系列に並ぶ。

#### US-68: per-Session Resume 精緻化と機械ローカル Session 履歴（P1） — IMPLEMENTED

ユーザーとして、Session 行ごとに最新（Current）と過去（Past）が一目で分かり、resume できない会話には Resume が出ず、別端末で存在しない会話の Resume が誤って出ないことを期待する。視覚確認（2026-06-09 round 4）と網羅性監査で確定。

**Acceptance Scenarios:**

1. Given Work 配下の Session 一覧, when 表示する, then 最新（active）に "Current" バッジ、過去に "Past" バッジが付き、相対時刻と full id ツールチップを伴う。
2. Given resume できない Session（空 / Codex placeholder の会話ハンドル）, when 表示する, then その行は履歴のみ（Resume 非表示）になる。
3. Given 非 running Work の全 Session が resume 不能, when 表示する, then "Start Fresh"（新規会話）の代替操作を 1 つ出し、dead-end を回避する。
4. Given Work に live window があり別会話を実行中, when 特定の過去会話の resume を要求する, then 黙って live window に focus せず可視エラーを返す。
5. Given Session の worktree_path が当該マシンに存在しない（別端末由来 / 削除済み）, when resume を要求する, then spawn 前に同期検証して可視エラーを返す。
6. Given 別端末で clone（Session TOML 不在）, when Workspace を表示する, then Session 行は出ず（"No session yet"）、存在しない会話への Resume は出ない。

#### US-69: Agent window 起動状態ラベルの明確化 — Not Started → Starting (P1) — IMPLEMENTED

ユーザーとして、エージェント起動直後のウィンドウステータスが「Not Started」（起動失敗/未着手に見える）ではなく「Starting」（起動中）と表示されてほしい。`WindowState::NotStarted` は agent preset 窓で live session が無いとき全てに出る overloaded なラベルで、起動直後 hook 前の一時状態と、再起動後の未起動/resume 待ち窓（US-68）の両方を兼ねる。両者を一律「Starting」に統一する（resume 待ち窓も Starting 表示でよい）。内部状態名・wire 値・CSS class・`gwtd pane` CLI 出力・GUI ラベルをすべて starting 系にリネームし、`not_started` 系は serde alias で後方互換を維持する。US-52（internal enum 名を user-facing text に一致 + serialized string rename + backward compat）と同型の変更。

**Acceptance Scenarios:**

1. Given agent を起動する, when 最初の hook(SessionStart) 受信前のステータスチップを見る, then 「Not Started」ではなく「Starting」が表示される。
2. Given 最初の hook を受信した, when ステータスを見る, then `Idle`/`Running` に遷移する。
3. Given 既存保存データに `"status": "not_started"`（および `"not-started"`/`"notStarted"`/`"NotStarted"`）, when ロードする, then `WindowState::Starting` として正しく復元される（backward compatibility）。
4. Given `gwtd pane list`, when agent 起動状態を出力する, then 状態文字列は `starting` である。
5. Given frontend JS, when 状態名を検索する, then `not_started` ではなく `starting` が使用され、`starting` を running として扱う旧 conflation は存在しない。

#### Follow-up（別 SPEC 候補・本 Phase 外）

- session_history の無制限増大 → 上限刈り込み（`MAX_SESSION_HISTORY`）。

- SessionStart hook 並行時の Session TOML read-modify-write 競合 → file lock / atomic rename。

### 2026-06-10 Update: WorkspaceProjection 状態遷移の domain service 一元化（Phase W-14 / US-70）

gwt-arch-review（2026-06-10, full repository）の Critical finding [C2] により、WorkspaceProjection の状態遷移ロジックが UI runtime（`crates/gwt/src/app_runtime/mod.rs:3059-3276`）と CLI（`crates/gwt/src/cli/workspace.rs:850-915`）に重複実装されていることが確認された。両経路が `WorkspaceProjection` / `WorkspaceAgentSummary` の pub field（`status_category`、`agents`、`status_text`、`next_action` 等）を直接代入で mutate しており、「Blocked は非 Blocked status で上書きしない」「live agent が 0 になったら Idle へ遷移」等の遷移ルールが 2 箇所に暗黙的に散在する。gwt-core 側に検証ポイントが無いため、ルール変更時の同期漏れと UI/CLI の挙動乖離リスクがある。

#### US-70: WorkspaceProjection 状態遷移の単一 domain service (P1) — IMPLEMENTED (PR #3025)

開発者として、WorkspaceProjection の状態遷移（agent summary の upsert / live agent の retain / launch 時の projection 構成 / status_category 遷移）が gwt-core の単一 domain service に集約されていてほしい。UI と CLI はその service へ委譲するだけにし、遷移ルールを 1 箇所で変更・テストできるようにする。

**Acceptance Scenarios:**

1. Given gwt-core に WorkspaceProjection 遷移 service が存在する, when `app_runtime/mod.rs` と `cli/workspace.rs` の projection 更新箇所を検査する, then 遷移に関与する pub field への直接代入は存在せず、すべて service API 経由である。
2. Given Blocked 状態の agent summary が存在する, when 非 Blocked の status で同一 session を upsert する, then 「Blocked を上書きしない」ルールが service 内で一元適用される（現行 `upsert_workspace_agent` と同一挙動）。
3. Given live agent が 0 件になった projection, when retain 系 API を実行する, then Idle への遷移・`status_text` 更新・`next_action` クリアが service 内ルールとして適用される（現行挙動を維持）。
4. Given gwt-core 単体, when `cargo test -p gwt-core` を実行する, then 遷移ルールの unit tests が UI/CLI に依存せず全 pass する。

### 2026-06-10 Update: Workspace worktree reconciliation — 全列挙・永続コア commit 導線・完了可視化（Phase W-15 / US-71〜US-73）

2026-06-10 の gwt-discussion（ユーザーの v9.54.0 検証起点）で、Workspace 統合サーフェスと
ユーザー期待の間に 3 つのギャップが確認された:

1. 「Workspace = branch 単位なのだからローカル worktree は全て一覧に出るはず」に対し、
   現行一覧は event 記録済みの未 close record のみ（FR-360）で、`git worktree list` との
   reconciliation が存在しない（`worktree_inventory.rs` は picker 専用の別サーフェス）。
2. 「Workspace 情報はバージョン管理対象で永続化されるはず」に対し、永続コア
   `.gwt/work/events.jsonl`（FR-353/FR-355）は実機で一度もコミットされていない。
   原因は (a) 旧ビルド（gwtd 9.53.0）の materialization が `gwt.git/info/exclude` に
   旧パターン `.gwt/` を書き続けており carve-out が無効（更新・実機検証は #3023）、
   (b) commit する主体・タイミングが未定義、(c) テスト isolation leak により
   events.jsonl にテスト fixture が混入（根本修正は #3022）。
3. 「以前は Branches の cleanup バッジで作業完了を把握できたが、Workspace 統合後に
   分からなくなった」— Done への遷移が手動 close のみ（US-61）のため、PR が merge 済みでも
   一覧上は Paused と見分けが付かない。

本 Update は一覧仕様を「worktree 実在 ∪ 未 close record の和集合」へ改訂し、永続コアの
commit 導線と完了可視化を定義する。close の手動原則（US-61）は維持する。

#### US-71: Workspace 一覧の worktree reconciliation（P1） — PROPOSED

ユーザーとして、ローカルに実在する worktree が全て Workspace 一覧に見えてほしい。
gwt 経由で開始していない worktree も「場」として列挙され、launch 等の操作起点になる。

**Acceptance Scenarios:**

1. Given record の無いローカル worktree が存在する, when Workspace 一覧を構築する, then reconcile が当該 worktree を検出し、backfill event を記録した上で一覧に表示される（title=branch 名、lifecycle=Paused 初期値）。
2. Given worktree が削除済みで未 close record が残っている, when 一覧を構築する, then その Workspace は引き続き列挙される（FR-360 の record 列挙は維持）。
3. Given worktree の無いローカル branch（PR merge 後の残骸等）, when 一覧を構築する, then backfill は行われず列挙もされない。
4. Given backfill 済みの Workspace, when 一覧構築を繰り返す, then 重複 record は生成されない（canonical_work_id による冪等）。

#### US-72: 永続コアの commit 導線（P1） — PROPOSED

ユーザーとして、Workspace の永続コア（`.gwt/work/events.jsonl`）が以後はバージョン管理対象
として git 履歴に残ってほしい。

**Acceptance Scenarios:**

1. Given 作業中に記録された Work event, when agent が作業を commit する, then `.gwt/work/events.jsonl` が通常 commit に含まれ、PR 経由で base branch へ merge=union で合流する（memory.md / discussions.md と同運用）。
2. Given close 系 event（Pause/Done/Discard）, when Work を close する, then これらは home 永続のみに記録される。PR merge 後に記録されるため構造的に PR へ乗らないことを仕様として明記し、git 追跡は要求しない。
3. Given gwt の materialization, when coordination guidance を配信する, then 「`.gwt/work/` 配下の追跡対象ファイルを作業 commit に含める」導線が agent へ届く。

#### US-73: Workspace 一覧での完了可視化（P1） — PROPOSED

ユーザーとして、Workspace 一覧で「その作業が完了したか」を一目で把握したい
（従来 Branches surface の cleanup バッジで得ていた把握を統合サーフェスでも成立させる）。

**Acceptance Scenarios:**

1. Given PR を持つ Workspace, when 一覧を表示する, then 各カードに PR 状態（Open/Merged/Closed）と base branch への merge 済み判定が自動表示される。
2. Given merged な Workspace, when kanban 表示する, then 「Done 相当」の列/グループに表示され、未完了の Active/Paused と視覚的に区別される。
3. Given merged 表示の Workspace, when ユーザーが close しない, then PR が取り込まれた Workspace は完了と記録され、完了のグループに残る。続きは、同じ作業を開き直して書ける（2026-12-26 に FR-386 と合わせた）。

#### 前提整備（本 Update のスコープ外、plain Issue 管理）

- #3022: テストが実 worktree の `.gwt/work/events.jsonl` / `~/.gwt/projects/` に書き込む isolation leak の根本修正（FR-383 で commit 対象になる前に必須）

- #3023: 既存 worktree の汚染 events.jsonl 浄化、`~/.gwt/projects/` debris 掃除、v9.54.0+ への更新と info/exclude carve-out の実機検証

### 2026-06-10 Update: Cross-machine Workspace 骨格復元と merged 完了分類（Phase W-16 / US-74）

W-15 確定直後の gwt-discussion 継続で、「Workspace = branch + Workspace 情報のマージ概念であり、
別環境で作成した Workspace はこの環境でもある程度復元されるべき」というユーザー要求を確認した。
調査（workflow wf_8a609277-35e、反証検証付き）の結論:

1. **identity は機械非依存にできる**: `canonical_work_id`（`work-<slug>-<hash8>`）は
   origin URL 正規化 hash（`repo_hash.rs` — HTTPS/SSH 統一・lowercase・`.git` 除去）+
   正規化 branch 名から導出され、ローカルパス非依存（path hash は origin 無し repo の
   fallback のみ）。
2. **読む側が存在しない**: 一覧構築は home projection（works.json 等）のみを読み、
   repo-local `events.jsonl` の取込は一度きりの migration gate
   （`work_items.migration.json`）に限られる。定常状態では別環境がコミットした
   events.jsonl は git で届いても一覧に反映されない。
3. **ID が分裂する**: Work 行の主キーに `work-session-<uuid>`（ローカル採番、
   `app_runtime/mod.rs`）、`workspace-<timestamp_millis>`（`cli/workspace.rs`）、
   bare UUID（`default_for_project`）が混在し、別環境の行と branch 単位で束ならない。
4. cross-machine 復元は本 SPEC で従来完全に未規定（US-68 は「別端末では Session が
   出ない」という degradation のみ規定）。

復元範囲はユーザー確認により「**骨格のみ・リモート branch も含む**」で確定した。
会話 session（Claude Code / Codex のローカル保存データ）と揮発 runtime は復元対象外
（FR-365 / US-64 維持）。あわせて「**merge 済みで以降更新が無い Workspace は完了済みとして
扱う**」分類規則を追加する。

#### US-74: 別環境で作成された Workspace の骨格復元（P1） — PROPOSED

ユーザーとして、別環境（別マシン / 別 clone）で作成・進行した Workspace が、この環境の
一覧にも骨格（title / purpose / lifecycle 確定履歴 / branch / PR リンク）として復元されて
ほしい。復元された Workspace からそのまま launch して新しい session で作業を継続できる
（session の resume ではなく Workspace の継続）。

**Acceptance Scenarios:**

1. Given 別環境が branch X で Workspace を作成し events.jsonl を commit/push 済み, when この環境で fetch 後に一覧を構築する, then branch X の Workspace が骨格付きで一覧に復元される（この環境に worktree が無くても。remote 由来であることが表示で区別できる）。
2. Given 復元された Workspace, when この環境で launch する, then Start Work / Launch materialization が worktree を作成し、同一 canonical Workspace の配下に新しい Work（launch）として継続される（別 Workspace に分裂しない）。
3. Given 復元処理, when session・揮発 runtime を確認する, then 会話 session・current focus 等は復元されない（マシンローカル維持、FR-365）。
4. Given 同一 event が複数経路（remote branch / base merge 済み / local checkout）から見える, when 取込む, then event-id により重複排除され projection は冪等である。
5. Given 復元された（または既存の）Workspace の PR が merged で、merge 以降に新しい Work event も branch 更新も無い, when 一覧を分類する, then その Workspace は完了済み（Done 相当）として Done グループに分類され、Active/Paused には現れない。

### 2026-06-15 Update: Workspace cleanup live-agent guard follow-up (US-78)

ユーザー報告「Workspace のクリーンアップで、エージェントが起動中の Workspace も対象になる」に対する follow-up。既存契約（FR-352 / US-63: live agent がある cleanup は block、Workspace cleanup lifecycle addendum: cleanup candidate は active-session guard を再利用）に対し、T-597/T-598 の一括 cleanup 導線が frontend 側で merged 行から cleanup 候補を合成し、backend の live-agent-aware candidate policy を通さない経路が残っていた。

#### US-78: Workspace cleanup excludes live-agent Workspaces (P0)

ユーザーとして、Agent が起動中の Workspace が Clean Up や Clean Up Merged の対象に見えないでほしい。起動中の作業を誤って cleanup しようとして失敗するのではなく、そもそも対象候補に入らない状態が正しい。

**Acceptance Scenarios:**

1. Given merged/done Workspace の branch に live Agent session が存在する, when Work/Workspace surface を表示する, then その row には Clean Up action が表示されず、Clean Up Merged の件数にも含まれない。
2. Given merged/done Workspace の branch に live Agent session が存在しない, when Work/Workspace surface を表示する, then backend-supplied cleanup candidate がある場合だけ row Clean Up と bulk preselect の対象になる。
3. Given stale frontend state や直接 event で cleanup が要求される, when Branch Cleanup execution runs, then existing active-session guard still blocks the deletion.
4. Given Branches surface を表示する, when active session branch がある, then branch は既存どおり可視のまま blocked reason を表示し、Workspace surface の候補除外とは挙動を混同しない。

### 2026-06-10 Update: Launch/Resume transport 安定化と起動フィードバック（Phase W-17 / US-75〜US-77）

ユーザー報告「Start Work や Resume を押したあと、Launch Agent 起動までに何も表示されずに
操作ができてしまう」「Workspace からの Resume で何も表示されず操作もできず、以後無反応」の
原因調査（gwt-discussion、ログ実証付き）で以下を確定した:

1. **WebSocket eviction storm（完全フリーズの根本原因）**: per-client outbound queue
   （容量 64）への `try_send` 失敗で当該クライアントを即切断する設計
   （`embedded_server.rs` ClientHub）のため、エージェント起動直後の `TerminalOutput`
   broadcast 洪水で**操作したクライアント自身が evict** され、応答イベント
   （`launch_wizard_state` 等）が失われる。再接続後の `frontend_sync_events` は全 pane の
   scrollback 込み snapshot を一括送信するため再バースト → 再 evict のループに入る。
   実ログで `open_start_work` 10 回すべての直後に eviction を確認（storm 4 回/日）。
   切断中の frontend `send()` は黙ってキューされ、UI はステータスストリップの小さな
   "Reconnecting" 表示のみで、ユーザーには「無表示・操作不能・無反応」に見える。
2. **Resume 全経路の pending UI 欠如**: pending 表示はコマンドパレット Start Work のみ。
   Work 行 / Session 行 / Resume picker / Branches 行の Resume は送信後の表示・ボタン
   disable が無く、応答までの間に重複クリックも可能。picker は送信直後に optimistic
   close するため失敗時の手掛かりも消える。
3. **増幅要因**: worktree 205 個規模で workspace_state / branch payload が巨大。
   `frontend_ready` のたびに全 worktree の index status スキャンが再起動され
   （実測 4,590 回/日）、eviction → reconnect → 再スキャンの負荷自己再生産が起きる。

設計方針はユーザー確認により「**lossy/lossless イベント分離**（キュー溢れでの接続切断を
廃止）+ sync replay の分割/オンデマンド化 + Resume 全経路の起動フィードバック + index
スキャン再起動の抑止」で確定した。可視 pane 購読モデル（per-pane subscription）は本
フェーズのスコープ外とし、将来の最適化候補に留める。

#### US-75: WebSocket 配信の lossy/lossless 分離（P0） — PROPOSED

ユーザーとして、エージェント起動直後の端末出力洪水が起きても GUI の WebSocket 接続が
切断されず、Start Work / Resume の応答イベントが必ず届いてほしい。

**Acceptance Scenarios:**

1. Given per-client outbound queue を超える `TerminalOutput` バースト, when queue が溢れる, then 接続は切断されず lossy イベントのみ drop され、lossless イベント（wizard state / error / 状態系）は全て届く。
2. Given drop が発生した pane, when バースト収束後, then snapshot 再送により表示が最終状態へ自己修復する。
3. Given Start Work / Resume 操作, when 直後にエージェント TUI 描画の出力洪水が発生する, then 操作したクライアントの WebSocket は当該フロー中に evict されない。
4. Given 再接続後の frontend sync, when 多数 pane の snapshot を復元する, then snapshot は分割またはオンデマンドで配送され、一括バーストで再切断を誘発しない。

#### US-76: Resume / Start Work 全経路の起動フィードバック（P0） — PROPOSED

ユーザーとして、Resume / Start Work を押した瞬間から Launch Agent（または agent window）
が現れるまで、今なにが起きているかが常に見えてほしい。接続が切れている間は、操作が
黙って消えるのではなく切断中であることが明示されてほしい。

**Acceptance Scenarios:**

1. Given Work 行 / Session 行 / Resume picker / Branches 行のいずれかの Resume, when クリックする, then 即座に pending 表示（スピナー等）が出てボタンが disable され、応答（成功 or エラー）まで維持される。
2. Given Resume picker でエントリを選択, when バックエンド応答を待つ, then picker は optimistic close せず pending 状態を保持し、エラー時はその場にエラーを表示する。
3. Given WebSocket 切断中, when 任意の操作を行う, then 明示的な切断オーバーレイ（Reconnecting）が表示され、操作が silent drop されない。再接続で自動回復する。
4. Given pending 中の Resume, when 同じ操作を再度クリックする, then 重複 launch リクエストは送信されない。

#### US-77: 再接続時の index スキャン再起動抑止（P1） — PROPOSED

ユーザーとして、再接続やページリロードのたびに全 worktree の index status スキャンが
最初から走り直して負荷を再生産しないでほしい。

**Acceptance Scenarios:**

1. Given 進行中の全 worktree index status スキャン, when 新しい `frontend_ready` が届く, then スキャンは再起動されず進行中ジョブの結果が再利用される。
2. Given eviction / reconnect が短時間に繰り返される, when index スキャンの実行状況を観測する, then 同一プロジェクトのスキャンが多重実行されない。

### 2026-06-15 Update: Session Resume / Workspace Continue separation (US-79)

ユーザー報告: session TOML がローカルに残っている一方で、記録された local worktree path が存在しない場合に Session の Resume を選ぶと "Worktree path not found on this machine" エラーになる。session TOML は機械ローカルの会話復元台帳であり version 管理対象ではないため、Workspace の骨格復元と exact Session Resume を同一視してはならない。

#### US-79: Exact Session Resume is branch-materialization aware (P0)

ユーザーとして、過去の Session TOML が残っていて local worktree だけが削除された場合でも、branch が local または origin に存在するなら Resume が worktree を再 materialize して同じ会話を復元してほしい。一方で branch 自体が local/origin のどちらにも存在しない場合は、exact Session Resume を候補として見せず、Workspace Continue で新しい Work を開始できる状態にしてほしい。

**Acceptance Scenarios:**

1. Given session TOML は存在し、記録された worktree path は存在しないが branch は local または origin に存在する, when ユーザーがその Session の Resume を選ぶ, then backend は既存 Launch materialization 経路で worktree を再作成し、同じ `agent_session_id` を resume する。
2. Given session TOML は存在するが記録された worktree path も branch local/origin も存在しない, when Work/Workspace surface または Resume picker を表示する, then その Session の exact Resume action は表示されない。
3. Given branch local/origin が存在しない Workspace skeleton, when ユーザーが Workspace Continue / Launch を選ぶ, then Start Work / Launch materialization が新しい `work/*` branch/worktree を作成し、保存済み context を持つ新しい Work として継続する（Session Resume ではない）。
4. Given session TOML はローカル保存で git 管理されていない, when cross-machine Workspace skeleton を復元する, then session/conversation/runtime は復元対象に含めず、Resume 可否は現在の machine-local TOML と branch materializability だけで判定する。

### 2026-06-19 Update: Agent resume pane status recovery (US-79 follow-up)

ユーザー報告: gwt-discussion / Codex の過去セッションを Resume したとき、対象 worktree / branch と `codex resume <agent_session_id>` process は存在しているのに、GUI の pane が `CODEX Codex Error` または blank terminal として表示され、復元に失敗したように見える場合がある。調査では session TOML / runtime sidecar / OS process が Running を示す一方、Agent window の状態合成が stale な PTY `Error` / `Stopped` を runtime hook の Running state より優先する経路が見つかった。

#### US-79B: Live resumed Agent panes recover from stale PTY terminal status (P0)

ユーザーとして、exact Session Resume で Codex / Claude Code の Agent process が生きている場合、pane の一時的または古い PTY terminal status によって GUI が Error 固定にならず、runtime hook が示す live state に戻ってほしい。真に process が終了した場合は従来どおり停止またはエラーとして扱われてほしい。

**Acceptance Scenarios:**

1. Given resumed Agent window has an active agent session, and the PTY status is stale `Error`, when a runtime hook event for the same session reports `Running`, then the visible window status becomes `Running` rather than staying `Error`.
2. Given resumed Agent window has an active agent session, and the PTY status is stale `Stopped`, when a runtime hook event for the same session reports `Waiting` or `Idle`, then the visible window status follows the hook state.
3. Given non-Agent process window or Agent window without a matching active session reports PTY `Error`, when no live runtime hook state exists, then the existing Error behavior is preserved.
4. Given a true process error arrives for an active Agent window, when no later live hook state is observed for that session, then the error detail remains visible and the window is not auto-closed silently.

#### US-80: Start Work 初回プロンプト記入による重複作業の事前検出 (P1) — PROPOSED

ユーザーとして、Start Work でこれから行う作業を記入したとき、過去に行われた似た作業（完了・破棄を含む）を作業開始前に知りたい。1ヶ月前に自分や他のエージェントが同じような作業をしていたことを知らずに重複作業を始めるのを避けたい。

**Acceptance Scenarios:**

1. Given `works` semantic scope に1ヶ月前の completed Work（intent「ログイン認証のバグ修正」）が索引済み, when ユーザーが Start Work の初回プロンプトに "login auth fix"（または日本語の言い換え）を記入し意味距離が閾値内, then advisory パネルにその過去 Work が branch / PR / Issue 参照付きで表示される。
2. Given 閾値内に一致する Work / Issue / SPEC が存在しない, when ユーザーがプロンプトを記入する, then advisory パネルは空のまま（誤った「関連あり」を表示しない）。
3. Given ユーザーが初回プロンプトを記入せずスキップする, when Start Work を完了し起動後にエージェントが最初に `workspace.update` で intent を設定する, then advisory チェックが一度だけ再実行され、一致があれば提示し、その intent は `works` scope に索引される。
4. Given advisory に過去 Work が表示されている, when ユーザーが「新規として続行」を選ぶ, then 意図的分岐（boundary / split note）が記録され、重複が事故ではなく明示判断として残る。
5. Given いずれの状況でも, when advisory が一致を提示する, then ブランチ作成はブロックされない（情報提示と任意アクションのみ）。

#### US-81: 初回プロンプト記入ステップは常に任意 (P2) — PROPOSED

ユーザーとして、クイックな作業開始を妨げられたくない。初回プロンプト記入ステップは常にスキップ可能で、スキップしても従来どおり Start Work を完了できる。

**Acceptance Scenarios:**

1. Given Launch Wizard の Start Work フロー, when 初回プロンプト記入ステップが表示される, then ユーザーは記入せずに次へ進める（skippable）。
2. Given ユーザーがプロンプトをスキップした, when Start Work が完了する, then 既存の起動フロー（branch / agent / model / runtime）は従来どおり動作する（後方互換）。

### 2026-06-19 Update: Workspace Attention Board (Phase W-18 / US-80)

#### US-80: Workspace window is the main agent supervision board (P0)

ユーザーとして、Workspace window を開いただけで、今見るべき Workspace とその理由が分かってほしい。PR や branch が分かるだけでは agent 作業の監督には足りないため、Workspace surface は `Needs Attention` / `Running` / `Paused` / `Closed` の attention board として表示される。

**Acceptance Scenarios:**

1. Given Workspace に blocked / question / request / error / verification pending の明示シグナルがある, when Workspace window を表示する, then その Workspace card は `Needs Attention` lane に表示され、理由と next action が card 上に見える。
2. Given live agent が動いていて明示的な人間対応シグナルが無い, when Workspace window を表示する, then その Workspace card は `Running` lane に表示される。
3. Given Workspace が再開可能だが live agent が無い, when Workspace window を表示する, then その Workspace card は `Paused` lane に表示され、Resume / Launch 導線は detail から使える。
4. Given Workspace が Done / Discarded / derived Done, when Workspace window を表示する, then その Workspace card は `Closed` lane に分類される。
5. Given Workspace card を drag/drop する, when lane をまたぐ位置に落とす, then Work lifecycle や Board event は変更せず、v1 では lane 内優先順のみを UI 上の整理として扱う。
6. Given Agent terminal が必要, when Workspace card/detail の Focus / Launch / Resume を使う, then terminal window は既存実行 surface として open/focus され、Workspace board 自体は terminal を常時埋め込まない。

### 2026-06-19 Addition: Workspace row session isolation follow-up (US-82)

#### US-82: Workspace row session isolation (P0)

ユーザーとして、別 Workspace の Codex / Claude session が現在見ている Workspace row に混ざって表示されないでほしい。同じ agent conversation id が複数 Workspace に見えると、どの作業場を再開・確認しているのか誤解する。

**Acceptance Scenarios:**

1. Given `work/issue-206` row and a ledger session whose branch/worktree is `work/20260616-1102`, when Workspace projection is rendered, then that ledger session is not shown under `work/issue-206`.
2. Given a persisted legacy Work record has agent refs from multiple branches, when those refs are projected into a branch-backed Workspace row, then only refs whose ledger branch/worktree matches the row remain visible.

### 2026-06-21 Amendment: 非 agent Shell Work の一級化 (US-80) — PROPOSED

#### US-80: Start-Work Shell を Workspace の一級 Work にする (P1) — PROPOSED

ユーザーとして、Start Work で Shell を選んで起動した作業も、Agent と同様に Active Work / Workspace Overview の Work 一覧に残ってほしい。現状は agent session を持つ Work のみが projection に登録され、Shell は一覧に出ない。

**背景 / 現状:**

Active Work projection (`active_work_items_from_projection`) は `projection.agents` (`WorkspaceAgentSummary`、agent session 前提) のみから Work 行を構築する。Start-Work Shell は agent session を持たず、`handle_shell_launch_complete` が projection に登録しないため Work 一覧に現れない。これは W-12 / FR-348 の「Work = agent session」モデルの設計境界である。本 Amendment はこのモデルを「Work は agent session を持たない場合 (Shell Work) もある」へ拡張する。

**Acceptance Scenarios:**

1. Given プロジェクトを開く, When Start Work → Shell を branch X で起動する, Then Active Work…452 tokens truncated…agents` (live 判定による projection 間引き) は Work 種別を区別し、Shell Work は live shell window 集合で生存判定しなければならない。別 worktree の Agent 起動 save が Shell Work を間引いてはならない。

#### Out of Scope (US-80)

- Shell の scrollback / セッション状態の復元 (Shell は provider session を持たないため対象外)。

- 通常の新規 Shell ウィンドウ (ピッカー由来、`add_window` 既定 persist=true) の挙動変更。

### 2026-06-23 Update: 既存リモートブランチからの作業開始（Phase W-19 / US-83）

> 既存仕様（W-16 / US-74）は gwt が作成し `.gwt/work/events.jsonl` を持つ Work ブランチの
> cross-machine 骨格復元を対象とする（FR-381: 素のリモートブランチからの record 生成は禁止）。
> 本 Update は、events.jsonl を持たない **素の origin ブランチ**（PR ブランチ・他メンバーが push した
> ブランチ・他ツール作成ブランチ）を起点に作業を開始する導線を追加する。launch 時に worktree を
> 作成し、その時点で初めて W-16 launch intake が record 化するため FR-381 とは矛盾しない。
>
> 調査により「ブランチ自体で継続」の backend 経路（`resolve_launch_worktree_request` →
> `create_from_remote`）は既に稼働していることが判明したため、本 Update は新規 launch 関数を
> 追加せず routing + UI 露出に限定する。

#### US-83: 既存リモートブランチからの作業開始 — ブランチ自体で継続 (P1) — PROPOSED

ユーザーとして、origin に既にあるブランチ（gwt の `work/*` でない PR ブランチ・同僚のブランチ等）を
選んで、そのブランチ自体で作業を継続したい。新しい `work/<timestamp>` を切るのではなく、
ローカル `<X>` が `origin/<X>` を tracking し、コミットは `<X>`、push は `origin/<X>` に乗ってほしい。
導線は Branches 一覧の remote 行と Launch Wizard の両方から使いたい。

**Acceptance Scenarios:**

1. Given origin/feature-foo が fetch 済みでローカルに feature-foo が無い, when Branches 一覧で
   その行の「Start Work / Open」を押す, then worktree がローカル feature-foo（upstream
   origin/feature-foo）として作成され、`work/*` ブランチは作られない。
2. Given 同じ状態, when Launch Wizard の「既存ブランチを開く」picker で origin/feature-foo を選び
   起動する, then 同じ worktree 作成結果になり、起動した Work は canonical branch identity で
   feature-foo の Workspace に束ねられる。
3. Given origin/develop / origin/main などの保護ブランチ, when Branches 一覧 / picker を見る, then
   それらは「Start Work / Open」対象として提示されない。
4. Given feature-foo に live Work が既に存在する, when ユーザーが origin/feature-foo を選ぶ, then
   既存 Work を focus / Resume し、二重に worktree や Work を作らない（FR-332 / US-79 維持）。
5. Given feature-foo がローカルに存在するが worktree が無い, when ユーザーが選ぶ, then 既存ローカル
   ブランチから worktree を materialize する（origin から再作成しない）。
6. Given origin/feature-foo を picker に列挙しただけ, when launch していない, then Work record は
   生成されない（FR-381 維持）。launch して初めて record 化される。

#### Out of Scope (US-83)

- origin 以外の remote（upstream / fork 運用）からの作業開始（plumbing が origin 前提のため別途）。

- 「リモートブランチを base に新しい `work/*` を切る」モード（本 Update は「ブランチ自体で継続」のみ）。

- events.jsonl を持たない素のリモートブランチを、launch 前に Workspace 一覧へ常時列挙すること
  （FR-381 維持。一覧化は Branches タブ経由）。

### 2026-06-23 Update: remote/local 表示抽象化（US-83 follow-up / FR-448〜FR-449）

> ユーザー視覚検証中の裁定: 「リモートかどうかをユーザーに気にさせない」。挙動は既に identity 統合 + local/origin 自動振り分け（FR-440〜442）で抽象化済みのため、本 follow-up は **表示ノイズの除去のみ**を行う。並行調査（cleanup 依存 / 表示点 / データモデル）の結果、同名 local/remote 行の完全集約は SPEC-2009 cleanup を 7+ 箇所 BREAKING するため**採用しない**。

#### US-83b: launch 導線で remote/local を意識させない表示 (P1) — IMPLEMENTED

ユーザーとして、Branches タブと Launch Wizard では「feature-foo を開く」とだけ考えたい。`origin/` 接頭辞や local/remote の区別を都度意識したくない。一方で branch cleanup は破壊的操作なので local/remote の透明性を保ってほしい。

**Acceptance Scenarios:**

1. Given origin にのみ存在する feature-foo, when Branches タブを見る, then 行名は `feature-foo`（`origin/` 無し）で表示され、控えめな「remote」chip が付く。
2. Given ローカルにも存在する feature-foo, when Branches タブを見る, then 行名は `feature-foo` で表示され、remote chip は付かない（local twin があるため）。
3. Given Launch Wizard の「Open an existing branch」picker, when 候補を見る, then `feature-foo`（`origin/` 無し）で表示され、選択すると continue-on-branch で起動する。
4. Given branch cleanup, when local 行と origin 行を個別に選択する, then 従来どおり別々に選択でき、remote-tracking 削除 / 保護ブランチポリシー / 結果表示は不変（cleanup のデータプレーンは無改修）。

### 2026-06-24 Correction: entry point (a) target surface 是正（US-83 / FR-444 改訂）

> 調査是正: 初版 FR-444 (a) は branches-cleanup-surface.js（"Branches タブ"）の行アクションとして
> 実装したが、直接検証で現行 UI では到達不能（`presetSurface("branches")` → `"work"`、Add Window に
> 無し、command palette `open-branches` は "Open Work" へ redirect、Work surface は `branchesSurface`
> 未使用）と確定した。dead surface への実装を revert し、ユーザーが実際に見る Workspace attention
> board（workspace-kanban-surface.js）の toolbar 導線へ作り直した。

### 2026-06-24 Correction 2: entry point (a) を Workspace 一覧行に再修正（FR-444 再改訂）

> ユーザー視覚検証で「toolbar ボタン + picker modal ではなく Workspace 一覧に表示する方がよい」と裁定。
> toolbar アクション + picker modal を撤去し、eligible リモートブランチを Workspace attention board の
> 一覧内に「Start work on a branch」セクションの行として表示する方式へ再修正した。

#### FR-444 (a)（再改訂）

- 「既存リモートブランチから作業開始」は Workspace attention board の**一覧内に行として**表示する
  （toolbar アクション/modal は使わない）。eligible リモートブランチを bare 名 + Remote バッジ + ▶ で
  行描画し、▶ で既存 `open_launch_wizard { branch_name }` を送る（continue-on-branch、`work/*` 不生成）。
  候補取得は work-surface mount 時に `RequestRemoteStartWorkBranches`（FR-450）を送る。surface の
  mount/refresh はプロトコルイベントを発しない（既存の local-refresh 契約を維持し、fetch は app.js が担う）。

### 2026-06-26 Amendment: Workspace Clean Up eligibility (US-84) — PROPOSED

#### US-84: merged / no-changes Workspace cleanup is visible and safe

ユーザーとして、すでに merge 済み、または base との差分が実質ない `work/*` Workspace を cleanup 対象として明確に見たい。対象 Workspace が live agent / live process に使用されている場合も、ボタンが消えたように見えるのではなく、disabled Clean Up と理由で安全にブロックされてほしい。

**Acceptance Scenarios:**

1. Given `work/*` branch が canonical base に merge 済み, when Workspace list/detail を表示する, then backend-vetted cleanup candidate として `Clean Up` が enabled で表示される。
2. Given `work/*` branch が canonical base と tree diff なし, when Workspace list/detail を表示する, then `Clean Up` が enabled で表示され、reason は `no_changes` である。
3. Given cleanup 対象 branch/worktree に live agent または live process がある, when Workspace detail を表示する, then actual cleanup candidate は返さず disabled `Clean Up` と block reason を表示する。
4. Given merged / no-changes が混在する, when bulk cleanup を表示する, then enabled candidate のみ `Clean Up Ready (N)` に含め、blocked row は bulk 対象外にする。

### 2026-07-12 Amendment: Workspace system-managed projection and explicit operation targets (Phase W-21 / US-85) — PROPOSED

#### 背景と設計判断

SPEC-3273 の Issue/SPEC 入口統一に対するユーザー検証中、Workspace がユーザー操作対象なのか、自動実行を観測する投影なのかが曖昧であることが判明した。現行モデルは Workspace を canonical branch 単位で束ねる一方、Workspace detail header に Launch / Done / Discard / Clean Up を集約し、Work lifecycle と worktree cleanup を同一操作で扱う経路を残している。この状態では Workspace / Work / Session の3層モデルと操作対象が一致しない。

本 Amendment は Workspace を、canonical branch を軸に local / remote / event 履歴を束ねる環境横断かつシステム管理の投影と定義する。ユーザーは Workspace を閲覧・選択できるが、Workspace 自体を作成・改名・終了・削除しない。変更操作は Work、Session、branch、worktree のいずれかを明示的な対象とする。

remote-only branch は他環境で利用中の可能性があるため Workspace Overview から除外しない。local session が無いことを Paused / Closed の根拠にせず、Remote 状態と取得済み event のみを表示する。local worktree は Workspace identity ではなく、この環境における materialization とする。

本 Amendment は US-83 Out of Scope の「events.jsonl を持たない素のremote branchをlaunch前にWorkspace一覧へ列挙しない」という1項をsupersedeする。ただし一覧表示は読み取りprojectionであり、launch前にWork recordを永続化しないFR-381の契約は維持する。

#### ユビキタス言語

- **Workspace**: canonical branch を軸に、複数環境の Work 履歴と local / remote materialization を束ねるシステム管理の投影。

- **Workspace materialization**: 特定環境に存在する local branch / worktree。Workspace identity そのものではない。

- **Remote Workspace**: remote-tracking branch または取得済み event から認識され、この環境には local worktree が無い Workspace。

- **Work**: Workspace 上で行われる1回の launch。独立した lifecycle を持つ。

- **Session**: Work 内の agent-tool 会話単位。Resume の対象。

- **Operation target**: ユーザー操作が実際に変更する Work、Session、branch、worktree のいずれか。

#### US-85: Workspace を環境横断のシステム管理投影として安全に運用する (P0) — PROPOSED

ユーザーとして、自動実行・手動実行・別環境の作業場所を Workspace Overview で横断把握したい。一方で Workspace という抽象投影を直接変更せず、Done / Resume / Launch / Clean Up が実際に何を変更する操作かを明確にしたい。

**Acceptance Scenarios:**

1. Given Issue Monitor の自動実行, when agent launch が成功する, then branch/worktree から canonical Workspace が自動解決され、launch はその Workspace 配下の Work、agent conversation は Session として記録される。ユーザーによる Workspace 作成操作は要求されない。
2. Given origin にのみ存在する branch, when Workspace Overview を開く, then Remote Workspace として一覧に残り、local session 不在だけでは Paused / Closed と表示されない。
3. Given 別環境由来の Work event を持つ Remote Workspace, when detail を開く, then取得済みの目的・owner・Work履歴は表示されるが、存在しない local Session や local liveness は生成されない。
4. Given Workspace detail, when header を表示する, then Workspace 自体を作成・改名・終了・削除する操作は存在せず、header は投影状態の表示に限定される。
5. Given Workspace 配下に複数 Work がある, when 1 Work を Done / Discarded にする, then対象Workの履歴だけがterminalになり、他Work、branch、worktreeは変更されない。
6. Given gwt-execute の Work, when `build.complete` / `build.abort` / 未完了agent停止が発生する, then現在Workはそれぞれ Done / Discarded / Paused へ遷移する。
7. Given Paused Work, whenユーザーが手動Done / Discardを選ぶ, then Work履歴のみを更新する。live Workには手動closeを提供しない。
8. Given worktree cleanup, when実行する, then Work closeとは別操作として対象worktreeを明示し、既存のlive process・dirty・merge/no-changes safety gateを通過した場合だけ削除する。
9. Given Closed Workspaceと同じcanonical branchで新しいlaunchが始まる, when projectionを更新する, then別Workspaceを作らず新しいWorkを追加し、派生状態をRunningへ戻す。
10. Given Remote Workspaceをこの環境で開く, when branch launchを確定する, then remote branchをfetchしてlocal worktreeをmaterializeし、同じWorkspaceに新しいWorkを追加する。Remote状態ではDone / Discard / worktree cleanupを表示しない。

#### Out of Scope (US-85)

- Workspace / Work / Sessionの名称変更。

- remote branchや既存worktreeのrename・削除・migration。

- remote環境のlive processを新しい分散presence protocolで検出すること。

- Issue detailへのWorkspace Overview統合。横断Overviewは維持する。

#### 2026-07-15 Correction: build lifecycle resolves the assigned current Work

`workspace.create` / `workspace.ensure` は branch/worktree から canonical Work ID を生成するが、
`build.complete` / `build.abort` が legacy `work-session-<session-id>` だけを参照すると、正常な
branch-derived Work が terminal にならず Current Work に残る。本 correction は、Project State の
Agent assignment を current Work identity の正本として build lifecycle と整合させる。

#### 2026-07-15 Correction: terminal Work resists conflicting cross-worktree updates

実環境の `build.complete` は assigned Work を一度 Done にしたが、別 worktree の Session が
誤った Work ID と target execution container を組み合わせた explicit Active update を後から
書き込み、terminal Work を再活性化した。session attach conflict を検出して警告するだけでは、
status・title・summary・execution container の汚染と Current Work 復活を防げない。

### 2026-07-16〜2026-07-24 Archived continuation index

FR-526〜FR-571 / SC-375〜SC-409 are already-delivered compatibility, Recovery Center,
Session-bound Host mutation, Corrective Event, terminal delivery, and correlated self-close
contracts retained by their original Issue/PR evidence and by the current plan/tasks sections.
This restored section does not redefine or relax those shipped contracts.

### 2026-07-24〜2026-07-27 Phase W-24: Completed Work Continuation Generation (US-90)

#### Background and ubiquitous language

A durable Work can outlive one provider conversation, one gwt process, and one execution lifetime.
Conversation continuity and execution authority are therefore separate concerns.

- **Conversation Identity:** Provider-native conversation/thread identity. It may be resumed when valid.

- **Execution Generation:** One append-only execution lifetime under the linked Issue/SPEC owner.

- **Execution Binding:** The exact gwt Session, generation, Host capability generation, agent, branch,
  and worktree tuple authorized to mutate the Work.

- **Continue work:** One producing action that either focuses the live current owner or creates a
  successor generation, resuming the conversation when possible and using a redacted handoff fallback
  otherwise.

- **Projection-only fallback:** A bounded fallback used when durable Session metadata is absent. It uses
  only authenticated Work owner/container facts and the latest canonical non-Shell agent identity.

#### Acceptance scenarios

1. **AS-90.1〜AS-90.10 — Generation transaction:** Continue work on a settled Work creates at most
   one successor generation. A live current owner is focused; a provably stale owner is taken over;
   indeterminate liveness is a visible conflict. Resume failure falls back to one handoff conversation.
   Success is returned only after candidate Session readiness, Host mutation probe, predecessor fence,
   Work activation, ledger CAS, and old-binding rejection. Any precommit failure leaves no current
   generation, pane, capability, binding, or partial Work mutation.
2. **AS-90.11〜AS-90.16 — Durable Blocked and restart recovery:** An explicit fresh linked-owner launch
   may create a successor of an integrity-valid terminal Blocked predecessor without mutating it.
   Prepared/Activated/Aborted are recovered from durable authority after process restart; candidate
   cleanup is exact, retryable, and never deletes evidence while authority is unknown.
3. **AS-90.17〜AS-90.21 — Exact authority and bounded recovery:** PR and Host mutations require the exact
   durable Session/owner/repository/generation/binding/capability epoch. Genesis publication failure
   terminalizes by exact CAS and explicit retry reuses the proper successor. Startup enumeration is
   pending-only and bounded; settled high-cardinality history causes no writes. Foreign roots,
   same-id Sessions, and cleanup I/O failures remain zero-mutation and durably retryable.
4. **AS-90.22 — Missing durable Session still starts a bounded handoff conversation:** Given a
   non-discarded Work has no readable durable Session record but retains one unambiguous canonical
   execution container, linked owner, and latest non-Shell agent identity in the Work projection,
   Continue work starts exactly one redacted handoff candidate instead of failing with
   session_metadata_missing. Missing or conflicting owner, container, or agent identity remains a
   zero-mutation failure.
5. **AS-90.23 — Projection and Session authority stay canonical through activation:** Explicit
   Issue N / Spec N owner kinds must match the generation authority; bare legacy numeric owners are
   derived from canonical authority. Worktree path and branch conflicts are checked independently,
   local and origin/ aliases normalize to the same branch, and durable recovery accepts only the
   canonical Session file whose embedded id/project/worktree/branch/owner/agent match. Immediately
   before activation, the Work owner/container/branch/agent tuple is revalidated. A matching durable
   Prepared candidate remains recoverable even when no process-local pending map survives.
6. **AS-90.24 — Recovery cannot cross exact binding, repository, ref, or current-owner boundaries:**
   Given a continuation attempt is Prepared, Aborted, Activated, or being repaired after response loss,
   only the exact candidate Session binding and capability epoch may authorize cleanup. A same-public-id
   replacement Session is retained. Session discovery must authenticate the corresponding WorkAgentRef,
   prefer an exact Custom durable Session before projection fallback, reject Shell refs and foreign
   repository anchors, and collapse predecessor/candidate records only when they resolve to one exact
   execution authority. If another owner becomes current before activation or repair, the stale operation
   is rejected without rewriting the newer pointer, projection, or ledger.
7. **AS-90.25 — Continue work proves runner health and all recovery authority before mutation:**
   Before an Activated response-loss repair changes generation or Work state, the candidate Session
   must still carry the exact attempt binding and pre-activation capability epoch. Missing WorkAgentRef
   agent identity and a Session branch that differs from the canonical worktree branch are rejected
   with zero authority mutation. For a projection-only built-in Agent handoff, a direct installed runner
   that exists but fails its version probe is not dispatched; gwt selects the supported package-runner fallback, probes the package-runner executable itself without pre-executing or downloading the cold target package, preserves the canonical Agent arguments, and proceeds only when that runner
   is healthy. If no healthy runner exists, the Prepared attempt is durably aborted and the exact
   candidate is cleaned without an Active ghost. Browser acceptance requires the exact Continue work
   click to reach authenticated Agent Ready, not merely an HTTP-ready Host.

### 2026-07-26 Phase W-24 UI correction (US-91)

#### Acceptance scenarios

1. **AS-91.1〜AS-91.6 — Task-first Work detail:** Purpose/lifecycle and actions occupy separate rows;
   Continue work is the only producing primary action; Done and Discard remain distinct destructive
   controls; Diagnostics is collapsed and secondary; narrow layouts wrap without clipping; session
   inspection is labelled Inspect session; pending text is stable.
2. **AS-91.7〜AS-91.9 — Empty Session guidance:** When a Work has no inspectable Session history,
   retain Continue work and show exactly one Work-level explanation:
   No previous session to inspect. Continue work can start a new one. Do not show No session yet
   per agent or derive Continue visibility from Session history.

#### Scope boundary

SPEC #2359 remains the primary design owner. Bundled SPEC #3248 mirrors generation/capability
requirements. No branch/worktree/resource deletion, raw provider payload logging, permission weakening,
or parallel execution ledger is introduced.

### 2026-07-29 Addendum: Delivered Work Inspection and Pre-materialization Host Contract

#### Context and selected boundary

SPEC #3248 AS-216〜AS-221 defines the primary Execution lifecycle. This bundled Work/launch boundary ensures that a delivered owner does not materialize a new Work accidentally, that explicit follow-up retains the same owner without reopening GitHub, and that old Host/client combinations fail before any durable generation or projection mutation.

#### Scope boundary

SPEC #3248 remains the primary lifecycle owner. This addendum owns only AppRuntime launch intent, Host preflight placement, Work/Session materialization, exact provisional discard, and Inspection diagnostics. It does not weaken PR, verification, execution-binding, or tracked Work-event settlement for real producing work.

### 2026-07-29 Addendum: Resume as Producing Continuation

#### Supersession boundary

This addendum supersedes every earlier #2359 statement that treats a Resume action as an Inspection-only, conversation-only, or zero-authority operation. `Inspect session` remains the explicit non-producing action. Selecting Resume is explicit producing intent and must recover one writable continuation authority before the UI reports success.

#### Scope boundary

SPEC #3248 remains the execution-generation and capability authority owner. This amendment changes #2359 Resume semantics and outcome handling only; it adds no parallel ledger, local authority fallback, or implicit mutation to `Inspect session`.

### 2026-07-29 Addendum: Build Lifecycle Materialization Preflight and Orphan Abandonment

#### Context and selected boundary

Issue #3403 exposed an asymmetric lifecycle: `build.start` persists an active build record without proving that the managed Session has a materialized current Work, while `build.complete` and `build.abort` require Host-authorized Work terminalization. This can create an active record that the same agent cannot settle. The correction applies the new preflight only to managed Execution Sessions and preserves env-less legacy and standalone compatibility.

#### Ubiquitous language

- **Managed build lifecycle**: A build lifecycle invoked from a gwt-managed Session with durable runtime context and Host bridge authority.

- **Orphan build lifecycle**: An active build record whose owning Session cannot reach a current materialized Work terminalization path.

- **Proven zero-mutation rejection**: A Host or local outcome that proves Work terminalization did not start, including missing/unmaterialized target, rejected stale authority before mutation, or missing bridge configuration before any request was sent.

- **Unknown terminalization outcome**: A transport interruption or invalid response after a request may have reached the Host; recovery must fail closed.

#### Scope boundary

Issue #3403 is the primary execution owner for this correction. SPEC #2359 owns Work/build lifecycle semantics; SPEC #3248 supplies the blocking-gate acceptance bundle. This addendum does not add a parallel lifecycle store, weaken execution binding or Work terminalization, synthesize Work events, change UI, or require a new branch/worktree.

### 2026-08-01 Addendum: Launch Work Publication and Durable Session Recovery

#### Context and selected boundary

Issue #3412 exposed a lifecycle deadlock: a producing Session could become ready after launch-time
Workspace projection publication failed, while every later settlement path required that missing
projection. The correction makes initial Work publication a launch-readiness invariant and gives the
existing `workspace.ensure` recovery operation one exact durable-Session bootstrap path. It does not
transfer an existing Session between Works or create a second authority model.

#### Ubiquitous language

- **Launch publication**: the atomic repository-scoped current/WorkItems projection and exact
  worktree-scoped tracked Work-event materialization required before a producing Session may be
  reported ready.

- **Durable Session bootstrap**: reconstruction of only a missing current Agent/Work assignment from
  an exact canonical Session record and its authenticated execution identity.

- **Noncanonical attachment**: any current or Work projection that already associates the Session
  with a Work other than the canonical owner/branch/worktree-derived Work.

- **Typed ensure-required rejection**: an authenticated Host-bridge `workspace.update` response
  whose HTTP status is 409, whose `code` is `workspace_ensure_required`, and whose `reason` is
  exactly `workspace_ensure_required`. This is a known pre-mutation compatibility outcome, not a
  generic transport or version-mismatch failure.

#### Scope boundary

Issue #3412 is the primary execution owner. SPEC #2359 owns Workspace/Work/Session lifecycle
semantics, and SPEC #3248 continues to own generation settlement. This addendum changes no GUI,
creates no new branch/worktree, transfers no existing Work ownership, weakens no terminal or PR gate,
and adds no relaunch-based recovery. It permits no generic local authority fallback: the only local
compatibility continuation is AS-90.43's exact, current-binding, pre-mutation typed rejection path.

### 2026-08-02 Addendum: Rolling Host Work Terminalization Reconciliation

#### Context and selected boundary

Issue #3412 delivery exposed one rolling-version gap after canonical split-root recovery: a new client can
materialize and settle the repo-global canonical Work while the already-running old Host still resolves
WorkItems from the linked-worktree legacy scope. The old Host therefore returns a schema-valid no-write
terminal outcome for stale state and prevents `build.complete` or `build.abort` from closing. The
correction reuses the exact durable Session, current generation binding, and canonical Work authority;
it does not rewrite the stale legacy terminal or treat transport uncertainty as authority.

#### Scope boundary

Issue #3412 remains the execution owner. This addendum adds no generic local fallback and no second
terminal authority: only a pre-snapshotted exact canonical Work plus a schema-valid Host no-write
outcome can enter the one-shot continuation. The old legacy terminal is retained as audit history.
There is no GUI surface and no relaunch-based recovery.

### 2026-08-02 Addendum: Legacy Agent Identity Canonicalization

#### Scope boundary

This migration changes no GUI and does not relax normal mutation authority. It applies only within the
already-authorized `workspace.ensure` transaction for the exact durable Session and unique Work. New
producers continue to write canonical command identities, and legacy source records remain audit input
rather than a second authority.

### 2026-08-03 Addendum W-31: Workspace Operation-Local Governance Outcomes and Exact Unbound Recovery

#### Context

The current Issue #3415 Session was created before PR #3424 and PR #3419 reached develop. Its durable Session is Normal but has neither `linked_issue_number` nor `execution_binding`, while the trusted Issue #3415 ECR/generation ledger is valid and Active under a predecessor writer. Existing diagnosis advertised `execution.continue` and `workspace.ensure`, yet continue required a linked owner and ensure required an execution binding. Repair correctly refused because the authority is not corrupt. A later legal takeover also caused a valid historical rebound audit to fail when historical proof was revalidated with a live-authority descendant rule.

#### Scope boundary

SPEC #3393 P6 is the primary execution owner; SPEC #3248 owns the governance kernel and Stop/intent contract. W-31 changes no GUI and creates no central recovery registry or new universal state machine. It does not reinterpret a healthy but foreign/partial binding as unbound, quarantine healthy authority, or permit an old audit to authorize current mutation.

### 2026-08-05 Addendum W-32: Defunct Active Continuation and Capability-Epoch Safety

#### Context

Issue #3426 reproduces a fresh or Issue Monitor launch that targets an owner whose integrity-valid
current generation remains Active after its producing Host Session has become durably unreachable.
The existing launch path reports that a generation already exists forever. An attempted correction
settled the generation directly inside the launch capability installer, which conflicts with FR-607:
launch and startup surfaces must consume the shared continuation coordinator rather than create,
repair, settle, or promote writable authority themselves. Independent review also found that stale
PTY status events and partially persisted capability-epoch evidence could misclassify a newer writer
or leave a pre-issuance claim permanently indeterminate.

#### Scope boundary

Issue #3426 is the Primary Execution Owner. SPEC #2359 is bundled-required because it owns the
continuation and launch contract; SPEC #3248 is reference-only for existing generation governance.
This addendum adds no second recovery state machine, no generic local fallback, no owner-kind repair,
no branch/worktree mutation, and no direct launch authority exception. It reuses the current
generation ledger, continuation attempt, Session binding, capability issuer, and launch-recovery
receipt.

### 2026-08-07 Current Baseline（normative）

- #2359 is the canonical owner for internal durable **Work / Session / projection / continuation authority**。It does not own user-facing Issue/Execution vocabulary（#3214）、governance policy（#3393）、or Execution evidence gates（#3248）。

- Early Work=branch / single-agent assumptions and Inspection-only Resume are superseded by later multi-session/generation and producing-continuation amendments。Do not infer current behavior from the oldest US/FR blocks。

- User-facing Workspace→Work/Execution naming and surface redesign belong to #3214 Phase 16; internal `workspace.*` compatibility operations and durable ledgers may remain。

- W-31 governance tasks T-927..929 are mirror/completed through #3393 P6-A / PR #3449。W-29 T-923 follows closed Issue #3412 and is reconciliation history。

- Current direct backlog is W-27 T-911/T-912（Issue #3403）and W-32 T-930+（Issue #3426）。Older W-18/W-19/W-21 mega-scope must be revalidated against current code and extracted to narrow child owners before execution。

### 2026-08-12 Addendum W-33: Conflict-Free Tracked Work Event Shards

#### Context

Issue #3522 proves that the tracked Work event monolith can be clean under a local Git three-way
merge while GitHub still reports the pull request as conflicting. The current design therefore
depends on a server-side interpretation of `merge=union` that the repository cannot enforce. The
tracked, cross-machine delivery contract remains required: moving events to machine-local state
would lose remote Work reconstruction, while a status check cannot override GitHub's conflict
state. The storage conflict surface must be removed without deleting or rewriting existing history.

#### Scope boundary

Issue #3522 is the Primary Execution Owner and SPEC #2359 owns the durable Work event contract.
SPEC #3200 is reference-only for the existing auto-merge gate and SPEC #1935 is related through
generated coordination guidance. W-33 does not untrack event history, add a mutable manifest,
weaken true conflict detection, introduce a privileged merge bot, migrate or reserialize legacy
bytes, change user-facing UI, or create a second Work projection authority.

### 2026-08-13 Addendum W-34: Manual Launch Generation Handoff

#### Context and ubiquitous language

Issue #3547 proves that manual `Launch Agent` uses two incompatible liveness decisions. The GUI
correctly excludes a Stopped/Error pane from its live-window deduplication, but the later capability
installer rejects the same owner solely because its durable execution generation is still Active.
The holder Session status is included only in the error message. A user therefore receives a new
error pane instead of a successor launch even when the old producer is durably terminal. Conversely,
a local live holder is focused without presenting the explicit choice required for a manual takeover.

- **Manual launch preflight**: a side-effect-free classification performed before pane materialization.

- **Exact terminal holder**: the current owner, generation, binding, producing Session, capability
  epoch, and runtime evidence all match and the shared coordinator can prove that producer defunct.
  A Stopped/Error display value alone is not proof.

- **Live-holder choice**: a Launch Wizard state bound to the exact holder snapshot that offers
  `Stop and start successor`, `Move existing pane` when that pane is locally addressable, and `Cancel`.

- **Force successor**: the product intent behind `Stop and start successor`: stop the exact local
  holder, persist and revalidate exact terminal proof, then prepare one successor. It never leaves
  the former process running and cannot apply to remote, changed, malformed, or unknown state.

#### Edge cases

- A stopped or error pane can be retained for diagnosis while its generation is handed to a new
  Session; late events from that pane cannot revoke or stop the successor.

- A local pane may disappear between preflight and `Move existing pane`; the action returns to a
  fresh classification rather than launching or focusing an unrelated pane.

- A holder that is not locally addressable omits or disables both destructive and Move actions; the
  dialog remains fail-closed with Cancel and a diagnostic.

- Replaying the same terminal or forced operation returns the same successor and never creates a
  second generation, token, pane, or Work projection.

- Existing generation conflict text remains the downstream safety net for non-manual or unsupported
  states and must not be parsed as control flow.

#### Scope boundary and ownership

Issue #3547 is the Primary Execution Owner for W-34. SPEC #2359 is bundled-required as the canonical
continuation/launch owner. Issue #3426 and W-32 are reference-only prior work for defunct recovery;
W-34 restates every coordinator obligation required by this manual surface. SPEC #2014 is
bundled-required for Launch Wizard behavior. SPEC #3340, SPEC #3393, SPEC #3248, and SPEC #1921 are
reference-only for runtime vocabulary, startup/governance/evidence, and same-Session relaunch
boundaries. Issue #3548 exclusively owns Issue Monitor session selection and retry/failover policy.
This addendum adds no branch/worktree mutation, no generic force flag, no string-parsed recovery, and
no direct authority mutation in launch or frontend code.

### 2026-08-13 Correction W-33b: Bucketed and Fixed-Spawn Work Event Shards

#### Context

Issue #3560 is the fresh execution owner for #3522 and uncovered two incomplete assumptions in the
first W-33 delivery candidate. The candidate stored every immutable event directly below
'.gwt/work/events/', which recreates an unbounded flat-directory scan, and enumerated fetched-ref
trees with one 'git ls-tree' process per unique commit. Both violate Issue #3560's mandatory
sharding and fixed process-budget requirements and amplify the worktree scan risk tracked by #3553.
The three unresolved PR #3546 review findings and its Python runner regression are bundled into this
correction because the original W-33 slice is not independently deliverable without them.

#### Scope boundary

Issue #3560 is the Primary Execution Owner. Issue #3522 and PR #3546 are reference-only predecessor
delivery attempts. SPEC #2359 remains the durable Work contract; #3553 is reference-only for the
scan-performance risk. W-33b does not change the Work event schema, user-facing UI, projection
authority, close-event locality, or true conflict semantics.

### 2026-08-15 Update: Issue Related Work Resume request identity and recoverable feedback (Phase W-35 / US-94)

Issue / Knowledge ウィンドウの Related Work から送る Resume は、既存の `resume_workspace_agent`
producer と同じ operation identity、pending、typed outcome 契約に従う必要がある。現在はこの
producer だけが operation identity を送らず、linked Session の continuation validation で必ず
拒否される。picker 外から返る失敗は可視化も再描画もされず、timeout 後も表示が固着する。
さらに identity validation failure を replay cache に保存すると、canonical operation identity と不正な Work identity の組み合わせが、既存の正常な replay binding と waiter を上書き・消費できる。なお missing operation identity は cache lookup より前の validation で毎回拒否されるため、empty key lookup 自体が後続 conflict を起こすわけではない。

#### US-94: Issue Related Work Resume は起動または可視な回復へ収束する (P0) — PROPOSED

ユーザーとして、Issue の Related Work から Resume を押したとき、対象 Session が一度だけ
再開されるか、失敗理由が見えて同じ操作を再試行できる状態へ必ず戻ってほしい。

**Acceptance Scenarios:**

1. Given Issue Related Work に resumable Session がある, when Resume を一度押す, then
   non-empty unique operation identity が pending registration と backend payload の両方に使われ、
   対象 linked Session の continuation が開始される。
2. Given backend が Resume failure を返す, when Issue window の picker が閉じている, then
   pending は解消され、Related Work が再描画され、失敗理由をユーザー可視 feedback で確認できる。
3. Given backend outcome が timeout まで届かない, when launch pending が期限切れになる, then
   Knowledge / Issue surface が再描画され、ボタンは再試行可能な Resume 表示へ戻る。
4. Given operation identity または Work identity が malformed な要求が届く, when backend が
   invalid request を返す, then replay cache と waiter は変更されず、同じ canonical operation
   identity に既存の正常な binding があればその binding と replay outcome が保持される。
5. Given valid operation identity の同一要求が再送される, when backend outcome が既にある,
   then 既存の exactly-once replay semantics は維持される。

### 2026-08-21 Addendum W-36: Primary-Agent Work Terminal Authority and In-Place Recovery

#### Context and selected boundary

Issue #3725 reproduced the same failure in Issue #3716 and Issue #3712. A delegated Codex helper inherited the primary process `GWT_SESSION_ID`, working directory, and Host bearer, but did not own the durable provider conversation. Its final coordination update used `workspace.update` with Done status, and the Host accepted it as the primary Session. The canonical Work became terminal while the primary agent and its Active Execution generation continued running; `workspace.ensure` and `workspace.update` then failed permanently.

The selected correction keeps same-Session helpers able to publish nonterminal progress, but requires provider-root evidence for agent-reachable Work terminal operations. It records non-secret terminal provenance, returns a typed terminal diagnosis, and adds an explicit same-generation `workspace.reopen` that emits the existing canonical Resume transition. `workspace.ensure` remains a fail-closed materialization operation and never reopens a terminal Work implicitly.

#### Ubiquitous language

- **Primary agent actor**: the provider-native root conversation bound to the durable gwt Session. A shared `GWT_SESSION_ID` or Host bearer alone is not primary-actor evidence.

- **Delegated helper**: an internal subagent or child process that may inherit the primary gwt Session but lacks or differs from the durable provider-root identity.

- **Terminal authority**: the operation-local authority required before an agent-reachable Done or Discard event may be emitted.

- **Terminal provenance**: non-secret canonical metadata identifying the terminal event, its source operation, authority class, execution generation, and timestamp. Raw provider conversation identifiers are not canonical Work provenance.

- **Work reopen**: an explicit recovery of the exact same Session Work from Done to Active through a Resume event while its Execution generation is still Active.

#### User story US-95: A delegated helper cannot finish the primary Work

As a user running a primary agent with delegated helpers, I want helpers to report progress without being able to finish the primary canonical Work, so that one helper exit cannot permanently disable the parent lifecycle.

#### Scope boundary

Issue #3725 is the Primary Execution Owner and SPEC #2359 is the bundled canonical Work contract. SPEC #3248 FR-027 is a reference-only delegation responsibility contract. This phase does not change UI close behavior, generic launch/continuation authority, or automatic trusted lifecycle events such as PR-merge and branch-cleanup reconciliation, except that their provenance remains distinguishable from agent-reachable terminal operations.

### 2026-08-24 Addendum W-37: Startup Defunct Active Generation Reaper

#### Context and selected boundary

Issue #3473 の PM 裁定 B は、fresh launch 時の単一 owner 回収ではなく、起動時に全 canonical owner ledger を一括走査する safety restoration を選択した。PR #3704 後も #3604 / #3698 / #3697 が `an execution generation already exists` で再開不能であり、実測 125 Active owner のうち live holder は 3 件だけだった。provider 相関は holder liveness の根拠にならず、`NotFound` と他 I/O error を区別しない回収は live authority を破壊する。

W-37 は W-32 を再開・上書きしない。W-32 は manual/fresh launch coordinator の historical contract、W-37 は startup の repository-wide batch settlement contract とする。SPEC #3590 の将来 multi-Active 化は別 follow-up であり、本 slice と同時実装しない。

#### Ubiquitous language

- **Startup batch reaper**: repository trusted root ごとの canonical owner ledger を一度だけ列挙し、exact stale evidence を再検証して複数 owner を同一 startup で回収する coordinator consumer。

- **Protected startup holder**: exact startup restore/admission が実際に選択し、同一 generation の再開を試みる holder Session。reaper はこの holder を settlement しない。

- **Exact stale evidence**: holder Session の欠落、durable terminal status、または exact runtime identity / incarnation / process start time により証明された absent・terminal・defunct。provider 一致や age だけは evidence ではない。

- **Unknown evidence**: malformed/unreadable data、`NotFound` 以外の I/O error、foreign/ambiguous runtime、identity 不一致、競合中の状態。Unknown は stale として扱わない。

#### User story US-96: Restart recovers every provably defunct Active owner without harming live work

ユーザーとして、異常終了で大量の Active generation が残っても、gwt を一度起動すれば live work と正当な startup restore を維持したまま、証明可能な defunct owner が全て次回起動可能な状態へ回復してほしい。

#### Scope boundary and ownership

Issue #3473 is the Primary Execution Owner. SPEC #2359 W-37 is bundled-required. SPEC #3393 contributes only startup restore protection/order; SPEC #3590 receives artifact-only supersession and remains a dependent follow-up for multi-Active production. Issue #3712 is a separately deliverable PM manual recovery fallback. SPEC #1921, Issue #3426/W-32, Issue #3472/PR #3704, Issue #3730, SPEC #3248, and affected stranded Issues are reference-only evidence. No claim cleanup, Monitor policy redesign, generic force flag, provider correlation, UI change, or multi-Active implementation is included.

### Issue #3745 Addendum — RuntimeHook Projection Responsiveness

RuntimeHook may commit bounded in-memory window state on tao, but it must not synchronously read or parse full WorkItems, deep-clone the WorkItems projection, wait on an unbounded project lock, build the full Work view, or serialize a repository-scale payload.

Heavy projection work runs as background prepare against an immutable or cache-backed snapshot and returns its project and request generation. Commit occurs only when the active window, project, and generation still match; stale completion is discarded.

A cache hit must not clone the repository-scale WorkItems graph. Failure or not-ready retains the last known-good projection and is distinct from an authoritative empty result. Durable Work ordering, writer transaction semantics, and final projection meaning remain unchanged.

RuntimeHook profiling exposes only exact content-free fields for source event, composed state, cache hit, lock wait, parse, clone, projection, and dispatch durations.

### 2026-08-25 Addendum W-38: Portable Tracked Worktree References

#### Context and selected boundary

Issue #3670 demonstrated that newly tracked immutable Work event shards persist
`execution_container.worktree_path` as a host absolute path. The value exposes developer usernames
and directory layouts in a public repository and cannot identify the same checkout after clone or on
another operating system. The legacy monolith and historical shards are immutable compatibility
inputs, so this correction changes only new tracked serialization and source-aware reading.

Three boundaries were compared. Normalizing every event constructor leaves bypass writers and
recovery paths; replacing the path with a hash hides the text but cannot recover a usable local
worktree after clone; normalizing one cloned event at the tracked shard writer and resolving it from
the source worktree covers every producer without changing machine-local projection state. W-38
selects the third boundary because it is the smallest route-complete and reversible design.

Issue #3670 is the Primary Execution Owner for the path format. Issue #3744 AC-5/AC-6 consume this
contract as reference-only acceptance; #3744 retains ownership of pane teardown lease and durable
failure-marker work. Issue #3697 PR metadata is outside W-38.

#### Ubiquitous language

- **Portable tracked worktree reference**: the repository-relative `worktree_path` serialized into a
  new tracked Work event. The exact owning worktree root is represented as `.`.

- **Source worktree context**: the local worktree root or fetched-ref branch attached by the event
  source reader. It is used transiently to resolve a portable reference and is not copied into
  tracked bytes.

- **Historical absolute reference**: an absolute `worktree_path` already present in the legacy
  monolith or an immutable shard. It remains readable and byte-identical but is never produced by the
  new writer.

#### User story US-97: Public Work history does not disclose developer paths

As a developer contributing tracked Work history, I want new event shards to contain only portable
repository identity, so that public review does not reveal my account name or local filesystem and a
different clone can still resolve the event to its own source worktree.

#### Scope boundary

W-38 adds no Work event schema field, no historical rewrite or repository-history cleanup, no UI or
protocol surface, no branch/worktree lifecycle mutation, and no PR metadata repair. Existing leaked
history remains immutable; any repository-history rewrite requires separate explicit ownership.

### 2026-08-27 Addendum W-39: GC-Resilient Generation Publication Recovery

#### Context and selected boundary

Issue #3759 reproduced a fresh linked-owner launch failure before PTY creation: an integrity-valid repository/owner-scoped generation ledger survived while the worktree-scoped trusted projection and generation pointer were absent. The production evidence is not only the documented ledger-first crash window. The seven-day trusted-store GC removed the orphaned worktree directory for Issue #3601 on 2026-08-24, retained the repository-scoped owner ledger, and the Issue Monitor recreated the same worktree path on 2026-08-26. The recreated path has the same worktree binding hash, but fresh launch performs a strict pointer-backed read before the existing publication repair path and burns retry budget.

Three boundaries were compared. Making strict readers mutate would weaken every verification and mutation gate; deleting the owner ledger during GC would discard append-only audit and requires unsafe cross-worktree reachability proof; an explicit launch preflight repair can re-publish only the exact current ledger projection under the existing activation lease/CAS rules. W-39 selects the third boundary because it is the smallest fail-closed correction and preserves both GC retention and owner history.

#### User story US-98: Recreated worktrees recover durable generation authority before launch

As a user relaunching an Issue after its old worktree was removed and later recreated, I want gwt to reconstruct the missing worktree publication from the durable owner ledger so that the agent reaches PTY without consuming all Issue Monitor retries.

#### Scope boundary and ownership

Issue #3759 is the Primary Execution Owner and SPEC #2359 W-39 is bundled-required. SPEC #3248 contributes retention and fail-closed reference constraints; W-37 contributes startup stale-holder routing but is not reopened. This slice changes no frontend protocol, visual design, GC deletion policy, owner-ledger retention policy, generic repair command, or multi-Active behavior.

### Issue #3777 Successor Execution Owner (2026-08-29)

Issue #3777 is the current primary execution owner for the RuntimeHook / Active Work projection responsiveness addendum previously introduced by Issue #3745. Issue #3745 remains historical evidence; #3777 owns background preparation, generation-checked commit, last-good preservation, content-free timing evidence, and responsive GUI verification.

### 2026-09-01 Addendum W-40: AI-Generated Per-Agent Names

#### Context and selected boundary

Issue #3824 requires each non-PM Agent to receive a short memorable identity independent of Issue number, branch, pane id, and provider. The user clarified that names must not come from a static vocabulary: the AI must generate a fresh candidate for each Agent.

Three generation boundaries were compared. A built-in vocabulary violates the requested AI generation; a new gwt-owned LLM client would duplicate provider/model/credential routing and add a second launch dependency; the already launched Agent can generate its own candidate through the existing managed guidance and hook context, while gwt retains only validation, collision resolution, authorization, persistence, and projection. W-40 selects Agent self-naming as the smallest provider-neutral design.

#### Ubiquitous language

- **AI name candidate**: a short one-word English proper name generated by the launched Agent itself before its first user response.

- **Assigned Agent name**: the normalized candidate after gwt atomically resolves collisions; it is stable for the visible Agent lifetime.

- **Self-naming operation**: the authenticated pane.name JSON operation, implicitly scoped to the calling Session's own live window.

- **Name-first title**: the assigned Agent name followed by the current work purpose when a purpose exists.

#### User story US-99: Recognize each Agent by an AI-generated stable name

As a user coordinating multiple Agents, I want every Agent to invent a short stable name and show it everywhere I inspect or discuss that Agent, so that identities stay memorable without encoding task or infrastructure details.

#### Scope boundary and ownership

Issue #3824 is the Primary Execution Owner and SPEC #2359 W-40 is the canonical bundled design owner. SPEC #3431 FR-149 is reference-only and already defines PM report identity through window title. Issue #3823 owns the PM's separate fixed name. W-40 adds no user-editable rename, static name catalog, random generator, direct LLM API client, provider/model selection, localization, branch/worktree identity change, report transport change, or historical data rewrite.

### Issue #3697: Work event PR metadata の伝播

ユーザーとして、PR 作成・更新後の Work event から PR number / URL / state を辿れること。既存 projection の同一 branch/worktree の metadata を producer に伝播し、異なる Agent/container の metadata は混入させない。後続イベントは同一 container の metadata を投影へ更新する。

受け入れ: PR 作成後および metadata 同期後の Work update event に PR 3項目が入る。PR 未作成時と別 container は未設定のまま。回帰テストがこれらを固定する。Issue AC-2/3 は AC-1 を実現できない場合の代替であり、本修正では適用外。

#### Issue #3697 producer timing clarification

PR metadata must be recorded by the producer at PR creation, without depending on writes after Work completion. Select the unique Work/container matching both branch and canonical worktree; preserve existing Session authorization for cross-current writes. Terminal Work reopening, metadata backfill and changing historical immutable events are out of scope (PM decision 47324437, 2026-09-09 UTC).

#### Issue #3697 AC-7: Linked Work の PR リンク

コメント5580299936のAC-5/6/7を含めて評価する。構造化metadataがあるWorkは詳細のLinked WorkにPR番号のリンクと状態を表示する。PR URLが無い旧データは従来のテキスト表示を保ち、過去immutable shardは改変しない。既存の共通PR rendererを再利用し、リンクURLの回帰テストで保証する。

### Issue #3441: Canonical Work owner and builtin alias follow-up

The pre-implementation audit on 2026-09-12 found that canonical SPEC-N launch publication and the one-way SPEC #N repair already exist. Retain those implementations. The remaining scope is one shared owner-label producer, missing acceptance regression evidence, and the builtin-resolvable Custom identity cases explicitly requested in Issue #3441 comments.

Acceptance: new Issue/SPEC Work owner producers use the same canonical formatter. workspace.ensure accepts only same-number canonical legacy Issue #N or SPEC #N to SPEC-N upgrades; reverse direction, different numbers, leading/trailing whitespace and padded numbers remain rejected. Recovery of SPEC #N must be covered through subsequent update/build authority checks. Existing Issue #N repair remains covered.

For Agent identity, a legacy durable Custom value that resolves to a registered builtin may match that builtin's canonical command or accepted display alias inside workspace.ensure. True custom identities retain exact case-sensitive matching. New Launch Wizard agent keys resolve builtin aliases before LaunchConfig and Session creation so producer identities agree. Existing durable Session types, execution receipts, CAS identities and downstream strict authority comparisons are retained; this follow-up does not perform a bulk Session migration. A durable Custom("codex") with stored "Codex" is the required positive regression.

Out of scope: owner-null/backfill proposals, reassignment across different owner numbers, GUI presentation changes, bulk durable Session migration, and generic case-insensitive authority comparison. SPEC-1974 versus stored 3265 is a different-number conflict, not a spelling migration.

### 2026-09-12 Issue #4278: Host adoption binding synchronization

#### 要件と受け入れ

- AC-4278-1: adopt の durable binding と Host capability の同期更新が検証される。

- AC-4278-2: 409 応答が不一致の識別子名を示す。

- AC-4278-3: adopt 済み Session が terminal Work 更新を完了できる。

- AC-4278-4: 乖離は明示診断され、失効した権限が復活しない。

#### 境界と検証

Primary implementation owner は Issue #4278。Monitor の claim/delivery/window 判定は #3732 の範囲で変更しない。GUI / user verification / terminal receipt の gate は変更しない。既存 adopt テスト、Host bridge 統合テスト、binding authority 拒否テスト、Rust fmt / clippy と変更 surface の derived verification で検証する。

Verification evidence: Draft PR #4291, commit 8e7f38f6595efb083bb6131e3470ff14a93b7dc5. Scoped adoption/Host authority/diagnostic regressions: 23 PASS; strict workspace Clippy PASS. Coverage >=90% remains unverified, so delivery task T-4278-4 is still open and the PR remains Draft.

### Issue #4234: Bound duplicate Work-event intake allocations

The remaining RSS investigation reproduces without panes: on macOS, 532 worktrees expose approximately 1.1 GB of raw event-source copies. Intake must preserve accepted event order, source execution-container provenance and per-source accounting while retaining decoded identical lines and identical contextual events only once. No persisted history may be deleted or truncated. Different payloads or inferred containers must remain distinct until the existing deterministic fold resolves them. Acceptance: repeated identical source content has bounded decoded/collected object counts; existing conflict, terminal and provenance tests remain passing; measure GUI RSS under fixed pane/Issue counts for one hour. Owner: #4234.

#### Issue #3697 approved delivery metadata correction (2026-09-19)

PM approved minimal approach B (delivery 19ecc571-93d0-40d0-be66-46ca147cdf9b). After GitHub success, record structured PR number/URL/state inside the existing PR mutation lease. Under the Work lock, require matching owner, Session reference and unique canonical branch/path. Preserve generic cross-Work guards, shared current projection, terminal status and immutable historical shards; introduce no external operation. Reject mismatched/ambiguous targets visibly instead of silently accepting a lost write. Ready must not attach a different PR to the current Work.

- AC-3697-8: A successful current-Work PR create/ready records metadata even when the shared current Session assignment is absent and Work finalization precedes delivery, with valid current execution authority.

- AC-3697-9: A foreign PR, owner, Session or ambiguous container cannot be attached to the current Work; rejection is visible, existing state and historical shards remain unchanged.

Issue #3697 delivery evidence: Ready PR #4506, canonical verify vrr-6234c3219a044717999124f62447aff7 PASS, actual newly emitted PR event 929c97aa-b0a7-4da0-b222-5e559d85dc90 contains number/url/OPEN for the exact owner Work and Session; all 2966 pre-existing shards unchanged.

### Issue #4606: discarded Work と PR metadata の一意性

Direct owner: #4606 (IMPLEMENTATION-GAP)。過去の discarded Work が同一 branch/worktree を保持していても、正当な生存 Work への PR delivery metadata 記録を妨げない。

- AC-4606-1: discarded 同一 container が複数あっても生存1行への記録に成功し、discarded 行を変更しない。

- AC-4606-2: 生存2行以上は ambiguous として拒否し、owner/Session 不一致も引き続き拒否する。

- AC-4606-3: 修正前RED・修正後GREENと共有呼出経路を記録する。

Scope: persistence.rs の専用 writer と persistence_tests.rs の既存回帰テスト。共有 writer を利用する execution binding 付き pr.create/edit/ready に同時適用する。Out of scope: 不変履歴・works.json の手編集、discarded 生成原因、別契約の legacy reconciliation/backfill、UI。検証: PR metadata 回帰テスト、関連 persistence suite、fmt、strict clippy、canonical verification と90% coverage gate。

### Issue #4612: Older Host materialization probe compatibility

Direct owner #4612, IMPLEMENTATION-GAP. Preserve FR-610/611's side-effect-free Work proof. A bare HTTP 404 is evidence of an unavailable operation, never evidence of materialized Work. On 404 only, a Host-runtime client may validate the exact durable Session and current execution binding, then run the existing bound materialization probe locally against that validated project root. Require no Docker binding; Docker and unverifiable authority remain refused. All other HTTP failures, transport failures and invalid receipts retain refusal. No workspace update, ensure, terminalization, or synthesized Work event is performed by this preflight.

- AC-4612-1: An older Host returning 404 permits build.start only when the exact existing Host Work and current owner/binding pass the same read-only materialization checks.

- AC-4612-2: Missing/terminal Work, stale authority, and Docker cannot create an orphan build through the compatibility path; Work and authority bytes remain unchanged.

- AC-4612-3: The build lifecycle record retains the 404 compatibility reason and verified Work id across phase/finalization; command output also identifies that the Host probe was not used.

- AC-4612-4: Regression tests cover 404 success and unsafe-state refusal, and preserve 5xx/authentication/transport refusal.

- AC-4612-5: Document new Host operation compatibility policy once at the bridge boundary: distinguish explicit absence from failures, preserve operation invariants, and never silently bypass an authority check.

Scope: daemon_runtime.rs, cli/build.rs, gwt-core skill_state.rs and cli/skill_state_runtime.rs; existing SkillState constructors get only the additive optional evidence default. No UI, Host upgrade, terminalization fallback, or generic operation negotiation. Verify existing build/probe tests, RED/GREEN acceptance regressions, fmt/clippy, coverage, canonical non-UI verification.

### Issue #4607: Preserve workspace target refusal causes

Direct owner #4607, IMPLEMENTATION-GAP. classify_target_error must retain the lower-level GwtError message in all branches, preserving existing codes and precedence.

- AC-4607-1: Two different workspace.ensure causes remain distinguishable with WorkspaceEnsureRequired unchanged.

- AC-4607-2: relaunch/ledger/provenance fallback retain original causes and codes.

- AC-4607-3: PR documents why string classification remains: shared GwtError::Other producers do not carry typed recovery categories. Verify RED/GREEN and related tests.

Scope: classifier and tests in crates/gwt/src/agent_project_state.rs. Exclude shared producer type migration, underlying refusal fixes, workspace.ensure behavior and GUI.

Issue #4612 implementation evidence: managed build start regressions PASS (404 exact Host success; missing/terminal/stale/Docker/500/401 refusal), idempotent restart/phase/finalize audit retention PASS, real installed Host 404 followed by checkout build.start success. Workspace tests: 9783 passed, 0 failed, 11 ignored. Coverage report recovered one truncated profile using llvm-cov report --failure-mode all; 92.21% for gwt-core/gwt and 91.58% for domain crates. Strict all-target/all-feature clippy and fmt PASS. Ready PR/fresh canonical evidence pending.

### Issue #4610: Reachable identity gate recovery

Direct owner #4610, IMPLEMENTATION-GAP. The identity gate must accept the canonical workspace.ensure form with nonempty purpose and optional current_focus; workspace.update retains both fields. A standalone execution.blocked declaration must be reachable without identity. Completion, ordinary implementation and verification remain gated. Refusal guidance must lead to workspace.ensure rather than cycling through workspace.update; any authority refusal is diagnosed through execution.status.

- AC-4610-1: purpose-only workspace.ensure clears the hook exemption, with a regression test.

- AC-4610-2: execution.blocked clears the gate, with operation inventory and regression coverage; completion stays gated.

- AC-4610-3: refusal guidance names a reachable ensure command, with no update/ensure cycle; existing ordinary-write/verification denial tests pass.

Scope: crates/gwt/src/cli/hook/workflow_policy.rs and its embedded tests. No UI, Host authority behavior, launch-stall detection (#4608), or lower-level error classification (#4607).

### Issue #8509: Identity gate from PowerShell and `gwtd.exe`

Issue #4610 の続き。Windows の Codex は PowerShell で動き、heredoc を書けない。ゲートは、次の 2 つの形も gwt の命令への 1 つの envelope として読む。

- 文字列をそのまま渡す形: `'{…}' | gwtd`
- 複数行の文字列を渡す形: `@'`、改行、JSON、改行、`'@ | & 'C:\…\gwtd.exe'`

命令は、名前（`gwtd`・`gwtctl`、`.exe` つきも同じ）、引用符で囲んだ絶対パス、`& $env:GWT_BIN_PATH` のどれかで書く。前に置ける行は `$OutputEncoding = [System.Text.UTF8Encoding]::new($false)` だけである（Windows PowerShell は、これが無いと ASCII 以外の文字を `?` にして渡す）。

この形のほかに何かある命令（別の命令、引数、書き出し、変数の展開）は読まない。どのシェルが動かすかはフックに分からないので、bash で動かしても文字列のままになる形だけを読む。複数行の形の中の `'` は `\u0027` と書く。

- AC-8509-1: 上の形の workspace.ensure、execution.blocked、kind:"blocked" の board.post、読むだけの操作が、identity の無いうちも通る。execution.complete と、ほかの kind の board.post は断る。

- AC-8509-2: `gwtd.exe` と `gwtctl.exe` を、拡張子の無い名前と同じに扱う。

- AC-8509-3: 命令の後ろや前に別の命令、書き出し、引数がある形と、PowerShell が引用符として読む印（U+2018〜U+201B）で文字列が終わる形は断る。

- AC-8509-4: Windows での拒否文は、PowerShell でそのまま動く例を、その席の gwtd の絶対パスで示す。その例はゲートを通る。

実機の Windows の Codex での確かめは残る。

### Issue #4624: Relaunch base freshness

Existing Issue worktrees must measure HEAD versus freshly fetched origin/develop at launch, including zero lag, and record the observed ahead/behind and SHAs in launch logs and a branch-targeted Board entry. A clean strict ancestor fast-forwards with merge --ff-only to the observed base SHA before launch. Unique commits, agent uncommitted work, or a live worktree holder preserve the checkout and receive the measured lag and skip reason. Only canonical untracked immutable Work event shards are excluded from agent-change detection; tracked changes and other files remain protected. A failed fetch/inspection/fast-forward reports the failure and preserves ordinary launch availability without claiming freshness. The same inspection also covers the branch's own published ref `origin/<branch>`, which may have moved on GitHub alone (for example by `pr.update_branch`): when it is ahead of HEAD, a clean checkout without a live holder fast-forwards to it before the base is compared, and a checkout that has local commits, uncommitted agent work or a live holder is preserved. Either way the report names the ref, ahead/behind, its SHA and the reason. An unpublished branch, or one that is not behind its published ref, adds nothing to the report. Requeue reason delivery is owned by #4630; #4624 records its absence in the PR.

Acceptance: AC-1/2/3/3b/4/5 in #4624 are normative. Regression coverage must exercise clean strict ancestor (actual HEAD/index/files update), unique commits, dirty work, and gwt-only event shards; preset working directory must not bypass inspection or mutate an unrelated branch. A branch that moved on GitHub alone must be brought up before the launch, and a dirty checkout must be preserved with the lag reported.

### Issue #4669: Delivery-generated PR shard settlement

Direct owner #4669. A successful PR mutation may leave its own immutable kind:pr shard untracked after source delivery. Only exact bytes certified by the canonical PR mutation producer in the machine-local trusted worktree store are exempt from settlement dirty detection. Merely setting kind:pr is insufficient. Ordinary agent events, changed/staged/deleted events, and unproven PR events retain existing rejection. Missing proof fails closed. Existing source delivery and remote containment checks remain.

- AC-4669-1: Producer-certified untracked PR metadata does not block Stop after delivery; regressions cover completed execution and the real PR writer.

- AC-4669-2: Ordinary untracked events and uncertified/modified PR shards still block.

- AC-4669-3: #3661 is distinct: it owns pre-PR store admission; #4669 owns post-mutation Stop settlement.

No store untracking, fingerprint change, general Stop removal, or UI change.

### Issue #8121 / #6476: 後継 Work の正規の再割当

過去に別の Work の参照として切り離された場所でも、現在の正規の後継 Work に対する新しい Host の割当が、同一の所有者、Session、ブランチ、作業場所を検証した場合は、その組だけを再接続する。再読込後も workspace.update が同じ Work を参照する。履歴取込、過去のイベントの再生、別の Work の参照では切り離しを解除しない。

### Issue #4703: persistent foreign-container detachment

FR-4703-1: Measure build.start, build.phase and workspace.update independently after detach; distinguish direct operation effects from Host event intake. Do not infer the triggering operation from ordering alone.
FR-4703-2: A detached foreign container must not return through subsequent operations or retained-event replay. Preserve the Work's own container and unfinished owner; detachment must not close the Work.
FR-4703-3: Inventory incomplete Works with cached open owners and no live windows using issue.monitor.status and pane.list. An open owner or a foreign container pointing to a live window does not prove that the Work is alive.

Acceptance: Issue #4703 AC-1 through AC-5; deterministic detach -> operation -> reinspection regressions without wall-clock waits, including the intake boundary. Refusal wording, closing #2359, hand-editing works.json, and speculative build.start/workspace.ensure behavior changes remain out of scope.

Issue #4703 persistence decision: record detached Work/container pairs in the machine-local works.detachments.json beside works.json. The receipt is authoritative across replay and cold rebuild, and is written atomically before the disposable projection. Do not extend WorkEvent/WorkItem schemas: older strict readers must continue to load them. New readers honor receipts; old Host behavior is corrected only after upgrade. Cache admission and synthesis must honor receipt state; corrupt receipts fail closed rather than being discarded as a corrupt projection.

### 2026-10-02 Amendment: retired one-shot agent identity reset (#4825)

Primary Execution Owner: #4825. This amendment supersedes only the one-shot reset in FR-346, US-58 scenario 5 and SC-228. The reset shipped before the v9.72.1 upgrade floor (2026-08-03 UTC) and is retired.

- Startup must retain saved agent title_summary and current_focus, whether agent_identity.migration.json is absent, stale or already current. It must neither create nor update that obsolete marker.

- Remove the reset implementation, public exports, startup caller and obsolete once-only reset test. Keep the stored fields, canonical identity writers and title fallback behavior.

- Older installations use the documented v9.106.0 intermediate release before updating. The legacy HOME/Workspace import and workspace projection backfill remain data-protection exceptions; this retirement does not disable them.

- Acceptance: bootstrap with saved purpose/progress retains them and leaves a missing marker absent or an existing marker byte-identical. Retained projection and identity tests remain green. Attach the before/after test-name inventory to the independently releasable PR.

- Implementation files: crates/gwt-core/src/workspace_projection/persistence.rs, persistence_tests.rs and mod.rs; crates/gwt/src/app_runtime/startup.rs and tests.rs. Documentation records the floor and retained exceptions.

### Issue #4739: one execution container has one active Work owner

PM ruling A (2026-10-02, Board ce71e98d-2c9f-4afa-a162-fd780ca73966) supersedes the inferred-container preservation requirement in the #4234 subsection for new ownership writes. Previously projected containers remain readable as legacy display/history; the branch or worktree containing a shared event is not proof of ownership.

- AC-4739-1: Trace the real containerless #2359 claim through source intake and prove no foreign container acquisition.

- AC-4739-2: Existing foreign references are repaired during launch publication and the new Work passes subsequent update authority checks.

- AC-4739-3: Regressions cover the reported #4595/#4558/#4557/#4554 shape: open inactive #2359 Work, old containerless claim and new launch Work.

- AC-4739-4: This invariant and its implementation/verification tasks are recorded in spec, plan and tasks.

Scope excludes unrelated #2359 work, new UI, manual Work-store edits, and changes to execution authority. Verify focused core intake/projection tests and runtime launch/update tests, formatting and Clippy, followed by canonical verification and Ready PR delivery.

### Issue #4925: Workspace state load notices and writer protection (2026-10-02)

Owner: #4925. PM ruling 1ebd2a1e-ce56-43fd-811c-87e41cce704a preserves disposable projection recovery and retained legacy import. #4825 remains a dependent follow-up, not part of this delivery.

- Canonical current.json / works.json read, parse, or incompatible-schema failures carry a first-class WorkspaceStateLoadError with file and cause. GUI delivers one project-scoped notice with Retry, including reconnect; CLI returns non-zero. Failure must not silently become an empty/default view.

- Ordinary writers and startup must preserve unreadable canonical bytes. The existing complete-event-source rebuild remains an explicit exception. Missing/partial/unreadable or undecodable recovery sources must not replace a corrupt projection with an incomplete/empty result.

- Retained legacy-layout import remains functional. A legacy-only fixture imports through the existing migration and reports 「旧配置から取り込みました」; original legacy files remain unchanged. This supersedes the pre-ruling no-import expectation for #4925 AC-3/4.

- Retry rechecks state off the GUI loop, clears the error on success (including healthy empty state), and resumes normal ingestion. Project routing prevents stale/foreign notifications.

- Acceptance evidence: typed read errors and ordinary save byte preservation; incomplete-source refusal plus existing complete-source recovery; legacy notice; healthy control; actual headed Chromium dark/light banner/retry with zero console/page errors; gwt all-feature tests and strict workspace Clippy.

### Issue #4941: 切断中のターミナル入力は再送しない (FR-399 追補)

Primary execution owner: #4941. PM裁定 9df43415-0bd7-4481-ad5c-61d0096daf07 により SPEC-RULED。

- terminal_input / pane_send_input は接続が利用不能な間はキューへ入れず破棄する。入力は到達時のプログラム状態に意味が依存するため、復帰後に再生しない。その他のメッセージの既存project別キュー契約と接続復旧ロジックは維持する。

- 入力を試みた時点で、1500msの切断overlay猶予を待たず未送信・破棄を画面に明示する。復帰後も破棄された入力は再送されておらず打ち直しが必要だと分かる通知を残す。既存の通知surfaceを再利用する。

- この通知はタイルの入力欄に依存せず、直接ターミナル入力から成立する。既存readOnly/pre-readyガードは変更しない。

- 受け入れ: 接続断中に実ターミナルへ入力すると即時通知され、復帰後も打ち直し案内が残り、破棄した入力は送信されない。オンライン復帰後の新しい入力と他メッセージのキューは正常に動く。

- 検証: socket-project-scopeの既存queued input契約テストを裁定に沿って更新し、通知状態のunitと本番onData→send経路のheaded Chromium dark/lightでRED→GREEN、console/page errorゼロを確認する。

- Out of Scope: 接続障害そのものの削減、#4777のタイル入力欄撤去。

### 2026-10-03 Addendum: In-flight workspace commit guidance (#4944)

- User story: Another Session can wait and retry workspace.ensure / workspace.update while a RuntimeHook finalizer is in flight, without searching for recovery operations.

- Requirement: The enqueue-only 204 response may remain. A Prepared transaction whose external operation lock is held must report the operation ID, in-flight status, waiting for completion, and a suggested retry interval. An unlocked unresolved transaction retains its existing recovery contract.

- Acceptance: Issue #4944 AC-1 through AC-4. An ordinary writer is refused with actionable guidance during the commit and the same Session can retry successfully after completion. Tests synchronize with channels, never wall-clock sleeps.

- Out of scope: #4940 Session assignments, hook/HTTP redesign, authority and recovery changes.

### #4825 retired HOME layout (PM ruling 2026-10-03)

Primary Execution Owner: #4825. This supersedes the retained HOME layout import/notification behavior of the #4925 amendment only after its delivered error-notification foundation. PM Board 914b91e4-014c-427d-9f69-b435a861ac3a approves guard and import retirement in one independently releasable slice.

- Retire ordinary import of workspace/current.json, workspace/work_items.json and workspace/journal.jsonl into project-state/current.json, works.json and journal.jsonl. Their pre-floor migrations are removed.

- When canonical state is missing but corresponding retired HOME state exists, reads, default synthesis, writes, journal append and startup ingestion must fail closed before publishing canonical data. Preserve all original bytes and give an actionable instruction to open the project with gwt v9.106.0 before upgrading.

- Any recovery/receipt path that actually consumes retired HOME layout input follows the same refusal and intermediary-version instruction. A distinct typed retired-layout diagnostic must not be eligible for malformed-data rebuild.

- Preserve live post-floor split-root receipt/recovery using current canonical data in another root and event-history migration. Shared copy helpers must not be deleted or rejected unconditionally.

- Healthy new projects and canonical state with obsolete residual files must continue normally; residual files are not read as inputs. Partially migrated state must not let a sibling writer silently publish an empty replacement.

- Reuse the existing Workspace load-error notice/Retry and CLI nonzero-error paths. Do not add a new registry or UI shell. Retrying after the intermediary migration must permit normal operation.

- Acceptance: old-layout-only and mixed-layout fixtures demonstrate explicit v9.106.0 guidance, zero canonical publication and unchanged legacy bytes across load/write/ingest/CLI; current-canonical split-root recovery and clean-new/canonical-with-residue controls pass. Real isolated headed dark/light shows the existing notice with zero console/page errors.

Other #4825 retained post-floor contracts, bare-repo migration and SPEC2359 backfill remain outside this retirement.

### Issue #5131 — Failed genesis cache cleanup

Exact genesis Session removal must evict the matching Quick Start cache identity even when durable receipt cleanup remains pending and the worker failure completion is stale after window close. Same-ID replacement Sessions and newer window generations remain intact. This restores the existing cleanup contract; no waits, assertions, coverage gates, or thresholds may be weakened.

### 2026-10-09 Amendment: Historical merged PR observation (#5041)

Read-only PR operations, including pr.current, must not mutate Work metadata or lifecycle. A reopened Issue's new source must never be delivered by a historical merged PR identified only by branch/worktree. Explicit merged-PR delivery metadata requires a known PR head containing the current HEAD and no uncommitted source; unavailable proof skips the association. Genuine delivery retains terminal lifecycle behavior. Existing #5076 fresh linked-owner launch recovery remains the terminal Work recovery contract and must appear in available_recoveries; old Work/Session history stays immutable.

Acceptance: read a historical merged PR after a new source commit without any Work change; reject stale/unknown merged delivery heads; prove matching merged delivery reaches Done; run existing terminal recovery/successor tests. Implementation owner: #5041. No UI or same-Session terminal resurrection.

### Issue #3838 — Workspace update operation receipts (2026-10-10)

Primary execution owner: #3838. This amendment follows PM ruling comment 6097074532 and preserves FR-619/AS-90.43. No bridge retry or transport-triggered local mutation is authorized. Original #3838 retry/fallback acceptance wording is superseded only to that extent.

User story: A producing Host Session can determine that its update was durably applied after losing the HTTP response, and continue terminal delivery without resending the update.

- Send one update POST with an optional UUID operation header; retain the strict v1 request/response schemas. An older Host may ignore the header: ordinary validated success remains supported, but missing operation proof never authorizes recovery.

- Under the existing project transaction locks, reject reuse of a reserved operation ID before terminal preparation. After existing settlement preparation chooses final event/journal IDs, atomically reserve an immutable machine-local operation receipt before Work mutation. Store the exact request, SessionExecutionIdentity, Host runtime and target roots, Work and final source event/receipt IDs. Do not add global locks under project locks or infer uniqueness from compacted inline history.

- After transport or response-body loss, inspect the receipt and canonical immutable event read-only. Require exact original request and authority, unchanged current generation/Session/runtime, and no discoverable pending publication transaction before returning applied. Existing Done settlement and verification/delivery gates remain intact.

- Expose bridge-independent read-only workspace.receipt with operation_id for later resolution. Return applied only on complete proof; absent, pending, invalid or unreadable evidence is unconfirmed, never proof of zero mutation. Never replay, reconcile, ensure or publish in this query. Docker or unavailable local authority remains fail-closed.

- Record workspace bridge write failures in existing errors.list with project/Session/owner and stable reason codes; identify the operation and safe endpoint without credentials, and preserve diagnostics even when saved updates are recovered. No new GUI surface.

Acceptance: #3838 AC-1 through AC-5 as amended to this PM ruling; one POST despite response loss, proven saved terminal update recovery with existing obligation, safe repeated read-only inquiry, and refusal on missing/foreign/changed/pending evidence. Verification uses focused CLI/Host/receipt tests, hygiene, fmt, changed-crate Clippy, canonical pre-pr and required CI.

Out of scope: retries, local Work mutation/reconciliation, stale authority recovery, PM operation/guidance changes, new queues/services and unrelated freeze fixes.

### Issue #5332 — Fresh launch across missing historical Work owners

Primary execution owner: #5332. Existing exact generation/Session/capability launch authority may select a structurally valid canonical successor chain across missing historical owners, and restore the owner on the nonterminal current Work through the ordinary launch event. Preserve all terminal Work/Session/history bytes. An explicit foreign owner, invalid Start lineage, mismatched container or live competing authority remains refused. Ordinary readers must not grant authority to an ownerless active tail; an ownerless historical root may take its first explicit owner from valid successor lineage.

Acceptance: reproduce the actual #4777 ownerless-root / #5082 ownerless-active-tail shapes with unique commits and defunct predecessor, prove RED then successful authenticated readiness/Assigned/ensure/update, and retain refusal diagnostics through Monitor error_message. Keep the underlying failed check and mismatch in the error.

PM ruling 6370bef0-776e-4e6d-8170-331e0edc239c: this execution delivers AC-1 and AC-2. PM owns AC-3, requeueing both real Issues after release application; do not mark AC-3 verified before that evidence. No UI changes, trusted-state hand edits or generic authority bypass.

### Issue #5335: startup intake/rebuild releases the Work lock

This is an implementation gap in the existing Work projection contract (follow-up of #5313; general transaction/store splitting remains #4854). Startup source discovery, decode, chronological fold, compaction and JSON serialization must run outside the Work items lock. Capture the existing Works, container-detachment repair state and machine-local lifecycle log under the existing transaction lock, prepare outside it, and publish atomically only after their bytes still match under that lock. Snapshot must precede mutable shared-source loading. A conflict refuses publication and leaves intake fingerprints unchanged so the next poll retries. Keep pending transaction recovery, strict schema admission, complete-source malformed recovery, machine-local close truth, Done/Discard recovery and persisted formats unchanged.

Acceptance: on a copied production-scale store (at least 1000 Works and 200000 lifecycle events), each startup lock hold is below 5 seconds; a separate process can complete a workspace.ensure/update-equivalent transaction within 5 seconds while prepare is paused. Record copied-real-store lock durations and total rebuild times before/after. Existing terminal/schema/cache/intake regressions remain passing. No UI, ordinary writer, Host authority or store migration semantics change.

### 2026-10-13 Addendum — 記帳に使う gwtd バイナリを取り違えない（PM 登録）

**事象**: 同日、実装窓 3 つ（#4214 / #5016 / #5082）が、自分の checkout からビルドした gwtd を記帳（workspace.ensure / update / receipt、execution.*、issue.monitor.review_verdict）に使った。その結果、稼働中の Host と合わずに止まった。

- #4214 は daemon protocol 3 と 4 の不一致で止まった。

- #5082 は checkout の gwtd が v9.112.0（develop より 390 commit 古い）で、noncanonical assignment / workspace_ensure_required で止まった。

- #5016 は transport_failure で止まった。

インストール版（v9.117.1）で同じ操作をやり直すと通った。

**鮮度の確認**: 「記帳はインストール版の gwtd、検証は checkout」という運用は、PM の作業メモにしか残っていない。`crates/gwt-skills` の skill 本文（gwt-coordination / gwt-build-spec / gwt-execute）には書かれていない（origin/develop で `installed gwtd` / `GWT_BIN_PATH` を検索しても、記帳に関する記述は 0 件）。

### Issue #5381 — Bounded runtime Work-event intake memory

Existing event ordering, validation, source/container provenance, reconciliation and durable compare-and-publish semantics remain authoritative. A running project intake must have at most one worker and one coalesced pending request, including forced launch/open triggers. Local discovery and locked-snapshot reload must consume one worktree's source descriptors at a time. Identical validated payload bytes may share an allocation; differing bytes, even with the same event id, remain distinct. Every source remains validated and accounted for. No history is removed and no RSS threshold is relaxed.

Acceptance: regressions prove coalesced forced requests, per-project isolation, failure release, lazy worktree discovery and byte-exact payload sharing. Measure checkout GUI RSS for 600 seconds in dark and 60 seconds in light with eight concurrent active Agent PTYs and enforce the 2 GiB budget. Per the 2026-10-14 owner split, real agent fleet 60-minute observation belongs to #5385. Record workload and deterministic-provider limitations separately from an actual model fleet. Owner: #5381.

### W-40 revision (2026-10-15): Issue #3824 AC-10 through AC-16

The explicit owner rulings in Issue #3824 supersede W-40's AI-generated candidate requirement, static-catalog prohibition, and localization exclusion. Existing delivered lifetime stability and self-only authorization stay normative. No historical name is renamed.

Goal: users and the PM understand who is doing what by stable names, without joining pane ids or branches.

Requirements and acceptance:

Non-goals / untouched: PM fixed identity (Issue #3823), manual rename, new LLM calls, provider routing, branch/worktree creation, historical immutable Work/Board rewriting, unrelated UI layout or styling. Missing/corrupt name history must fail closed. Existing persisted windows without names remain readable.

Success: focused allocator/runtime/Board/status/guidance tests pass; frontend contract tests and isolated headed dark/light E2E pass with screenshots and zero errors; fresh canonical verify.run pre-pr PASS; required CI passes and origin/develop contains the delivered source.

### Issue #4783 AC-R7: successor recovery and local close durability

A Blocked generation whose status recommends gwt-execute must be able to perform an authenticated fresh linked-owner launch when its deterministic successor is an orphan created by an earlier failed or partial launch. Issue #3824 retains a terminal, valid predecessor and a same-owner/same-container Active successor whose stored Start has no parent. Recovery must preserve staged worktree changes and append the missing linked Start only after proving exact canonical owner, deterministic successor identity, matching containers, no conflicting relationships, and no live assigned Session. Unknown, foreign, live, or terminal successors retain fail-closed behavior. Ordinary readers never acquire authority from malformed lineage. The historical writer branch that produced the missing parent is not proven; do not patch a hypothetical producer path.

Session-bound Done updates must preserve the existing machine-local close authority across a complete shared-source rebuild. An authenticated tracked Done audit event alone does not substitute for home close persistence: shared intake continues to ignore remote close events under FR-384. Retain existing settlement/audit identities and use the existing transaction/recovery boundary to persist the local close stream without a new source of authority.

- AC-4783-R7: The Issue #3824 Blocked fresh launch succeeds with valid successor lineage and an unchanged staged diff; regressions cover event publication and intake/restart readback.

- AC-4783-R7-CLOSE: A Session-bound Done remains terminal after a complete shared-source rebuild, so its valid current successor and Session assignment stay usable.

### Issue #5651 — Concurrent worktree branch configuration

When 12 Start Work / Launch deliveries for distinct branches materialize in the same repository, worktree creation and upstream configuration must not fail because their shared Git config writers overlap. Serialize only the Git branch/worktree creation and upstream-setting section using the canonical repository common directory; keep network preparation parallel. Preserve existing launch deadlines, claim ownership and execution authority.

Acceptance: a real-Git 12-worker parallel test must finish with zero failures and correct HEAD/upstream values, including callers through a bare repository and its linked worktree. An expired ambient deadline must refuse materialization before creating a branch or worktree. The existing branch-scoped launch lock remains authoritative for same-branch reuse. Owner acceptance remains tracked by Issue #5651 AC-1 through AC-3.

### 2026-10-19 Work authority correction (PM 2026-10-15 AC-WA1–WA4)

PM comment 6182992686 authorizes this parent-owned correction and supersedes the former no-execution-queue ruling for this slice only. Existing delivered child implementations remain authoritative; implement only a proven remaining gap. Internal Work / Session lifecycle belongs here; Monitor review dispatch belongs to SPEC #3200 / Issue #5478, and delivered-owner evidence policy remains under the existing execution contract.

#### User scenario and acceptance

An implementation Session must retain its canonical Work authority through an independent review and an application update/window recreation, and must have a canonical settlement exit after verified delivery.

- AC-WA1: 同じ worktree に review 窓などの 2 本目の窓が起動しても、実装 Session の Work authority と競合する successor Work を作らない（または、記帳対象として扱わない）。

- AC-WA2: アプリの更新や窓の作り直しのあとに作られる successor Work は、元の owner（Issue / SPEC 番号）を引き継ぎ、`owner:null` にならない。

- AC-WA3: 配送済み（PR が merge 済みで develop に含まれる）Issue について、Work authority が一致しない場合でも、build.complete / execution の settlement を完了できる正規の回復 operation がある。

- AC-WA4: 上の 3 経路（2 本目の窓、更新後の作り直し、terminal な successor）を再現する回帰テスト。

#### Requirements and scope

Use exact durable owner/Session/generation identity at the existing producer or recovery boundary. Preserve historical terminal Work, Session and generation records and existing foreign/live/ambiguous authority refusals. Do not infer authority from a presentation label when a durable binding exists. Reuse existing canonical recovery operations rather than adding a parallel settlement mechanism. An existing regression suffices when it already proves an acceptance criterion; add tests only for uncovered behavior.

Verification must map each acceptance criterion to exact existing/new regressions and delivered source. Fresh canonical pre-PR evidence and required CI apply to any new delivery. No UI behavior is added by this correction; if the chosen fix affects a UI surface, the existing isolated headed dark/light gate still applies. User Verification Result: n/a (autonomous).

Non-goals: archived W-18/W-19/W-21 implementation, manual concurrent successor policy changes, generic ownership repair, history rewriting, branch/worktree management, and user-facing vocabulary redesign.

#### AC-WA pre-PR evidence (2026-10-19)

Verified head 54d7d87c52fda40db05c5d1dc6518d1f3f6b9200 is pushed. Fresh canonical vrr-26e9156523d045919fe982458759907a / vat-45c72546ce4a4500bd5618670568e510 is PASS and plan-covered: six registered commands plus gwtd restoration, seven passed / zero failed. The 34 selected Rust acceptance regressions include real production Resume RED-to-GREEN, Monitor review isolation and active-owner fence, fresh successor canonical owner, terminal compensation, exact foreign-successor PM recovery, delivered NoAction/build cleanup, and recovery negatives. Hygiene has 33 PASS / one ignored maintenance helper; fmt, scoped all-target/all-feature Clippy, diff check and restoration build passed. Independent review has no Critical/Important finding.

AC-WA1 and the existing recovery paths are already delivered by their child owners. AC-WA2's ordinary Resume correction and combined AC-WA4 regression are verified in this head; final delivery/CI/base containment remains WA-T5 and is not claimed by the pre-PR checkboxes. User Verification Result: n/a (autonomous). Agent Visual Check: n/a (no UI surface). Acceptance surface is internal persisted Work owner/authority and canonical settlement; no frontend/protocol/control/layout change. Local coverage is unmeasured; validated required CI owns the gwt-core+gwt 90% and remaining-domain 80% gates with outer-shell exclusions.

### W-40 restore correction (2026-10-21): Issue #5866

A persisted name is retained whenever its initial is still available. If another retained or active Agent already reserves that initial, restore reassigns only the restoring window through the existing localized allocator and continues launching it. This is the restore-specific exception to lifetime-name preservation; historical Board/Work authorship is not rewritten. New assignments retain the existing unique-initial and durable-history rules.

Automatic restore failures must use a nonblocking Notification, with Error status/details on a stopped/error placeholder when it exists. User-requested restore retains its immediate error presentation. Allocation/storage errors remain failures rather than bypassing name-history integrity.

Acceptance is owned by Issue #5866 AC-1 through AC-3: runtime regressions cover colliding persisted names launching all eligible windows and origin-sensitive failure events; isolated headed Chromium in both themes verifies Notification and manual modal presentation with zero console/page errors. Delivery requires fresh canonical verification, required CI and source containment in origin/develop.

### Issue #5867: Cross-host successor tombstone shard reconciliation

Direct owner Issue #5867, Spec Status: DELIVERED (PR #5874, origin/develop 10434ab2e00b1a5010da45ca8bcb53f63f872853). Successor supersession IDs must bind complete durable content so host path/time differences cannot write different bytes to one immutable shard. Preserve legacy exact superseded ID recognition, ordinary shard schema and Work authority/lifecycle.

Canonical workspace.events_reconcile must pin a fetched reference and dry-run by default. For conflicting untracked legacy successor tombstones only: preserve both original byte streams in content-addressed machine-local archives; publish content-bound copies in the reader-visible shard store; readback-verify before removing the old untracked collision; allow the subsequent Git merge. Refuse tracked changes, unrelated events/lineage/branches, malformed identities and filesystem redirection. Never rewrite tracked history.

- AC-5867-1: Windows/Mac-equivalent differing host payloads use distinct paths; identical retries are idempotent; legacy audits still decode/fold.

- AC-5867-2: Canonical reconcile preserves both original payloads and reader-visible copies, removes only validated untracked collision, and real Git merge succeeds.

- AC-5867-3: Regression tests cover two-host generation/reconcile and key refusal boundaries.

Out of scope: global portable-path migration (Issue #3788), shard schema redesign, arbitrary event repair, tracked history cleanup, UI.

### Issue #3744: portable Work event container

Issue #3744 AC-5〜6 は W-38 FR-645〜648 の既存契約に揃える。新規 immutable shard は owning worktree root を repository-relative な「.」として保存し、foreign/escaping path は新規公開前に拒否する。portable reference は明示された source worktree root だけから解決し、source branch が既知で event branch と矛盾する場合や local root のない fetched ref は path を持たせない。旧 absolute reference と historical bytes は変更せず、同一 event の exact 再送・source proof を維持する。別 checkout を reader の root や同branch lookupで推測しない。実装・受け入れ判定は既存 owner Issue #3744 に保持し、重複統合先 Issue #3788 と PM へ配信証跡を共有する。

### W-40 revision (2026-10-23): Issue #3824 AC-17

The owner's latest ruling supersedes numeric collision suffixes and the earlier same-Issue explicit-restart identity rule. New identities must never receive numeric suffixes or reuse any project history name. Existing windows, including old suffixed names, remain unchanged; automatic restoration retains the existing identity. An explicitly restarted Issue-linked window and every successor receive a fresh identity.

Keep the localized given-name catalogs as the first choice. If all currently eligible given names have appeared in history, expand the candidate catalog with localized family-name components and uniformly select an unused eligible full name. Further exhaustion expands the composed catalog again without numbers. Japanese names use Katakana; English names use English given/family names. Existing file-lock reservation, durable publication, language fallback, self-only pane.name idempotence and occupied-initial refusal remain unchanged.

Acceptance: ja/en each allocate 1,000 distinct historical identities with zero numeric suffixes and most frequent initial at most 15%; exhausted base candidates produce unused localized names; active initials and legacy names remain reserved. Existing windows and automatic restore retain names, while Issue-linked explicit restart receives a different nonnumeric name. Headed Chromium dark/light verifies the name display with zero console/page errors. Owner AC-17 remains unchecked until develop contains the verified change.

### Issue #6127: portable successor audit identity

The content-bound successor supersession audit must remain valid through owning-root portable shard serialization and source-root resolution, including dot, absolute and canonical path spellings. New portable audit identities bind lineage, branch, time and other payload fields while treating the source-resolved path as transport context. Historical unhashed and absolute-path-bound identities remain readable, immutable and tamper checked; legacy same-time, different-host reconciliation retains distinct original payload identities. Unknown or mismatched source context must not manufacture a worktree path or relax owner authority. Acceptance and delivery are tracked by Issue #6127 AC-1 through AC-3.

### W-40 後続契約への参照（2026-10-26、Issue #4777）

登録済み実装メンバーについては、Issue #4777 AC25–AC27 が、W-40の窓の生存期間だけのidentityと、Issue再起動・後継起動ごとに新名を割り当てる前提を置き換える。member IDと名前はプロジェクト単位で永続し、担当変更・窓／アプリ再起動・同じメンバーの再利用をまたいで保持する。同じメンバーの再利用は新しい名前の割当ではない。同時実行容量は有効な実装メンバー数に対応し、PMは含まない。新規メンバー名の言語別・番号接尾辞禁止・重複防止は維持する。過去の受け入れ基準・配送証跡・記録済みの著者情報は変更しない。

固定ツール、登録人物による起動候補選択、同ツール内だけのfallback、互換移行は、Issue #4777 AC40–AC43（T-23）で仕様化・追跡中である。この参照はT-23の配送完了を示さず、後続実装と受け入れはIssue #4777に保持する。#4777 T-21.1とspec内の明示的な後続参照要件に基づく相互参照の追記であり、歴史的なW-40の配送結果は保持する。

### Issue #6809: bounded project-store discovery and orphan quarantine

Project discovery excludes stale/nonexistent project roots before repository identity resolution and reuses its candidate catalog across short-lived gwtd invocations. Live PM/Monitor authority is always read fresh. Test IO stays isolated from real HOME; CI compares real project entries before and after tests. Explicit orphan maintenance defaults to dry-run, retains unknown/malformed metadata, running projects and PM stores, and quarantines eligible stores without deletion. Issue #6809 owns the measured 13,000-store warning budget, before/after scan comparison, real-home guard and machine-data dry-run acceptance. Work/Session ownership and existing repository identity contracts remain intact.

### Issue #6929 — Remote command owner resynchronization

Unsent pane Input / SendInput / Resize / Close commands wait up to 10 seconds for authenticated owner/pane resynchronization and then dispatch once, without manual refresh. Preserve ordering, uncertain in-flight input handling and pane incarnation fences. Never replay dispatched input.

Acceptance scenarios: non-Healthy to Healthy recovery; stale identity to new authenticated inventory recovery; expiry reports health, identity mismatch or missing owner pane, elapsed time and retry count. WARN diagnostics include project_owner_identity, runtime.owner_identity, health state and connection_id. Verify scoped regressions plus actual checkout/fresh HOME headed Chromium in dark/light with zero console/page errors and ten consecutive Start Work successes. Detailed AC remain in direct owner Issue #6929; prefs-lock repair is excluded.

### Issue #6996 — In-flight launch finalizer waiting

Existing #4944 wait guidance remains valid. Launches blocked by a live Workspace external operation must stay waiting/info, without launch_failure ledger rows or error notifications. Bound the wait with the existing launch deadline; expiry produces one diagnostic with operation ID, elapsed duration and cause. Preserve exact owner/session authority, unresolved-operation recovery and normal failures. Acceptance belongs to direct owner Issue #6996 AC-1 through AC-3: regression tests, one expiry diagnostic, and five post-restart resubmissions in an isolated real GUI with zero matching ledger messages. No new UI design or queue/member-selection behavior.

### Issue #3725 delivery clarification (2026-11-11)

The approved delivery boundary is Codex-first: enforce primary-actor evidence only when the durable Codex Session has an established nonempty provider-native identity. Unknown identity and unsupported providers retain existing terminal behavior; legitimate standalone/nonlinked completion must keep working. Claude actor transport remains a separate follow-up under the existing PM scope ruling. This narrows W-36 enforcement without changing the owner purpose or AC definitions.

Integration follows the current module boundaries: HTTP routing lives in project_transport.rs; WorkspaceCommand lives in cli/workspace.rs. Register workspace.reopen in the operation catalog, recovery probes, and identity-gate recovery allowlist. Optional request-field additions require only mechanical updates to existing app-runtime fixtures. Recovery must restore the Session's Assigned affiliation so normal workspace.update is reachable after Done, and must advertise recovery only for an actual explicit Done event under current primary Active authority. Legacy eventless or status-only terminal history remains diagnosable and does not advertise an unreachable operation.

### Issue #3725 AC-4: canonical close-proof recovery

Extend W-36 FR-636/FR-637 within the approved Codex-first boundary for an exact Active primary producer whose accepted canonical Done cannot be confirmed because derived close proof is missing, stale, or omits an accepted compacted close ID. This keeps the owner purpose and AC definitions unchanged.

Provide the explicit protected proof-only operation workspace.repair_close_proof. Derive roots and target from the authenticated Session; require established native primary identity, exact current Active owner/generation and one exact canonical Active or Done target. Reject Discarded, foreign, ambiguous, replaced or non-Active authority without writes. Preserve unknown-provider and standalone completion; do not expand Claude transport.

Reuse the existing complete inventory and deterministic replay, including worktree/ref/legacy/shard sources and the machine-local close log. Before publication, the uncompacted candidate must prove that each relevant close was actually accepted for this same target lifecycle. Raw presence cannot certify a rejected, foreign or divergent close. Hold existing owner/Session leases and revalidate Current, primary and ECR at the final Work writer boundary. Preserve the ordinary automatic matching-proof refusal.

Repair only derived Works/proof with the existing crash-safe publisher. Preserve sources, ECR bytes and close identities; append no Resume, Done or Discard. Lost-response retry must be idempotent. execution.status must advertise this reachable recovery only under the same eligible authority, including when the ordinary identity gate is closed. Normal build.complete then converges using its unchanged exact read-only confirmation.

Acceptance: accepted compacted close with missing/stale or omitted accepted-ID proof repairs and normal completion succeeds; rejected/foreign/divergent close or Discarded target refuses with zero mutation; wrong primary, replaced generation or changed Current at publication refuses; response-loss retry adds no close; absent/rejected Host capability has no local fallback. Validate focused core replay/publication, existing inventory, auth/route/probe and producer convergence tests through canonical pre-PR verification and required CI. Backend only; no persistence schema or human visual gate. AC-3 remains a separate PR.

Clarification from the existing producer crash fixture: the pre-replay exact Work may be Active or Done, never Discarded. Active requires an already durable relevant Done from this current producer; complete replay must establish the same exact Done target. Reject positively foreign Session/agent/generation and contradictory authority payload copies before publication, without inventing native identity. A cached home close source may grow only when its old fingerprint matches a complete newline-delimited prefix; truncation or mutation remains refused.

### Issue #3447: merged worktree bookkeeping cleanup

Execution owner: Issue #3447. Spec Status: IMPLEMENTATION-GAP. Existing FR-452/454/456 and Workspace/Branches Clean Up remain the delivery surface.

- Acceptance: extend existing runtime scan coverage with tasks/todo.md plus an untracked production file in the same directory; explicitly cover removal of the remote work ref with the existing Git readiness test; run the existing Clean Up UI in headed Chromium dark/light with zero browser errors. Document the manual Workspace/Branches Clean Up route in README.md and README.ja.md.

#### Issue #3447 physical Workspace completion

FR-3447-3: A terminal Work remains terminal, but an existing local work/issue-* worktree must remain represented as a physical Workspace row so that the existing Other / Clean Up Ready UI can enumerate it independently of an open Issue or Work. The row must not acquire an active owner or expose Work reopening/closing actions. Missing physical worktrees stay hidden. Reuse canonical base comparison, production dirty detection, and live guards. Legacy Branches preset redirects to Issues, so it is not the documented all-worktree cleanup route.

### Issue #7440 — 既存ブランチでの Issue 付き NEW 起動

FR-615 の公開契約は origin を持つ既存ブランチにも適用する。ユーザーが Launch Wizard で Issue を紐づけて NEW 起動すると、選択したブランチと同じ作業ツリーに認証済みの Issue owner と Session を関連付け、Start イベントを公開してから起動を確定する。公開失敗時は該当の起動候補だけを既存の genesis 補償で処理する。Issue 未指定と新規ブランチの起動は、それぞれ既存の経路を使用する。

### Issue #7345 — マージ済み PR の編集

Given 完了済み Work に紐付く PR がマージされ、既存の配信証明と Session 権限が成立する場合、同じ PR の編集による MERGED 状態の反映は Git 管理対象の Work shard を追加せず、ローカルの投影に残す。同じ PR の古い OPEN snapshot は MERGED を上書きしない。履歴原本と既存の配信権限は保持する。

### Issue #3788 — Work の portable container 解決

ブランチを記録した portable Work event の checkout root は、source の Git branch が一致する場合に解決する。detached checkout ではブランチの証拠が無いため path を解決せず、イベントの branch を保持する。旧 shard は読み取り可能で保存済みの bytes を保持する。同一ブランチの旧ホスト履歴が欠落していても、Continue はそのブランチに属する一意の実在ローカル候補があれば解決できる。実在する複数候補やブランチの矛盾は候補を一意に決められないため拒否する。

### Issue #8111: close proof base store (history-independent publication)

Background: every publication rewrites `works.close-proofs.json`, which carries, for two projections, every accepted close identity that inline compaction dropped. The count follows the machine-local close stream (about 640k identities on the measured host), so each Work update decodes, copies and serializes all of them. Standalone `gwtd` processes of other versions publish the same files (workspace.ensure, PR metadata sync, build fallbacks), and a binary that predates this change rewrites the proof file as version 1 from the version 1 file and the inline history alone.

Ubiquitous language: the *root proof* is the existing version 1 file, authenticated by the hash of the exact `works.json` bytes. The *base store* holds, per Work, the accepted close identities that are no longer inline. A *base binding* is the single root-proof entry of a Work that authenticates the state of its base store.

Acceptance scenarios:

- Given a root proof with inherited identities and no base store, when a stage-1 binary publishes, then the base store holds those identities, the root proof still holds them, and exact Done confirmation succeeds both with and without the base store present.

- Given a published base store, when a binary that predates it publishes an unrelated update, then a stage-1 binary still confirms the compacted close.

- Given a base store, when a complete-source rebuild publishes a projection that excludes a previously accepted close, then confirmation of that close fails.

- Given an identity of a projection whose publication was interrupted before `works.json` was replaced, then the base store does not contain it.

## 機能要件

原典の節ごとに、FR の ID を持つ項目を原文どおり置く。ID は原典のものを保持する。

### 冒頭（US-51〜US-53、原典に節見出しなし）

#### Additional Functional Requirements (US-51, US-52)

- **FR-318**: `WindowPreset::default_size()` は全 surface で `(720.0, 420.0)` を返さなければならない。

- **FR-319**: `WindowPreset::opens_maximized_by_default()` は全 preset で `false` を返さなければならない。手動最大化は影響を受けない。

- **FR-320**: `WindowPreset::Workspace` enum variant は `WindowPreset::Work` に rename しなければならない。

- **FR-321**: `WindowSurface::Workspace` enum variant は `WindowSurface::Work` に rename しなければならない。

- **FR-322**: `id_prefix()`, `as_str()`, `title_slug()` の `"workspace"` 文字列は `"work"` に変更しなければならない。

- **FR-323**: Persistence layer は既存の `"workspace"` preset ID を `Work` variant に fallback mapping しなければならない (backward compatibility)。

- **FR-324**: Frontend JS の preset/surface 文字列 `"workspace"` は `"work"` に統一しなければならない。

#### Additional Functional Requirements (US-53)

- **FR-325**: Active Work projection protocol は backward compatible に `active_works` と `active_work_count` を追加しなければならない。

- **FR-326**: `active_works` は live かつ assigned の Agent summaries を Work ID 単位で group 化しなければならない。

- **FR-327**: Unassigned live Agents は `unassigned_agents` に残し、`active_works` へ含めてはならない。

- **FR-328**: Existing clients は legacy top-level projection / `agents` / `unassigned_agents` を引き続き読めなければならない。

- **FR-329**: Sidebar、Work window、Board Work filter、telemetry は `Active Works` / `Unassigned Agents` の同じ意味を使用しなければならない。

### 2026-05-26 Update: Work identity is branch-derived and single-agent (Phase W-8 / US-54, US-55)

#### Additional Functional Requirements (US-54, US-55, US-56)

- **FR-330**: Work identity key is normalized branch when available, otherwise normalized worktree path. Work ID must be deterministic: `work-<branch-slug>-<hash8>`.

- **FR-331**: Active Works grouping must use branch/worktree identity, not arbitrary Work ID equality.

- **FR-332**: Launch/Resume/Add-Agent paths must detect an existing live Agent for the same branch/worktree and return restore/focus events instead of spawning a second live Agent.

- **FR-333**: Stopped/error/completed Agent windows do not block future launches for the same Work.

- **FR-334**: Canonical domain/protocol/CLI/UI naming must use Work. Legacy `workspace` naming is allowed only in explicit migration or legacy input adapter code.

- **FR-335**: Existing saved data with UUID or legacy `workspace-*` identifiers must remain readable and must be projected to branch-derived Work IDs when branch/worktree identity is known.

### 2026-06-01 Update: Agent title updates use canonical Project State identity (Phase W-10 / US-57)

#### Additional Functional Requirements (US-57)

- **FR-336**: Agent session metadata must carry an optional canonical Project State root, populated at GUI Agent launch from the owning project tab root.

- **FR-337**: `gwtd workspace update --agent-session` and hook title/reminder paths must resolve the target Project State through the session metadata before falling back to the current process repo path.

- **FR-338**: Title sync must treat the canonical Project State record that owns the live `window_id` as authoritative for visible Agent window titles.

- **FR-339**: Legacy sessions without canonical root must be resolved by linked worktree layout / main worktree root so old sessions still receive title updates.

- **FR-340**: A one-time repair path must merge same-session title/focus from a split worktree-hash Project State into the canonical Project State when the canonical record owns the live window.

### 2026-06-02 Update: Agent window title shows the work purpose, not the raw prompt (Phase W-11 / US-58, US-59)

#### Additional Functional Requirements (US-58, US-59)

- **FR-341**: UserPromptSubmit hook は prompt 由来の `title_summary` / `current_focus` を Project State に書き込んではならない。prompt からのタイトル/フォーカス導出ロジックは撤去する。

- **FR-342**: SessionStart の linked Issue からの `title_summary` 直接書き込みは廃止し、Issue/SPEC title は保存値ではなく**表示時 fallback**として扱わなければならない。

- **FR-343**: `title_summary` / `current_focus` を生プロンプト等から書く非 agent writer は UserPromptSubmit / SessionStart hook のみであり、これを撤去する。撤去後の writer は `gwtd workspace update` / `gwtd board post`（いずれも agent 起点）に限られるため、両フィールドは実質 agent 由来となり、永続化された provenance マーカーは不要とする。

- **FR-344**: visible window title は「agent 設定の `title_summary` → linked Issue/SPEC title → 中立ラベル」の順で解決し、生プロンプトを表示してはならない。同じ title を出す全サーフェス（window titlebar、Workspace list、Board agent card）が同じ fallback を使う。

- **FR-345**: Agent 自身の `title_summary` 更新（暫定 → 確定の refine）は常に許可されなければならない。生プロンプト由来の非 agent 書き込み経路を撤去することで、自動経路による clobber は構造的に発生しない。

- **FR-346**: 一度きりの migration は、既存の `title_summary` / `current_focus` をクリアしなければならない。schema version guard により毎起動での再クリアを防ぎ、migration 後の値（agent 設定）は保持する。

- **FR-347**: title-summary 未設定リマインダーは imperative でなければならない:「応答する前に、最初のアクションとして、生プロンプトではなく作業の目的（未確定なら暫定の目的）を title-summary に設定し、確定したら更新する」。reminder は board reminder の有無に関わらず（Silent でも）注入され、UserPromptSubmit の先頭に prepend され、title が設定されるまで毎 turn 再注入される。reminder は agent の affiliation に関わらず発火しなければならない（Unassigned な Start Work / standalone agent も対象。`is_unassigned()` early-return で抑制しない — US-46 / FR-179 と同じ原則）。canonical は `coordination_guidance.rs` とし、生成物 SKILL.md は再 materialize で更新する。

### 2026-06-04 Update: Work 概念・体験の再設計 — Work = agent session + lifecycle (Phase W-12 / US-60〜US-66)

#### Additional Functional Requirements (US-60〜US-66)

- **FR-348**: Work identity の正本は agent session とし、1 agent session : 1 Work とする。US-53/54 の branch-derived multi-agent grouping は single-agent モデルに合わせて再定義し、branch/worktree/PR は Work の裏方 metadata とする。

- **FR-349**: Work lifecycle は `Active`（live agent 稼働）/ `Paused`（agent 停止かつ未 close）/ `Done` / `Discarded` を持ち、`Active`↔`Paused` は agent runtime 状態で自動遷移、`Done`/`Discarded` はユーザーの明示操作でのみ遷移する。

- **FR-350**: Work は明示 close（Done/Discard）まで一覧に残さなければならない。agent 停止のみで Work を一覧から自動除去してはならない。close 時は永続コアに close 種別・時刻・理由を記録する。

- **FR-351**: サイドバーから `Active Works` セクションを撤去し、Work の正本一覧は Canvas の Work surface に集約する。サイドバーは Layers / Quick を維持する。

- **FR-352**: Work close（Done/Discard）の cleanup は worktree のみ削除し、local branch / PR は残さなければならない。live agent がある Work の cleanup は block する。【注記（v2 r2）：タスクの完了を契機とする片付けは別の操作で、統合済みのローカルブランチも消す。specs/workspace/worktree-cleanup.md が正本】【追記（v6 r1）：Done と Discard を押した画面は、返事が来るまで待ちの形にし、断られた時は、その画面に理由と次にすることを出す】

- **FR-353**: Work 永続コア（FR-353 列挙のフィールド）は repo-local（`.gwt/` 配下）に git 追跡で保存し、揮発ランタイム（focus / next / runtime / live window / usage）は home 配下に非追跡で保存しなければならない。

- **FR-354**: 横断 Work 一覧は永続コアに揮発ランタイムを `work_id` で join して構築し、Active 判定は live window/session 照合を経なければならない（保存値のみで actionable にしない）。

- **FR-355**: repo-local 追跡での branch 分岐 conflict 回避方式を定義しなければならない（append-only event log の union merge か専用 state branch 集約）。方式は複数 worktree から一貫した横断一覧を保証する。

- **FR-356**: Work current state と Board は独立ストレージとし、`board_refs` / `board_entry_id` で相互リンクする。Board を Work current state の唯一の真実にしてはならない（FR-008 維持）。

- **FR-357**: FR-334 を完遂し、domain struct / module / CLI / storage / protocol / agent guidance（`coordination_guidance.rs` 正本と生成 SKILL.md / hook reminder）の `Workspace` canonical 命名を Work に統一する。legacy `workspace` は migration / 入力 adapter 境界のみで受理する。

- **FR-358**: 既存の `~/.gwt/.../workspace/` storage、legacy `gwtd workspace` 入力、旧 guidance からの migration を提供し、canonical Work データ / 命名へ一度きりで正規化する（version guard 付き）。

### 2026-06-08 Update（改訂 2026-06-09）: 統合 Workspace サーフェスと Workspace → Work → Session 3層モデル（Phase W-13 / US-67）

#### Additional Functional Requirements (US-67)

- **FR-359**: Workspace サーフェスは Work / Git Branches の別タブ・別ウィンドウ提示を撤去し、単一の List + Detail に集約しなければならない。

- **FR-360**: 一覧は未 close（Active + Paused）の永続 Workspace（`WorkspaceWorkItem`）とし、live agent の有無に依存してはならない。

- **FR-361**: 詳細は Session 主体で表示し、各 Work（launch）配下にその Session（`session_history` 由来の agent-tool 会話 UUID）を時系列で並べ、最新（active）を強調しなければならない。Workspace が複数 Work を持つ時のみ Work 見出しを出す。

- **FR-362**: agent-tool 会話 session の履歴は forward-only で取得する。SessionStart hook で新 `agent_session_id` が来たら上書きせず `session_history` に追記する（重複無視）。導入前の過去分裂は対象外。

- **FR-363**: 投影 identity（FR-348、"agent_session_id" = gwt session id = Work）は据置とし、Session 一覧は Work 行に付帯フィールドとして追加する（外科的・identity 非変更）。投影の各構築経路（live / Paused）で Session TOML を gwt session id で join して Session を載せる。

- **FR-364**: Branches（git 管理: 一覧 / cleanup / file tree）も同サーフェスに統合する。Work close cleanup（worktree のみ、FR-352）と branch cleanup（branch 削除、SPEC-2009）は別アクションとして区別する。non-work branch（main / develop 等）の扱いは SPEC-2009 担当と整合する。

#### Additional Functional Requirements (US-68)

- **FR-365**: `session_history`（会話 UUID 一覧）と agent-tool の会話データはマシンローカルとし、version-control しない。git 追跡は `.gwt/work/events.jsonl`（Work 単位 = gwt session id）のみで、会話 UUID / 会話データを含めない。これにより別端末では Session 行が出ず phantom Resume が発生しない（Phase W-13 の「Session 履歴の保存場所」未決点をこれで確定）。

- **FR-366**: 投影は各 Session に resumable 真偽（会話ハンドルが空 / Codex placeholder でないか）を載せ、サーフェスは resumable=false の Session を履歴のみ（Resume 非表示）にしなければならない。全 Session が resume 不能な非 running Work には "Start Fresh"（新規）を出す。

- **FR-367**: resume handler は、live window が別会話を実行中に特定の `agent_session_id` の resume を要求された場合、silent focus せず可視エラーを返さなければならない（要求会話の取りこぼし防止）。

- **FR-368**: resume handler は spawn 前に worktree_path の存在を同期検証し、存在しなければ可視エラーを返さなければならない。startup auto-resume の orphan session も同様に worktree 存在を検証して skip する。

- **FR-369**: gwt は agent-tool の会話 store を直接読まない（形式結合回避）。resumable は構造的に使えるハンドルか否かのみ判定し、agent CLI 側で会話が見つからない場合の fallback は既知限界として扱う。

#### Additional Functional Requirements (US-69)

- **FR-370**: `WindowState::NotStarted` enum variant は `WindowState::Starting` に rename し、serialized string は `"starting"` にしなければならない。

- **FR-371**: `WindowState::Starting` は serde alias `not_started` / `not-started` / `notStarted` / `NotStarted` を受理し、既存保存データを backward compatible に復元しなければならない。

- **FR-372**: `WindowState::Running` から legacy alias `"starting"` を除去し、`pub const Starting: Self = Self::Running` を削除しなければならない（新 variant との衝突回避）。legacy on-disk `"starting"` は現行コードが書き出した実績の無い防御的 alias であり、rename 後は `Starting` state に解釈される（accepted migration。agent 窓は live session から compose で再計算されるため実害なし）。

- **FR-373**: `gwtd pane` CLI 出力・launch wizard wire 値・runtime hook state mapping の状態文字列を `starting` 系に統一しなければならない。

- **FR-374**: Frontend JS（label / CSS class / legacy alias / render-class）は `not_started` を `starting` に統一し、`starting` を `running` として扱う旧 conflation を撤去しなければならない。CSS は `.not_started` ルールを `.starting` に rename し、視覚スタイルは現状維持とする。

### 2026-06-10 Update: WorkspaceProjection 状態遷移の domain service 一元化（Phase W-14 / US-70）

#### Additional Functional Requirements (US-70)

- **FR-375**: `gwt-core::workspace_projection` に状態遷移を一元管理する API 群（agent summary upsert、live agent retain、launch 反映、status 遷移）を追加しなければならない。現行の `app_runtime` / `cli/workspace.rs` に分散する遷移ルール（Blocked 保護、Idle 遷移、Active 遷移、agent 合流規則）はすべてこの API に移管する。

- **FR-376**: `app_runtime/mod.rs` および `cli/workspace.rs` の WorkspaceProjection 直接 mutate は FR-375 の API 呼び出しに置換しなければならない。本置換は挙動変更を伴わない refactor とし、既存テスト全 pass を safety net とする。

- **FR-377**: `WorkspaceStatusCategory` / `WorkspaceLifecycleStage` / `WorkActiveLifecycleState` の 3 enum について、それぞれの意味範囲（runtime 活動 / ユーザー向けワークフロー段階 / agent session 生死）と更新責務を doc comment で明文化しなければならない（arch-review finding [H3]）。

- **FR-378**: 遷移に関与する field への直接代入は新規コードで禁止である旨を `workspace_projection.rs` の module doc に明記しなければならない（完全な `pub(crate)` 化は既存 serde / 読み取り互換を壊さない範囲で段階的に行う follow-up とする）。

### 2026-06-10 Update: Workspace worktree reconciliation — 全列挙・永続コア commit 導線・完了可視化（Phase W-15 / US-71〜US-73）

#### Additional Functional Requirements (US-71〜US-73)

- **FR-379**: Workspace 一覧構築時（project open / surface 構築時）に `git worktree list` と未 close Workspace record を reconcile しなければならない。一覧 = worktree 実在 ∪ 未 close record の和集合。

- **FR-380**: reconcile が record の無い worktree を検出した場合、その時点で backfill event（専用 kind）を当該 worktree の `.gwt/work/events.jsonl` に記録して record 化しなければならない。表示時のみの一時合成は不可（一覧は常に record ベース）。初期値は title=branch 名、lifecycle=Paused。backfill は canonical_work_id により冪等でなければならない。

- **FR-381**: backfill 対象は worktree が実在する branch のみとする。worktree の無いローカル branch やリモート branch から record を生成してはならない。

- **FR-382**（FR-360 改訂）: 一覧は未 close（Active + Paused）の永続 Workspace record とし、backfill 由来の record を含む。live agent の有無に依存しない原則は維持する。

- **FR-383**: coordination guidance（canonical source: `crates/gwt-skills/src/coordination_guidance.rs`）に、`.gwt/work/events.jsonl` を含む `.gwt/work/` 配下の追跡対象ファイルを作業 commit に含める指示を追加しなければならない。

- **FR-384**: close 系 event（Pause/Done/Discard）は home 永続のみとし、git 追跡を要求しない。永続コアの git 履歴保証範囲は「作業中に記録される event まで」とする。

- **FR-385**: 過去の home 側 event log（`~/.gwt/projects/<hash>/project-state/work-events.jsonl` 等）からの一括 backfill は行わない。過去作業の参照は branch / PR 履歴を正とする。

- **FR-386**: Workspace 一覧の各カードに PR 状態（Open/Merged/Closed）と base branch への merge 済み判定を自動表示しなければならない。merged の Workspace は「Done 相当」の列/グループに表示する。PR が取り込まれたことを gwt が確かめ、その後に続きの作業が無い時は、その作業を完了と記録する（2026-12-26、#8153）。記録するのは、取り込みを届ける操作が、PR の先端に今の HEAD が入っていて未コミットの変更が無いと確かめた時だけで、`pr.current` のような読むだけの操作では記録しない（条件の正本は #5041 の Amendment）。調べた結果は、次に調べ終わるまで残し、担当のフックが届いただけでは捨てない。担当が作業を始めた時と終えた時に、Git だけで調べ直す（2026-12-25、#8153）。

- **FR-392**（2026-06-10 ユーザー検証指摘）: 統合サーフェスのユーザー向け表記は「Workspace」を正としなければならない。サイドバー QUICK の「Work」ラベルを「Workspace」へ変更し、3 層モデル（Workspace = 場 / Work = launch / Session = 会話）の用語と一致させる。

### 2026-06-10 Update: Cross-machine Workspace 骨格復元と merged 完了分類（Phase W-16 / US-74）

#### Additional Functional Requirements (US-74)

- **FR-387**: 一覧構築時に events.jsonl 取込 consumer を新設しなければならない。読込範囲は (1) ローカル各 worktree の checkout、(2) base branch、(3) fetch 済み remote-tracking branch（origin/*）上の `.gwt/work/events.jsonl`（checkout 不要の git blob 読出し）。取込は event-id の重複排除で home projection へ incremental merge し、既存の一度きり migration gate（`work_items.migration.json`）はこの consumer に置換する。取込は、一覧を開いた時に加え、担当が作業を始めた時と終えた時にも、プロジェクトごとに 30 秒に 1 回まで行う。ほかのパソコンの記録が fetch で届いても、開き直さずに一覧へ出る。この取込では、AI の要約を頼み直さない（2026-12-26、#8153）。

- **FR-388**: cross-machine の同一性は canonical branch 由来 ID（`work-<slug>-<hash8>`）を Workspace の束ねキーとしなければならない。session 由来 ID（`work-session-<uuid>`）の行は同一 branch の canonical Workspace 配下の Work として束ね、別 Workspace として分裂させてはならない。`workspace-<timestamp_millis>` / bare UUID の既存 mint は canonical ID へ統一し、旧 ID は互換 adapter で受理する。

- **FR-389**: 復元範囲は骨格（Work ID / title / purpose / lifecycle 確定遷移 / branch / PR / board_refs / created・updated、および git に乗った event）に限る。session_history・会話データ・揮発 runtime は復元してはならない（FR-365 / US-64 維持）。close 系 event は home 永続のみ（FR-384）のため他環境の close は伝播しない。PR の記録（`pr` event）に付いた状態は、記録した端末でのその時の状態である。すでにある Work には PR の番号、URL、状態だけを付け、Work の状態は変えない。PR の記録だけで知った Work も、それで完了にはしない（記録そのものは書き換えない。前の版でこの記録から完了にした Work は、履歴が全部そろっていて、この端末での Done も Discard も無い時だけ、次の作り直しで開き直す。履歴の古い部分を切り詰めた Work は、この端末で閉じた記録が失われていても見分けられないため、開き直さず、保存した状態を保つ。この端末で閉じた記録が見つかれば、そちらを完了または破棄の記録として使う。保った Work は、状態を明示した Resume の記録で開く（切り詰めた所と閉じた時刻より新しい記録に限る）。この記録は、利用者の Continue work が同じ Work に書く（破棄した Work は対象外）。Work を閉じていない端末での再開の起動も書く。agent の `workspace.reopen` は Done の記録を求める（FR-637）ので、PR の記録で閉じたままの Work には使えない。それ以外の起動は、この Work を開き直さない。Issue #9838）。完了の把握は FR-386 のバッジと FR-391 の完了分類で補完する。

- **FR-390**: remote 由来の復元 Workspace は、この環境に worktree が無くても一覧に表示する（FR-379 の和集合に「復元 record」を加える）。ローカル worktree 実在分と区別できる表示を持ち、launch 時は通常の Start Work / Launch materialization が worktree を作成する。FR-381 とは矛盾しない: remote branch から新規 backfill event を生成するのではなく、commit 済み event の取込のみを行う。

- **FR-393**（2026-06-10 実データ検証で発見）: legacy works.json の mega-item を分解しなければならない。旧実装は journal/board 由来 event を projection の単一 UUID（または `workspace-<millis>`）へキーしたため、実環境の record が「1 item に数十 branch・千超 session が融合」した形状になっている（実測: 1 item に 2,329 events / 1,405 agents / 56 branches、develop を含む）。各 event は `execution_container.branch` を保持しているため、event 単位で canonical branch ID へ再キーする一度きりの分解（agents は session→worktree 対応で追随、冪等）を行い、分解後は branch ごとの Workspace に実 title / summary / sessions が表示されること。

- **FR-402**（2026-06-10 ユーザー検証指摘、旧番号 FR-394 は W-17 と衝突のため改番）: Workspace（branch）の Work / Session 表示は、works.json の record agents に加えて**マシンローカル session 台帳（`~/.gwt/sessions/*.toml`）から直接対応付け**なければならない。session TOML の `branch` を canonical 識別で照合し、`repo_hash` が当該プロジェクトと一致するもののみを対象とする（`repo_hash` 未保持の旧 TOML は誤 attach 防止のため対象外）。record agents と同一 session id は重複させない。wire payload 肥大（WebSocket eviction storm の増幅要因）を防ぐため、1 Workspace あたり registry 由来 agent は最新 8 件までとし、`session_agent_total` で全体数を別途運び、frontend は「+N more sessions」を表示する。Session の表示・Resume 可否判定は既存の `session_history` / `is_resumable_conversation` 契約に従う。

- **FR-403**（2026-06-10 ユーザー指示）: Workspace 一覧は更新日時の降順で並べなければならない。並べ替えキーは `max(record の updated_at, 表示 agents の updated_at)` とし、最近活動した branch（live agent を含む）が常に上位に来る。

- **FR-391**: branch / PR が base へ merge 済みで、その merge 時刻以降に新しい Work event も branch への新規 commit も無い Workspace は、「完了済み（Done 相当）」として自動分類しなければならない。PR の取り込みを確かめた作業は、FR-386 のとおり完了と記録する。Git だけで取り込み済みと分かった作業は、表示の分類だけを変え、記録はしない。merge 後に新しい Work event または branch 更新が検出された場合は、表示だけの完了分類を解除し Active/Paused の判定へ戻す。完了と記録した作業は branch の更新だけでは戻らず、開き直すか、続きの作業で書く。

### 2026-06-15 Update: Workspace cleanup live-agent guard follow-up (US-78)

#### Additional Functional Requirements (US-78)

- **FR-404**: `ActiveWorkItemView` は row-level cleanup candidate を後方互換フィールドとして運ばなければならない。

- **FR-405**: Row-level cleanup candidate は backend で生成し、同一 canonical branch/worktree に live Agent session がある場合は生成してはならない。

- **FR-406**: Work/Workspace surface は row-level cleanup candidate だけを Clean Up / Clean Up Merged の候補として扱い、`merged_into_base` と branch だけから cleanup candidate を frontend 合成してはならない。

- **FR-407**: Branch Cleanup execution の active-session guard は維持し、UI state が stale でも deletion を防がなければならない。

### 2026-06-10 Update: Launch/Resume transport 安定化と起動フィードバック（Phase W-17 / US-75〜US-77）

#### Additional Functional Requirements (US-75〜US-77)

- **FR-394**: Backend イベントに配信クラス（lossy / lossless）を定義しなければならない。`TerminalOutput` 等の高頻度ストリームは lossy、`launch_wizard_state` / 各種 error / 状態同期イベントは lossless とする。

- **FR-395**: per-client queue 溢れ時、lossy イベントは drop してよいが、クライアント切断（eviction）を行ってはならない。lossless イベントは確実に配送しなければならない。接続切断はプロトコル違反・長時間無応答等の最終手段に限る。

- **FR-396**: lossy drop が発生した pane は、収束後に snapshot 再送（クライアント要求またはサーバ判断）で表示一貫性を回復しなければならない。

- **FR-397**: 再接続時 frontend sync の terminal snapshot 一括送信を廃止し、分割配送またはオンデマンド取得に変更しなければならない。

- **FR-398**: `resume_workspace_agent` / `resume_branch_latest_agent` を送信する全 UI 経路は、送信時に pending 表示と多重送信防止を備えなければならない。Resume picker の optimistic close は廃止する。

- **FR-399**: WebSocket 切断中は明示的なオーバーレイを表示しなければならない。切断中の操作は明示的にブロックまたはキューされ、ユーザーに見えない形で消失してはならない。

- **FR-400**: `frontend_ready` ごとの全 worktree index status スキャン再起動を抑止しなければならない（進行中ジョブの再利用・クールダウン等。手段は plan で確定）。

- **FR-401**: Start Work / Resume の操作クライアントが当該フロー中に evict されないことを、出力バーストを再現する結合テストで保証しなければならない。

### 2026-06-15 Update: Session Resume / Workspace Continue separation (US-79)

#### Additional Functional Requirements (US-79)

- **FR-408**: Exact Session Resume は `session.worktree_path.exists()` だけで失敗してはならない。worktree path が無い場合でも session branch が local branch または `origin/<branch>` として存在すれば、`AgentLaunchBuilder` に working_dir を固定せず、既存 Launch materialization 経路に委譲しなければならない。

- **FR-409**: Exact Session Resume の候補一覧（Work/Workspace surface と Resume picker）は、session TOML が存在しても branch が local/origin のどちらにも存在しない場合、その Session を resumable として扱ってはならない。

- **FR-410**: Branch が materialize 不可能な場合のユーザー向け fallback は Workspace Continue / Launch であり、local machine に存在しない session/worktree path をユーザーに復旧させる前提のエラーを出してはならない。

- **FR-411**: Session TOML は machine-local persistence として扱い、`.gwt/work/events.jsonl` など version 管理対象の Workspace skeleton と混同してはならない。cross-machine 復元では Session history / conversation data / volatile runtime を復元しない（FR-389 維持）。

### 2026-06-19 Update: Agent resume pane status recovery (US-79 follow-up)

#### Additional Functional Requirements (US-79B)

- **FR-420**: Agent presets with an active agent session must compose visible window status from matching runtime hook state before stale PTY terminal state when the hook state is live (`Running`, `Waiting`, or `Idle`).

- **FR-421**: PTY `Error` / `Stopped` handling must not immediately drop active agent session tracking for Agent windows when a live session can still be reconciled by subsequent hook events.

- **FR-422**: Non-Agent process windows and Agent windows without active session ownership must keep existing PTY terminal status precedence.

- **FR-423**: Error detail storage must remain available for real process failures until a live hook state proves the Agent session recovered.

#### Additional Functional Requirements (US-80, US-81)

- **FR-412**: Launch Wizard の Start Work フローは、ブランチ作成前に初回プロンプト（作業内容）を記入する任意ステップを提供しなければならない。

- **FR-413**: 記入された初回プロンプトは、既存セマンティック索引（Issue 全状態 / SPEC / PR / Board）および新規 `works` scope に対して意味検索（multilingual-e5）クエリとして実行されなければならない。

- **FR-414**: advisory 結果は distance 閾値を適用し、strong match が存在しない場合は何も提示してはならない（誤検出ノイズ抑制）。

- **FR-415**: advisory はブランチ作成・Start Work 完了をブロックしてはならない。重複防止は PreToolUse のハードブロックや global tool lock にしてはならない（memory 2026-05-12 制約）。

- **FR-416**: advisory のヒット項目は最低限「既存 Work を Resume / 開く」「関連 Issue / PR を開く」「新規として続行（意図的分岐を記録）」のアクションを提供しなければならない。

- **FR-417**: 初回プロンプト記入ステップは常にスキップ可能でなければならず、スキップ時も Start Work は完了できなければならない。

- **FR-418**: 初回プロンプトをスキップした場合、起動後にエージェントが最初に `workspace.update` で intent（title_summary / current_focus）を設定した直後に advisory チェックを一度だけ再実行しなければならない。

- **FR-419**: 記入された初回プロンプトおよびエージェントが設定した intent は Work の document として保持され、`works` semantic scope に索引されなければならない（将来の検出材料／ループのクローズ）。

### 2026-06-19 Update: Workspace Attention Board (Phase W-18 / US-80)

#### Additional Functional Requirements (US-80)

- **FR-405**: Workspace window は Workspace 一覧を list/detail ではなく attention board として表示しなければならない。

- **FR-406**: Board lanes は v1 で `Needs Attention` / `Running` / `Paused` / `Closed` の 4 つに固定する。

- **FR-407**: Lane classification は Workspace/Work projection の事実から導出し、window placement を正本にしてはならない。

- **FR-408**: `Needs Attention` は明示シグナルのみで判定する。`blocked_reason`、blocked status、question/request/error/verification pending 相当の next action/status を対象にし、PR の存在だけでは判定しない。

- **FR-409**: Workspace card の主表示は attention reason、last signal、next action、agent/work summary とし、branch/worktree/PR は context metadata として下げる。

- **FR-410**: Workspace card の D&D は Work lifecycle / status / Board 投稿を変更してはならない。v1 では lane 内 reorder のみを許可する。

- **FR-411**: Agent terminal は Workspace board card へ常時 embed してはならない。Workspace card/detail は Launch / Resume / Focus の control integration を持つ。

- **FR-412**: 独立 Agent Kanban entry point は Workspace supervision の主導線から外す。既存 persisted Agent Kanban data は壊さず、互換・復元用に読む。

### 2026-06-19 Addition: Workspace row session isolation follow-up (US-82)

#### Additional Functional Requirements (US-82)

- **FR-424**: Workspace projection must validate existing row agents against the row branch/worktree before registry attach, dedupe, identity collapse, and cap logic run.

- **FR-425**: A known ledger branch/worktree mismatch must remove that agent from the row instead of relying on frontend filtering.

### 2026-06-21 Amendment: 非 agent Shell Work の一級化 (US-80) — PROPOSED

#### US-80: Start-Work Shell を Workspace の一級 Work にする (P1) — PROPOSED

- **FR-430**: Active Work projection ビューは Shell Work 行を描画しなければならない (agent color / current_focus / board refs は空で graceful degrade)。Shell Work 行は Agent 行と視覚的に揃え、`display_name` "Shell" で識別する。

- **FR-431**: Shell Work 行は Shell 専用の Resume を提供してはならない。代わりに標準 Launch 導線を提供し、そこから Agent を起動できなければならない。

- **FR-432**: Start-Work Shell の canvas ウィンドウ永続化 (`persist=false`) は変更してはならない。Work の永続は projection 側で担保し、再起動後に死んだ Shell ウィンドウを canvas に残さない。

### 2026-06-23 Update: 既存リモートブランチからの作業開始（Phase W-19 / US-83）

#### Additional Functional Requirements (US-83)

- **FR-440**: 既存リモートブランチからの作業開始は、新規 launch 関数を追加せず
  `resolve_launch_worktree_request`（`crates/gwt/src/launch_runtime.rs`）の既存 routing を
  正本として再利用しなければならない。入力ブランチは境界で `normalize_branch_name` により短名へ
  正規化し、`branch=<X>, base_branch=None, is_new_branch=false` で launch する。

- **FR-441**: 「ブランチ自体で継続」の semantic は、ローカル `<X>` が無い場合 `create_from_remote`
  （`git worktree add -b <X> <path> origin/<X>` ＋ `git branch --set-upstream-to`）で worktree を
  作成しなければならない。新規 `work/<timestamp>` を採番してはならない。

- **FR-442**: 重複・衝突時の振り分けは単一 Work/branch identity 契約（FR-332 / US-79）を再利用
  しなければならない: live Work あり→focus/Resume、ローカル branch あり worktree 無し→既存ローカル
  から materialize、origin のみ→create_from_remote。canonical identity は
  `canonical_work_branch_identity` で `<X>` / `origin/<X>` / `refs/remotes/origin/<X>` を 1 キーに
  collapse する。

- **FR-443**: 「Start Work / Open」対象ブランチの判定は pure 関数として `branch_list.rs` に置き、
  `list_branch_entries` の結果上で git spawn せずに評価しなければならない（view assembly での
  no-git-spawn 制約維持）。対象は origin remote のみ、保護ブランチ（main/master/develop）を除外、
  既に materialize/起動済みのブランチは Start Work 対象から外し focus/Resume 行として扱う。

- **FR-444**: 起動導線は 2 つ提供しなければならない: (a) Branches 一覧の eligible な
  remote-tracking 行に「Start Work / Open」を出し、既存 `open_launch_wizard { branch_name }`
  メッセージを再利用する。(b) Launch Wizard に「既存ブランチを開く」picker を追加し、新規
  `LaunchWizardAction::SelectExistingBranch { branch_name }` で `is_new_branch=false` へ切替える。
  両導線は同一の backend launch 経路へ funnel しなければならない。

- **FR-445**: リモートブランチ一覧の鮮度確保のための `git fetch origin --prune` は view assembly に
  含めず、Branches タブのユーザー起点 load action と Wizard picker open action でのみ
  spawned thread で実行しなければならない。launch 経路は backstop として再 fetch +
  `remote_branch_exists` 検証を行い、picker が stale でも安全に失敗/継続できなければならない。

- **FR-446**: 保護ブランチの起動拒否は UI フィルタ（advisory）と backend `is_protected_branch`
  拒否の二層で実装しなければならない。backend は UI フィルタを信用してはならない。

- **FR-447**: 本機能は origin remote のみを対象とし、他 remote（upstream 等）は対象外（Out of
  Scope）とする。

### 2026-06-23 Update: remote/local 表示抽象化（US-83 follow-up / FR-448〜FR-449）

#### Additional Functional Requirements (US-83b)

- **FR-448**: launch 導線（Branches 行の name/title/aria、Launch Wizard picker・meta）は branch 名から `origin/` 接頭辞を除いて表示しなければならない（display-only）。selection・cleanup keying・メッセージ payload は raw `entry.name` を保持し、backend `select_existing_branch` の origin/ 正規化に依存して wire 契約を不変に保つ。

- **FR-449**: scope ラベルは撤去し、リモートにのみ存在するブランチ（`start_work_eligibility == StartWork`）にだけ控えめな「remote」chip を表示する。local 行・local twin を持つ remote 行・保護 remote 行には chip を出さない。chip は status badge と区別される中立トーンとする。branch cleanup surface のデータプレーン（行選択 / execution_branch / upstream routing / 保護ブランチ local·remote ポリシー）は変更してはならない（SPEC-2009 cleanup 非破壊）。

### 2026-06-24 Correction: entry point (a) target surface 是正（US-83 / FR-444 改訂）

#### FR-444（改訂）

- **FR-444 (a)（改訂）**: 「既存リモートブランチから作業開始」は Workspace attention board の toolbar
  アクション「Open a branch…」+ remote ブランチ picker modal として提供する。picker で branch を選ぶと
  既存 `open_launch_wizard { branch_name }` を送り、wizard が continue-on-branch モードで開いて
  launch→`create_from_remote`（worktree が origin/<branch> を tracking、`work/*` 不生成）。
  branches-cleanup-surface.js（到達不能な Branches window）には実装しない。

- **FR-444 (b)（据置）**: Launch Wizard の「Open an existing branch」picker（reachable）。

- **FR-450**: Workspace picker の候補取得は専用メッセージ `RequestRemoteStartWorkBranches { id }` /
  `RemoteStartWorkBranches { id, branches }` で行い、backend が spawned thread で `fetch_origin`
  （FR-445）→ `eligible_remote_start_work_branch_names` を計算して返す（eligibility は backend 単一ソース）。

- **FR-451**: Workspace picker / Branches 行などの UI 配線変更は、実 UI を render する自動検証
  （Playwright E2E）で到達可能性を証明しなければならない。構造文字列アサートのみで「到達可能」と
  みなしてはならない（dead surface 実装の再発防止）。

### 2026-06-26 Amendment: Workspace Clean Up eligibility (US-84) — PROPOSED

#### Additional Functional Requirements (US-84)

- **FR-452**: Workspace cleanup eligibility は `merged_into_base` だけでなく、canonical base との差分がない `work/*` branch も対象にしなければならない。

- **FR-453**: `ActiveWorkCleanupCandidateView.reason` は `pr_merged` と `no_changes` を区別しなければならない。

- **FR-454**: live agent / live process は actual cleanup を引き続き block し、wire には後方互換 optional な `cleanup_blocked_reason` を返さなければならない。

- **FR-455**: Frontend は `cleanup_blocked_reason` がある Workspace に disabled `Clean Up` を表示し、tooltip / aria で理由を示さなければならない。

- **FR-456**: bulk cleanup は enabled `cleanup_candidate` のみを対象にし、merged/no-changes の両方に正しい `Clean Up Ready (N)` 表示を使わなければならない。

### 2026-07-12 Amendment: Workspace system-managed projection and explicit operation targets (Phase W-21 / US-85) — PROPOSED

#### Additional Functional Requirements (US-85)

- **FR-457**: Workspace identity は canonical branch とし、local branch / worktree、remote-tracking branch、commit済みWork eventの和集合から環境横断projectionを構築しなければならない。

- **FR-458**: local worktreeはWorkspaceの環境別materializationとして扱い、worktree有無によってWorkspace identityを分裂させてはならない。

- **FR-459**: remote-only WorkspaceをOverviewから除外してはならない。local runtime不在だけではlifecycleをPaused / Closedへ確定せず、Remote状態と取得済み事実を表示しなければならない。

- **FR-460**: Workspace自体へのcreate / rename / close / delete操作を公開してはならない。Workspace headerはpurpose、owner、branch、materialization、派生状態の表示に限定する。

- **FR-461**: 各Work viewは明示的なWork identity、lifecycle、closed timestamp、manual-close eligibilityとblock reasonを保持しなければならない。legacy Workspace-level lifecycle fieldはwire互換で受理してよいが、操作対象の決定に使用してはならない。

- **FR-462**: build lifecycleと現在Workを連携し、completeはDone、abortはDiscarded、terminal eventなしのagent停止はPausedとしてidempotentに記録しなければならない。対応するWorkが存在しないstandalone実行は互換的no-opとする。

- **FR-463**: 手動Done / DiscardはPaused Workに対する補助操作とし、live Workではbackend-owned reasonにより無効化しなければならない。

- **FR-464**: Work closeはWork履歴だけを変更し、worktree、local branch、remote branch、PRを削除してはならない。【注記（v2 r2）：タスク（Issue）の完了を契機とする片付けは Work close ではない。specs/workspace/worktree-cleanup.md が正本】

- **FR-465**: worktree cleanupはWork closeと分離し、対象pathを明示して既存cleanup eligibilityを通過した場合のみ実行しなければならない。

- **FR-466**: Workspace Overviewの操作は、Session行のResume、Work行のDone / Discard、branch欄のLaunch、worktree欄のClean Upへ配置し、Workspace headerへ変更操作を集約してはならない。

- **FR-467**: terminalなWorkspaceと同じcanonical branchでlaunchした場合、既存Workspaceへ新しいWorkを追加して派生状態を再計算しなければならない。

- **FR-468**: Remote Workspaceは同じ一覧に表示し、branchを対象とするOpen Locally / Launchのみを提供する。local worktreeが無い間はWork closeとworktree cleanupを提供してはならない。

- **FR-469**: 既存の保存済みWorkspace / Work event、remote-only row、legacy wire payload、feature/spec-*・work/issue-* branchをmigrationなしで読み込めなければならない。

#### 2026-07-14 Correction: live Work must not hide a distinct Paused Work

- **FR-470**: branch/worktree一致はWorkspace groupingの根拠であり、異なるagent Session由来のWorkを同一Workとして除去する根拠にしてはならない。live Workと同じbranch/worktreeにあるPaused Workでも、Sessionが異なれば独立child Workとして保持する。

- **FR-471**: history Workを既存rowとdedupeできるのは、exact Work IDが一致する場合、またはgit identityが矛盾せず同じagent Sessionを共有する場合に限る。同一Sessionのresumeは1 active rowへ統合し、異なるSessionはlive/pausedの組合せに関係なく保持する。

#### 2026-07-15 Correction: build lifecycle resolves the assigned current Work

- **FR-472**: `build.complete` / `build.abort` は、active build stateを所有するcurrent
  `GWT_SESSION_ID`について、canonical Project StateのAgent summaryに保存された
  `workspace_id`をcurrent Work IDとして最優先で解決しなければならない。

- **FR-473**: terminal eventの読書き先はsession metadataから解決したWork event rootとし、解決した
  Work IDがそのprojectionに存在し、かつnon-terminalな場合だけDone / Discardedを記録しなければ
  ならない。明示assignment先のWorkが未materializeならbuild lifecycleをactiveのまま失敗させる。
  assignmentなし、明示的なUnassigned、既にterminal、standaloneは成功no-opとする。

- **FR-474**: canonical Project Stateに明示的なassignmentがないlegacy sessionに限り、既存の
  `work-session-<session-id>`解決を互換fallbackとして維持する。明示assignmentとlegacy IDが異なる
  場合はassignmentを優先し、同一branchや同一sessionの推測で別Workを選んではならない。

#### 2026-07-15 Correction: terminal Work resists conflicting cross-worktree updates

- **FR-475**: 既に別 Work に所属する Session の event が、conflicting git identity を持つ Work へ
  attach しようとして拒否された場合、その event はstructured warning logへ記録し、通常の
  `WorkItem.events`へ追加してはならない。対象 Work のstatus、completed timestamp、title、intent、
  summary、owner、execution container、agent listを変更してはならず、未存在target IDからphantom
  Workを生成してはならない。特に terminal Work を Active に戻してはならない。

- **FR-476**: Done emit は「現在のprojectionがDone」である間だけidempotent no-opとする。正当な
  explicit lifecycle eventによって同じWorkが後から再開された場合、次のcompleteは新しいDoneを
  追記して再度terminal化できなければならない。Doneのままのretryは重複eventを作らない。

#### 2026-07-15 Correction: deterministic multi-source Work event intake

- **FR-477**: Project-level Work event intake must collect every changed local-worktree and fetched-origin source before mutating the Work projection, then fold the combined events in one globally timestamp-ordered deterministic stream. Source enumeration order must not decide which Work owns a Session.

- **FR-478**: A duplicate event may repair execution-container metadata only after the primary event with the same ID has been accepted into that Work. A rejected or terminal-skipped primary event and all of its duplicates must remain diagnostic-only and must not mutate projection state.

#### 2026-07-15 Correction: deterministic duplicate primary selection

- **FR-479**: When the same Work event ID appears in multiple changed sources, intake must group and order every copy deterministically before choosing the primary copy. Reversing source enumeration order must produce an identical acceptance/rejection decision and identical Work projection, including when source-derived execution containers differ.

- **FR-480**: Any change to multi-source folding or duplicate-primary semantics must invalidate pre-change source-context fingerprints exactly once so an existing cache cannot preserve the old projection ordering.

#### 2026-07-15 Correction: deterministic intake migration rebuild and strict incoming identity

- **FR-481**: Session attach conflict判定はincoming eventにgit identityがある場合、そのincoming execution containerを判定対象の正本としなければならない。既存target Workの過去containerとの一致によってincoming event自身のconflicting branch/worktreeを隠してはならない。incoming eventにidentityがない場合だけ既存target containerをfallbackとして使用してよい。

- **FR-482**: Multi-source fold semanticsのversionが既存intake stateと異なる場合、consumerはfingerprint差分取込ではなく、全てのreadable shared event sourceとmachine-local close logを一つのdeterministic streamとして再構築しなければならない。旧foldで誤適用されたsession、status、title、metadata、containerを新しい拒否規則で除去し、machine-local Done / Pause / Discard状態とeventless legacy Workは保持しなければならない。再構築成功後だけversionとsource fingerprintsを更新する。（注：既定の取り込み方式では、元を読み直さず、取り込み済みの出来事の控えから再構築する。正本は specs/workspace/work-history-intake.md FR-015。）

- **FR-483**: Source-context fingerprintはexecution containerの有無に関係なくfold semantics versionを含まなければならない。detached worktreeやcontainerを導出できないrefもversion更新時に一度だけ再評価する。

- **FR-484**: Session conflictでevent groupを拒否した場合、primaryを含む全copyをintake reportのskipped countへ計上しなければならない。単一拒否eventでもaccountingが0件になってはならない。

#### 2026-07-15 Correction: durable rebuild transaction and chronological duplicates

- **FR-485**: Machine-local `work-events-closed.jsonl` は terminal event だけでなく、Pause と同じ transaction で記録された Board reference 等の補助 `Update` event も含む正当な local lifecycle log として厳密に parse しなければならない。malformed JSON は rebuild を失敗させるが、valid non-close event を corruption として拒否してはならない。

- **FR-486**: Projection rebuild、normal intake、terminal writer は同じ project-scoped lock で `works.json` の read/fold/save と event-log append を直列化しなければならない。writer は event log を durability source として先に append し、その後 projection を保存する。append 失敗時に projection だけを進めてはならない。

- **FR-487**: Version rebuild は shared source が存在しない場合でも、non-empty machine-local lifecycle log だけから missing projection を復旧できなければならない。close log の read と rebuild fold は lock acquisition 後に行い、並行 writer の Done / Pause / Discard /補助Updateを失ってはならない。

- **FR-488**: 同一 event ID の copy は global timestamp順を壊して一括前倒し処理してはならない。同一 timestamp/rank のcopyだけをdeterministic tie groupとして扱い、後時刻のcopyは中間event適用後のprojectionに対してduplicate repairまたはconflict rejectionを評価しなければならない。

- **FR-489**: Rebuild前のeventless legacy Workとshared/local fold後のWorkが同じIDの場合、legacy rowを破棄してはならない。legacy rowのterminal/discarded state、title、owner、summary、metadataを保持し、再構築したevent history、agent、execution container、Board/related referenceを重複なく統合しなければならない。

#### 2026-07-15 Correction: complete project-scoped transaction boundary

- **FR-490**: Version rebuild は local worktree の shared event source を project-scoped lock 取得後に再読込しなければならない。source discovery後かつlock取得前にwriterがappend/saveしたeventを古いsnapshotで上書きし、一時的にprojectionから消失させてはならない。

- **FR-491**: Done / Discard の対象存在確認、terminal idempotency判定、event batch適用、durable append、projection saveは同じproject-scoped lock内の単一transactionで行わなければならない。並行closeはeventを重複させず、対象Workがtransaction時点で存在しない場合はphantom Workを生成しない。

- **FR-492**: Eventless legacy metadata overlayはlegacy snapshot時点までの値だけを補完し、そのsnapshotより新しいlifecycle eventを上書きしてはならない。新しいDone、Discard、explicit status reopen、title/owner/summary更新はfield semanticsに従ってlegacy snapshotへ適用し、provenanceは保持する。

- **FR-493**: PauseとそのBoard reference Update群は一つのevent batchとして、一度のlock acquisition、projection fold、durable append、projection saveで記録しなければならない。途中で別writerを挟まず、成功時は全eventが同じprojection revisionへ反映される。

- **FR-494**: Legacy `works.json` migrationは同じproject-scoped lock内でcanonical projectionの存在を再確認してから保存しなければならない。並行writerが作成した新しいcanonical projectionを古いlegacy snapshotで上書きしてはならない。

- **FR-495**: 同一SessionのAgent summaryが複数存在する場合、assigned Work resolverは最大`updated_at`のrowをcurrent stateとして選択し、そのrowがUnassignedならolder assignmentへfallbackしてはならない。同時刻はprojection内の後勝ちでdeterministicに解決する。

#### 2026-07-15 Correction: crash-retry exactness and immutable legacy cutoff

- **FR-496**: Terminal writerはproject lock取得後、machine-local lifecycle logにappend済みだがprojectionへ未反映のeventを厳密に回復してから対象存在とterminal stateを判定しなければならない。append成功後のprojection save失敗を再試行しても、異なるIDのDone / Discardを重複追記せず、durable eventをprojectionへ一度だけ反映する。

- **FR-497**: Legacy metadata overlayは元のeventless snapshot cutoffを`updated_at`とは独立したimmutable metadataとして永続化しなければならない。rebuildで新しいheartbeatを適用してもcutoffを進めず、後から発見されたcutoff後かつheartbeat前のmetadata/lifecycle eventを再生しなければならない。

- **FR-498**: Multi-event writer batchはall-or-nothing acceptanceとする。任意のeventがSession conflict等で拒否される場合、同batchのPause、Board reference、その他eventを一件もappend/saveしてはならない。

- **FR-499**: Rebuildでlock内再読込したmutable shared sourceについて、intake stateへ保存するfingerprintは実際にfoldしたcontentと一致しなければならない。lock前snapshotのfingerprintを保存して次回の不要な再取込を発生させてはならない。

#### 2026-07-15 Correction: complete historical replay and writer serialization

- **FR-500**: A successful semantics-version rebuild must replace the intake source-fingerprint map with only the source bytes actually folded in that transaction. A source that was unreadable during rebuild must not retain an old current fingerprint; when it becomes readable again with unchanged bytes, the next intake must re-evaluate it.

- **FR-501**: Incremental intake must be independent of source arrival time across runs. Newly discovered events must be deterministically re-folded with the accepted historical event ledger, so an earlier canonical Session owner discovered after a later conflicting event produces the same projection as simultaneous discovery.

- **FR-502**: Every production mutation of `works.json`, including legacy multi-branch decomposition and resume-owner repair, must execute under the same project-scoped transaction lock used by intake and lifecycle writers. A repair or migration must not overwrite a concurrent newer projection.

- **FR-503**: Durable lifecycle recovery must replay the accepted projection history and every missing machine-local event in deterministic chronological order. A later persisted heartbeat must not cause an earlier append-success/save-failure Done or Discard to be skipped or duplicated.

- **FR-504**: First-use migration of the repo-local shared event log must execute under the project-scoped transaction lock and recheck the destination inside that lock. Concurrent first writers must not copy an old legacy log over a newly appended event.

- **FR-505**: Current Session assignment resolution and assigned Work terminalization must be one linearizable project-state transaction. Current-projection writes that can change assignment must share the same lock; a concurrent reassignment may linearize before or after completion but must never cause completion to close a stale Work selected outside the transaction.

#### 2026-07-15 Correction: crash-safe transaction recovery and monotonic projections

- **FR-506**: Split-root Workspace state transactionは、両rootから探索可能なcoordinator markerを最初に永続化し、各root markerと同一transaction payload、transaction ID、current/Work precondition fingerprintを共有しなければならない。通常のcurrent writer、Work writer、migration/repair writerはmutation前にpending transactionを回復し、後続の正当なwriteをprecondition不一致で上書きしてはならない。cleanupはlocal markerを先に、coordinator markerを最後に削除する。

- **FR-507**: Pending transactionのJSONが破損している場合はmarkerをquarantineして明示的に失敗し、次回retryを永久にblockしてはならない。event/journal JSONL末尾がnewline未完了のpartial recordである場合は、最後の完全なnewline境界までrepairしてからtransaction eventをexactly onceでappendしなければならない。

- **FR-508**: Semantics-version rebuildは、全source discoveryとlock内source readが完全に成功した場合だけprojection、version、source fingerprint mapを置換しなければならない。発見済みsourceがunreadableまたは途中で消失した場合はrebuild全体をdeferし、既存history/state/version/source mapをbyte-equivalentに保持して次回retry可能にする。

- **FR-509**: 同一Sessionを参照する全consumerは最大`updated_at`、同時刻は後勝ちのrowだけをcurrent stateとして使用し、older assignmentへfallbackしてはならない。Board milestoneはprovenance referenceを保持する一方、entryがcurrent Agent rowまたはtarget Workの`updated_at`より古い場合、projection/Work stateを巻き戻したり新しいWork eventをemitしてはならない。Agent自身のmonotonic stateはtarget Work cutoffとは独立して更新する。

- **FR-510**: Intake reportの`applied`は、timestamp、kind、provenance、source-derived containerが異なる同一event ID copyについて一つのaccepted/repaired logical eventとして一度だけ計上しなければならない。valid provenance copyは保持し、incremental intakeとfull rebuildのprojectionおよびaccountingを収束させる。

- **FR-511**: Legacy current/journal/work-items、repo-local event log、multi-branch decomposition、resume-owner repairを含む全migration/repair pathはread-before-writeからproject-scoped transaction lock下で実行し、canonical writerが作成した新しいstate/logを古いsnapshotで上書きまたはtruncateしてはならない。

- **FR-512**: `build.complete` / `build.abort` はcorrupt Session metadataまたはcorrupt canonical Project Stateをlegacy fallbackで隠してはならない。明示assignment先のWorkが未materializeなら失敗してbuild lifecycleをactiveに保持し、既にterminalならidempotent successとする。最新rowがUnassignedの場合はolder assignmentやlegacy Workをcloseせず成功no-opとする。

#### 2026-07-16 Post-merge correction: projection recovery and lifecycle exactness

- **FR-513**: Authoritative Work event rebuild must recover a syntactically corrupt `works.json` from the complete readable shared and machine-local event sources without hiding unrelated filesystem I/O failures. The ingest orchestrator must treat a projection parse failure as a rebuild requirement even when source fingerprints and the fold version are current. A rejected same-ID copy must not permanently suppress a later chronological copy that is valid against the then-current Session ownership.

- **FR-514**: Split-root transaction coordinators must live in a known writable GWT state directory discoverable from either writer, including roots whose only common ancestor is the filesystem root or which reside on different Windows volumes. Resume-owner repair must lock both current and Work projections; terminal wrappers must migrate legacy Work items before first close; durable lifecycle recovery must repair an incomplete JSONL tail before strict replay.

- **FR-515**: Equal-timestamp duplicate Session rows must use a stable row-content tie-break independent of vector order. `discarded_at` must retain the earliest Discard timestamp. Split-root Agent repair timestamps must be monotonic against wall clock, both Agent rows, and the projection timestamp. A Board entry older than the target Work cutoff may retain provenance but must not update Agent focus, status, or timestamps.

- **FR-516**: Cleanup completion must mutate only an existing current projection under one lock and must not recreate a deleted projection or hide corrupt data as absence. Direct `workspace.join` must persist a Claim event that survives Work refold. `build.complete` is idempotent only for an already-Done assigned Work and `build.abort` only for an already-Discarded assigned Work; the opposite terminal kind is a conflict that leaves build state active.

#### 2026-07-16 Independent re-review: fail-closed recovery boundaries

- **FR-517**: A writer that waits for the project lock must rediscover pending transaction coordinators after lock acquisition. A coordinator created while the writer was waiting must be recovered before the waiting operation runs, including coordinator-only split-root transactions that require a second lock-acquisition pass.

- **FR-518**: Work projection JSON decode failures must retain a structured distinction between malformed JSON and syntactically valid but incompatible schema. Only malformed JSON may be replaced by an authoritative event rebuild; incompatible schema and filesystem I/O errors must fail closed without modifying the projection or intake state.

- **FR-519**: An existing-only current projection mutation must never run legacy migration. If the canonical projection was deleted, a remaining legacy projection must not recreate it or produce a stale broadcast.

- **FR-520**: Split Agent repair must assign a timestamp strictly later than every compared canonical/split timestamp so the repaired duplicate remains the deterministic latest row after mutable fields change. Timestamp overflow must fail without persisting a partial repair.

#### 2026-07-16 Final independent review: non-destructive compatibility boundaries

- **FR-521**: Canonical current projection cleanup must be durable when a legacy current projection remains. A later normal load must not remigrate deleted cleanup state; cleanup must atomically remove or invalidate the corresponding legacy source without deleting any Git branch, worktree, Workspace, Work history, Issue, or SPEC record.

- **FR-522**: General existing-projection mutation must retain legacy migration compatibility for PR metadata synchronization and split Agent repair. Migration-free mutation must be an explicit cleanup-only operation rather than a global semantic change to existing mutation callers.

- **FR-523**: Work projection writes must not silently discard additive unknown fields at the top level or in nested Work/event records. A syntactically valid projection containing unknown schema data must fail closed without changing projection bytes or intake state unless unknown data is explicitly preserved across the round trip.

- **FR-524**: Pending state transaction recovery must distinguish malformed markers from syntactically valid incompatible/future markers and filesystem I/O failures. Existing malformed-marker quarantine remains recoverable, while incompatible/future or unreadable markers must remain in place and stop the writer before any projection mutation.

- **FR-525**: A Work must not be accepted as both Done and Discarded. New conflicting terminal events must preserve the first terminal state, and build finalization must reject any ambiguous legacy dual-terminal projection rather than treating either completion or abort as successful.

### 2026-07-26 Phase W-24 UI correction (US-91)

#### Functional requirements

- **FR-572〜FR-579:** Separate conversation, Session, generation, binding, and capability identity;
  maintain an append-only owner ledger; use an owner-leased prepare/activate/abort operation; enforce
  current-binding mutation fences; keep terminal predecessors immutable; make retries idempotent and
  evidence generation-scoped.

- **FR-580〜FR-586:** Use Operator tokens/shared layout primitives for the Work detail action rail,
  preserve clear producing/destructive/inspection hierarchy, keep diagnostics secondary, and unify
  empty Session guidance at Work scope without hiding Continue work.

- **FR-587〜FR-592:** Import valid legacy Blocked authority before successor preparation, reconcile
  Prepared/Activated/Aborted from durable state, preserve candidates until durable abort proof, and
  repair activated publication exactly once after restart or response loss.

- **FR-593〜FR-595:** Authenticate PR and Host mutations from exact durable authority, terminalize
  genesis publication failures without an Active ghost, and enumerate only pending recovery records
  with bounded settled-history cost.

- **FR-596〜FR-597:** Validate Session-declared repository/root identity against the actual canonical
  repository before mutation; make candidate cleanup retryable; preserve the last durable Session
  record when atomic replacement fails.

- **FR-598:** Durable Session metadata is an optional exact-resume/configuration seed, not a prerequisite
  for Work continuation. Prefer an exact Session when present; otherwise launch normal mode from
  authenticated projected owner/container plus latest canonical non-Shell agent and host defaults,
  always with redacted Handoff Context and the same transactional boundaries.

- **FR-599:** Continuation owner parsing and recovery are fail-closed and canonical: explicit owner kind
  must match generation authority, branch and path conflict independently, branch aliases normalize,
  Session filename and embedded identity must match exact project/worktree/branch/owner/agent, final
  activation revalidates the Work tuple, and durable Prepared candidates are discoverable without
  process-local memory.

- **FR-600:** Continuation cleanup and repair require the full non-secret Session binding identity
  (including ledger head) and the expected pre-activation capability epoch. Durable Session discovery
  authenticates the exact WorkAgentRef and repository anchor before using its settings. Successor and
  takeover activation/repair serialize through a worktree-global current-owner CAS before the
  owner-scoped ledger CAS, so a stale owner cannot republish over a newer owner.

- **FR-601:** Activated reconciliation must validate the exact candidate binding and capability epoch
  before repairing generation or Work publication, then revalidate after repair. Durable Session
  discovery requires an explicit exact non-Shell WorkAgentRef identity and the canonical worktree
  branch. Host launches for built-in Agents must probe direct-runner health before dispatch; when the
  direct runner is unusable, a healthy supported package runner is selected by a bounded probe of the package-runner executable itself, without pre-executing or downloading the cold target package and without weakening model,
  permission, runtime, environment, or continuation arguments. Failure to find a healthy runner aborts
  the Prepared continuation and returns an actionable launch failure without publishing Active state.

### 2026-07-29 Addendum: Delivered Work Inspection and Pre-materialization Host Contract

#### Functional requirements

- **FR-602:** AppRuntime must carry an explicit launch intent that distinguishes Inspection from producing follow-up before any Work or execution API is called. Closed + zero-source + no explicit follow-up resolves to Inspection.

- **FR-603:** Host contract preflight must be authenticated, side-effect-free, schema/versioned, and ordered before genesis/successor preparation, durable Session execution binding, Work publication, capability issuance, and obligations. Existing post-activation probes remain defense in depth.

- **FR-604:** Explicit follow-up must retain the same owner and conversation continuity while creating a fresh generation/Work. It must not reopen GitHub and must refuse materially different unowned scope.

- **FR-605:** No Action recovery must use exact Session identity, execution binding, owner, repository/worktree anchor, zero-source proof, and provisional Work identity. Cleanup must be compare-and-swap safe and preserve replacements and every predecessor byte.

- **FR-606:** Inspection and mismatch diagnostics must remain responsive, use the Operator Design System, display English user-facing text, and expose no raw credentials, capability tokens, or provider payloads.

### 2026-07-29 Addendum: Resume as Producing Continuation

#### Functional requirements

- **FR-607:** Resume and Continue must invoke the shared continuation coordinator through the exempt authenticated operation. UI, launch, and startup paths must not create, repair, or promote writable authority directly.

- **FR-608:** The continuation outcome is a stable typed union of `rebound_current` and `successor_created`. `rebound_current` is valid only for the exact current Active authority; terminal or foreign-owned authority must use the existing successor prepare/activate transaction.

- **FR-609:** A successful Resume must leave one current writer, stale the predecessor binding when a successor is created, persist takeover audit evidence, and pass read-after-write validation before reporting success. Reusing provider conversation identity never bypasses generation, binding, capability, or owner checks.

### 2026-07-29 Addendum: Build Lifecycle Materialization Preflight and Orphan Abandonment

#### Functional requirements

- **FR-610:** `build.start` must classify managed applicability before writing build state. Managed Execution requires a side-effect-free Work materialization preflight; env-less legacy and standalone callers retain the existing compatibility behavior.

- **FR-611:** The managed preflight must authenticate the exact Session, repository/worktree, branch, owner generation, binding, current Work identity, and execution container. It must run before build-state persistence and must not update Work, journal, settlement, verification, or execution records.

- **FR-612:** Start refusal must return a stable typed diagnostic containing the current reason, retryability, and reachable recovery operation. `workspace.ensure` is returned only for Work registration/materialization failures; stale binding, incompatible Host, or unavailable authority must name their actual update, continue, or relaunch recovery.

- **FR-613:** Existing orphan recovery must be agent-reachable through explicit `build.abort` and must require an active record whose owner and Session exactly match the caller. Recovery may finalize the local record only after a proven zero-mutation rejection. It must preserve the inactive record and recovery reason for audit and must never synthesize a Work close event.

- **FR-614:** `build.complete` and every ambiguous, corrupt, foreign, opposite-terminal, or transport-unknown path remain fail-closed. The blocking-gate acceptance bundle must include invalid-state rejection, reachable recovery, diagnostic visibility, valid managed success, standalone compatibility, foreign-authority refusal, and unknown-outcome refusal tests.

### 2026-08-01 Addendum: Launch Work Publication and Durable Session Recovery

#### Functional requirements

- **FR-615:** Producing Start Work must publish the current projection and WorkItems projection under
  the repository project identity, plus the tracked event at the exact linked-worktree root, through
  one split-root state transaction before launch readiness. WorkItems remains one repo-global SOT even
  when publication originates in a linked worktree; a worktree-specific secondary WorkItems SOT is
  forbidden. Publication errors must enter the existing genesis rollback/visible failure path; no
  warn-and-continue path may leave a ready unmaterialized Session.

- **FR-616:** `workspace.ensure` may bootstrap a missing Host projection only from the exact durable
  Session after validating structural execution binding, canonical repository/worktree/branch,
  linked owner, and agent identity. The canonical Work id is derived from those validated facts, not
  from fuzzy candidate selection.

- **FR-617:** Recovery must migrate legacy repository-scoped current/WorkItems state and the exact
  worktree-scoped tracked event under the established split-root transaction contract, then commit
  current, repo-global WorkItems, and the tracked event atomically. Migration must not derive a second
  WorkItems authority from filesystem topology. Retry after response loss must be idempotent.

- **FR-618:** Recovery must fail closed before mutation for owner mismatch, malformed binding,
  projection identity mismatch, any noncanonical Session attachment, ambiguous state, or unsupported
  Docker bootstrap. Docker compatibility is limited to validation of an exact existing assignment.
  Recovery must never reassign an existing Session or invent a Split event.

- **FR-619:** The authenticated Workspace bridge must preserve HTTP status and machine-readable error
  code/reason to the caller. Only a typed ensure-required rejection is a proven zero-mutation
  compatibility condition. Before one local bound continuation, the caller must reload and revalidate
  the exact durable Host Session and current execution binding; the writer must revalidate that binding
  inside its commit boundary. The original request may be applied at most once. Docker, malformed or
  non-matching responses, every other 409 reason, unavailable or interrupted transport, and invalid or
  mismatched success receipts remain Host diagnostics and must not trigger a local mutation.

### 2026-08-02 Addendum: Rolling Host Work Terminalization Reconciliation

#### Functional requirement

- **FR-620:** Managed build terminalization must validate Host receipts against a pre-request exact
  canonical authority snapshot. A schema-valid no-write Host outcome may authorize one exact-Work
  local continuation only for a durable Host Session whose current execution binding is unchanged.
  The continuation must revalidate the target and binding inside the canonical terminal transaction,
  preserve opposite/ambiguous terminals, and never modify the stale legacy WorkItems scope. Host
  `Emitted` without exact matching canonical readback, unknown transport, invalid receipt, Docker, stale binding, target replacement, and
  missing exact authority must not trigger local mutation or build finalization.

### 2026-08-02 Addendum: Legacy Agent Identity Canonicalization

#### Functional requirement

- **FR-621:** `workspace.ensure` is the sole legacy Agent identity migration boundary. It may resolve a
  stored built-in display name or registered alias through the typed Agent registry only when it equals
  the durable Session Agent; it must rewrite accepted Current and WorkAgentRef values to the canonical
  command identity inside the existing split-root transaction. Generic case-insensitive comparison is
  forbidden, Custom Agent identity remains case-sensitive, and all downstream mutation and terminal
  authority comparisons remain strict.

### 2026-08-03 Addendum W-31: Workspace Operation-Local Governance Outcomes and Exact Unbound Recovery

#### Functional requirement

- **FR-622:** Session/Workspace recovery must expose additive operation-local effect, cause, fingerprint, retryability, state/generation, audit, and prerequisite-probe metadata defined by SPEC #3393/#3248 while preserving each existing operation outcome. Diagnosis and execution must share the same side-effect-free precondition evaluators for continue, repair, adopt, reopen, workspace update, and workspace ensure; only evaluator-success candidates enter `available_recoveries`. An exact durable Session with both owner link and binding absent may enter a successor continuation only when all repository/runtime identities match and trusted ECR/ledger supplies the owner and predecessor. Under the existing lease/CAS order, successor prepare, Session owner/binding installation, activation, capability update, and read-after-write validation are one recovery transaction; any failure leaves Session, ECR, pointer, ledger, capability, and Work bytes unchanged. Historical continuation audit validation must use the recorded immutable ledger prefix and writer rather than current live authority. PR #3419 built-in identity canonicalization, Custom ID case sensitivity, strict downstream authority comparison, and no-local-fallback remain unchanged. A workspace bridge/projection/receipt infrastructure failure may be classified locally but must not be promoted into an unrelated global deny.

### 2026-08-05 Addendum W-32: Defunct Active Continuation and Capability-Epoch Safety

#### Functional requirement

- **FR-623:** Defunct Active recovery must be owned by the shared continuation coordinator and retain
  FR-607's prohibition on direct launch/startup authority mutation. The coordinator must validate the
  trusted owner ledger, exact current generation/binding, producing Session identity, capability
  epoch, launch-recovery handshake, takeover state, and liveness proof under the canonical lease/CAS
  order; then it may settle the exact predecessor and prepare at most one successor with durable
  audit and readback. Launch, Issue Monitor, and SessionStart adapters may only request and consume
  the typed coordinator outcome. Runtime status events must carry a process-local PTY incarnation and
  be rejected before any Session, capability, Work, cache, or projection mutation when that
  incarnation is no longer current. Terminal Session publication must write exact epoch runtime proof
  before mutable Session metadata, and capability claims must write an exact pre-issuance recovery
  receipt before a claimed epoch can become visible; every partial state must be retryable or
  classifiable after restart. Unknown, malformed, foreign, mixed-version-unsafe, or stale evidence
  remains fail-closed, and sequential or concurrent duplicate requests must not rotate capability or
  issue more than one winning token for one coordinator operation.

### 2026-08-12 Addendum W-33: Conflict-Free Tracked Work Event Shards

#### Functional requirement

- **FR-624:** New tracked Work events must be stored as one newline-terminated event per immutable
  file below `.gwt/work/events/`. The filename must be the lowercase SHA-256 digest of the exact
  event ID plus the `.jsonl` suffix, so arbitrary legacy-compatible IDs cannot escape the store and
  the same identity always resolves to the same path. Creation must be atomic: an existing
  byte-identical shard is an idempotent replay and an existing divergent shard is rejected without
  mutation. `.gwt/work/events.jsonl` remains a frozen read-only compatibility source and must never
  be deleted, truncated, reformatted, or appended by the new writer. Local and remote intake must
  discover both sources, preserve unknown valid event bytes, deduplicate by event identity, and
  defer authoritative rebuild when any discovered source cannot be read. Transaction recovery and
  settlement must retain old marker/receipt compatibility while proving persistence and upstream
  reachability from the exact new event shard. Generated coordination guidance, repository tracking
  policy, cleanup safety, and secondary indexing must describe and enforce the same contract. No
  custom merge driver or privileged merge bot may be required for independent new event delivery.

### 2026-08-13 Addendum W-34: Manual Launch Generation Handoff

#### Functional requirements

- **FR-625:** Manual Issue-backed launch must obtain a typed, side-effect-free disposition before
  pane materialization: genesis, existing Completed/Blocked successor, exact-terminal auto-successor,
  exact-live confirmation, or conflict/unknown. The coordinator is the sole writer for Active
  predecessor settlement and successor preparation; launch/wizard adapters consume typed outcomes
  and the existing SessionStart finalizer. The final mutation must revalidate exact owner, generation,
  binding, Session, capability epoch, local runtime incarnation, handshake/takeover absence, and
  user-intent snapshot under the canonical lease/CAS order. A live predecessor cannot be fenced
  while its process remains running. Unknown, remote, or changed evidence remains fail-closed.

- **FR-626:** The Launch Wizard must reuse the shared modal shell, WAI-ARIA dialog contract, Operator
  design tokens, and existing focus action. Live-holder confirmation exposes Stop-and-start, Move,
  and Cancel in English, performs no speculative pane creation, and reports holder identity plus
  unavailable-action reasons. The manual policy is represented by a typed launch origin/intent and
  cannot be inferred by Issue Monitor, startup, Resume, or Continue Work adapters.

### 2026-08-13 Correction W-33b: Bucketed and Fixed-Spawn Work Event Shards

#### Functional requirement

- **FR-627:** The canonical new-event path must be
  '.gwt/work/events/<digest[0..2]>/<full-lowercase-sha256>.jsonl'. The one-byte digest bucket creates
  at most 256 first-level directories and avoids an unbounded flat directory without introducing a
  sparse two-level directory tree. Readers must retain immutable compatibility for both the legacy
  '.gwt/work/events.jsonl' monolith and W-33's already-produced flat
  '.gwt/work/events/<full-digest>.jsonl' shards; no new writer may append to the monolith or create a
  flat shard. Local/ref/Python discovery, generated exclude rules, cleanup/index policy, transaction
  recovery, and settlement must accept the same canonical layout and reject wrong-bucket or
  filename/payload mismatches. Fetched-ref enumeration must use one 'for-each-ref', at most one
  'cat-file --batch-check', and at most one 'cat-file --batch' process for legacy and shard objects
  together; it must not spawn per-ref or per-shard Git processes. Repeated intake must not decode
  byte-identical blob content once per ref, and a first-run repository with no Work event store must
  preserve any existing projection.

### 2026-08-15 Update: Issue Related Work Resume request identity and recoverable feedback (Phase W-35 / US-94)

#### Additional Functional Requirements (US-94)

- **FR-628**: Issue / Knowledge Related Work の Resume producer は canonical な operation
  identity を生成し、pending key と outbound request の双方へ同じ identity を渡さなければならない。

- **FR-629**: Resume failure の受信は Resume picker の開閉状態に依存せず pending を settle し、
  Knowledge / Issue Related Work を再描画し、sanitized な失敗理由を可視 feedback で示さなければならない。

- **FR-630**: launch pending state の変化は Knowledge / Issue Related Work も再描画し、timeout
  cleanup 後に stale な pending label を残してはならない。

- **FR-631**: request identity validation に失敗した outcome は continuation replay cache に
  保存してはならず、既存 binding を上書きしたり waiter を消費したりしてはならない。valid
  identity の replay と conflict semantics は変更してはならない。

### 2026-08-21 Addendum W-36: Primary-Agent Work Terminal Authority and In-Place Recovery

#### Functional requirements

- **FR-632:** Agent-reachable Work terminal mutations must validate an operation-local primary-actor claim against the durable Session provider identity before any side effect. Matching `GWT_SESSION_ID`, cwd, branch/worktree, owner, execution binding, or Host bearer without matching primary-actor evidence is insufficient.

- **FR-633:** The primary-actor fence applies to terminal intent only. Existing same-Session nonterminal helper updates remain valid, and trusted user/Host lifecycle origins retain their distinct authority. Provider-native actor data may be used transiently for comparison but raw identifiers must not be stored in tracked Work events, logs, receipts, diagnostics, or user-visible output.

- **FR-634:** `workspace.update` Done, `build.complete`, `build.abort`, and every other agent-reachable Work terminal writer must use the same terminal-authority validator. A terminal intent must not remain on the ordinary sparse-update authorization path.

- **FR-635:** New terminal Work events must carry additive non-secret provenance sufficient to identify the source operation, authority class, and execution generation. Legacy terminal events remain readable and report source `unknown`; rolling readers must accept the additive fields before new writers depend on them.

- **FR-636:** Terminal-target refusal must preserve a stable typed code and structured details across local, Host bridge, and JSON-envelope boundaries. Details must identify the exact current terminal event and advertise `workspace.reopen` only when the same Active Execution authority can actually reach it.

- **FR-637:** `workspace.reopen` must require the exact active Session/generation, primary-actor evidence, a non-empty reason, and an observed Done event id. It must append one explicit Active Resume event through the canonical split-root transaction, use compare-and-swap revalidation, be idempotent after response loss, reject Discarded Work, and never mutate Execution authority.

- **FR-638:** `workspace.ensure` remains limited to materialization and identity canonicalization. It must not implicitly reopen terminal Work merely because an Execution generation is Active.

- **FR-639:** Canonical coordination guidance and generated Claude/Codex assets must distinguish primary agents from delegated helpers: helpers return findings only and must not invoke Session-bound lifecycle or delivery operations; the primary agent performs terminal Work update, build/execution settlement, PR mutation, commit, and push.

### 2026-08-24 Addendum W-37: Startup Defunct Active Generation Reaper

#### Functional requirements

- **FR-640:** The coordinator must enumerate trusted `execution-owners/owner-*` ledgers once per deduplicated repository trusted root. It must validate entry shape, owner identity, ledger integrity, current generation/head, effective status, and worktree binding. Root or entry `NotFound` is absence/concurrent disappearance; every other enumeration/read/parse/integrity error is an owner- or root-scoped fail-closed outcome and must not stop other roots.

- **FR-641:** Holder liveness must reuse the exact Session/runtime identity model: durable Session identity, execution binding, runtime incarnation, host and child start times, runtime sidecars, and process evidence. A missing durable Session may be stale only after its path and runtime evidence are rechecked under the canonical lease; a path that exists but cannot be read or resolved is Unknown. Legacy generation compatibility is allowed only when no rotated epoch evidence exists. Provider identity, age, or UI status alone must not settle a generation.

- **FR-642:** Active→Blocked mutation must be performed only by a shared execution/continuation coordinator using the canonical global→owner→Session lease/CAS order and exact readback. The startup adapter may request and consume typed outcomes but must not write authority directly. The transaction appends one hash-chained lifecycle audit and repairs only its own deterministic ledger-first partial write. It creates no successor and mutates no Work, pane, runtime Session, capability, claim, or unrelated owner.

- **FR-643:** Startup ordering must be durable fresh-launch recovery → exact startup restore candidate selection/protection and spawn admission → batch reaper completion → Issue Monitor/PM queue dispatch. A protected restore holder remains Active so SPEC #1921 exact relaunch can reuse the same generation. Per-owner failure is warning/diagnostic only and startup continues; a reaper must never reopen an already Blocked owner.

- **FR-644:** A fixed startup snapshot or runtime index may prefilter candidates, but every write must revalidate the canonical owner/current generation/head, effective Active projection, holder binding, runtime evidence, protection set, handshake, and Prepared transaction under lease. The scan must be bounded by owner count, avoid repeated worktree-wide traversal, emit a duration/outcome summary, and support at least 125 owners without an unbounded process or filesystem-scan multiplier.

### 2026-08-25 Addendum W-38: Portable Tracked Worktree References

#### Functional requirements

- **FR-645:** The tracked shard writer must canonicalize a cloned durable representation before
  serialization. An exact owning worktree root becomes `.`; absent paths remain absent. The original
  event used by machine-local projection state must not be mutated.

- **FR-646:** Path classification must recognize POSIX roots, Windows drive paths with either slash
  form, and UNC-style roots independent of the operating system running the test. A host-absolute
  path outside the owning worktree and a relative path containing root or parent traversal components
  must fail before publication.

- **FR-647:** Local shard/manual-rebuild and project intake readers must resolve only the new portable
  reference against explicit source worktree context. Fetched-ref readers without a local root must
  remove the unresolved path and retain branch identity. Historical absolute references must remain
  accepted without normalization or source rewrite.

- **FR-648:** Immutable create-only and divergence semantics remain in force. A same-id historical
  shard whose decoded event differs from the new candidate only by the equivalent old absolute versus
  portable worktree reference is an accepted idempotent retry without rewriting either representation;
  every other field divergence remains rejected. No new write may produce the old bytes. The legacy
  monolith remains a read/migrate-once compatibility source and receives no new active Work event.

### 2026-08-27 Addendum W-39: GC-Resilient Generation Publication Recovery

#### Functional requirements

- **FR-649:** Fresh linked-owner launch must invoke one explicit publication-recovery preflight before its first strict current-binding read. The preflight is a no-op when no owner ledger exists or strict authority is already healthy.

- **FR-650:** Publication recovery must hold the canonical worktree-global then owner lease order, validate owner-ledger integrity, current generation, exact worktree binding, and foreign worktree authority, derive the projection and pointer only from the ledger's current effective state, publish projection before pointer, restore the retention marker, and require strict readback before success.

- **FR-651:** The repair operation must not rewrite or release the owner ledger, append lifecycle or takeover audit, change current generation, infer liveness, create a successor, mutate Work or Session state, or make strict read APIs self-healing.

- **FR-652:** The existing fresh-launch coordinator remains responsible for live-holder refusal, exact stale-holder proof, terminal predecessor routing, successor preparation, capability issuance, and rollback after publication recovery. The repair only restores the prerequisites for that existing decision.

- **FR-653:** Focused fault fixtures must cover both GC-style loss of the whole worktree trusted directory and ledger-first interruption, plus foreign owner, binding mismatch, concurrent replacement, malformed evidence, and idempotent retry controls with byte snapshots.

### 2026-09-01 Addendum W-40: AI-Generated Per-Agent Names

#### Functional requirements

- **FR-654:** Persisted Agent window state must carry an additive optional assigned Agent name. Existing serialized state without the field must deserialize unchanged.

- **FR-655:** Canonical managed coordination guidance and hook context must instruct each new non-PM Agent AI to generate a short one-word English proper-name candidate unrelated to task, Issue, branch, pane id, or provider, then call pane.name before other work or user response. gwt production code must contain no fixed name vocabulary and must not issue a second LLM request.

- **FR-656:** pane.name must be an authenticated, current-producing-authority, self-only operation with no caller-supplied window target. It must validate and normalize the candidate, reject invalid/PM/foreign/stale calls without mutation, and return the exact assigned name.

- **FR-657:** Assignment must be serialized on the AppRuntime event loop and reserve existing names case-insensitively across all extant non-PM Agent windows. On collision, append the smallest available numeric suffix to the AI-generated base. An already named caller is idempotent and cannot rename itself.

- **FR-658:** Window restore and in-place Agent restart must preserve the persisted assigned name. Removing the window ends that visible Agent identity and releases its reservation.

- **FR-659:** Agent window title projection must compose assigned name first and current purpose second. Window badge, FleetView, and Kanban primary labels must use the same name while retaining worktree/provider metadata as secondary accessible context; unnamed windows use Naming….

- **FR-660:** Pane listing and Active Work Agent protocol views must expose the additive optional assigned name so CLI and GUI projections share one identity. Existing machine ids and old clients remain compatible.

- **FR-661:** PM windows must not receive generated Agent names or self-naming reminders. Existing SPEC #3431 FR-149 remains the PM report identity contract and consumes the name-first worker window title without a report-specific naming implementation.

### 2026-09-12 Issue #4278: Host adoption binding synchronization

#### 要件と受け入れ

- FR-4278-1: Host bridge に接続された execution.adopt は、認証済み現在 bearer と durable Session snapshot を再検証してから既存の audited adoption を実行する。同じ Host 排他区間で capability binding を更新し、片側だけ更新して成功を返さない。Host に到達できない場合は local adoption に fallback しない。

- FR-4278-2: 409 execution_binding_mismatch は、不一致の識別子名を機械可読な診断として返す。token や生の識別子値は返さない。古い Host epoch / 失効 bearer を自動的に最新 binding に追従させない。

- FR-4278-3: adopt 後の現在 bearer で workspace.update(status:done) が成功する統合テストを追加する。拒否された bearer / durable snapshot 競合は mutation 前に検知する。途中の永続化失敗は成功とせず、既存の recovery 診断を保つ。

### Issue #4606: discarded Work と PR metadata の一意性

- FR-4606: execution binding 付き PR metadata writer は container の候補収集前に discarded Work を除外する。非 discarded Work に対する exact-one、owner 一致、Session 参照一意性は維持する。Done かつ非 discarded は有効な記録対象である。

### Issue #4739: one execution container has one active Work owner

- FR-4739-1: Shared-event intake must not fill a missing execution_container from its reader source. Retain the legacy event for display/history with a warning; do not rewrite its source or grant an inferred container reference.

- FR-4739-2: When a new launch establishes its canonical/current Work and explicit container, resolve an existing foreign reference held by an inactive, non-discarded Work to the legitimate owner before publishing the launch state. Preserve the foreign Work's own container, owner and unfinished state, and retain discarded predecessor provenance.

- FR-4739-3: Reuse the existing durable detachment receipt so replay cannot restore a removed foreign reference. Unrelated live ownership and authority failures remain fail-closed.

### 2026-10-13 Addendum — 記帳に使う gwtd バイナリを取り違えない（PM 登録）

- **FR-W-BIN-1**: 記帳系の operation（Work・execution・build lifecycle・issue.monitor の書き込み・pr.*）を、稼働中の Host と daemon protocol version または build identity が一致しない gwtd から実行した場合は、書き込みの前に拒否する。拒否文には、使うべきインストール版バイナリの絶対パス（`GWT_BIN_PATH` か既定のインストール先）を示す。検証系（verify.* の command 実行、cargo / test）は対象外とする。（2026-12-27 の時点で、まだ作っていない）

- **FR-W-BIN-2**: gwt-coordination / gwt-verify / gwt-execute の skill 本文と AGENTS.md に、次の区別を明記する（v11 で書き直し）。
  - 作業の記録（`execution.*`・`workspace.*`・`build.*`・`issue.*`・`pr.*`・`board.*`）は、インストール版（`GWT_BIN_PATH`）の gwtd で行う。`build.*` は作業の段階の記録で、何も build しない。
  - 検証（`verify.*`）と、checkout で足した operation は、checkout の gwtd で行う。`verify.run` は結果の保存もするので、その保存は checkout の gwtd に任せる。`execution.complete` の時に、インストール版が読む。
  - 記録の形を足す変更では、checkout の gwtd が保存した物を、インストール版が読めないことがある。その時は `execution.repair` をしない（正しい記録が脇へ移される）。インストール版で `verify.plan` と `verify.run` をやり直す。それも断られたら Board に書き、PM に任せる。新しい形は、別の HOME でだけ試す。

### Issue #3447: merged worktree bookkeeping cleanup

- FR-3447-1: Workspace cleanup-readiness must ignore normal .gwt runtime bookkeeping and the canonical agent work log tasks/todo.md when the local work branch is merged or change-free against origin/develop (or the existing canonical base). Enumerate untracked files individually so other files in tasks/ still block cleanup. This narrow interpretation preserves projects that place production code in tasks/.

- FR-3447-2: Preserve rejection of unmerged source, production changes, unreadable status, and live agents/processes. A deleted origin/work/issue-* ref must not be required for the local branch/base verdict. Do not change ephemeral intake retention or automatically delete existing worktrees.【注記（v3 r1）：2026-12-24 のオーナー発言により、利用者が `auto` を選んだプロジェクトでは、完了したタスクの worktree を自動で片付ける。specs/workspace/worktree-cleanup.md が正本】

### Issue #8111: close proof base store (history-independent publication)

- FR-8111-1: The root proof stays version 1 with at most two snapshots and remains the only authority that binds accepted close identities to one byte-exact projection. No field is added to `works.json` or to the root proof schema.

- FR-8111-2: The base store is per Work and append-only. An identity enters it only from a root-proof snapshot that matches the currently published `works.json`; an identity of a projection that was never published is never promoted.

- FR-8111-3: A root-proof snapshot authenticates a Work's base store through one base binding. A Work without a binding, or whose base store does not match its binding, has no base identities. A binding is carried forward under the same condition as inherited identities today (unchanged compaction boundary of that Work); a complete-source rebuild publishes no binding, so rebuild still replaces acceptance. A binding is also not carried forward when a close identity the replaced projection replayed is absent from the new fold, so the base store cannot vouch for a close the fold dropped. A Work that has an accepted event whose identity equals the binding key stays in the root proof only.

- FR-8111-4: Exact terminal confirmation and close-proof inheritance accept an identity found in the matching root-proof snapshot or in the Work's bound base store. Missing, stale or divergent proof keeps failing closed with the existing recovery guidance.

- FR-8111-5 (stage 1): publications write the base store and its bindings and still write every inherited identity into the root proof. A binary that predates the base store keeps confirming terminal state from the root proof alone. A state that only has the version 1 file migrates on the first publication without a rebuild.

- FR-8111-6 (stage 2, separate delivery): publications stop writing base identities into the root proof, so publication cost no longer follows the Work history. Binaries older than stage 1 then fail exact terminal confirmation for Works whose own closes were compacted; the supported-version floor is the first release that carries stage 1, and stage 2 ships only in a later release (PM ruling 2026-12-05, owner may override).

- FR-8111-7: Crash consistency is unchanged: the base store is made durable before the root proof, the root proof before `works.json`; an interruption at any point leaves the current projection confirmable and repeats idempotently. Pending-transaction recovery and intake CAS need no new marker field.

## 受け入れ基準

原典の節ごとに、SC・AC・AS の ID を持つ項目を原文どおり置く。ID は原典のものを保持し、AC への振り直しはしていない（転記注記参照）。

### 冒頭（US-51〜US-53、原典に節見出しなし）

#### Additional Success Criteria (US-51, US-52)

- **SC-210**: 全 WindowPreset の `default_size()` が `(720.0, 420.0)` を返すことを unit tests が検証する。（廃止、2026-12-27 に明記：窓を自由に置く画面をやめ、画面の割り方はアプリが決めるので、窓ごとの初めの大きさは持たない。specs/gui/agent-windows-tabs-split.md FR-002、#4777・#7007）

- **SC-211**: 全 WindowPreset の `opens_maximized_by_default()` が `false` を返すことを unit tests が検証する。（廃止、2026-12-27 に明記：窓を自由に置く画面をやめ、画面の割り方はアプリが決めるので、起動の時に最大化するかの決まりは持たない。specs/gui/agent-windows-tabs-split.md FR-002、#4777・#7007）

- **SC-212**: Rust ソースに `WindowPreset::Workspace` / `WindowSurface::Workspace` が存在しないことを compile time で保証する。

- **SC-213**: 既存保存データの `workspace-*` window ID が正しく復元されることを persistence tests が検証する。（一部置き換え、2026-12-27 に明記：Work の窓は無くなったので、前の版が保存した Work の窓は、元の窓としてではなく、引き継いだタスクの画面として開く。specs/gui/issue-window-sole-work-surface.md FR-001、specs/gui/gui-full-refresh.md FR-015）

#### Additional Success Criteria (US-53)

- **SC-214**: Rust tests が multiple Work IDs、same Work ID multi-agent、all Unassigned の projection を検証する。

- **SC-215**: Frontend tests が `Active Works` 複数 list と `Unassigned Agents` 別キューを検証する。

- **SC-216**: Board filter / telemetry tests が複数 active Work IDs と Work count / Agent count の分離を検証する。（一部置き換え、2026-12-27 に明記：掲示板の画面を無くしたので、掲示板を Work で絞り込む部分は当てはまらず、作業の数と担当の数を混ぜないことだけが有効である。specs/gui/board-window.md の変更注記（v9））

### 2026-05-26 Update: Work identity is branch-derived and single-agent (Phase W-8 / US-54, US-55)

#### Additional Success Criteria (US-54, US-55, US-56)

- **SC-217**: Rust tests prove branch-derived Work ID stability and legacy ID normalization.

- **SC-218**: Rust tests prove same Work launch/resume/add-agent collision focuses the existing Agent and does not spawn a second Agent.（廃止、2026-12-27 に明記：同じ作業フォルダーに別の担当がいることは起動を断る理由にせず、2 つ目の担当も始められる。specs/core/execution-gate-removal.md FR-007・FR-031・AC-004、#3590）

- **SC-219**: Rust tests prove stopped/error/completed sessions no longer block a new launch.

- **SC-220**: Frontend/static tests prove canonical Work terminology and Active Works behavior do not depend on legacy Workspace naming.（一部置き換え、2026-12-27 に明記：画面の言葉は Work ではなく「task」「Tasks」で、「Active Works」の節は無く、古い Workspace の名前に頼らないことは有効である。specs/gui/issue-window-sole-work-surface.md FR-004・FR-070）

### 2026-06-01 Update: Agent title updates use canonical Project State identity (Phase W-10 / US-57)

#### Additional Success Criteria (US-57)

- **SC-221**: Rust tests prove workspace update from a linked worktree updates the canonical Project State record that contains the live window id.

- **SC-222**: AppRuntime tests prove `WorkspaceProjectionChanged` for the canonical root updates `dynamic_title` and emits `WorkspaceState`.

- **SC-223**: Hook/reminder tests prove title-summary required/stale checks read the canonical Project State root for the session.

- **SC-224**: Repair tests prove split state is merged into canonical Project State and future writes do not continue the split.

### 2026-06-02 Update: Agent window title shows the work purpose, not the raw prompt (Phase W-11 / US-58, US-59)

#### Additional Success Criteria (US-58, US-59)

- **SC-225**: Hook tests prove UserPromptSubmit does not write `title_summary` / `current_focus` from the prompt.

- **SC-226**: Title resolution tests prove the fallback order (agent → Issue/SPEC → neutral) and that the raw prompt is never used as a title.

- **SC-227**: Workspace projection / hook tests prove an Agent can refine its own `title_summary` (provisional → confirmed) and that no automated path writes `title_summary` / `current_focus` from the prompt after the hook derivation is removed.

- **SC-228**: Migration tests prove existing `title_summary` / `current_focus` are cleared exactly once (version-guarded), later loads do not re-clear, and values written after the migration (agent-authored) are preserved.（廃止、2026-12-27 に明記：保存された題名と今していることを 1 回だけ消す処理は無くし、起動の時は保存された値をそのまま残す。本仕様の 2026-10-02 の改訂、#4825）

- **SC-229**: Reminder tests prove the missing/stale title-summary reminder text instructs setting a provisional purpose and updating it when confirmed (EN + JA, canonical + materialized SKILL.md).

### 2026-06-04 Update: Work 概念・体験の再設計 — Work = agent session + lifecycle (Phase W-12 / US-60〜US-66)

#### Additional Success Criteria (US-60〜US-66)

- **SC-230**: Rust tests prove 1 agent session : 1 Work identity and that the same branch with two agents yields two Works.

- **SC-231**: Rust tests prove lifecycle transitions: Active↔Paused follow agent runtime; Done/Discarded require explicit user action; agent stop alone never removes a Work from the list.

- **SC-232**: Frontend/static tests prove the sidebar has no `Active Works` section and the Work surface lists all Works with Done/Discard actions.

- **SC-233**: Rust tests prove Work close cleanup removes only the worktree, keeps branch/PR, and is blocked when a live agent exists.（一部置き換え、2026-12-27 に明記：作業を閉じても作業フォルダーは消さず、記録だけを変え、片付けは別の操作で行う（branch と PR を消さないことは有効）。FR-464、specs/workspace/worktree-cleanup.md）

- **SC-234**: Rust tests prove the persistent core is stored repo-local (tracked) and the volatile runtime is stored home-side (untracked), and the cross-cut list joins them by `work_id` with live reconciliation.

- **SC-235**: Tests prove the chosen tracking-conflict strategy yields a consistent cross-worktree Work list.

- **SC-236**: Tests prove Work current state and Board remain independent storages linked by id, and Board is not the source of truth for Work current state.

- **SC-237**: Source/guidance tests prove canonical Work naming across struct/module/CLI/storage/protocol/agent guidance (re-materialized SKILL.md has no `Workspace`), with legacy accepted only via adapters.（一部置き換え、2026-12-27 に明記：内部の `workspace.*` の操作と記録の名前は残し、画面の言葉と案内だけを変える。本仕様の「2026-08-07 Current Baseline」、specs/core/autonomous-work-model.md FR-036）

- **SC-238**: Migration tests prove existing `~/.gwt/.../workspace/` data and legacy input are normalized once (version-guarded) to canonical Work data/naming.（廃止、2026-12-27 に明記：前の置き場（`workspace/`）のデータは取り込まず、何も書かずに断り、先に v9.106.0 で開くよう案内する。本仕様の「#4825 retired HOME layout」、#4825）

### 2026-06-08 Update（改訂 2026-06-09）: 統合 Workspace サーフェスと Workspace → Work → Session 3層モデル（Phase W-13 / US-67）

#### Additional Success Criteria (US-67)

- **SC-239**: Frontend / E2E tests prove タブ切替が無く、単一 List + Detail である。

- **SC-240**: Tests prove 永続 Workspace（Paused）が live agent 無しでも一覧され、詳細に Work → Session が時系列表示される。

- **SC-241**: Tests prove 各 Work 配下の Session が個別表示され、最新（active）が強調され、単一 Work 時は Work 見出しが出ない。

- **SC-242**: Tests prove 永続データ由来で「No assigned agents」誤表示が出ない。

- **SC-243**: Tests prove SessionStart hook 経由で新 agent_session_id が forward-only に session_history へ追記される。

#### Additional Success Criteria (US-68)

- **SC-244**: Frontend / E2E tests prove Current/Past バッジ・full id ツールチップ・resumable=false の Resume 非表示・全 non-resumable 時の Start Fresh。

- **SC-245**: Rust tests prove resume が live 別会話時に可視エラー（FR-367）、worktree 不在時に同期可視エラー（FR-368）。

- **SC-246**: Tests prove `is_resumable_conversation` が空 / Codex placeholder を resume 不能、実 UUID を resume 可能と判定する。

#### Additional Success Criteria (US-69)

- **SC-247**: persistence round-trip tests prove `WindowState::Starting` ↔ `"starting"`、および legacy `not_started` 系 alias の `Starting` 復元を検証する。

- **SC-248**: `compose_window_state_with_active_session` の unit tests prove agent preset + hook 無 + active session 無 が `WindowState::Starting` を返す。

- **SC-249**: cli::pane / launch_wizard tests prove 状態文字列が `starting` である。

- **SC-250**: Playwright / frontend tests prove 起動中のステータスチップが「Starting」を表示する。

### 2026-06-10 Update: WorkspaceProjection 状態遷移の domain service 一元化（Phase W-14 / US-70）

#### Additional Success Criteria (US-70)

- **SC-251**: gwt-core の unit tests が Blocked 保護・Idle 遷移・Active 遷移・agent 合流規則を UI/CLI 非依存で検証する。

- **SC-252**: `crates/gwt/src` 配下で WorkspaceProjection の遷移 field（`status_category` / `status_text` / `next_action` / `agents`）への直接代入が grep で検出されない（service 経由のみ）。

- **SC-253**: `cargo test -p gwt-core -p gwt --all-features` / `cargo clippy --all-targets --all-features -- -D warnings` / `cargo fmt --check` が全 pass し、動作変更なし。

### 2026-06-10 Update: Workspace worktree reconciliation — 全列挙・永続コア commit 導線・完了可視化（Phase W-15 / US-71〜US-73）

#### Additional Success Criteria (US-71〜US-73)

- **SC-254**: ローカルの全 worktree が Workspace 一覧に列挙される（record 無し worktree は backfill 経由）。

- **SC-255**: 一覧構築を繰り返しても backfill record が重複しない（冪等）。

- **SC-256**: 新規作業で記録された events.jsonl が PR diff に含まれ、base branch へ union merge される実績を確認できる。（一部置き換え、2026-12-27 に明記：新しい作業の記録は `events.jsonl` へ足さず、出来事ごとの変わらないファイルに分けるので、union merge には頼らない（記録が PR に含まれることは有効）。FR-624・FR-627）

- **SC-257**: PR merged な Workspace が一覧上で未完了の Workspace と視覚的に区別できる。

### 2026-06-10 Update: Cross-machine Workspace 骨格復元と merged 完了分類（Phase W-16 / US-74）

#### Additional Success Criteria (US-74)

- **SC-258**: 別環境で push された Workspace が、fetch 後のこの環境の一覧に骨格付きで表示される。

- **SC-259**: 同一 branch の Work が環境を跨いで 1 つの Workspace に束なる（分裂しない）。

- **SC-260**: 同一 events の再取込で projection が重複しない（冪等）。

- **SC-261**: session・揮発 runtime が復元されない（FR-365 維持）。

- **SC-262**: merged かつ以降更新なしの Workspace が Done 相当として分類され、Active/Paused 一覧から外れる（PR の取り込みを確かめた時は完了と記録し、Git だけで分かった時は記録しない）。

### 2026-06-15 Update: Workspace cleanup live-agent guard follow-up (US-78)

#### Additional Success Criteria (US-78)

- **SC-269**: Rust tests prove row-level cleanup candidate is absent for merged/done Workspace rows with a live Agent on the same branch.

- **SC-270**: Rust tests prove row-level cleanup candidate is present for eligible merged/done Workspace rows without a live Agent.

- **SC-271**: Frontend tests prove row Clean Up and bulk Clean Up Merged use only row-level cleanup candidates.

- **SC-272**: Existing Branches cleanup blocked-state tests remain unchanged and still pass.

### 2026-06-10 Update: Launch/Resume transport 安定化と起動フィードバック（Phase W-17 / US-75〜US-77）

#### Additional Success Criteria (US-75〜US-77)

- **SC-263**: queue 容量超の synthetic `TerminalOutput` バーストでもクライアント切断が発生しない。

- **SC-264**: バースト下でも lossless イベントが欠落なく届くことをテストが検証する。

- **SC-265**: drop が発生した pane が snapshot 再送後に最終画面と一致する。

- **SC-266**: Resume 各経路でクリック直後に pending 表示が現れることを UI テストが検証する。

- **SC-267**: 切断中はオーバーレイが表示され、再接続で自動的に解消される。

- **SC-268**: 再接続を繰り返しても同一プロジェクトの index スキャンが多重実行されない。

### 2026-06-15 Update: Session Resume / Workspace Continue separation (US-79)

#### Additional Success Criteria (US-79)

- **SC-273**: Rust tests prove exact Session Resume materializes a missing worktree when the session branch is available locally or on origin.

- **SC-274**: Rust tests prove resumable agent lists and Work session rows hide exact Resume when both the stored worktree path and branch local/origin are unavailable.

- **SC-275**: Frontend tests prove non-resumable Session rows do not expose Resume and still keep Workspace Continue / Start Fresh available.

- **SC-276**: Regression tests prove the old "Worktree path not found on this machine" path no longer fires for branch-materializable sessions.

### 2026-06-19 Update: Agent resume pane status recovery (US-79 follow-up)

#### Additional Success Criteria (US-79B)

- **SC-282**: Rust unit tests prove `compose_window_state_with_active_session` prefers live hook state over stale PTY `Error` / `Stopped` only for active Agent sessions.

- **SC-283**: AppRuntime tests prove a resumed Agent window transitions from PTY `Error` to hook `Running` and remains tracked as an active agent session.

- **SC-284**: Existing tests for non-Agent PTY errors and true Agent process errors continue to pass.

#### Success Criteria (US-80, US-81)

- **SC-277**: Rust テストが、`works` scope に索引済みの過去 Work に対し意味距離が閾値内のプロンプトで advisory に該当 Work が含まれることを証明する。

- **SC-278**: テストが、閾値内に一致が無い場合に advisory が空であることを証明する（誤検出抑制）。

- **SC-279**: テストが、プロンプト skip 後の最初の intent 設定で advisory が一度再実行され intent が `works` に索引されることを証明する。

- **SC-280**: テストが、advisory がいかなる場合もブランチ作成をブロックしないことを証明する。

- **SC-281**: フロントエンドテストが、初回プロンプト記入ステップが skippable で、スキップ時も Start Work が完了することを証明する。

### 2026-06-19 Update: Workspace Attention Board (Phase W-18 / US-80)

#### Additional Success Criteria (US-80)

- **SC-262**: Frontend tests prove Workspace window renders the 4 attention lanes and classifies explicit blocked/question/request/error signals into `Needs Attention`。

- **SC-263**: Frontend tests prove PR metadata alone does not move a Workspace to `Needs Attention`。

- **SC-264**: Frontend tests prove `Running`, `Paused`, and `Closed` lane classification from existing projection fields。

- **SC-265**: Frontend tests prove Workspace card D&D does not emit lifecycle/status mutation events。

- **SC-266**: Frontend/static tests prove the standalone Agent Kanban Add Window / Command Palette entry is hidden while compatibility modules remain loadable。

### 2026-06-19 Addition: Workspace row session isolation follow-up (US-82)

#### Additional Success Criteria (US-82)

- **SC-285**: Rust regression tests prove the Codex conversation from `work/20260616-1102` does not appear on `work/issue-206`.

- **SC-286**: Existing registry attach, duplicate conversation collapse, per-agent identity collapse, and cap tests remain green.

### 2026-06-23 Update: 既存リモートブランチからの作業開始（Phase W-19 / US-83）

#### Success Criteria (US-83)

- **SC-300**: Rust テストが、`resolve_launch_worktree_request` で origin のみ存在するブランチを
  起点に worktree がローカル tracking ブランチとして作成され `work/*` が作られないことを証明する。

- **SC-301**: Rust テストが、live Work / ローカル branch / origin のみ の各状態で FR-442 の
  振り分けが行われ二重 Work を作らないことを証明する。（一部置き換え、2026-12-27 に明記：動いている作業がある時も、そこへ寄せて起動を止めることはせず、別の担当として始められる（手元の branch と origin だけの branch の扱いは有効）。specs/core/execution-gate-removal.md FR-007・FR-031、#3590）

- **SC-302**: フロントエンドテストが、eligible な remote 行のみ「Start Work / Open」を表示し
  保護ブランチを除外し、picker が候補を列挙し正しいメッセージ/アクションを送ることを証明する。

- **SC-303**: ユーザー視覚検証で、origin/feature-foo を起点に作業を開始し commit→push が
  origin/feature-foo に乗る（`work/*` がどこにも無い）ことを確認する。

### 2026-06-23 Update: remote/local 表示抽象化（US-83 follow-up / FR-448〜FR-449）

#### Success Criteria (US-83b)

- **SC-310**: フロントエンドテスト（smoke/unit/embedded_web）が、表示変換後も branch row / picker / cleanup が回帰なく動作することを証明する。

- **SC-311**: ユーザー視覚検証で、Branches/picker が bare 名 + remote-only chip で表示され、cleanup の local/remote 個別選択が維持されることを確認する。

### 2026-06-24 Correction: entry point (a) target surface 是正（US-83 / FR-444 改訂）

#### Success Criteria（追加）

- **SC-312**: Playwright E2E が、Workspace surface に「Open a branch…」が表示され、click で picker が
  開き、bare 名で branch を列挙し、選択で `open_launch_wizard` を送信することを chromium で証明する。（廃止、2026-12-27 に明記：「Open a branch…」のボタンと選ぶ小窓は置かず、続けられるリモートの branch を一覧の行として出す。本仕様の 2026-06-24 の訂正 2、FR-444 (a) の再改訂）

### 2026-06-24 Correction 2: entry point (a) を Workspace 一覧行に再修正（FR-444 再改訂）

#### Success Criteria（更新）

- **SC-312（更新）**: Playwright E2E が、Workspace 一覧に「Start work on a branch」セクションと
  remote ブランチ行が bare 名 + Remote バッジで表示され、▶ で `open_launch_wizard`（raw ref）を
  送ることを chromium で証明する。toolbar picker modal は使わない。

### 2026-07-12 Amendment: Workspace system-managed projection and explicit operation targets (Phase W-21 / US-85) — PROPOSED

#### Additional Success Criteria (US-85)

- **SC-313**: Backend tests prove two Works on one Workspace remain independent and closing one never removes the shared worktree or other Work.

- **SC-314**: JSON-operation tests prove build.complete / build.abort update only the current Work idempotently, while a missing Work remains a successful no-op.

- **SC-315**: Projection tests prove local / origin / remote event spellings collapse to one Workspace identity and remote-only absence never implies local liveness or terminal state.

- **SC-316**: Frontend tests prove Workspace header is read-only and controls are rendered only in the matching Work / Session / branch / worktree sections.

- **SC-317**: Frontend and browser tests prove Remote Workspace remains visible with Remote state and Launch, without Done / Discard / Clean Up until local materialization exists.

- **SC-318**: Regression tests prove legacy payloads and existing Workspace event logs remain readable without destructive migration.

#### 2026-07-14 Correction: live Work must not hide a distinct Paused Work

- **SC-319**: Full-projection tests prove a live Work and a different-session Paused Work on the same branch/worktree render as two child Works, while a resumed history row for the same Session remains a single active Work.

#### 2026-07-15 Correction: build lifecycle resolves the assigned current Work

- **SC-320**: JSON-operation tests prove `build.complete` and `build.abort` terminalize a
  branch-derived Work assigned to the current Session, while preserving another Work.

- **SC-321**: Regression tests prove stale/inactive/cross-session state, missing assignment,
  missing Work, terminal Work, and legacy `work-session-*` behavior remain idempotent and safe.

#### 2026-07-15 Correction: terminal Work resists conflicting cross-worktree updates

- **SC-322**: Projection and intake tests prove a conflicting cross-worktree Session event is
  rejected before target creation, stays out of normal Work history, and cannot mutate or reactivate
  the target Work across save, reload, or repeated intake.

- **SC-323**: Persistence tests prove a current Done retry is a no-op, while an explicitly reopened
  Work can emit one new Done and become terminal again.

#### 2026-07-15 Correction: deterministic multi-source Work event intake

- **SC-324**: An integration test must place a later conflicting Session update in the first-enumerated source and the earlier canonical owner events in a later source, and prove the canonical owner and target metadata are identical regardless of source order.

- **SC-325**: Intake tests must prove same-source/cross-source duplicates cannot bypass conflict rejection, while an already accepted legacy event can still receive missing execution-container repair.

#### 2026-07-15 Correction: deterministic duplicate primary selection

- **SC-326**: Cross-source duplicate tests ingest the same differing-container copies in forward and reverse source order and prove byte-equivalent projected Work ownership, status, agents, and execution containers; a conflicting copy cannot bypass rejection through enumeration order.

- **SC-327**: A fingerprint regression test proves the deterministic-fold version differs from the pre-global-order cache key and forces one full-source re-ingest.

#### 2026-07-15 Correction: deterministic intake migration rebuild and strict incoming identity

- **SC-328**: Projection tests prove an existing target container that matches the Session owner cannot mask a conflicting incoming container; the target remains byte-equivalent after rejection.

- **SC-329**: Migration tests seed a projection polluted by the pre-change fold, then prove one version-triggered rebuild removes foreign session/status/title/container effects while preserving machine-local terminal state and eventless legacy Work; the next run is a no-op.

- **SC-330**: Fingerprint tests prove version changes invalidate both container-bearing and container-less sources exactly once.

- **SC-331**: Intake accounting tests prove every rejected copy, including a single primary, is represented in skipped counts and the report totals conserve all valid non-close input copies.

#### 2026-07-15 Correction: durable rebuild transaction and chronological duplicates

- **SC-332**: A migration test uses a real mixed machine-local log containing Pause, Board-reference Update, and Done events and proves one rebuild succeeds, preserves terminal state and Board provenance, then becomes a no-op.

- **SC-333**: Locking tests prove a concurrent writer cannot enter while rebuild holds the project lock, and append failure leaves `works.json` byte-equivalent; a successful retry is recoverable from the durable log.

- **SC-334**: A close-log-only migration test deletes `works.json`, provides no shared source, and proves the local terminal projection is rebuilt exactly once.

- **SC-335**: A chronological duplicate test folds `t0` primary, `t1` owner binding, and `t2` conflicting copy and proves the later copy is rejected without adding the foreign container.

- **SC-336**: A same-ID eventless legacy migration test proves terminal/discarded state and legacy metadata survive while rebuilt event/container provenance is retained.

#### 2026-07-15 Correction: complete project-scoped transaction boundary

- **SC-337**: A barrier-controlled rebuild test discovers an old local shared source, lets a writer append and save before rebuild obtains the lock, and proves the rebuilt projection retains the new event.

- **SC-338**: Concurrent Done/Discard tests prove only one terminal event is appended and a target removed before the close transaction cannot be recreated by a Done-only event.

- **SC-339**: Versioned rebuild tests persist a legacy overlay, then add newer Done, Discard, explicit Active reopen, and metadata events and prove the newer lifecycle state wins while legacy and event provenance remain intact.

- **SC-340**: A Pause writer test proves Pause plus every Board reference is appended and projected as one ordered batch under one lock acquisition.

- **SC-341**: A concurrent first-use migration test proves an existing canonical projection created by a writer is never replaced by the older legacy file.（廃止、2026-12-27 に明記：前の置き場のファイルを取り込む処理が無くなったので、同時に取り込む場面が無く、前の置き場だけがある時は書かずに断る。本仕様の「#4825 retired HOME layout」、#4825）

- **SC-342**: Resolver tests cover older assigned/newer assigned and older assigned/newer Unassigned duplicate Session rows, proving latest-row semantics and no legacy fallback from an explicit current Unassigned state.

#### 2026-07-15 Correction: crash-retry exactness and immutable legacy cutoff

- **SC-343**: A save-failure/retry test proves the first terminal append survives, retry repairs projection from the durable local log, and exactly one Done/Discard line remains.

- **SC-344**: A legacy-overlay test persists cutoff `t0`, applies heartbeat `t3`, later discovers metadata/lifecycle event `t2`, and proves `t2` is replayed while the cutoff remains `t0` across further rebuilds.

- **SC-345**: A conflicting Pause batch test proves rejection of its Pause Session attach leaves both projection and lifecycle log byte-equivalent, with no orphan Board refs.

- **SC-346**: A rebuild race test proves a source changed after discovery is folded and its lock-time fingerprint is saved, so the immediately following intake is a no-op.

- **SC-347**: A barrier test removes the target while a close waits for the project lock and proves the close returns a no-op without recreating the Work.

- **SC-348**: Resolver tests prove equal-`updated_at` duplicate Session rows select the later projection row deterministically.

#### 2026-07-15 Correction: complete historical replay and writer serialization

- **SC-349**: A version-rebuild test omits one previously cached source, then restores the same bytes and proves it is ingested instead of skipped; the saved source map contains only lock-time folded sources.

- **SC-350**: A two-run intake test applies a later conflicting Session event first and discovers the earlier canonical owner second, proving the final projection equals one-run globally ordered intake.

- **SC-351**: Barrier tests hold the project lock while decomposition and resume-owner repair wait, install a newer canonical projection, and prove neither operation overwrites it.

- **SC-352**: A terminal recovery test appends Done or Discard, persists a later heartbeat without that terminal event, retries completion, and proves chronological recovery with exactly one terminal log record.

- **SC-353**: A concurrent first-use repo-local event migration test proves a writer-created destination is never truncated by a stale legacy copy.

- **SC-354**: A concurrent assignment test changes the current Session from Work A to Work B while completion waits and proves the transaction closes only the assignment that wins the shared lock order.

#### 2026-07-15 Correction: crash-safe transaction recovery and monotonic projections

- **SC-355**: Crash-recovery tests prove coordinator-only、one-sided local marker、partial local cleanupの各状態が別root writerから発見され、preconditionより新しいwriteを保持しながら一度だけ回復される。

- **SC-356**: Corruption tests prove an invalid pending marker is quarantined and a retry can write, while partial event/journal JSONL tails are truncated only to the last complete record before exactly-once append.

- **SC-357**: Rebuild tests prove any incomplete source discovery/read leaves projection, version, source map, and historical Work byte-equivalent, then succeeds when the source becomes readable.

- **SC-358**: Duplicate Session and Board tests prove every resolver selects the latest row, stale Board entries retain references without rewinding target Work/projection state, and current Agent state remains monotonic.

- **SC-359**: Intake tests prove timestamp/kind/provenance variants of one accepted event ID increment `applied` once, preserve valid provenance, and converge between incremental and full rebuild paths.

- **SC-360**: Locking tests prove every legacy migration/repair waits for the shared project lock and cannot overwrite or truncate a concurrent canonical writer.

- **SC-361**: JSON-operation tests prove corrupt metadata and assigned-but-missing Work block lifecycle finalization, while assigned terminal Work and explicit latest Unassigned state are safe idempotent no-ops without legacy closure.

#### 2026-07-16 Post-merge correction: projection recovery and lifecycle exactness

- **SC-362**: Intake tests prove corrupt-projection recovery, current-fingerprint rebuild selection, and later valid same-ID evaluation while preserving fail-closed behavior for unrelated I/O errors.

- **SC-363**: Transaction tests prove writable coordinator discovery across split roots, dual-lock repair serialization, first-call legacy terminal migration, and partial lifecycle-tail recovery without duplicate close records.

- **SC-364**: Projection tests prove vector-order-independent equal-time Session resolution, earliest Discard retention, monotonic split repair, and stale Board Agent immutability.

- **SC-365**: Runtime/CLI tests prove cleanup cannot recreate missing state, Join emits durable Claim provenance, and opposite terminal requests fail without finalizing the active build lifecycle.

#### 2026-07-16 Independent re-review: fail-closed recovery boundaries

- **SC-366**: A deterministic lock-wait race test proves a coordinator created after pre-lock discovery is recovered before the waiting writer executes.

- **SC-367**: Loader, rebuild, and ingest tests prove malformed JSON remains recoverable while valid incompatible JSON and I/O failures preserve original bytes and state.

- **SC-368**: Cleanup completion tests prove a deleted canonical projection is not recreated even when a readable legacy projection remains.

- **SC-369**: Equal-time duplicate Agent tests prove the repaired row has a strictly later timestamp and remains selected by subsequent latest-row resolution.

#### 2026-07-16 Final independent review: non-destructive compatibility boundaries

- **SC-370**: Cleanup and legacy-only caller tests prove canonical cleanup cannot be reversed by remigration while PR metadata synchronization and split Agent repair still migrate and mutate readable legacy projections.（一部置き換え、2026-12-27 に明記：前の置き場しか無い時は、読んで直すのではなく、書かずに断って v9.106.0 で開くよう案内する（片付けた結果が取り込みで元に戻らないことは有効）。本仕様の「#4825 retired HOME layout」、#4825）

- **SC-371**: Loader/intake/ingest tests prove additive unknown fields at top-level and nested levels are classified incompatible, original bytes and intake state remain unchanged, and no field is silently dropped.

- **SC-372**: Transaction recovery tests prove unsupported-version and unreadable coordinator markers remain unmodified and block the writer, while malformed current-version markers retain the existing quarantine behavior.

- **SC-373**: Projection and build lifecycle tests prove Done/Discarded are mutually exclusive for new events and ambiguous legacy dual-terminal state is rejected for both complete and abort.

- **SC-374**: Full verification, coverage at least 90%, fresh independent review, Ready PR/CI/merge, review-thread resolution, build completion, and resource-retention audit complete without deleting local or remote branch/worktree/Workspace/SPEC/Issue resources.

### 2026-07-26 Phase W-24 UI correction (US-91)

#### Success criteria

- **SC-410〜SC-416:** Ledger, capability, AppRuntime, frontend, Playwright, and isolated-browser tests
  prove one successor, exact readiness/probe/fence/CAS ordering, rollback, response-loss retry, old
  binding rejection, and one Continue work action.

- **SC-417〜SC-420:** Frontend/embedded/Playwright checks prove responsive task-first layout, Operator
  design-system compliance, distinct inspection semantics, and one Work-level empty-history message.

- **SC-421〜SC-429:** Restart, legacy Blocked, durable candidate, exact PR authority, genesis failure,
  pending-only recovery, foreign-root refusal, retryable cleanup, and atomic Session persistence tests
  pass with independent review.

- **SC-430:** A real-shape isolated-HOME Work with historical events but no Session TOMLs prepares one
  StartedWithHandoff candidate and does not emit session_metadata_missing.

- **SC-431:** Focused regressions prove explicit owner-kind mismatch refusal, independent branch-only
  conflict detection, normalized branch aliases, Session file/embedded identity validation,
  activation-time Work revalidation, and candidate-only durable recovery. Full verification,
  canonical readback, independent re-review, and a newly built isolated browser confirmation are
  required before delivery.

- **SC-432:** RED/GREEN regressions prove same-public-id replacement retention, exact takeover binding,
  Prepared/Activated foreign-owner refusal without authority-byte changes, foreign-repository rejection,
  exact Custom durable Session preference, per-ref agent authentication, Shell refusal, and safe
  predecessor/candidate dedup. Full verification and a fresh independent re-review must pass.

- **SC-433:** RED/GREEN regressions prove Activated successor/takeover capability mismatch causes
  byte-identical authority/Work state and retains the replacement Session; missing WorkAgentRef agent
  identity and durable branch mismatch fail with zero mutation; predecessor/candidate dedup rejects a
  branch-divergent record; and a broken direct built-in runner either reaches authenticated Agent Ready
  through a probed package-runner fallback or aborts cleanly. Final acceptance includes an automated
  exact browser click plus user visual confirmation on a newly built isolated Host.

### 2026-07-29 Addendum: Delivered Work Inspection and Pre-materialization Host Contract

#### Acceptance scenarios

- **AS-90.26 — Delivered Work opens as Inspection**: Given a closed owner whose source state is already contained by the configured base, when Open/Continue is invoked without explicit follow-up intent, then AppRuntime starts a non-producing Inspection Session and creates no Work row, generation, execution binding, capability, or obligation.

- **AS-90.27 — Same-owner explicit follow-up**: Given the delivered owner is visible in Inspection, when the user explicitly starts follow-up work, then one fresh generation and Work are linked to the same owner without reopening GitHub. A materially different request is rejected from this path until it has a new owner.

- **AS-90.28 — Host contract precedes genesis**: Given the running Host is unavailable or lacks the required execution contract, when explicit follow-up is requested, then authenticated preflight fails before genesis/successor preparation, Session persistence, Work publication, or capability issuance and returns Inspection with an update/restart diagnostic.

- **AS-90.29 — Exact provisional discard**: Given an older client already materialized a provisional zero-diff Work, when trusted No Action recovery is authorized, then only the exact Session/binding/Work assignment is discarded. Replacement, foreign, ambiguous, or changed Work is retained and the recovery refuses.

- **AS-90.30 — Predecessor bytes remain immutable**: Given a legacy, integrity-missing, Blocked, Completed, or tampered predecessor, when Inspection, follow-up, or No Action recovery runs, then no predecessor file is rewritten. Successor/recovery evidence records its byte hash separately.

- **AS-90.31 — Rolling-version diagnostic is actionable**: Given Host/client contract mismatch produces unavailable, 404, 409, invalid, or mismatched responses, when the UI reports the failure, then it identifies Inspection as the safe state and tells the user which running Host must be updated/restarted without suggesting local authority fallback. The sole exception is the pre-authorized, typed same-Session compatibility continuation defined by AS-90.43; a generic rolling-version 409 never authorizes local mutation.

#### Success criteria

- **SC-434:** Issue #3290 opened from a base containing PR #3328 renders Inspection and produces byte-identical execution, Session, Work, capability, obligation, verification, and Git state.

- **SC-435:** Explicit same-owner follow-up creates exactly one fresh generation/Work without GitHub Issue mutation; separate scope is blocked until owner routing completes.

- **SC-436:** Compatible/incompatible Host fixtures prove preflight ordering and zero mutation for unavailable, 404, 409, invalid, mismatched, and old-schema responses.

- **SC-437:** Exact No Action cleanup tests prove successful zero-diff discard, replacement retention, foreign/ambiguous refusal, idempotency, and legacy predecessor byte preservation.

- **SC-438:** Full Rust/frontend/browser/coverage verification, independent security review, canonical #3248/#2359 readback, and user confirmation pass before delivery.

### 2026-07-29 Addendum: Resume as Producing Continuation

#### Acceptance scenarios

- **AS-90.32 — Current authority is rebound**: Given a Host restart left one valid same-owner current Active generation, when Resume or Continue invokes the continuation operation, then the coordinator returns `rebound_current`, restores the exact current binding and capability authority, and creates no successor generation.

- **AS-90.33 — Terminal or foreign authority creates a successor**: Given the predecessor is terminal or owned by a different writer, when Resume or Continue is authorized, then the existing prepare/activate transaction creates one Active successor, returns `successor_created`, marks the predecessor binding stale, and records the takeover audit.

- **AS-90.34 — Inspection stays distinct**: Given the user chooses `Inspect session`, when the session opens, then it remains non-producing and performs no generation, Work, binding, capability, or obligation mutation. A later Resume must enter the producing continuation coordinator rather than upgrading Inspection locally.

#### Success criteria

- **SC-439:** Focused tests prove Host-restart recovery returns `rebound_current`, terminal and foreign-owner continuation return `successor_created`, and all paths leave exactly one current writer.

- **SC-440:** Resume integration tests prove the resumed session can perform authorized producing work, predecessor stale and takeover audit are visible, and `Inspect session` remains byte-identical and non-producing.

### 2026-07-29 Addendum: Build Lifecycle Materialization Preflight and Orphan Abandonment

#### Acceptance scenarios

- **AS-90.35 — Managed start proves Work before persistence**: Given a managed Execution Session with one current non-terminal materialized Work and matching container, when `build.start` runs, then a side-effect-free authenticated preflight succeeds before exactly one active build record is persisted.

- **AS-90.36 — Invalid managed Work creates no lifecycle record**: Given a managed Session whose Work is missing, unmaterialized, terminal, ambiguous, stale, or not authorized by the current binding, when `build.start` runs, then it returns a typed reason and reachable recovery, creates no build record, and changes no Work bytes. A Work materialization failure identifies `workspace.ensure`; a Host/version failure identifies update or relaunch without claiming that `workspace.ensure` can repair it.

- **AS-90.37 — Standalone compatibility remains non-blocking**: Given no managed runtime context, when legacy or standalone callers use `build.start`, then the existing no-Work compatibility path remains available and no Host preflight is invented.

- **AS-90.38 — Exact orphan abandonment removes only the local blocker**: Given an older active build record owned by the exact current Session and owner, when `build.abort` observes a proven zero-mutation rejection, then it may mark only that build record inactive, retain its aborted reason and typed recovery outcome, and emit no invented Work terminal event. `build.complete`, foreign Session/owner, corrupt or ambiguous state, opposite terminal state, and unknown terminalization outcomes remain fail-closed.

#### Success criteria

- **SC-441:** JSON operation tests prove missing/unmaterialized managed Work rejects `build.start` with typed recovery and leaves the build-state path absent.

- **SC-442:** Positive tests prove a valid managed Work starts once; false-positive negative tests prove env-less legacy and standalone callers retain compatibility.

- **SC-443:** Recovery tests prove exact same-Session/owner `build.abort` converts an orphan to an inactive audited record without changing Work events, while `build.complete`, foreign owner/Session, corrupt/ambiguous state, and unknown transport outcomes preserve the active record.

- **SC-444:** Host bridge tests prove the materialization probe is side-effect-free, binding-aware, schema-versioned, and rejects unavailable, incompatible, stale, and mismatched authority before build persistence.

- **SC-445:** Focused/full Rust tests, strict format/lint, coverage at or above 90%, canonical SPEC readback, independent review, and the non-UI verification gate pass before delivery.

### 2026-08-01 Addendum: Launch Work Publication and Durable Session Recovery

#### Acceptance scenarios

- **AS-90.39 — Producing launch cannot outlive failed publication**: Given Start Work prepares a
  producing Session, when current projection, Work, or tracked Start-event publication fails, then
  launch readiness is not reported. Existing genesis compensation removes the provisional assignment
  or the failure remains visible and retryable; a warning-only continuation is forbidden.

- **AS-90.40 — Exact durable Session bootstraps missing projection**: Given the Host has one readable
  durable Host Session whose embedded id, project, worktree, branch, owner, and agent identity are
  structurally valid, while its current Agent and canonical nonterminal Work are missing, when
  `workspace.ensure` runs, then it atomically materializes that exact Agent/Work and one tracked Start
  event without requiring a pre-existing projection Agent row.

- **AS-90.41 — Existing authority is never reassigned by recovery**: Given the Session is already
  attached to a noncanonical current Work, a canonical-id Work has a foreign owner, the durable agent
  identity or exact agent/container association is missing, duplicated, or ambiguous, the canonical
  Work is terminal, or a Docker Session lacks its exact existing Work, when `workspace.ensure`
  runs, then it fails with zero projection/WorkItems/legacy/event mutation and emits no Split,
  transfer, replacement, or owner-overwrite event.

- **AS-90.42 — Recovery is idempotent and settlement-ready**: Given a valid bootstrap succeeds or its
  response is lost, when `workspace.ensure` is retried, then it returns the existing assignment and
  emits no duplicate Start event. The same Session can immediately perform `workspace.update` and
  generation-scoped settlement without relaunch.

- **AS-90.43 — Typed ensure-required continuation is bounded**: Given `workspace.ensure` has returned
  the exact current assignment for a managed Host Session, and a subsequent authenticated Host-bridge
  `workspace.update` receives a typed ensure-required rejection, when the client reloads and
  revalidates that same durable Session, current execution binding, canonical repository/worktree/
  branch, owner, and container, then it may execute one bound local continuation using the original
  update request. It must not run `workspace.ensure`, Start Work, or another bridge retry, and it
  fails closed if authority changes before commit. No other status, payload, transport interruption,
  or invalid success receipt authorizes local mutation.

#### Success criteria

- **SC-446:** RED/GREEN launch tests using a real linked worktree prove a no-resume-context Start Work
  publishes repository-scoped current/WorkItems and a worktree-scoped tracked Start event before
  readiness, and genesis compensation terminalizes the same repo-global Work from that worktree.

- **SC-447:** RED/GREEN `workspace.ensure` tests prove projectionless Host bootstrap, canonical owner
  selection, durable agent identity and exact container uniqueness, foreign similar-owner
  non-stealing, topology-invariant legacy migration, response-loss idempotency, and immediate
  update/settlement reachability.

- **SC-448:** Negative tests prove noncanonical assignment, canonical-id owner mismatch, duplicate or
  ambiguous agent/container attachment, durable agent identity mismatch, malformed binding, missing
  durable Session, and Docker-without-exact-Work all leave projection, WorkItems, legacy source, and
  tracked event bytes unchanged.

- **SC-449:** Focused and full Rust tests, strict format/lint, coverage at or above 90%, canonical SPEC
  readback, independent projection/authority review, live same-Session ensure reachability, focused
  update/settlement reachability, and the non-UI verification gate pass before delivery.

- **SC-450:** RED/GREEN bridge compatibility tests prove that, after a successful or
  response-loss-idempotent `workspace.ensure`, only the exact typed ensure-required rejection reaches
  one same-Session bound update and subsequent settlement without duplicate Start, update,
  terminal-delivery, or obligation records. Tests prove byte-identical projection, WorkItems, legacy
  source, tracked-event, and settlement state for every non-matching 409, malformed payload,
  unavailable/interrupted transport, invalid success receipt, stale or changed binding,
  identity/topology mismatch, Docker Session, and commit-time binding race.

### 2026-08-02 Addendum: Rolling Host Work Terminalization Reconciliation

#### Acceptance scenario

- **AS-90.44 — Old-Host terminal close converges on canonical Work**: Given a managed Host Session has
  one exact current generation and canonical Work snapshot, and the authenticated old Host returns a
  schema-valid `AlreadyMatching`, `WrongTerminal`, `AssignedWorkMissing`, or `NoTarget` outcome that
  guarantees no Host mutation, when build terminalization reloads the same durable Session, binding,
  owner, repository/worktree/branch, agent/container, and snapshotted Work under the commit lock, then
  it may apply or confirm the requested terminal once against the repo-global canonical Work. A
  changed target, opposite or ambiguous canonical terminal, `Emitted` without matching canonical readback, Docker, malformed response,
  unavailable/interrupted transport, or authority change remains fail-closed and leaves build state
  active.

#### Success criterion

- **SC-451:** RED/GREEN rolling-Host tests reproduce repo-global current plus linked-worktree legacy
  WorkItems divergence and prove `build.complete` accepts an already canonical Done and `build.abort`
  closes one canonical active Work exactly once after a no-write Host outcome. Negative tests prove
  byte-identical canonical/legacy/build state for opposite or ambiguous canonical terminal, Host
  `Emitted` without matching canonical readback, malformed/unknown transport, Docker, changed binding, changed Work id, and commit-time
  authority races.

### 2026-08-02 Addendum: Legacy Agent Identity Canonicalization

#### Acceptance scenario

- **AS-90.45 — Exact legacy built-in Agent identity is canonicalized once**: Given an exact durable
  Session uses a typed built-in Agent identity while a legacy canonical Current row or WorkAgentRef
  stores that same built-in through its historical display name or accepted alias, when
  `workspace.ensure` validates the same Session, owner, repository/worktree/branch, and unique
  execution container, then the same recovery transaction canonicalizes every accepted reference to
  the Agent command identity and emits at most one sparse corrective Work event. A response-loss retry
  emits no duplicate event, and the immediately following bound update and terminalization pass their
  unchanged strict authority checks. Empty, reserved Shell, foreign provider, ambiguous attachment,
  and case-different Custom Agent identities remain fail-closed and byte-identical.

#### Success criterion

- **SC-452:** RED/GREEN recovery tests reproduce Current-only, WorkAgentRef-only, and missing-Current
  legacy `Codex` state; prove one-time canonicalization to `codex`, idempotent response-loss retry,
  and subsequent bound update/terminal reachability; and prove zero mutation for foreign, empty,
  reserved Shell, ambiguous, and case-different Custom identities.

### 2026-08-03 Addendum W-31: Workspace Operation-Local Governance Outcomes and Exact Unbound Recovery

#### Acceptance scenario

- **AS-90.46 — Exact unbound Session recovers through operation-local continuation**: Given a durable Host Session exactly matches Session ID, provider/runtime target, repository/project root, worktree, branch, and execution container; both linked owner and execution binding are absent; and trusted ECR/generation authority identifies one Active predecessor, when `execution.status` evaluates recoveries, then it advertises only candidates whose operation-local prerequisite probe passes and does not advertise `workspace.ensure` before binding. When `execution.continue` runs, it derives owner/predecessor from trusted state and atomically prepares one successor, installs the Session link and binding, activates generation/capability, and validates readback. A historical rebound audit remains valid against its immutable ledger prefix but its old binding stays stale. After continuation, `workspace.ensure` may become reachable and its successful projection recovery makes `workspace.update` reachable. Partial absence, wrong owner/repository/root/worktree/branch/Session/runtime, foreign or stale binding, Docker/Host mismatch, ambiguous attachment, audit tamper, and concurrent loser all remain byte-identical fail-closed.

#### Success criterion

- **SC-453:** RED/GREEN tests reproduce the valid-ledger exact-unbound Session and prove status suppresses impossible ensure, continue returns one `successor_created`, Session link/binding and generation/capability read back exactly, historical audit remains valid but stale, and ensure→update becomes reachable. Probe-success candidates pass execution preflight under the same snapshot. Structural/transient/unknown transport diagnostics stay operation-local. Negative tests for partial state, authority/integrity/identity mismatch, audit head/hash/writer tamper, duplicate operation, wrong topology/runtime, Docker/Host mismatch, and concurrent continuation preserve all bytes. Full #3419 regression, cross-SPEC lifecycle E2E, strict verification, coverage at least 90%, and canonical readback pass.

### 2026-08-05 Addendum W-32: Defunct Active Continuation and Capability-Epoch Safety

#### Acceptance scenario

- **AS-90.47 — Exact defunct Active authority enters one coordinator successor**: Given an
  integrity-valid current Active owner and its exact producing Session, when a fresh or Issue Monitor
  launch requests producing authority and the shared continuation coordinator proves that the
  producing runtime is defunct, then the coordinator records one audited predecessor settlement and
  creates or replays one Prepared successor. The launch surface receives only the typed prepared
  binding, activates it through the existing SessionStart contract, and reports success only after
  exact readback. Defunct proof requires the current owner/binding and an absent launch handshake,
  plus exact current-epoch terminal evidence or an exact pre-issuance failure receipt; legacy
  generation-one evidence remains compatible only where no rotated capability exists. A live Host,
  Prepared takeover, active launch handshake, malformed or unreadable evidence, stale or untagged
  evidence for a rotated epoch, wrong Session/generation/binding, or a concurrent winner returns an
  indeterminate/conflict outcome and leaves every authority and projection byte unchanged. A delayed
  status from a replaced PTY incarnation cannot stop, revoke, or clean up the current runtime.

#### Success criterion

- **SC-454:** RED/GREEN tests start from the real fresh/Issue Monitor launch entrypoint with a
  stranded Active predecessor and prove one coordinator outcome, one audited predecessor settlement,
  one Prepared-to-Active successor, one exact capability token/epoch increment, authenticated
  SessionStart, and no direct launch repair. Race losers, sequential duplicate delivery, live or
  handshaking predecessors, Prepared takeovers, wrong owner/Session/binding/epoch, malformed receipt
  or sidecar, stale/untagged rotated evidence, and replaced PTY status preserve Session, runtime,
  ledger, pointer, capability registry, Work projection, wizard cache, and window linkage bytes.
  Failure-injection tests prove sidecar-first terminal publication and write-ahead pre-issuance
  receipts remain recoverable at each persistence boundary. Full Rust tests, strict format/clippy,
  filtered line coverage at or above 90%, canonical SPEC readback, independent authority review, and
  changed-surface user verification pass before delivery.

### 2026-08-12 Addendum W-33: Conflict-Free Tracked Work Event Shards

#### Acceptance scenario

- **AS-90.48 — Independent Work events merge without a custom driver**: Given two branches that
  share the same tracked Work history, when each branch records a different Work event, then each
  event is written once to a different deterministic immutable path and the branches merge cleanly
  with Git's default merge behavior. Intake from the merged worktree and fetched refs preserves both
  events exactly once. The legacy monolith remains readable but receives no new writes. A repeated
  event identity with identical bytes is idempotent; a repeated identity with different bytes,
  malformed or mismatched shard identity, incomplete source discovery, and an ordinary source-file
  conflict remain fail-closed and never report a false successful delivery.

#### Success criterion

- **SC-455:** RED/GREEN tests use the production writer on diverged branches and prove that distinct
  events create distinct tracked paths, `git merge-tree --write-tree` succeeds with the default
  driver, and merged local/remote intake contains both events exactly once. Tests also prove
  byte-identical replay, divergent same-ID refusal with byte preservation, filename/payload mismatch
  refusal, legacy plus shard dual-read, old transaction/settlement compatibility, incomplete-source
  rebuild deferral, exact-shard delivery settlement, and a real source conflict remaining a
  conflict. The focused Rust/Python/managed-asset suites, full affected-crate tests, strict format and
  clippy, coverage at or above 90%, canonical SPEC readback, independent review, and non-UI user
  verification result `n/a` pass before delivery.

### 2026-08-13 Addendum W-34: Manual Launch Generation Handoff

#### User scenarios and acceptance scenarios

##### US-91: A terminal holder does not block manual Launch Agent

- **AS-90.49 — Exact terminal holder auto-handoff**: Given a manual Issue-backed Launch Agent and an
  integrity-valid current generation whose exact producing Session/runtime is durably terminal, when
  the user selects Launch, then the shared continuation coordinator records one audited predecessor
  settlement, prepares or replays one successor, and the existing authenticated SessionStart path
  activates that successor. One click creates one usable pane without an intermediate generation
  conflict error. Completed and Blocked predecessors continue to use their existing successor paths.

##### US-92: A live holder remains an explicit user decision

- **AS-90.50 — Live-holder confirmation**: Given the exact current holder is live, when the user
  requests manual Launch Agent, then no new pane or authority mutation occurs before the existing
  Launch Wizard shows the holder identity and the choices `Stop and start successor`,
  `Move existing pane`, and `Cancel`. Move activates or relocates the exact local pane without
  changing generation state; Cancel closes the decision with zero mutation; Stop and start binds
  explicit intent to the displayed generation/holder, stops that exact local runtime, persists exact
  terminal proof, and succeeds only if the coordinator revalidates the same snapshot under lease.
  For a remote or Unknown holder the destructive action is unavailable and explains why.

##### US-93: Manual takeover does not weaken autonomous or concurrent launch safety

- **AS-90.51 — Origin and race isolation**: Given an Issue Monitor/startup launch, unknown or
  malformed liveness evidence, a changed holder/generation after confirmation, a Prepared takeover,
  an active launch handshake, duplicate submission, or a concurrent winner, when launch is evaluated,
  then the manual-only policy is not inferred, the losing request performs zero authority/projection
  mutation, and an actionable conflict is returned. Issue Monitor claim exclusion, session selection,
  and retry budget remain unchanged.

#### Success criterion

- **SC-456:** RED/GREEN tests cover genesis, Completed, Blocked, exact terminal Active, live local and
  nonlocal holders, Stop/Move/Cancel, stale confirmation, unknown/malformed proof, handshake and
  Prepared refusal, duplicate/concurrent winner, stale PTY events, and manual-versus-Monitor origin
  isolation. Route-complete coverage reaches authenticated SessionStart and proves one audited
  successor with exact readback and no error pane. Frontend contract tests prove shared modal/ARIA and
  Operator token use; fresh headed Chromium verifies dark/light display and zero console/page errors.
  Full Rust/frontend tests, strict format/clippy, coverage at least 90%, canonical section readback,
  independent authority/UI review, and user verification pass before delivery.

### 2026-08-13 Correction W-33b: Bucketed and Fixed-Spawn Work Event Shards

#### Acceptance scenario

- **AS-90.52 — Bucketed immutable delivery with fixed process count**: Given a repository with many
  local worktrees, fetched refs, legacy monolith events, previously written flat shards, and new
  bucketed shards, when Work event intake runs, then a new event is written to the deterministic
  two-hex bucket derived from its identity digest, all compatible sources are read exactly once by
  event identity, and fetched-ref discovery uses a fixed number of Git processes independent of ref
  and event counts. Missing stores are ordinary empty inputs; malformed, incomplete, symlinked, or
  same-ID divergent sources remain fail-closed without replacing an existing projection.

#### Success criterion

- **SC-457:** RED/GREEN tests prove deterministic two-hex bucketing, flat plus bucketed compatibility,
  wrong-bucket rejection, clean default-driver merge, fixed Git spawn count across many distinct
  refs, exact-once shared-blob decoding, first-run empty-source preservation, missing Python shard
  parents as an empty source, review-requested rebuild-marker/empty-store/temp-residue behavior, and
  unchanged true source-conflict detection. Focused/full Rust and Python suites, strict format/clippy,
  coverage at or above 90%, canonical section readback, independent review, fresh non-UI verification
  n/a, commitlint, push, and fresh pre-PR evidence must pass before delivery.

### 2026-08-15 Update: Issue Related Work Resume request identity and recoverable feedback (Phase W-35 / US-94)

#### Additional Success Criteria (US-94)

- **SC-458**: Headed Chromium の embedded-frontend test が実クリックから identity payload、
  failure feedback、timeout 後の再描画までを検証し、dark / light の両 theme で console / page
  error がないことを確認する。

- **SC-459**: Rust regression tests が empty identity の非キャッシュ、canonical operation identity
  と invalid Work identity による既存 replay binding / waiter の非変異、その後の valid replay と
  conflict semantics の維持を検証する。

### 2026-08-21 Addendum W-36: Primary-Agent Work Terminal Authority and In-Place Recovery

#### Acceptance scenarios

- **AS-90.53 — Primary-only agent terminal mutation**: Given one Active Execution generation and canonical nonterminal Work, when a delegated helper inherits the same gwt Session, cwd, and Host capability but lacks or mismatches the durable provider-root identity, then `workspace.update` Done and every agent-reachable Work terminal operation fail before any Work, projection, settlement, verification, build, or Execution mutation. The primary actor with the same current generation may perform the legitimate terminal operation exactly once.

- **AS-90.54 — Nonterminal delegation remains valid**: Given the same delegated helper, when it publishes a nonterminal progress update, then the existing same-Session sparse update remains accepted. Provider-root validation is operation-local and does not turn the provider conversation identifier into generic mutation authority or tracked provenance.

- **AS-90.55 — Terminal refusal is diagnosable**: Given the canonical Work is already terminal, when the active primary Session calls `workspace.ensure` or `workspace.update`, then the JSON result returns a stable machine-readable terminal code and details containing the Work id, terminal kind, terminal event id, terminal time, source operation or `unknown` for legacy history, recoverability, and the exact recovery operation. Repeated diagnosis reports the original terminal event rather than the time of the latest refusal.

- **AS-90.56 — Exact in-place recovery**: Given the canonical Work is Done while the exact same Session and Execution generation remain Active, when the primary actor explicitly invokes `workspace.reopen` with a non-empty reason and the observed terminal event id, then one Resume event reactivates that Work and normal `workspace.update` succeeds without a fresh launch. Discarded Work, foreign or replaced Session/generation, ambiguous assignment, changed terminal event, missing primary-actor evidence, and implicit `workspace.ensure` recovery remain fail-closed and byte-identical.

- **AS-90.57 — Guidance cannot instruct helpers to settle the parent**: Given generated coordination guidance is consumed inside a delegated helper, when helper completion instructions are rendered, then they require returning results to the primary actor and prohibit `workspace.*`, `execution.*`, `build.*`, and `pr.*` lifecycle/settlement operations. The primary actor retains final Work and delivery responsibility.

#### Success criteria

- **SC-460:** Host/local integration tests reproduce a delegated helper with the same gwt Session and capability but missing or foreign provider-root evidence, prove all terminal intents are typed zero-mutation refusals, prove a nonterminal update still succeeds, and prove the primary actor terminal positive control emits exactly one event.

- **SC-461:** Persistence and compatibility tests prove each agent-reachable terminal writer stamps non-secret source/generation metadata, legacy events remain readable as `unknown`, raw provider ids never enter any tracked or diagnostic surface, and additive readers work across rolling Host versions.

- **SC-462:** Diagnosis tests prove terminal `workspace.ensure` and `workspace.update` return the exact event id/kind/time/source and reachable recovery in local and bridge JSON forms without flattening structured details.

- **SC-463:** Recovery tests prove Done to explicit Resume to normal update, response-loss idempotency, compare-and-swap race refusal, and byte-identical negatives for Discarded, foreign/replaced/terminal generation, ambiguous Work, changed event id, and delegated-helper callers.

- **SC-464:** Managed-asset tests prove English/Japanese coordination guidance and materialized Claude/Codex copies prohibit helper settlement while retaining the primary final-delivery sequence. Focused/full Rust and managed-asset suites, strict format/clippy, filtered coverage at or above 90%, independent authority review, canonical section roundtrip, non-UI verification, truthful commit/push, and fresh pre-PR evidence must pass before delivery.

### 2026-08-24 Addendum W-37: Startup Defunct Active Generation Reaper

#### Acceptance scenarios

- **AS-90.58 — Repository-wide exact batch settlement**: Given one or more repository trusted roots containing multiple integrity-valid canonical owner ledgers, when startup runs, then each root is enumerated once and every current Active generation whose exact holder is revalidated as missing, terminal, or defunct is transitioned to Blocked in that startup. Already terminal/non-current ledgers are observed only, and the next fresh launch may use the existing Blocked-successor path.

- **AS-90.59 — Live, restore, handshake, race, and I/O safety**: Given a live or Unknown holder, a holder selected by exact startup restore, an active launch handshake, a first launch whose durable launch receipt still stands while no process has stood for it or the gwt that started it has died, a Prepared continuation/takeover, changed owner/generation/binding/head, malformed or unreadable evidence, a dangling/present-but-unreadable Session path, or any non-NotFound I/O error, when the batch reaper evaluates it, then authority, ledger, projection, pointer, Session, runtime, Work, pane, capability, and claim bytes remain unchanged. Provider equality is not used as liveness evidence.

- **AS-90.60 — Audited, idempotent, failure-isolated startup**: Given multiple stale owners, concurrent launch/recovery, response loss, a ledger-first partial write, or one owner/root inspection failure, when startup reaps the batch or retries, then each successful Active→Blocked decision has one deterministic audit event with owner, generation, binding, holder, exact reason, time, and operation identity; retry repairs its own partial write without duplicate settlement; concurrent losers make zero mutation; other owners and startup continue.

#### Success criteria

- **SC-465:** RED/GREEN coverage proves 125+ synthetic owners, same-repository root deduplication, multiple stale owners in one startup, missing/stopped/interrupted/defunct/live/unknown holders, exact restore protection, handshake/Prepared fences, legacy compatibility, provider independence, root/entry/Session/runtime I/O classification, dangling Session symlink, generation/Session races, deterministic audit/idempotency, ledger-first repair, byte-identical unrelated state, bounded enumeration, and exact readback. Focused and full Rust tests, strict format/clippy, coverage at least 90%, canonical section roundtrip, independent authority review, and fresh non-UI verification must pass before delivery.

### 2026-08-25 Addendum W-38: Portable Tracked Worktree References

#### Acceptance scenarios

- **AS-90.61 — Portable tracked write**: Given a Work event whose execution container identifies the
  exact owning worktree with a macOS, Linux, or Windows absolute path, when the tracked shard writer
  publishes the event, then the immutable payload stores `.` and contains no home directory, drive
  prefix, account name, or other host-specific path segment. The machine-local projection continues
  to use its original usable absolute path.

- **AS-90.62 — Source-aware dual read**: Given a new portable shard and a historical absolute-path
  shard, when a local worktree source is ingested or rebuilt, then the portable `.` resolves to that
  source worktree, the historical absolute value remains readable under legacy semantics, and
  same-branch distinct worktrees remain distinct. A fetched-ref source with no local worktree uses its
  branch identity and never resolves `.` against process cwd.

- **AS-90.63 — Immutable and frozen compatibility**: Given legacy `.gwt/work/events.jsonl`, flat
  shards, bucketed historical shards, and a retry of an event id first written by the old format,
  when the new writer and readers run, then no historical byte is rewritten, truncated, or appended;
  the old same-id shard is accepted idempotently; and every new event uses one canonical bucketed
  shard.

- **AS-90.64 — Mismatched root fails closed**: Given a new event carries an absolute or escaping
  relative worktree path that does not identify the exact owning tracked-event root, when a batch is
  prepared, then the complete batch is rejected before shard, WorkItems, projection, journal, or
  transaction state changes.

#### Success criterion

- **SC-466:** RED/GREEN contract tests cover macOS, Linux, Windows drive, and UNC classification;
  portable tracked bytes; zero-mutation root mismatch; old-format same-id retry; local source
  resolution; fetched-ref no-cwd behavior; same-branch multi-worktree separation; historical
  absolute-path read compatibility with byte-identical sources; frozen legacy monolith; immutable
  bucket layout; and every tracked writer route. Focused and full Rust suites, strict format/clippy,
  filtered coverage at or above 90%, canonical section readback, independent review, commitlint,
  push, and fresh pre-PR evidence must pass. User Verification Result is `n/a` because W-38 changes no
  UI surface.

### 2026-08-27 Addendum W-39: GC-Resilient Generation Publication Recovery

#### Acceptance scenarios

- **AS-90.65 — Exact publication reconstruction before fresh launch**: Given an integrity-valid current owner ledger whose current generation is bound to the exact recreated worktree and whose worktree projection or generation pointer is absent after GC or an interrupted ledger-first write, when a fresh linked-owner launch starts, then launch preflight republishes the ledger's exact effective projection followed by its matching pointer, performs strict readback, and continues through the existing live, terminal, or unreachable-holder routing without returning the pointer-missing error.

- **AS-90.66 — Foreign, stale, corrupt, and I/O evidence remains fail-closed**: Given a foreign worktree pointer or projection, a different worktree binding hash, malformed owner ledger, changed current generation/head, ambiguous authority, or any non-NotFound I/O failure, when launch preflight evaluates repair, then pointer, projection, ledger, Session, Work, capability, and launch receipt bytes remain unchanged and launch returns an actionable error. A stale owner must never overwrite a newer worktree publication.

- **AS-90.67 — Repair is idempotent and preserves strict-reader semantics**: Given missing publication is repaired once or a successful repair response is lost, when the same preflight runs again, then it performs no generation/lifecycle/history mutation, returns the same strict authority, restores the worktree retention marker, and does not create a successor by itself. Strict ledger readers remain side-effect-free and continue to reject partial authority outside the explicit recovery seam.

#### Success criteria

- **SC-467:** RED/GREEN execution-state and launch integration tests reproduce the exact Issue #3759 error, prove exact projection/pointer reconstruction and successful fresh launch over an unreachable historical holder, and prove zero-mutation refusals for foreign, stale, corrupt, and I/O cases. Focused and full Rust tests, strict format/clippy, at least 90 percent coverage, canonical section roundtrip, independent authority review, isolated headed launch verification, truthful commit/push, and fresh pre-PR evidence must pass before delivery.

### 2026-09-01 Addendum W-40: AI-Generated Per-Agent Names

#### Acceptance scenarios

- **AS-90.68 — AI generation, not a static vocabulary**: Given a new non-PM Agent Session, when managed launch/hook guidance is delivered, then it requires the Agent AI to generate a short one-word English proper-name candidate and invoke pane.name as its first action before other work or a user response. Production code contains no fixed name vocabulary and does not launch a second provider/model request.（廃止、2026-12-27 に明記：担当に名前を考えさせず、gwt が言語ごとの名前の一覧から選んで割り当てる。本仕様の「W-40 revision (2026-10-15)」、#3824）

- **AS-90.69 — Authenticated unique assignment**: Given an AI candidate, when the current producing Session calls pane.name, then the Host resolves only that Session's own live non-PM window, validates the candidate, and serially assigns a case-insensitively unique name across extant non-PM Agent windows. A foreign, stale, observation-only, missing, or PM caller makes no mutation.

- **AS-90.70 — Collision, retry, and lifetime stability**: Given the AI candidate is already assigned, when another Agent submits it, then gwt appends the smallest available numeric suffix to that AI-generated base. Repeating pane.name for an already named Session returns its existing name without renaming it. Window restore and in-place restart retain the same assigned name; closing the window releases it.（一部置き換え、2026-12-27 に明記：名前に数字を付けず、一度使った名前は窓を閉じた後も使い回さない（付いた名前が復元の後も変わらないことは有効）。本仕様の「W-40 revision (2026-10-23)」、#3824）

- **AS-90.71 — Name-first projection on every requested surface**: Given a named Agent, when the user inspects its window, FleetView, Kanban card, or pane listing, then the worktree-form badge shows the Agent name instead of Branch-backed, the window title begins with the Agent name and then the work purpose, FleetView and Kanban use the name as primary identity, and pane output exposes the same name. Worktree form and provider remain secondary metadata. An unnamed legacy/new window shows a neutral Naming… state rather than inventing a static name. PM windows receive no generated name; PM reports continue to use the name-first window title under SPEC #3431 FR-149.（一部置き換え、2026-12-27 に明記：画面では担当を名前ではなく、課題の番号と題、ツール、モデルで見分け、FleetView とカンバンの画面は無い（PM に名前を割り当てないことは有効）。specs/core/work-slots.md FR-002・FR-003、#7007）（追記、2026-12-31：`pane.list` にも名前を出さない）

#### Success criteria

- **SC-468:** RED/GREEN Rust, managed-guidance, frontend, and real-browser tests prove Agent-authored candidate flow, absence of a static vocabulary/second LLM call, authenticated self-only assignment, case-insensitive collision suffixes, idempotency, stale/PM refusal, legacy deserialization, restore/in-place stability, additive pane/protocol output, name-first title/card projections, and neutral unnamed state. Focused and full Rust/frontend/managed-asset suites, strict format/clippy, at least 90 percent coverage, canonical section readback, isolated headed Chromium in dark and light themes with no console/page errors, truthful commit/push, and fresh pre-PR evidence must pass before delivery.（一部置き換え、2026-12-27 に明記：名前は gwt が一覧から数字を付けずに割り当て、画面は担当の名前でなく課題の題とツールで示す（自分の窓だけを変えられること、前の記録を読めることは有効）。本仕様の「W-40 revision (2026-10-15)」「W-40 revision (2026-10-23)」、specs/core/work-slots.md FR-003）

### 2026-10-13 Addendum — 記帳に使う gwtd バイナリを取り違えない（PM 登録）

- **AC-W-BIN-1**: protocol または build identity が Host と異なる gwtd から `workspace.update` を実行すると、書き込み前に拒否され、拒否文に正しいバイナリのパスが含まれることを、テストで確かめる。

- **AC-W-BIN-2**: 上記の skill 本文に区別が明記されていることを、guidance テストで確かめる。

### W-40 revision (2026-10-15): Issue #3824 AC-10 through AC-16

- AC-10/12: persist an optional Agent name with Board authorship and include it in board.show, hook Board context, and Board UI. Named issue-related Agent rows and Kanban show name first with optional provider. PM/legacy unnamed entries retain their existing display. Headed Chromium dark/light assertions and screenshots cover Board and Issue/Kanban identity with zero console/page errors.（一部置き換え、2026-12-27 に明記：掲示板の画面は無く、課題の行は担当の名前でなく動いているツールの名前を出す（前の記録に残る名前をそのまま出すことは有効）。specs/gui/board-window.md の変更注記（v9）、specs/gui/issue-window-sole-work-surface.md FR-032・FR-061、specs/core/work-slots.md FR-020）

- AC-11/16: gwt chooses uniformly from a language-specific catalog (at least 200 Japanese Katakana and 200 English names). Use the project's effective output language at assignment; unknown languages fall back to English. Reserve exact names forever in a project-scoped machine-local append-only history under an exclusive file lock. Existing names are retained and seeded into reservations. Concurrent live Agent initials are distinct. Retained stopped/error windows reserve their initial until window closure, so an in-place restart never changes the name or collides with a later launch. Closing releases the initial but never the full name. On catalog exhaustion use the existing suffix convention while never reusing an exact historical name. If all initials are occupied, refuse an additional assignment with an actionable diagnostic rather than silently violating uniqueness. Tests allocate 1000 names for ja and en, prove zero duplicates, historical reservation, active initial separation, and most frequent initial <=15%.

- AC-14: assign before a new non-PM window is published, and name unnamed restored windows through the same runtime seam without requiring pane.name. Until allocation succeeds, render the existing purpose/title/branch rather than Naming…. pane.name stays idempotent and self-only; its legacy candidate is accepted but is not a source of the assigned name.

- AC-13: issue.monitor.status active launches carry the exact assigned name so PM reporting uses '<name> is handling <work>' with Issue ids as supplementary references. Managed PM reporting/escalation guidance uses the name as subject and names both parties on handover.（廃止、2026-12-27 に明記：PM の報告は、担当の名前でなく、課題の題と番号を主語にする。specs/core/work-slots.md FR-003 と「外す順番」の段 3）

- AC-15: retain names in Issue comments at ownership start, handover, PR creation, and completion; include the responsible name in the PR body. Preserve existing authorized GitHub mutation paths, deduplicate lifecycle notices, and do not introduce direct gh writes.（一部置き換え、2026-12-27 に明記：Issue、PR、コメントには担当の名前を書かず、ツールとセッションと PM を 1 行で残す（決まった道だけで書くこと、同じ知らせを重ねないことは有効）。specs/core/github-identity-separation.md FR-023）

## 非機能要件

なし（原典に NFR の ID を持つ項目はない。性能・件数などの数値条件は、各節の機能要件と成功基準に含まれる）。

## 依存仕様

フロントマターの depends_on は空にしてある。次の仕様との関係（どちらが親か、記述の重なり）はレビューで確定する。

- autonomous-work-model（#3214）：ユーザー向けの語彙と画面の owner（差異注記 (3)）。
- workspace-projection-split、workspace-persistence、workspace-purpose-first-summary、workspace-initialization：同じ領域の仕様。本仕様との境界は整理していない。
- agent-management（#1921）：Recovery と generation の境界を共有する。
- agent-interruption-lifecycle、post-restart-session-authority、terminal-execution-successor-path、execution-gate-removal、project-data-directory、pm-agent、issue-auto-improve-monitor ほか：本仕様（#2359）を参照している。参照元は specs/ に 21 ファイルある。

## 変更履歴

- v1 r1（2026-12-07、#8149）：Issue #2359 から転記。原典はコメント格納型（`artifact:spec` 6 分割、2026-12-05）で、index マップが指す版を現行形とした。原典の節を保ったまま、項目を ID の種類で固定見出しへ機械的に振り分けた。基底（US-1〜US-50、2026-05-06 のコメント）は転記していない。現行との食い違い 4 件を差異注記として記録し、内容は原文どおりとした。
- v1 r2（2026-12-10、#8149）：位置づけを明記した（オーナー裁定：本ファイルは移行元の記録、正本は新仕様）。条文は変えていない。
- v2 r2（2026-12-24、#5767）：FR-352・FR-464・FR-3447-2 に、完了したタスクの worktree の片付けの正本が specs/workspace/worktree-cleanup.md であることを注記した。条文は変えていない。
- v3 r1（2026-12-24、#5767）：意味変更。FR-3447-2 の「自動では消さない」に、利用者が `auto` を選んだプロジェクトの完了したタスクという例外を認めた。`propose` では消さない。
- v3 r2（2026-12-24、#8150）：FR-482 に、取り込みの正本が specs/workspace/work-history-intake.md であることを注記した。条文は変えていない。
- v4 r1（2026-12-25、#8153）：意味変更。Issue #4624 の起動時の確認に、同じ branch の push 済みの先端からの遅れを加えた。
- v5 r1（2026-12-25、#8153）：意味変更。FR-386 に、調べた結果を残す期間と、調べ直す時を加えた。
- v6 r1（2026-12-26、#8153）：意味変更。FR-387 に、開いた後にも取り込む時と、AI の要約を頼み直さないことを加えた。
- v7 r1（2026-12-26、#8153）：意味変更。FR-386、FR-391、SC-262 を、PR の取り込みを完了と記録する今の動きと #5041 に合わせた。Git だけで分かった時は、これまでどおり表示だけにする。
- v8 r1（2026-12-26、#7007）：意味変更。FR-352 に、Done と Discard を断った理由を画面へ返すことを加えた。
- v9 r1（2026-12-26、#8509）：意味変更。identity のゲートが、PowerShell から渡す 1 つの envelope と `gwtd.exe` を読むようにした（Issue #8509 の節、AC-8509-1〜4）。
- v10 r1（2026-12-27、#8153）：FR-386、FR-391 に、完了と記録する条件（#5041）と、記録した完了は branch の更新だけでは戻らないことを書いた。動きは変えていない。
- v10 r2（2026-12-27、#8149）：意味を変えない整理。今の決定で古くなった受け入れ基準 22 件に、置き換えの印を付けた（廃止 9 件：SC-210、SC-211、SC-218、SC-228、SC-238、SC-312、SC-341、AS-90.68、AC-13。一部置き換え 13 件：SC-213、SC-216、SC-220、SC-233、SC-237、SC-256、SC-301、SC-370、AS-90.70、AS-90.71、SC-468、AC-10、AC-15）。文面は変えていない。
- v11 r1（2026-12-27、#8149）：意味変更。FR-W-BIN-2 に、gwt 自身を直す時の gwtd の使い分けを書いた。オーナーの決定（「インストール済みのgwt」）。AGENTS.md と担当への案内は、これまで逆のことを書いていた。
- v11 r2（2026-12-30、#9734）：明記。AS-90.59 の「変えてはいけない物」に、初めての起動の途中（launch receipt が残っていて、プロセスの記録がまだ無いか、始めた gwt が落ちた時）を加えた。プロセスが立って終わった後は、今までどおり閉じる。プロセスが立つまでの 1〜2 秒の間に定期の片付けが走ると、始まったばかりの作業を閉じていた。
- v12 r1（2026-12-31、#9838）：意味変更。FR-389 に、PR の記録に付いた状態を Work の状態に当てないことを加えた。別の端末で完了した後に作られた PR の記録を取り込むと、動いている Work が完了になっていたため。
- v13 r1（2027-01-01、#9838）：意味変更。FR-389 の、前の版で完了にした Work の直し方を改めた。履歴を切り詰めた Work は、閉じた記録が見つからなくても開き直さない。終了の記録が失われた Work を、動いているものと取り違えて開き直していたため。
- v13 r2（2027-01-02、#9838）：明記。FR-389 の「利用者の明示の Resume」が何を指すかを書いた。開くのは状態を明示した Resume の記録で、利用者の Continue work と、閉じていない端末での再開の起動が書く。agent の `workspace.reopen` は Done の記録を求め（FR-637）、PR の記録で閉じたままの Work には使えない。動きは変えていない。
- v14 r1（2026-12-31、#7007）：意味変更。AS-90.71 の `pane.list` から、担当の名前を外した（work-slots FR-002）。
