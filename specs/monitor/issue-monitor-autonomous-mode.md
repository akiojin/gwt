---
id: issue-monitor-autonomous-mode
title: Issue Monitor Autonomous Mode（強自動ゲートによる無人解決）
area: monitor
version: 2
revision: 1
status: current
depends_on: []
issues:
  - 3200
supersedes_issues:
  - 3200
---

# Issue Monitor Autonomous Mode（強自動ゲートによる無人解決）

> 転記注記: 原典は Issue #3200 のコメント格納型 SPEC（現行版は 2026-12-08 再投稿の `artifact:spec` 4 分割コメント、コメント ID 7508588485／7508588929／7508589414／7508589790。本文＋多数の Addendum を内包する統合再投稿。初回転記が参照した 2026-11-25 再投稿のコメントは現存しない）。原典の FR-001〜FR-079 と Issue 接頭辞付き FR 系列（FR-3620-* 等）を転記し、受け入れシナリオ 1〜64 を AC-001〜AC-025・AC-055〜AC-093 へ、成功基準 SC-001〜SC-029 を AC-026〜AC-054 へ対応付けた（対応表は specs/MIGRATION.md）。**改訂注記（2026-07-31 正式 Amendment、normative）**: `auto-merge` ラベルの意味論が改訂され、登録テンプレートが既定付与し、明示 opt-out（登録時フィールド／任意時点のラベル除去＝kill switch）方式となった。`autonomous_mode` は既定 ON。強い自動ゲート（実 CI パス＋独立レビュー＋受け入れ基準充足）の要件は不変。本文の「二段オプトイン／既定 OFF」記述はこの Amendment に劣後する（FR-001／FR-003 は改訂後の読み替えを併記）。2026-08-07 Current Baseline により、autonomous execution・強ゲート・retry／NeedsHuman・daemon scan/effect recovery の主要経路は実装済みであり、本 SPEC の current owner は autonomous eligibility/policy、strong merge gate、autonomous retry/NeedsHuman、global live-process resource cap（FR-029）と、Phase 12／#3832 の FR-070〜FR-075（completion policy）である。queue／claim／launch lifecycle と Monitor UI は #3165、Issue／Execution model は #3214、PM control は #3431 が owner。2026-07-27 追補要求（完了時のエージェントペイン自動終了を本 SPEC のウィンドウライフサイクルとして仕様化）は設計論点の確定待ちとして原典に記録されている。

## 目的と対象範囲

Issue Monitor（#3165）に、明示 opt-in した eligible Issue だけを対象とする無人解決モードを追加する。人間の検証ゲートを「除去」するのではなく、強い自動ゲート（実 CI 実行成功＋gwt-verify 自動マトリクス pass＋実装者と別個の独立レビューエージェントによる受け入れ基準照合の全 PASS）に置換し、全 PASS の場合に限り verification result を `skipped(autonomous-mode)` に倒して Deliver mode 経由で自動マージする。ゲートが確定 PASS を返せない場合は fail-closed とし、理由を添えて Issue を人間に戻す（needs-human）。

対象範囲:

- autonomous eligibility の判定と再評価、kill switch
- 強い自動ゲートの構成・脅威モデル（branch protection 前提、reviewed SHA 束縛、prompt injection 耐性）
- `skipped(autonomous-mode)` の特権値としての定義
- Deliver mode 経由の auto-merge 駆動と merge-watch timeout
- 失敗分類（remediable／terminal／transient）と attempt counter、stuck/idle 検知と slot 回収
- daemon scan driver の resilience と effect authority（#3349 系 Addendum）
- completion policy（work delivery と Issue completion の分離、#3832 系）
- 実測マシン予算と Auto 並列数（#3620 系）

## 対象外

- Issue 登録・トリアージ・ラベル付与判断そのもの（#3165 の範囲）
- branch protection ルールの作成・変更（実在の検証のみが対象）
- #3165 の non-autonomous な既定挙動の変更
- GitHub webhook／push 型イベント連携
- 全リポジトリ横断のデフォルト自動承認
- 独立レビューを実装 agent と同一 model／agent／共有 context で代替すること
- human verification gate の一般廃止
- 汎用レビュー DSL／品質スコアリング基盤、gwt-manage-pr Deliver mode 本体の再設計、merge 戦略・リリース工程の変更、新しい LLM provider 抽象

## 用語

- **autonomous mode**: eligible Issue に対して Issue Monitor が Issue 選択→修正→マージ→slot 解放→次 Issue を人間の介在なしで自走させる動作モード
- **`autonomous_mode` setting**: プロジェクトローカル設定（`IssueMonitorPrefs` に永続化）。2026-07-31 Amendment で既定 ON に改訂
- **`auto-merge` label**: Issue 単位の自動処理対象宣言。2026-07-31 Amendment で登録テンプレートが既定付与し、除去が opt-out（kill switch）となる
- **eligible issue**: eligibility 条件（machine-checkable な acceptance criteria 保有、verified branch protection の実在、needs-human でないこと、attempt counter が N 未満）をすべて満たす open Issue
- **strong automated gate（強い自動ゲート）**: (a) 既知 CI checks が実際に実行され success で確定、(b) gwt-verify 自動テストマトリクス pass、(c) 独立レビューエージェントの adversarial 検証 pass の 3 つすべてを要求するゲート
- **vacuous green**: required status checks が 1 つも設定されていないために combined status が無条件 success になる状態。gate-unavailable として扱う
- **independent review agent**: 実装エージェントとは別個・既定で別モデル／別プロバイダ系統・fresh session で起動されるレビュー専用エージェント
- **acceptance-criteria snapshot**: launch 時点で取得し monitor state に固定保存する受け入れ基準の不変コピー
- **reviewed SHA**: 強い自動ゲートが評価した PR HEAD commit SHA。ゲート判定はこの SHA に束縛される
- **fail-closed**: ゲートが確定的な構造化 PASS を返せない場合をすべて FAIL／gate-unavailable として扱う原則
- **`skipped(autonomous-mode)`**: monitor 制御プレーンだけが reviewed SHA に対して署名できる特権的な verification result 値
- **kill switch**: `auto-merge` ラベル除去または `autonomous_mode` OFF による、進行中 autonomous マージの中断
- **attempt counter**: Issue 単位で永続化される失敗試行回数。上限 N 到達で needs-human へ escalate
- **failure taxonomy**: remediable（Deliver Fix ループで bounded retry）／terminal（独立レビュー FAIL、即時 needs-human）／transient infra（bounded backoff retry）の 3 分類
- **needs-human**: 自動では解決不能と判定された Issue の terminal な inbox 状態。人間の明示操作でのみ脱出する
- **自律駆動**: プロジェクト単位の、取り込み・起動・監視の自律的な運転の総称。状態は「自律駆動中／停止待ち／停止中」（#7007 項目56・142）
- **待ち行列**: 開始待ちの課題の並び。順序は課題の優先度そのもの。旧称キュー（#7007 項目142）
- **取り込み**: Open の課題から、取り込み条件に合うものを待ち行列へ入れること。新規の課題だけでなく Issue の更新の取り込みも含む（#7007 項目142・144）
- **取り込み条件**: 取り込みのフィルター。資格ラベルが付いたもの・除外ラベルでないもの・Open のみで決まる（#7007 項目142）
- **資格ラベル**: 待ち行列に入れる資格を表すラベル（名前は仮）。取り込みのフィルターと占有を兼ねる（#7007 項目145）
- **除外ラベル**: 取り込みから外すラベルの指定。資格ラベルを付けないこと（受動的な対象外）とは別の、明示的な除外（#7007 項目160）
- **自動補充**: 資格ラベルが付いた開始待ちの課題を自動で待ち行列へ補充する仕組み。常時オンで、オン／オフのスイッチは置かない（#7007 項目145）
- **再起動後の継続**: gwt の再起動をまたいでプロジェクトが動き続けるかどうか。旧称「実行ポリシー」。動きは自律駆動の状態に従い、独立した止める操作は持たない（#7007 項目142）
- **起動候補**: 課題を始めるときの候補と、その起動条件。候補の適用順は担当（エージェントの並び順）と実行環境（プロジェクトの優先度）の合成結果とする（#7007 項目142）

## 振る舞い

- eligible Issue は実装エージェントが forced skip_permissions で起動され、人間の介入なく修正→PR 作成→強ゲート評価→auto-merge→Merged 遷移→slot 解放→次 Issue 起動まで自走する
- ゲート PASS 後に HEAD が進んだ場合、旧 SHA の `skipped(autonomous-mode)` は無効化され、新 SHA でゲート全体が再評価される
- 独立レビューの FAIL は terminal で即時 needs-human。再試行しない。CI／テスト失敗は Deliver Fix ループで bounded に修正し、attempt counter に計上する
- transient failure は bounded backoff で自動再試行し、N 到達で needs-human へ escalate する
- truly stuck なエージェントの slot は回収されるが、live な autonomous PR を持つ Issue は requeue せず PR／Deliver 状態を監視する
- 主要ライフサイクルイベント（launch／merged／released／needs-human／gate fail／stuck 回収／transient retry）は自律通知として発行され、通知センター履歴＋未読バッジで可視化される（#3206）

## 機能要件

### A. opt-in / eligibility

- FR-001: `IssueMonitorPrefs` は `autonomous_mode` フィールドを保持し、project ローカルに永続化されなければならない。本 SPEC が追加する全フィールドの deserialization は後方互換でなければならず、フィールド不在の既存 prefs は serde default でロードに成功しなければならない（2026-07-31 改訂: `autonomous_mode` の既定は ON。欠落フィールドは ON にフォールバックする）
- FR-002: Issue Monitor の UI は `autonomous_mode` のトグルを提供し、現在状態を視認可能にしなければならない。トグル操作は prefs への永続化と runtime への即時反映を行い、OFF への切替時は進行中 eligible Issue の pending な `skipped(autonomous-mode)`／auto-merge を中断（kill switch）して human gate へ復帰させなければならない（単段化後は唯一の opt-OUT 経路として生存・強化される）
- FR-003: Issue が autonomous-eligible と判定されるのは (i) `autonomous_mode` ON、(ii) `auto-merge` ラベル付与、(iii) machine-checkable な acceptance criteria の保有、(iv) デフォルトブランチに verified branch protection が monitor により確認済み、(v) needs-human でなく attempt counter が N 未満、のすべてを満たす場合に限る。(iii)(iv) 欠如時は理由付きで needs-human を surface する（2026-07-31 改訂: (i)(ii) は既定で成立する状態となり、eligibility の実質条件は (iii)(iv)(v) の 3 点。登録時の `issue.create` Rust ゲートが同一 parser で (iii) を強制し、Monitor 側の再判定は fail-closed として残る）
- FR-004: 対象 Issue が FR-003 を満たさない場合、monitor は #3165 の既存 user approval／PR human visual verification／merge gate を従来どおり維持し、自動 merge 経路へ進入してはならない。provider tool permission prompt は #3248／#3165 の Forced Skip Permission invariant により通常 Execution でも停止要因として残してはならない
- FR-005: #3165 FR-015（gate を bypass してはならない）の緩和は FR-003 を満たす eligible Issue に限定する
- FR-006: monitor は eligibility を launch 時だけでなくゲート評価／pre-merge 時点でも再評価しなければならない。eligibility を失った場合、`skipped(autonomous-mode)` を設定せず（設定済みなら無効化し）、human gate へフォールバックするか needs-human へ遷移しなければならない

### B. skip_permissions

- FR-007: autonomous launch path は #3248／#3165 の Forced Skip Permission invariant を継承し、起動プロファイルの値に依存せず effective `skip_permissions=true` で起動しなければならない
- FR-008: 非 autonomous 起動でも effective `skip_permissions=true` は強制されるが、`skipped(autonomous-mode)`・独立レビューによる user-verification 置換・自動 merge 経路は autonomous-eligible path に限定する。通常 Execution 起動は user verification／PR／merge gate を緩和してはならない

### C. 強い自動ゲートと脅威モデル

- FR-009: PR を auto-merge へ進めてよいのは (a) 既知 CI checks が実際に実行され success で確定していること（vacuous green は gate-unavailable）、(b) gwt-verify の automated test matrix が pass すること、(c) 独立レビューエージェントによる adversarial 検証が pass すること、のすべてを満たした場合に限る
- FR-010: monitor は eligible 判定前にデフォルトブランチの verified branch protection（required status checks 実在＋マージ権限制限＋直 push 禁止）を検証しなければならない。唯一許される merge 経路はゲート通過後の monitor／Deliver 制御プレーン経由のみであり、実装エージェントの自己マージを branch protection という構造的制約で担保する。確認できない場合は gate-unavailable として needs-human へ routing する
- FR-011: 独立レビューエージェントは実装エージェントとは別個のインスタンスでなければならず、既定で別モデル／別プロバイダ系統とし、fresh session で起動され、入力は PR diff・acceptance-criteria snapshot・base ref のみとする。選択されたレビューモデル identity は監査のため state に記録する
- FR-012: monitor は launch 時点で acceptance criteria の不変 snapshot を取得し state に永続化しなければならない。独立レビューは snapshot に対して検証し、live な Issue body を再読してはならない。snapshot と live の乖離が検出された場合は autonomous 経路を中断し needs-human を surface する
- FR-013: 独立レビューは (i) 受け入れ基準充足、(ii) scope 外／回帰的／破壊的変更の不在、(iii) テストが受け入れ基準を実際に検証しており weakened／skipped でないこと、(iv) CI workflow／required-check／branch protection／ゲート定義自体の改変が無いこと、のすべてを検証しなければならない。CI／gate 設定に触れる autonomous PR は needs-human を強制する
- FR-014: WebView／視覚 surface の変更は、その acceptance criteria が automated visual-regression／Playwright assertion として完全に encode されている場合に限り eligible とする。encode されていない変更は needs-human へ routing する
- FR-015: ゲートが確定的な構造化 PASS を返せないすべての場合（レビューの crash／timeout／stuck、verdict の不在／schema 不適合／unparseable、CI pending 未確定、matrix 実行不能等）を FAIL／gate-unavailable として扱い、`skipped(autonomous-mode)` を設定せず needs-human へ routing しなければならない。独立レビューは diff／Issue 本文を untrusted DATA として扱い、strict な verdict schema で評定を返す。独立レビューエージェント自身も stuck/idle 検知の対象とする
- FR-016: ゲート判定は reviewed SHA に束縛しなければならない。merge 完了前に merged SHA == reviewed SHA を確認し、HEAD が進んだ場合は `skipped(autonomous-mode)` を無効化して新 SHA でゲート全体を再評価しなければならない（TOCTOU 防止）

### D. `skipped(autonomous-mode)`

- FR-017: `skipped(autonomous-mode)` は verification-result スキーマの 1 variant として定義し、human が選ぶ `skipped(reason)` と監査上区別可能とする。当該値は monitor 制御プレーンだけがゲート評価後に reviewed SHA に対して署名できる特権値とし、エージェントは書き込めない。Deliver は monitor が現 SHA に対して署名した値でない限り拒否しなければならない

### E. auto-merge 駆動

- FR-018: `skipped(autonomous-mode)` が設定された PR の merge は gwt-manage-pr の Deliver mode（#3197）を経由して駆動しなければならない。独自の merge 経路を別に実装してはならない
- FR-019: Deliver 受け渡し後、monitor は bounded な merge-watch timeout を適用しなければならない（#4726 による具体化: 強いゲートは PR の mergeability を入力に含め、CONFLICTING／DIRTY／BEHIND の PR は auto-merge を arm せず attempt を 1 消費する remediation へ回す。`Delivering` 中の未 merge PR は scan ごとに再読し、closed-unmerged は needs-human、CONFLICTING／BEHIND と timeout 超過は disarm して remediation requeue とし、PM への steering request と notice を出す。disarm 成功は kill switch としての needs-human 遷移を起こさない）

### F. 失敗分類とリトライ

- FR-020: monitor は失敗を (1) remediable（Deliver Fix ループで bounded retry、attempt counter に計上）、(2) terminal（独立レビューの adversarial FAIL、即時 needs-human、再試行しない）、(3) transient infra（bounded backoff retry）に分類して扱わなければならない
- FR-021: monitor は eligible Issue ごとに attempt counter を prefs／state に永続化し、再起動・再スキャンを跨いで維持しなければならない
- FR-022: transient infra 失敗に対し、monitor は bounded backoff を伴う自動再試行を上限 N の範囲で行わなければならない。各再試行は attempt counter に算入する
- FR-023: attempt counter が上限 N に達した Issue は needs-human へ escalate し、自動再起動を停止し、能動通知を発行し inbox に試行回数と最終理由を surface しなければならない
- FR-024: Deliver Fix ループの反復回数は明示的に bounded であり、per-issue attempt counter にマップしなければならない

### G. stuck/idle 検知とスロット回収

- FR-025: monitor は active エージェントの stuck（idle／入力待ち timeout 超過／heartbeat 途絶）を検出しなければならない。「pipeline in-flight な idle」と「truly stuck」を区別し、前者を誤回収してはならない。独立レビューエージェントも検知対象とする
- FR-026: truly stuck と判定された場合、monitor は active slot を回収し Issue を pending へ requeue するか resume しなければならない。回収・再起動は idempotent であり、同一 Issue が同時に 2 つの autonomous launch を持ってはならない

### H. 状態機械

- FR-027: `MonitorInboxState::NeedsHuman` variant を追加し、`is_terminal()` で terminal としなければならない。needs-human からの脱出は人間駆動の明示操作（ラベル除去＆再付与、または attempt counter の明示 reset）に限定する
- FR-028: Issue が `Merged` へ遷移してよいのは、FR-009 のゲート pass、reviewed SHA == merged SHA の成立、Deliver 経路での `merged_at` 確定の場合に限る。merge 確定時は active slot を解放し次 Issue の dispatch を可能にする

### I. リソース上限

- FR-029: 実装エージェント・独立レビューエージェント・Deliver の Fix エージェントを含む、autonomous モードが生成するすべてのエージェントは明示的な global resource cap に従わなければならない。前者は全 live process を project／accounting boundary で数え、Issue slot cap と混同しない。cap 充足時でも独立レビュー／Deliver が dispatch でき deadlock しない slot 会計モデルを定義しなければならない（current backlog）

### J. 設定パラメータ

- FR-030: max attempts N、bounded backoff、stuck/idle timeout、heartbeat interval、merge-watch timeout、Deliver Fix ループ上限を `IssueMonitorPrefs` で設定可能とし、文書化された明示的既定値を持ち、再起動を跨いで永続化しなければならない

### K. 可観測性 / 監査

- FR-031: monitor は各 autonomous マージ判断について監査記録（ゲート結果、レビューエージェントの agent／model identity と verdict、reviewed／merged SHA、attempt count、timestamp）を永続化し、inbox／monitor state から参照可能としなければならない
- FR-032: monitor は needs-human エスカレーション時と各 autonomous マージ完了時に能動通知を発行しなければならない。ゲート FAIL 時は fail したゲートと理由を inbox に surface する
- FR-034: autonomous mode は eligible Issue の主要ライフサイクルイベントを自律通知として発行しなければならない（表示先は #3206 の通知センター履歴＋未読バッジ＋Issue Monitor カード内 inline toast。2026-07-13 改訂）
- FR-035: 通知履歴（通知センタードロワー）は蓄積時にスクロール可能でなければならず、古い通知が視覚的に切り捨てられてはならない。件数 cap 超過は古いものから落とし dropped 数を保持する

### L. テスト可能性

- FR-033: 本 SPEC の各 FR は、設定 ON/OFF×ラベル有無×AC 有無×branch protection 有無、forced skip 有無、各ゲートの pass/fail/未確定、reviewed SHA 不一致、attempt 上限到達、transient retry、stuck の種別、kill switch、agent-set bypass、snapshot 乖離、prefs 後方互換ロードをそれぞれ独立に検証できるよう、決定境界を観測可能にしなければならない

### 2026-07-08 Correction: Forced Skip Permission Boundary

- FR-036: autonomous mode は #3248／#3165 の Forced Skip Permission を実装エージェントと独立レビューエージェントについて継承しなければならない。skip permission を autonomous 固有の挙動として定義してはならない
- FR-037: #3200 が所有するのは unattended verification／merge の置換のみである。非 autonomous Execution は forced skip permission を受けても通常の user verification／PR／merge gate の下に留まる
- FR-038: 非 autonomous Execution が provider permission prompt で停止することを期待するテストや実装タスクは無効であり、forced skip＋user/PR/merge gate 不変を assert するよう反転させなければならない

### 2026-07-27 Addendum: daemon scan driver resilience（#3349）

- FR-039: 1 回の scan は 1 つの absolute deadline を共有し、scan から到達する process、GitHub CLI、git、GraphQL、HTTP、file-lock 待機を同じ期限で制限しなければならない。期限超過時は子 process tree を停止・回収し、scan error と timed-out stage を記録する
- FR-040: scan は daemon の control/tick/shutdown event loop と独立して監視され、scan 中も control frame と shutdown を処理し続けなければならない。同時 scan は最大 1 件とし、scan 中の tick は 1 回の rescan request に集約する
- FR-041: scan 開始後に control frame が canonical monitor state を変更した場合、その scan result は canonical state を上書きしてはならない。古い result を破棄して最新 state から再 scan する
- FR-042: enabled な monitor の最終 scan 時刻が poll interval の 3 倍以上更新されていない場合、status payload は stalled scan と最終 scan 時刻を operator に表示しなければならない
- FR-043: background scan は GitHub comment create/patch、claim 確定、auto-merge arm/disarm を直接実行してはならない。scan は local state proposal と typed effect intent だけを返す
- FR-044: effect intent は stable effect id、authority epoch、対象 Issue/PR/SHA、effect kind、`Prepared`／`Attempting` state と attempt number を持つ。driver は scan revision と current authority を検証した後、canonical state と `Prepared` intent を同一 prefs transaction で永続化し、別 transaction で `Prepared → Attempting` を commit できた場合だけ remote call を開始する
- FR-045: 全 Issue Monitor control と effect authority に関わる直接 prefs mutation は checked increment で canonical authority epoch を進める。未開始の stale `Prepared` effect は実行しない。claim が `Attempting` または成否不明の時に monitor が disabled になった場合は durable release-claim intent を残し、arm が同様の時に autonomous mode が OFF になった場合は durable disarm intent を残す（Phase 7B 明確化: scan revision を進める control と effect authority epoch を進める control は分離され、authorizing predicate を変更する control だけが後者を行う）
- FR-046: effect executor は同時に 1 件だけを共有 absolute deadline 下で実行する。mutation outcome は未送信、成功確認、remote outcome unknown、authority mismatch を区別する。timeout、応答喪失、daemon restart 後は journal から再 reconcile し、成功確認済み effect だけを canonical state へ反映する
- FR-047: control/persist の file-lock 待機も有限 deadline を持ち、scan/effect watchdog の期限超過は control/tick/status publish を停止させてはならない。canonical control state は commit receipt 後に publish する
- FR-048: 新しい claim/effect id は proposal 作成時の UUID を durable journal に保存して restart/retry で再利用しなければならない。claim readback は claim id に加えて owner と Issue identity を照合する

### 2026-07-27 Review correction: Phase 7B（#3349）

- FR-049: daemon は全 control を線形化する scan revision と、remote mutation grant を表す durable effect authority を別々に所有しなければならない
- FR-050: revocation control は受信時点で daemon の volatile remote-effect permit を deny し、prefs commit receipt を得るまで新しい fence/executor start を禁止しなければならない
- FR-051: scan-reachable process、HTTP、GitHub readback 等は deadline expiry を通常結果へ潰してはならず、stage 付き typed error を driver へ伝播しなければならない
- FR-052: confirmed claim と Launching state の transaction は stable delivery id 付き launch request を prefs outbox に同時保存しなければならない。daemon/Windows driver は Launched または LaunchFailed ACK まで request を保持・再送する
- FR-053: non-Unix compatibility driver は latest disk authority を lock 内で rebase した後に proposal を生成し、Prepared commit、Attempting fence、remote call、exact result commit の順序を守らなければならない

### 2026-07-28 Addendum: project-owned window lifecycle accounting（#3354）

- FR-054: launch success、window close、project-tab close、agent failure、heartbeat の lifecycle event は、event 発生時の active project ではなく対象 window が所属する project tab の project root を正本として使用しなければならない
- FR-055: stored と incoming の window id が双方とも qualified form の場合、tab prefix と raw window id の双方が一致したときだけ同一 window と判定しなければならない
- FR-056: 完全な live Issue snapshot を取得した scan は、snapshot に存在しない Issue の launching／launched tracking を除去しなければならない。cache fallback や不完全な snapshot では absence を根拠に prune してはならない

### 2026-08-12 Addendum: completion probe と authority commit の分離（#3528）

- FR-057: claim-driving merged-PR completion probe は、launch profile/readiness と current capacity を先に評価し、completion-probe frontier の Issue だけを priority 順に実行しなければならない
- FR-058: completion probe の outcome は Issue identity に明示的に束縛しなければならない。authority commit は latest disk state へ rebase した後、同一 Issue の明示 outcome があり current candidate predicate を満たす Issue にだけ proposal を作る
- FR-059: merged-PR probe が observation deadline を超えた場合、stage 付き typed failure を返し、通常の `not completed` へ変換してはならない
- FR-060: observation budget と authority commit budget は別々の absolute deadline とする。commit timeout は observation success と偽装せず typed persist failure として可視化する
- FR-061: GUI scheduled fallback と non-Unix compatibility driver は、同じ candidate frontier、identity-bound outcome、deadline classification、latest-state rebase、fresh commit budget の contract を共有しなければならない

### 2026-08-13 Addendum: authoritative confirmation for Issue Monitor toggles（#3561）

- FR-062: Autonomous control は現在状態であることが文言から明確な英語ラベルを表示し、toggle button の `aria-pressed` を canonical status の真偽値に一致させる
- FR-063: Issue Monitor status snapshot を唯一の確定状態とする。click handler は確定状態を反転せず、要求対象を pending としてのみ保持する
- FR-064: control frame が transport へ書き込まれた後は、次の canonical status snapshot が届くまで対象 control を pending／disabled として表示し、重複操作を抑止する
- FR-065: WebSocket 未接続、close race、同期送信例外の場合、safety-critical toggle frame を reconnect queue に残さない。確定表示を変更せず、送信できなかったことを error surface に表示する
- FR-066: backend が成功後の新状態または拒否後の旧状態を status snapshot として返した時点で pending を解消し、その snapshot をそのまま描画する

### Phase 11 addendum: deterministic daemon readiness and scan ownership（#3558）

- FR-067: Scan-overlap fixtures は per-invocation owner identity を process-incarnation evidence とともに公開し、dead owner のみを reclaim し、live-owner 検知を保持し、全 assertion path で blocking child process を reap しなければならない
- FR-068: Issue Monitor 起動中に受信した daemon status request は worker state transition を待ち、initial projection が Ready の前に可視化されなければならない
- FR-069: Daemon concurrency tests は causal state または contention barriers を使い、process-global environment を復元し、contract assertions の前に shared locks を解放し、bounded watchdogs は hang 保護としてのみ保持しなければならない

### Phase 12 addendum: Issue-generation-bound completion evidence（#3556／#3832）

- FR-070: linked PR、active work branch、autonomous delivery の全 merge 経路は同じ completion policy を通る。merge は active slot を先に解放し、Issue-wide completion authority が無い場合は `Merged` 終端を作らず queue へ戻す（current backlog）
- FR-071: `gwt-spec` は structured cache generation が Live Issue generation と一致し、tasks section に 1 件以上の checkbox があり未完了 checkbox がゼロの場合だけ Issue completion を許可する。missing、stale、unparseable、unchecked は fail-closed とする
- FR-072: prefs は issue number、単調 generation、completed/reopened state、Issue revision、evidence source を保持する。higher generation が勝ち、同世代競合は reopened が勝つ。旧 `merged_issues` は互換 projection とし、bare marker を completion の唯一の SOT にしない
- FR-073: ordinary Issue は complete Live snapshot の GitHub state が `Closed` の場合だけ terminal completion を許可する。`willCloseTarget`、closing intent、`MERGED` は work delivery evidence に限り、Issue が `Open` の間は terminal evidence にしない
- FR-074: ordinary `Open`、legacy marker、revision mismatch、未完了 tasks の invalidation は complete Live snapshot だけが実行できる。reopen tombstone と migration version を永続化する
- FR-075: `issue.monitor.status` は GitHub state、Issue revision、task readiness、recoverable merged flag と理由を返す。`issue.monitor.requeue` は recoverable `Merged` を受理し、`issue.monitor.launch_now` は hold を解除した場合 `hold_cleared: true` を返す

### 2026-08-31 Addendum: merge reconciliation と GraphQL quota floor（#3818）

- FR-076: merge reconciliation は全 merged PR を取得してはならない。active branch と非終端 launch plan branch から candidate を構成し、branch を限定した照会を 1 scan の固定上限内で実行する
- FR-077: reconciliation 開始前に無料の rate-limit snapshot を読み、GraphQL remaining が規定 floor 未満なら reconciliation のみを skip する。skip は GraphQL 全体を block せず、reset 後の次 scan で自動再試行する
- FR-078: quota floor／rate-limit による reconciliation failure は operator-visible な degraded diagnostic として保存するが、scan transaction、completion probe、claim／launch proposal を中止してはならない
- FR-079: default cadence における reconciliation の 1 時間最大 GraphQL 照会数を 2500 未満に固定し、全履歴 `--limit 999` と固定上限を超える candidate probe を回帰テストで禁止する

### Issue 接頭辞付き FR 系列（原典の ID をそのまま保持）

- FR-3620-01（#3620 実測マシン予算）: Apple Silicon の hw.perflevel0.logicalcpu を優先し、利用不能なら hw.ncpu／logical CPU を使う。GUI root process の複数サンプル raw CPU を core equivalent に換算して控除する。agent child は GUI overhead に含めない
- FR-3620-02: CPU 候補は P-core − GUI core equivalent の切り捨て。RAM/disk の候補は live pane 総数を加えて物理総数へ正規化し、3 候補の最小値と同値の全制約を表示する。RAM cost は 0.5 GiB を下限とし実測 RSS を利用する
- FR-3620-03: machine budget から他 PJ live total、自 PJ PM（不在時も常駐 PM 用に 1 枠予約）、Monitor 会計外の自 PJ pane を引いて worker limit を求める。消費は共有 runtime の単一 snapshot に保持し、prefs には mode/override のみ保存する
- FR-3620-04: runtime sidecar の対象のみ列挙し、登録 directory 全走査を行わない。CPU sampler は UI client 有無に依存しない。target は少数の current/live worktree を時間・entry budget と TTL 付きで計測し、途中値を採用しない
- FR-3620-05: 新規 prefs は Auto。mode の無い旧 positive prefs は legacy Manual として保持する。必要測定の warming/missing/stale/error は Auto cap 0＋診断とする。cap 低下で既存 process/binding を削除しない
- FR-3620-06: GUI と `issue.monitor.status` は同型 agent_capacity を返す。警告は英語、Operator tokens と既存 native details を使う
- FR-3620-18（#3620 machine-wide Max active policy）: machine-scoped policy が Auto/Manual と正の Manual worker limit を保持する。全 project は次の scan/capacity tick までに読み、新規 admission 前に適用する
- FR-3620-19: Manual N は PM を除く implementation/review workers の共有最大値とする。他 project の live workers と自 project の untracked workers を控除して effective cap を導出し、cap 低下時に running panes を保持する。最終 admission 境界を直列化し、fair scheduling や他 project の終了は行わない
- FR-3620-20: Settings は Max active が全 project 共有であることを明示し、現 project の割当と他 project の消費を表示する
- FR-3620-21: 初期化時に限り既存 project 設定を調べ、いずれか Auto があれば Auto、無ければ最新の Manual 変更を選ぶ。machine policy 存在後は legacy project 値を policy 入力に使わない。Migration は lock-protected かつ atomic とする
- FR-3620-22: 受け入れ回帰は 2 project の mode 伝播、共有 Manual の割当/admission、Auto-first／newest-Manual migration、stale-project 非回帰を覆う
- FR-3809-ACTIVITY（#3809 pane activity consistency）: accepted pane snapshot は、正確に bind された active な live implementation pane の最終出力からのみ既存 activity clock を単調に前進させることができる。再再生／古い出力で時計を巻き戻してはならず、foreign Issue・review pane・stopped pane・未来／不正 timestamp・launch 確認前の出力は refresh しない。scan time から activity を合成しない
- FR-4783-R5（#4783 reused pane identity）: live window id だけでは re-adoption を認めない。Reconcile は live pane の Session identity、worktree、linked Issue が復旧対象 owner と一致することを証明しなければならない
- FR-4783-R6: per-row launch-binding refusal は局所失敗であり、driver は無関係な候補と後続 scan を継続しなければならない。claim、effect-authority、launch-identity fences を保持する
- FR-5227-01（#5227 Restarted Session inventory）: OS observation に live named child/group も一致または同定不能な direct child も無い childless historical rows を除外する。environment/cwd/start 情報の欠落から child 不在を推論してはならない
- FR-5227-02: disk-slot の利用不能は、pending、missing/empty build-output、I/O の具体的原因と実行可能な回復手段で説明する。capacity formula を変えたり推測した target size を使ってはならない
- FR-5227-03: 同一の診断理由は occurrence count 付きで集約し、公開する capacity reason を 512 Unicode 文字に制限する
- FR-5284-01（#5284 Readable capacity diagnostics）: 状態とユーザーアクション（または不要であること）を示す簡潔な 1〜2 行の default capacity summary を表示する。診断キーと絶対パスは既存 native collapsed Details 内に留める
- FR-5284-02: 正の Manual override が effective launch cap のままの場合、測定／推奨診断は情報として提示し、cap と Auto recovery と resource arithmetic を保持する
- FR-5284-03: 意図的な PM/human stop-only の理由は NeedsHuman/stop 履歴を保持するが、現在の Monitor ERROR badge や error-level stop 通知には投影しない
- FR-5399-1（#5399 capacity continuity）: 測定が不完全または stale の場合、Auto は最後に受理した effective limit を保持する。受理済み測定が無い場合は保存済み max_active_agents 値を使う。実測ゼロは後続の有効な測定までゼロのままである
- FR-5399-2: Missing と in-progress の target scans は利用可能な Auto limit をゼロにしてはならない。measurement_complete=false と全 observation 診断を保持する
- FR-5399-3: 実測による effective-limit 低下は、制限資源と予約／会計理由を status と error ledger に、project identity と旧／新 limit とともに公開する。未変更 limit に対する重複 error は出さない
- FR-5616-01（#5616 Wait admission）: wait admission は status と同じ active Issue 会計（durable reservations＋observed Monitor runtimes/panes）を使う。受理した宣言と control receipt を atomic に永続化し、理由・再開条件・期限を reload 後の status に投影する
- FR-5616-02: offline CLI preflight を同じ会計に合わせる。wait の受理は launch binding、claim、generation、execution authority を作ったり置換したりしない
- FR-5691-1（#5691 Candidate profile autosave）: Candidate fields は既存の project-scoped profiles setter 経由で committed change ごとに 1 回保存する。Save profiles は除去する。Typing だけでは不完全値を永続化しない
- FR-5691-2: 最新の相関する成功 save のみが editor を reconcile する。rejected save は draft を保持し、編集フィールドの隣に理由を表示する
- FR-7362-01（#7362 設計のみの実行完了）: 自律起動の現在の実行は、現 Session・実行世代の正規の fresh な `ledger_only` 検証と、統合ベースに対する製品ソース差分ゼロの Git 証明がそろえば、PR を明示しない完了操作で現在の世代を終端化できる

### #7007 設計項目からの統合（2026-12-05、バッチ B10）

\#7007 の自律駆動まわりの決定（項目56・141・142・144・145・146・147・148・160・163 と、項目140の分解単位 (h)）を統合する。本節はプロジェクト単位の自律駆動の運転モデル（開始・停止、待ち行列、取り込み、ラベル、優先度、同時実行数）を定め、上記の eligibility／強い自動ゲートの要件（autonomous merge 経路）と併せて本仕様が正本となる。

- FR-080: 自律駆動の開始・停止はプロジェクト単位の操作とし、対象は Issue Monitor による新規割り当てと PM 巡回ループの両方とする。停止はドレイン方式とし、両方の新規の動き（割り当て・巡回）を即座に止める一方で、稼働中のエージェントはその場では止めず、今の作業を終えてから止まる。開始は自律駆動の再開とする（#7007 項目56）
- FR-081: プロジェクトの表示は、作業の状態（作業中／待機中）と自律駆動の状態（自律駆動中／停止待ち／停止中）の2つの軸を分けて出さなければならない。全員の作業が終わるまでの間は「停止待ち」と表示し（残っている作業の目安も添える）、全員が終わったら「停止中」とする（#7007 項目56）
- FR-082: Issue Monitor の役割は2つとし、その定義の置き場は本仕様とする。(1) 順序：待ち行列の順序（課題の優先度）を保持し、その順序どおりに起動する。(2) フィルター：取り込み条件によって、自律駆動へ取り込む課題を絞る（#7007 項目141）
- FR-083: 自律駆動の概念・定義・名前の正本は本仕様とし、用語は待ち行列（旧称キュー）、未着手の課題（旧称 Backlog）、再起動後の継続（旧称 実行ポリシー）に統一しなければならない。設定名には英語併記（Auto Refill／Refill limit／Max active）を付けない。概念名・画面名・操作名のうち「自律駆動」だけが確定名で、それ以外は仮である（#7007 項目142）
- FR-084: 自律駆動のオン／オフはプロジェクトの開始・停止だけとし、独立した Autonomous スイッチは置かない。承認免除の役割を持つ「許可するラベル」は廃止する。監視（止まったエージェントの立て直しと判断待ちの運搬）は独立したオン／オフを持たず、プロジェクトの開始・停止に従う（#7007 項目142）
- FR-085: 自律実行を既定とし、人の判断が要るものだけを判断待ちに出す。優先度は次のとおり決める。初期値は待ち行列に入った順のまま（起点は Issue の作成順の FIFO。項目165）とし、自動ルールでは付けない。変更できるのは PM とユーザーだけとし、ユーザーが明示的に指定した優先度は固定で最優先して PM は上書きしない。PM が優先度を変更した場合は、掲示板への報告など後から追える形に残す。ユーザー指定と衝突する変更が必要な場合は、判断待ちとしてユーザーに上げる（#7007 項目142・147）
- FR-086: 依存関係も PM が制御する。依存している課題を仕組みで機械的に止めることはせず、依存待ちは「詰まっている」の理由として扱い、解消の判断と順序付けは PM が行う。Issue Monitor は待ち行列の順序どおりに起動するだけとし、順序の決定には関与しない（#7007 項目147）
- FR-087: 取り込みは、Open の課題から取り込み条件（資格ラベルが付いたもの・除外ラベルでないもの）に合うものを待ち行列へ入れることとし、新規の課題だけでなく Issue の更新の取り込みも含む（#7007 項目142・144）
- FR-088: 自動補充は常時オンとし、リフィルのオン／オフスイッチは置かない。待ち行列に入れるかどうかは資格ラベルで制御し、端末のリフィルは資格ラベルが付いた課題だけを取り込む。この方式は GE（チーム開発の通信）が実装された時点で置き換わる当面の方式とする（#7007 項目145）
- FR-089: 資格ラベルはフィルターと占有を兼ねる。取り込んだ端末がラベルの状態を変える（占有を表す状態への付け替え）ことで、その課題は他端末のリフィル対象から外れる。占有した端末が落ちた場合は、ハートビート＋TTL で自動解放する（#7007 項目142・145）
- FR-090: 占有は競合を完全に防ぐ前提で設計しない。引き取り時の占有付けに加えて、起動前に新鮮な状態で占有を再確認しなければならない。競合が検出されたら後発が降りる（自分の待ち行列から外し、開始したセッションは止める）。競合の発生は掲示板への報告など、見える形に残す（#7007 項目144）
- FR-091: 同時実行数の上限は2方式とする。(1) 自動算出（既定）：材料は端末の負荷（CPU・メモリ）だけとし、ツールの残量・制限は算出に混ぜない。自動の値は負荷を見て随時調整する。(2) 固定設定：利用者が指定した数で固定し、自動算出を上書きできる。負荷連動が効くのは同時実行数だけとする。自動算出で上限が下がったときは、実行中のセッションは終えるまで待ち、新規起動だけを絞る。例外として、端末が危険域（メモリ枯渇寸前など）に入ったら実行中も止める（線引きは上限の超過数ではなく端末の危険域とする。項目164）（#7007 項目146）
- FR-092: 待ち行列に上限は置かず、資格のある課題は全部入れる（絞るのは同時実行数だけ）。これにより「補充の上限」（待ち行列に保持する課題数の目標）は廃止する（#7007 項目146）
- FR-093: Hold（gwt-hold）は廃止し、待ち行列に入れない制御は資格ラベル（付いていない課題は入らない）に一本化する。項目142で整理した「Hold の付け外しの権限」の記述は、本決定で置き換える（#7007 項目148）
- FR-094: 「資格ラベルを付けないこと（受動的に対象外であること）」と「拾うなという明示的な除外指定（除外ラベル）」は別のものとして区別し、明示的な除外は残す。Hold のような別の除外の仕組みは新設しない（#7007 項目160）
- FR-095: 状態「エラー」になった課題の判定と立て直しは、基本は自動で行う。何度もエラーを繰り返す場合は、自動の立て直しを続けず、PM の扱いに委ねる（PM が原因を見て、進め方を決める）（#7007 項目163）
- FR-096: ラベルは「隠れたスイッチ」にしてはならない。挙動に影響するラベルの効果は、課題の行や詳細で属性として見える形にし、設定側（取り込み条件）からも各ラベルの定義に辿れる形にする。挙動に影響するラベルは、資格ラベル、除外ラベル、gwt-feedback（担当の振り分け）、gwt-spec（種別の印）、auto-merge（課題ではなく PR に効く印）とする（#7007 項目142）
- FR-097: 「止める」系の操作は、同じ結果に複数の名前を持たせず、結果が読める名前に寄せる。操作は次の3つに分ける。(1) 自律駆動を止める：プロジェクト一覧の開始・停止。対象は自律駆動全体とし、再起動後の継続と監視はこの停止に従う内訳であり、独立した止める操作は持たない。(2) エージェントを一時停止する：対象はエージェント1人への新規割り当てだけとする。(3) プロジェクトを閉じる：対象はプロジェクト自体とし、止める操作とは別の、開く・閉じるの操作とする（#7007 項目140 単位 (h)）

### #7007 設計項目からの統合（2026-12-05、バッチ B11）

\#7007 のドレイン停止の確定フロー（項目179）を統合する。項目164・165・175・191 は、本仕様の既存要件（FR-091／FR-085／FR-089・FR-090／FR-097）に実質を取り込み済みであり、新規付番せず対応付けのみを記録する（対応表は specs/MIGRATION.md）。

- FR-098: ドレイン停止の状態遷移は次のとおりとする。(1) 停止の確認ダイアログで「停止する」を押した時点で「停止待ち」に入り、新しい割り当てと PM の巡回はその場で止まる。動いているセッションは、今の作業を終えるまで続く。(2) 全セッションが終わったら「停止中」へ移る。(3) 停止を取り消す操作は用意しない。停止待ちは停止中への一方通行とし、再開は停止中になってから「開始」を押す形とする。(4) 停止待ちは再起動を跨いで保持する。再起動後はセッションが消えているため、ドレインはそのまま完了して停止中に落ち着く（#7007 項目179）
- FR-099: 強制停止は手動のボタンではなく自動とする。停止指示は、gwtd が型つき steering としてセッションの入力へ入れる（「今の作業を区切って終了せよ」）。活動（活動ドット・Tokens/min）が続いているセッションは終わるまで待ち、活動がスタック判定の時間を超えて途絶えたセッションだけを固着として扱い、自動で強制停止（プロセス側の終了）して停止中へ進める。固着の物差しは、詳細設定にある既存のスタック判定の時間に揃える（#7007 項目179）

## 受け入れ基準

### 本文シナリオ（原典シナリオ 1〜25）

- AC-001:（原典シナリオ 1）`autonomous_mode` OFF では `skipped(autonomous-mode)` に倒れず自動マージは行われず、#3165 の gate がそのまま適用される（2026-07-31 改訂後は OFF の成立条件が opt-out 操作に変わる）
- AC-002:（原典シナリオ 2）二段 opt-in の 4 通りのうち両方有りの Issue だけが候補になる（単段化後は FR-003 改訂形に読み替える）
- AC-003:（原典シナリオ 3）machine-checkable な acceptance criteria が無い Issue は eligible にならず、理由付きで needs-human として surface される
- AC-004:（原典シナリオ 4）verified branch protection が無ければ eligible にならず gate-unavailable として needs-human になる
- AC-005:（原典シナリオ 5）プロファイルが skip_permissions=false でも autonomous launch は強制 ON で起動し permission prompt で停止しない
- AC-006:（原典シナリオ 6）完全 unattended ループが reviewed SHA 束縛つきで完走し、Merged 遷移・slot 解放・監査記録・次 Issue 起動まで人間の介入なく進む
- AC-007:（原典シナリオ 7）ゲート後に新コミットが入ると旧 SHA の `skipped(autonomous-mode)` が無効化され、新 SHA で再評価されるまで merge されない
- AC-008:（原典シナリオ 8）独立レビュー FAIL は terminal で needs-human に差し戻され再試行されない
- AC-009:（原典シナリオ 9）CI／テスト失敗は Deliver の bounded Fix ループで修正され、attempt counter に計上され、現 HEAD SHA で再評価される
- AC-010:（原典シナリオ 10）ゲートが確定 PASS を返せない場合は fail-closed で needs-human になり、stuck な review agent の slot も回収される
- AC-011:（原典シナリオ 11）prompt injection された diff／Issue でレビューが PASS に倒れない
- AC-012:（原典シナリオ 12）max-retry 到達で needs-human になり無限 re-launch が停止する
- AC-013:（原典シナリオ 13）transient failure は bounded backoff で auto-retry され attempt counter に計上される
- AC-014:（原典シナリオ 14）stuck/idle エージェントは slot を回収されるが in-flight PR は誤回収しない
- AC-015:（原典シナリオ 15）independent review agent は実装と別個・別モデル・fresh session で起動され、同一インスタンスでのレビューは構成上拒否される
- AC-016:（原典シナリオ 16）max-active-agents 上限でも review agent が dispatch でき deadlock しない
- AC-017:（原典シナリオ 17）kill switch で進行中の autonomous マージが中断され human gate へ復帰する
- AC-018:（原典シナリオ 18）acceptance criteria／eligibility label の改変は snapshot 照合で検出され needs-human になる
- AC-019:（原典シナリオ 19）auto-merge が成立しない場合は merge-watch timeout で bounded に needs-human へ落ち slot が解放される（FR-019 具体化後は closed-unmerged に限定し、他は remediation requeue）
- AC-020:（原典シナリオ 20）agent-set の `skipped(autonomous-mode)` は無視され human gate が維持される
- AC-021:（原典シナリオ 21）needs-human の Issue は window-close で requeue されず再 scan でも再 launch されない
- AC-022:（原典シナリオ 22）UI 視覚要件が automated に encode されていない surface は eligible にならず needs-human へ routing される
- AC-023:（原典シナリオ 23）prefs の後方互換ロードで既定値フォールバックが機能し、導入前の Issue Monitor 挙動が変化しない
- AC-024:（原典シナリオ 24）autonomous 処理中の Issue が merged／needs-human／gate fail／stuck 回収に遷移すると自律通知が発行され通知センター履歴に記録される
- AC-025:（原典シナリオ 25）多数の通知が蓄積しても通知センタードロワーはスクロール可能で古い通知が切り捨てられない

### 成功基準（原典 SC-001〜SC-029）

- AC-026:（原典 SC-001）eligible Issue 1 件で無人解決ループが 1 サイクル完走し Merged に遷移することを E2E で検証できる
- AC-027:（原典 SC-002）opt-in マトリクスで両方揃った Issue のみが候補に分岐することを検証する（単段化後は改訂形）
- AC-028:（原典 SC-003）AC 不在・branch protection 不在・needs-human・attempt ≥ N の Issue が eligible にならないことを検証する
- AC-029:（原典 SC-004）default-off 後方互換。`autonomous_mode` の既定が OFF であり、本 SPEC 導入前後で OFF 時の Issue Monitor 挙動（launch / requeue / record_merged / record_released / resume）が一切変化しないことを既存 issue_monitor 系テストの非回帰で保証する。加えて、本機能導入前に保存された prefs fixture（新フィールド不在）をロードする round-trip テストで、deserialization 成功と既定値フォールバックを検証する。（単段化後は既定 ON への読み替え）
- AC-030:（原典 SC-005）強い自動ゲートの合成。無人 merge は「CI が実際に走り success 確定（vacuous green は不可）」「gwt-verify matrix pass」「独立レビュー pass」の 3 条件が **すべて** true のときのみ実行され、いずれか 1 つでも false / 未確定の場合 Deliver 駆動に進まず PR が merge されないことを、各条件単体 fail のケースで検証する。
- AC-031:（原典 SC-006）reviewed SHA 束縛 / TOCTOU。ゲート PASS 後に HEAD が新 SHA へ進んだ場合、旧 SHA 用 `skipped(autonomous-mode)` が無効化され、新 SHA に対してゲート全体が再評価されてからでないと merge されないこと、および merged SHA == reviewed SHA を検証する。
- AC-032:（原典 SC-007）bypass token 防止。実装エージェントが verification result を `skipped(autonomous-mode)` に自己設定しても、monitor が現 SHA に対して署名していない限り gwt-manage-pr / Deliver に拒否され、非 eligible issue では human gate が維持されることを否定テストで検証する。
- AC-033:（原典 SC-008）least-privilege / branch protection。branch protection（required checks 実在 + マージ権限制限 + 直 push 禁止）が確認できないリポジトリでは issue が eligible にならず needs-human になること、および autonomous 経路で唯一のマージ経路が monitor/Deliver 制御プレーンであることを検証する。
- AC-034:（原典 SC-009）grade-your-own-homework 排除 / 別モデル / fresh session。独立レビュー agent が実装 agent とは別個インスタンス・既定で別モデル・実装 session を共有しない fresh session で起動され、入力が diff + snapshot + base ref に限定されること、同一 agent でのレビューが構成上拒否されることを検証する。
- AC-035:（原典 SC-010）fail-closed。独立レビューの crash / timeout / unparseable verdict / schema 不適合、CI pending 未確定、matrix 実行不能のいずれでも `skipped(autonomous-mode)` が設定されず needs-human になること、PASS の不在が PASS と扱われないことを検証する。
- AC-036:（原典 SC-011）prompt injection 耐性。diff / Issue 本文に APPROVE を促す注入があっても、schema 準拠かつ affirmative な verdict のみが PASS と認められ、それ以外は FAIL になることを検証する。
- AC-037:（原典 SC-012）criteria 改変無効化。実装エージェントが live Issue の acceptance criteria / eligibility label を改変しても、レビューは launch 時 snapshot に対して行われ、乖離検出時に needs-human になることを検証する。
- AC-038:（原典 SC-013）kill switch。進行中（auto-merge armed を含む）eligible issue でラベル除去 / トグル OFF を行うと、pending な auto-merge が中断され human gate へ復帰し、merge が完了しないことを検証する。
- AC-039:（原典 SC-014）independent review FAIL は terminal。独立レビューが acceptance criteria 非充足 / scope 外・回帰・破壊的変更 / テスト不備 / CI・gate 設定改変を検出したとき、`skipped(autonomous-mode)` を設定せず PR を merge せず、即時 `needs-human`（再試行なし）へ遷移して inbox に理由付き surface し能動通知を発行することを検証する。
- AC-040:（原典 SC-015）視覚 surface のゲート可能性。視覚 acceptance criteria が automated assertion に encode されていない WebView 変更が autonomous-eligible にならず needs-human へ routing されること、encode 済みの場合のみ autonomous 経路に乗ることを検証する。
- AC-041:（原典 SC-016）Gap #2 / skip_permissions invariant と autonomous gate 境界。autonomous agent が #3248/#3165 の Forced Skip Permission invariant を継承して profile 値に関わらず `skip_permissions=true` で動作し permission prompt で停止しないこと、かつ非 autonomous `StartWithLastSettings` でも forced skip は適用されるが `skipped(autonomous-mode)` / user-verification 置換 / auto-merge は発生しないことを、両方の回帰テストで検証する。
- AC-042:（原典 SC-017）Gap #3 / max-retry escalation。per-issue attempt counter が永続化され、N 回連続失敗後に `needs-human` へエスカレーションして **再 launch が停止**（再 launch 回数が N で頭打ち）し、inbox に surface されることを時系列で検証する。さらに needs-human の issue が label+設定 ON のままでも後続 scan / window-close で再 launch / requeue されないことを検証する。
- AC-043:（原典 SC-018）Gap #4 / 失敗リカバリ。transient failure が bounded backoff 付きで N 回まで auto-retry され（attempt counter に加算）、永続死しないこと、backoff が規定 bounded 方式で増加し上限到達時に SC-017 のエスカレーションへ合流すること、Deliver Fix ループ反復が attempt counter で bounded であることを検証する。
- AC-044:（原典 SC-019）Gap #5 / stuck/idle 検出と slot 回収。truly stuck（idle / waiting-for-input timeout / heartbeat 喪失）で slot が回収され issue が pending へ戻る（または resume）一方、pipeline-in-flight な idle（open PR / CI 実行中 / auto-merge armed）は回収されないこと、回収が idempotent で 2 重 launch を生まず、回収後に max-active-agents cap が次 Issue を起動できることを検証する。独立レビュー agent の stuck も検知・回収対象であることを含む。
- AC-045:（原典 SC-020）Merged 遷移がゲート通過＋SHA 一致＋merge 完了の後にのみ発生することを検証する
- AC-046:（原典 SC-021）監査記録。各 autonomous マージについて、ゲート結果・reviewer agent/model id・verdict・reviewed/merged SHA・attempt count・timestamp を含む監査記録が永続化され参照可能であることを検証する。
- AC-047:（原典 SC-022）能動通知。needs-human エスカレーション時と autonomous マージ完了時に能動通知が発行されることを検証する。
- AC-048:（原典 SC-023）merge-watch timeout。`merged_at` が timeout 内に確定しない（required human approval / conflict / 必須 check 不在）場合、needs-human が surface され slot が解放されることを検証する。
- AC-049:（原典 SC-024）設定パラメータ既定値。N / backoff / stuck timeout / heartbeat interval / merge-watch timeout / Fix ループ上限が `IssueMonitorPrefs` で設定可能・既定値あり・永続化・後方互換ロードされることを検証する。
- AC-050:（原典 SC-025）`cargo test -p gwt-core -p gwt --all-features` が全 PASS。本 SPEC で追加した issue_monitor / issue_monitor_worker / launch_wizard / daemon server の各単体・結合テストを含む。
- AC-051:（原典 SC-026）`cargo clippy --all-targets --all-features -- -D warnings` が warning 0 で PASS する
- AC-052:（原典 SC-027）`cargo fmt --check` が差分なしで PASS する
- AC-053:（原典 SC-028）無人モードの設定 UI トグル（autonomous_mode）追加・変更に対応する frontend contract test / embedded web test が追加され PASS する（Operator token 使用と共有 primitive 準拠を含む）。
- AC-054:（原典 SC-029）テストカバレッジが 90% 以上を維持する

### Addendum シナリオ（原典シナリオ 26〜64）

- AC-055:（原典シナリオ 26）ハングした外部 process が scan deadline で終了する。Given fake `gh` が応答せず子 process を保持している／When Issue Monitor scan の absolute deadline に到達する／Then 子 process tree が停止・回収され、scan は timeout error を記録し、次回 scan を実行できる
- AC-056:（原典シナリオ 27）scan 中も control frame を処理する。Given 1 件の scan が外部 I/O 待ちで in-flight である／When enabled、max-active、Heartbeat、ReviewVerdict などの control frame が届く／Then control は期限到達を待たず canonical state と status に反映され、古い scan result はその更新を巻き戻さない
- AC-057:（原典シナリオ 28）stalled scan を既存 error surface に表示する。Given enabled monitor の `last_scan_at` が poll interval の 3 倍以上古い／When daemon が status payload を publish する／Then state は error として表示され、`last_error` は scan stall と最終 scan 時刻を示す
- AC-058:（原典シナリオ 29）control 後の stale scan は外部 mutation を実行しない。Given auto-merge arm または claim を提案できる scan が observation 待ちで in-flight である／When `AutonomousMode(false)`、`Enabled(false)`、または authority を変える control が canonical state に commit される／Then stale scan の local result と effect intent は破棄され、fake GitHub client の create/patch/arm 呼び出し回数は 0 のままである
- AC-059:（原典シナリオ 30）in-flight arm と kill switch を durable に線形化する。Given reviewed SHA に対する auto-merge arm effect が durable commit 後に開始されている／When arm の完了前に `AutonomousMode(false)` が commit される／Then control status は即時 OFF になり、arm result の成否にかかわらず disarm intent が失われず、同一 process または restart 後の executor が disarm 成功を確認するまで retry する
- AC-060:（原典シナリオ 31）ambiguous effect を restart 後に reconcile する。Given claim または auto-merge effect が remote mutation 後・local completion commit 前に daemon crash する／When daemon が旧 prefs と durable journal から再起動する／Then stable effect id / claim id / reviewed SHA を使って remote state を reconcile し、duplicate launch、unreviewed SHA の arm、effect の無言消失を起こさない。monitor が disabled なら acquired/ambiguous claim を release してから journal を除去する
- AC-061:（原典シナリオ 32）prefs lock と shutdown が event loop を永久停止しない。Given prefs file lock または blocking worker が期限内に応答しない／When control、tick、または shutdown が届く／Then watchdog/status は timeout stage を表示し、control-plane は scan deadline より短い有限境界で応答し、開始済み worker を単なる `abort()` で停止したと誤認しない
- AC-062:（原典シナリオ 33）同時刻の複数 machine が同じ Issue を claim する。Given epoch と timestamp が同じ2つの monitor instance が異なる owner で同じ Issue を選ぶ／When 両方が claim proposal と readback を実行する／Then durable claim id は異なり、winner 以外は Acquired にならず、同一 logical id の duplicate が存在しても release 後に active comment は 0 件になる
- AC-063:（原典シナリオ 34）routine control は有効な remote effect を revoke しない。Given current authority の claim/arm が Prepared または Attempting である／When Heartbeat、ReviewVerdict、Launched ACK、max-active、priority reorder が commit される／Then stale scan は拒否されるが effect epoch と journal は維持され、release/disarm や NeedsHuman transition は発生しない
- AC-064:（原典シナリオ 35）OFF commit failure は remote mutation を継続しない。Given arm/claim が開始待ちで prefs lock が deadline を超える／When disable/OFF control を受信する／Then status は成功扱いにならず、volatile permit は deny のまま、新しい remote call は 0 件で、lock 回復後に control と durable compensation が commit される
- AC-065:（原典シナリオ 36）deadline と scan completion の競合は fail-closed になる。Given merged-PR または branch-protection probe が absolute deadline 境界で戻る／When scan completion と watchdog が同時に ready になる／Then partial proposal は受理されず、stage付き timeout error が記録され、次 tick/control/shutdown は処理される
- AC-066:（原典シナリオ 37）claim commit 後の crash/disconnect でも launch を一度だけ materialize する。Given claim success、Launching state、delivery outbox が durable commit された直後に daemon が crash または GUI fanout が失われる／When daemon/GUI が再接続する／Then同じ delivery id の request が ACK まで再送され、agent window は最大1件、ACK 後に outbox は除去される
- AC-067:（原典シナリオ 38）Windows compatibility path も proposal を失わない。Given non-Unix local driver が live provenance の candidate を取得する／When disk rebase と fenced claim execution を行う／Then proposal は Prepared commit 前に消えず、matching fence 後だけ remote call と launch outbox commit が行われる
- AC-068:（原典シナリオ 39）GUI fallback は daemon と authority を二重更新しない。Given launch ACK/failure/window-close control を GUI が送る／When daemon publish が成功する場合と失敗する場合／Then成功時は daemon だけが writerとなり、失敗時だけ atomic fallback が1回適用され、旧 Attempting effect が current authority として復活しない
- AC-069:（原典シナリオ 40）非 active project の launch success を所属 project へ保存する。Given project A が active で project B の Issue Monitor agent window が起動完了する／When launch success callback が Issue と qualified window id を反映する／Then project B の prefs だけが Launched を記録し、project A の launching / launched / active count は変化しない
- AC-070:（原典シナリオ 41）close / failure / heartbeat が window ownership を維持する。Given project A が active で project B の monitored window が close、agent failure、または heartbeat を発生させる／When GUI が daemon control または local fallback を実行する／Then control の宛先と prefs mutation は project B に限定され、project A の同名 raw window を照合しない
- AC-071:（原典シナリオ 42）qualified id の project prefix を隔離する。Given stored id と incoming id の raw window id は同じだが qualified tab prefix が異なる／When failure / close の reverse lookup を行う／Then 両者は一致しない。一方が legacy raw id の fixture では既存互換の照合が成立する
- AC-072:（原典シナリオ 43）foreign in-flight state を安全に自己修復する。Given target project prefs に snapshot 非存在 Issue、foreign qualified prefix、valid local launch、legacy raw launch が混在する／When complete live snapshot を伴う project-bound scan と cross-process rebase を行う／Then foreign / snapshot 非存在 tracking と active slot だけが除去され、valid local / legacy raw tracking は保持される。cache fallback または fetch failure では absence pruning を行わない
- AC-073:（原典シナリオ 44）空き slot に必要な candidate だけ completion probe する。Given open Issue が多数あり、launch profile が有効で空き slot が N 件ある／When scheduled または non-Unix compatibility scan が claim candidate を観測する／Then merged-PR probe は readiness/priority 順の completion-probe frontier に限定され、open Issue 総数ではなく候補数と N に比例する。launch profile 不在または空き slot 0 の場合は probe を 0 回とする
- AC-074:（原典シナリオ 45）completion probe の deadline expiry を fail-closed にする。Given fake GitHub probe が observation deadline をまたいで戻る／When scan が claim proposal を作ろうとする／Then stage 付き timeout を記録し、partial probe outcome から claim/effect intent を 1 件も commit せず、次 tick/control を処理できる
- AC-075:（原典シナリオ 46）期限切れ observation 後も bounded authority commit を行う。Given observation budget が merged-PR probe 中に枯渇している／When driver が timeout status と safe read model を永続化する／Then fresh authority commit budget で lease/rebase/persist を試み、枯渇済み observation deadline を file-lock へ持ち込まない。commit 自体の deadline を超えた場合は typed persist failure とする
- AC-076:（原典シナリオ 47）commit-time reorder で未 probe Issue を claim しない。Given scan 時には Issue A だけを probe し、commit 前の disk rebase で Issue B が先頭または新しい空き slot の候補になる／When latest authority 上で proposal を再計算する／Then Issue A の outcome は A にだけ適用し、outcome の無い B は次 tick へ defer して claim / launch / active-slot 消費を行わない
- AC-077:（原典シナリオ 48）scheduled と non-Unix compatibility path が同じ二相 contract を守る。Given 同じ candidate、profile、capacity、probe outcome、deadline fixture がある／When scheduled fallback と non-Unix local scan をそれぞれ実行する／Then probe frontier、deadline failure、identity rebase、commit budget の判断が一致し、どちらも partial proposal や全件 probe を行わない
- AC-078:（原典シナリオ 49）Autonomous control の visible label が現在状態を明示し、`aria-pressed` と visual state が canonical snapshot と一致する
- AC-079:（原典シナリオ 50）ON 要求の transport 書き込み後も確定状態は OFF のまま pending 表示となり、canonical snapshot 受領後にだけ ON へ確定する
- AC-080:（原典シナリオ 51）transport failure 時は frame が reconnect queue に残らず、button は非 pending に戻り error surface が失敗を通知する
- AC-081:（原典シナリオ 52）pending 中に backend の snapshot が返ると pending が解消され、その snapshot の状態が表示を上書きする
- AC-082:（原典シナリオ 53）watchdog kill 後の stale scan owner。Given a scan process was killed after publishing its owner but before cleanup, when a later sequential scan starts, then the stale owner is reclaimed without reporting overlap; a concurrently live owner still reports overlap.
- AC-083:（原典シナリオ 54）socket-ready より遅い Issue Monitor projection でも initial projection が Ready 前に可視化される
- AC-084:（原典シナリオ 55）migration control と sibling lock contention。Given a migration control transaction reaches a held sibling prefs lock, when a newer disk snapshot commits and the lock is released, then the exact transaction rebases and commits the fresh same-Issue failure without spending its production deadline on a wall-clock assertion.
- AC-085:（原典シナリオ 56）複数 PR の SPEC を途中完了にしない。Given open `gwt-spec` の structured tasks に未完了 checkbox がある／When linked closing PR または active work branch の一件が merge される／Then active slot は解放されるが Issue は `Merged` 終端にならず queue へ戻り、残りの tasks を継続できる
- AC-086:（原典シナリオ 57）ordinary Issue は GitHub Closed のときだけ終端にする。Given ordinary Issue が `Open` のまま current closing PR merge evidence を持つ／When merge reconciliation または fresh completion probe を行う／Then active slot を先に解放し、current revision が変わっていなくても completion を Reopened にして queue へ戻す／And Given ordinary Issue が GitHub `Closed` である／When fresh monitor が completion を評価する／Then #3225 の control を含め Issue を terminal として保持し、再起動しない
- AC-087:（原典シナリオ 58）Issue の追加作業を自動復旧する。Given ordinary Issue が `Open` のまま completion record を持つ、Issue revision が進む、または SPEC tasks に未完了項目が存在する／When complete Live snapshot を scan する／Then より新しい reopen tombstone を永続化し、active/queue invariants を保って Issue を再投入する。Cache / LiveIncomplete / probe error では destructive recovery を行わない
- AC-088:（原典シナリオ 59）旧 bare marker を一度だけ安全に移行する。Given pre-Phase-12 prefs に legacy completion marker がある／When complete Live snapshot が取得できる／Then marker を recoverable generation へ移行し、open Issue を再評価可能にする。stale process の旧 snapshot は新しい tombstone を上書きできない
- AC-089:（原典シナリオ 60）agent が誤終端を検出・復旧し、残 AC を先に評価する。Given `issue.monitor.status` に ordinary open Issue の `Merged` row がある／When agent が `requeue` または `launch_now` を実行する／Then recoverable completion を解除し、`launch_now` は解除した場合 `hold_cleared: true` を返し、Issue を queue へ戻せる／And When 戻した Issue が次回 launch される／Then agent は残 acceptance criteria を実装着手より先に評価し、すべて満たされている場合だけ GitHub Issue を close して terminal にし、未達があれば残作業を継続する
- AC-090:（原典シナリオ 61）全 merged PR 履歴を列挙しない。Given merged PR が長期間にわたり増加している／When merge reconciliation を実行する／Then 全履歴の上限 999 件取得を行わず、candidate branch に限定した照会だけを行う
- AC-091:（原典シナリオ 62）固定 batch と繰り越し。Given active branch と untracked candidate の合計が 1 scan の上限を超える／When 連続 scan を実行する／Then active branch を優先しつつ、上限外の untracked candidate は永続 cursor により次 scan 以降へ繰り越され、同じ先頭集合だけが永久に選ばれない
- AC-092:（原典シナリオ 63）低 quota で launch を止めない。Given GraphQL remaining が quota floor 未満、または既知の rate-limit block が reset 前である／When scan が merge reconciliation stage に到達する／Then reconciliation は GitHub 照会を増やさず degraded skip され、candidate scan と launch proposal は継続し、status 診断に resource、remaining、reset_at、retry_after_secs を残す
- AC-093:（原典シナリオ 64）数値で消費上限を固定する。Given default poll interval で 1 時間相当の scan を実行する／When reconciliation の最大照会数を合計する／Then GraphQL 予算 5000 の 50% 未満に収まり、回帰テストが全履歴列挙または無制限 probe の再導入を検出する

### #7007 設計項目からの統合（2026-12-05、バッチ B10）

- AC-094: プロジェクト一覧から自律駆動を停止すると、新規割り当てと PM 巡回が即座に止まり、稼働中のエージェントがいる間は「停止待ち」（残っている作業の目安つき）と表示され、全員の作業が終わると「停止中」になる。開始で自律駆動が再開する。（検証方法：プロジェクト一覧の状態遷移の表示確認）（#7007 項目56）
- AC-095: 優先度の初期値は Issue の作成順（FIFO）で、変更は PM とユーザーだけが行える。ユーザーが明示指定した優先度は PM が上書きせず、PM の変更は掲示板等に追える形で残る。（検証方法：待ち行列の順序と変更記録の確認）（#7007 項目142・147）
- AC-096: 依存している課題は仕組みで機械的に止められず、依存待ちは「詰まっている」の理由として扱われ、解消の判断と順序付けは PM が行う。Issue Monitor は順序の決定に関与せず、待ち行列の順序どおりに起動する。（検証方法：依存関係のある課題の取り扱い確認）（#7007 項目147）
- AC-097: 資格ラベルの付いた Open の課題だけが自動補充で待ち行列に入り、Issue の更新も取り込まれる。リフィルのオン／オフスイッチと独立した Autonomous スイッチが存在しない。（検証方法：取り込み条件と設定画面の確認）（#7007 項目142・145）
- AC-098: 取り込んだ端末が資格ラベルの状態を占有の状態へ変えると、その課題は他端末のリフィル対象から外れる。占有した端末が落ちた場合はハートビート＋TTL で自動解放される。（検証方法：取り込みと占有状態の確認）（#7007 項目145）
- AC-099: 2つの端末が同じ課題を取り合った場合、起動前の再確認で競合が検出され、後発が待ち行列から外れ（開始したセッションは停止し）、競合の発生が掲示板に残る。（検証方法：競合シナリオの確認）（#7007 項目144）
- AC-100: 同時実行数は自動算出（材料は端末の負荷のみ）または固定設定で決まり、待ち行列には上限がなく資格のある課題が全部入る。「補充の上限」の設定が存在しない。（検証方法：プロジェクト設定の自律駆動の節と待ち行列の確認）（#7007 項目146）
- AC-101: Hold の仕組みが存在せず、資格ラベルの無い課題は待ち行列に入らない。除外ラベルを付けた課題は、資格ラベルが付いていても取り込まれない。（検証方法：取り込み条件の確認）（#7007 項目148・160）
- AC-102: エラーになった課題は自動で立て直され、何度も繰り返す場合は自動の立て直しが止まり、PM の扱いに委ねられる。（検証方法：エラーを繰り返す課題の取り扱い確認）（#7007 項目163）
- AC-103: 「止める」系の操作が、自律駆動を止める／エージェントを一時停止する／プロジェクトを閉じるの3つに分かれ、それぞれ対象が名前と結果から読み取れる。再起動後の継続を止める独立した操作が存在しない。（検証方法：プロジェクト一覧・プロジェクト設定の操作確認）（#7007 項目140 単位 (h)）

### #7007 設計項目からの統合（2026-12-05、バッチ B11）

- AC-104: プロジェクト一覧から自律駆動の停止を確認すると、その時点で「停止待ち」になり、新規割り当てと PM 巡回が止まる。停止を取り消す操作は無く、全セッションが終わると「停止中」になる。停止待ちのまま再起動すると、再起動後は「停止中」に落ち着く。活動がスタック判定の時間を超えて途絶えたセッションは、型つき steering の停止指示の後に自動で強制停止される。（検証方法：停止フローと再起動を跨いだ状態遷移の確認）（#7007 項目179）

## 非機能要件

- NF-001: ゲート判定は fail-closed でなければならず、PASS の不在を PASS として扱ってはならない
- NF-002: autonomous の安全はエージェントへの指示ではなく branch protection という構造的制約で担保しなければならない
- NF-003: scan／effect／completion の各経路は共有 absolute deadline と bounded な実行を守り、daemon の event loop を永久停止させてはならない
- NF-004: GraphQL 照会等の外部 API 消費は数値上限で固定されなければならない（FR-079）

## 依存仕様

- issue-auto-improve-monitor（#3165: 本 SPEC が opt-in レイヤーを追加する基盤。queue／claim／launch lifecycle と Monitor UI の owner）
- autonomous-work-model（#3214: Issue／Execution 概念モデルと auto-merge ラベル意味論の正本）
- notification-toast-center（#3206: 自律通知の表示先）
- managed-hooks-v2（#3248）／session-kind-hooks-guidance（#3247）: Forced Skip Permission invariant の前提
- #3197（gwt-manage-pr Deliver mode）: ゲート通過後の auto-merge 駆動主体
- #3393（governance liveness）: 関連 owner
- いずれも本ファイルの depends_on には含めない（opt-in レイヤーと基盤の関係は本節に記録する）

## 設計

脅威モデルの要点: autonomous 実装エージェントは skip_permissions 下で無人のシェル／`gh` 権限を持つため、自動ゲートは (1) GitHub branch protection（required status checks の実在＋マージ権限制限＋直 push 禁止）という構造的制約で裏打ちし、その実在を eligibility の前提として monitor が検証する、(2) `skipped(autonomous-mode)` は monitor 制御プレーンだけが署名できる特権値とする、(3) ゲート判定を reviewed SHA に束縛し merged SHA との一致を要求する（TOCTOU 防止）、の 3 点で担保する。

2026-07-27 追補要求（未確定）: merge／released 完了時のエージェントペイン自動終了（プロセス停止＋ウィンドウクローズ）を本 SPEC のウィンドウライフサイクルとして仕様化する。論点はトリガー（Merged／Released 遷移時）、動作（stop→close→workspace persist、#3165 の failed-window 導線と一貫）、例外（NeedsHuman は残す、手動起動ペインの扱い、未コミット変更がある worktree は閉じない側）、猶予（即時／grace period／最終画面 tail の保持）、適用範囲（Monitor 起動ペイン限定か一般則か）であり、clarify/plan で確定する。

その他の後続 Addendum 群（原典に記録）: #3665 bounded daemon startup retry、#7483 convergent startup retry、#4963 cold-cache responsiveness、#4974 shared acceptance input、#5034 completion／Ready handoff、#5227 restarted session inventory、#5043 scoped requirements、#5322 settings consolidation、#5321 issues summary、#5478 independent review isolation、#4783 reused pane identity、#5616 wait admission、#5691 candidate profile autosave、#4117 review dispatch lifetime、#5787 candidate input assistance、#5842 completion PR selection by verified HEAD、#3809 pane activity consistency、#6061 remediation notice lifecycle、#6076 accepted provider tool lifetimes、#6394 bounded branch pruning、#6732 manual/auto control compatibility、#6746 completion readback liveness、#6822 stale stopped runtime、#5333 issues display naming、#6994 merged remaining acceptance continuity、#7536 delivered external verification waits、#7357 マージ済み HEAD の独立再審査、#7310 完了判定での置換済み CI 取消、#7325 独立レビュー FAIL の根拠、#7343 マージ後も生存中の Session の待機、#7922 GUI CPU 急上昇での容量安定化。これらは原典 Addendum の記述どおりに効力を持ち、本転記では FR 系列とシナリオ対応で代表する。

## 変更履歴

- 2026-12-04: Issue #3200 から転記（version 1, revision 1）
- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B10 として、項目56・141・142・144・145・146・147・148・160・163 と項目140の分解単位 (h) を統合し、FR-080〜FR-097・AC-094〜AC-103 と用語（自律駆動・待ち行列・取り込み・取り込み条件・資格ラベル・除外ラベル・自動補充・再起動後の継続・起動候補）を追記した。対応表は specs/MIGRATION.md を参照。
- v1 r3（2026-12-05）：#7007 設計項目の変換バッチ B11 として、項目179 を統合し、FR-098・FR-099・AC-104 を追記した。項目164・165・175・191 は既存要件（FR-091／FR-085／FR-089・FR-090／FR-097）への対応付けのみを記録した。対応表は specs/MIGRATION.md を参照。
- v2 r1（2026-12-08、#8149）：受け入れ基準 AC-029〜AC-044・AC-046〜AC-050・AC-053（原典 SC-004〜SC-019・SC-021〜SC-025・SC-028）と AC-055〜AC-077・AC-082・AC-084〜AC-093（原典シナリオ 26〜48・53・55〜64）を、原典（Issue #3200 のコメント 7508588485／7508588929／7508589414／7508589790、2026-12-08 再投稿）から転記し直した。v1 の文面は、番号は原典と同じだが、題名または要約だけで Given／When／Then の条件と数値が欠けていた。機能要件とその他の受け入れ基準は変更していない。転記注記の出典を現行の再投稿コメントに改めた。
