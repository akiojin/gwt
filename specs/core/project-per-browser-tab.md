---
id: project-per-browser-tab
title: Project-per-Browser-Tab — per-project URL・per-client 状態・ハブ・トレイ Projects submenu・ポート安定化
area: core
version: 28
revision: 1
status: current
depends_on:
  - project-tab-management
  - tray-only-browser-front-door
  - frontend-protocol
issues:
  - 3287
  - 8126
supersedes_issues:
  - 3287
---

# Project-per-Browser-Tab — per-project URL・per-client 状態・ハブ・トレイ Projects submenu・ポート安定化

> 転記注記: 本ファイルは Issue #3287 の 2026-11-05 再投稿コメント（comment 6668003752 / 6668004205、2 分割）に格納された spec artifact を正本として転記したものである。contracts artifact（comment 5014630467 project-client-binding、5014630624 server-addressing-and-open、5014630817 project-notification-delivery、6595738663 project-window-policy）と data-model artifact（comment 5014630015）の要約は設計節に置いた。plan / research / quickstart / tasks の各 artifact は転記対象外である。原典の FR / SC / AC 番号は保持し、受け入れシナリオ 1〜24 と SC-001〜SC-019、AC-C1〜C3、AC-PW-001〜014 を AC-001〜AC-060 へ通しで対応付けた（対応表は specs/MIGRATION.md）。原典のチェック欄は持ち越していない。PW1 改訂（2026-11-03）で置き換えられた旧 FR-011〜FR-015 と旧 SC-012、旧 view 切離定義は原典が lossless JSON 保存（PW1 revision 履歴）として保持しており、本転記では改訂後の現行文を正とし、旧文は原典コメントを正本として参照する。Issue は open（reopened）のままである。
>
> 状態注記: 原典は 3 つの基準節を持つ。2026-08-07 Historical Baseline（当時の基準）では delivered scope は stable port only（T-010..016）で Project-per-Browser-Tab migration 本体は未開始とされた。2026-10-19 の配信実績照合（normative）では、Project identity / legacy session migration / workspace restore は Issue #4535・PR #4600 で配信済み、scoped transport / runtime ownership / URL・Hub・CLI / explicit close / metadata・tray は PR #4614・#4617・#4641・#4654・#4657・#4664・#4672・#4673 で段階配信済み、トレイ入口改訂は PR #5536、server-owned notification coordinator は PR #5604、Clone auto-open T-610〜T-614 / AC-C1〜C3 は PR #5715 で配信済みとされる。ただし signed macOS / installed Windows の native 通知 positive display・zero-tab click、各対象 OS の native tray 実操作は引き続き未検証で、T-504 / T-604 / T-904 と SC-015 / SC-016 をブラウザや mock の成功だけで完了にしない。自動実行の User Verification Result は `n/a (autonomous)` で native host evidence の代替ではない。PW1 slice は Issue #6682（PR #6781、merge adf04416c715a8ab616db204d84e97a10d4b1980、2026-11-05）が配信したが、親 #3287 は OPEN / non-CLEAR のままで、旧 FAIL・native 未達（61 findings / legacy critical 45 等）を保持する。

## 目的と対象範囲

現状の gwt は tray 常駐 Rust バイナリが embedded axum server を起動し、単一ブラウザページ内で複数プロジェクトを「Project Tabs」として切り替えるモデルである。全ブラウザタブが root `/` を開いて同一状態をミラーし、URL ルーティングは実質存在しない（`#about` の一発ディープリンクのみ）。「今どのプロジェクトを見ているか」は `active_tab_id` というサーバーグローバル単一値で管理され、タブ切替は `workspace_state_broadcast()` が全 WebSocket クライアントへ一斉配信する。結果として、複数ブラウザタブを開いても全タブが同一プロジェクトをミラーし、あるクライアントでのプロジェクト切替が他の全クライアントに波及する。マルチモニターで別プロジェクトを並べる、ブックマークで直接開く、ブラウザのタブ復元で戻す、といったブラウザネイティブの操作が全く機能しない。さらに embedded server は起動ごとにランダムな ephemeral port で bind するため、ブックマーク・ブラウザのタブ復元・固定 URL が再起動のたびに全て無効になる。tray menu は起動時 1 回だけ静的 4 項目で構築され、プロジェクト単位の導線や状態集約を持たない。

本 SPEC はこの構造を「1 ブラウザタブ = 1 プロジェクト」へ完全移行する。各プロジェクトを固有の per-project URL（`/p/<repo-hash>`）で開き、active project を WebSocket 接続（既存 `client_id`, UUID）単位の per-client 状態へ移し、プロジェクト状態の配信を該当プロジェクトを見ているクライアント集合へスコープする（プロジェクト単位 broadcast）。root `/` はプロジェクトを選ぶハブ（ピッカー）とし、ページ内の切替系 UI は撤去する。撤去で失われる一覧性・通知性は「document.title/favicon」「OS 通知拡張」「トレイ状態集約」の 3 本柱で担保し、システムトレイの `Projects ▸` submenu からもプロジェクトを直接開けるようにする。あわせてポートを安定化し、固定 URL を再起動をまたいで有効にする。Project 画面の close/継続は 2026-11-03 PW1 へ改訂する。既 GWT Close で Continue/Stop を選び、raw tab detach は同意未確認として Work を保全する。

本 SPEC は SPEC-2013（プロジェクトタブ管理）の in-page 切替系 UI を supersede し、SPEC-2920（Tray-only Browser Front Door）のトレイメニューを `Projects ▸` submenu の追加で拡張し、SPEC-2012（フロントエンドプロトコル）の broadcast 契約を per-client/per-project スコープへ変更する。

Historical Baseline（2026-08-07）の前提（原典）: Project identity は Issue #3466 の project-store identity 統一が prerequisite。project open/switch は SPEC #3170 Current Tasks T-958..964 の bounded async prepare→generation-checked commit API だけを使用し、同期 fallback を作らない。実装順は #3466 → #3170 async API → ProjectKey / ClientScope / scoped dispatch → `/p/<repo-hash>` / Hub → lifecycle/tray/attention の順である。前提未達の broad #3287 launch は not-ready。notification / unread aggregate は provider の `Agent finished` や DONE/MISSION から Work completion を推測しない。SPEC #3340 / Issue #3478 / SPEC #3200 の typed `Stopped` / `Interrupted` / `NeedsHuman` / `Error` を入力にし、history UI は SPEC #3206 に委譲する。active-project window rail は Issue #3355、Issue navigation は #3461 が owner。#3287 は ProjectKey / ClientScope / URL / Hub / scoped transport / native cross-tab attention を所有する。

## 対象外

- root ハブのダッシュボード化（全プロジェクトの Agent 状態を root で集約表示すること）。v1 ではハブはピッカーに限定する。
- Agent プロセスの自動再起動（復元は workspace 状態のみ、現行踏襲）。
- ブラウザ自動オープン（手動起動・autostart いずれでも auto-open しない。SPEC-2920 FR-012 維持）。
- ブラウザタブ close 時の running Agent 警告を `beforeunload` 汎用ダイアログで表示すること（確認は明示 Close Project 操作側のみ）。
- per-project URL に `repo-hash` 以外の識別スキーム（ファイルパス埋め込み・人間可読 slug・カスタムエイリアス・ユーザー設定パス形式）を採用すること。v1 は `/p/<repo-hash>` 固定とする。
- トレイメニューを `Projects ▸` の 1 階層追加を超えて再設計すること、または 2 階層以上のネスト・Projects 以外の新規トレイ機能を追加すること（SPEC-2920 ミニマル原則）。
- ポート占有フォールバック時の旧 port ブックマーク/タブ復元 URL の失効に対する user-facing 告知（v1 は警告ログのみとし、旧 URL の失効は許容する。tray/ハブでの port 変更告知は follow-up SPEC 扱い）。
- 複数 gwt インスタンス間でのポート共有・調停（1 インスタンス前提でのポート安定化のみ）。
- per-project URL の認証・アクセス制御・リモート公開・外部共有（embedded server のローカルバインド前提を変更しない）。
- ブラウザ間・デバイス間でのタブ集合同期（ブラウザ標準のタブ復元機能に委ねる）。
- Launch フロー open/switch のメインスレッドブロック解消そのものの実装（応答性改善は #3170 の担当。本 SPEC は cross-ref のみ）。

## 用語

- **プロジェクト (Project)**: 1 つの Git リポジトリに対応する作業対象。既存識別子 `repo-hash`（`~/.gwt/projects/<repo-hash>` と一貫）で一意に識別され、workspace 状態（`~/.gwt/projects/<repo-hash>/workspace.json`, SPEC-2020 owner）と 0 個以上の Agent を持つ。
- **repo-hash**: プロジェクトの安定した不透明識別子。ファイルパスを漏洩させず再起動をまたいで安定する。per-project URL のパスセグメントに用いる。
- **per-project URL**: 単一プロジェクトを開くための固有 URL。形式は `/p/<repo-hash>`。1 ブラウザタブ = 1 per-project URL = 1 プロジェクトビュー。
- **ハブ (Hub)**: root `/` が提供するプロジェクトピッカー。`Open Folder…` / `Clone from GitHub…` / `Recent projects` / open 中プロジェクト一覧を表示する。ダッシュボード（全プロジェクト集約表示）ではない。
- **client / client_id**: 1 本の WebSocket 接続。既存の `client_id`（UUID 文字列）で識別される。1 ブラウザタブは通常 1 client に対応する。
- **active project（per-client）**: ある client が今見ているプロジェクト。従来のサーバーグローバル `active_tab_id` を置き換えた接続単位の状態。
- **プロジェクト単位 broadcast (project-scoped broadcast)**: あるプロジェクトの状態更新を、そのプロジェクトを active project とする client 集合にのみ配信する配信スコープ。全クライアント broadcast でも単一 client reply でもない中間スコープ。
- **ミラー (Mirror)**: 同一 per-project URL を複数の client が開いたとき、同一プロジェクト状態が各 client に同時反映される表示。
- **view 切離 (view detach)**（PW1）: browser 画面との接続喪失という観測。Continue/Stop の同意ではない。残る実 view/保存 choice を照合し、必要なら SelectionPending で既 Work を保全する。
- **プロジェクトを閉じる (Close Project)**: プロジェクトの window runtime を停止する明示操作。ハブまたはプロジェクト内メニューから実行する。view 切離とは別概念。
- **open 中プロジェクト (open project)**: サーバー側で runtime がロード済みのプロジェクト集合。ブラウザタブが 0 個でも open 状態は維持される。
- **Recent projects**: 過去に開いたプロジェクト履歴（`session.json` の `recent_projects` 由来）。
- **トレイ Projects submenu**: システムトレイメニュー内の `Projects ▸` サブメニュー。open 中プロジェクト + Recent を running/error 数付きで動的表示する。
- **stable port（安定ポート）**: 初回確保後に `~/.gwt` 設定へ保存し、以後の再起動でも再利用する embedded server の bind port。占有時は別 port にフォールバックし保存を更新する。
- **Agent 集約状態 (aggregate status)**: 1 プロジェクトに属する Agent の RUN（Running）数・BLOCK 数・未読有無をまとめた指標。**BLOCK** は要対応状態（`Error` / 停止 / 待機など、ユーザーの注意を要するもの）の総称であり、**error** はその部分集合として Agent が明示的な失敗状態（`Error`）にあるもののみを指す。document.title / favicon は RUN 数・BLOCK 数・未読を反映し、トレイアイコンの error 状態遷移（FR-025）は狭義の error のみを対象とする。
- **session.json**: `~/.gwt/session.json`。`PersistedSessionState { tabs, active_tab_id, recent_projects }` を永続化する起動復元用ファイル。

## 振る舞い

Primary User Story（原典）: 複数プロジェクトで並行して Agent を走らせているオペレーターとして、各プロジェクトを別々のブラウザタブ（固有 URL）で開き、ブラウザのタブ・ブックマーク・タブ復元・マルチモニターをそのまま使ってプロジェクトを並べて監視したい。あるタブでプロジェクト A を操作しても別タブのプロジェクト B の表示は変わらず、明示 Continue なら画面を閉じた後も承認済仕事は継続し、未選択の切断では Work を失わず選択未確認を確認でき、gwt 再起動後も同じ URL へ戻れる。どのプロジェクトに作業（RUN）や要対応（BLOCK/未読/error）があるかは、各タブの title/favicon・OS 通知・システムトレイの `Projects ▸` submenu とトレイアイコンから一望できる。プロジェクトを開くのは、ブラウザのホームボタン（ハブ）からでも、システムトレイの `Projects ▸` からでも、`gwt open <path>` からでもできる。

2026-10-19 配信実績と起動復元契約の照合（normative、原典）: Issue #4535 末尾の PM 裁定は AC-5 の読みを「workspace 復元それ自体が Agent PTY を spawn しない」に確定した。「startup auto-resume queue の撤去」は不採用であり、follow-up 不要。FR-033 / SC-007 / NFR-007 / AS-23 / T-022・T-023 はこの境界で解釈する。資格・admission を検証する既存の Session auto-resume、更新回復、PM 復元は維持する。 coverage の判定は現行 AGENTS.md / CI の outer-shell 除外後 90%（gwt-core + gwt）/80%（他 domain crates）の2ゲートを用い、旧 quickstart/T-902 の workspace 一律90%記述で再判定しない。（本仕様の番号では SC-007 は AC-031、NFR-007 は NF-007、AS-23 は AC-023 に当たる。）

2026-10-15 改訂（normative、原典）: ユーザー指示（2026-10-15）により、FR-005 と FR-027 の旧記述はこの改訂が優先する。システムトレイメニューから `About GWT` を廃止する。各プロジェクトタブのヘッダーにある `⌂ Hub` リンクを撤去する。代わりに、トレイメニューへ `Open Project…` と `Clone from GitHub…` を追加する。どちらも、ハブの該当ページ（フォルダ選択 / GitHub clone モーダル）を既定ブラウザで直接開く。ハブ（root `/`）そのものは残す。トレイの `Open in browser`、`gwt open`（引数なし）、Recent / open 中プロジェクト一覧の入口として使い続ける。

2026-09-23 Addendum: Remaining project ownership（#4647、原典）: merged-branch cache、parsed Work cache、active Work view/payload caches、PM session と pending PM state、pending wizard materializations、scheduled-scan gates は ProjectRuntimeState に属する。A を reopen / close しても open 中の project B を mutate せずにそれらの状態を解放する。Host settings/autostart data は明示的に global-eligible であり、request replies は client-scoped のままである。Host updater ownerless toasts は documented dedicated-constructor exception として残る。source inventory は新しい direct All-target producers を検出しなければならない。Acceptance は #4647 AC-1〜AC-6 で、URL/Hub UI は #4538 が所有する。

2026-09-23 #4540 aggregate delivery boundary（原典）: PM ruling aaa52e98-5593-4e25-be36-f57afbdf1611 は #4540 を AC-1/2/5/6 へ狭める。RUN/BLOCK/error と metadata attention marker は hidden や Issue Preview windows を含み Shell を除く current agent-window state を投影する。Waiting、Stopped、Error は BLOCK に寄与し、provider Idle は Work completion を決して含意しない。restored baseline は unread attention を作らない。Typed Work notification semantics と native permission/delivery は #4665 のままで、この window projection から推測しない。Unread acknowledgement は exact current server-issued Project revision、bound Project scope、visible focused client を要求する。Project generations と globally increasing revisions が古い acknowledgements を fence し、acknowledgements は reconnects をまたいで queue されない。full sync は requesting client にのみ reply し、その後の aggregate changes はその Project に bound された全 clients へ届く。Hub metadata は固定のままで、Project favicon colors は Operator semantic tokens から導出する。

Issue #4665 notification input / permission boundary（PM 2026-09-23、原典）: 本 bounded slice は owner #4665 AC-1..6 と PM a1ab3263-7eca-4d6a-ae5d-3688f1426a44 に従う。Runtime Stopped/Error は既存の WindowProcessStatus stream を使い、Monitor NeedsHuman は window のない issues を含め既存 notice stream 内の explicit typed marker を使う。Idle は completion evidence を決して供給しない。Session Interrupted はここでは除外する（Resume Picker は historical snapshot であり live Session transition stream ではない）。この例外は Waiting や blocked strings から代替を捏造しない。既存の browser runtime notice は、attention が離れた状態で 5 分連続の Running が観測された後に qualify する。non-Running state、window removal、reconnect は observation を reset し、repeated Running frames は開始時点を保持する。本 slice は disconnects をまたぐ server-owned timing を主張しない。Monitor NeedsHuman には捏造された Running timer はなく、その既存 notice は immediate で、1 transition は 1 history entry を生む。Inbox snapshots は別の notification を作らない。Native permission querying は macOS authorization、Windows notification settings、Linux unsupported authorization を区別する。explicit grant のみが delivery を許可し、unknown/default/denied/query failure は許可しない。Linux GetCapabilities は server capability であって consent ではない。自動 permission request はしない。Query adapters は parent-wide zero-tab native delivery/click migration（T-500..504）とは別に配信され、後者は unclaimed のままである。Validation は policy/transport/browser tests と signed-bundle/native host checks を区別する。実施されていない macOS signed-bundle positive paths と Windows/Linux native interaction は unverified と label しなければならない。 Do not delete these boundaries because a debug executable cannot prove them.

2026-10-16 Notification delivery contract（T-500..504、原典）: PM scope-change ruling は server-owned/zero-tab delivery を本 launch に含める。既存 AppRuntime 内の 1 つの process-local coordinator が browser lifetime から独立に notification timing を所有する。Canonical composed Agent Running は同じ runtime incarnation 内で 300 秒継続して初めて Stopped/Error が qualify する。Raw PTY liveness、restored Stopped、Idle、Waiting は notification authority ではない。Explicit typed Monitor NeedsHuman は stable source transition id ごとに 1 回、immediately qualify する。Interrupted は権威ある Session transition stream が存在しないため prior ruling の下で除外のままである。その Project に bound された visible+focused browser が 1 件でもあれば OS delivery を抑止する。そうでなければ server receive sequence が最新の connected granted browser のみを選出する。browser clients が 0 件の場合は、同じ process の last-known browser grant と独立した current native OS grant の双方を要求する。後の non-granted report、explicit close、Project generation change は保持された native authority を revoke する。native query の後と send の直前に capability と live Project browsers の不在を再検証する。permission を自動 request せず、failure 時に別 channel へ retry しない。全ての qualifying intent は OS delivery とは独立に既存 unread revision を進める。exact-current-revision/current-Project/visible+focused ACK behavior を保持する。Notification text は constant/redacted で paths や terminal payloads を含まない。Browser click は既存 tab を focus し、native click は既存 browser launcher で stable /p/<ProjectKey> URL を開く。desktop intents から notification history を重複させない。Policy/adapter tests と real headed Chromium dark/light は別レイヤーを検証する。Signed macOS/installed Windows positive OS display/click は明示的に UNVERIFIED のままで、Linux unsupported authorization は native sends を抑止する。これらの制限は manual native acceptance の完了を主張せず、parent は OPEN のままである。

2026-10-16 Clone auto-open refinement（PM comment 6206000176、原典）: Clone 成功後、initiating Hub は既存の非同期 project-open prepare/commit path を使って canonical per-project URL を開く。他の Hub と Project clients は現在の view を保持する。Clone user action 中に新しい tab を reserve し、opener を clear し、client-addressed successful commit の後にのみ navigate する。browser が popup を拒否した場合は EC-012 fallback として明示的な path-free project link を保持する。Clone failure は reserved tab を閉じて理由を提示する。登録済みの matching repository（open または Recent、equivalent HTTPS/SSH origins を含む）は clone も自動 open もせず、既存 project への link を表示する。Uncached Recent identities は clone 前に worker 上で解決し、tao 上では決して解決しない。既存の target-directory refusal は intact のままである。本 slice は merged 済み notification PR #5604 に続く independently deliverable slice であり、Native host acceptance T-504 と無関係な legacy parent tasks は unclaimed のままである。

2026-11-03 PW1 revision（原典）: 採用原文は「新規起動はウィンドウを開いた時だけ。閉じた後の継続は選択し、実行状態を一覧に表示（推奨）」（source instruction d8fed88f-2e12-4e5b-ae84-8f78c81bab6f、comment 6595093630）。本節と改訂済 FR-011〜015 / AS 7〜9 / SC-012 が旧無条件継続に優先する。古い checked task/配信証跡は当時の実装の履歴で、新 PW1 受入の証拠ではない。現在の実行を本登録だけで停止しない。US-PW-01: 利用者として、実際に開いた project だけを新規実行し、保存 tab/backend context だけで cold project が動かないことと理由を確認したい。US-PW-02: 最後の Project 画面を GWT の Close 導線で閉じる際に Continue/Stop/Cancel を選び、対象 project と影響を理解したい。複数画面の一つを閉じただけで他画面/Work を止めたくない。US-PW-03: Continue した依頼済み仕事・必要な子 task/後継/障害復旧は再起動を越えて通常権限で継続し、Stop は安全な排出と Work/会話/履歴保持を伴うことを求める。US-PW-04: project 一覧と project 対象の設定で、実行中/待機/停止/選択未確認/状態未確認、起動・継続理由、観測時刻を知りたい。PW1 の Edge cases / Scope（原典）: stale client resurrection、同 view_id の重複、close preview 後の新 view、Stop 中の再 open、unknown runtime、persist 失敗、auth 失効、process 再起動の各正常/拒否対照を試験する。既存 security/ClientScope/Project generation・signed native 通知/T504/T604/T904/旧 FAIL は不変。PW1 登録時は未実装/未検証であり、旧 checked 証跡を新仕様の PASS にしない。

PW1 independent implementation delegation（Issue #6682、原典）: Design anchor は Issue #3287 PW1 のまま。Unique implementation/delivery owner は Issue #6682（IMPLEMENTATION-GAP plain child、第二の design SPEC はない）。child は承認済み PW1 AC-PW-001..014 を native AC-1..14 として固定し、finite test-first T-907..924 execution plan を複写する。Parent は OPEN/non-CLEAR のままで、old FAIL/native-host obligations/history は免除されず、registration/queue acceptance は implementation や delivery completion ではない。本 append は reference-only delegation で behavioral revision ではなく、先行する PW1 text/14AC/18tasks と contract は byte 不変のままである。Child T-924 は final HEAD/AC mapping/review/CI/merge/base receipts を parent spec/plan/tasks へ返し、無関係な parent obligations は閉じない。有限 handoff は #3431 ensure/restore、#5876 Continue lineage/finite owner、#4249 typed CLI/auth/catalog、#4777 RO project projection であり、巨大親の全 Done は要求しない。

## 機能要件

- **FR-001**: システムは各プロジェクトを per-project URL `/p/<repo-hash>` で配信しなければならない。`<repo-hash>` は `~/.gwt/projects/<repo-hash>` と一貫する既存識別子でなければならず、ファイルシステムパスを URL に露出してはならない。
- **FR-002**: システムは root `/` をハブ（`Open Folder…` / `Clone from GitHub…` / `Recent projects` / open 中プロジェクト一覧のピッカー）として配信しなければならない。（廃止済み：設計正本 #7007 項目 2・46 の決定「ホームはプロジェクトのランチャーではなく PM との会話の場所とし、プロジェクトのタブ行も一覧も置かない」により、この行のうち「ホームのランチャー／プロジェクト一覧」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-003**: システムは root ハブを全プロジェクトの Agent 状態集約ダッシュボードにしてはならない。v1 ではハブをピッカーに限定しなければならない。（廃止済み：設計正本 #7007 項目 2・46 の決定「ホームはプロジェクトのランチャーではなく PM との会話の場所とし、プロジェクトのタブ行も一覧も置かない」により、この行のうち「ホームのランチャー／プロジェクト一覧」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-004**: システムは `/p/<repo-hash>` アクセスに対しサーバーをクラッシュさせず決定的に応答しなければならない。repo-hash から該当プロジェクトを解決できる場合は（未 open であっても）サーバー側で open して表示し、解決できない場合はハブへ誘導するか明示的な「プロジェクトが見つからない」表示を返さなければならない。（2026-12-26 追記：知っているプロジェクトのフォルダーを開けなかった時は、理由と探した場所をそのページに出す。specs/gui/project-tab-management.md の FR-028）（2026-12-26 追記：「プロジェクトが見つからない」表示には、行き先を3つ、画面と同じ名前で出す：プロジェクトの一覧、プロジェクトを開く、ホーム。「Hub」という名前は画面に出さない。サーバーが返すページも、ほかのページと同じ左の案内と、スマホの下のタブを持つ）（2026-12-29 追記：プロジェクトを開いている間、ページは「Opening this project…」と出し、「This project is not open」とは言わない。最近の一覧と、ほかを開くボタンも出さない。gwt を起動した直後の大きいプロジェクトでは、答えが来るまで1分近くかかり、その間、閉じているように見えたためである。開けない時は、「プロジェクトが見つからない」のページで理由を出す）
- **FR-005**（2026-12-25 改訂）: システムは、プロジェクトのリンクを同じブラウザのタブで開くよう実装しなければならない。リンクは per-project URL を持つ普通のリンクとし、新しいタブで開くかは利用者がブラウザの操作で選ぶ。左の案内（gui-full-refresh FR-009）からプロジェクトを選ぶ時も、対象の URL へ移る。1 つのページは、いつも URL の示す 1 つのプロジェクトだけに結ばれる（FR-006〜FR-010）。
- **FR-006**: システムはサーバーグローバル単一値 `active_tab_id`（`app_runtime/mod.rs:476`）を廃止し、active project を WebSocket 接続（`client_id`）単位の per-client 状態として管理しなければならない。
- **FR-007**: システムはプロジェクト状態の配信を、そのプロジェクトを active project とする client 集合のみへスコープする「プロジェクト単位 broadcast」として実装しなければならない。無関係なプロジェクトを見る client へ配信してはならず、`workspace_state_broadcast()`（`mod.rs:2649`）の全クライアント一斉 broadcast をプロジェクト単位配信へ置換しなければならない。
- **FR-008**: client が per-project URL で接続し `frontend_ready` を送ったとき、システムは既存の reply-scoped 配信（`OutboundEvent::reply` / `DispatchTarget::Client`）を用いて、その client にのみ該当プロジェクトの full sync を配信しなければならない。
- **FR-009**: システムは同一 per-project URL を bind する複数 client に対し、同一プロジェクト状態を各 client へミラー配信しなければならない。
- **FR-010**: client の WebSocket が切断・再接続した場合、システムは per-client bind を URL（`/p/<repo-hash>`）から再確立し、切断中に発生したプロジェクト状態を再接続 client へ full sync しなければならない。 同じ Project で切断が続く場合は自動再試行の間隔を上限付きで延ばし、現在の接続で状態を同期してから復旧を表示する。
- **FR-011**（2026-11-03 PW1 改訂）: システムは保存 tab/backend context/WS 接続だけで cold project を開始しない。下記の裁定83を除き、実 Project view open receipt 又は有効 Continue lineage を必要とし、view detach の不明をユーザー同意に代用しない。PW1 の FR-PW-001/003/007 を適用する。2026-12-27 から、FR-PW-010 の続きも許す。
- **FR-012**（2026-11-03 PW1 改訂）: 最後の実 view を既 GWT Close 導線で閉じると Continue/Stop/Cancel を提示する。browser X に独自選択 dialog を必ず出せるとは約束せず、beforeunload/WS 断を同意にしない。選択未確認は既 Work を保全して一覧から正規選択へ回復する。
- **FR-013**（2026-11-03 PW1 改訂）: ハブ/プロジェクト内メニューの既 Close 導線を project-wide 又は view-close intent と明示し、残る view・対象 project・稼働 Work を表示する。最後の view では Continue/Stop を保存してから対応する。
- **FR-014**（2026-11-03 PW1 改訂）: 正規 Close の Cancel は設定/Work を変えず、Continue は同 project の承認済仕事を維持、Stop は graceful drain と実停止確認へ進む。preview 後の client 集合/世代変更は stale として再評価する。
- **FR-015**（2026-11-03 PW1 改訂）: 複数 client では単一 view close を project 停止と混同しない。明示 project-wide Stop は全対象へ Draining/結果を通知し、実停止後にだけ閉鎖状態へ遷移する。Continue では同じ Work を保ち choice/状態を再同期する。
- **FR-016**: システムはページ内の Project Tabs バー、`Projects ▾` ドロップダウン、およびプロジェクト切替ショートカット `Shift+Cmd+↑/↓` と `Shift+Cmd+P` を撤去し、SPEC-2013 の in-page 切替系 UI（US-6, US-9）を supersede しなければならない。（2026-12-25 注記：左の案内のプロジェクトの行は、URL を移るリンクであり、ここで撤去した「ページの中の切替」ではない。ショートカットとドロップダウンは戻さない。）
- **FR-017**: システムはプロジェクト内 window focus cycle ショートカット `Shift+Cmd+←/→` を維持しなければならず、FR-016 の撤去で回帰させてはならない。
- **FR-018**: システムは各プロジェクトタブの `document.title` に、そのタブが開いているプロジェクトの名称と Agent 集約状態（RUN/BLOCK 数・未読）を反映し、状態変化時に動的更新しなければならない。固定文字列 `gwt — Operator`（`web/index.html:6`）を維持してはならない。
- **FR-019**: システムは各プロジェクトタブに favicon を設定し、そのプロジェクトの Agent 集約状態（RUN/BLOCK・未読）を反映し、状態変化時に動的更新しなければならない（favicon は新設）。
- **FR-020**: システムは既存の Agent 完了 OS 通知（SPEC-2013 US-8: 5 分以上 Running かつ非表示/focus 外、`web/agent-completion-notifications.js`）を維持しなければならない。ただし通知の発火主体は、該当プロジェクトのブラウザタブの有無に依存せず発火できるものとしなければならない（page-scoped な発火依存を解消し、トレイ常駐プロセスまたは service worker 等のタブ非依存な発火経路を用いる。具体機構は plan で確定する）。
- **FR-021**: システムは Agent 完了 OS 通知のクリック時、該当プロジェクトのタブが存在すればそれを `window.focus` 相当で前面化し、存在しなければ該当プロジェクトの per-project URL を新規ブラウザタブで開かなければならない。
- **FR-022**: ブラウザの通知 permission が未許可（denied/default）の場合、システムは OS 通知送出を抑止し、title/favicon 反映・トレイ表示・その他機能を継続しなければならず、機能全体を停止してはならない。
- **FR-023**: システムはトレイメニューに `Projects ▸` submenu を追加し、open 中プロジェクトおよび Recent projects を running/error 数付きで動的表示しなければならない。
- **FR-024**: システムはトレイ `Projects ▸` の各項目クリック時、対応するプロジェクトの per-project URL を既定ブラウザで開かなければならない（`cli/tray/mod.rs open_browser_for_url` を利用）。
- **FR-025**: システムはいずれかの open 中プロジェクトに error があるときトレイアイコン自体を error 状態へ変化させ、error が解消されたとき通常アイコンへ戻さなければならない。
- **FR-026**: システムは open/close/状態変化に応じてトレイ Projects submenu を動的 rebuild しなければならず（muda `Submenu` の `append`/`remove`/`set_text` と `TrayIcon::set_menu`）、menu-id→project-path マップを rebuild と同時に更新して stale な id が古いプロジェクトを指さないようにしなければならない。
- **FR-027**（2026-10-15 改訂）: システムはトレイメニューを `Open in browser` / `Copy URL` / `Open Project…` / `Clone from GitHub…` / `Projects ▸` / `Quit` で構成しなければならない。`About GWT` 項目を置いてはならない。SPEC-2920 のミニマル原則（1 階層の submenu まで）は維持する。
- **FR-028**: システムは embedded server が初回確保した bind port を `~/.gwt` 設定に保存し、以後の起動で同じ port を再利用しなければならない（`main.rs:7181` の `port=0` ephemeral 依存を置換）。
- **FR-029**: システムは保存済み port が占有されている場合、別の空き port へフォールバックして bind し、保存を新しい port に更新し、フォールバックした旨の警告ログを出力しなければならない。
- **FR-030**: システムは CLI の `--port` 明示指定を保存済み port より優先しなければならず、`--port` 指定時に保存済み port を bind 決定へ用いてはならず、保存値を上書きしてはならない。`--port` は常に transient として扱い、保存値が未存在の初回起動時であっても保存値を seed してはならない。安定 port の保存は `--port` 非指定時の初回確保でのみ行わなければならない。
- **FR-031**: システムは `gwt open [path]` を提供しなければならない。`path` 指定時は該当プロジェクトの per-project URL を既定ブラウザで開き、そのプロジェクトが未 open ならサーバー側で open してから開かなければならない。
- **FR-032**: システムは `gwt open` を引数なしで実行した場合、従来どおり tray lock file（`TrayLockFile.url`）のハブ URL（root `/`）を既定ブラウザで開かなければならない。「前に見ていた画面」を選んである時は `/?view=last` を開く（settings-and-profiles FR-043）。
- **FR-033**: システムは gwt 起動時、前回 open していたプロジェクト群を `session.json` 踏襲でサーバー側に自動ロードしなければならない。workspace 復元処理自体は Agent PTY を spawn しない。Issue #4535 AC-5 の PM 裁定に従い、別の資格・admission 検証を行う既存 Session auto-resume、更新回復、PM 復元は維持する。
- **FR-034**: システムは手動起動・autostart のいずれでもブラウザを自動オープンしてはならない（SPEC-2920 FR-012 の原則を維持）。
- **FR-035**: システムは `session.json` を移行しなければならない。サーバーグローバル `active_tab_id`（`persistence.rs:184` `PersistedSessionState.active_tab_id`）を廃し、`tabs`（`PersistedSessionTabState`, `persistence.rs:176`）を open 中プロジェクト集合へ写像する後方互換の読み込みを提供し、旧形式の `session.json` からエラーなくロードできなければならない。
- **FR-036**: システムはハブ（root `/`）タブの `document.title` と favicon を、プロジェクトタブ（FR-018/FR-019）とは別に規定しなければならない。ハブタブは固定 title（例: `gwt — Hub`）と既定 favicon を用い、特定プロジェクトの Agent 集約状態を反映してはならない。
- **FR-037**: システムはトレイの `Open Project…` クリックで、ハブのフォルダ選択（Open Folder）画面を、`Clone from GitHub…` クリックで、ハブの GitHub clone 画面を、それぞれ既定ブラウザで直接開かなければならない（例: root `/` に開く画面を指定する query/hash を付けた URL）。ハブを経由して追加のクリックを要求してはならない。（2026-12-26 一部置き換え：どちらも、プロジェクトを足す 1 つの画面を開く。`Open Project…` はフォルダーを選んだ形で、選ぶ窓も開く。`Clone from GitHub…` は GitHub を選んだ形で開く。追加のクリックを要求しないことは変わらない。specs/gui/first-run-setup.md FR-044）
- **FR-038**: システムはプロジェクトタブのヘッダーから `⌂ Hub` リンク（`aria-label="Open the gwt Hub in a new tab"`）を撤去しなければならない。（2026-12-25 注記：ホームへは、全ページの左の案内から行く。）

通知の許可と、タブがある時の配送（v6、2026-10-26 の Issue #3287 の裁定。署名済み v9.145.0 の macOS で通知が届かなかった確認の結果による。FR-022、EC-010、EC-011、AC-013 と食い違う所は、この 4 項が優先する）：

- **FR-039**（許可を求める）: システムは、利用者がページのボタン（notification-toast-center FR-029）を押した時だけ、通知の許可を求めなければならない。その操作で、ブラウザの許可がまだ決まっていなければブラウザに求め、同時に macOS の gwt アプリの許可がまだ決まっていなければ OS に求める。どちらも、拒否された後は再び求めない。Windows と Linux では、アプリの側に求める許可は無い。
- **FR-040**（配送の順）: 通知は 1 つの transition につき高々 1 件とし、次の順で配送先を 1 つだけ選ぶ。(1) 見えていて焦点のある client があれば OS 通知を出さない。(2) 接続中で許可済みの client があれば、その 1 つがブラウザの通知を出す。(3) どちらでもなければ、該当 Project のタブが接続中かどうかに依らず、gwt アプリの通知を出す。ただし、まだ焦点の状態を知らせていない client が接続中の間は出さない。
- **FR-041**（gwt アプリの通知の条件）: gwt アプリの通知は、macOS では OS の許可がある時に出す。この許可は FR-039 の操作でしか得られないため、それ自体を利用者の同意とみなし、process の再起動後も有効とする。Windows では、インストールしただけで OS の設定が有効になるため、同じ process の中で該当 Project の client が許可済みを報告し、その後に取り消していない時だけ出す。配送の途中で焦点のある client が現れたら出さない。
- **FR-042**（クリックと、出ない理由）: ブラウザの通知のクリックは既存のタブを前面化する。gwt アプリの通知のクリックは per-project URL を既定ブラウザで開く。ブラウザの外から既存のタブを前面化する手段は無いため、許可済みの client がある時は (2) を先に選ぶ。許可が無くて通知を出さなかった時は、理由をログに残し、ページにも今の状態を示す（notification-toast-center FR-029）。ページの中の知らせ（右下の alerts）は、焦点の無いページでは見られていないとみなし、OS 通知との二重表示として扱わない。
- **FR-043**（全ページへ渡す一覧）: システムは、開いているプロジェクトの一覧と、進んでいるタスクの一覧を、どのページ（ホームと全プロジェクトのページ）にも、そのページが持つ Hub の接続で渡さなければならない。左の案内が、どのページでも同じ中身を出すためである。プロジェクトの接続には、ほかのプロジェクトの値を流さない（FR-007）。渡す値は次の最小の値に限り、フォルダーの場所、端末の出力、担当の名前は渡さない。
  - プロジェクト：プロジェクトの番号（FR-001）、名前、動いているタスクの数、担当の稼働状況（gui-full-refresh FR-009。実際に稼働する人数、0 人の理由、取得不能。同じ Issue の担当も個別に数え、PM・履歴・順番待ちを除く）、エラーで止まったタスクがあるか、そのプロジェクトの PM がエラーで止まったか、今つながらないか。自動で進めている時だけ、列の先頭 3 件の Issue 番号・題名・何番目か（動いているタスクは除く）。1 件でも終わったタスクがあれば、街の数（[[task-site]] FR-020）。
  - 全体の PM：動いている、起動している、利用枠の回復を待っている、止まっている。全体の PM を使わない端末では渡さない。
  - タスク：Issue 番号（あれば）と題名、プロジェクトの番号、状態（人を待っている、エラーで止まっている、動いている、gwt が自分で続けるのを待っている、止まっている、手が空いている）、始めた時刻、開く window（あれば）、最近の物か（FR-051）、最近のタスクの絵に使う記録（[[task-site]] FR-021）。同じプロジェクトの同じ Issue の window は 1 つのタスクにまとめ、状態は、いま挙げた順で先のものにする。動いている window の無い Issue は、起動の失敗と異常終了（エラー）、人の確認待ち（人を待っている）、人か PM が止めた時（止まっている）と、判断が待つ時（人を待っている）だけ並べる。人を待っているのは、[[decision-queue]] FR-019 の時だけとする。上限や別のアカウントを待つ担当は、gwt が自分で続けるのを待っている、とする。PM とシェルは並べない。
  - 1 つのタスクに担当が複数いた時は、いちばん急ぐ状態の担当を出す。どの担当も休んでいる時（止められた、終わった）は、後から始めた担当の状態を出す。前に 1 回止めたタスクが、終わった後も「止まっている」に見えないようにするためである。
  - 取り込まれたタスクの担当が終わっただけの時は、「Stopped」とも、担当の終わり方の「Error」とも出さず、一覧から外す。
  - 前の PM の window（PM だけが使うブランチで動いた物）は、今の PM の記録に無くても並べない。
- **FR-044**（一覧を送る時）: FR-043 の一覧は、つないだ時に全体を 1 回送り、その後は変わった分だけを送る。変わっていない時は何も送らない。このための定期の問い合わせも、専用の周期も足さない。プロジェクトが増えた、減った、並びが変わった時は、全体を送り直す。
- **FR-045**（プロジェクトの印）: 左の案内のプロジェクトとタスクの行に出す印は、開いているプロジェクトの間で重ならないようにする。ふだんは名前の頭の 1 文字とし、頭文字が重なったプロジェクトだけを 2 文字（語の頭の 2 つ。語が 1 つなら先頭の 2 文字）にし、それも重なれば頭文字と番号にする。本人が選んだ印（settings-and-profiles FR-042）はそのまま使い、自動の印の方が避ける。本人が選んだ印は、この端末の設定（`[project_marks]`、鍵はプロジェクトの番号）に保存し、FR-043 の一覧のプロジェクトの値に足して全ページへ渡す。2 文字を超える文字、空白、ほかの開いているプロジェクトに本人が選んだ印は、保存せずに理由を返す。
- **FR-046**（プロジェクトの画像）: 本人は、文字や絵文字の代わりに画像を印に選べる。(1) 画像は、画面の側で 128×128 の PNG に描き直してから送る。サーバーは PNG として読めることと大きさを確かめ、もう一度描き直してから、gwt の置き場（`project-pictures`）に中身から作った名前で残し、名前だけを設定（`[project_pictures]`、鍵はプロジェクトの番号）に保存する。リポジトリには書き込まない。(2) 画像の住所は FR-043 の一覧のプロジェクトの値に足し、中身は別に 1 回だけ取りに行く。FR-045 の印が出る所は、すべて同じ画像に替わる。画像を読めない時は、FR-045 の文字の印を出す。(3) 画像を選んだプロジェクトのタブの favicon は、その画像に、集約状態の色の点（FR-019）と未読の点を重ねたものにする。選んでいないプロジェクトの favicon は変えない。(4) 文字や絵文字を選ぶか、自動に戻すと、画像は外れる。どのプロジェクトも使わなくなった画像の写しは消す。(5) 候補として、リポジトリの統合ブランチに入っているアイコンらしい画像（favicon、app icon、logo など）を、Git の中身から読むだけで最大 12 件出す。作業中のファイルは読まず、シンボリックリンクはたどらず、足りない中身を取りに行かない。(6) SVG は画像としてだけ描くので、中のスクリプトも、外への読み込みも動かない。外の住所の画像は選べない。
- **FR-047**（その場で替わる）: プロジェクトから別のプロジェクトへ、またはホームとプロジェクトの間を移る時は、ページを読み込み直さず、左の案内を残して中身だけを替える。住所は、これまでと同じ per-project URL に替わり、履歴に 1 つ残る。戻る、進む、再読み込み、住所を直接開く時、新しいタブで開く時の結果は、読み込み直す時と同じとする。左の案内は、選んでいる行の印だけが替わり、並び、数、スクロールの位置、開閉はそのまま残る。同じ中身の行は描き直さない。ページを開いた時と違う版の gwt が答えた後は、次に移る時に、行き先の住所を読み込み直す。ページの画面の部品は、開いた時の版の物のままだからとする。
  - プロジェクト同士では、左の案内とヘッダーの要素をそのまま使う。ホームとプロジェクトは枠の作りが違うので、枠は作り直す。作り直す間も、左の案内が空になる瞬間を見せない。
  - ホームは、プロジェクトの画面のプログラムを、誰かがプロジェクトのリンクに触れるまで読み込まない。押した時にまだ無ければ、届くまでホームを出したままにする。
  - その場で替えられない時（前のプロジェクトを終えられない、次を始められない、どのプロジェクトも出していないページ）は、行き先の住所をブラウザで読み込む。途中の画面を残さない。
- **FR-048**（前のプロジェクトを残さない）: 移る時は、前のプロジェクトをすべて終えてから、次のプロジェクトを、読み込んだ直後と同じまっさらな状態で始める。前のプロジェクトの中身、知らせ、書きかけの文、選んだ物、開いた確認の窓、端末の表示を、次へ持ち込まない（書きかけの文は、読み込み直す時も残らない）。前のプロジェクトの、遅れて届いた答え、時計、描画の予約は、画面も、住所も、次のプロジェクトも変えない。前のプロジェクトの操作は、移った後は、どの接続にも送らない。後で送るために取っておくこともしない。自動の更新の秒読みも、前のプロジェクトの分は止め、次のプロジェクトの画面には、次のプロジェクトの接続に「Cancel automatic update」を送る物だけを出す。端末と担当は、画面を離れても動き続け、戻ると続きが見える（FR-009）。
- **FR-049**（移っても増えない）: 移るたびに、接続、イベントの受け口、時計が増えない。前のプロジェクトの接続は閉じ、ページが持つ接続は Hub と、いまのプロジェクトの 2 本（ホームでは Hub の 1 本）とする。前のプロジェクトの画面と状態は、ブラウザが片付けられるようにする。
- **FR-050**（分かるまで言わない）: 「This project is not open」は、そのプロジェクトが開いていないとサーバーの答えで分かってから出す。ページを読み込んだ時も、その場で移った時も、自分のプロジェクトの答えが届くまでは、FR-004 の「Opening this project…」だけを出す。ふだんの切り替えでちらつかないように、0.3 秒待っても答えが無い時に初めて見せる。
- **FR-051**（済んだ事を、今の事と分ける）: 担当のいないタスクの状態は、次の 1 つの決まりで決め、左の案内、プロジェクトの行、下の帯の数、タブの題名、タスクの一覧、タスクの画面の言葉を、すべてそこから出す。人が選ぶ設定は足さない。
  - 人か PM が止めたタスクは「Stopped」とする。止めると担当の処理も終わるが、その終わり方を失敗と数えない。
  - 担当の失敗、起動の失敗、gwt があきらめたタスクは、(a) 最後に動いてから 3 日以内か、(b) そのプロジェクトが自動でタスクを始めていて、失敗かあきらめた事が今の列の記録にある間だけ、「Error」「Stuck」とする。それより前の物は、もう誰も続けないので「Stopped」とする。失敗の理由は、タスクの一覧と画面にそのまま残す。
  - 「最近の物」は、動いている、人を待っている、続きを待っている、「Error」「Stuck」のタスクと、最後に動いてから 3 日以内の「Stopped」「Idle」のタスクとする。最後に動いた時は、担当が始まった時、担当が休みに入るのを gwt が見た時、止めた記録の時、始める試みが最後に失敗した時のうち、いちばん後とする。gwt を開く前から休んでいる担当は、その会話の記録にある、最後に動いた時とする（記録は、画面を待たせない所で 1 回だけ読む）。分からない時は、最近の物としない。
  - 左の案内は、最近の物のうち Issue のない停止済みの単独作業を除いて並べる。ほかのタスクは消さず、プロジェクトの「Tasks」と検索から開ける。開いている間は、古いタスクと停止済みの単独作業も案内に出す。最近の物が無い時は「No tasks in progress」と出す。
  - この決まりは、[[work-item-model-unification]] FR-018 の一部として本体に 1 つだけ置く（v27、2027-01-02、#9167）。左の案内の言葉は、一覧と同じになる。順番待ち、順番の外、終わったタスクは、担当の窓が残っている時だけ、その窓の状態で出す。その窓にプロセスが無ければ、エラーで終わっていても「Stopped」とする。プロセスの無い担当は、前に働いていた記録だからである。
- **FR-052**（画面が自分から見せる物）: どの画面も、自分から見せて数えるのは、次の 3 つだけとする。(a) 今動いている物、(b) 人の返事を待っている物、(c) 3 日以内に終わったか失敗した物。それより前の物と、PM と gwt の自分の記録は、消さずにしまう。しまった物は、同じ画面のボタンか検索で、いつでも出せる。人が選ぶ設定は足さない。
  - 左の案内では、Issue のない停止済みの単独作業は日時に関係なく自動表示しない。履歴から開いている間はその行を表示する。履歴や窓を変更しない（FR-051）。
  - 3 日の決まりは 1 つだけとする。タスクが最近の物かは gwt の本体が FR-051 で決めて全部の画面に渡し、画面は自分で決め直さない。答え、お知らせ、PM の書いた現在のように、タスクでない物は、画面の 1 つの部品が同じ長さで決める。2 つの長さが同じことを試験で確かめる。いつの物か分からない物は、最近の物とする（FR-051 のタスクを除く）。
  - 人の返事を待つ問いは、何日前の物でもしまわない（古い問いの扱いは [[decision-queue]] FR-036）。
  - タスクの画面：3 日より前に止まったか失敗したタスクと、担当が 3 日より前から手を止めているタスクは、テーマごとに件数の付いたボタンの後ろにしまい、「Active」に数えない。検索では、そのまま見つかる。開き直した後に続けられなかった知らせ（[[issue-window-sole-work-surface]] FR-077）と、課題の無い仕事の並びにも出さない。課題の無い仕事は、止まった物も日時に関係なく 1 行にまとめ、PM の窓は今の物も前の物も出さない（[[issue-window-sole-work-surface]] FR-067）。
  - 下の帯：「Run automatically」がオフの間は、続ける人のいない「Needs attention」の数を出さず、PM の判断を待つタスクも、全部が 3 日より前から待っている時は出さない。1 件でも新しければ、全部の数を出す。
  - ほかの画面での形は、[[pm-conversation-home]] FR-071、[[notification-toast-center]] FR-048、[[tray-only-browser-front-door]] FR-021 が持つ。
裁定83（2026-12-23、#8115、#8153 O-3）は FR-011 と以下の PW1 の新規起動制限に対する限定例外とする。Monitor が有効かつ自律運転オンで、その端末に予約済みの Issue に限り、実ビューがなくても担当権の取得とその起動依頼の実行を許可する。担当権取得と起動時に対象と予約の一致を再確認する。明示 Stop を優先し、状態を確認できなければ例外を適用しない。表示済みの証明や Continue は生成しない。手動起動、PM、シェル、CI 再実行、自動マージ、Issue 精算は現行の許可条件を維持する。GUI 切断中の使用量取得は増やさない（provider-usage-and-rate-limits FR-007）。

- **FR-PW-001**: cold/new start の入力は、正規 ProjectKey/generation に bind した実 Project view の render 完了・初回 visible-ready を Host が受理した open receipt とする。保存 tab、backend ProjectContext、WebSocket 接続だけを open に代用しない。一度 open した画面の minimize/非表示は close ではない。単なる bool/任意 project 入力で権限を生成しない。起動した時に開いていたプロジェクトの続きは、FR-PW-010 に従う。
- **FR-PW-002**: 既 Close preview/confirm/cancel と client-bound single-use token を拡張する。最後の実 Project view の明示 Close は Continue/Stop/Cancel を提示。残る同 project view がある通常 view close はその view だけを閉じ、project consent を変更しない。Hub 等の明示 project-wide Close は残る画面と Running Agent を表示して同じ選択を要求する。
- **FR-PW-003**: browser の X、process crash、reload、WS 断からユーザー選択を推定しない。外部 browser の X に独自選択 dialog を必ず出せるとは約束せず、既 GWT Close ボタン/Hub/一覧の正規選択導線で実現する。最後の view が不明切断なら SelectionPending/Unknown で既 admitted Work を保全し、未承認の新 cold start・新 owner admission は開始しない。GWT 一覧へ復帰して選択を解決できる。これは暗黙 Continue/Stop ではない。
- **FR-PW-004**: Continue は canonical project と承認済 execution lineage に束縛された durable choice。既に依頼された Work/queue 意図と必要な子 task・後継・復旧、および同継続 project への後の正規 human 依頼だけを対象にする。別の閉じた project へ伝播しない。既 singleton/claim/ECR/slot/provider hold/floor/権限は維持し、receipt はそれらの代替にならない。
- **FR-PW-005**: Stop は新規 admission を止め、既 canonical graceful drain/checkpoint で当 project を停止する。runtime 停止を確認して初めて Stopped。排出失敗・返答欠落は Stopping/Unknown のまま正直に表示し、Work/PM 会話/登録 Agent/profile/履歴を消さない。policy 保存だけで今の全作業を kill しない。
- **FR-PW-006**: policy は project-local schema/version/revision と operation receipt で atomic/CAS/idempotent 保存。project/generation/client/view-set revision/nonce と実 user choice authority を検査し、同 operation 同内容は一結果へ収束、別内容は拒否。ACK UNKNOWN は status 照合し同 intent だけを再開、blind resend/新 UUID で二重 Stop や承認再生成をしない。
- **FR-PW-007**: 再起動時は明示 Continue の有効な既 lineage だけを通常 resume し、旧 auto_start=true/保存 Session の存在だけで未表示 cold start しない。移行時の現在 live Work は保存・保全、古い設定を新 Continue へ自動昇格しない。Stop/未選択/破損 policy からの新規入場は診断と正規回復へ。旧 --no-tray の last-view 終了は未継続/Stop 済みに維持し、明示 Continue で未完仕事がある間だけ必要な runtime を保つ有限改訂とする。「Run automatically」がオンのプロジェクトの続きは、FR-PW-010 に従う。
- **FR-PW-008**: PM ensure、startup autoResume、Monitor child/successor/recovery の開始判定を同じ project policy へ結ぶ。open/Continue が合法な仕事を誤拒否しない。API で requirement/current 状態・拒否理由・回復操作を読める。PM からも正規の実 user 指示/approval による選択と status 照合ができ、GUI-only の新 gate を作らない。
- **FR-PW-009**: 一覧は実観測と保存 choice を分けて state/reason/observed_at/degraded を示す。取得不能を 0 件/Stopped としない。Agents の project PM 設定は project を明示し global Agent default と混同せず、既 4777 共通 editor へ接続可能な同じ projection を使う。全 4777/3431/5876/4249 完了は本 slice の前提にしない。
- **FR-PW-010（前の続きは、gwt の画面のどれかが開けば始まる）**（2026-12-27、オーナー決定「Homeでも始める」「自動設定のON/OFFがあるし」）: gwt を起動した後は、プロジェクトの画面を開かなくても、ホームなど gwt の画面が 1 つ開いていれば、前に gwt が終わった時に開いていたプロジェクトの PM とタスクの続きを始める。始めるかどうかは、そのプロジェクトの「Run automatically」で決め、新しい設定は足さない。オフ、または止めてあるプロジェクトは、画面を開くまで何も始めない。人が閉じた（Continue か Stop を選んだ）後に開いていないプロジェクトと、方針を読めないプロジェクトも始めない。起動した後にオンにしたら、その時に始める。閉じる操作で Continue か Stop を選んだら、この続きは終わる。「止める」を押した時は、順番を待っている物も含めて、その場で終わる。続きは画面を開いた時と同じ許可として扱い、同時に動かす数、負荷、使用量の上限、アカウント、無人で始める条件、PM の起動の設定は、何も緩めない。人が閉じられる画面の数には数えない。重くならないよう、プロジェクトは 5 秒おきに 1 つずつ始める。gwt の画面が 1 つも開いていない間は、新しく始めない（裁定83 の例外はそのまま）。

### Edge Cases（2026-07-19 Planning Clarification、原典）

- **EC-001 — repo-hash syntax and scenario fixtures**: URL の repo-hash は 16 文字の lowercase hexadecimal のみを受理する。不正な長さ・文字・追加 path segment は project lookup や filesystem access に渡さず、Hub への誘導または明示的な not-found を返す。Acceptance Scenarios 内の `/p/aaa`・`/p/bbb` は説明用の symbolic shorthand であり、自動テストでは `aaaaaaaaaaaaaaaa`・`bbbbbbbbbbbbbbbb` を用いる。AS-3 の `/p/zzz` も構文不正の意味には使わず、valid だが unresolved な `cccccccccccccccc` として検証し、syntax-invalid case は別 assertion にする。
- **EC-002 — legacy duplicate roots**: 旧 `session.json` に同じ repo-hash へ解決される複数 tab/root がある場合、それらは 1 Project に collapse する。旧 `active_tab_id` がその集合を指す場合はその entry を open runtime root として優先し、それ以外は session 順で最初の有効 entry を採用する。Recent は Issue #2867 の既存契約どおり canonical workspace-home 1 件へ正規化し、worktree alias path を別 entry や別 Project URL として保持しない。
- **EC-003 — stale Recent**: repo-hash が構文上正しくても、open project、旧 session、Recent のいずれからも存在する path を解決できない場合は 5xx にせず not-found を返す。任意の filesystem 走査で hash から path を推測しない。
- **EC-004 — unbound client**: Hub または未 bind の client が project-scoped mutation、terminal input、window action を送った場合は client-only error とし、global active project へ fallback しない。
- **EC-005 — reconnect identity**: reconnect は新しい client_id として登録し、URL scope を bind してから full sync する。切断済み client の queue/binding は除去し、Project runtime/Agent は停止しない。
- **EC-006 — close/reopen race**: Project close 後に同じ repo-hash を reopen した場合は新しい runtime generation/epoch として扱い、旧 generation の非同期完了・status・snapshot・projection を新 runtime へ適用しない。
- **EC-007 — invalid saved port**: 保存値が未設定または 0 の場合は未保存として扱い、implicit 起動で空き port を確保して実際の port を atomic に保存する。保存済み非 0 port の bind が `AddrInUse` の場合と、OS がその port を予約していて権限のエラーになる場合（Windows の予約範囲など）だけ空き port へ fallback し、警告と保存更新を行う。他の bind error または既存 config 自体の parse error は理由を失わず起動 error とし、config の他 field を default で上書きしない。
- **EC-008 — explicit ephemeral port**: 明示的な `--port 0` は transient な ephemeral 指定として扱い、保存済み port を参照せず、確保結果も保存しない。
- **EC-009 — stale tray event**: Projects submenu rebuild 前の menu id が遅延到着しても、現 generation の id map に無ければ無視し、別 Project を開かない。
- **EC-010 — notification permission**: Project client が 1 件以上接続中の Browser Notification 経路では `granted` の client だけを候補にし、`default` / `denied` / unknown しか無ければ OS notification を抑止する。Project client が 0 件の native 経路も、同じ gwt process lifetime 中に該当 Project の client が `granted` を報告済みの場合だけ候補にする。Acceptance Scenario 12 の「通知が発火した」Given はこの事前 grant と native OS adapter 自身の permission/availability を満たす状態を含む。permission 履歴は process exit で破棄し、disk へ保存しない。（v6 で FR-040・FR-041 に改訂。）
- **EC-011 — notification attention and dedupe**: 同一 Project の bound client に visible かつ focused な tab が 1 件でもあれば OS notification を抑止する。全 client が attention 外の場合だけ、granted client 1 件または 0-client native adapter 1 件へ配送し、1 transition につき desktop notification は高々 1 件とする。title/favicon/unread state は全 bound client に同期してよい。
- **EC-012 — popup blocking**: Open Folder / Clone の非同期完了後に新規 tab を開く導線は、ユーザー操作中に確保した blank tab を成功 URL へ遷移させるか、明示的な project link を提示し、非同期 `window.open` の成功を前提にしない。
- **EC-013 — stale close confirmation**: Close Project preview は ProjectKey、runtime generation、opaque nonce を含む authorization token を返す。confirm は token が現在の open runtime と一致する場合だけ close し、close/reopen 後や別 Project の stale token は client-only error として拒否する。

## 受け入れ基準

- **AC-001**（原典シナリオ 1）: gwt が起動しプロジェクト A（`repo-hash = aaa`）が open 中のとき、ブラウザで `/p/aaa` に移動すると、プロジェクト A のワークスペースビューが表示され、URL は `/p/aaa` のままで、`document.title` に A の名称と集約状態が反映され、ページ内タブバー・`Projects ▾` ドロップダウンは DOM に存在しない。
- **AC-002**（原典シナリオ 2）: gwt が起動しているとき、ブラウザで `/`（root）に移動すると、ハブ（`Open Folder…` / `Clone from GitHub…` / `Recent projects` / open 中プロジェクト一覧）が表示され、個別プロジェクトのワークスペースビューも全プロジェクト集約ダッシュボードも表示されない。（廃止済み：設計正本 #7007 項目 2・46 の決定「ホームはプロジェクトのランチャーではなく PM との会話の場所とし、プロジェクトのタブ行も一覧も置かない」により、この行のうち「ホームのランチャー／プロジェクト一覧」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **AC-003**（原典シナリオ 3）: gwt が起動しているとき、解決できない `repo-hash` を含む `/p/zzz` に移動すると、サーバーは 5xx でクラッシュせず、ハブへの誘導または明示的な「プロジェクトが見つからない」表示を返す。
- **AC-004**（原典シナリオ 4）: ブラウザタブ T1 が `/p/aaa`（プロジェクト A）を、T2 が `/p/bbb`（プロジェクト B）を開いているとき、T1 でプロジェクト A の window/Agent を操作して A の状態を変化させると、A の状態変化は T1 に反映され、T2（プロジェクト B を見ている）の表示は一切変化しない。
- **AC-005**（原典シナリオ 5）: ブラウザタブ T1 と T2 がいずれも `/p/aaa` を開いているとき、T1 でプロジェクト A の window/Agent 状態を変化させると、同一の状態変化が T1 と T2 の両方に同時反映される（プロジェクト単位 broadcast）。
- **AC-006**（原典シナリオ 6）: T1 が `/p/aaa` を開いており WebSocket が一時切断されたとき、T1 の WebSocket が再接続すると、サーバーは URL `/p/aaa` から per-client bind を再確立し、切断中に発生したプロジェクト A の状態を T1 へ full sync する。 同期前の切断が続くとき、Hub の再接続で Project の待機を短縮せず、接続の成立だけでは切断表示を解除しない。同期後に接続が安定した場合と別の Project に移った場合は初回の間隔に戻る。
- **AC-007**（原典シナリオ 7、PW1）: 同 Project の実 view 集合と稼働 Work があるとき、一画面 close / 最後の画面の GWT Close / raw browser detach を行うと、残る view を止めず、last-view は Continue/Stop/Cancel を保存する。不明 detach は同意にせず SelectionPending で既 Work を保全する。
- **AC-008**（原典シナリオ 8、PW1）: ハブ又は project 内メニューの current close preview があるとき、Continue/Stop/Cancel を選択すると、対象 project を表示し、Continue は承認済 lineage 継続、Stop は graceful drain、Cancel は変更なしとなる。actual 停止の前に Stopped を表示しない。
- **AC-009**（原典シナリオ 9、PW1）: 同 Project に複数 client/view が bind しているとき、view-set 変化 / 二重 choice / close-reopen が競合すると、generation/client nonce/policy と view-set CAS で再評価し foreign/stale を effects 0 で拒否する。正規 Continue/Stop だけを全対象へ再同期し、別 Project は維持する。
- **AC-010**（原典シナリオ 10）: `/p/aaa` を開いており A に Running 2・BLOCK 1・未読ありの Agent 状態があるとき、Agent 集約状態が更新されると、そのタブの `document.title` と favicon が A の RUN/BLOCK 数・未読を反映して動的更新され、固定文字列 `gwt — Operator` から変化する。
- **AC-011**（原典シナリオ 11）: `/p/aaa` を開いたタブが存在し、A の Agent が 5 分以上 Running かつそのタブが非表示/focus 外で Agent 完了 OS 通知が発火したとき、ユーザーが OS 通知をクリックすると、既存の `/p/aaa` タブが `window.focus` 相当で前面化する。
- **AC-012**（原典シナリオ 12）: プロジェクト A を開いているタブが 1 つも存在しないが、タブ非依存の発火主体（トレイ常駐プロセス／service worker）が A の Agent 完了を検知して OS 通知を発火したとき、ユーザーが OS 通知をクリックすると、`/p/aaa` が新規ブラウザタブで開かれ、A のワークスペースビューが表示される。
- **AC-013**（原典シナリオ 13）: ブラウザの通知 permission が未許可（denied/default）のとき、通知発火条件を満たしても OS 通知は送出されず、title/favicon の集約状態反映・トレイ submenu 表示・その他ページ機能は正常に機能し、未捕捉例外で機能全体が停止しない。
- **AC-014**（原典シナリオ 14）: gwt が起動し A（Running 2・error 0）と B（Running 0・error 1）が open 中のとき、システムトレイの `Projects ▸` submenu を展開すると、A と B が running/error 数付きで表示され Recent も併記され、B に error があるためトレイアイコンが error 状態へ変化しており、A の項目クリックで `/p/aaa` が既定ブラウザで開く。その後 B の error が解消されると、トレイアイコンは通常状態へ戻る。
- **AC-015**（原典シナリオ 15）: トレイ submenu に A のみ表示されているとき、新たにプロジェクト B を open する、または A を close すると、submenu が rebuild されて項目集合が更新され、menu-id→project-path マップが古い項目を指さず、更新後の項目クリックで誤ったプロジェクトを開かない。
- **AC-016**（原典シナリオ 16）: `/p/aaa` を開いており A に複数の window があるとき、旧プロジェクト切替ショートカット（`Shift+Cmd+↑/↓`・`Shift+Cmd+P`）を押し、続けて `Shift+Cmd+←/→` を押すと、プロジェクト切替も `Projects ▾` ドロップダウンも発生せず（撤去済み）、一方 `Shift+Cmd+←/→` は A 内の window focus cycle として従来どおり機能する。
- **AC-017**（原典シナリオ 17、2026-12-25 改訂）: `/p/aaa` を開いているとき、左の案内またはハブでプロジェクト B のリンクを普通に押すと、同じタブが B の URL へ移る。戻ると `/p/aaa` に戻る。新しいタブで開く操作（修飾キー、中ボタン）では、元のタブはそのまま残る。
- **AC-018**（原典シナリオ 18）: gwt を初回起動して embedded server が port X を確保・保存し `/p/aaa` をブックマークしたとき、gwt を再起動すると、embedded server は再び port X で bind し、ブックマークした `/p/aaa` はそのまま有効である。
- **AC-019**（原典シナリオ 19）: `~/.gwt` 設定に保存された port X が別プロセスに占有されているとき、gwt を起動すると、embedded server は別の空き port Y にフォールバックして bind し、保存を Y に更新し、フォールバックした旨の警告ログを出力する。
- **AC-020**（原典シナリオ 20）: `~/.gwt` 設定に port X が保存されているとき、`--port Z`（Z ≠ X）を明示指定して gwt を起動すると、embedded server は port Z で bind し、保存された X は bind 決定に用いられず、`--port` による保存値の上書きも行われない。
- **AC-021**（原典シナリオ 21）: プロジェクト A のローカルパス `path_A` が存在するとき、`gwt open path_A` を実行すると、A が未 open ならサーバー側で open された上で、A の per-project URL `/p/aaa` が既定ブラウザで開かれる。
- **AC-022**（原典シナリオ 22）: gwt が起動しているとき、`gwt open`（引数なし）を実行すると、従来どおりハブ URL（root `/`）が既定ブラウザで開かれる。
- **AC-023**（原典シナリオ 23）: 前回終了時にプロジェクト A・B が open 中であった（`session.json` に記録、`active_tab_id` を含む旧形式も含む）とき、gwt を起動すると、A・B の workspace 状態がサーバー側で自動ロードされ（workspace 復元自体は Agent PTY を spawn しない。Issue #4535 の裁定どおり別経路の資格付き Session auto-resume は維持）、ブラウザは自動オープンされず、`/p/aaa`・`/p/bbb` へ手動アクセスすると復元済みプロジェクトが表示される。
- **AC-024**（原典シナリオ 24）: プロジェクト A（`repo-hash = aaa`）は過去に開かれ Recent に記録されているが現在は open されていないとき、ブックマークまたはブラウザのタブ復元で `/p/aaa` に直接アクセスすると、サーバーは repo-hash から A を解決してサーバー側で自動 open し、A のワークスペースビューを表示する（FR-004 の解決可能ブランチ）。
- **AC-025**（原典 SC-001）: `cargo test --workspace`、`cargo clippy --all-targets --all-features -- -D warnings`、`cargo fmt --check`、`cargo doc`（`-D warnings`）が全て exit 0（GREEN）である。
- **AC-026**（原典 SC-002）: ポート安定化のユニット/統合テストが、(a) 初回確保 port の `~/.gwt` 保存、(b) 再起動時の同一 port 再利用、(c) 占有時の別 port フォールバック + 保存更新 + 警告ログ出力、(d) `--port` 明示指定の優先・保存値の非上書き・保存値未存在時の非 seed、の各観測を検証し GREEN である（FR-028〜FR-030）。
- **AC-027**（原典 SC-003）: per-client project bind の統合テストが、異なるプロジェクトに bind した 2 client 間で状態が交差しないこと、同一プロジェクトに bind した複数 client がミラー配信を受けること、WS 再接続後に bind が URL から再確立され full sync されることを検証し GREEN である（FR-006〜FR-010）。
- **AC-028**（原典 SC-004）: `session.json` migration のユニットテストが、旧形式（`active_tab_id` あり）ファイルの読み込み → `active_tab_id` を除去し `tabs` を open プロジェクト集合へ写像 → 保存の往復を検証し、`active_tab_id` フィールドが除去されエラーなくロードできることを assert して GREEN である（FR-035）。
- **AC-029**（原典 SC-005）: tray menu model のユニットテストが、Projects submenu の項目生成（open 中 + Recent）、各項目の running/error 数付与、menu-id→project-path マップの rebuild 後整合（stale 不発生）、error 有無に応じたトレイアイコン状態の双方向遷移（発生・解消）を検証し GREEN である（FR-023, FR-025, FR-026）。
- **AC-030**（原典 SC-006）: `gwt open [path]` の URL 解決ユニットテストが、`path` 指定時の per-project URL `/p/<repo-hash>` 生成（未 open 時の open 誘発を含む）、および `path` 省略時のハブ URL 解決を検証し GREEN である（FR-031, FR-032）。
- **AC-031**（原典 SC-007）: 復元の統合テストが、旧形式 `session.json` を含む前回状態からの起動時に workspace 状態が自動ロードされ、workspace 復元自体が Agent PTY を spawn せず、ブラウザ auto-open が発生しないことを検証し GREEN である（FR-033, FR-034）。Issue #4535 AC-5 の裁定に従い、別経路の資格・admission 付き Session auto-resume / 更新回復 / PM 復元は維持する。
- **AC-032**（原典 SC-008）: Playwright embedded-frontend E2E（実 Chromium・backend スタブ・実エージェント不要、linkedom 不使用）が、2 ブラウザタブでの per-project URL 分離（一方の操作が他方に波及しない）を検証し PASS する（FR-001, FR-006, FR-007）。
- **AC-033**（原典 SC-009）: Playwright E2E が、同一 per-project URL を開く 2 タブで同一状態がミラー反映されることを検証し PASS する（FR-009）。
- **AC-034**（原典 SC-010）: Playwright E2E が、プロジェクトを開いたタブの `document.title` が固定 `gwt — Operator` から RUN/BLOCK 数・未読を反映する文字列へ変化し、favicon link 要素が存在して集約状態を反映すること、およびハブタブが固定 title・既定 favicon を用いることを検証し PASS する（FR-018, FR-019, FR-036）。
- **AC-035**（原典 SC-011、2026-12-25 改訂）: Playwright E2E が、左の案内のプロジェクトのリンクが同じタブで per-project URL を開き、そのプロジェクトだけの画面になることを検証し PASS する（FR-005）。
- **AC-036**（原典 SC-012、2026-11-03 PW1 改訂）: 実隔離 backend/複数 client の E2E で、last-view Continue/Stop/Cancel、rawX/reload/WS 断の選択未確認、既 Work 保全と state/reason 一覧、ACK UNKNOWN 再照合を PW1 として検証する。旧無条件 detach PASS を新仕様の PASS へ流用しない。
- **AC-037**（原典 SC-013）: Playwright E2E が、root `/` でハブが表示され Project Tabs バー・`Projects ▾` ドロップダウンが DOM に存在しないこと、`Shift+Cmd+↑/↓`・`Shift+Cmd+P` が切替を発火しないこと、`Shift+Cmd+←/→` の window focus cycle が機能することを検証し PASS する（FR-002, FR-016, FR-017）。
- **AC-038**（原典 SC-014）: Playwright E2E が、通知 permission を未許可に設定した状態でも title/favicon 反映とページ機能が継続し未捕捉例外が発生しないことを検証し PASS する（FR-022）。
- **AC-039**（原典 SC-015）: User Verification（各対象 OS の実機手動確認、実施 OS・手順・結果を記録）で、トレイ `Projects ▸` submenu が open 中 + Recent を running/error 数付きで表示し、項目クリックで per-project URL が既定ブラウザで開き、error 発生時にトレイアイコンが変化し解消で戻ることを確認済みとする（FR-023, FR-024, FR-025）。
- **AC-040**（原典 SC-016）: User Verification（各対象 OS の実機手動確認、実施 OS・手順・結果を記録）で、Agent 完了 OS 通知クリックが、該当タブ既存時は focus、未オープン時は新規タブでの per-project URL open へ遷移することを確認済みとする（FR-020, FR-021）。
- **AC-041**（原典 SC-017）: 自動 open の統合テストまたは Playwright E2E が、Recent 済みだが未 open のプロジェクトへの `/p/<repo-hash>` 直アクセスでサーバー側自動 open とワークスペース表示が起きることを検証し GREEN/PASS である（FR-004, Scenario 24）。
- **AC-042**（原典 SC-018）: tray menu model のユニットテストが、メニュー項目が FR-027 の構成どおりで `About GWT` を含まないこと、`Open Project…` / `Clone from GitHub…` の各 id が FR-037 の URL へ解決されることを検証し GREEN である（FR-027, FR-037）。
- **AC-043**（原典 SC-019）: Playwright E2E が、FR-037 の URL を開くとハブのフォルダ選択画面 / GitHub clone 画面がそれぞれ追加操作なしで表示されること、およびプロジェクトタブのヘッダーに Hub リンクが DOM に存在しないことを検証し PASS する（FR-037, FR-038）。（2026-12-26 一部置き換え：「フォルダ選択画面 / clone 画面」は、プロジェクトを足す画面のフォルダー / GitHub の形と読む）
- **AC-044**（原典 AC-C1）: Successful Clone は cloned project をその per-project URL で reserved browser tab に自動表示し、Hub catalog も更新される。
- **AC-045**（原典 AC-C2）: Failure または登録済み matching repository の場合は自動 navigate しない。理由を表示し、登録済み repositories については既存 project を開く path-free link を表示する。
- **AC-046**（原典 AC-C3）: Real headed Chromium dark/light が Clone submission、実際の local Git clone と async open completion、その後の target project screen を、console/page errors ゼロで観測する。
- **AC-047**（原典 AC-PW-001、US-PW-01/FR-PW-001,008）: 裁定83の対象外で保存 tab/context/WS のみ・未表示 cold project のとき、復元/scan で新 PM/Agent は 0 で理由を表示する。同じ fixture で実 Project view open receipt 後は通常 gate を通る正当開始を誤拒否せず一度起動する。 裁定83ではビューゼロ・空き3枠で予約2件の担当権取得と一致する起動依頼を許可し、自律運転オフ、未予約、失効した依頼、明示 Stop では例外による起動を認めない。
- **AC-048**（原典 AC-PW-002、US-PW-02/FR-PW-002）: 同 project に複数実 view があるとき、一つを明示 view close すると残る画面/Agent/choice を維持する。最後の view では対象と Continue/Stop/Cancel を選択でき、client 数変化を再評価する。
- **AC-049**（原典 AC-PW-003、US-PW-02/FR-PW-002,004）: 正規 Continue 選択のとき、最後の view close で choice を保存し同 project の依頼済仕事を継続、別 project を起動せず重複 Work/Session を作らない。
- **AC-050**（原典 AC-PW-004、US-PW-02,03/FR-PW-005）: 正規 Stop のとき、排出/checkpoint 完了後に当 project の実停止後だけ Stopped。残る他 project と全 Work/PM 会話/登録/history を保持。途中失敗/timeout 対照は Stopping/Unknown で正規再照合できる。
- **AC-051**（原典 AC-PW-005、US-PW-02/FR-PW-003）: reload/WS 断/minimize/raw browserX で view 観測が失われても、Stop/Continue 同意を捏造しない。既 Work は保全し、必要なら SelectionPending/Unknown と一覧の正規選択導線を出す。browser X の独自 dialog 成功を前提にしない。
- **AC-052**（原典 AC-PW-006、US-PW-03/FR-PW-004,007,008）: 明示 Continue の未完 lineage があるとき、app 再起動/通常後継/一時障害復旧で既 ECR/claim/slot/provider/floor で一度だけ継続。未表示の別 cold project と未承認 owner は起動しない。元 unattended 目的を維持する。
- **AC-053**（原典 AC-PW-007、US-PW-02/FR-PW-006）: 二 client 同時 choice/close-reopen/stale generation/client nonce/policy 又は view-set revision のとき、confirm で stale/foreign は effects 0。fresh 正当な同 project choice は拒否しない。
- **AC-054**（原典 AC-PW-008、US-PW-02,03/FR-PW-006）: 保存後 ACK 喪失/二重同 op/保存前失敗/同 op 異内容のとき、status/reconcile で保存状態を区別し同一 intent は一結果、二重 Stop・新 UUID 自動再送なし。未保存を推測で確定しない。
- **AC-055**（原典 AC-PW-009、US-PW-03/FR-PW-007）: 旧データ auto_start/Session/live Work/破損 policy の移行で、live Work を失わず新 Continue を盲付与しない。再起動 cold 開始は拒否/理由/回復を示し、明示 Continue 正常復旧は誤拒否しない。
- **AC-056**（原典 AC-PW-010、US-PW-04/FR-PW-009、visual）: 稼働/待機/停止/選択未確認/取得失敗のとき、一覧更新で state・reason・時刻/degraded を正直に表示し、欠測を 0/停止へ変えず他 project へ漏らさない。
- **AC-057**（原典 AC-PW-011、US-PW-01,03/FR-PW-008）: PM ensure/autoResume/Monitor child の入口で同一 policy 判定をすると、全入口で未承認開始を拒否・正規 recovery operation を提示し、合法 open/Continue の child/successor を誤拒否しない。
- **AC-058**（原典 AC-PW-012、US-PW-04/FR-PW-009、visual）: project PM 設定/Agents 共通 projection で選択 project を切替/再読すると、global Agent default と project choice を区別し別 project を書換えず、未配布 backend を実装済表示しない。Model controls の既有限配送を全 policy 完成待ちにしない。
- **AC-059**（原典 AC-PW-013、US-PW-01..04/全 FR、visual）: 実装最終 HEAD の隔離 backend + 実 browser 両 theme/desktop/約 400px/keyboard/multi-client で、open/Cancel/Continue/Stop/reload/ACK 欠落の実経路と console/pageerror 0 を確認。mock/list のみや旧 head 証拠は実受入にしない。
- **AC-060**（原典 AC-PW-014、US-PW-03/FR-PW-004..008）: --no-tray 及び通常 resident で、Continue 未完 lineage/停止完了/未継続 last view のとき、明示 Continue 仕事だけ runtime 継続、未継続終了契約を維持。機械全体の daemon 常設や別 project 自動開始を作らない。
- **AC-061**（原典 #4647 AC-1〜AC-6）: Remaining project ownership の受け入れは #4647 AC-1〜AC-6 による（ProjectRuntimeState への caches / PM session / pending 状態の帰属、A の close/reopen が B を mutate しないこと、source inventory による direct All-target producers の検出）。詳細は原典 Issue #4647 を正本とする。

### 通知の許可と、タブがある時の配送（v6） ＞ 受け入れ基準

- **AC-062**: 接続中のタブがどれも焦点に無く、ブラウザの許可も無いとき、gwt アプリの通知が 1 件だけ選ばれる。許可済みの client があればブラウザの通知が選ばれ、gwt アプリの通知は選ばれない（FR-040。検証方法：Rust の単体テスト）。
- **AC-063**: macOS の許可がある時は、process 内のブラウザの許可の報告が無くても通知を送る。Windows の設定が有効なだけでは送らず、許可の報告があった時だけ送る（FR-041。検証方法：Rust の単体テスト）。
- **AC-064**: ページを開いただけ、通知が届いただけでは、ブラウザにも OS にも許可を求めない。ボタンを押すと 1 回だけ求める。OS の許可が拒否済みの時は求めない（FR-039。検証方法：Rust と JS の単体テスト）。実機の確認は AC-NV-1 に含める。
- **AC-065**: プロジェクト B のタスクの状態が変わると、Hub の接続に、B の数と、そのタスクの行だけが届く。変わらない間は何も届かない（FR-043、FR-044。検証方法：Rust の単体テスト）。
- **AC-066**: 渡した一覧に、フォルダーの場所が含まれない。PM の window とシェルが、タスクの行に含まれない（FR-043。検証方法：Rust の単体テスト）。
- **AC-067**: 後からつないだ client には、その時点の全体が届き、以後は、先につないでいた client と同じ差分で同じ一覧になる（FR-044。検証方法：Rust の単体テスト）。
- **AC-074**: 止めた担当の後に始めた担当が終わると、タスクは「止まっている」でなく、終わった担当の状態で出る。どちらかが人を待っている時は、人を待っている方が出る（FR-043。検証方法：Rust の単体テスト）。
- **AC-077**: 上限で待つ担当のタスクは「Stuck」、質問で待つ担当のタスクは「Needs you」、本人が止めたタスクは「Stopped」で届く。動いている担当の課題に判断が登録されると、次の数え直しで「Needs you」に変わり、答えると元に戻る（FR-043。検証方法：Rust の単体テスト）。
- **AC-078**: プロジェクトのページが、一覧だけを受け取り、自分のプロジェクトの答えをまだ受け取っていない間は、「Opening this project…」と出る。つなぎ直した後も同じである。開けない時は、「プロジェクトが見つからない」のページに替わり、理由が出る。ほかのページの「プロジェクトを開く」で失敗した物は、このページの表示を変えない。開いていたプロジェクトが閉じられた時は、「This project is not open」と出る（FR-004。検証方法：画面の単体試験と Playwright）。
- **AC-068**: 頭文字が同じ 2 つのプロジェクトには違う印が出て、頭文字が違うプロジェクトは 1 文字のままになる。本人が選んだ印は変わらない（FR-045。検証方法：frontend のテスト）。
- **AC-069**: 印を保存すると、全ページの一覧にそのプロジェクトの行だけが 1 回届き、設定に残る。ほかの開いているプロジェクトと同じ印は、保存されず理由が返る（FR-045。検証方法：Rust の単体テスト）。
- **AC-071**: 画像を保存すると、設定にその名前が、gwt の置き場に描き直した PNG が残り、全ページの一覧にそのプロジェクトの行だけが 1 回届く。文字の印を選ぶか自動に戻すと、画像は一覧と設定から外れ、写しも消える。PNG でないもの、大きすぎるもの、正方形でないものは、保存せずに理由を返す。（FR-046。検証方法：Rust の単体テスト）
- **AC-072**: リポジトリのアイコンらしい画像が候補に出る。画像でない中身、Git LFS の目印、依存物の置き場の画像、大きすぎる画像は出ない。コミットの無いリポジトリでは 0 件になる。（FR-046。検証方法：Rust の単体テスト）
- **AC-073**: 左の案内のプロジェクトとタスクの行に選んだ画像が出て、読めない時は文字の印に戻る。そのプロジェクトのタブの favicon は画像と状態の色を持ち、画像を選んでいないプロジェクトの favicon は前と同じである。（FR-046。検証方法：frontend のテストとブラウザのテスト）
- **AC-075**: 「Run automatically」がオンの 2 つと、オフの 1 つを開いたまま gwt を終え、起動してホームだけを開くと、オンの 2 つの PM が、間を空けて 1 つずつ、前の会話のまま始まる。オフのプロジェクトは何も始まらず、ホームでオンにすると始まる。gwt の画面がどれも開いていない間は、どれも始まらない。（検証方法：unit、本物の gwt を使った通し）（FR-PW-010）
- **AC-076**: 人が Stop か Continue を選んで閉じたプロジェクトは、gwt を起動してホームを開いても、この続きでは始まらない。その後に開いてから gwt を終えたプロジェクトは始まる。（検証方法：unit）（FR-PW-010）
- **AC-070**: 自動で進めているプロジェクトだけに、列の先頭 3 件が番号の順で付く。PM のエラーは、タスクのエラーと別に届く。全体の PM の状態は、変わった時だけ届く（FR-043、FR-044。検証方法：Rust の単体テスト）。
- **AC-079**: 左の案内で別のプロジェクトを選ぶと、住所とヘッダーの名前がそのプロジェクトに替わり、左の案内の要素は同じ物のまま残る。修飾キーを押した時、新しいタブ、ダウンロードのリンクは、ブラウザに任せる。戻ると前のプロジェクトの、その時の画面に、進むと次のプロジェクトになる。（FR-047。検証方法：frontend のテストとブラウザのテスト）
- **AC-080**: 前のプロジェクトを終えられない時と、次を始められない時は、行き先の住所を 1 回だけ読み込む。違う版の gwt が答えた後に移る時も同じで、戻る時は読み込み直す。（FR-047。検証方法：frontend のテスト）
- **AC-081**: 前のプロジェクトの端末に打ちかけのまま移ると、その後は、前のプロジェクトの接続に何も送られず、送った物の中に前のプロジェクトの window が出てこない。前のプロジェクトの、遅れた答え、描画の予約、見出しと favicon の更新、別のプロジェクトを開く依頼、自動の更新の秒読みは、何も変えない。（FR-048。検証方法：frontend のテストとブラウザのテスト）
- **AC-082**: 前のプロジェクトが body と画面に足した物は消え、ひな形の部品は 1 つずつ、出荷した時の中身で戻る。左の案内が開いている説明は残る。（FR-048。検証方法：frontend のテスト）
- **AC-083**: プロジェクトが window と document に付ける受け口と、くり返す時計は、すべてそのプロジェクトの終わりに外れる。外れない物を足すと検査が落ちる。（FR-049。検証方法：frontend のテスト）
- **AC-085**: ホームとプロジェクトを行き来しても、ページは読み込み直されず、左の案内の行が無い瞬間が出ない。住所、見出し、favicon、接続の数が、行った先の物になる。戻ると、ホームの、その時の画面になる。（FR-047、FR-049。検証方法：frontend のテストとブラウザのテスト）
- **AC-086**: ホームでプロジェクトを続けて 2 つ選んでも、開くのは後の 1 つだけである。プログラムを読み込めない時は、行き先の住所をブラウザで読み込む。（FR-047。検証方法：frontend のテスト）
- **AC-087**: 自動でタスクを始めないプロジェクトに、15 日前に止めたタスク、15 日前に失敗したタスク、今日失敗したタスク、取り込まれた後に担当が異常終了したタスクがある時、「Error」は今日失敗した 1 件だけで、取り込まれたタスクは並ばず、残りは「Stopped」で最近の物ではない。自動で始めるプロジェクトでは、列の記録にある失敗は、いつの物でも「Error」のままになる（FR-051。検証方法：Rust の単体テスト）。
- **AC-088**: 何日も動いた担当が今失敗すると「Error」になり、3 日たつと「Stopped」に変わって、プロジェクトの赤い印も消える（FR-051。検証方法：Rust の単体テスト）。
- **AC-089**: 古いタスクが 98 件あっても、左の案内には並ばず、下の帯の数にも入らない。そのタスクの画面を開くと案内に 1 行出て、画面の言葉は案内と同じ「Stopped」になる（FR-051。検証方法：frontend のテスト）。
- **AC-090**: 3 日より前に止まったか失敗したタスクは、「All」では「Show N from more than 3 days ago」を押すと待っているタスクの後ろに出て、「Active」の件数と一覧に入らず、検索で見つかる。課題の無い仕事のうち、止まった物と 3 日より前に終わった物は、数の付いた 1 行を押すと出て、もう一度押すとしまわれ、前の PM の窓は出ない。担当が 3 日より前から手を止めているタスクも「Active」に入らない。動いている物は、始めた時がいつでも出たままになる（FR-052。検証方法：frontend のテスト）。
- **AC-091**: 「Run automatically」がオフで、6 日前から PM の判断を待つタスクが 39 件ある時、下の帯に「39 wait for the PM」も「Needs attention」も出ない。そのうち 1 件が 1 時間前からなら、待つ数は出る。オンの時は、いつからの物でも出る（FR-052。検証方法：frontend のテスト）。
- **AC-092**: gwt の本体と画面の「3 日」が違う長さになると、試験が落ちる（FR-052。検証方法：Rust の単体テスト）。
- **AC-093**: 1 時間前と 15 日前に失敗した担当がいるまま gwt を開き直すと、1 時間前の方だけが「Error」として左の案内とトレイに出る。始める所で失敗して担当のいないタスクも、最後に試した時が 3 日以内なら「Error」になる（FR-051、FR-052。検証方法：Rust の単体テスト）。
- **AC-084**: その場で移った直後も、自分のプロジェクトの答えが届くまで「This project is not open」が出ない。0.3 秒より早く答えが届く切り替えでは、「Opening this project…」も見えない。開けない理由が届いた時と、開いていたプロジェクトが閉じられた時は出る。（FR-050。検証方法：frontend のテストとブラウザのテスト）

### 2026-12-06 追記: native 実機確認を受け入れ基準として明示（non-behavioral） ＞ 受け入れ基準（原典）

下の基準は既存の義務を同じ内容で写したものである。`(host-verification)` は、実装 PR ではなく対象 OS 実機での人間による確認で満たすことを示す。実施 OS・build の署名 / インストール形態・手順・結果を記録した時点でのみ `[x]` にする。ブラウザ・mock・自動 E2E の成功、および自動実行の `User Verification Result: n/a (autonomous)` は代替にならない。checkout の adhoc 署名 build では macOS の native 通知 positive 表示を証明できない。

- **AC-NV-1**: (host-verification) [SC-016 / T-504 / FR-020, FR-021] 署名済み macOS と installed Windows の実機で、Project の全クライアントが非 focus のとき native / browser 通知が実際に 1 回表示され、該当タブが存在すればクリックで focus、同一プロセスで許可済みクライアントが切断した後の 0 タブ状態ではクリックで per-project URL が新規タブに開く。focus 中タブでの抑止と browser permission 未許可時の degrade も同じ実機で確認し、未対応 platform のリスクを明記する。
- **AC-NV-2**: (host-verification) [SC-015 / T-604 / FR-023, FR-024, FR-025] macOS・Windows・SNI 対応 Linux の実機で、トレイ `Projects ▸` submenu が open 中 + Recent を running / error 数付きで表示し、再構築後も項目クリックで正しい per-project URL が既定ブラウザで開き、error 発生でトレイアイコンが変化して解消で戻る。OS ごとの結果を記録する。
- **AC-NV-3**: (host-verification) [T-904] 上記の tray / 通知シナリオについて、対象 OS ごとの User Verification Result を実ユーザーの回答だけから記録する。表示がブロックされた場合に自動 skip しない。

## 非機能要件

- **NF-001**（原典 NFR-001 isolation）: project-scoped state、terminal input、snapshot、status、projection、migration、close result は ClientScope と Project generation を検証し、別 Project client へ配送・適用しない。
- **NF-002**（原典 NFR-002 local trust boundary）: embedded server の loopback default と same-origin WebSocket/upload checks を維持し、本 SPEC が新設・変更する route、access/control log、notification、tray label に filesystem path や token を露出しない。既存の全 tracing field を一括 redaction する変更は本 SPEC の scope に含めない。
- **NF-003**（原典 NFR-003 event-loop responsiveness）: 本 SPEC が新設する filesystem/repo resolution、Agent cleanup、config I/O、native notification response wait などの unbounded blocking I/O を tao event-loop の project mutation hot path で同期実行せず、非同期完了は captured Project identity で apply する。bounded な pure tray model 構築と OS menu mutation は tao thread で実行してよい。既存 open/switch の同期 I/O 解消は #3170 owner を維持し、その成果を再利用して退行させない。
- **NF-004**（原典 NFR-004 durability）: stable port と session migration の保存は atomic write を用い、明示 CLI port を永続設定へ混入させない。旧 `active_tab_id` は読み取り互換のみとし、新形式へ再保存しない。
- **NF-005**（原典 NFR-005 accessibility and design system）: Hub、project menu、Close Project modal は Operator tokens と共有 modal primitive を使用し、実 link、keyboard focus、Escape、focus return、WAI-ARIA dialog 契約を frontend contract test で固定する。
- **NF-006**（原典 NFR-006 graceful degradation）: tray host、native notification、browser permission、favicon update のいずれかが利用不能でも embedded server と project workspace は継続し、未捕捉例外で主要機能を停止しない。
- **NF-007**（原典 NFR-007 compatibility）: workspace state と Agent process の lifecycle を分離し、起動復元では workspace のみをロードする。旧 browser client の無 scope 接続は Hub として安全に degrade し、暗黙の Project mutation を許可しない。
- **NF-008**（原典 NFR-008 testability）: routing、port selection、tray model、aggregate status、notification arbitration は platform API から分離した pure model として unit test 可能にし、platform integration は狭い adapter で検証する。

## 依存仕様

- project-tab-management（SPEC-2013）: in-page 切替系 UI（US-6, US-9）を本仕様が supersede する。Agent 完了 OS 通知の原契約（US-8）は FR-020 が維持・拡張する。
- tray-only-browser-front-door（SPEC-2920）: トレイメニューを `Projects ▸` submenu の追加で拡張する。ブラウザ自動オープン禁止（FR-012）とミニマル原則を維持する。
- frontend-protocol（SPEC-2012）: broadcast 契約を per-client/per-project スコープへ変更する。
- 参照（原典 Related Artifacts / Baseline）: SPEC-2020（workspace 状態の owner）、SPEC #3170（project open/switch の bounded async API、応答性改善の owner）、Issue #3466（project-store identity 統一、prerequisite）、SPEC #3340 / Issue #3478 / SPEC #3200（notification 入力の typed 状態）、SPEC #3206（notification history UI の委譲先）、Issue #3355（active-project window rail の owner）、Issue #3461（Issue navigation の owner）、Issue #2867（Recent 正規化の既存契約）、Issue #4535（workspace restore と AC-5 裁定）、Issue #4538（URL/Hub UI の owner）、Issue #5219（`--no-tray` 最終ビュー切断後の終了契約の owner）。

## 設計

contracts artifact 要約（詳細は原典コメントを正本とする）:

- project-client-binding（comment 5014630467）: Project Client Binding and Dispatch 契約。Participants、Route and binding、Dispatch targets、Request preconditions、Full-sync postconditions、Runtime generation、Close semantics、Compatibility の各節で、client の per-project bind と scoped dispatch の契約を定義する。
- server-addressing-and-open（comment 5014630624）: Server Addressing and `gwt open` 契約。Participants、Port precedence、Tray lock authority、Project-open command、Failure and compatibility の各節で、port 優先順位と tray lock の権威、`gwt open` の解決契約を定義する。
- project-notification-delivery（comment 5014630817）: Project Notification Delivery 契約。Participants、Transition intent、Client capability、Delivery arbitration、Click behavior、Degradation、Unread acknowledgement、Verification boundary の各節で、通知配送の調停と click 挙動、未読 ACK の契約を定義する。
- project-window-policy（comment 6595738663）: PW1 project-window execution policy 契約（実 merge/base 包含確認済み）。PW1 の policy 保存・receipt・view-set CAS の契約を定義し、末尾に Issue #6682 / ecc127d の delivery trace を含む。

data-model artifact（comment 5014630015）要約: ProjectKey、ClientScope、ClientEntry、ProjectNotificationCapability、ProjectRuntimeIdentity、ProjectRuntimeState、CloseAuthorizationToken、HubStateView、ProjectStateView、AgentAggregate、NotificationIntent、TrayProjectEntry and TrayMenuGeneration、BrowserServerConfig、PersistedSessionState Migration の各エンティティを定義する。詳細は原典コメントを正本とする。

PW1 current delivery trace（原典要約）: source ecc127d3454b289dee742e75fc81a58b92a2a440 / PR #6781 / canonical vrr-77d86f18eba546089b973da7e1da3f0a で 17/17 PASS。merge adf04416c715a8ab616db204d84e97a10d4b1980（2026-11-05T19:56:17Z）、required CI 13/13 SUCCESS、coverage 取得済み。親 AC-PW-001..014 ↔ 子 AC-1..14、親子 T-907..924 を同 ID で対応付ける。14AC/18task evidence map は Issue #6682 の comment 6667919398 に保存される。親 #3287 は OPEN / 旧 FAIL・non-CLEAR / native CLEAR=false を保持する。

## 変更履歴

- v28 r1（2027-01-03、#10023）：FR-043 のプロジェクト一覧に、上部で使う担当の稼働状況を足した。

- v24 r1（2027-01-01、#9910）：左の案内から停止済みの単独作業をしまう例外を明記した（FR-051、FR-052）。

- 2026-12-04: Issue #3287 から転記（version 1, revision 1）
- v2 r1（2026-12-08、#8149）：機能要件 8 行・受け入れ基準 0 行（計 8 行）の文面を、原典（Issue #3287 の spec コメント）の同じ ID の定義の全文に差し替えた。v1 の当該行は、ID は原典と同じだが文面が原典の切り詰め・要約になっていた（条件・識別子・後続の文の欠落）。ID・行末の注記・ほかの節は変更なし。
- v2 r2（2026-12-08、#8149）：原典（Issue #3287 の spec コメント）に ID つきの定義行があるのに仕様に ID も文面も無かった 機能要件 0 行・受け入れ基準 3 行（計 3 行：AC-NV- 系 3）を、原典の ID のまま・原典の文面のまま追記した。同じ系列の並びがあるものはその並びへ、無いものは各節の末尾に原典の節名を小見出しにして置いた。既存の行と ID は変更なし。原典のチェック欄は持ち越していない（追記分のうち原典で未チェックのものは AC-NV-1〜AC-NV-3）。
- v3 r1（2026-12-08、#8149）：原典（Issue #3287 の現行 spec コメント 7456064949・7456065166、2026-12-06）の ID なしの規範的な記述のうち、仕様に無かった 3 箇所を原文のまま足した（2026-10-19 照合節の Issue #4535 AC-5 の読みと coverage 判定の決まり、Issue #4665 境界の末尾 1 文、2026-12-06 追記の `(host-verification)` の定義）。ID つきの行の差し替え・追加は 0 件（転記時に付番した AC-001〜AC-061・NF-001〜NF-008 の 69 行は原典と照合済みで変更なし）。
- v4 r1（2026-12-10、#8149）：設計正本 #7007 で廃止・不採用と決まった機能に関わる要件 3 行に「廃止済み」と明記した（行の全体ではなく、当該の機能に関わる部分が対象）（オーナー裁定 2026-12-10「削除も履歴への分離もせず、廃止済みと明記して仕様に残す」）。対象：FR-002、FR-003、AC-002。文面は変えていない。
- v5 r1（2026-12-22、#8126）FR-010 と AC-006 に連続切断時の再試行と復旧表示の条件を追記。
- v7 r1（2026-12-25）：Issue #3287 の 2026-10-26 の裁定を反映し、通知の許可を求める経路と、タブがある時の配送を FR-039〜FR-042、AC-062〜AC-064 として加えた。
- v6 r1（2026-12-24、#3287）：意味変更。EC-007 に、OS が保存済みの port を予約している場合も別の port へ移ることを加えた。
- v8 r1（2026-12-25、#7007、全体のモックの反映）：全ページの左の案内に出す、プロジェクトとタスクの一覧の渡し方を FR-043・FR-044、AC-065〜AC-067 として加えた。
- v11 r1（2026-12-26、#7007、一覧と左の並びの残り）：意味変更。FR-043 の一覧に、次に始まるタスク、プロジェクトの PM のエラー、全体の PM の状態を足した（AC-070）。
- v9 r1（2026-12-25、#7007、左でプロジェクトを選ぶ形）：意味変更。プロジェクトのリンクを同じタブで開くよう、FR-005・AC-017・AC-035 を改め、FR-016・FR-038 に注記を付けた。
- v10 r1（2026-12-26、全体のモックの反映）：意味変更。左の案内に出すプロジェクトの印の決め方と保存を FR-045、AC-068・AC-069 として加えた。FR-032 に、前に見ていた画面を開く時の URL を足した。
- v11 r2（2026-12-26、#7007）：FR-004 に、フォルダーを開けなかった時の行き先を足した。
- v12 r1（2026-12-26、#7007）：意味変更。メニューバーの 2 項目が開く先を、プロジェクトを足す 1 つの画面にした（FR-037・AC-042・AC-043。中身は specs/gui/first-run-setup.md FR-044）。
- v13 r1（2026-12-26、オーナーの依頼）：意味変更。プロジェクトの印に画像を選べるようにした（FR-046、AC-071〜AC-073）。
- v14 r1（2026-12-26、#7007）：意味変更。プロジェクトが見つからないページから、一覧、開く、ホームの3つへ行けるようにし、サーバーが返すページにも左の案内と下のタブを付けた（FR-004）。
- v15 r1（2026-12-27、#7007）：意味変更。1 つのタスクに担当が複数いた時の状態の決め方（FR-043、AC-074）を足した。
- v16 r1（2026-12-27、オーナー決定）：意味変更。前に開いていたプロジェクトの続きを、ホームだけを開いていても始める FR-PW-010、AC-075・AC-076 を足し、FR-011・FR-PW-001・FR-PW-007 にその例外を書いた。始めるかどうかは「Run automatically」に従う。AC-074 は、同じ日の別の変更が使う。
- v17 r1（2026-12-27、#7007、使う人の目での2回目の通し歩き）：意味変更。タスクの状態に、gwt が自分で続ける待ちを足し、判断が待つ課題を「Needs you」にした（FR-043、AC-077）。
- v18 r1（2026-12-27、#7007）：意味変更。終わったタスクが、左の案内に「Stopped」と残らないようにした（FR-043）。
- v19 r1（2026-12-29、Windows の実機で見つけた事）：意味変更。プロジェクトを開いている間のページを、「開いていない」と出さないようにした（FR-004、AC-078）。
- v20 r1（2026-12-29、オーナーの依頼）：意味変更。別のプロジェクトへ移る時に、ページを読み込み直さず、左の案内を残して中身だけを替えるようにした（FR-047〜FR-049、AC-079〜AC-083）。1 段目はプロジェクト同士で、ホームとの行き来は 2 段目とする。開いているかが分かる前に「This project is not open」と出さないようにした（FR-050、AC-084）。
- v21 r1（2026-12-29、オーナーの依頼）：意味変更。ホームとプロジェクトの間も、読み込み直さずに移るようにした（FR-047、FR-049、AC-085、AC-086）。
- v22 r1（2026-12-31、オーナーの指摘）：意味変更。止めたタスクと、何日も前の失敗を、今のエラーと分け、左の案内には最近の物だけを並べるようにした（FR-043、FR-051、AC-087〜AC-089）。それまでは、しばらく開いていないプロジェクトを開くと、案内が赤い印で埋まった。
- v23 r1（2026-12-31、オーナーの指摘）：意味変更。どの画面も、動いている物、返事を待つ物、3 日以内に終わった物だけを自分から見せる決まりを、1 か所に定め、gwt を開き直しても新しい失敗が古い物にならないようにした（FR-051、FR-052、AC-090〜AC-093）。前の版で左の案内からしまった古い物が、ほかの画面には並んだままだった。
- v25 r1（2026-12-31、#7007）：意味変更。FR-043 の一覧に、終わったタスクの街の数と、タスクの絵に使う記録を足した（中身は specs/gui/task-site.md FR-017〜FR-021）。
- v26 r1（2027-01-01、オーナーの指摘）：意味変更。タスクの画面で、課題の無い止まった仕事を日時に関係なく 1 行にまとめ、前の PM の窓を出さないようにした（FR-052、AC-090）。
- v27 r1（2027-01-02、#9167）：意味変更。左の案内の状態を、画面とコマンドと同じ 1 つの答えから出すようにした（FR-051）。担当のプロセスが無いのに「Running」と出ることも無くした。
