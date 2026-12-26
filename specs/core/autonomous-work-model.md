---
id: autonomous-work-model
title: Autonomous 時代の作業モデル（Issue / Execution 2概念・Issue Monitor 主実行）
area: core
version: 6
revision: 3
status: current
depends_on: []
issues:
  - 3214
supersedes_issues:
  - 3214
---

# Autonomous 時代の作業モデル（Issue / Execution 2概念・Issue Monitor 主実行）

> 転記注記: 原典は Issue #3214 のコメント格納型 SPEC（コメント ID 4921751849、2026-07-09 投稿の spec artifact。本文＋2026-07-09／07-16／07-17／07-21／07-27／08-04／08-05／09-15／09-19 の各 Amendment と 2026-08-07 Current Baseline・2026-08-10 Clarification を内包）。原典の FR-001〜FR-046 を転記し、受け入れシナリオ群を AC-001〜AC-043 へ、成功基準群を AC-044〜AC-067 へ対応付けた（対応表は specs/MIGRATION.md）。**改訂注記**: 2026-07-31 正式 Amendment と 2026-08-07 Current Baseline が下位本文に優先する。ユーザー向け概念は Issue / Execution の 2 つであり、Intake lane・spike session・in-place promotion は #3245（PR #3429）で廃止済み。FR-001〜FR-013 の intake 行動レーン前提の記述と FR-014〜FR-019 は superseded／withdrawn として履歴保存し、ephemeral detached worktree 機構そのものは Execution 単発起動用として存続する。FR-036 は 2 概念への限定に改訂済み、FR-041 は 2026-07-29 ユーザー裁定で「auto-merge はプロジェクト設定ではなく Issue 単位の `auto-merge` ラベル（登録テンプレートが既定付与、opt-out は登録時フィールドとラベル除去）」へ改訂済み（本ファイルの FR-041 は改訂後の内容で転記）。コメント側の裁定（2026-07-28: 本 SPEC を新方針の primary owner とする確定、Phase 13／15 の execution Issue への切り出し）も本注記に記録する。未完了 scope は Phase 12（Resolved(PR) での slot 解放と再キュー）・Phase 14・Phase 15（Issue surface 統合）・Phase 16（Execution surface／Workspace 語彙整理）である。

## 目的と対象範囲

autonomous Issue Monitor の完成を前提に、gwt の作業モデルを「人間は Issue の登録・整形・opt-in 判断（キュレーション）に集中し、producing work の実行は Issue Monitor に一本化する」形へ再定義する。

対象範囲:

- ユーザー向け概念モデル（Issue / Execution の 2 概念）と各概念の責務
- Issue Monitor を唯一の executor とする実行一本化と、PM（#3431）による起動指示の境界
- ephemeral detached worktree による Execution の隔離 materialization
- readiness（plan/tasks 整備）判定と `hold` ラベルによる除外契約（Phase 13）
- Resolved(PR) による slot 解放・自動再キュー・Done 判定のパイプライン責務境界
- agent-facing な Issue lifecycle mutation（`issue.close`／`issue.reopen`／`issue.label`）の契約
- 旧 Intake session の recoverable lifecycle（履歴 scope。当時の FR-020〜FR-034）

## 対象外

- 1 つの Issue に複数エージェントを並行投入する探索モード（#3200 の「1 agent : 1 Work」と衝突）
- offline／GitHub 非接続／local-only リポジトリのサポート
- 1 worktree に複数 session を同居させる session 多重化基盤
- `pr.close`、lifecycle operation による Monitor stop／requeue・claim 解放・label の暗黙変更、複数 label の一括 remove と全 label 集合の置換、expected-revision／CAS protocol、lifecycle mutation の GUI／TUI surface
- 自由文 comment と lifecycle mutation の複合 transaction（原典 2026-09-15 Amendment の Out of Scope）

## 用語

- **Issue**: 自律パイプラインの司令塔。Issues ビュー（Knowledge Bridge）と Issue Monitor を統合した単一サーフェスで、キュー・優先順位・readiness・実行状態・NeedsHuman を一覧する
- **Execution**: 実行の現場。旧 Workspace 画面を再編したサーフェスで、Issue 起点・単発を問わず「動いている／中断中の実行」を全表示する
- **executor**: producing work の実行主体。本モデルでは Issue Monitor が唯一の executor。PM（#3431）は executor ではなく起動指示者
- **ephemeral detached worktree**: 既定ベースブランチ tip に detached HEAD で checkout した使い捨て worktree。名前付きブランチを持たず、branch-derived Work ID を発生させない
- **durable 正本**: チーム・マシンを跨いで永続共有される成果物の置き場。本モデルでは GitHub（Issue / `gwt-spec` Issue）
- **scratch**: マシンローカルで branch 非依存の作業ノート置き場。`~/.gwt/<repo-hash>/` 配下
- **readiness**: Issue が Execute 可能である状態。`gwt-spec` label 付き Issue は plan/tasks の両 section が存在し trim 後に非空になるまで `NotReady`
- **Resolved(PR)**: パイプラインの責務境界。PR 作成をもって Issue は「マージ未了だが解決済み」となり、実行スロットを解放する

## 振る舞い

- ユーザーは Issue を登録するだけでよい。ready な Issue は Issue Monitor が自動起動し、実装→PR 作成→Resolved(PR) まで人手ゼロで進み、スロットが解放されて次の Issue が起動する
- not-ready な Issue は起動されず、`NotReady` と理由「plan/tasks の整備が必要（gwt-plan-spec）」を保持する
- Resolved(PR) の PR で CI 失敗またはレビュー変更要求が発生すると、Monitor が検知して同一 Issue を自動再キューし fix を実行する。merge／close の検知で Done になる
- case-insensitive exact `hold` label の open Issue は自動実行対象外（`HoldExcluded`）となり、元 label を含む除外理由を保持し、scan ごとに再評価される
- PM は `issue.monitor.launch_now` で対象 Issue を priority 先頭化し即時スキャンを要求できる。claim・スロット会計・materialization・多重起動防止はすべて Issue Monitor 経路のままである
- Phase 15（Issue surface 統合）は lifecycle の producer ではなく、`MonitorInboxState` が提供する wire state の投影・描画だけを owner とする。未知状態を `Queued` 等へ丸めない

## 機能要件

### 基本モデル（本文。intake 前提の記述は Baseline により superseded）

- FR-001: gwt は intake session 種別を提供しなければならない。intake session は既定ベースブランチ tip への detached HEAD で使い捨て worktree を作成して起動し、名前付きブランチを作成してはならない（行動レーンとしての intake は #3245 で廃止。ephemeral detached worktree 機構そのものは Execution 単発起動用として存続）
- FR-002: intake session の worktree は session 終了時に自動破棄されなければならない。未コミット変更が残る場合は安全側（確認または退避）に倒し、silent なデータ破棄をしてはならない
- FR-003: intake session は branch-derived Work ID を発生させてはならず、Active Works 一覧に Paused として残ってはならない（intake として区別表示するか、一覧から除外する）。
- FR-004: intake session から Issue を登録できなければならない。登録は intake session の agent が `gwt-register-issue`（重複検索 → plain Issue / SPEC 判定 → 整形 body）で行い、durable な正本は GitHub に置く。Issue Monitor toolbar への bare-title 直接登録 UI は提供しない（2026-07-04 撤回）。
- FR-005: intake session は「登録+即 launch」ショートカットを提供しなければならない。実体は既存 Issue Monitor の Launch（human-gated）/ autonomous eligibility への引き渡しであり、新しい実行経路を作ってはならない。
- FR-006: producing work の実行（branch/worktree の materialization を含む）は Issue Monitor に一本化されなければならない。intake session は work worktree を直接作成してはならない（2026-08-04 補足: PM は `issue.monitor.launch_now` で起動指示ができるが executor ではない）
- FR-007: discussion notes（現 `.gwt/work/discussions.md`）および memory（現 `.gwt/work/memory.md`）の格納先を `~/.gwt/<repo-hash>/` 配下のマシンローカル scratch に移行し、git 追跡（branch 束縛）を廃止しなければならない。既存 repo-local ファイルは読み取り fallback / 移行パスを提供する。
- FR-008: durable なチーム共有成果物は GitHub（Issue / `gwt-spec` Issue）を正本としなければならない。scratch はマシンローカルであることを明示し、チーム共有が必要な学び・決定は GitHub 側へ反映する運用を guidance（coordination_guidance / skills）に組み込む。
- FR-009: Start Work の入口（canvas empty state ボタン・command palette の `start-work` / `spawn-agent` 項目）を完全撤去しなければならない。Launch materialization 機構自体は Issue Monitor の実行経路として維持する。既存ブランチ継続の picker は Start Work ウィザード内から独立導線へ移設する
- FR-010: Shell 起動、既存ブランチ継続（SPEC #2359 US-83 SelectExistingBranch）、NeedsHuman の手動 Launch、Paused Work の resume は、Start Work 縮退後も独立導線として機能し続けなければならない。
- FR-011: GitHub への Issue 作成が権限・接続などで失敗した場合、エラー理由を明示して fallback 導線を提示しなければならない。エラーの握り潰しや汎用メッセージへの丸めは禁止する。
- FR-012: intake session は他 session と並行実行できなければならない。各 intake session は独自の worktree を持つことで daemon（worktree 単位の RuntimeScope）と managed assets の隔離を維持する。
- FR-013: Issue Monitor の GitHub remote 解決は、active project root が workspace home の場合でも resolved child bare repo / main worktree root を Git operation cwd として使わなければならない。workspace home 自体が git worktree でないことを `.git` 不在エラーとしてユーザーに露出してはならない。

### 2026-07-09 Amendment: spike session と in-place promotion（withdrawn）

- FR-014: gwt は spike session 種別を提供しなければならない。spike session は intake session と同じ ephemeral detached worktree 機構で起動し、名前付きブランチを作成せず、owner Issue 無しで実装編集を許可する（2026-07-31 Amendment で withdrawn）
- FR-015: spike session は promotion 操作を提供しなければならない。promotion は (1) agent による文脈付き Issue 登録（gwt-register-issue 品質経路）、(2) 現 HEAD からの `work/issue-N` ブランチ作成、(3) session への owner link と Work 登録、を 1 フローで行い、同一セッションの in-place 続行を保証する。（withdrawn）
- FR-016: 単発対応の一級入口を command palette および canvas empty state に復活させなければならない（FR-009 の部分改訂）。入口は spike session 一本とし、事前登録型 fire-and-forget は既存の Add Issue → Issue Monitor 導線が担う。bare-title 直接登録は SPEC #3165 Addendum の方針どおり主導線にしない。（withdrawn。単発起動は FR-037 の Execution 単発起動として存続）
- FR-017: FR-006 の例外として、promotion 後の spike session は Issue Monitor を経由せず in-place で producing work を続行できる。この例外は spike 昇格経路に限定する。（withdrawn。FR-006 の例外記述は 2026-07-31 Amendment で削除）
- FR-018: managed hooks（workflow-policy 等）は session 種別（intake / spike / execution）を判別し、spike では owner-gate を編集許可側に緩和しなければならない（**SPEC #3248 の LaneProfile registry に spike profile を追加する**）。 **2026-07-28 訂正**: 参照先を SPEC #3247 から SPEC #3248 へ一本化した。lane 機構の owner は #3248（LaneProfile registry・`crates/gwt-skills/src/lane.rs`）が継承しており、#3247 は初版として delivered 扱いになるため、新規 lane の追加先として #3247 を参照してはならない。（withdrawn。lane 機構自体が #3245 で廃止）
- FR-019: spike session は Active Works 一覧に Paused 残骸を発生させてはならない（FR-003 準用）。昇格後は通常の Work として表示する。（withdrawn）

### 2026-07-16 Amendment: Recoverable Intake lifecycle（履歴 scope）

- FR-020: Intake launch は worktree materialization／provider spawn の前に選択した base ref と不変の base OID を解決・永続化しなければならない。Launch Wizard の再構築で ephemeral base を消してはならない
- FR-021: すべての Intake は ephemeral worktree の外に Recovery Record を持たなければならない。session kind、worktree、base ref/OID、launch HEAD、initial prompt、provider/runtime、launch stage、root binding quality、checkpoint revision がプロセス喪失後も残る
- FR-022: 起動時は pruning の前に Intake recovery reconciliation と legacy import を実行しなければならない。未解決の recovery は worktree か再作成に十分な base 情報を保持する
- FR-023: Cleanup は versioned fingerprint で gwt-managed な Intake footprint 全体（session-kind metadata・reduced-skill 削除を含む）を分類しなければならない。一致しない変更は user-dirty として silent 削除をブロックする
- FR-024: Intake exact recovery は #1921 の authoritative binding と two-phase handoff 規則に従わなければならない。決定的な exact 拒否は記録済み base を変えずに checkpoint から継続し、非決定的な失敗は attention 状態に留める
- FR-025: Legacy Intake import は `.intake-*`、永続化 Session、workspace placeholder の全ソースを列挙しなければならない。強い証拠は自動 bind 可、cwd/time 証拠は確認を要する。legacy base metadata 欠損時は legacy worktree の HEAD OID に fallback し、現在の remote tip は使わない
- FR-026: Intake semantic checkpoint の更新は session/root スコープの complete-replacement CAS でなければならない。新規 root ユーザー入力は過去の semantic coverage を stale にする
- FR-027: Resolve/Discard は gwt 所有の recovery content を即時 purge し、30 日の dedupe tombstone のみを残さなければならない。未解決 content に時間ベースの失効はなく、provider 所有の履歴は削除境界の外にある

### 2026-07-17 Completion clarification

- FR-028: 現行形式の Intake Session records、pre-upgrade の `.intake-*` worktrees、永続化 Session records、workspace placeholders はすべて recovery 入力である。複数の現行・legacy Intake が共存でき、それぞれ別候補として残らなければならない。authoritative な recovery は自動継続し、attention 必須または曖昧な候補だけが #2359 の Recovery Center modal に現れる（廃止済み：設計正本 #7007 項目 151,259(1) の決定「Recovery Center は廃止する／いずれも作らない」により、この行のうち「Recovery Center」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- FR-029: Intake Board projection is forward-only from explicit public-safe structured milestones and, for legacy recovery, at most one user-confirmed current recovery summary. It MUST NOT reconstruct or backfill historical Intake discussion, transcript content, decisions, or timestamps. Missing historical Intake entries before this capability was introduced are expected behavior.

### 2026-07-21 Amendment: Intake/Execution restore-decision parity（履歴 scope）

- FR-030: Intake と Execution は #1921 FR-158〜FR-165 の close/restore 決定を共有しなければならない。明示的な Stop／Close は起動時復元を無効化し、既知の未閉 interrupted Session は recoverable のまま残る
- FR-031: Intake launch MUST persist its lane and minimum base identity in the current Session ledger before provider spawn so process loss does not make the worktree appear unowned.
- FR-032: 起動時は現行 Session 所有権の reconcile と legacy import を Intake orphan pruning の前に行わなければならない。recoverable な現行 Intake worktree は保持し、閉鎖済みまたは未所有が証明された clean orphan のみ prune できる
- FR-033: Pre-ledger の close 状態は unknown であり unclosed ではない。import された records は自動起動してはならず、正確な provider session id があれば Quick Start から明示的に resume 可能でなければならない
- FR-034: 現在の develop 由来コードに merge されていないブランチの歴史的完了証跡は FR-030〜FR-033 を満たさない。最小互換挙動を forward-port し現行ブランチで再検証しなければならない

### 2026-07-27 Amendment: コンセプト整理（2026-07-31／08-07 に改訂）

- FR-035: Issues ビュー（Knowledge Bridge の Issue/SPEC 表示）と Issue Monitor は単一の Issue サーフェスに統合しなければならない。閲覧系（キャッシュ・セマンティック検索・Kanban・detail）と実行管理系（queue・priority・max_active・claim・実行状態）を同一サーフェスで提供し、`IssueMonitorInboxItem` / `KnowledgeListItem` の二重データモデルを解消する
- FR-036: ユーザー向け概念は Issue / Execution の 2 つに限定しなければならない（2026-07-31 改訂。当初の 3 概念（Intake / Issue / Execution）から Intake を概念ごと廃止）。「Workspace」の語彙・サーフェス・操作をユーザー向け UI から撤去する（#2359 US-85 の read-only 化を supersede）。branch⇄worktree⇄PR 帳簿、Session⇄Work 束縛、Board audience scope 等の内部責務は実装詳細として維持し、`workspace.update` 等の agent 向け操作は互換を保ちながら段階的に execution 系語彙へ寄せる（2026-12-24 注記：残っている画面の文言の撤去は、画面を作り直す #7007・#6943 で扱う）
- FR-037: 既存 Workspace 画面は「Execution」サーフェスとして再編しなければならない。Issue 起点・単発を問わず実行中／中断中の実行を全表示し、resume / Done / Discard / Execution 単発起動（ephemeral detached worktree・固有名なし）を提供する（2026-12-24 注記：画面の再編は #7007・#6943 で扱う）
- FR-038: Issue と `gwt-spec` Issue の区別は #3273 のとおり case-insensitive exact label match とし、区別の残る意味は readiness 判定に限定する。plan/tasks の両 section が存在して trim 後に非空になるまで not-ready とし、Monitor は起動せず `NotReady` と理由「plan/tasks の整備が必要（gwt-plan-spec）」を保持する。未チェック task は readiness を阻害しない。判定前に live `updatedAt` と cache generation を一致させ、refresh／parse 失敗時は fail-closed とする（2026-08-05 明確化: readiness の正本は `gwt-github::CacheEntry` の comment-resident section）
- FR-039: 自動実行はデフォルトとしなければならない（全 open Issue が候補。現行実装の追認であり、`trigger_label` の dead config は撤去する）。除外は case-insensitive exact `hold` label によるオプトアウト方式とし、`hold/*` や alias を暗黙採用しない。除外中の Issue は `HoldExcluded` と元 label を含む理由を保持し、scan ごとに再評価する。（2026-08-05 明確化: `hold` と not-ready が同時成立する場合は `HoldExcluded` を優先する）（置き換え、2026-12-25 に明記：割当は PM が Issue ごとに決めて積む。開いている Issue がすべて自動の候補になる形も、ラベルで対象を選ぶ形も使わない（オーナー裁定 2026-12-10、specs/core/scheduler.md FR-059・FR-009）。除外のラベルは、PM が割当を決めるときの材料になる。削除せず明記して残す）
- FR-040: パイプラインの責務は PR 作成までとしなければならない。PR 作成時点で Issue は Resolved(PR) 状態に遷移し、max_active スロットを解放して次の Issue の起動を可能にする。PR 後の CI 失敗・レビュー変更要求は Monitor が検知し、同一 Issue を自動再キューして追従する。merge / close の検知で Done とする（自動終了）。（取り下げ、2026-12-24。実装しない。実装エージェントは PR のマージと精算まで同じ課題を持ち、実行枠は精算で空く。正本は specs/core/scheduler.md FR-005 と specs/core/issue-completion-settlement.md）
- FR-041: auto-merge は Issue 単位の `auto-merge` ラベルで制御しなければならない（2026-07-29 ユーザー裁定による改訂。プロジェクト設定方式は不採用）。登録テンプレートがラベルを既定付与し、明示 opt-out は (a) 登録時フィールド、(b) 任意時点のラベル除去（kill switch）とする。`autonomous_mode` は既定 ON。#3200 の強い自動ゲート（実 CI パス + 独立レビュー + 受け入れ基準）の要件は緩和しない。エージェントがラベル付与／除去を実行できる operation（#3376）を前提として bundled-required 扱いにする（2026-12-24 注記：この改訂形で配送済み。その後の裁定65・68（2026-12-15）で、ラベルは無人実行の許可とマージの制御に使わなくなった。現行の正本は specs/monitor/issue-monitor-autonomous-mode.md FR-003・FR-018）

### 2026-09-15 Amendment: agent-facing Issue lifecycle mutation

- FR-042: `gwtd` は JSON operations `issue.close`、`issue.reopen`、`issue.label` を提供し、parser、help、workflow effect classification、canonical GitHub mutation guidance から到達可能にしなければならない
- FR-043: `issue.close` は `state_reason` を必須とし、値を `completed`、`not_planned`、`duplicate` に限定する。`duplicate` は `duplicate_issue_id` を必須とし、それ以外では同 field を拒否する。自由文コメントは mutation に含めず、必要なら独立した `issue.comment` を使う。active claim／materializing／running Execution がある Issue は zero-mutation で拒否する。fresh lookup で open かつ `will_close_target` の linked PR がある場合、`completed` は許可し、`not_planned` / `duplicate` は `confirm_linked_prs:true` を必須とする。Issue operation は PR または Monitor state を変更しない（2026-09-19 改訂: reason 必須化は #4249 の shipped 契約により superseded。optional validated reason が正本。duplicate support は #4489 の専管）
- FR-044: `issue.reopen` は exact case-insensitive `hold` label があれば許可し、無ければ `confirm_queue:true` を必須とする。reopen は Issue state だけを変更し、queue、claim、Execution、labels を変更してはならない（2026-09-19 再評価: 明示的な reopen は状態変更意図の表明であり追加確認は不要。Monitor の exact hold 除外と readiness が引き続き authoritative）
- FR-045: `issue.label` は `action:"add"|"remove"` と non-empty `labels` を受け取る。add は複数 label を 1 request で扱えるが、remove は `labels` の要素を exactly 1 とする。GitHub の add/remove 専用 endpoint を使い、全 label 集合を置換してはならない。policy label は case-insensitive exact match とし、remove `hold` は `confirm_queue:true`、remove `gwt-spec` は `confirm_design_gate:true`、add `auto-merge` は `confirm_auto_merge:true` を必須とする。effective delta が空なら confirm 前に no-op success とする。既存 `issue.edit` の labels 全置換はこの 3 つの危険方向を拒否し、`issue.label` と対応 confirm へ誘導して safety boundary を迂回させない。
- FR-046: 3 operation は fresh authoritative pre-read、最大 1 remote mutation、fresh authoritative post-read の順で処理する。cache-only snapshot は safety 判定に使わない。no-op と verified mutation success は `changed:false/true` で区別する。mutation response は Issue cache の根拠にせず、submit 後の response loss でも exactly 1 fresh post-read を行う。post-read mismatch は自動再試行せず、`remote_outcome_unknown`、`changed:null`、期待値と現在の state / labels を返す。readback 自体が不能な場合も `remote_outcome_unknown` とし、自動再試行しない。取得できた post-read は match / mismatch の双方で local Issue cache に反映する。（2026-09-19: FR-046 の適用範囲は新規 `issue.label` に限定され、既存 close/reopen は旧 transport 契約へ書き換えない）

## 受け入れ基準

### 基本モデル（原典 Acceptance Scenarios 1〜6）

- AC-001:（原典シナリオ 1）**intake 登録→monitor 実行**: Given intake session を起動している, when その agent に investigation Issue を登録させ monitor への launch を選ぶ, then 名前付きブランチを 1 本も作らずに Issue が GitHub に作成され、Issue Monitor が `work/issue-N` を起動時作成して実行を開始する。（intake 廃止後は Execution 単発起動＋登録経路に読み替える）
- AC-002:（原典シナリオ 2）**intake 残骸ゼロ**: Given intake session で登録・discussion を行った, when session を終了する, then その ephemeral worktree は自動破棄され、`git worktree list` / `git branch` に intake 由来の残骸が存在しない。
- AC-003:（原典シナリオ 3）**scratch の branch 非依存**: Given intake session で discussion notes / memory を記録した, when 別の worktree・別のブランチから同じ repo を開く, then 同じ notes / memory が（git merge を介さずに）参照できる。durable な決定は GitHub の Issue/SPEC 側に存在する。
- AC-004:（原典シナリオ 4）**Start Work 縮退後の残余導線**: Given Start Work の「Issue 無し新規作業」入口が縮退済み, when Shell 起動・既存リモートブランチ継続（SelectExistingBranch）・NeedsHuman の手動 Launch・Paused resume を行う, then いずれも従来どおり機能する。
- AC-005:（原典シナリオ 5）**権限エラーの明示**: Given GitHub への Issue 作成権限がない環境で intake session を使う, when 登録を試みる, then エラーが握り潰されずに理由が明示され、fallback（手動での Issue 作成 / ad-hoc 経路）への導線が提示される。
- AC-006:（原典シナリオ 6）**workspace home からの Issue Monitor scan/launch**: Given active project root が `.git` を持たない workspace home で、その配下に child bare repo が存在する, when Issue Monitor が scan または launch 前に GitHub remote を解決する, then `git remote get-url origin` は workspace home 直下ではなく resolved child bare repo / main worktree root で実行され、`.git` 不在エラーで scan/launch が止まらない。

### spike（原典シナリオ 7〜11、withdrawn）

- AC-007:（原典シナリオ 7）**spike 残骸ゼロ**: Given spike session を起動して編集した, when 昇格せずに session を終了する, then worktree は自動破棄され `git worktree list` / `git branch` に残骸が無い。未コミット/未昇格の変更が残る場合は安全側（確認または退避）に倒す（FR-002 準用）。
- AC-008:（原典シナリオ 8）**spike→in-place 昇格**: Given spike session で成果が出た, when 昇格を実行する, then agent が文脈付きの Issue を登録し、現 HEAD から `work/issue-N` ブランチが作成され、同一セッションがそのまま実装〜PR まで続行できる。
- AC-009:（原典シナリオ 9）**昇格時登録失敗の明示**: Given GitHub への Issue 作成が失敗する環境, when 昇格を実行する, then エラー理由が明示され、spike の作業内容は失われない（FR-011 準用）。
- AC-010:（原典シナリオ 10）**並行 spike**: Given 複数の spike session を起動する, when 並行して作業する, then 各 session は独自 worktree で隔離される（FR-012 準用）。
- AC-011:（原典シナリオ 11）**hook gate の出し分け**: Given spike session と intake session, when 実装ファイルを編集する, then spike では owner 無しでも編集が許可され、intake では従来どおりブロックされる。

### Recoverable Intake lifecycle（原典 AS-I12〜AS-I17）

- AC-012:（原典 AS-I12）Given an Intake launch has resolved its base but provider readiness has not completed, when gwt crashes, then the base OID, worktree identity, initial prompt, provider choice, and launch stage remain discoverable and no provider is spawned if the first recovery write failed.
- AC-013:（原典 AS-I13）未解決の Intake worktree がある起動時、cleanup より先に recovery/import 分類が完了し、user-dirty な Intake は silent に削除されない
- AC-014:（原典 AS-I14）reduced managed-skill 削除・hook/config materialization・`.gwt/session-kind.json` のみの Intake は gwt-managed として分類される
- AC-015:（原典 AS-I15）authoritative provider root がある Intake は再起動で自動 resume し、exact root が決定的に利用不可なら記録済み base を変えずに最新 checkpoint から継続する
- AC-016:（原典 AS-I16）Given several `.intake-*` worktrees and old Session/window records exist, when migration runs, then every candidate is imported idempotently; ambiguous provider matches remain separate confirmation choices.
- AC-017:（原典 AS-I17）Given an Intake is resolved or discarded, when lifecycle finalization succeeds, then local checkpoint/attachment content is purged immediately and only a 30-day deduplication tombstone remains; provider history is unchanged.

### restore-decision parity（原典 AS-I18〜AS-I21）

- AC-018:（原典 AS-I18）明示的に stop／close された Intake／Execution Session は再起動でどちらも自動 resume しない
- AC-019:（原典 AS-I19）crash や自然停止で未閉と既知の Session は両 lane とも exact provider session を resume し、Intake は先に記録済み worktree/base を復元する
- AC-020:（原典 AS-I20）close 証跡のない pre-ledger record は Quick Start 経由で提示され、lane 推定によらず自動起動しない
- AC-021:（原典 AS-I21）recoverable な Intake が clean ephemeral worktree を所有する場合、起動時 cleanup は orphan pruning の前に Session reconciliation でそれを保護する

### コンセプト整理（原典 AS-C01〜AS-C07）

- AC-022:（原典 AS-C01）Given Issue Monitor が有効, when ready な Issue を登録する, then 人手ゼロで自動起動→実装→PR 作成→Resolved(PR) まで進み、スロットが解放されて次の Issue が起動する。（2026-12-24：「PR 作成→Resolved(PR)」で枠を空ける部分は FR-040 とともに取り下げ。枠は精算で空く）
- AC-023:（原典 AS-C02）Given `gwt-spec` label 付き Issue の plan または tasks section が欠損または trim 後に空, when Monitor が scan する, then その Issue は起動されず `NotReady` と理由「plan/tasks の整備が必要（gwt-plan-spec）」を持つ。
- AC-024:（原典 AS-C03）Given Resolved(PR) の Issue の PR で CI 失敗またはレビュー変更要求が発生, when Monitor が検知する, then 同一 Issue が自動再キューされ fix が実行される。（FR-040 とともに取り下げ、2026-12-24。CI の失敗とレビューの指摘は、課題を持ち続けている実装エージェントが直す）
- AC-025:（原典 AS-C04 の改訂形）`auto-merge` ラベル付き Issue の PR が強ゲートを通過すると自動マージされ merge 検知で Done になる。ラベルなしでは人間のマージを待ち、merge 検知で同様に Done になる（置き換え、2026-12-25 に明記：`auto-merge` ラベルは全面廃止した（オーナー裁定 2026-12-15、裁定65・68）。PR は、ラベルによらずすべて同じ決まりで、必須の検査を通れば自動でマージされる。削除せず明記して残す）
- AC-026:（原典 AS-C05）Given case-insensitive exact `hold` label を付けた open Issue, when Monitor が scan する, then その Issue は自動実行の対象外の `HoldExcluded` となり、元 label を含む除外理由を持つ。（置き換え、2026-12-25 に明記：割当は PM が Issue ごとに決めて積む。開いている Issue がすべて自動の候補になる形も、ラベルで対象を選ぶ形も使わない（オーナー裁定 2026-12-10、specs/core/scheduler.md FR-059・FR-009）。Monitor の scan がラベルで対象を外す形は使わない。削除せず明記して残す）
- AC-027:（原典 AS-C06 の改訂形）実装後の GUI の全サーフェスに「Workspace」と「Intake」のユーザー向け語彙・操作が存在せず、Issue / Execution だけでワークフローが完結する
- AC-028:（原典 AS-C07 の改訂形）Execution サーフェスから単発起動を実行すると Issue 登録なしで編集許可付きセッションが起動し、必要なら Issue 登録へ進める

### lifecycle mutation（原典 AS-L01〜AS-L05）

- AC-029:（原典 AS-L01）open Issue に `issue.close` を実行すると、structured `state_reason` を伴う最大 1 回の mutation 後、fresh readback が closed state を返す。active claim / materializing / running Execution があれば mutation せず、通常の live launch は exact identity を使う `issue.monitor.stop` を先行するよう拒否する。fresh GitHub comments の remote active claim も拒否し owner identity を示す。ローカル launch が無い active generation または Prepared transaction は、その identity と `execution.status` による既存復旧診断へ誘導する。live/materializing transaction を無条件に解放する案内はしない。（一部置き換え、2026-12-27 に明記：動いている担当や claim があっても課題を閉じることは断らず、`state_reason` は付けなくてもよいが、GitHub の課題が閉じた状態になることは有効。FR-043 の 2026-09-19 改訂、AC-035・AC-043）
- AC-030:（原典 AS-L02）closed Issue に `issue.reopen` を実行すると、exact case-insensitive `hold` がある場合、または `confirm_queue:true` が指定された場合だけ reopen する。operation 自体は label と Monitor queue を変更しない。（2026-09-19 再評価で追加確認は不要に改訂）
- AC-031:（原典 AS-L03）`issue.label` は 1 call につき `add` または `remove` の一方向だけを変更する。add は 1 remote POST で複数 label を扱え、remove は 1 remote DELETE で 1 label だけを扱う。通常 label は確認不要だが、`hold` remove、`gwt-spec` remove、`auto-merge` add はそれぞれ専用 confirm が必要になる。（一部置き換え、2026-12-27 に明記：確認が要るのは `hold` を外す時だけで、`gwt-spec` と `auto-merge` のラベルは仕様や自動マージの判定に使わないので確認も要らないが、1 回に付けるか外すかの一方だけを行うことは有効。裁定68、裁定69（specs/core/work-item-model-unification.md FR-006））
- AC-032:（原典 AS-L04）fresh pre-read が既に目標 Issue state または label membership を満たす場合、mutation を行わず `changed:false` の no-op success を返す。mutation を送った場合も最大 1 回とし、fresh post-read が目標と不一致でも自動再試行しない。
- AC-033:（原典 AS-L05）close 直後に release guard が reopen するなど、post-read が反対状態を返した場合、operation は applied と偽らず、`remote_outcome_unknown`、`changed:null`、mutation を送信した事実、および現在の実 state / labels を返して呼び出し元に判断を委ねる。

### lifecycle mutation 受け入れ基準（原典 AC-42〜AC-47・AC-L1〜AC-L4）

- AC-034:（原典 AC-42）3 operation が JSON envelope と `gwtd --help issue` から到達でき、既存 `issue.edit` の通常 field/label semantics は維持される
- AC-035:（原典 AC-43）close の reason、duplicate identity、active Execution、linked closing PR の全 guard が mutation 前に評価され、拒否時の remote mutation は 0 回である（reason 検証部分は #4249 で充足、残りの旧 close 固有 subcriteria は 2026-09-19 の reduced scope で superseded）
- AC-036:（原典 AC-44）reopen は exact `hold` または `confirm_queue:true` を要求し、labels / queue / Execution を変更しない（2026-09-19 再評価で shipped 挙動により充足）
- AC-037:（原典 AC-45）label は片方向、add は 1 request、remove は 1 label/call、専用 endpoint、case-insensitive policy matrix を守り、無関係 label を保持する。`issue.edit` は危険方向 confirm の迂回路にならない
- AC-038:（原典 AC-46）no-op は 0 mutation、通常成功は 1 mutation、remote outcome unknown は再試行 0 回である。success は `changed:false/true`、不一致は `changed:null` で区別される
- AC-039:（原典 AC-47）close→release-guard reopen の競合を模したテストが、現在 state の返却と二度目の close 不在を証明し、fresh post-read と cache が一致する（2026-09-19: 本 delivery scope の外）
- AC-040:（原典 AC-L1）`issue.label` が add/remove と non-empty labels を受け付け、add は 1 POST、remove は exactly 1 label で 1 DELETE を使い、無関係 label が保持される。JSON/help/effect classification が operation を公開する
- AC-041:（原典 AC-L2）`hold` remove は `confirm_queue`、`gwt-spec` remove は `confirm_design_gate`、`auto-merge` add は `confirm_auto_merge` と既存 acceptance validation を要求する。label は case-insensitive exact match で、empty effective delta は confirmations の前に success する。`issue.edit` はこれらの方向を迂回できない（一部置き換え、2026-12-27 に明記：確認が要るのは `hold` を外す時の `confirm_queue` だけで、`gwt-spec` と `auto-merge` のラベルには確認も受け入れ基準の検査も無いが、変わる物が無ければ確認の前に成功することと、`issue.edit` で `hold` の確認を避けられないことは有効。裁定68、裁定69（specs/core/work-item-model-unification.md FR-006））
- AC-042:（原典 AC-L3）fresh pre/post reads と cache が一致し、no-op は 0 mutation、applied は 1 mutation、response loss／readback mismatch は再試行せず truthful な unknown/current state を報告する
- AC-043:（原典 AC-L4）既存 close/reopen の optional reason/comment 挙動と duplicate 拒否が不変であり、新しい reopen gate や Monitor state mutation は導入されない

### 成功基準（原典の成功基準群）

- AC-044: intake session で「タイトル 1 行の Issue 登録 → monitor への launch 引き渡し」が完了するまでに、名前付きブランチが 1 本も作成されないことを統合テストで検証（`git branch --list 'work/*'` 差分ゼロ）。（一部置き換え、2026-12-27 に明記：intake の session は廃止し、課題は PM が会話から登録して順番待ちに積むが、作業を始めるまで `work/` のブランチを作らないことは有効。#3245、specs/core/scheduler.md FR-059）
- AC-045: intake session 終了後に `git worktree list` へ intake 由来のエントリが残らないことを lifecycle テストで検証。
- AC-046: scratch 移行後、2 つの異なる worktree から同一の discussion notes / memory が読めることをテストで検証する（git merge 不要）
- AC-047: Start Work 縮退後の残余導線（Shell / SelectExistingBranch / NeedsHuman Launch / resume）の非回帰テストが GREEN である
- AC-048: `cargo test -p gwt -p gwt-core --all-features` 全 PASS、`cargo clippy --workspace --all-targets --all-features -- -D warnings` clean である
- AC-049: 権限エラー時に固有の理由（例: personal repo restrictions）がユーザー向けメッセージに含まれることをテストで検証。
- AC-050: workspace home を active project root とする Issue Monitor の remote 解決が child bare repo / main worktree root の `origin` を読めることを unit test で検証する
- AC-051: spike lifecycle 統合テストで起動→編集→破棄の branch / worktree 残骸がゼロである（withdrawn scope の歴史基準）
- AC-052: promotion e2e テストで Issue 登録 + `work/issue-N` 作成 + Work 出現 + 同一セッション継続が成立する（withdrawn scope の歴史基準）
- AC-053: hook gate テストで spike の実装編集許可と intake のブロック維持が成立する（withdrawn scope の歴史基準）
- AC-054: Intake production-path テストが origin/develop OID 伝播と remote 前進後の recovery を証明する
- AC-055: 起動時テストが recovery/import が prune に先行すること、managed-only と user-dirty の分類が実 materialized files と一致することを証明する
- AC-056: 現行マシンの legacy fixtures が全候補を生成し、曖昧な roots を自動 bind しない
- AC-057: crash/fault テストが two-phase handoff と content purge の意味論を証明する
- AC-058: 現行と pre-upgrade の fixtures が複数の別 Recovery Center rows として共存し、曖昧な roots が自動選択されない（廃止済み：設計正本 #7007 項目 151,259(1) の決定「Recovery Center は廃止する／いずれも作らない」により、この行のうち「Recovery Center」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- AC-059: 新しい structured Intake milestone が Intake Board filter にちょうど 1 回現れ、既存 Board history は不変で歴史的 transcript entry は捏造されない
- AC-060: 1 つの startup matrix が Intake と Execution で同一の close 決定を証明し、異なる worktree handling をテストする
- AC-061: clean な recoverable Intake が reconcile-before-prune を生き残り、記録済み provider session と base を resume する
- AC-062: legacy unknown-close 候補が自動起動なしで Quick Start に表示される
- AC-063: 検証証跡が現在の develop 由来実装から生成され、#1921 Phase 73 と Issue #1681 に cross-link される
- AC-064: 統合テスト: ユーザーが Issue を登録するだけで (a) ready なら自動起動→PR 作成→Resolved(PR)、(b) not-ready なら `NotReady` と「plan/tasks の整備が必要（gwt-plan-spec）」、(c) PR 後の CI 失敗で自動再キュー、(d) merge 検知で Done、が人手ゼロで回る。（一部置き換え、2026-12-27 に明記：登録しただけでは始まらず、PM が割り当てて積んだ課題を始め、PR を作った後も同じ担当がマージと精算まで持つので、`Resolved(PR)` の状態と失敗した時の自動の積み直しは使わないが、計画とタスクの揃わない仕様の課題を始めないことは有効。FR-039・FR-040、specs/core/scheduler.md FR-005・FR-059）
- AC-065: GUI 全サーフェスのユーザー向け文言に「Workspace」が出現しない（内部 API・ファイル・互換オペレーション名は対象外）
- AC-066: スロット解放が merge 検知時ではなく PR 作成時に行われる
- AC-067: 単発起動が Execution サーフェスから Issue 登録なしで行える

### Phase 15 lifecycle projection boundary（原典 2026-08-10 Clarification）

- AC-068:（原典 2026-08-10 Clarification 第 3 項、元は ID なし、転記時に付番）Phase 12 T-110..T-113 が `Resolved(PR)` / `Done` の producer を導入するときは、同じ `KnowledgeListItem` 投影・Issue サーフェス描画契約へ両状態を追加し、既存 state と unknown-state fallback の非回帰を Phase 12 側の受け入れとして検証する。

## 非機能要件

- NF-001: executor は Issue Monitor に一本化されなければならず、PM や intake 経路が独自の materialization／spawn を行ってはならない
- NF-002: readiness と hold の判定は fail-closed でなければならない（refresh／parse 失敗時に launch を許可しない）
- NF-003: lifecycle mutation は fresh authoritative read に基づき、最大 1 回の remote mutation と自動再試行なしを守らなければならない
- NF-004: ユーザー向け概念は Issue / Execution の 2 つに限定し、内部帳簿（branch⇄worktree⇄PR）の詳細をユーザー向け語彙に露出させてはならない

## 依存仕様

- issue-monitor-autonomous-mode（#3200: 強い自動ゲートと autonomous eligibility。本 SPEC は概念モデルと実行一本化を所有し、ゲート機構は #3200 が owner）
- issue-auto-improve-monitor（#3165: human-gated Launch。本 SPEC の FR-005／FR-006 が引き渡し先として参照）
- intake-lane-removal（#3245: lane 機構撤去の実装 owner）
- session-kind-hooks-guidance（#3247: lane 初版。参照先としては使わない）
- #3431（PM エージェント。起動指示者であり executor ではない）
- #1921（recovery lifecycle・checkpoint・close/restore 決定の governance）
- #1974（Board idempotency と privacy-safe projection）
- #2359（Workspace / Start Work。US-85 は本 SPEC が supersede、Recovery Center modal の owner）
- #3273（作業アイテムモデル統一。本 SPEC の 2026-07-27 Amendment に取り込み）
- 上記はいずれも概念モデル／機構の所有分担を示す関連仕様であり、本ファイルの depends_on には含めない（実行一本化の宣言は本 SPEC 側が正本であり、機構側仕様への形式依存は張らない）

## 設計

所有境界（2026-07-31 確定）: 概念モデルの定義は本 SPEC、lane 機構撤去の実装は #3245、登録入口スキル一本化は #3273、autonomous ゲート機構は #3200 を owner とする。PM の判断層（分解・登録・意味的順序決定・起動指示）は #3431 が owner、実行機構は本 SPEC と #3165／#3200 が owner。

Phase 13 の所有分担（2026-08-05）: 共有型 `MonitorInboxState::{NotReady, HoldExcluded}` と exclusion reason field は #3464、判定・再評価・`trigger_label` 撤去は #3460、Issue サーフェスへの投影・描画は #3461（Phase 15）が owner。Phase 15 は `Resolved(PR)` / `Done` の producer を先取りしない。

Issue #3376 の delivery boundary（2026-09-19）: close/reopen の基本形と optional validated reason は #4249（PR #4294）で充足。duplicate support は #4489 の専管。remote active-claim close protection は proven regression と minimal patch を保存し、別 owner の follow-up として扱う。残実装は `issue.label` のみであり、検証証跡（commit `67283fa52`、coverage 92.13% 等）は原典 Amendment に記録されている。

先行解決すべき前提バグ（2026-07-27 Amendment 記録）: #3348（コンテナ構成で gh 呼び出し全滅・スロット未解放）、#3349（scan driver の gh ハング凍結）、#3354（他プロジェクト launched_issues 混入）、#3356（intake の issue.create が owner guard にブロックされる循環デッドロック）。

## 変更履歴

- v6 r2（2026-12-26、#7007）：FR-036・FR-037 の画面の残り（課題に紐づかない作業の見出しと中身）を specs/gui/issue-window-sole-work-surface.md の FR-004 で直した。文面の意味は変えていない。
- 2026-12-04: Issue #3214 から転記（version 1, revision 1）
- v2 r1（2026-12-08、#8149）：機能要件 20 行・受け入れ基準 12 行（計 32 行）の文面を、原典（Issue #3214 の spec コメント）の同じ ID の定義の全文に差し替えた。v1 の当該行は、ID は原典と同じだが文面が原典の切り詰め・要約になっていた（条件・識別子・後続の文の欠落）。ID・行末の注記・ほかの節は変更なし。
- v3 r1（2026-12-08、#8149）：原典に同じ ID の無い行を原典（Issue #3214 のコメント 4921751849）と照合し、要約・切り詰めになっていた受け入れ基準 15 行（原典シナリオ 1〜11 の AC-001〜AC-011、成功基準の AC-044・AC-045・AC-049・AC-064）を原典の全文に差し替えた。原典にあって仕様に無かった 2026-08-10 Clarification の第 3 項を AC-068 として、2026-09-15 Amendment の Out of Scope の 1 項目（自由文 comment と lifecycle mutation の複合 transaction）を対象外へ、原文のまま追加した。既存 ID の付け替えはない。
- v4 r1（2026-12-10、#8149）：設計正本 #7007 で廃止・不採用と決まった機能に関わる要件 2 行に「廃止済み」と明記した（行の全体ではなく、当該の機能に関わる部分が対象）（オーナー裁定 2026-12-10「削除も履歴への分離もせず、廃止済みと明記して仕様に残す」）。対象：FR-028、AC-058。文面は変えていない。
- v5 r1（2026-12-24、#3214）：残っていた 3 段の扱いを決めた。FR-040・AC-024 と AC-022 の一部は、精算まで同じ実装エージェントが持つ現行の契約と矛盾するので取り下げた。FR-041 は配送済みで、その後の裁定65・68 に置き換わったことを注記した。FR-036・FR-037 の残りの画面の作業は #7007・#6943 へ移した。根拠は Issue #3214 の 2026-12-06 の実行前調査。
- v6 r1（2026-12-25、#8149）：意味変更。割当を PM が決める裁定（2026-12-10）と、`auto-merge` ラベルの廃止（2026-12-15）に合わせ、FR-039・AC-025・AC-026 に置き換えを明記した。文面は変えていない。
- v6 r3（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 5 件に、廃止または置き換えの印を付けた（AC-029、AC-031、AC-041、AC-044、AC-064）。
