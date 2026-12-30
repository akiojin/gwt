---
id: browser-check-preflight-hook-diagnostics
title: browser-check の現在 preflight と保持済み hook 診断を分離する
area: core
version: 2
revision: 1
status: current
depends_on: []
issues:
  - 6622
supersedes_issues:
  - 6622
---

# browser-check の現在 preflight と保持済み hook 診断を分離する

> 転記注記: 原典は Issue #6622 のコメント格納型 SPEC（spec=コメント ID 6554898153）。原典の FR-001〜FR-012 と AC-1〜AC-9 をそのまま対応づけた（原典のチェック欄は持ち越さない。原典では AC-1〜AC-9 は最終配送で全件確定）。CI-R1〜R3 の限定共同配送と AC-10〜AC-12 は、PM 裁定 c4b74c77 で「現行 owner 受入は原 AC1–9」と整理されたうえで、最終配送（PR #6630／#6632、2026-11-01）で bounded recipient subset として実証された経緯を設計節に記録する。状態注記: Issue は完了クローズ。Spec Status は原典で ALIGNED（根拠を確認した新しい有限設計）。

## 目的と対象範囲

Issue #4735 の正規検証で、最初の画面検証が Chromium 起動前の hook convergence で停止し、先行テストが成功しても画面検証と後続 command が未実施になった。browser consumer は存在しない隔離 runtime path を現在の hook channel として health/doctor へ渡し、保持済み failure の文字列分類を起動条件に流用していた。本仕様は、隔離 target の設定・binary・trust 収束、現在 source の正常 completion、保持履歴を分離し、現在の事実と native の既認可 guard で preflight を判定することを定める。Issue #3541 の「過去 failure を後続正常 event で消さず、recovered と NeedsAttention として保持する」既仕様は変更しない。後時点の health 回復を元 preflight 時刻の回復証明にしない。本件 preflight は新 grant／認可 policy を発行しない既診断の修復である。

## 対象外

- 新 public operation、一般 framework/store/journal、full ECR 公開コピー、authority epoch や長寿命 grant の新設
- live runtime/authority のコピー、synthetic completion、ledger ACK／削除、recovered 文字列の一律許可、doctor repair の自動反復
- #1935／#3248／#3541 の再 open、#4740 の全 wall-clock 修復、根因未証明の同一視、既 approval／ownership／verification gate の緩和
- #4735 製品 native 4 の修復そのもの、他 Issue の FAIL 消去、Work/ECR／受入原記録の書換え
- 既独立受入／fresh 検証／必須 CI の省略、人間の confirmed の捏造

## 用語

- **TargetConvergence**: 隔離 target の managed asset/config、期待 binary、discovery/trust が既契約どおり収束したこと。実行権限は発行しない
- **SourceCurrentContext**: current managed caller を既 SessionExecutionIdentity・runtime namespace・runtime_incarnation と既 authority checker で照合した現在の context
- **HookCompletionOutcome**: 実 HookOutput から分類する Normal または Blocked。exit code から推測せず、未知／欠測は不明として扱う
- **RetainedDiagnostics**: #3541 で保持する元 failure ID・分類・時刻・recovery。現在操作の permission や grant ではない
- **PreflightProjection**: 上記を既 doctor へ optional な typed 出力として加える、一時点の診断。将来操作へ再使用できる許可 token ではない

## 振る舞い

managed agent が正規の画面検証を開始するとき、過去 hook failure の証拠を失わず、現在の正当な source の正常 channel と隔離 target の収束を確認して進める。拒否・不明を隠す regex 例外や偽 runtime ではなく、現在の事実と native の既認可 guard を使って判定する。

1. **正常回復**: 同じ正規 source context で関係 hard failure より後に Normal の実 completion があり target が収束した場合、preflight は proceed を返す。health は元 failure を recovered／NeedsAttention として保持する。
2. **拒否出力**: PreToolUsePermission または StopBlock の protocol 出力が成功した場合、timestamp が新しく exit 0 の場合も outcome は Blocked で preflight は proceed しない。
3. **context 不明**: source が missing/unreadable/foreign、世代／incarnation が変更、旧 schema で outcome が欠測、又は関係を確定できない hard row が判定に影響する場合は unknown 又は blocked とする。
4. **隔離 target**: target の surface audit と source の channel を別に解決し、不存在 dummy path や live authority の fixture コピーを正常証拠に使わない。
5. **操作直前の失効**: preflight 後に native authority が失効した場合も、既 verify.run 等の guard が拒否し、preflight を bypass に使えない。

## 機能要件

- **FR-001**: 既 SessionRuntimeState へ optional な last_completed_hook_outcome を追加し、既 timestamp・execution_identity・runtime_incarnation を再利用する。Normal/Blocked は固定 enum とし、欠測／未知を Normal へ backfill しない。
- **FR-002**: cli/hook/mod.rs の emit_event_output は実 HookOutput の PreToolUsePermission と StopBlock を Blocked、それ以外の Silent/AdditionalContext/SystemMessage を Normal へ分類し、protocol 出力成功後だけ既 completion writer へ渡す。serialize 失敗／handler error は正常証拠を生成しない。
- **FR-003**: runtime_state.rs の既 writer／publication lease と同 atomic sidecar 書込で timestamp/outcome を一緒に更新し、既 current Session identity/incarnation 不一致には新証拠を書かない。write_state_with_status は同旧 sidecar から両項目を保持し、新 runtime constructor は None で開始する。
- **FR-004**: 新 public operation を作らず、既 hook.doctor に purpose=managed_browser の optional typed projection を追加する。既 hook.health の legacy JSON、doctor repair が設定再生成だけである意味、#3541 の履歴と status を変更しない。
- **FR-005**: source は既 GwtSessionId、canonical worktree、Session::load、SessionExecutionIdentity::from_session、runtime_state_path_for_pid と runtime_incarnation を用いて current caller から内部解決し、既 caller_has_verification_authority を再利用する。任意 runtime path、自己申告 SID/hash、legacy permissive branch 単独を positive proof にしない。
- **FR-006**: typed 出力は context、normal_completion、convergence、保持 diagnostic ID/classification、result、固定 reason codes に限定する。raw policy reason、path、payload、credential や full ECR を複製せず、新 grant/token を発行しない。
- **FR-007**: exact current context、関係 hard failure より新しい Normal completion、target config/binary/trust 収束が全て成立するときだけ proceed とする。時刻同値／逆行／欠測／旧 stamp、Blocked、旧 schema、foreign/missing/unreadable、trust/binary/config 不整合は unknown 又は blocked にする。
- **FR-008**: 既 failure snapshot の ErrorTarget.session_id を current context へ照合し、foreign 又は legacy unattributed row を同 Session 回復と再分類しない。関係不明の hard row が判断へ影響するときは unknown にし、元 ledger の本文／retention／表示を保持する。
- **FR-009**: source identity/incarnation を読取り前後で照合して変更・欠測を unknown とする。preflight は一時点の診断に限定し、各 native operation の既 policy/authority 再検査を維持する。新 global ABA 機構、cross-store transaction、authority epoch 複製を導入しない。
- **FR-010**: canonical browser-check asset と正規生成 counterpart は typed result を読み、target audit と source context を分離する。recovered/NeedsAttention を regex で一律許可せず、typed 投影のない旧 binary は unknown/fail-closed とする。
- **FR-011**: 既 hook event/runtime、hook_health、browser asset の回帰へ正当対照と負例を追加し、元 failure 保持、fail-open/fail-closed/unresolved、native 再認可の assert と元 timeout/thread/threshold/ignore を維持する。
- **FR-012**: 既 completion producer/readmodel/canonical consumer と必要な型・fixture literal の有限範囲を単一 writer で実装し、独立 code/security/SPEC review、exact final HEAD の通常 local／実 headed／required CI／scoped coverage と復旧を通して配送する。#4735 の元 22 検証は配送 base 包含後の dependent 作業として元 FAIL／未実施を保全して実施する。

互換保守（Issue #6819。plain Issue #6819 が是正と受入の owner）:

- **FR-013**: The existing current-source contract also covers canonical Windows verification recovered outside the GUI Job through the Windows process service. The recovered caller must prove native membership in a Job held by the exact live originating process (native creation time), whose ancestry belongs to the current source agent. Environment values and Job registry owner metadata alone are not authority. Keep canonical Session identity, worktree, runtime incarnation, normal completion, generation authority, revocation and fail-closed unknown behavior intact. A caller holding an arbitrary Job query handle is not evidence that it created that Job for recovery. Prove recovery containment through a live, source-owned local named-pipe broker, limited to checking the kernel-reported connecting process against the exact recovery Job. The client independently verifies the native server PID, creation time, liveness and source ancestry. A broker descriptor is only a locator; it grants no authority alone. Existing Session/worktree/incarnation/normal-completion and revocation requirements remain mandatory（元は ID なし、転記時に付番。原典 #6819 節の規範内容）。
- **FR-014**: The source membership broker must serve a competing native check while an earlier client retains its reply connection. Use a bounded set of native pipe instances, retain fixed framing/native peer/birth/query-only exact-Job checks, accept no request payload, and close all instances before query/Job cleanup. A same-client regression must authenticate once, then observe broker shutdown with the same PID, ancestor and captured locator; no positive grant may survive shutdown. Managed-browser preflight adds a diagnostic-only boolean recovery_source_verified. It is true only when the existing broker validator proves the bound current source at both collection boundaries with unchanged context identity. Absent, invalid, foreign or unverifiable source yields false. This flag must not change ordinary authority or preflight decisions. The RequireRecovery acceptance switch requires actual boolean true for every doctor/preflight check; environment presence is never recovery evidence. The GUI WebSocket anchor must honor the existing readiness deadline and reach owned cleanup on failure（元は ID なし、転記時に付番。原典 #6819 節の規範内容）。

## 受け入れ基準

- **AC-001**: 元不存在 runtime／履歴 filter の二不整合を分けた RED を保存し、元 #4735 の formal FAIL／未実施と #3541 の retained recovered/NeedsAttention assert を変更しない（検証方法：RED の保存と既存 assert の不変確認）。
- **AC-002**: 実 HookOutput の Normal／PreToolUsePermission／StopBlock を判別し、serialize/handler 失敗時の正常証拠 0 と timestamp/outcome の同 atomic 書込・既 identity 整合を回帰で検証する（検証方法：producer 回帰）。
- **AC-003**: exact current context・Normal-after-related-failure・target convergence の全成立時だけ typed projection が proceed となり、元 failure 履歴と health status が保持される正当対照を示す（検証方法：readmodel 回帰の制御 fixture）。
- **AC-004**: foreign/missing/unreadable/worktree 違い／identity 又は incarnation 変更／oldschema／old-equal-backward stamp／Blocked／trust-binary-config 不整合が全て unknown 又は blocked となり、任意 path/hash／単なる recovered で proceed しない（検証方法：readmodel 回帰の負例群）。
- **AC-005**: read 途中の Session/runtime 入替えと late predecessor completion を既 identity/namespace で拒否し、live authority の fixture コピーや synthetic stamp／new global lease を導入しない（検証方法：回帰と実装範囲の確認）。
- **AC-006**: preflight 後の native authority 失効／変更を既 verify.run 再検査が拒否する元負例を保持し、診断 projection が権限 bypass や reusable grant にならない（検証方法：既存の失効負例）。
- **AC-007**: 旧 binary／旧 schema／typed 破損は unknown/fail-closed、既 read-only health/doctor 出力は互換、追加 projection が secret/raw error を露出しない（検証方法：互換回帰と出力検査）。
- **AC-008**: canonical browser asset・正規 counterpart と既 fail-open/fail-closed/unresolved 回帰を保持した typed 正当／負例が通り、元 timeout/thread/threshold/ignore が不変である（検証方法：browser asset 回帰）。
- **AC-009**: 単一 Primary の exact 最終 HEAD で通常 matrix／actual Chromium 暗明／cleanup/restore・required CI／scoped coverage・独立 code/security/SPEC 受入と既 Ready PR Gate を満たし、通常 PR auto-merge で配送し、過去 FAIL／未実施を PASS へ移植しない（検証方法：最終 HEAD bdaf6f53 の fresh 検証 record・必須 13/13 SUCCESS・coverage（outer shell 除外後 gwt-core+gwt 92.13%／他 domain 92.86%）・fetched base 包含。PR #6630／#6632 で配送）。

## 非機能要件

なし（成功基準の計測条件は原典コメントに保持）。

## 依存仕様

なし（設計の一次要求は closed SPEC #1935、品質参照は closed SPEC #3248、既 failure 保持は closed Issue #3541、観測の報告は Issue #6621。これらを再 open せず、本仕様一つを実装 Primary とする。Issue #4735 は修復配送後に元検証を再実施する dependent-follow-up であり、当 Primary の隠れた同時配送要件にしない）。

## 設計

- 本件は gwt repository のユーザー裁定（AGENTS.md Ready PR Gate）に従い全 PR を Ready で作成し、PR auto-merge を有効にする。汎用登録 skill の Issue auto-merge label opt-out を、PR 自動 merge 禁止や新しい人間 signoff 要件へ読み替えない。Issue label による二段 autonomous opt-in と、PR の auto-merge 有効化は別の契約である。初回通常 Monitor dispatch は追加の human grant を要求しない。
- CI-R1〜R3 の経緯: PR #6632 の coverage 失敗 3 件（#4735／#4777／#6629 が source owner）は、PM 裁定 2048298e で限定共同配送が計画され、各 packet の受入が進んだ後、PM 裁定 c4b74c77 で「現行 owner 受入は原 AC1–9、CI-R packets と AC10–12 は歴史的な調査／recipient subset で追加要件ではない」と整理された。最終配送では原 AC1–9 と bounded recipient CI subsets AC10–12 が当該配送の範囲で実証された。coverage fixture failure の修復は Issue #6637 が owner で、required coverage 自体は必須のまま。
- 原典の成功基準（原文）:
  - producer回帰でNormal、deny(exit2)、StopBlock(exit0)、serialize/handler失敗を区別し、timestamp/outcomeのatomicな更新・保持・constructor defaultを検証する。
  - readmodel回帰でcurrent/foreign/missing/unreadable/oldschema/changed context、old/equal/backward stamp、policy Blocked、trust/config/binary不整合の否定と正常回復の正当対照を制御fixtureで再現する。
  - #3541のfailure→recovered/NeedsAttention保持assert、既browser assetの三分類、既verify authority失効負例がそのまま通る。新sleep、wall budget拡張、test無効化を使わない。
  - 正規配布assetとcounterpartの一致、exact final HEADの登録済み通常matrix・actual Chromium暗明・cleanup/normal restore、required CI/coverage、独立受入の原record/bytes/SHAを取得する。
  - gwt repositoryのユーザー裁定（AGENTS.md Ready PR Gate）に従い全PRをReadyで作成し、PR auto-mergeを有効にする。独立code/security/SPEC受入・fresh検証・必須CIを保持し、本件で追加の実人間レビューを必須にしない。型とproducerの静的設計を実測合格や現installed binary修復へ代入しない。

## 変更履歴

- v1 r1（2026-12-04）: 初版。Issue #6622（コメント格納型 SPEC）から転記。原典 FR-001〜FR-012 と AC-1〜AC-9 をそのまま対応づけ、互換保守（Issue #6819）の規範内容に FR-013／FR-014 を付番した。
- v2 r1（2026-12-08、#8149）: 原典（Issue #6622 のコメント 6554898153）と箇条単位で照合し、要約訳で条件が落ちていた FR-013・FR-014（Issue #6819 節）の文面を原典の全文（英文）へ差し替えた（FR-013 は originating process の ancestry 条件と既存要件の維持、FR-014 は same-client regression・RequireRecovery acceptance switch・GUI WebSocket anchor が落ちていた）。本ファイルに無かった原典の成功基準 5 項目を設計に原文で追記した。追加 0 件。
