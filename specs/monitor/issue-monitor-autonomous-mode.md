---
id: issue-monitor-autonomous-mode
title: Issue Monitor Autonomous Mode（強自動ゲートによる無人解決）
area: monitor
version: 3
revision: 2
status: current
depends_on: []
issues:
  - 3200
supersedes_issues:
  - 3200
---

# Issue Monitor Autonomous Mode（強自動ゲートによる無人解決）

> 転記注記: 原典は Issue #3200 のコメント格納型 SPEC（現行版は 2026-12-08 08:22Z 再投稿の `artifact:spec` 4 分割コメント、コメント ID 7510797668／7510798195／7510798681／7510799079。v2 r1 が参照した同日 06:43Z 投稿のコメント 7508588485／7508588929／7508589414／7508589790 は現存せず、現行版との差は末尾の「T-188c — Automatic independent review restore admission」節の追加だけである。本文＋多数の Addendum を内包する統合再投稿。初回転記が参照した 2026-11-25 再投稿のコメントは現存しない）。原典の FR-001〜FR-079 と Issue 接頭辞付き FR 系列（FR-3620-* 等）は、原典の定義行の全文（題名を含む。英語の定義は英語のまま）を転記し、原典の別の節が同じ FR を具体化・明確化している場合は、その節の文を〔原典「節名」…引用〕として行末に引用した（FR-019／FR-029／FR-045／FR-070）。FR-001〜FR-003 の行末の括弧書きは、この 4 分割コメントには無く、Issue #3200 の別コメント（5101017364「2026-07-28 Amendment 要請: 二段オプトインの単段化」と 5133703120「2026-07-31 正式 Amendment（normative）」）に基づく読み替えである。受け入れ基準は、受け入れシナリオ 1〜64 を AC-001〜AC-025・AC-055〜AC-093 へ、成功基準 SC-001〜SC-029 を AC-026〜AC-054 へ対応付けた（対応表は specs/MIGRATION.md）。**改訂注記（2026-07-31 正式 Amendment、normative）**: `auto-merge` ラベルの意味論が改訂され、登録テンプレートが既定付与し、明示 opt-out（登録時フィールド／任意時点のラベル除去＝kill switch）方式となった。`autonomous_mode` は既定 ON。強い自動ゲート（実 CI パス＋独立レビュー＋受け入れ基準充足）の要件は不変。本文の「二段オプトイン／既定 OFF」記述はこの Amendment に劣後する（FR-001〜FR-003 は改訂後の読み替えを行末に併記）。2026-08-07 Current Baseline により、autonomous execution・強ゲート・retry／NeedsHuman・daemon scan/effect recovery の主要経路は実装済みであり、本 SPEC の current owner は autonomous eligibility/policy、strong merge gate、autonomous retry/NeedsHuman、global live-process resource cap（FR-029）と、Phase 12／#3832 の FR-070〜FR-075（completion policy）である。queue／claim／launch lifecycle と Monitor UI は #3165、Issue／Execution model は #3214、PM control は #3431 が owner。2026-07-27 追補要求（完了時のエージェントペイン自動終了を本 SPEC のウィンドウライフサイクルとして仕様化）は設計論点の確定待ちとして原典に記録されている。 **原典が ID を付けた受け入れ基準の収録（v3 r2）**: 原典の現行版（コメント 7510798681）の Addendum 節が ID を付けて定義している受け入れ基準 8 行（AC-4227、AC-4783-R5・AC-4783-R6、AC-5616-1、AC-5842-1〜3、および Issue #5284 の AC-6／AC-7 を 1 段落で定義する行）を、原典の ID と文面のまま、受け入れ基準の節の末尾に原典の節名の小見出しで収録した。AC-6／AC-7 は Issue #5284 自身の受け入れ基準の番号であり、本ファイルの AC-006／AC-007（原典シナリオ 6／7）とは別である。原典でチェック欄を持つ 7 件はすべてチェック済み（AC-6／AC-7 の行にチェック欄は無い）。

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

- FR-001: (autonomous_mode 設定と後方互換): `IssueMonitorPrefs`（`crates/gwt/src/issue_monitor.rs:63`）は真偽値の `autonomous_mode` フィールドを MUST 保持し、既定値は MUST `false`（OFF）とする。当該設定は project ローカルに永続化され再起動後も復元されなければならない。さらに本 SPEC が追加する全フィールド（attempt counter / needs-human 関連 state / 各種 timeout・N・backoff 設定）の deserialization は MUST 後方互換でなければならず、フィールド不在の既存 prefs ファイルは serde default によりロードに成功し、`autonomous_mode=false` / attempt counter=0 / needs-human=none / 設定値=規定既定値 に MUST フォールバックしなければならない。（2026-07-31 改訂: `autonomous_mode` の既定は ON。欠落フィールドは ON にフォールバックする）
- FR-002: (UI トグルと即時反映 / kill switch): Issue Monitor の UI は `autonomous_mode` を切り替えるトグルを MUST 提供し、現在状態（ON/OFF）を MUST 視認可能にする。トグル操作は prefs への永続化と現行 monitor runtime への反映を MUST 即時に行う。即時反映には、進行中 eligible issue の pending な `skipped(autonomous-mode)` / auto-merge の **中断（kill switch）** を MUST 含み、OFF への切替時は当該 issue を human gate へ復帰させなければならない。（単段化後は唯一の opt-OUT 経路として生存・強化される）
- FR-003: (eligibility 条件): 監視対象 Issue が autonomous-eligible と判定されるのは、以下を **すべて** 満たす場合に MUST 限定する: (i) `autonomous_mode` ON、(ii) `auto-merge` ラベル付与、(iii) 独立レビューが照合可能な machine-checkable acceptance criteria を Issue が保有、(iv) デフォルトブランチに verified branch protection（required status checks の実在 + マージ権限の制限 + デフォルトブランチへの直 push 禁止）が monitor により確認済み、(v) 当該 issue が `needs-human` でなく attempt counter が N 未満。いずれかが欠ける Issue は MUST eligible とみなしてはならず、(iii)(iv) 欠如時は MUST `needs-human` を理由付きで surface する。（2026-07-31 改訂: (i)(ii) は既定で成立する状態となり、eligibility の実質条件は (iii)(iv)(v) の 3 点。登録時の `issue.create` Rust ゲートが同一 parser で (iii) を強制し、Monitor 側の再判定は fail-closed として残る）
- FR-004: (default OFF / 非対象時の既存ゲート保持): `autonomous_mode` が OFF、または対象 Issue が FR-003 を満たさない場合、monitor は SPEC #3165 が規定する既存の user approval / PR human visual verification / merge gate を MUST すべて従来どおり維持し、本 SPEC の自動 merge 経路へ MUST 進入してはならない。provider tool permission prompt は #3248/#3165 の Forced Skip Permission invariant により通常 Execution でも停止要因として残してはならない。
- FR-005: (FR-015 緩和の条件限定): SPEC #3165 FR-015（permission/approval/PR gate を bypass してはならない）の緩和は、FR-003 を満たす autonomous-eligible Issue に MUST 限定する。eligible でない Issue に対し、本 SPEC のいかなる経路も #3165 FR-015 の gate を MUST bypass してはならない。
- FR-006: (eligibility の再評価 / 中断): monitor は eligibility（FR-003）を launch 時だけでなく **ゲート評価 / pre-merge の時点でも MUST 再評価** しなければならない。実行中に `autonomous_mode` OFF / ラベル除去（FR-002 kill switch）、または acceptance-criteria snapshot と live Issue の乖離（FR-018）等で eligibility を失った場合、monitor は MUST `skipped(autonomous-mode)` を設定せず（設定済みなら無効化し）、human gate へフォールバックするか `needs-human` へ遷移しなければならない。

### B. skip_permissions

- FR-007: (autonomous launch inherits forced skip_permissions): autonomous launch path（monitor が eligible Issue に対して起動する実装エージェント / 独立レビューエージェント）は、#3248/#3165 の Forced Skip Permission invariant を MUST 継承し、起動プロファイルの `skip_permissions` 値に依存せず effective `skip_permissions=true` で起動しなければならない。autonomy は profile 設定に依存してはならない。
- FR-008: (非 autonomous merge gate の挙動不変・forced skip との境界): 非 autonomous 起動でも #3248/#3165 により effective `skip_permissions=true` は MUST 強制される。一方で、本 SPEC の `skipped(autonomous-mode)`、独立レビューによる user-verification 置換、自動 merge 経路は MUST autonomous-eligible path に限定する。`apply_latest_start_settings` を含む通常 Execution 起動は skip permission を強制しても、user verification / PR / merge gate を緩和してはならない。

### C. 強い自動ゲートと脅威モデル

- FR-009: (強い自動ゲートの構成): autonomous-eligible Issue の PR を auto-merge へ進めてよいのは、(a) プロジェクトの既知 CI checks が **実際に実行され success で確定** していること（required checks 不在による vacuous green は MUST gate-unavailable とみなす）、(b) gwt-verify の automated test matrix が pass すること、(c) 独立レビューエージェントによる adversarial 検証が pass すること、の MUST すべてを満たした場合に限定する。これら 3 つが completion-quality 判定（Gap #6）を構成し、monitor はこれ以外を merge 可否の根拠に MUST 用いてはならない。
- FR-010: (branch protection 前提条件と least-privilege merge): monitor は autonomous-eligible と判定する前に、対象リポジトリのデフォルトブランチに verified branch protection（required status checks 実在 + マージ権限制限 + 直 push 禁止）が存在することを MUST 検証しなければならない。autonomous mode で唯一許される merge 経路は、ゲート通過後の monitor / Deliver 制御プレーン経由のみであり、実装エージェントが自己マージ（`gh pr merge --admin` / 直 push / auto-merge 自己有効化）を行えないことを、エージェントへの指示ではなく branch protection という構造的制約で MUST 担保しなければならない。branch protection を確認できない場合は MUST gate-unavailable として `needs-human` へ routing する。
- FR-011: (独立レビューエージェントの分離・別モデル・fresh session): ゲート (c) の独立レビューエージェントは、実装エージェントとは MUST 別個のインスタンスでなければならず、実装エージェント自身がレビュー判定を行ってはならない。既定で MUST 別モデル / 別プロバイダ系統（decorrelated failure modes）とし、same-model-different-instance は reduced assurance として明示フラグ付きの configurable fallback に限る。レビューは MUST fresh session で起動され、実装エージェントの会話 context / session を共有してはならず（#3165 の session resume 経路を誤って再利用しないこと）、入力は PR diff・acceptance-criteria snapshot・base ref のみとする。選択されたレビューモデル identity は監査のため MUST state に記録する。
- FR-012: (acceptance-criteria snapshot): monitor は launch 時点で対象 Issue の acceptance criteria の不変 snapshot を取得し state に MUST 永続化しなければならない。独立レビューは MUST この snapshot に対して検証し、live な Issue body を再読してはならない。autonomous エージェントは自分の Issue の eligibility label および acceptance-criteria セクションを MUST 改変してはならず、ゲート評価時点で live Issue と snapshot に乖離が検出された場合は MUST autonomous 経路を中断し `needs-human` を surface しなければならない。
- FR-013: (adversarial レビューの検証範囲): 独立レビューエージェントは、変更を acceptance-criteria snapshot に対して adversarial に突き合わせ、MUST 次のすべてを検証しなければならない: (i) 受け入れ基準の充足、(ii) Issue が要求する範囲を超える scope 外 / 回帰的 / 破壊的変更（無関係ファイルの変更・コード削除・他テストの弱体化等）の不在、(iii) テストが acceptance criteria を実際に検証しており weakened / skipped / 恒真でないこと、(iv) PR が CI workflow / required-check 設定 / branch protection / ゲート定義自体を改変していないこと。(i)〜(iv) のいずれかを満たさない、または検証不能と判断した場合、当該レビューは MUST fail とする。CI / gate 設定に触れる autonomous PR は MUST `needs-human` を強制する。
- FR-014: (UI / 視覚 surface のゲート可能性): WebView / 視覚 surface に触れる変更については、その acceptance criteria が automated visual-regression / Playwright assertion として完全に encode され、ゲートが実際にそれを実行・assert できる場合に MUST 限り autonomous-eligible とする。視覚的合否が automated assertion に encode されていない変更は MUST `needs-human` へ routing しなければならない。独立レビューの契約は、視覚 acceptance criteria が machine-verifiable か否かの判定を MUST 含み、不可なら MUST fail とする。
- FR-015: (fail-closed / verdict schema / prompt injection 耐性): ゲートが確定的な構造化 PASS を返せないすべての場合（独立レビューの crash / timeout / stuck、verdict の不在 / schema 不適合 / unparseable、CI が pending のまま未確定、matrix 実行不能 等）を、monitor は MUST FAIL / gate-unavailable として扱い、`skipped(autonomous-mode)` を設定せず `needs-human` へ routing しなければならない。PASS の不在は MUST PASS とみなしてはならない。独立レビューは diff / Issue 本文を untrusted DATA として扱い、各 acceptance criterion をキーとした strict な verdict schema で評定を返さねばならず、monitor が schema 検証できない / affirmative PASS でない評定は MUST FAIL とする。独立レビューエージェント自身も MUST stuck/idle 検知（FR-024）の対象とする。
- FR-016: (reviewed SHA 束縛 / TOCTOU 防止): ゲート判定は MUST 評価対象の PR HEAD commit SHA（reviewed SHA）に束縛しなければならない。`skipped(autonomous-mode)` は reviewed SHA に対してのみ有効とし、merge 完了前に monitor / Deliver は MUST merged SHA == reviewed SHA を確認しなければならない。ゲート PASS 後に新 push / rebase / Deliver Fix で HEAD が reviewed SHA を超えて進んだ場合、monitor は MUST `skipped(autonomous-mode)` を無効化し、新 SHA に対して強い自動ゲート（(a)(b)(c)）全体を再評価してからでなければ merge を許してはならない。

### D. `skipped(autonomous-mode)`

- FR-017: (skipped(autonomous-mode) の定義と特権性): `skipped(autonomous-mode)` は gwt-verify / gwt-manage-pr Deliver が認識する verification-result スキーマの 1 variant として MUST 定義し、human が選ぶ `skipped(reason)` と監査上 MUST 区別可能とする（`MonitorInboxState::Skipped` とは別概念であることを含む）。当該値は **monitor 制御プレーンだけ** がゲート評価後に reviewed SHA に対して署名できる特権値とし、エージェントは MUST これを書き込めてはならない。gwt-manage-pr / Deliver は、対象 issue が autonomous-eligible であり、かつ monitor が現 SHA に対して署名した `skipped(autonomous-mode)` でない限り、その verification result を MUST 拒否しなければならない。monitor は FR-009 の (a)(b)(c) を MUST すべて pass した場合に限り当該値を設定してよく、1 つでも未通過なら MUST 設定してはならない。

### E. auto-merge 駆動

- FR-018: (Deliver 経由の auto-merge): verification result が FR-017 により `skipped(autonomous-mode)` に設定された PR の merge は、gwt-manage-pr の Deliver mode（Issue #3197）を MUST 経由して駆動しなければならない。monitor は Deliver を介して `gh pr merge --auto` 有効化・CI 失敗時の Fix loop・reviewer comment 対応・`merged_at` 監視を MUST 利用し、独自の merge 経路を別に実装してはならない。
- FR-019: (merge-watch timeout): Deliver 受け渡し後、monitor は MUST bounded な merge-watch timeout（`IssueMonitorPrefs` の設定値、既定あり）を適用しなければならない。timeout 内に `merged_at` が確定しない場合（branch protection が人間の approving review を要求、base との conflict、必須 check 不実行 等）は、MUST 理由付きで `needs-human` を surface し、active slot を解放しなければならない。〔原典「E. auto-merge 駆動」節、FR-019 定義の直下の箇条 4 件を引用〕**FR-019 の具体化（Issue #4726）:** 強いゲート（FR-009）は PR の mergeability（`mergeable` / `mergeStateStatus`）を MUST 入力に含める。CONFLICTING / DIRTY / BEHIND の PR に対してゲートは auto-merge を arm せず、bounded な remediation（attempt を 1 消費する再 launch）へ回す。GitHub が計算中の UNKNOWN は拒否理由にしない（Delivering 中に毎 scan 再読する）。 `Delivering` 中の未 merge PR は scan ごとに state と mergeability を再読し、次のいずれかで MUST Delivering を抜け、active slot を解放する: (a) closed-unmerged ⇒ `needs-human`（`user_choice_required`。人が止めた作業を無言で再開しない）、(b) CONFLICTING / BEHIND ⇒ auto-merge を disarm して remediation requeue、(c) `merge_watch_timeout_secs` 超過（Delivering を最初に観測した scan を起点に計測）⇒ auto-merge を disarm して remediation requeue し、PM への steering request と notice を出す。 Issue #3944 との整合: timeout と mergeability 起因の停滞は機械的・再試行可能な原因なので `needs-human` へ park せず、attempt ladder（上限到達時は steering）で扱う。上記 FR-019 本文の「needs-human を surface」は closed-unmerged にのみ適用する。 autonomous mode ON 中の auto-merge disarm 成功は remediation の補償であり、kill switch（FR-002）としての `needs-human` 遷移を MUST 起こさない。

### F. 失敗分類とリトライ

- FR-020: (failure taxonomy): monitor はゲート / 実行の失敗を MUST 次のとおり分類して扱わねばならない: (1) remediable（CI 赤 / テスト失敗 / reviewer comment 相当）→ Deliver Fix ループで bounded retry（attempt counter に計上）し、N 到達まで needs-human にしない、(2) terminal（独立レビューの adversarial FAIL）→ MUST 即時 `needs-human`（再試行しない）、(3) transient infra（クラッシュ / ネットワーク断等）→ bounded backoff retry（FR-022）。本分類は FR-009 のいずれかが fail した際の処理規律であり、remediable と terminal を取り違えてはならない。
- FR-021: (per-issue attempt counter の永続化): monitor は autonomous-eligible Issue ごとに失敗試行回数を数える attempt counter を `IssueMonitorPrefs`/state（`issue_monitor.rs`）に MUST 永続化し、monitor の再起動・再スキャンを跨いで MUST 維持しなければならない。
- FR-022: (transient failure の bounded retry): transient infra 失敗に対し、monitor は永続的に Issue を放棄せず、設定された bounded backoff（スケジュール / 上限は `IssueMonitorPrefs` 設定値）を伴う自動再試行を上限 N の範囲で MUST 行わねばならない。各再試行は FR-021 の attempt counter に MUST 算入し、N 到達時は FR-023 に従い escalate する。
- FR-023: (max-attempts escalation と再起動停止): attempt counter が上限 N に達した Issue について、monitor は MUST 当該 Issue を `needs-human` へ escalate し、以降 MUST 自動再起動を停止し、能動通知を発行し inbox に試行回数と最終理由を surface しなければならない。修復不能 Issue が無限に再起動されることが MUST 起きてはならない。
- FR-024: (Deliver Fix ループの上限): Deliver Fix ループの反復回数は MUST 明示的に bounded であり、per-issue attempt counter（FR-021）にマップして、flaky CI 上で無制限にループしないことを MUST 保証しなければならない。

### G. stuck/idle 検知とスロット回収

- FR-025: (stuck/idle 検知と pipeline-in-flight の区別): monitor は active なエージェント window が stuck（idle / 入力待ちが timeout 超過 / heartbeat 途絶）であることを MUST 検出しなければならない。検出にあたり、「pipeline in-flight な idle（open autonomous PR / CI 実行中 / auto-merge armed）」と「truly stuck（PR 無し・進捗無し・入力待ち / heartbeat 喪失）」を MUST 区別し、前者を stuck と誤判定して回収してはならない。本検知の signal（idle / waiting-for-input timeout / heartbeat）は実在の liveness source に基づくものとし、heartbeat を使う場合は monitor-launched autonomous エージェントが heartbeat / liveness signal を MUST 発行すること（Related Artifacts の liveness source を参照、無い場合は本 SPEC で追加する）。独立レビューエージェントも本検知の対象とする。
- FR-026: (slot recovery / idempotency): truly stuck と判定された場合、monitor は MUST 当該 active slot を回収し、issue を pending へ requeue するか resume しなければならない。live な autonomous PR を merge pipeline に持つ issue は MUST requeue せず PR / Deliver 状態を監視する。回収・再起動は MUST idempotent であり、同一 issue が同時に 2 つの autonomous launch を持ってはならない。回収を伴う再試行は max-active-agents cap を尊重し、FR-021/FR-023 の attempt 上限ロジックと MUST 整合させ、stuck → 回収 → 再起動の往復が無限ループにならないことを MUST 保証しなければならない。

### H. 状態機械

- FR-027: (NeedsHuman terminal state): 本 SPEC は MUST `MonitorInboxState::NeedsHuman` variant を追加し（`issue_monitor.rs:238`）、`is_terminal()`（同 :257）で MUST terminal（true）としなければならない。これにより `requeue_window` / window-close / scan が needs-human を Queued へ復活させ再 launch することが MUST 起きてはならない。needs-human からの脱出は MUST 人間駆動の明示操作（ラベル除去＆再付与、または attempt counter をゼロにする明示 reset）に限定し、その経路を定義しなければならない。needs-human の issue は FR-003(v) により eligible 集合から除外される。
- FR-028: (Merged 遷移条件): autonomous-eligible Issue が `Merged` へ遷移してよいのは、FR-009 のゲートが pass し、FR-016 の reviewed SHA == merged SHA が成立し、FR-018 の Deliver 経路で PR の `merged_at` が確定した場合に MUST 限定する。merge 確定時は既存の `reconcile_issue_monitor_merges` と整合して active slot を MUST 解放し、次 Issue の dispatch を可能にしなければならない。

### I. リソース上限

- FR-029: (全 autonomous エージェントの resource cap と no-deadlock): 実装エージェント・独立レビューエージェント・Deliver 駆動の Fix エージェントを含む、autonomous モードが生成する **すべて** のエージェントは MUST 明示的な global resource cap に従わねばならない。同時に、cap 充足時でもゲート評価のための独立レビュー / Deliver が dispatch でき、issue が無限に stall しない（deadlock しない）よう、reviewer / Fix エージェントの slot 会計モデル（例: 実装 slot を実装エージェント終了後に再利用、または review を別枠会計）を MUST 定義しなければならない。〔原典「2026-08-07 Current Baseline（normative）」節から引用〕current backlog は FR-029 global resource cap に加え、Phase 12 / Issue #3832 の FR-070〜FR-075（work delivery と completion の分離、ordinary Issue の Closed-only terminal authority、recoverable completion controls）である。前者は全 live process を project/accounting boundary で数え、Issue slot cap と混同しない。後者は queue/claim の再設計ではなく completion policy の owner として #3200 が保持する。

### J. 設定パラメータ

- FR-030: (設定可能パラメータと既定値): max attempts N、bounded backoff スケジュール / 上限、stuck/idle timeout、heartbeat interval、merge-watch timeout、Deliver Fix ループ反復上限を、monitor は MUST `IssueMonitorPrefs`（`issue_monitor.rs:63`）で設定可能とし、文書化された明示的既定値を持ち、再起動を跨いで永続化（FR-001 の後方互換ロードを含む）しなければならない。これらは MUST 観測可能な決定境界であり、未定義の magic value にしてはならない。

### K. 可観測性 / 監査

- FR-031: (autonomous merge 監査記録): monitor は各 autonomous マージ判断について MUST 監査記録を永続化しなければならない。記録は MUST ゲート結果（(a)(b)(c) の合否）、独立レビューエージェントの agent / model identity と verdict、reviewed / merged SHA、attempt count、timestamp を含み、inbox / monitor state から参照可能としなければならない。
- FR-032: (能動通知): 無人モードでは人間が常時監視しないため、monitor は MUST `needs-human` エスカレーション時、および各 autonomous マージ完了時に能動通知（Board post / OS 通知 / 設定可能チャネルのいずれか）を発行しなければならない。ゲート FAIL 時は FR-013/FR-015/FR-019/FR-020/FR-023 に従い fail したゲートと理由を MUST inbox（`MonitorInboxState`）に surface しなければならない。
- FR-034: autonomous mode は eligible issue の主要ライフサイクルイベント（launch / Merged / Released / needs-human エスカレーション / gate fail / stuck 回収 / transient retry）を自律通知として発行しなければならない。無人実行中でもユーザーが完了・要対応を視認できること。既存 `IssueMonitorToast` イベントを拡張する。（2026-07-13 改訂: 表示先は SPEC #3206 v2 の通知センター履歴 + 未読バッジ + Issue Monitor カード内 inline toast とし、右上 floating side-toast surface は廃止する）
- FR-035: 通知履歴（通知センタードロワー）は通知が蓄積した場合にスクロール可能でなければならず、古い通知が視覚的に切り捨てられて読めなくなってはならない。件数 cap 超過は古いものから落とし dropped 数を保持する。Operator Design System token と共有 primitive を使用し、frontend contract test で scroll/overflow 挙動を固定する。（2026-07-13 改訂: 対象 surface は SPEC #3206 v2 の通知センタードロワー）

### L. テスト可能性

- FR-033: (テスト可能性): 本 SPEC の各 FR は、`autonomous_mode` ON/OFF × ラベル有無 × acceptance criteria 有無 × branch protection 有無、skip_permissions 強制有無、各ゲートの pass/fail/未確定、reviewed SHA 不一致、attempt counter の上限到達、transient retry、stuck（pipeline-in-flight vs truly stuck）、kill switch、agent-set bypass、snapshot 乖離、prefs 後方互換ロードをそれぞれ独立に検証できるよう、決定境界を MUST 観測可能（state 遷移 / inbox surface / verification result 値 / 監査記録 / 通知発行）にしなければならない。

### 2026-07-08 Correction: Forced Skip Permission Boundary

- FR-036: #3200 autonomous mode must inherit #3248/#3165 Forced Skip Permission for implementation and independent-review agents. It must not define skip permission as autonomous-only behavior.
- FR-037: #3200 must keep ownership of unattended verification/merge replacement only. Non-autonomous Execution receives forced skip permission but remains under normal user verification / PR / merge gates.
- FR-038: Any test or implementation task that expects non-autonomous Execution to stop at provider permission prompt is invalid and must be inverted to assert forced skip plus unchanged user/PR/merge gates.

### 2026-07-27 Addendum: daemon scan driver resilience（#3349）

- FR-039: — Shared scan deadline: 1 回の scan は 1 つの absolute deadline を共有し、scan から到達する process、GitHub CLI、git、GraphQL、HTTP、file-lock 待機をその同じ期限で制限しなければならない。期限は呼び出しごとにリセットしない。期限超過時は子 process tree を停止・回収し、scan error と timed-out stage を記録する。
- FR-040: — Responsive single-flight driver: scan は daemon の control/tick/shutdown event loop と独立して監視され、scan 中も control frame と shutdown を処理し続けなければならない。同時 scan は最大 1 件とし、scan 中の tick は 1 回の rescan request に集約する。
- FR-041: — Stale-result rejection: scan 開始後に control frame が canonical monitor state を変更した場合、その scan result は canonical state を上書きしてはならない。古い result を破棄して最新 state から再 scan し、Heartbeat、ReviewVerdict、enabled、max-active、launch/failed/window-close の各更新を保持する。
- FR-042: — Staleness visibility: enabled な monitor の最終 scan 時刻が poll interval の 3 倍以上更新されていない場合、status payload は既存の error surface を通じて stalled scan と最終 scan 時刻を operator に表示しなければならない。明示的な既存 error は優先し、時刻が欠落・不正・未来の場合は後方互換のため誤警報を出さない。
- FR-043: — Side-effect-free scan proposal: background scan は GitHub comment create/patch、claim 確定、auto-merge arm/disarm を直接実行してはならない。scan は observation に基づく local state proposal と typed effect intent だけを返し、driver の受理前に外部 mutation が発生しないことを保証する。
- FR-044: — Durable effect authority: effect intent は stable effect id、authority epoch、対象 Issue/PR/SHA、effect kind、`Prepared` / `Attempting` state と attempt number を持つ。driver は scan revision と current authority を検証した後、対応する canonical state と `Prepared` intent を同一 prefs transaction で永続化し、別 transaction で current `(effect id, epoch, attempt)` の `Prepared → Attempting` を commit できた場合だけ remote call を開始する。旧 prefs JSON は空 journal と epoch 0 へ後方互換 deserialize する。
- FR-045: — Revocation and compensation: 全 Issue Monitor control と effect authority に関わる直接 prefs mutation は checked increment で canonical authority epoch を進める。未開始の stale `Prepared` effect は実行しない。claim が `Attempting` または成否不明の時に monitor が disabled になった場合は新 epoch の durable release-claim intent を残し、auto-merge arm が `Attempting` または成否不明の時に autonomous mode が OFF になった場合は新 epoch の durable disarm intent を残す。単一 executor は古い mutation attempt の終了/cleanup を確認してから compensation を実行し、再度 ON になっても未完了 compensation を取り消さない。古い effect result は新しい control stateまたは補償 intent を消去してはならない。〔原典「FR-045 clarification — scan invalidation と effect revocation の分離」節を引用〕FR-045 の「全 Issue Monitor control」は、全 control が scan revision を進めて stale scan result を拒否することを意味する。remote effect authority epoch を進め、Prepared effect の取消や Attempting effect の compensation を作るのは、Enabled、AutonomousMode、launch profile、effect target/SHA など effect の authorizing predicate を変更する control/prefs mutation に限定する。Heartbeat、ReviewVerdict、Launched/Failed ACK、max-active、priority reorder、window lifecycle は current scan を invalidate するが、単独では有効な claim/arm grant を revoke または compensate してはならない。
- FR-046: — Bounded effect execution and recovery: effect executor は同時に 1 件だけを共有 absolute deadline 下で実行する。claim は永続化済み claim id を再利用して既存 winner reconciliation を行い、auto-merge arm は reviewed SHA と current HEAD の一致を再確認し、release/disarm は安全側へ反復可能とする。mutation outcome は未送信、成功確認、remote outcome unknown、authority mismatch を区別する。timeout、応答喪失、daemon restart 後は journal から再 reconcile し、成功確認済み effect だけを canonical state へ反映して journal から除去する。
- FR-047: — Bounded control-plane persistence and shutdown: control/persist の file-lock 待機も有限 deadline を持ち、scan/effect watchdog の期限超過は control/tick/status publish を停止させてはならない。canonical control state は commit receipt 後に publish し、commit failure 時は volatile execution authority を即時 revokeして error を表示するが、未永続 control を成功扱いにしない。開始済み blocking task は abort 可能と仮定せず、shutdown は authority を revoke し、外部 process cleanup と durable compensation/retry state の確定を bounded に待ってから worker を終了する。
- FR-048: — Distributed claim identity and owner binding: 新しい claim/effect id は machine-local epoch や秒精度 timestamp だけから生成せず、proposal 作成時の UUID を durable journal に保存して restart/retry で再利用しなければならない。claim readback は claim id に加えて owner と Issue identity を照合し、同じ claim id を異なる owner が提示した場合は取得成功にしてはならない。同一 logical id の重複 comment は canonical winner を 1 件に収束させ、release は全 active duplicate を terminal state にしなければならない。

### 2026-07-27 Review correction: Phase 7B（#3349）

- FR-049: — Effect-authority split: daemon は全 control を線形化する scan revision と、remote mutation grant を表す durable effect authority を別々に所有しなければならない。effect-authorizing predicate が変わらない control は in-flight effect を維持し、predicate を変える control だけが checked epoch advance、Prepared cancellation、Attempting compensation を行う。
- FR-050: — Volatile deny before revocation commit: disable/OFF 等の revocation control は受信時点で daemon の volatile remote-effect permit を deny し、prefs commit receipt を得るまで新しい fence/executor start を禁止しなければならない。prefs lock/deadline failure時も deny を解除せず、control retry と operator-visible error を保持する。durable commit 後は current epoch と compensation journal が正本となり、未永続 control を成功表示してはならない。
- FR-051: — Deadline-integral scan result: scan-reachable process、HTTP、GitHub readback、merged-PR probe、branch protection probe は deadline expiry を bool/None/Unreadable の通常結果へ潰してはならない。stage 付き typed error を driver へ伝播し、各外部 stage 後と proposal 返却直前に同じ absolute deadline を検査する。期限超過した scan の partial state/effect intent は受理せず、watchdog と scan completion が同時 ready でも timeout error を優先して次 tick へ継続する。
- FR-052: — Durable launch delivery outbox: confirmed claim と Launching state の transaction は stable delivery id 付き launch request を prefs outbox に同時保存しなければならない。daemon/Windows driver は Launched または LaunchFailed ACK まで request を保持・再送し、GUI は delivery id で重複 materialization を拒否する。crash、restart、GUI disconnect、fanout 0 件は TTL 待ちの無音停止にせず、同じ logical launch を再配信する。
- FR-053: — Cross-platform single-writer parity: non-Unix compatibility driver は latest disk authority を lock 内で rebase した後に proposal を生成し、Prepared commit、Attempting fence、remote call、exact result commit の順序を守らなければならない。GUI の launch ACK/failure/window-close fallback は daemon publish 成功時に直接 prefs を二重更新せず、publish failure時だけ latest disk へ rebaseし、必要な scan revision/effect authority transitionを含む atomic fallbackを実行する。

### 2026-07-28 Addendum: project-owned window lifecycle accounting（#3354）

- FR-054: — Project-owned lifecycle routing: launch success、window close、project-tab close、agent failure、heartbeat の Issue Monitor control publish と local fallback は、event 発生時の active project ではなく対象 window が所属する project tab の project root を正本として使用しなければならない。非 active tab の lifecycle event は所属 project の prefs / daemon にだけ反映し、他 project の prefs を変更してはならない。window removal より前に ownership context を確定し、daemon unavailable 時の local fallback も同じ context を維持しなければならない。
- FR-055: — Qualified window identity isolation: stored と incoming の window id が双方とも qualified form の場合、tab prefix と raw window id の双方が一致したときだけ同一 window と判定しなければならない。異なる tab prefix の同名 raw id は一致してはならない。片方が legacy raw id の場合に限り、後方互換の raw-id 照合を維持する。
- FR-056: — Fail-safe in-flight self-healing: 完全な live Issue snapshot を取得した scan は、対象 repository の snapshot に存在しない Issue の launching / launched tracking を active slot と関連 state から除去しなければならない。GUI が project tab identity を保持する load / scan では、異なる qualified tab prefix を持つ launched tracking も除去しなければならない。cache fallback、Issue fetch error、不完全な snapshot では absence を根拠に prune してはならず、legacy raw window id は prefix 不明として保持する。cross-process rebase / union merge 後にも同じ validation を再適用し、削除した foreign tracking を stale disk snapshot から復活させてはならない。

### 2026-08-12 Addendum: completion probe と authority commit の分離（#3528）

- FR-057: — Candidate-bounded completion probing: claim-driving merged-PR completion probe は、launch profile/readiness と current capacity を先に評価し、completion-probe frontier の Issue だけを priority 順に実行しなければならない。profile 不在、monitor disabled、または空き slot 0 では probe を実行してはならない。probe 数は open Issue 総数ではなく、claim 判断に必要な candidate 数へ比例しなければならない。
- FR-058: — Identity-bound observation and rebase: completion probe の positive/negative outcome は Issue identity に明示的に束縛しなければならない。authority commit は latest disk state へ rebase した後、同一 Issue の明示 outcome があり、かつ current candidate predicate を満たす Issue にだけ proposal を作る。未 probe、reorder、新規空き slot、別 Issue の outcome は `not completed` と見なさず次 tick へ defer する。
- FR-059: — Deadline-integral completion probe policy: merged-PR probe またはその直後の deadline check が observation deadline を超えた場合、stage 付き typed failure を返し、bool/None/通常の `not completed` へ変換してはならない。期限超過 scan の partial claim/effect intent は全件破棄する。deadline が有効なまま発生した通常の probe error に限り、#3165 の既存 fail-open behavior を identity-bound negative outcome として継続してよい。
- FR-060: — Independent bounded authority commit: observation budget と authority commit budget は別々の absolute deadline とする。observation timeout 後も、claim/effect intent を含まない safe read model と typed error は fresh commit budget 下で latest disk rebase、authority lease、atomic persist を行える。commit timeout は observation success と偽装せず、別の typed persist failure として可視化する。
- FR-061: — Cross-platform two-phase parity: GUI scheduled fallback と non-Unix compatibility driver は、同じ candidate frontier、identity-bound outcome、deadline classification、latest-state rebase、fresh commit budget の contract を共有しなければならない。platform-specific path が全件 probe、期限切れ bool fallback、未 probe claim を再導入してはならない。

### 2026-08-13 Addendum: authoritative confirmation for Issue Monitor toggles（#3561）

- FR-062: Current-state semantics: Autonomous control は現在状態であることが文言から明確な英語ラベルを表示し、toggle button の `aria-pressed` を canonical status の真偽値に一致させる。Start / Stop control も `aria-pressed` で現在の enabled state を公開する。
- FR-063: Server-authoritative rendering: Issue Monitor status snapshot を唯一の確定状態とする。click handler は確定状態を反転せず、要求対象を pending としてのみ保持する。
- FR-064: Pending and duplicate suppression: control frame が transport へ書き込まれた後は、次の canonical status snapshot が届くまで対象 control を pending / disabled として表示し、同一状態に対する重複操作を抑止する。pending 表示は現在の確定状態を上書きしない。
- FR-065: Fail-closed transport behavior: WebSocket が未接続、close race、または同期送信例外の場合、safety-critical toggle frame を reconnect queue に残さない。確定表示を変更せず、送信できなかったことを既存 error surface に表示する。
- FR-066: Canonical settlement: backend が成功後の新状態または拒否後の旧状態を status snapshot として返した時点で pending を解消し、その snapshot をそのまま描画する。後続の外部 status 更新も常にローカル要求より優先する。

### Phase 11 addendum: deterministic daemon readiness and scan ownership（#3558）

- FR-067: Scan-overlap fixtures must publish per-invocation owner identity with process-incarnation evidence, reclaim only dead owners, preserve live-owner detection, and reap blocking child processes on every assertion path.
- FR-068: Daemon status requests received during Issue Monitor startup must wait on the worker state transition, and the initial projection must become visible before Ready.
- FR-069: Daemon concurrency tests must use causal state or contention barriers, restore process-global environment and release shared locks before contract assertions, and retain bounded watchdogs only as hang protection.

### Phase 12 addendum: Issue-generation-bound completion evidence（#3556／#3832）

- FR-070: — Work delivery / Issue completion separation: linked PR、active work branch、autonomous delivery の全 merge 経路は同じ completion policy を通る。merge は active slot を先に解放し、Issue-wide completion authority が無い場合は `Merged` 終端を作らず queue へ戻す。〔原典「2026-08-07 Current Baseline（normative）」節から引用〕current backlog は FR-029 global resource cap に加え、Phase 12 / Issue #3832 の FR-070〜FR-075（work delivery と completion の分離、ordinary Issue の Closed-only terminal authority、recoverable completion controls）である。前者は全 live process を project/accounting boundary で数え、Issue slot cap と混同しない。後者は queue/claim の再設計ではなく completion policy の owner として #3200 が保持する。
- FR-071: — SPEC task-completion gate: `gwt-spec` は structured cache generation が Live Issue generation と一致し、tasks section に一件以上の checkbox があり、未完了 checkbox がゼロの場合だけ Issue completion を許可する。missing、stale、unparseable、unchecked は fail-closed に実行可能側へ倒す。
- FR-072: — Generation-bound durable completion: prefs は issue number、単調 generation、completed/reopened state、Issue revision、evidence source を保持する。higher generation が勝ち、同世代競合は reopened が勝つ。旧 `merged_issues` は互換 projection とし、bare marker を completion の唯一の SOT にしない。
- FR-073: — GitHub-state completion authority: ordinary Issue は complete Live snapshot の GitHub state が `Closed` の場合だけ terminal completion を許可する。`willCloseTarget`、closing intent、`MERGED`、`merged_at >= issue.updated_at` は work delivery evidence に限り、Issue が `Open` の間は current revision に関係なく terminal evidence にしない。`gwt-spec` は FR-071 の task-completion gateを Issue-wide evidence とする。
- FR-074: — Live-only recovery migration: ordinary `Open`、legacy marker、revision mismatch、未完了 tasks の invalidation は complete Live snapshot だけが実行できる。reopen tombstone と migration version を永続化し、cache fallback、capped Live、remote failure、stale writer が削除を復活させない。
- FR-075: — Agent-observable recovery controls: `issue.monitor.status` は GitHub state、Issue revision、task readiness、recoverable merged flag と理由を返す。`issue.monitor.requeue` は recoverable `Merged` を受理し、`issue.monitor.launch_now` は retry/completion hold のいずれかを解除した場合 `hold_cleared: true` を返す。relaunch context は残 acceptance criteria の先行評価を要求し、全達成時だけ close→terminal、未達時は実装継続とする。

### 2026-08-31 Addendum: merge reconciliation と GraphQL quota floor（#3818）

- FR-076: — Candidate-bounded merge reconciliation: merge reconciliation は全 merged PR を取得してはならない。active branch と非終端 launch plan branch から candidate を構成し、branch を限定した照会を 1 scan の固定上限内で実行する。active branch を優先し、untracked candidate は永続 cursor で公平に巡回する。
- FR-077: — Proactive GraphQL quota floor: reconciliation 開始前に無料の rate-limit snapshot を読み、GraphQL remaining が規定 floor 未満なら reconciliation のみを skip する。skip は GraphQL 全体を block せず、reset 後の次 scan で自動再試行する。
- FR-078: — Reconciliation failure isolation: quota floor / rate-limit による reconciliation failure は operator-visible な degraded diagnostic として保存するが、scan transaction、completion probe、claim / launch proposal を中止してはならない。deadline・authority・非 quota の整合性 failure は既存の fail-closed contract を維持する。
- FR-079: — Quantified API budget: default cadence における reconciliation の 1 時間最大 GraphQL 照会数を 2500 未満に固定し、全履歴 `--limit 999` と固定上限を超える candidate probe を回帰テストで禁止する。

### Issue 接頭辞付き FR 系列（原典の ID をそのまま保持）

- FR-3620-01（#3620 実測マシン予算）: Apple Silicon の hw.perflevel0.logicalcpu を優先し、利用不能なら hw.ncpu / logical CPU。GUI root process の複数サンプル raw CPU を core equivalent に換算して控除する。agent child は GUI overhead に含めない。
- FR-3620-02: CPU 候補は P-core − GUI core equivalent の切り捨て。RAM/disk の空き容量は追加可能数なので、live pane 総数を加えて物理総数へ正規化する。候補はそれぞれ live + floor(available RAM / agent RAM cost)、live + floor(free disk / measured target cost)。RAM cost は 0.5 GiB を下限とし実測 RSS を利用する。disk cost は完了した正の実測 target サイズであり固定値 fallback はない。3候補の最小値と同値の全制約を表示する。
- FR-3620-03: machine budget から他 PJ live total、自 PJ PM（不在時も常駐 PM 用に1枠予約）、Monitor 会計外の自 PJ pane を引き worker limit を求める。PM予約は重複控除しない。PM/worker/unknown を含む消費を共有 runtime の単一 snapshot に保持し、prefs には mode/override のみ保存する。
- FR-3620-04: runtime sidecar の対象のみ列挙し、登録 directory 全走査を行わない。PID再利用、重複、不確実性を保守的に処理する。CPU sampler は UI client 有無に依存しない。target は少数の current/live worktree を時間・entry budget と TTL 付きで計測し、途中値を採用しない。
- FR-3620-05: 新規 prefs は Auto。mode の無い旧 positive prefs は明示設定だった可能性を守る legacy Manual として保持する。正値操作のみ Manual 化し、別設定保存では mode を変えない。必要測定の warming/missing/stale/error は Auto cap 0＋診断。manual positive は recovery 操作として許可する。cap低下で既存 process/binding を削除しない。
- FR-3620-06: GUI と issue.monitor.status は同型 agent_capacity を返す。max_active_agents は effective cap、max_active_agents_override は整数または null。既存 set_issue_monitor_max_active_agents の整数は Manual、null は Auto。警告は英語、Operator tokens と既存 native details を使う。
- FR-3620-18（#3620 machine-wide Max active policy）: One machine-scoped policy stores Auto/Manual and the positive Manual worker limit. All projects in the same application HOME read it by their next scan/capacity tick and before new admission. Project prefs no longer own these fields after migration. Explicit GUI/JSON changes preserve the supplied timestamp/source; automatic scans never manufacture or overwrite explicit changes.
- FR-3620-19: Manual N is the shared maximum of implementation/review workers, excluding PM as in existing max_active accounting. Deduct other projects' live workers and own untracked workers to derive the current project's effective cap; preserve running panes when lowering the cap. Serialize the final shared-cap admission boundary so concurrent projects cannot both consume the same remaining slot. Reuse existing live identity and launch materialization; do not add fair scheduling or terminate other projects.
- FR-3620-20: Settings states that Max active is shared across all projects and shows the current project allocation and other-project consumption. GUI/CLI status identifies mode scope as machine, while the Manual input shows the shared requested value and effective max_active shows the project's allocation.
- FR-3620-21: On first initialization only, examine existing project issue-monitor settings: any Auto selects Auto; otherwise select the newest Manual change, falling back to prefs mtime for legacy provenance, with deterministic path ordering for ties. Once the machine policy exists, legacy project values are never used as policy inputs. Missing settings select Auto. Migration is lock-protected and atomic; errors remain visible instead of resetting an established policy.
- FR-3620-22: Acceptance regressions cover two-project mode propagation, shared Manual allocation/admission, Auto-first/newest-Manual migration and no stale-project reversion. Real headed Chromium in dark/light verifies shared-scope wording, allocation, save/reload and zero console/page errors. User Verification Result: n/a (autonomous).
- FR-3809-ACTIVITY（#3809 pane activity consistency）: Accepted pane snapshots may monotonically advance the existing activity clock from the exact bound, active, live implementation pane's last output. Replayed/older output must not rewind the clock. A foreign Issue, review pane, stopped pane, future/invalid timestamp, or output predating launch confirmation must not refresh that launch. Do not synthesize activity from scan time.
- FR-4783-R5（#4783 reused pane identity）: A live window id alone cannot authorize re-adoption. Reconcile must prove the live pane's Session identity, worktree and linked Issue agree with the owner being recovered. Missing, unreadable or mismatched identity refuses adoption; never attach a stale owner to a new pane or revoke its legitimate successor. Existing valid same-owner recovery remains available.
- FR-4783-R6: A per-row launch-binding refusal is a local failure. The driver must continue unrelated candidates and later scans; repeated rejected ACKs must not indefinitely invalidate scan progress. Preserve claim, effect-authority and launch-identity fences.
- FR-5227-01（#5227 Restarted Session inventory）: exclude childless historical rows when the OS observation contains neither their live named child/group nor a matching or unidentifiable direct child. Never infer child absence from missing environment/cwd/start information.
- FR-5227-02: explain disk-slot unavailability with the specific pending, missing/empty build-output, or I/O cause and an actionable wait/build/path-access/Manual-limit recovery. Do not alter the capacity formula or use guessed target sizes.
- FR-5227-03: aggregate identical diagnostic reasons with occurrence counts and bound the published capacity reason to 512 Unicode characters. Preserve actionable resource diagnostics before inventory details when space is limited.
- FR-5284-01（#5284 Readable capacity diagnostics）: show a concise one-to-two-line default capacity summary stating the condition and user action (or no action needed). Keep diagnostic keys and absolute paths inside the existing native collapsed Details. Deduplicate repeated diagnostic reasons across the capacity reason and constraints.
- FR-5284-02: when a positive Manual override remains the effective launch cap, present measurement/recommendation diagnostics as information. Preserve the cap, Auto recovery and resource arithmetic. Put detailed verification-risk guidance in Details instead of extending the summary. This refines the earlier #3620 warning presentation without changing admission.
- FR-5284-03: intentional PM/human stop-only reasons retain NeedsHuman/stop history but do not project into the current Monitor ERROR badge or create error-level stop notifications. Use the existing durable stop-only convention; preserve simultaneous genuine failures, control errors, preferences-reset errors and fleet outages.
- FR-5399-1（#5399 capacity continuity）: On incomplete or stale measurement, Auto retains the last accepted effective limit. Before any accepted measurement, use the saved max_active_agents value (new settings default to one). Persist that continuity value through the existing max_active_agents field while max_active_agents_mode remains auto; it is not a Manual override. A real measured zero remains zero until a subsequent valid measurement changes it.
- FR-5399-2: Missing and in-progress target scans must not turn an otherwise usable Auto limit into zero. Preserve measurement_complete=false and all observation diagnostics; do not fabricate a complete measurement or resource budget.
- FR-5399-3: A measured effective-limit reduction exposes its limiting resource and reservation/accounting reason in status and the error ledger, with project identity and old/new limits. Do not emit repeated errors for an unchanged limit.
- FR-5616-01（#5616 Wait admission）: wait admission uses the same active Issue accounting as status: durable reservations plus observed Monitor implementation runtimes/panes. Persist the accepted declaration and its control receipt atomically, and project its reason, resume condition and deadline in status after reload. An Issue with neither a reservation nor observed presence remains rejected without a successful receipt.
- FR-5616-02: align the offline CLI preflight with that accounting. Accepting a wait never creates or replaces a launch binding, claim, generation or execution authority; existing capacity accounting, three-hour maximum, clear/invalidate semantics and single daemon writer remain unchanged.
- FR-5691-1（#5691 Candidate profile autosave）: Candidate fields save through the existing project-scoped profiles setter once per committed change (select/checkbox change; text change/blur). Remove Save profiles. Typing alone does not persist incomplete values. A committed edit survives immediately closing Settings.
- FR-5691-2: Only the latest correlated successful save reconciles the editor. Preserve focus, selection and edits made after dispatch; reconcile untouched fields with the authoritative profile response. A rejected save retains the draft and shows its reason next to the edited field without changing persisted values.
- FR-7362-01（#7362 設計のみの実行完了）: 自律起動の現在の実行は、現 Session・実行世代の正規の fresh な `ledger_only` 検証と、統合ベースに対する製品ソース差分ゼロの Git 証明がそろえば、PR を明示しない完了操作で現在の世代を終端化できる。既存の権限・未精算 obligation・検証証跡再確認を適用する。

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

### Issue #4227 — Deterministic daemon test transactions

- AC-4227: Record the mechanism classification, cross-module inventory, Linux delayed-I/O before/after results and repeated daemon runs in Issue #4227; retain real timeout rejection coverage and do not extend deadlines.

### Issue #5284 AC-6/7 notification consolidation (2026-10-12, normative)

- AC-6: Capacity and current Monitor errors reach the bell center, use one keyed item per source, update that item, and badges reach the exact item with keyboard or pointer. AC-7: Remove Issue-owned inline warning/error detail blocks; inventory other windows and publish the remaining locations on #5284 without migrating them in this slice. Current load/render failure placeholders become one-line linked status badges so failure is still distinguishable from an empty list.

### Issue #4783: reused pane identity and scan continuity (2026-10-15)

- AC-4783-R5: A regression uses old owner 5023 and new owner 4783 on reused agent-87 and refuses stale adoption; positive same-Session/worktree/Issue recovery still succeeds. Missing or unreadable identity does not grant adoption.
- AC-4783-R6: A binding refusal is visible but a later candidate and next scan continue; the failure does not stall last_scan_at indefinitely.

### Issue #5616 — Wait admission matches active launch accounting (2026-10-17)

- AC-5616-1: Issue #5616 AC-1..3 are verified and the corrective source is delivered to develop.

### Issue #5842 — Completion PR selection by verified HEAD

- AC-5842-1: Completion selects the merged PR matching the verified HEAD instead of a later unrelated open PR on the same repository branch.
- AC-5842-2: Prefer an exact verified HEAD match, otherwise accept only a unique candidate preserving that HEAD under the existing proof. Ambiguity is diagnosed with candidate numbers and an explicit `build.complete` PR selector; an explicit selector retains branch, HEAD, readiness and TOCTOU validation.
- AC-5842-3: Regression tests cover a merged owner PR plus later open PR, ambiguity and explicit selection, and rejection of an unrelated explicit target. Existing eligible Ready/Draft/merged/manual and integrity contracts stay valid.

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
- v3 r1（2026-12-08、#8149）：機能要件 107 件（FR-001〜FR-079 の 79 件と Issue 接頭辞付き系列の 28 件）の文面を、原典（Issue #3200 のコメント 7510797668／7510798195／7510798681／7510799079、2026-12-08 08:22Z 再投稿）の定義行の全文に差し替えた。v2 の文面は、番号は原典と同じだが要約で、条件・数値・識別子が欠けていた。原典の別の節による具体化・明確化は節名つきの引用として行末に置き（FR-019／FR-029／FR-045／FR-070）、原典の 4 分割コメントに無い FR-001〜FR-003 の改訂注記は文面を変えずに行末へ残した。受け入れ基準と FR-080〜FR-099（#7007 由来）は変更していない。転記注記の出典を現行の再投稿コメントに改めた。
- v3 r2（2026-12-08、#8149）：原典（Issue #3200 の spec コメント 7510798681）の現行版に ID つきの定義行があり本ファイルに無かった受け入れ基準 8 行（AC-4227、AC-4783-R5・AC-4783-R6、AC-5616-1、AC-5842-1〜3、Issue #5284 の AC-6／AC-7 を定義する 1 行）を、原典の ID と文面のまま追加した。既存の行は変更なし。
