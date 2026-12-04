---
id: per-project-supervisor-isolation
title: pane / session 監督のプロジェクト単位プロセス分離
area: core
version: 1
revision: 1
status: current
depends_on: []
issues:
  - 4735
supersedes_issues:
  - 4735
---

# pane / session 監督のプロジェクト単位プロセス分離

> 転記注記: 原典は Issue #4735 のコメント格納型 SPEC（コメント ID 6562243344）。FR-001〜FR-016・FR-016a／FR-016b／FR-016c・AS-01〜AS-11 は原典 ID を保持し、原典 AC-1〜AC-9 を AC-001〜AC-009 へ対応づけた（原典のチェック欄は持ち越さない）。Issue #7619 節の要件は原典で番号なしの「FR」と記されていたため転記時に FR-017 を付番した（MIGRATION.md の付番対応表に記録。内容・確定状態は変えない）。子 Issue 節（#5113・#6934・#7015・#6767・#6992・#6946・#7619）の受け入れは各 owner Issue が保持する。原典の成功基準は設計節へ転記した。前提補正（原典の 2026-09-28 実装前調査）: 現在の Issue Monitor worker/authority は既に gwtd daemon が所有する。GUI AppRuntime に残る pane/PTY と Session launch/capability を既存 daemon のプロジェクト所有境界へ移し、supervisor と既存 daemon に同じ資源を二重所有させない。状態注記: Issue は open のまま。本体の配送は PR #6608 で 2026-11-01 に develop へマージされたが、親の正式な独立受入は未完として Issue は open を維持している。原典の Dependencies は Blocked-by: #6622（未転記）。

## 目的と対象範囲

gwt は 1 台のマシンで複数プロジェクトを同時に開くが、pane / session / Issue Monitor の監督はすべて 1 つの GWT host プロセスが持っている。この構造の実害として、観測面がプロジェクト単位に切れていないために「マシン全体の面をプロジェクトの欠陥と読む」誤診が繰り返され（2026-09-27／09-28 の PM 誤診 3 件）、さらに 1 プロジェクトの飽和・ハングが host プロセス全体を止めて他プロジェクトの pane も応答しなくなる。本仕様は、プロジェクト 1 つ分の監督を子プロセス（supervisor）へ分離し、blast radius をプロジェクト単位に限定する。「分離」は所有権の分離であってメモリ空間の節約ではない。合計メモリはむしろ増える見込みであり、受入は隔離の成否で置く。

## 対象外

- 合計メモリの削減。本仕様はプロセスを増やすので合計は増える見込みであり、メモリ増加を失敗と判定しない
- agent 本体のプロセス設計（既に子プロセスとして分離済み）
- index の分離（既に repo-hash 単位）
- 検証 lease の設計変更（既にファイルベースでマシン全体直列。supervisor 化後も取得経路は変えない）
- 艦隊管理 UI そのもの。孤児 supervisor の回収は本仕様の範囲だが、pane / プロセス / Monitor 行の一括棚卸しは #4179 の範囲であり重複させない
- `ps` による誤診の解消。`ps` はマシン全体の面であり gwt が制御できない。AC-004 は gwt が制御できる 2 経路に限る

## 用語

- **host**: 現行の単一プロセス。GUI・トレイ・pane・session・Issue Monitor をすべて持つ
- **supervisor**: 本仕様で新設する、プロジェクト 1 つ分の pane / session / Issue Monitor を監督する子プロセス
- **横断 UI**: プロジェクト選択、集約ステータス、Projects submenu など、複数プロジェクトをまたぐ UI
- **隔離**: 1 プロジェクトの supervisor が飽和・停止しても、他プロジェクトの pane と横断 UI が動き続けること
- **孤児 supervisor**: 対応するプロジェクトが閉じられた後も生存している supervisor

## 振る舞い

- **AS-01**（他プロジェクトの飽和に巻き込まれない）: プロジェクト A と B を開いているとき、A の supervisor が重い検証で飽和しても、B の pane は応答し続け、B の Issue Monitor はスキャンを続ける。
- **AS-02**（他プロジェクトの停止に巻き込まれない）: プロジェクト A と B を開いているとき、A の supervisor が kill されても、B の session は host_dead にならず、横断 UI は A だけを degraded 表示にする。
- **AS-03**（観測面がプロジェクト単位で読める）: 複数プロジェクトでエラーが記録されているとき、`errors.list` を project_root で絞り込むと他プロジェクト由来の行が混ざらない。`issue.monitor.status` の last_error も同様に他プロジェクト由来を返さない。
- **AS-04**（孤児 supervisor を回収できる）: プロジェクトを閉じたが supervisor が生存しているとき、横断 UI からその状態を観測でき、孤児として表示され、回収でき、回収理由が errors.list から読める。
- **AS-05**（#5113）: 複数の gated pane を起動し一部を閉じると、閉じた pane の gate/tree が終了し、残る gate 数が残る live pane 数と一致する。復元経路でも同じである。自然終了では gate が agent の終了状態を伝え、残る子孫も回収する。
- **AS-06**（#7015）: failed Starting placeholder と live agent が 1 つあるとき、drain を塞ぐのは live agent だけである。それが終われば通常の連続 quiet 観測と grace が適用される。
- **AS-07**（#6767）: reader が READY の後・最終 quota 通知の前に停まっているとき、確認済みの exit があっても reader 完了まで当該 pane を正確に保持する。reader を解放すると Waiting と元の provider 会話が保たれる。
- **AS-08**（#6992）: live owner が繰り返しタイムアウトすると Wedged になり、診断成果物が自動保存される。キャンセルでは再起動を送らない。確認すると診断の後に、捕捉した一致する daemon だけを止め、既存 supervisor が後継を起動する。回復済み・交代済みの owner が古い確認で kill されることはない。
- **AS-09**（#6946）: live provider と GUI 管理 owner が 1 つあるとき、明示 Quit で GUI が終了し、owner が drain され、provider が回収される。接続中の GUI が 2 つある場合、Standalone owner、通常の切断は既存の寿命規則を保つ。
- **AS-10**（#6946）: 完了した initializer が保留中の間に Quit しても、新しく復元された runtime を継承しない。subscriber の最初の resolver barrier で Quit しても、応答可能な既存の GUI 管理 Continue owner は解放される。通常の stop、他の接続中 GUI、Standalone owner は既存規則を保つ。
- **AS-11**（#6946）: A が Quit しても B が接続中のままなら、B が後で通常切断（C への交代後を含む）しても Quit drain を継承しない。Quit した GUI 自身の background lease の detach は drain を許可する。ブロックされた初期 resolver が bounded fallback を妨げない。通知予算の間に最初は到達不能で後に公開された pending endpoint は認証済み Quit を受け取る。

## 機能要件

- **FR-001**: 1 プロジェクトにつき supervisor を 1 つ起動し、pane の生成・監視・終了、session レジストリ、Issue Monitor のスキャンと claim をそこへ移す。
- **FR-002**: `pane.*` / `issue.monitor.*` の JSON operation の外形（パラメータと戻り値の形）を変更しない。呼び出し側は分離を意識しない。
- **FR-003**: GUI・トレイ・横断 UI・プロジェクト選択・更新配布は単一プロセスに残す。
- **FR-004**: エラーの scope は project / host / unknown の 3 値。project 行は target.project_root を持つ。真にマシン全体の事象は host、帰属不明は unknown として保持し、推測で project へ割り当てない。errors.list の既定は project 行のみで、project_root 指定時は一致する project 行のみ返す。host / unknown は scope の明示指定時のみ返し、scope=all で全件を取得できる。
- **FR-005**: `issue.monitor.status` の `last_error` は他プロジェクト由来の行を返さない。返す場合は `project_root` を同梱する。
- **FR-006**: supervisor が停止した場合、GUI はそのプロジェクトのみを degraded 表示にし、他プロジェクトと横断 UI は動作を継続する。
- **FR-007**: supervisor はプロジェクトを開いている間だけ生存する。孤児化した場合は検出・回収できる。
- **FR-008**: agent 本体（既に子プロセス）、index（既に repo-hash 単位）、検証 lease（既にファイルベースでマシン全体直列）の設計は変更しない。
- **FR-009**: `errors.list` の既定は「呼び出したプロジェクトの project 行のみ」である。project の同一性は repo-hash で判定し、そのプロジェクトに属する全 worktree（PM worktree、`Workbench/<repo>`、`work/issue-*` を含む）を 1 回の呼び出しで横断する。他プロジェクトの project 行を見たい場合は `project_root` を明示する。
- **FR-010**（#5113）: pane.close、GUI の window close、agent の自然終了後に、該当 pane の PTY start-gate と所有する子孫（shell / agent）および ConPTY を数秒以内に回収する。起動時に復元した pane にも同じ契約を適用する。他 pane の生存と公開 pane operation 外形、既存 Session/generation authority を維持する。
- **FR-011**（#6934）: Failed exact runtime retirement は設定可能な timeout（既定 30 秒）の後に 1 回だけ自動再試行を受け、無関係な稼働中 pane を閉じない。1 つの retirement を照合中の認証済み owner は GUI presence 接続を保つ。実際の shutdown は drain 完了まで cleanup authority を保持する。回復不能な exact cleanup はループせず 1 件の needs_human 診断を報告する。
- **FR-012**（#6934）: connection-refused の private endpoint は 1 回だけ再解決し、project・PID・プロセス birth・host instance が一致する場合だけ再試行する。曖昧な sent/timeout 結果は別 owner へ再生しない。繰り返されるキャッシュ済み launch 失敗は ERROR ログ行を繰り返し出さない。
- **FR-013**（#7015）: update drain は認証済み owner-backed pane と pending physical launch を観測する。owner runtime も pending launch も無い保存済み GUI 行は drain を無期限に塞げない。同期 launch または restore queue の拒否は、その placeholder を Error へ遷移させ、ローカルの launch 予約を消す。稼働中の owner プロセスと正当な pending launch は保護される。
- **FR-014**（#6767）: 物理プロセスの exit は即時に観測・永続化するが、不可逆な exit 分類・registry 除去・session cleanup は output reader の drain 完了まで遅らせる。exit 0 での最終 provider quota 通知は同じ会話を Waiting として保持する。明示 close が優先され、clean exit・診断回復・子孫回収は既存契約を保つ。
- **FR-015**（#6992）: 同一 live owner identity への Health timeout が 3 回連続すると Wedged となり、Degraded と区別される。回復・他のエラー・identity 変更で streak はリセットされる。検出時に GUI host は signal を送る前に bounded stack・直近の terminal-delivery 警告・CPU 時間の観測を保存する。再起動は明示的なユーザー確認、正確な PID/start identity の再検証、SIGTERM の grace、その後の必要に応じた SIGKILL を要し、応答しない SIGTERM は記録される。自動 kill は許可されない。
- **FR-016**（#6946）: 明示 Quit は、同期 queue 配送や dispatch 保守より前に GUI exit backstop を arm する。認証済み GUI presence 接続が明示 Quit と通常の切断を区別する。その最後の GUI 管理 lease は、未完了の Continue work があっても協調的な owner shutdown を開始する。他の接続中 GUI と Standalone owner は保護される。通常の切断は reconnect grace を保つ。応答しない owner の強制終了は FR-015 が統治し、本変更は自動 kill を追加しない。
- **FR-016a**（#6946）: Bootstrap は、GUI runtime が所有権を取る前に shell や登録済み PM を物理的に復元してはならない。保存された Continue work はその引継ぎの直後に（browser を待たずに）自動で再開する。最初の接続前に明示 Quit を受けた subscriber は、既存の一致する owner へ bounded な認証済み通知を 1 回だけ行う。その通知の間に daemon を ensure、spawn、scan、kill してはならない。
- **FR-016b**（#6946）: 明示 Quit は認証済み GUI instance の lease 群に属する。別の GUI が後で通常切断したり接続を置き換えたりしても、Continue や reconnect grace を上書きしない。Quit した GUI 自身の background lease は、その GUI の協調 drain を許可する。GUI instance ID は lease 群を識別するもので認証権限ではない。ID を持たない旧 client は独立接続のままである。
- **FR-016c**（#6946）: endpoint discovery はキャンセルをブロックしたり既存の Quit 通知 deadline を破ったりしてはならない。Quit 配送前に新しい GUI ensure work を止め、その deadline の中で existing-only discovery を再試行して、配送中に公開された pending endpoint を含める。owner の作成、プロセスの scan、応答しない owner の kill、exit backstop の延長はしない。bounded な配送 deadline を超えて到達不能な owner は FR-015 の fail-closed 境界を保つ。
- **FR-017**（#7619。元は番号なし、転記時に付番）: SIGTERM や最後の認証済み GUI からの Quit では従来の exact drain を実行する。再試行済みで `needs_human` の retirement だけが残る場合、対象と照合用の識別情報をプロジェクト領域に永続化して owner の終了を許可する。次の owner は記録上の識別情報を読み取り専用で再照合し、未確認の対象への明示的な終了シグナルは送らず、旧プロセスの識別情報から終了権限を復元しない。更新時には Issue #7541 の旧 daemon 退役から同じ drain を使う。

## 受け入れ基準

- **AC-001**: 1 プロジェクト 1 supervisor が起動し、pane・session・Issue Monitor の監督がそこへ移っている。`pane.*` / `issue.monitor.*` の JSON operation 外形は変わっていない（検証方法：原典 AC-1、FR-001 / FR-002）。
- **AC-002**: 1 プロジェクトの supervisor を飽和させる自動試験があり、他プロジェクトの pane 応答時間が劣化しないことを固定している（検証方法：原典 AC-2、AS-01）。
- **AC-003**: 1 プロジェクトの supervisor を kill する自動試験があり、他プロジェクトの session が `host_dead` にならないことを固定している（検証方法：原典 AC-3、AS-02）。
- **AC-004**: エラーは project / host / unknown を明示する。project 行は target.project_root を持つ。errors.list の既定と project_root 絞り込みには host/unknown を含めず、明示指定時だけ返す。過去の帰属不明行を推測で project に割り当てない。issue.monitor.status の last_error が他プロジェクト由来の行を返さない（検証方法：原典 AC-4、FR-004 / FR-005）。
- **AC-005**: supervisor が停止したとき、GUI が該当プロジェクトのみを degraded 表示にし、他プロジェクトと横断 UI が動作を継続することを試験で固定している（検証方法：原典 AC-5、FR-006）。
- **AC-006**: 孤児 supervisor を横断 UI から観測・回収でき、回収理由が `errors.list` から読める（検証方法：原典 AC-6、FR-007）。
- **AC-007**: `cargo test -p gwt-core -p gwt --all-features` と `cargo clippy --workspace --all-targets --all-features -- -D warnings` が PASS する（検証方法：原典 AC-7）。
- **AC-008**: `errors.list` を引数なしで呼ぶと、呼び出したプロジェクトの project 行だけが返る。同一 repo-hash に属する全 worktree（PM worktree / `Workbench/<repo>` / `work/issue-*`）の行が 1 回の呼び出しで揃い、他プロジェクトの行は含まれない。`project_root` 明示時の挙動は AC-004 のまま変えない（検証方法：原典 AC-8、FR-009）。
- **AC-009**: #5113 の close/natural exit/restored pane の gate/tree 回収と live pane/gate 数の一致を Windows 実プロセス回帰試験で固定し、検証・配送証跡を記録する（検証方法：原典 AC-9、FR-010 / AS-05）。

## 非機能要件

なし（原典に独立した非機能要件の節はない。メモリに関する成功基準は設計節に記録する）。

## 依存仕様

なし。

関連する既存 Issue: Concern #4234 / #4406（`symptom_measurement` と `verification_predicate` を本仕様の受入にそのまま使う）、#4179（PM の実装エージェント艦隊管理。孤児回収の範囲境界）、#4540（集約ステータス。横断 UI の集約元が supervisor 群になる）、子 Issue 節の owner（#5113・#6934・#7015・#6767・#6992・#6946・#7619）、Blocked-by: #6622（未転記）。

## 設計

原典の成功基準: 1 プロジェクトを飽和させても他プロジェクトの pane 応答時間が劣化しないこと（AS-01 を自動試験で固定）。1 プロジェクトの supervisor を kill しても他プロジェクトの session が `host_dead` にならないこと（AS-02 を自動試験で固定）。Concern #4234 の `symptom_measurement`（`vmmap -summary` の Physical footprint）に対する `verification_predicate` `footprint_gib <= 4` を分離後に満たすこと。2026-09-28 に PM が 3 回繰り返した誤診経路のうち、gwt が制御できる 2 つ（`errors.list` / `last_error`）が塞がれること。

FR-009 / AC-008 の一次証跡（2026-09-30 実測）: 既定（params なし）の errors.list は scope:"project" のみ 15,836 件を返し AC-004 は充足していたが、呼び出し元プロジェクトへ絞られていないため、自プロジェクトの行が他プロジェクトの行に埋もれた。repo-hash 単位で横断する呼び出しが存在しなかったことが FR-009 の追加理由である。

配送の記録（原典）: 最終配送は PR #6608（2026-11-01、develop へマージ）。AC-009 の Windows 実プロセス要件は同 PR の Windows CI で確認された。親の限定された独立相関・正式受入は残件であり、Issue は open のままである。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #4735 から転記（#8148 第12弾）。
...[truncated 5576 chars]