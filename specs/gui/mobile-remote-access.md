---
id: mobile-remote-access
title: モバイルから安全に gwt を操作する — Tailscale 不要・無料の自己ホスト接続
area: gui
version: 3
revision: 1
status: current
depends_on:
  - pm-agent
issues:
  - 6476
supersedes_issues:
  - 6476
---

# モバイルから安全に gwt を操作する — Tailscale 不要・無料の自己ホスト接続

> 転記注記: 原典は Issue #6476 のコメント格納型 SPEC（spec=コメント ID 7397241106 ほか全9部、2026-12-04 再掲版）。原典の FR-001〜FR-010 と AC-1〜AC-10 をそのまま対応づけ、必須 CI 回復の限定 maintenance の AC-MG1〜AC-MG4 を AC-011〜AC-014 へ対応づけた（原典のチェック欄は持ち越さない。原典では AC-1〜AC-10 は全て未達、AC-MG1〜AC-MG4 は確定済み）。状態注記: Issue は OPEN のまま。配送済みなのは未配線の端末認可基盤・端末別 challenge admission・端末 snapshot の保存と復元・自己ホスト接続の文書・承認／失効の保存成功境界・共有 session の dispatch fence・TerminalInput の認可付き runtime queue・狭画面 UI の各 slice と AC-MG の限定互換修復だけであり、runtime 統合・暗号 transport・Direct/NAT／自己ホスト Relay・実機受入は未完。公開前 blocking 受入 B1〜B8（設計節）も全て未証明。

## 目的と対象範囲

ユーザーはモバイル対応の優先実施、Tailscale 不使用、有料サービス不使用、接続方式をユーザーに選ばせない方針を指示した。Tailscale のような仕組みの自前実装も許容した。PC の gwt をスマートフォンから安全に閲覧・操作でき、外出先でも利用可能にすることを定める。#3287 は per-project URL／per-client 状態の owner であり認証・アクセス制御・リモート公開を対象外とし、#2920 も TLS/token 等を対象外として配信済みのため、これらを再実装せず、別の配送・検証境界を持つモバイル接続 owner を新設する。

## 対象外

一般用途 VPN 全機能、独自暗号、Tailscale 製品／アカウントの採用、有料サービス契約、モバイル上での PC 側 CLI/Git/Agent の再実装、#3287 の既配信 per-project URL/Hub/通知の再実装、実機ネットワーク設定の無断変更。

## 用語

- **PC Host**: CLI/Git/Agent/Project の正規実行主体である既存 gwt
- **Mobile Client**: iOS Safari／Android Chrome で共有 Web UI を操作する端末
- **Paired Device**: PC 利用者が明示的に許可し、鍵／資格と失効状態で識別する端末
- **Connection Coordinator**: ペアリング・到達可能 endpoint 交換を担う接続制御。Project/Session の別 owner にはしない
- **Direct Path**: LAN または NAT 越えにより端末同士が直接暗号化通信する経路
- **Self-hosted Relay**: Direct Path が成立しない場合に、暗号化済みデータを中継する自己ホスト可能な構成要素
- **Revoke**: 端末の資格を無効化し、既存接続と再接続による操作を拒否すること

## 振る舞い

- US-1: PC 上の作業をスマートフォンで確認・操作する。PC Host が稼働し端末が認可済みのとき Mobile Client を開くと、同じ Project/Agent/Work の正規状態を表示し、タッチ／IME から操作できる。
- US-2: 自分の端末だけを接続する。未登録／期限切れ／失効端末が操作を試みると、起動・入力・ファイル操作を含む権限付き操作を拒否する。正規ペアリングで許可して再接続すると同じ端末として認証され、PC で失効すると利用できなくなる。
- US-3: 外出先から自動的に接続する。PC とスマートフォンが別ネットワークのとき、利用可能なら Direct Path を選び、直結不可で自己ホスト中継が配置済みなら Relay へ移行する。方式の選択をユーザーに要求しない。経路不成立や中継未配置を接続成功として扱わない。
- US-4: 切断・PC 再起動から戻る。通信が一時切断したとき再接続で権限と Project binding を再検証し、正規 snapshot から復帰する。ブラウザ切断を Agent 停止とみなさない。

Edge cases: 同名端末、鍵／資格の期限切れ・失効・再送、古いペアリング要求、別 Project への横断、同時接続、厳しい NAT／UDP 不可／中継不在、回線切替、長時間バックグラウンド、IME composition、ターミナル出力過多。

## 機能要件

- **FR-001**: 既存 Web UI／共有状態モデル／Project binding を再利用し、Mobile Client に別の Project/Work/Session 台帳を作らない。
- **FR-002**: 狭い画面・タッチ・ソフトキーボード・IME で主要な監視／操作を利用可能にする。PC 側 CLI/Git 実行と既存 owner 認可を維持する。
- **FR-003**: 初回の明示ペアリング、認証済み再接続、端末一覧、失効を提供する。無認証端末に権限付き操作を許可しない。
- **FR-004**: 認証済み暗号化通信を既存標準／ライブラリで構成する。恒久秘密を URL・ログ・共有 Board へ残さない。
- **FR-005**: Tailscale の契約・アプリ・API を依存にせず、有料サービスを必須にしない。自己ホスト構成とその前提を文書化する。
- **FR-006**: LAN／ネットワーク間直接接続／NAT 越え／自己ホスト Relay を適切な順で自動選択し、接続状態・失敗理由を実状態から表示する。
- **FR-007**: Relay は認証・アクセス制御・資源上限を持ち、汎用の公開プロキシや端末の権限昇格経路にしない。中継で平文の操作秘密を扱わない。
- **FR-008**: 切断復帰時に認可と Project binding を再検証し、最新状態を同期する。失効後の既存接続・再接続・再送操作を拒否する。
- **FR-009**: 初期状態のローカル待受を維持し、接続機能を利用者が明示的に有効化する。開発調査のみで PC の FW／ルータや外部サービスを変更しない。
- **FR-010**: 接続制御／transport を既存 domain から分離し、通常 desktop と現行プロトコルの回帰検証を行う。新たな GUI 側 domain writer を作らない。

### #7007 設計項目からの統合（2026-12-05、バッチ B17）

\#7007 のモバイル幅の項目（54）を統合する。本項目はモック段階の成立条件として定められたものだが、モバイル幅での見せ方の確定として本仕様が持つ（項目253のモバイル体験の基準はバッチ B18 で本仕様へ統合される）。

- **FR-011**: 主要画面はスマートフォン幅（約390px、360〜430px の範囲）でも「読める・操作できる」形にする。デスクトップ表示は従来どおりとし、モバイル側の調整は media query で閉じる（#7007 項目54）
- **FR-012**: モバイル幅での見せ方は次のとおりとする。(1) 共通ヘッダーは1段とし、判断待ちと通知、その画面の操作だけを置く。(2) ホームのチャットは会話と判断カードを全幅で読み、入力欄と送信ボタンを幅内に収める。(3) 左の案内を隠し、代わりに画面の下に5つのタブ（ホーム・判断待ち・課題・Monitor・その他）を置く。その他（More）から全部の画面へ移動できるようにする（移動手段を消したままにしない。中身は gui-full-refresh の FR-009）。(4) 一覧・表（プロジェクト一覧、環境変数の表、アカウントのプール等）は横溢れさせず、一覧はカード状に積み、表は横スクロール＋先頭列を固定して意味が分かる形にする。(5) ウィザード（アカウント追加・初回セットアップ・エージェント起動）はステップ表示を上部の横並びに置き、ボタン行を幅内に収める。(6) 台帳・設定画面の行はテキストを全幅にして操作要素を下に回し、アバター・特性・ボタンを潰さない（#7007 項目54）

### #7007 設計項目からの統合（2026-12-05、バッチ B18）

- **FR-013**: モバイルでの体験そのものの物差しは Muse のモバイルアプリに置く。対象は主にホームのチャット体験（会話の読み味、判断カードの扱い、入力欄と送信の振る舞い、応答の流れ）と、それに準じる主要画面の操作感とする。FR-011・FR-012 のモバイル幅のレイアウト規定は、崩れないための下限として維持する（#7007 項目253）

## 受け入れ基準

- **AC-001**: 共有モデル由来のモバイル表示が iOS Safari／Android Chrome で使用でき、desktop 回帰がない（未達）。
- **AC-002**: タッチ・IME・キーボード表示時の主要操作と継続 terminal 出力を実機で検証する（未達）。
- **AC-003**: 明示ペアリング／認証済み再接続／端末識別／失効と、その negative cases を自動試験と実機で証明する（未達）。
- **AC-004**: 暗号化と認可を迂回する経路がなく、無認証・別 Project・期限切れ・失効・再送操作を拒否する（未達）。
- **AC-005**: Tailscale 依存と有料サービス必須依存がなく、自己ホスト手順・中継の公衆到達性／配置条件を記録する（未達）。
- **AC-006**: LAN／外出先 Direct Path／直結不可時の自己ホスト Relay を別証拠で検証し、利用者が方式を選ばず経路を切り替えられる（未達）。
- **AC-007**: Relay の認証／アクセス制御／資源上限と、盗聴・未認可利用・汎用 proxy 化の拒否を試験する（未達）。
- **AC-008**: 回線切替／切断／PC 再起動後に認可と Project binding を再確立し、Agent/Work/履歴の正本を維持する（未達）。
- **AC-009**: 既定 local 待受と明示的な機能有効化を維持し、調査時に外部課金／登録／FW・ルータ変更を行わない（未達）。
- **AC-010**: 通常 canonical 検証、lint、実 headed 両 theme、desktop 回帰、CI/coverage と通常配送を完了し、未検証実機条件は未検証のまま記録する（未達）。

必須 CI 回復の限定 maintenance（2026-10-27 PM 裁定。#3431 の AC-A5/A7 と I4975-10/12 を source-contract anchor として bundled-required で明示コピーしたもの）:

- **AC-011**: 実 Linux Git 2.56.0 の同 head/baseline・最初の stderr と metadata 診断、既 Git 挙動の比較を保存し、classification 欠落→cache 未登録→追加 spawn の因果を既実経路で確認する。既実施診断／検証は重複投入せず再利用できる根拠を示す（原典 AC-MG1）。
- **AC-012**: 同一の壊れた .git metadata fingerprint のままでは 2 回目の追加 Git spawn を行わず、診断が同一で、既存の .git 行／修正候補表示を保持する。元 count/negative/assert/timeout／閾値を緩和しない（原典 AC-MG2）。
- **AC-013**: 実 metadata 修復・fingerprint 変化後は失敗 fence を解除して正常起動し、正常 repo や一過性 process/deadline/network 失敗を恒久 cache する false hit を生まない（原典 AC-MG3）。
- **AC-014**: 変更分類・既 broken-pointer/repair・PM/Monitor 関連の正負回帰、同 head の通常 canonical／required CI／scoped coverage／base 包含を証拠付きで通す。修復前の raw FAIL を保持し、無変更 Rust rerun で根因修復としない（原典 AC-MG4）。

原典の成功基準（2026-12-08 の照合で追加）:

- **AC-017**: iOS Safari/Android Chromeの実機でペアリング・監視・入力・切断復帰・失効を確認し、証拠を保存する。（原典 成功基準、元は ID なし、転記時に付番）
- **AC-018**: LANと別ネットワークを区別して計測し、Direct PathとRelay fallbackを別々に証明する。自動NAT試験と実機試験を混同しない。（原典 成功基準、元は ID なし、転記時に付番）
- **AC-019**: 未登録/期限切れ/失効/別Project操作/再送を拒否する自動試験が通る。（原典 成功基準、元は ID なし、転記時に付番）
- **AC-020**: 既存desktop/Project binding/Session lifecycleが回帰せず、通常のcanonical検証・lint・CI・coverageを通す。（原典 成功基準、元は ID なし、転記時に付番）
- **AC-021**: 有料サービスやTailscaleアプリなしで再現可能な自己ホスト手順を用意する。任意のネットワークで中継なし接続が必ず成立するとは表現しない。（原典 成功基準、元は ID なし、転記時に付番）

### #7007 設計項目からの統合（2026-12-05、バッチ B17）

- **AC-015**: スマートフォン幅（390px、および 360px／430px）で主要画面が横溢れなく表示され、1段のヘッダー・画面の下の5つのタブと More のシート・一覧のカード化と表の横スクロール＋先頭列固定・ウィザードのステップ表示とボタン行が幅内に収まり、主要操作が成立する。（検証方法：モバイル幅での表示確認）（#7007 項目54）

### #7007 設計項目からの統合（2026-12-05、バッチ B18）

- **AC-016**: モバイル幅で主要画面が幅に収まっていること（AC-015）に加え、ホームのチャット体験と主要画面の操作感が Muse のモバイルアプリと並べて遜色のない体験になっている。（検証方法：モバイル実機での比較確認）（#7007 項目253）

## 非機能要件

なし（原典に非機能要件の節はない。原典の成功基準 5 項目は AC-017〜AC-021 に転記した）。

## 依存仕様

- pm-agent（Bundle-with: #3431。ただし本関係は AC-010 に必要な CI 回復だけを bundled-required として明示コピーするもので、#3431 の ECR/claim・別 Work の実行権限・親完了 fanout は取得しない）
- 関連（再実装しない）: #3287（per-project URL／per-client 状態）、#2920（browser front door）、#2012（WebSocket／FrontendEvent／BackendEvent 契約）、#5016（共有状態モデル／プル描画）、#4735（Project runtime ownership）

## 設計

- PM default ruling（override available）: 一般用途 VPN 全体ではなく、既存 gwt の共有 Web UI と PC 側実行主体に接続する gwt 専用の仕組みを先に実装する。既存標準・ライブラリによる暗号化、端末ペアリング、NAT 越え、自己ホスト中継を使う。方式選定は PM／実装側で行う。
- PM default ruling（override available）: 有料クラウド、サブスクリプション、Tailscale アカウント／アプリを必須にしない。外部常設中継を無料と仮定しない。中継が必要な環境は自己ホスト可能とし、公衆到達性・配置条件を明示する。課金契約、外部サービス登録、実機 FW／ルータ設定変更はこの開発指示では実行しない。
- 統合設計（T-002c、2026-10-31）の責務分離: (1) Git/CLI/PTY/Project/Session/Work の実行は PC Host だけが行い、enable／承認／失効は PC ローカル制御面だけが行う（remote message から PC 承認 command を構築不能にする）。(2) 運用者管理 HTTPS client origin と signaling coordinator は trusted TCB とし、PC はそこへ外向き接続する。既 local /ws へ転送しない。(3) 端末秘密鍵は信頼 origin 内に置き、PC 承認が端末公開鍵・Project と実 peer を固定する（DTLS fingerprint 検証、Host の single-use invite と同一 connection の相互対応）。(4) ICE/DTLS/SCTP は標準 library とし、経路選定は実 selected candidate から自動判定する。任意 URL fetch や汎用 TCP proxy を持たない。(5) snapshot／terminal 出力も PC が認可してから配送し、client は既共有 model を描画する。(6) TerminalInput だけが既 immutable request→foreground FIFO→実 PTY の経路を通り、Host が唯一の副作用主体である。(7) TURN は暗号 payload の中継に留め、JS/signaling／操作実行の authority にしない。(8) 復帰は再認証＋正規 snapshot とし、共有 UI に別台帳を作らない。ACK 不明操作を自動再送しない。
- 公開前 blocking 受入（B1〜B8、全て未証明。原典 T-002c の表「ID / 親AC／正常系と拒否系の両方を必要とする証拠／診断・復旧経路」を行ごとに原文で転記）:
  - B1 / AC-3/4/9: 正規HTTPS/Origin/Host/PC承認と実peer bindingで接続。同名別鍵/別Host/Project/両fingerprint差替え/他connection challenge/期限/再送を拒否（診断・復旧経路: 接続stateと理由code、PCでpair取消/失効→新invite→再pair。認証/証明書確認を無効化しない）
  - B2 / AC-1/3/4/8: 認可済み同Project snapshot/output。未認証/他Project/失効後の新規read配送0、queued outputも失効で破棄（診断・復旧経路: Project binding/認証state表示、再認証+snapshot再同期。local /ws fallbackなし）
  - B3 / AC-2/3/4/8: 実DataChannel→既queue→実PTY入力と結果。同時queue後失効/期限/切断/foreign window/replay/payload差替えは副作用0。許可外Frontend拒否（診断・復旧経路: PC revoke/disable、client close、unknown結果表示。ACK不明の自動再送なし）
  - B4 / AC-3/8/9: PCだけenable/承認/revoke、private保存→ACK、保存失敗disable、再起動new epoch/disabled、storage破損拒否（診断・復旧経路: 元I/O原因とdisabledを表示、同RAM再保存後にPC明示enable。snapshot欠損以外を空state扱いしない）
  - B5 / AC-4/7/9: parser/message/queue/connection/rate上限到達の拒否とcleanup、正当な範囲内操作は許可、slow client/floodでもPC失効操作を阻害しない、秘密log0（診断・復旧経路: Capacity/TooLarge/RateLimited等の理由code、該当peer切断/期限後回復。基準/timeoutを緩めない）
  - B6 / AC-5/6/7: LAN Direct・別NW Direct・強制TURNを別実測。自己host短命資格/allocation/帯域/禁止宛先、資格失効・relay無し・UDP遮断TCP/TLS失敗を正確表示（診断・復旧経路: 運用者管理endpointの復旧/配置確認。無料公衆基盤や任意環境での成功を仮定しない）
  - B7 / AC-1/2/3/6/8: 実iOS Safari/Android Chrome各々のpair/入力/IME/出力/失効/復帰と各Direct/Relay。desktop/既Project/Session/Work不変、実headed両theme/errors0（診断・復旧経路: 非対応・失敗を表示し未検証を残す。Chromium幅変更を実機PASSへ拡張しない）
  - B8 / AC-4/10: 変更された実transport/PC制御/配信/signaling/read/input境界の独立security review、canonical/lint/required CI/scoped coverage/base包含（診断・復旧経路: 指摘を同owner内で修復→再RED/GREEN/再review。設計reviewだけで公開を許可しない）
  - B1〜B5を満たす隔離LAN sliceは非公開・実験条件でのみ検証する。B6/B7と公開前独立reviewまで満たすまでは実用remote対応/親全体完了として提供・表示しない。外部配置/credential/FW変更が必要になった地点では既承認境界を超えて実行せず、必要条件と未実施理由を具体的にhandoffする。
- 限定 maintenance の限定 scope: `crates/gwt-git/src/repository/git_health.rs::record_metadata_failure` の当該 metadata error 分類 1 項目だけを互換追加し、既 broken-pointer metadata fingerprint fence と実 metadata 修復後の正常起動を回帰確認する。一般の PM/Git cache、launch authority、ownership、timeout、永続 state の設計変更は含めない。ユーザー repo の .git/config を自動修復しない。この maintenance の PASS で実用モバイルまたは #3431 全体の完了を主張しない。

## 変更履歴

- v1 r1（2026-12-04）: 初版。Issue #6476（コメント格納型 SPEC、全9部）から転記。原典 FR-001〜FR-010 と AC-1〜AC-10 をそのまま対応づけ、AC-MG1〜AC-MG4 を AC-011〜AC-014 へ対応づけた。
- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B17 として、項目54 を統合し、FR-011・FR-012・AC-015 を追記した。対応表は specs/MIGRATION.md を参照。
- v1 r3（2026-12-05）：#7007 設計項目の変換バッチ B18 として、項目253（モバイル体験の基準は Muse アプリと同等とする）を統合し、FR-013・AC-016 を追記した。対応表は specs/MIGRATION.md を参照。
- v2 r1（2026-12-08、#8149）：原典（Issue #6476 のコメント格納型 SPEC、全 9 部、コメント 7442567616〜7442569974）と照合し直した。原典の「成功基準」5 項目が仕様に無かったため AC-017〜AC-021 として原文で足し、非機能要件の注記を合わせた。設計の「公開前 blocking 受入（B1〜B8）」を要約から原典の表 8 行と直後の段落の原文へ差し替えた。差し替えた要件・受け入れ基準は無い。
- v3 r1（2026-12-25、#7007、全体のモックの反映）：FR-012・AC-015 の、2段のヘッダーと上部の横スクロールタブを、1段のヘッダーと画面の下の5つのタブに改めた。
