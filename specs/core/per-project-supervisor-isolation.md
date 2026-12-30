---
id: per-project-supervisor-isolation
title: pane / session 監督のプロジェクト単位プロセス分離
area: core
version: 6
revision: 1
status: current
depends_on: []
issues:
  - 4735
supersedes_issues:
  - 4735
---

# pane / session 監督のプロジェクト単位プロセス分離

> 転記注記: 原典は Issue #4735 のコメント格納型 SPEC（コメント ID 6562243344）。FR-001〜FR-016・FR-016a／FR-016b／FR-016c・AS-01〜AS-11 は原典 ID を保持し、原典 AC-1〜AC-9 を AC-001〜AC-009 へ対応づけた（原典のチェック欄は持ち越さない）。Issue #7619 節の要件は原典で番号なしの「FR」と記されていたため転記時に FR-017 を付番した（MIGRATION.md の付番対応表に記録。内容・確定状態は変えない）。同じ節の ID なしの「受け入れシナリオ」と「更新時には…」の箇条は、v3 r1 で AS-12・FR-018 を付番して原文のまま収録した（MIGRATION.md の付番対応表には未記載）。子 Issue 節（#5113・#6934・#7015・#6767・#6992・#6946・#7619）の受け入れは各 owner Issue が保持する。原典の成功基準は設計節へ転記した。前提補正（原典の 2026-09-28 実装前調査）: 現在の Issue Monitor worker/authority は既に gwtd daemon が所有する。GUI AppRuntime に残る pane/PTY と Session launch/capability を既存 daemon のプロジェクト所有境界へ移し、supervisor と既存 daemon に同じ資源を二重所有させない。状態注記: Issue は open のまま。本体の配送は PR #6608 で 2026-11-01 に develop へマージされたが、親の正式な独立受入は未完として Issue は open を維持している。原典の Dependencies は Blocked-by: #6622（未転記）。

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
- **AS-06**（#7015）: With failed Starting placeholders and one live agent, only the live agent blocks drain. Once it ends, the normal consecutive quiet observations and grace permit apply. Direct owner Issue #7015 records AC-1 unit proof, AC-2 real update log proof, and AC-3 source cleanup independently; no unit result substitutes for real update application.
- **AS-07**（#6767）: With the reader parked after READY and before the final quota notice, a confirmed exit must retain the exact pane until reader completion. Releasing the reader preserves Waiting and the original provider conversation. Direct execution owner Issue #6767 records deterministic ordering, Linux ordinary/coverage evidence and develop delivery.
- **AS-08**（#6992）: A live owner that times out repeatedly becomes Wedged; diagnostic artifacts are saved automatically. Cancel sends no restart. Confirm stops only the captured matching daemon after diagnostics; the existing supervisor starts its replacement. A recovered or replaced owner is never killed by stale confirmation. Primary direct execution owner: Issue #6992 (PM Board cde5f408-42ea).
- **AS-09**（#6946）: With a live provider and one GUI-managed owner, explicit Quit terminates the GUI, drains the owner and reaps its provider. Two connected GUIs, Standalone owners and ordinary disconnect retain their existing lifetime rules. Direct owner Issue #6946 records acceptance and delivery independently.
- **AS-10**（#6946）: Quit while a completed initializer is still pending must not inherit a newly restored runtime. Quit at the subscriber's first resolver barrier must still release a responsive existing GUI-managed Continue owner. Ordinary stop, other connected GUIs and Standalone owners retain their existing rules. Unreachable owners retain the FR-015 recovery boundary.
- **AS-11**（#6946）: A が Quit しても B が接続中のままなら、B が後で通常切断（C への交代後を含む）しても Quit drain を継承しない。Quit した GUI 自身の background lease の detach は drain を許可する。ブロックされた初期 resolver が bounded fallback を妨げない。通知予算の間に最初は到達不能で後に公開された pending endpoint は認証済み Quit を受け取る。
- **AS-12**（#7619 の受け入れシナリオ。元は ID なし、転記時に付番）: 旧 daemon が `needs_human` を報告した後の SIGTERM は有限時間で正常終了する。次の owner は記録上の識別情報を読み取り専用で再照合する。未確認の対象への明示的な終了シグナルは送らず、旧プロセスの識別情報から終了権限を復元しない。

## 機能要件

- **FR-001**: 1 プロジェクトにつき supervisor を 1 つ起動し、pane の生成・監視・終了、session レジストリ、Issue Monitor のスキャンと claim をそこへ移す。
- **FR-002**: `pane.*` / `issue.monitor.*` の JSON operation の外形（パラメータと戻り値の形）を変更しない。呼び出し側は分離を意識しない。
- **FR-003**: GUI・トレイ・横断 UI・プロジェクト選択・更新配布は単一プロセスに残す。
- **FR-004**: エラーの scope は project / host / unknown の 3 値。project 行は target.project_root を持つ。真にマシン全体の事象は host、帰属不明は unknown として保持し、推測で project へ割り当てない。errors.list の既定は project 行のみで、project_root 指定時は一致する project 行のみ返す。host / unknown は scope の明示指定時のみ返し、scope=all で全件を取得できる。
- **FR-005**: `issue.monitor.status` の `last_error` は他プロジェクト由来の行を返さない。返す場合は `project_root` を同梱する。
- **FR-006**: supervisor が停止した場合、GUI はそのプロジェクトのみを degraded 表示にし、他プロジェクトと横断 UI は動作を継続する。
- **FR-007**: supervisor はプロジェクトを開いている間だけ生存する。孤児化した場合は検出・回収できる。
- **FR-008**: agent 本体（既に子プロセス）、index（既に repo-hash 単位）、検証 lease（既にファイルベースでマシン全体直列）の設計は変更しない。
- **FR-009**: `errors.list` の既定は「呼び出したプロジェクトの project 行のみ」である。project の同一性は repo-hash で判定し、そのプロジェクトに属する全 worktree（PM worktree、`Workbench/<repo>`、`work/issue-*` を含む）を 1 回の呼び出しで横断する。他プロジェクトの project 行を見たい場合は `project_root` を明示する。FR-004 は project / host / unknown の 3 値を分けたが、既定を呼び出し元プロジェクトへ絞ることは要求していなかった。
- **FR-010**（#5113）: pane.close、GUI の window close、agent の自然終了後に、該当 pane の PTY start-gate と所有する子孫（shell / agent）および ConPTY を数秒以内に回収する。起動時に復元した pane にも同じ契約を適用する。他 pane の生存と公開 pane operation 外形、既存 Session/generation authority を維持する。
- **FR-011**（#6934）: Failed exact runtime retirement は設定可能な timeout（既定 30 秒）の後に 1 回だけ自動再試行を受け、無関係な稼働中 pane を閉じない。1 つの retirement を照合中の認証済み owner は GUI presence 接続を保つ。実際の shutdown は drain 完了まで cleanup authority を保持する。回復不能な exact cleanup はループせず 1 件の needs_human 診断を報告する。
- **FR-012**（#6934）: A connection-refused private endpoint is re-resolved once and retried only when project, PID, process birth and host instance match; ambiguous sent/timeout results are never replayed to another owner. Existing inventory reconciliation remains responsible for rebinding to a replacement owner. Repeated cached launch failures must not emit repeated ERROR log lines.
- **FR-013**（#7015）: update drain は認証済み owner-backed pane と pending physical launch を観測する。owner runtime も pending launch も無い保存済み GUI 行は drain を無期限に塞げない。同期 launch または restore queue の拒否は、その placeholder を Error へ遷移させ、ローカルの launch 予約を消す。稼働中の owner プロセスと正当な pending launch は保護される。
- **FR-014**（#6767）: 物理プロセスの exit は即時に観測・永続化するが、不可逆な exit 分類・registry 除去・session cleanup は output reader の drain 完了まで遅らせる。exit 0 での最終 provider quota 通知は同じ会話を Waiting として保持する。明示 close が優先され、clean exit・診断回復・子孫回収は既存契約を保つ。
- **FR-015**（#6992）: Three consecutive Health timeouts for the same live owner identity yield Wedged, distinct from Degraded. Recovery, other errors or identity changes reset the streak. On detection the GUI host saves bounded stack, recent terminal-delivery warnings and CPU-time observations before any signal. Restart requires explicit user confirmation, exact PID/start identity revalidation, SIGTERM grace then SIGKILL if needed, with nonresponsive SIGTERM recorded. No automatic kill is permitted. Historic deadlock identification is outside this slice.（v6 で追加）始まってから 2 分たっていない監督が、まだ 1 度も答えていない間の時間切れは、この 3 回に数えない。その間は Connecting とし、始めている途中だと出す。gwt の起動の直後は、どの監督も最初の答えの前に記録を読むためである。
- **FR-016**（#6946）: 明示 Quit は、同期 queue 配送や dispatch 保守より前に GUI exit backstop を arm する。認証済み GUI presence 接続が明示 Quit と通常の切断を区別する。その最後の GUI 管理 lease は、未完了の Continue work があっても協調的な owner shutdown を開始する。他の接続中 GUI と Standalone owner は保護される。通常の切断は reconnect grace を保つ。応答しない owner の強制終了は FR-015 が統治し、本変更は自動 kill を追加しない。
- **FR-016a**（#6946）: Bootstrap は、GUI runtime が所有権を取る前に shell や登録済み PM を物理的に復元してはならない。保存された Continue work はその引継ぎの直後に（browser を待たずに）自動で再開する。最初の接続前に明示 Quit を受けた subscriber は、既存の一致する owner へ bounded な認証済み通知を 1 回だけ行う。その通知の間に daemon を ensure、spawn、scan、kill してはならない。
- **FR-016b**（#6946）: 明示 Quit は認証済み GUI instance の lease 群に属する。別の GUI が後で通常切断したり接続を置き換えたりしても、Continue や reconnect grace を上書きしない。Quit した GUI 自身の background lease は、その GUI の協調 drain を許可する。GUI instance ID は lease 群を識別するもので認証権限ではない。ID を持たない旧 client は独立接続のままである。
- **FR-016c**（#6946）: endpoint discovery はキャンセルをブロックしたり既存の Quit 通知 deadline を破ったりしてはならない。Quit 配送前に新しい GUI ensure work を止め、その deadline の中で existing-only discovery を再試行して、配送中に公開された pending endpoint を含める。owner の作成、プロセスの scan、応答しない owner の kill、exit backstop の延長はしない。bounded な配送 deadline を超えて到達不能な owner は FR-015 の fail-closed 境界を保つ。
- **FR-017**（#7619。元は番号なし、転記時に付番）: SIGTERM や最後の認証済み GUI からの Quit では従来の exact drain を実行する。再試行済みで `needs_human` の retirement だけが残る場合、対象と照合用の識別情報をプロジェクト領域に永続化して owner の終了を許可する。
- **FR-018**（#7619。元は ID なし、転記時に付番）: 更新時には Issue #7541 の旧 daemon 退役から同じ drain を使う。公開版と他ホストでの更新実測は Issue #7541 が扱う。
- **FR-019**: FR-010 の「所有する子孫」には、端末のセッションを離れた子孫も含む。エージェントのツールは、コマンドを別のセッションで始めることがある。閉じる側は、最初の合図を送る前に親子のつながりから探し、終わったことを確かめてから、席が終わったとする。親が先にいなくなり、つながりをたどれないものと、別の利用者のものは対象にしない。
- **FR-020**: macOS と Linux でシェルの席を閉じる時は、先に端末が切れた合図（SIGHUP）を送り、シェルが履歴を保存して自分で終わる間を 0.5 秒まで待つ。残ったものは、今までどおり終わらせる。エージェントの席の終わり方は変えない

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
- **AC-010**: 端末のセッションを離れたコマンドが動いている席を閉じると、そのコマンドと子孫が残らない。席と関係の無いプロセスは続く。（検証方法：macOS と Linux の自動テスト。FR-019）
- **AC-011**: 合図を受けて履歴を書くシェルの席を閉じると、履歴が残り、そのうえで席の子孫が残らない。（検証方法：自動テスト。FR-020）
- **AC-012**: 始まって 2 分たっていない監督が、まだ 1 度も答えていない間は、時間切れが続いても Connecting のままで、再起動は出ない。1 度答えた監督、2 分を過ぎた監督、始まった時刻が分からない監督は、今までどおり 3 回の時間切れで Wedged になる。（検証方法：自動テスト。FR-015）

## 非機能要件

なし（原典に独立した非機能要件の節はない。メモリに関する成功基準は設計節に記録する）。

## 依存仕様

なし。

関連する既存 Issue: Concern #4234 / #4406（`symptom_measurement` と `verification_predicate` を本仕様の受入にそのまま使う）、#4179（PM の実装エージェント艦隊管理。孤児回収の範囲境界）、#4540（集約ステータス。横断 UI の集約元が supervisor 群になる）、子 Issue 節の owner（#5113・#6934・#7015・#6767・#6992・#6946・#7619）、Blocked-by: #6622（未転記）。

## 設計

原典の成功基準: 1 プロジェクトを飽和させても他プロジェクトの pane 応答時間が劣化しないこと（AS-01 を自動試験で固定）。1 プロジェクトの supervisor を kill しても他プロジェクトの session が `host_dead` にならないこと（AS-02 を自動試験で固定）。Concern #4234 の `symptom_measurement`（`vmmap -summary` の Physical footprint）に対する `verification_predicate` `footprint_gib <= 4` を分離後に満たすこと。2026-09-28 に PM が 3 回繰り返した誤診経路のうち、gwt が制御できる 2 つ（`errors.list` / `last_error`）が塞がれること。

背景の一次証跡（原典）: 2026-09-27、`ps ax | grep codex` が 5 本を返し、うち 2 本は unity-cli と event-magazine だった（PM は他プロジェクトの窓を停止する寸前まで行った）。同日、`last_error` が「#3810 Codex hook trust」を出していたが、gwt 側の発生は 4 日前の 1 件で直近 8 件はすべて llmlb のものだった（PM は欠陥として起票する寸前まで行った）。2026-09-28、同じ誤診を 1 セッションで 3 回した（ps / errors.list / last_error）。

FR-009 / AC-008 の一次証跡（2026-09-30 実測）: gwt の PM worktree から引数なしで `errors.list` を実行した結果、既定（params なし）は scope:"project" のみ 15,836 件（host/unknown は除外されており AC-004 は充足）、scope:"all" は 17,057 件、project_root 明示の絞り込みは 1,215 件（/Users/akiojin/Workbench/gwt のみ）。2026-09-29 以降の 421 件の内訳は unity-cli 系 206 件（呼び出したプロジェクトではない）、gwt 系 約55 件（PM worktree 36 / Workbench/gwt 15 / work/issue-* 少数）、llmlb 18 件、別プロジェクトの PM worktree 20 件。AC-004 は満たされているが、既定が呼び出し元プロジェクトへ絞られていないため、PM が契約どおり毎サイクル `errors.list` を引いても、自プロジェクトの hook 失敗が他プロジェクトの行に埋もれる。自プロジェクトの行を揃えるには worktree ごとに `project_root` を指定して複数回呼ぶしかなく、repo-hash 単位で横断する呼び出しが存在しない。成功基準の「gwt が制御できる 2 経路が塞がれる」はこの点で未達であり、これが FR-009 の追加理由である。

AC-7 検証証跡（原典、2026-10-26、ヒナ・ホンダ）: PR #6364の最終head 1bd0cf71972e3d4a2f76e2309cab56c94598beaaに対する必須CI13/13 SUCCESS。承認済みpre-PR CI対応表のTest (Rust)/Test (Rust, Windows)とClippy & Rustfmtでworkspace/all-featuresのテスト集合・workspace/all-targets/all-features clippyを確認した。詳細はplan/tasks T-012i配送証跡。親の実所有者移管/隔離ACは未完、Issue OPEN維持。

2026-10-29 Final v12 local acceptance evidence（原典の英語記録のまま）: Fresh canonical vrr-4f5604339e424766b606829118235194 at pushedclean 37f7b878325eae79890e04579dcff242301c3432: all15plannedcommands PASS including final normal gwt+gwtd restoration,0interrupted. Exact actual library199/bin503/current399subset/native3actual+1ownershipcontract/PTY9; fivecommandlocalheadedcaptures execute6cases, dark3/light3/failed0, zero console/pageerrors. Actualcheckoutbins/freshHOME; original A saturation/counter/Bbaseline+500ms/Monitorworkerprogress/exactkill/BSession+Hub/degraded/failedretirementrecovery/Closed-warning/cleanup assertions retained. Allnormalproductionbuilds/restorationPASS. Agent Visual Check: pass, realdark/lightartifactsinspected. User Verification Result: n/a (autonomous). Record/rawXML/trace/PNG/sha/measurements retained under target/gwt4735-final-prepr-v12-*; no olderPASS substituted. Monitorfixture404completion is workerprogressonly, not successfulGitHubscan.
AC1/2/3/5/6 now have current owner/native/headed isolation/degradation/recovery proof. AC4/7/8 historical checked evidence is retained distinctly; currentstrictClippy and scopedacceptancePASS do notclaim a localworkspacefullmatrix. Required13CI must still provide exacthead fullRust/Windows/frontend/coverage (90core+gwt/80otherdomain excludingoutershell). Localcoverageunmeasured. AC9 Windowsnative+delivery remainsunchecked until samehead requiredCIandconfigureddevelopinclusion proveit; no Mac cfgWindows0test credit. Independent review/ReadyPR/CI/developdelivery are stillnext, not claimedmerged/completed. Fullv1-v8/v10/C/diagnosticFAILs remain preserved separately.

2026-10-29 First PR full-CI failure evidence（原典）: PR #6520 source37f7 first full CI has test failures in all6coverage shards, ordinary Rust workspace and Windows regression source contracts. No coverage summary was exported: current coverage is unmeasured, not a measured threshold miss. Historical AC7 completed proofs remain in their dated notes; the current all-tests AC7 is unchecked until repaired current-head fullCI succeeds. Fresh v12 scoped715Rust/6headed and T022 remain valid scoped evidence only. AC9/regular independent owner verdict/actualdevelop delivery remain incomplete. Complete raw8failedjob logs and22unique nextest failure ledger retained. No blindCIrerun, assertion/identity/permission/deadline waiver or Work revival.

配送の記録（原典、Final delivery — PR #6608、2026-11-01）: Source 38704f5b25b6c957983555c50718e8b7349ff99e は既Ready/auto-merge経路により18:37:15Z、merge 6e1ede914fa392db523a3e13b0dedd25212921d0でdevelopへMERGED。primary PR/commit/ref GETと実fetch origin developの両方で包含を確認し、PR全15 authored filesはhead/merge双方のGit blob・全byteで一致。実origin/develop=6e1ede914fa392db523a3e13b0dedd25212921d0。delivery tree ecf6a55323c87e19194fbd265e0fc008b9f3d53f は実CI checkout 416054cb4c61e71e24a6e98eb918a9ba623bfb4a と同一（parents06996/387）。localHEAD/source/indexは変更していない。

同387の必須13checkは全SUCCESS。全47rollupは42SUCCESS/4SKIPPED/1NEUTRALで、旧head/ドナー結果は採用していない。実Test (Rust)はworkspace all-featuresの6shard inventory/JUnit unionをCI内で照合し、total12402/executed12361/既定ignored41、per-shard2061/2060/2060/2060/2060/2060。core+gwt全対象とshard1のworkspace all-feature doctestsを含む既契約でAC7の全テスト部分を満たし、workspace全target/全feature Clippyは同headのlocal/CIでPASS。

Coverage job124938185727/run41336134805は同387に帰属しSUCCESS。outer shell除外後のgate gwt-core+gwtは393178/426801=92.12%、閾値90%。残りdomain cratesは同除外方針で64896/69880=92.87%、閾値80%。workspace一律90%とは扱わない。local coverageは未測定。

Windows runtime job124936325350は実checkout387でgate close/recreated countsおよびnatural exit/remaining descendantの既exact2casesがPASS。Windows agent job124936325376は実checkout416054c（PRhead387＋base06996）、全15 authored file不変、通常配送treeと同一。codex/claude各ignored実試験は2PASS/0FAIL/0ignoredで、両方のstartup-restored public GUI close acceptance JSONがpublic_close=completed、reader_eof_join=completed、live pane/gate=1/1、survivor IO=pass。単なる非ignored contract/compile成功に置換しない。原source選択と生log・primary job metadata・正常配送を照合してAC9の実行/配送要件を確認した。

Local canonical vrr-78b5379c89ca407b967bb0fa80f5f83d は実27/27 exit0、derived/covered PASS、headed dark3/light3・元console/page error assertion0・6画像実視、通常両bin/最終gwtd復元済み。正本に載せるAC7/9のcheckはこの実測事実の更新であり、親のprotected正式verdictを自己発行するものではない。旧FAIL/歴史的原因UNKNOWN、broader retained-Prepared/cold-GUI境界は保持する。

証拠正本: target/gwt4735-ci-pr6608/materializing-accepted-owner-repair/final-38704f5b/CI-monitor/{required-CI-terminal-proof,normal-delivery-source-proof,coverage-gate-proof,windows-actual-CI-proof,rust-full-CI-proof}.json。残件は既owner/PMの限定qualified independent correlation/正式親受入と、その後の既build/execution終了。Completed Workを再開せず、新Work/ECR/authorityを作らず、正式独立受入を自己承認しない。

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #4735 から転記（#8148 第12弾）。
- v1 r2（2026-12-04）：転記破損の修復。ファイル末尾に残っていた欠落マーカー（truncated 表記、5,576 字分）を除去し、原典（Issue #4735 の spec コメント 6562243344）と全文突き合わせて欠けていた記録を復元した：背景の一次証跡、FR-009 / AC-008 一次証跡の実測内訳の全量、AC-7 検証証跡、2026-10-29 の Final v12 local acceptance evidence と First PR full-CI failure evidence、PR #6608 Final delivery の全記録。要件・受け入れ基準の意味の変更なし。
- v2 r1（2026-12-08、#8149）：機能要件 3 行・受け入れ基準 0 行（計 3 行）の文面を、原典（Issue #4735 の spec コメント）の同じ ID の定義の全文に差し替えた。v1 の当該行は、ID は原典と同じだが文面が原典の切り詰め・要約になっていた（条件・識別子・後続の文の欠落）。ID・行末の注記・ほかの節は変更なし。
- v3 r1（2026-12-09、#8149）：原典に同じ ID の無い行を原典（Issue #4735 の spec コメント 6562243344、2026-11-18 更新）と照合した。英語の原文から後続の文が落ちていた受け入れシナリオ 5 行（AS-06〜AS-10）を原典の全文に差し替えた。FR-017（Issue #7619 節）は原典の「FR」の箇条に「受け入れシナリオ」と「更新時には…」の箇条の一部を言い換えてつないだ文になっていたため、原典の「FR」の箇条の文面に戻し、同じ節の ID なしの 2 箇条を AS-12・FR-018 として原文のまま追加した（v2 に無かった「旧 daemon が `needs_human` を報告した後の SIGTERM は有限時間で正常終了する。」と「公開版と他ホストでの更新実測は Issue #7541 が扱う。」を含む）。既存の ID の付け替えはない。ほかの行は変更なし。
- v4 r1（2026-12-25）：別のセッションで動く子孫の回収（FR-019、AC-010）を足した。FR-010 の対象を具体化したもので、ほかの要件は変えていない。
- v5 r1（2026-12-25）：意味変更。シェルの席を閉じる時に、履歴を保存する間を置く（FR-020、AC-011）。
- v6 r1（2026-12-30、Windows の実機で見つけた事）：意味変更。始まったばかりで、まだ答えていない監督を「応答しない」と出さず、つないでいる途中と出すことにした（FR-015、AC-012）。
