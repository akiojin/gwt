---
id: agent-interruption-lifecycle
title: Agent window 完了セマンティクス（DONE 廃止・明示 STOP 保持・Interrupted 回復）
area: core
version: 30
revision: 1
status: current
depends_on:
  - issue-monitor-autonomous-mode
  - session-assignment-authority
issues:
  - 3340
  - 8144
supersedes_issues:
  - 3340
---

# Agent window 完了セマンティクス（DONE 廃止・明示 STOP 保持・Interrupted 回復）

> 転記注記: 本ファイルは Issue #3340 の本文ではなく、2026-08-04 のコメント（comment 5173567134）に格納された spec artifact（Current Baseline 2026-08-07 付き）を正本として転記したものである。以後の addendum 群（2026-08-13 #3504、2026-08-14、2026-08-15、2026-08-26 #3756、2026-08-29 Phase 10 audit correction、2026-09-04 #3927 successor、#4131、#4143、2026-09-28 Interrupted ownership、2026-10-15 #4783、#5495、#6955、2026-11-13 #7016、#7968）も同 artifact 内の追記として転記した。原典の FR 番号は保持し、ID の無い要件には転記時に新規番号を付番した（対応表は specs/MIGRATION.md）。原典の FR-025〜FR-029 は本 artifact には存在しない（FR-026 は 2026-08-14 addendum が #3504 addendum の pane.send self-only 権限として参照するが本文は含まれない）。Issue は open のままである。

## 目的と対象範囲

Agent window では、PTY process の終了という観測事実、agent turn の区切り、Work の意味的完了が同じ DONE 語彙へ集約されていた。本仕様は次を一つの状態契約として扱う。

- Agent runtime から user-facing DONE を廃止し、Done を明示的な Work outcome 専用語彙にする。
- internal Stopped は process lifecycle、停止冪等性、Restart、Paused Work のため維持する。
- 明示 STOP 後の window と出力は現在の app session だけ保持し、次回起動では復元も自動実行もしない。
- turn 途中の process death は Interrupted として分類し、exact conversation のみ回数上限付きで回復する。
- stopped 件数を完了数とする MISSION 表示を廃止する。

対象範囲は lane-independent な Issue-backed および standalone Execution である（Current Baseline 2026-08-07）。本仕様は runtime execution state、stop retention、exact retry、DONE removal を所有する。Generation cleanup は #3473、human handoff は #3478、observability は #3341、global failure policy は #3200 の所有である。Phases 1-8 は実在する未完了作業であり、scaffolding や用語のみの変更で Issue を完了扱いにしてはならない。

## 対象外

- provider CLI 自身が exit code 0 で途中終了する根本原因の修正と provider file logging。
- stopped terminal transcript の app restart を越えた永続化。
- stopped/total に代わる新しい mission progress 指標。
- Work Done の既存 canonical completion evidence の再設計。
- non-Agent Shell process の restore policy 変更。
- historical stopped window から失われた transcript の復元。
- 自動承認・自動却下、PM input delegation、desktop notification backend、Board mirroring、durable manual-pane NeedsHuman、Monitor skip-permissions や timeout recovery の変更（#3504 addendum の対象外）。
- wildcard / bulk close protocol、generic Active validator の緩和、pane backend supervisor、kill escalation、delivery settlement UI の実装（#3756 addendum の対象外）。
- Issue #3758 の backend bridge reliability と Issue #3752 の repeated-close performance は独立 owner とする。（#3756 addendum の対象外）
- Generic bulk pane cleanup、新規 public close protocol/store、Shell lifecycle 変更、診断 failure の自動 close、frontend 再設計、AGENTS.md/generated coordination guidance の変更（#3927 addendum の対象外）。

## 用語

- **Runtime state**: process と agent hook から観測される Starting / Running / Idle / Waiting / Stopped / Error / Interrupted。Work outcome を表さない。
- **Work outcome**: canonical Work lifecycle の Active / Paused / Done / Discarded。Done は明示的な Work operation または既存の canonical completion evidence のみが確定する。
- **Provider Stop boundary**: provider の Stop hook が正常完了した turn boundary。process termination ではなく Idle を意味する。
- **Explicit STOP**: user が window の STOP または Stop All を実行して PTY を停止する操作。Work は Paused となる。
- **Close**: window を停止して canvas から除去する操作。Work Done を意味しない。
- **Terminal stop**: PTY が正常終了し、途中死を示す lifecycle evidence がない状態。Stopped と表示するが完了とは扱わない。
- **Interrupted**: completed provider Stop boundary を通らずに PTY が終了した状態。tab cue は INTR。
- **Current-session stopped window**: STOP 後に現在の gwt process 内だけ `persist=false` で残る transcript window。入力は受け付ける（read-only ではない）。次回起動の persisted snapshot / restore 対象ではない。
- **Input-triggered resume**: stopped window の terminal に user が入力したことを exact resume の開始意図として解釈する経路。明示的な Restart 操作と同じ結果に収束する。
- **Exact resume**: persisted provider conversation id と既存 worktree を使い、別 conversation を作らず同一会話を再開すること。
- **Restart capability**: stopped/interrupted window が現在 in-place restart 可能か、および不可能な理由を backend が明示する projection。
- **Input-required wait**（#3504 addendum）: live Agent PTY の provider UI が tool approval prompt への人間の accept / reject / cancel なしに進行できない状態。runtime observation であり、Work outcome でも Issue Monitor control-plane transition でもない。canonical projection は既存の runtime `Waiting` / wire `waiting` 値である。

## 振る舞い

- Agent process が Stopped でも、window chip は Stopped、tab cue は STOP を示し、DONE、done telemetry、Agent finished は表示されない。Work が明示的に Done へ遷移した場合の Work surface の Done 表示は runtime state と独立に維持される。
- Status Strip に stopped/total を完了率として示す MISSION cell は存在しない。provider Stop hook が正常完了したら Agent は Idle となり、Stopped、Interrupted、Done のいずれにもならない。
- 稼働中の Work-backed Agent window で user が STOP を実行すると、PTY は停止し、Work は Paused、window と既存出力は現在の app session 内で保持される。stopped window では scroll、copy、move、resize、tab activate、Close、terminal への入力がすべて成功し、window 全体が減光または pointer-disabled になることはない。
- stopped window で exact resume prerequisites が揃う場合、user が terminal へ入力すると Restart を明示的に押さなくても同一 window / 同一 conversation で exact resume が開始し、入力された文字列は resume 後の agent へ最初の入力として届く。prerequisites が欠けている場合は入力を破棄せず、resume できない具体的理由と代替導線が同じ window 内に即時表示される。
- exact restart prerequisites が揃う stopped window で Restart を実行すると、同じ window id と geometry で同一 conversation が再開し、既存 transcript に新しい出力が続き、window は `persist=true`、Session は startup restore eligible に戻る。prerequisites が不足または起動直前に失効した場合は Restart が利用不能として表示され、具体的理由と Work から Resume する代替導線が常時見え、失敗は silent にならない。
- stopped window で Close を承認すると window は即時に canvas から除去され、Work は明示的に閉じない限り Done にならない。
- explicit STOP または terminal stop が確定した Session は、次回起動で復元も auto-resume もされず、Work の Paused state、Session history、logs は保持される。app shutdown 時に Running / Idle / Waiting で exact resume prerequisites を満たす未 Close Session は、既存の exact restore 契約どおり同一 conversation が復元される。
- legacy Stopped Session、missing Session file、missing exact provider id、missing worktree のいずれかを持つ Agent placeholder は startup recovery で fail-safe に agent を自動実行せず placeholder を canvas から除去する。Shell など non-Agent process window には本仕様の Agent pruning は適用されず既存 restore 契約を維持する。
- last hook event が PostToolUse で completed Stop boundary がない状態で PTY が exit code 0 で終了すると、Session と window は Interrupted、tab cue は INTR となり、終了直前の screen tail と理由が detail に残る。最初の連続 interruption で exact resume prerequisites が揃う場合は同一 window / conversation を一度 auto-resume する。二度目の連続 interruption ではそれ以上 auto-resume せず INTR と detail を保持し、manual Resume 導線を示す。
- exact provider id がない、worktree がない、または duplicate live conversation がある場合は auto-resume を試行せず、理由を表示して別 conversation を起動しない。completed provider Stop boundary または user の manual Restart / Resume が成功すると連続 interruption count は 0 に reset される。
- Issue Monitor 対象 Agent が interruption retry を使い切ると、Issue Monitor は agent failure として扱い、Issue / Work の完了にはせず、current app session では INTR window（input は有効のまま）、detail、Restart / Work Resume 導線を保持して自動 Close しない。user が明示 STOP または Close を行った後に late PTY status event が到着しても explicit intent が優先され、Interrupted auto-resume は発動しない。
- Edge Cases（原典どおり）: StopWindow 直後に reader/status thread から届く late Stopped event は、削除済み active session を再分類または再起動しない。複数 client は同じ restart capability、status detail、window removal を受信し、client ごとに異なる Restart affordance を表示しない。同じ preset の Agent window が複数ある場合も Restart は対象 raw/combined window id と geometry を保持し、別番号へ再採番しない。spawn preflight / launch failure は既存 placeholder と transcript を除去しない。direct Claude / Codex preset は current session 内の persisted launch config で Restart できるが、next startup に exact Session がなければ停止 placeholder を残さない。legacy Exited wire value は Stopped として受理するが done へ変換しない。retry counter、restore authority、Session status の一部だけが永続化された crash recovery は、別 conversation の起動より no auto-run を優先する。canonical Work を持たない ephemeral Intake Agent は Work mutation を省略するが、STOP / INTR、window retention（input 有効）、startup prune の runtime 契約は同じとする。Interrupted retry exhaustion や restart unavailable でも Work / Session / raw logs を削除しない。Error は既存の recoverable error 契約を維持し、Stopped や Done へ潰さない。
- provider approval wait（#3504 addendum）: live Claude Code または Codex Agent pane で supported tool-approval prompt が完全に描画されると、backend は window を `Waiting` に分類し、project-scoped `pane.list` は manual / Issue Monitor-launched のいずれの pane でも `waiting` を報告する。operator が prompt を submit / cancel する、trusted provider progress hook が到着する、または PTY が terminal state に達すると approval overlay は消去され、window は lifecycle と hook evidence が示す state へ戻る。同一 approval-wait episode で provider が同じ prompt を繰り返し再描画しても、clients が受け取る effective transition は 1 回で attention toast は繰り返されない。window が approval wait を離れて再び入った場合は新しい attention toast が許される。通常の長時間出力、approval 文言に言及する prose、部分的に描画された prompt、unsupported provider、non-Agent pane では window は `Waiting` に変更されない。PM は `pane.list` の `waiting` を即時の human-attention signal として扱い、bounded context のために `pane.read` を使ってよいが、manual pane に対して `issue.monitor.status=needs_human` を捏造しない。approval wait があるとき gwt は request を承認も却下もせず、self-only の `pane.send` 権限を変更せず、生の command や prompt text を Board/Work history へ永続化も投稿もしない。prompt detection は現在の rendered screen に対する provider-aware compound signature を使い、単独の phrase や任意の raw-output chunk は使わない。曖昧または unsupported な出力は fail-open で prior runtime state を維持する。検出された wait は provider redraw chunks をまたいで latch され、input-submit/cancel boundary、trusted provider progress、PTY terminal transition でのみ消去される。矢印キー navigation 等の非 submit 入力は wait を消去しない。PTY Stopped/Error/Interrupted evidence は live approval overlay より優先される。overlay は process-local で durable Work や Issue state として復元されない。provider prompt 内容は memory 内でのみ検査され、state events が公開してよいのは sanitized reason category のみで、生の command、path、tool arguments、full screen contents は公開しない。
- delivery 完了 Agent の自動 Close（2026-08-15 addendum）: Work が delivery settlement まで到達した Agent は window を自動 Close して session を終了する。ユーザーが手動で ✕ を押して回る運用は廃止する。自動 Close の直前には短い猶予（既定 10 秒）と取り消し導線を提示する（後述の #3927 successor addendum により猶予既定と取消し規則は改訂された）。
- Monitor-owned pre-PTY failure disposition（2026-08-26 corrective addendum、#3756）: Issue Monitor が exact Agent window を起動し、PTY/session identity 確立前に launch が失敗したとき、failure reason と owner Issue が Issue Monitor へ durable に commit され、その acknowledgement 後に同じ window だけが close される。restart 後に同 window を復元しない。Issue Monitor failure commit が拒否、失敗、または outcome unknown のとき、window は Error と診断を保持し、自動 close されない。manual/non-Monitor launch error、または PTY 確立後の Error / Interrupted / Blocked / open obligation のときは本 cleanup は発火せず、既存の診断・recovery policy が保持される。durable LaunchFailed acknowledgement が重複 delivery されるか対象 window が既に absent のとき、cleanup は exact window identity に限定され、replacement / foreign window を閉じず、二重の Monitor control transition を生成しない。
- Phase 10 audit correction（2026-08-29、#3756）: PM delivery `b6aaf56d-609c-4fcc-8841-812cabdeb9e9` が Proposal 3756-A を確認した。Automatic failure cleanup は Issue Monitor-owned launch が PTY/session identity 確立前に失敗し、具体的 failure reason が durably acknowledged された場合に限る。PTY 確立後の autonomous `agent_failed` acknowledgement は failure evidence であって close authority ではない。exact cleanup 実装は Issue #3783 / PR #3787 が所有する generation-fenced detached finalizer を再利用しなければならず、#3756 が第二の synchronous close/finalization substrate を複製してはならない。
- runtime-owned terminal window convergence（2026-09-04 successor addendum、#3927）: Issue #3927 は未完了の Issue #3756 execution を吸収し、Phase 10 を一つの runtime-owned slice として完了させる。以前の AS-29 / FR-033 / FR-034 の、user activity が cleanup を取り消す・grace 既定 10 秒・cleanup を無効化できるという規則は supersede される。configurable grace duration の既定は 60 秒であり、通常の window interaction は既に authoritative な terminal disposition を取り消さない。以前の「30 秒以内」成功基準も、設定 grace ＋ 1 bounded scan interval 後の収束へ supersede される。Runtime status 単独では close authority は生じない。Eligibility は linked Issue ＋ canonical terminal fact のいずれか（fully clear ECR settlement、durable closed-Issue record、durable Monitor launch revocation）から生じる。runtime が通常の収束を所有し、gwt-pm は runtime convergence が bound を外した場合に限り exact window を診断・cleanup する。
- 消失した実行と Monitor 射影の回収（#4131、2026-09-11）: 既存 generation cleanup と lifecycle policy は変更せず、runtime の実在判定と Monitor への連携を補完する。#4234 では GUI Host だけが生存し exact PTY child と process group が消失、#4195 では Completed/Closed 後の binding が残存した。
- Interrupted ownership retention（PM decision 2026-09-28）: Board decision b94b3561-95d5-4d94-ab57-3a304a680776 により、interruption は execution ownership を放棄しない。Interrupted は exact recovery の対象であり続け、その占有する Monitor slot を別 Issue に利用可能にしてはならない。
- #4783 reopened runtime boundary（2026-10-15）: settled Blocked sessions の反復 startup restoration と PM 報告の reopened-Issue launch failures を所有する。recoverable Blocked generations の automatic restoration を supersede する。explicit Continue、Restart、reopen は引き続き利用可能である。AC-R5/R6 は同一 execution owner の拡張で、#3200 の FR-4783-R5/R6 が Monitor contract を所有し、本仕様は restore/terminal-cleanup boundary を保持する。

## 機能要件

- **FR-001**: Agent runtime と Work outcome を分離し、runtime state から Work Done を推論してはならない。
- **FR-002**: internal WindowState に Interrupted を追加し、serde / protocol enum generation / frontend normalization を通じて同じ wire value を伝播する。
- **FR-003**: live PTY Stopped 経路は explicit intent と lifecycle evidence を区別する。explicit STOP / Close は Stopped、completed Stop boundary がなく lifecycle interruption evidence がある observed exit は Interrupted、Error は Error とする。
- **FR-004**: Session は serde-defaulted な consecutive interruption count を保持する。最初の interruption は 1、二度目は 2 とし、2 以上では auto-resume しない。exact auto-resume successor は spawn 前に source count を継承する。completed Stop boundary と manual Restart / Resume success で 0 に reset する。
- **FR-061**（v6）: 回数に数えるのは、Agent が作業の途中のまま、持ち主のプロセスが終了の手順を踏まずに消えた場合とする。gwt の終了と更新のように、手順を踏んで止めた場合は数えない。PM は数えず、再開の間隔を空ける PM の仕組みに従う。
- **FR-062**（v6）: 回数が 2 に達した Agent は、窓を残し、自動で再開しない理由と、手動で再開できることを表示する。Issue の席を持つ場合は、理由を付けて席を返す。
- **FR-063**（2026-12-25、FR-035 の具体化）: 画面は、窓が無くなった Session も、gwt の Session の ID で読める。返すのは次の 3 つである。(1) 記録: 担当の名前、AI ツール、課題の番号、ブランチ、状態、始めた時刻と終えた時刻、いま動いているか、続けられるか。(2) 会話: AI ツール自身の記録から読んだ文字の会話。新しい順に区切って渡し、前の区切りは頼まれた時に渡す。(3) 出力: 終わる時に端末に出ていた画面と、さかのぼれる分。大きいので、頼まれた時だけ渡す。ほかのプロジェクトの Session は、有無も答えずに読めないと返す。
- **FR-064**（2026-12-25、FR-035 の具体化）: 出力は、担当のプロセスが終わったことを gwtd が確かめた時に、Session の記録の隣へ 1 つだけ残す。読めるのは同じ利用者だけにする。Session の記録を片付ける時に一緒に消し、記録の無い出力は 30 日で消す。gwtd が落ちて終わりを見届けられなかった担当の出力は残らない（会話は AI ツールの記録から読める）。
- **FR-065**（2026-12-25、FR-013 の具体化）: 止まった担当に書いた文は、再開した担当が最初に読む入力として、起動の引数で渡す。端末の準備を待って打ち込むことはしない。長い文と「-」で始まる文は、ファイルに置いて読ませる。止まった窓が残っていれば、その窓で再開する。窓が無く、課題につながる担当は、作業の続き（Continue）と同じ道を通る。元の会話が使えず、引き継ぎの文で新しい会話を始める時は、書いた文をその後ろに付ける。
- **FR-066**（2026-12-25、FR-013 の具体化）: 書いた文への返事は 1 つで、必ず「受け取った」か「受け取らなかった理由」を言う。画面は、受け取ったと言われるまで文を消さない。次の時は受け取らない: 担当が動いている（その端末へ直接送る）、PM である（PM の会話に書く）、会話の記録も課題も無い、作業の場所とブランチがどちらも無い、同じ場所で別の担当が動いている。会話の記録が無いのに、ツールの「最後の会話を続ける」へ文を渡すことはしない（選んでいない会話に届くため）。
- **FR-067**（2026-12-25、オーナー決定「開くと会話が先に出る。会話にはやり取りの言葉だけを出す」、FR-063 の (2) の具体化）: Session の会話は、言葉と作業に分けて渡す。言葉は、人と Agent のやり取りの文だけにする。ツールの呼び出しとその結果、考えの途中、ツールや gwt が差し込んだ文、サブエージェントの中のやり取りは、言葉に入れない。Agent が人にたずねた質問と、出した計画は、ツールの形で書かれていても言葉とする。gwt が始める時に渡した最初の文は、人の言葉と区別できる印を付ける。
- **FR-068**（2026-12-25、FR-067 の続き）: 言葉と言葉の間の作業は、続いた分を 1 つにまとめて渡す。まとめが持つのは、どの言葉の後か、件数、失敗した数、最後の 1 件の種類と短い題名、終わっていない件があるか、始めと終わりの時刻である。渡した内容（命令、入力、出力）はここには入れない。作業が増えても、まとめの ID は変わらない。
- **FR-069**（2026-12-25、FR-068 の続き）: まとめの中身は、頼まれた時だけ、AI ツールの記録から読んで渡す。1 回に新しい方から 100 件まで、1 件の入力と出力はそれぞれ約 8 KB までとし、長い時は途中を省いて、省いた量を書く。中身は gwt の中に持ち続けない。
- **FR-070**（2026-12-25、FR-067 の続き）: 作業を読めるのは、はじめは Claude Code と Codex とする（Grok Build は FR-072）。ほかのツールの Session は「対応していない」と答え、画面は端末だけを出す。動いている Session も同じ口で読める。読み直しは増えた記録だけを読み、定期の問い合わせはしない。PM の会話の口は今のまま、言葉だけを渡す。
- **FR-071**（2026-12-25、FR-063 の具体化）: Session の会話の記録は、会話の ID と、その Session の作業の場所から始まっていることで確かめる。Agent が途中で別のフォルダーへ移っても、同じ会話として読む。作業の場所が一度も出てこない記録は読まない。
- **FR-072**（2026-12-26、FR-070 の続き）: Grok Build の Session も、言葉と、まとめた作業を読める。読むのは、Grok Build が会話を続ける時の正本にしている記録（`updates.jsonl`）とし、同じ所の `summary.json` にある会話の ID と作業の場所が、その Session と同じ時だけ読む。言葉は細かく分かれて書かれるので、同じ側の続きは 1 つの言葉にまとめる。考えている途中の言葉は出さない。PM が Grok Build の時のホームは、今までどおり端末を出す。GitHub Copilot と Antigravity は、gwt が会話の ID を受け取っていないので「対応していない」のままとする。
- **FR-073**（2026-12-26、FR-012 と FR-013 の具体化）: 終わった担当（止まった、途中で落ちた、エラー）の端末に文を打つか貼ると、その担当のタスクの会話が開き、打った文が入力欄に入って、続けて書ける。送るまでは担当を始めない。PM の端末なら PM との会話の入力欄に入る。矢印など、動いているツールにしか意味の無いキーは、何も起こさない。続けられない時は、会話の欄がその理由を出す（FR-066）。会話の画面が無い窓では、届かなかったことと、会話に書けることを出す。`Restart agent` は、途中で落ちた担当にも出す。（文字ごとに担当を始めると、書き終わる前に送られてしまうため、送る操作を待つ）
- **FR-074**（2026-12-26、FR-044 の例外）: 課題を止めた時に自動で閉じるのは、止める前からあった席だけにする。止めてある課題の席を人が開いた時や、起動し直した時は、使っていない時間が続いても閉じない。課題が閉じた時と、課題の停止が解けたあとでまた止めた時は、今までどおり閉じる。gwt は、課題が止まっていない間に見た席（window、Session、起動の回）を覚えておいて見分け、覚えのない席は残す。
- **FR-075**（2026-12-27、FR-003 と FR-006 の具体化）: 担当のプロセスが終了コード 0 で終わった時、作業の途中（最後に確かめたフックの状態が Running か Waiting）なら、Session と窓を Interrupted にする。窓は閉じずに残し、「途中で終わった」ことと、最後に端末に出ていた行を出す。続きは、`Restart agent` か会話から始められる。順番待ちの席は、ほかの終わり方と同じように返す。自動では続けず、FR-004 の回数にも数えない。応答を終えた後（Idle）、まだ何も頼まれていない時、gwt が自分で終わらせた時、PM の時は、今までどおり窓を閉じる。gwt を起動し直しても、窓は Interrupted のまま残る。
- **FR-076**（2026-12-27、FR-009 と FR-011 の具体化）: gwt が終わった時（急に落ちた時も含む）に作業の途中だった担当は、次の起動で同じ会話を開く時に、「止まった所から続けて」という文を最初に受け取り、PM を待たずに続ける。途中だったと見るのは、最後のフックが応答の途中の物で、その応答を終えた記録が無く、窓も「動いている」だった時だけとする。受け取るのは、gwt が課題のために始め、今もその課題の担当で、プロジェクトの「Run automatically」と「Work without asking」がオンの物に限る。文は会話を開く起動そのものに付けるので、1 回の起動で 1 回だけ届き、PM の文が先に届いていることは無い。次の物には渡さない: 応答を終えていた物（答え待ちを含む）、許可・サインインを待っていた物、使うツールが今も上限の物（下の、上限で待っていた物を除く）、人か PM が止めた課題、人が一時停止した作業、人が Esc で応答を止めた物（Claude Code と Codex の会話の記録で見分ける）、人が止めたプロジェクトの物、自分で終わった物、人が始めた物、レビューと PM の席、新しい会話で続ける物。席ホストが続けている席は、起動し直さないので対象にならない。上限で待っていた担当（どのアカウントも空くのを待っていた時と、別のアカウントに移って、まだ続きを聞いていない時）には、ツールが今も上限でも渡す（2026-12-29）。枠が戻った後に起こす人がほかにいないため。まだ上限なら、断られて前と同じように待つ。gwt だけが終わり、プロジェクトのプロセスが残っていた時は、そこで待っていた席が打つはずだった文と、断られたアカウントを、開き直した席へ渡す。
- **FR-077**（2026-12-29）: 人の言葉が上限で断られ、別のアカウントで会話を続ける時、その言葉は新しい会話の端末に届くまで gwt が持つ。端末がほかの書き込みに使われているなどで送れなかった時は、捨てずに送り直す。gwt が PM を起こす文、窓の選択やポインターの動きは、待っている言葉を消さない。人が端末で自分で打ち始めた時は、送らずに本人に任せる。届いたかもしれない物は送り直さず、同じ言葉を 2 回届けない。その時は、届いていないかもしれないと人に知らせる。新しい会話が gwt の始まりの言葉で始まる時（PM）は、その番が始まったとフックで分かってから、終わりを待たずに渡す。始まる前に渡すと、始まりの言葉が後から混ざり、人の質問と見なされず、答えが残らない。終わりまで待つと、前の会話を引き継いだ PM が、そこに見える質問に先に答え、同じ答えが 2 つ出る。フックが来ない時は 1 分で渡し、いつまでも待たない。待つ間に人が次に送った言葉も上限で断られた時は、前の言葉につないで順に渡す。1 分たっても渡せない時は、待っていることを 1 回知らせる。
- **FR-078**: 止めている途中の端末と、もう無い端末の大きさは変えない。画面の並べ直しで大きさを変える頼みが届いても、断りの知らせを出さない。動いている端末の大きさを変えられなかった時と、人が打った文が届かなかった時は、これまでどおり知らせる。
- **FR-079**（2026-12-29）: Claude Code の選択に、人が端末で番号を 1 つ押して答えた時、その番号は打ちかけの文と数えない（番号だけで決まり、Enter は続かない）。数えると、人が次の文を送るまで、別のアカウントへ手で移す事も、gwt が送る文も待ったままになる。選択の代わりに自分の言葉を打っている間は、今までどおり打ちかけとする。
- **FR-080**（2026-12-30）: PM が別のアカウントへ移る途中（前の端末が片付き、次の端末がまだ無い間）に人が送った言葉は、断らずに預かり、PM が戻ったら順に渡す。上限が明けるのを待つ間と同じ扱いにする。
- **FR-081**（2026-12-30）: gwt が送る文が、画面で質問が開いているために断られた時、その後ろで待っていた、人が端末で押したキーは捨てずに端末へ渡す。断った文は 1 文字も書いていないので、キーは開いている質問への答えになる。後ろで待っていた別の文は、今までどおり送らずに知らせる。文が途中まで書かれたかもしれない失敗では、キーも今までどおり捨てて、打ち直すように知らせる。
- **FR-082**（2026-12-30）: gwt が端末へ知らせを書いている間に人が送った文は、断らずに 5 秒まで待ち、知らせのすぐ後に渡す。それを過ぎても書けない時は、今までどおり送れなかったと知らせる。待つ間に画面で質問が開いた時も、書かずに断る。
- **FR-083**（2026-12-30、不変条件）: 担当や PM の画面で選択が開いている時、gwt は自分で何も選ばない。お金のかかる項目が、どの位置にあっても、初めから選ばれていても同じである。選べるのは人だけで、人が端末やスマホで押したキーと、質問への人の答えは、今までどおり届く。
  - gwt が文の後に押す Enter は、gwt が打った文がツールの入力欄にある時だけ押す。文が画面に出るのを待っても出ず、別の物が選ばれているか、選択か「Enter to confirm」などの案内が出ている時は、押さずに理由を返す。選択は、番号の有無、印の形、文を打つ前から開いていたかによらない。
  - ふつうの文は止めない。絵文字や記号だけの文、案内と同じ言葉を含む文、人が付けた絵や打ちかけの文の後ろに続く文でも、入力欄にあれば押す。
  - 断った文が入力欄に残った時は、gwt が打った後に人の打鍵や貼り付けの残りが無く、入力欄の中身が gwt の打った文と完全に同じ場合に限り、次の文を打つ前に消す。次も同じ文なら、打ち直さずに Enter だけを押す。少しでも違う時、人が打って送っていない文がある時、矢印などで前の文を呼び出した時は、消さず、送らず、入力欄に送っていない文があるので待っていると、送った人に見える形で返す。
  - 入力欄の中で改行するキー（Option+Enter、`\` の後の Enter、Ctrl+J）は、人が文を送ったと数えない。選択画面の中を動かす矢印は、文を呼び出したと数えない。
  - 1 字も打たずに断った PM への知らせは、失わず、後でもう一度送る。
  - 受け取りを確かめられずにもう 1 回押す Enter は、同じ文が入力欄に残っていると画面で確かめられた時だけ押す。確かでない時は押さない。
  - 番号付きの選択が開いている間は、gwt も、gwt の操作を使う担当も、文や数字を打たない。
  - ツールが選択を描いてから gwt がそれを読み終えるまでの間は、画面から知る方法が無い。この間を、読む速さ（1 ミリ秒前後）より長くする待ちを、確かめと Enter の間に入れない。
- **FR-084**（2026-12-30）: 上限になったツールは、上限の知らせより先に、使用クレジットを含む選択画面を開く事がある。そこへ人が文を送った時、gwt が別のアカウントで続ける（または空くのを待つ）なら、文を断らずに預かり、次のアカウントの会話に渡す。選択画面には何も書かない。知らせは 3 秒まで待ち、来ない時と、続けられるアカウントが無い時は、今までどおり断って人に選んでもらう。預かるのは、送信まで含む文だけ。
- **FR-085**（2026-12-30）: 人が押したキーで、前に送った文が入力欄に戻る事がある（送ってすぐ Esc で止めた時、会話を前の所へ戻した時、矢印で呼び出した時）。その後ろに gwt の文を続けて打たない。全部が gwt の打った文だと画面で確かめられた時は、消してから打つ。それ以外は、消さず、打たず、入力欄に送っていない文があるので待っていると、送り方と消し方（Enter、Ctrl+U、Ctrl+C）を添えて返す。人が送るか消せば、次から届く。gwt が打った後に文が戻った時は、Enter を押さない。ツールが自分で出す提案は、文と数えない。提案は、薄い字か地の色に近い字で出るか、キーを押す前から同じ物が出ている。
- **FR-086**（2026-12-30）: 人が打った文を Backspace で全部消した時は、入力欄に送っていない文があると数えない。打った字の数と消した数がちょうど同じ時は、それで分かる。それより多く消した時も、消す前の入力欄に何も無ければ同じ。gwt の打った文が残り得る入力欄では、その文を欠けさせた事もあるので、ツールの画面で入力欄が空だと確かめられた時だけ、無いと数え、その事を見回りを決める側へすぐ知らせる。貼り付け、矢印、Tab、絵文字など、字の数で追えないキーが混ざった時は、今までどおり、送るか Ctrl+C か Ctrl+U で消すまで、あると数える。
- **FR-087**（2026-12-30）: gwt が別のアカウントで文を渡し直す時、本文を打った後、Enter を押す前に、そのアカウントの上限の選択画面が開く事がある。この時は、担当に届いていないと数え、文を持ち続けて、次に空いたアカウントで 1 回だけ渡す。Enter を押した後と、行ごとに受け取るツールへ何行もの文を打った後は、届いたかもしれないと数え、もう一度は打たずに、その事を知らせる。
- **FR-088**（2026-12-30）: 新しい担当の最初の `pane.name` は、その起動が「準備中」から「今の物」へ変わる瞬間と重なると、断られる事がある。担当の操作は、この断りの時だけ、少し待って 3 回まで頼み直す。gwt は、毎回、今の権限で確かめ直す。権限の決まりは変えない。ほかの断りは、頼み直さずに返す。
- **FR-089**（2026-12-30）: gwt が PM を起こす知らせを打った後、Enter を押す前に、PM が動き始めて止まる事がある。残った知らせが窓より長く、入力欄に見えているのがその終わりの部分だけで、その後に人が何も打っていない時、gwt は消さずに、その知らせの Enter だけを先に押す。人が書き足した文は必ず知らせの後ろに見えるので、終わりの後ろに 1 字でも見える時、知らせの始まりや途中だけが見える時は、押さずに待つ。入力欄から出たと画面で確かめてから、次の文を打つ。次も PM を起こす知らせの時は、打たずに次の見回りまで待つ（先に送った知らせの番が始まり、次の Enter が押せずに残るため）。選択が開いている時は押さない（FR-083）。知らせでない文、人が書き足した文、戻ってきた文には使わない（FR-083、FR-085 のまま）。全部が見えている時は、今までどおり消してから打つ。
- **FR-090**（2026-12-30）: 上限がいつ終わるか分からないアカウントを、ずっと外したままにしない。Claude Code は、上限で断られたことを、終わる時刻の出る選択画面より先に知らせる。時刻がまだ無い時は 1 秒まで待って読み直す。それでも無い時は、同じアカウントの上限を gwt がほかの担当から知っていれば、その時刻を使う。後から分かった時も、次にアカウントを見る時（5 分以内）に覚え直す。最後まで分からない時は、30 分後にもう一度試し、また断られるたびに間を倍にする（長くて 4 時間）。試す時も、選択画面の項目は選ばず（FR-083）、使うたびにお金がかかるアカウントには、本人の「はい」が無ければ移らない。
- **FR-091**（2026-12-30）: 人が書きかけの時に Ctrl+C か Ctrl+U を押しても、書きかけが消えたとはすぐ数えない。仕事中のツールは Ctrl+C を「仕事を止める」と受け取って書きかけを残し、Ctrl+U は何行かのうち 1 行だけを消す事がある。画面の入力欄が空になったか、ツールの提案だけになったのを見てから、消えたと数える。止めた仕事の文が後から入力欄に戻った時も、戻った文を書きかけと数える。画面に入力欄が見つからないツールでは、キーのとおり消えたと数える。入力欄が一度空に見えた後や、画面が描き直される間に戻った文も、ツールの提案とは数えない。戻った文が gwt の打った文だけの時は、書きかけと数えず、gwt が次を打つ前に自分で消す（FR-085）。Ctrl+C の後に、何も打たないキー（Esc、矢印、マウス）を押しただけでは、数え方を変えない。書きかけが残っている間、gwt は PM を起こす知らせを打たない。
- **FR-092**（2026-12-31）: Codex の入力欄は、端末や版で見た目が変わる。上下に線がある物と、空の行で区切る物があり、下の行の数も、印の字（`›` と `»`）も同じではない。gwt は、入力欄の終わりを、線や下の行だけに頼らず、カーソルでも見分ける。Codex は、文を打つ欄にだけカーソルを出し、項目を選ぶ画面では隠すためである。印からカーソルまでが gwt の打った文だけなら、文の長さと、まわりの見た目に関わらず Enter を押す。カーソルが文の後ろに無い時は、上下の線の間がその文だけか、空の行で区切った見た目で見分ける。選択の項目に書き添える欄は、入力欄と同じ形で出るので、Enter で答えると書いてあれば押さない。線の間でほかの字と並ぶ文にも、項目と見分けられないので押さない。押せなかった文だけが、または書きかけの後ろに、残っているのが見える時は、その後ろに何も打たない。同じ文だけがあれば Enter だけを押し、違う文なら消してから打つ。ほかの字と並ぶ時は、送っていない文があると返して待つ（FR-085）。担当や PM に文が届いた証拠は、画面ではなく、ツールの受け取りの知らせ（`UserPromptSubmit`）である。
- **FR-093**（2026-12-31）: 担当や PM の入力欄には、今の gwt が打っていない文が残っている事がある（gwt を開き直す前から残っていた文、人が今書いている文）。gwt は、打つ前に、入力欄のカーソルより前に文があるかを画面で確かめる。あれば、消さず、その後ろに打たず、一緒に送らず、送っていない文があると返して待つ（FR-085 と同じ返事）。ツールの提案はカーソルより後ろに出るので、文と数えない。貼り付けた画像の印も数えない。送ったばかりの文は少し遅れて消えるので、1 秒まで待つ。gwt が Enter を押したのに残った文は、もう一度 Enter を押して先に送り、次の文はその後に送る。画面の描き途中を空と読み違えないように、空に見えてから少し待つ。Claude Code がカーソルを隠す時（人が別の窓を見ている時）と、長い文で印の行が見えない時も、同じように見分ける。カーソルが入力欄の中に無いツールでは、今までどおり打つ。PM を起こす知らせも同じで、残った文があれば打たずに、次の見回りまで待つ。Enter を押さなかった文は、届いていないと数え、同じ発言をもう一度送れる。貼り付けの印の無いツールに何行もの文を打った時は、途中の行が届いたかもしれないので、数えない。スマートフォンでは、送れなかった発言の下に、内側の言葉でなく「The PM's terminal holds words that were not sent.」と出し、「Clear them and send」を 1 回押すと、残った文を消してから送る。消すのは人が押した時だけで、PM の仕事を止めず、ツールを終わらせないキー（Backspace）を使う。何も残っていなければ、送るだけになる。
- **FR-094**（2026-12-31、#9844）: 担当が `execution.continue` か `execution.adopt` で次の世代に移っても、同じ端末の同じプロセスなら、同じ担当として扱う。gwt は、移った事を担当へ返す前に、動いているプロセスの側の記録も新しい世代に合わせる。そのすぐ後に届いた文、停止、窓を閉じる操作は、断らずにこの担当へ届ける。合わせられなかった時は、移った事は取り消さず、gwt が自分でやり直す。やり直しは、失敗が続くたびに間を倍にし（5 秒から、長くて 30 秒）、担当が動いている間は続ける。窓を閉じる時にまだ合っていなければ、その場で合わせて閉じる。移る直前に頼まれて、まだ済んでいない停止も、同じプロセスに効く。担当を別の作業へ移すための停止だけは、移す側が自分で確かめ直すので、そのままにする。gwt が入れ替わって担当の端末を引き継いだ時も、記録が前の世代のままなら合わせる。合わせるのは、Session、ホスト、起動の回、プロセスの番号と始まりの時刻が全部同じ時だけとし、別のプロセスには触らない。
- **FR-095**（2026-12-31、#9844）: 担当がどう終わっても（完了、失敗、途中で終わった、強制終了、窓を閉じた）、枠、担当の印、窓は一緒に片付く。次の世代に移った後の担当でも同じにする。
- **FR-005**: Interrupted auto-resume は exact provider session id、existing worktree、single live conversation、retry budget をすべて満たす場合だけ、同一 window で行う。recovery 中に transient Stopped、Work Done、finished notice を確定せず、success または terminal INTR だけを投影する。
- **FR-006**: Interrupted detail は終了直前の non-empty screen tail、classification reason、retry count、auto/manual recovery result を保持する。
- **FR-007**: explicit STOP は PTY を停止し、Work-backed Session では停止完了応答前に Paused Work を耐久記録し、window を in-memory の `persist=false` として current app session 内だけ保持する。Session の Stopped と `restore_window_on_startup=false` は一つの durable update 境界で記録する。Pause 永続化失敗は STOP 自体を妨げないが、可視化して再試行可能にする。Stop All も同じ per-window contract を使う。（廃止済み：設計正本 #7007 項目 259(2),179(5) の決定「全エージェント停止は廃止する」により、この行のうち「全エージェント停止 / Stop All」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-008**: terminal stop は Work を Done にせず Paused とし、window を `persist=false`、Session を Stopped / restore-disabled にする。
- **FR-009**: app shutdown teardown は live Agent window の `persist=true` と Session の Running / Idle / Waiting を維持し、Stopped に書き換えず exact restore compatibility を保つ。
- **FR-010**: 新規の current-session stopped window は `persist=false` により disk snapshot へ書かない。bootstrap、Open Project、Reopen Recent の Agent-family recovery は旧 snapshot / crash residue に対し、Session lifecycle classification → exact identity / retry budget decision → Stopped または unresumable placeholder prune → frontend snapshot の順で行う。Stopped、explicit/terminal evidence と整合する restore-disabled、missing/unparseable Session、missing exact provider id、missing worktree、duplicate loser は auto-run せず、frontend 初期 snapshot 前に canvas から除去する。
- **FR-011**: legacy non-Stopped exact Session の compatibility restore と exact-resumable Interrupted recovery は維持する。
- **FR-012**: backend は stopped/interrupted と既存 restartable Error の Agent-family window ごとに restart availability と user-facing reason を明示する。availability が false の control は disabled とし、race 後の restart rejection も origin client へ明示する。accepted Restart は existing-window target として同じ raw/combined id、geometry、transcript に exact Session PTY を attach し、成功時だけ `persist=true` に戻す。preflight / launch failure は既存 window を保持する。
- **FR-013**: stopped window は terminal body の input を有効に保つ。scroll/copy、titlebar drag、resize、tab activation、Close、利用可能な Restart も維持する。gwt は runtime state が Stopped であることを理由に input path を遮断してはならない。入力は exact resume の暗黙トリガーとして扱い、resume 不能時も入力を捨てずに理由を提示する。read-only lock は本 SPEC の contract から削除する（2026-08-14 addendum による改訂）。（一部置き換え、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。窓、窓のタブ、Fleet Minimap は無いので、titlebar drag、resize、tab activation は当てはまらない。止まったセッションでも入力と scroll/copy を保つこと、入力で再開することは有効。削除せず明記して残す）
- **FR-014**: frontend Agent telemetry は running / idle / waiting / error / stopped / interrupted を使う。Stopped は chip Stopped、tab STOP、Interrupted は chip Interrupted、tab INTR とする。runtime done mapping、Agent finished toast、Agent window whole-opacity dimming を削除する。離席時の sustained-run notice は factual な Agent stopped / Agent interrupted に限定し、finished / done flavor を生成しない。（一部置き換え、2026-12-25 に明記：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。窓、窓のタブ、Fleet Minimap は無いので、tab STOP と tab INTR の表示は当てはまらない。止まったことと中断したことを分けて示すこと、done の表示を作らないことは有効で、セッションの一覧と端末の表示に当てはめる。削除せず明記して残す）
- **FR-015**: Status Strip の MISSION cell、done/agents computation、complete styling を削除する。Work lifecycle の Done UI と --color-state-done token の Work 用途は維持する。
- **FR-016**: retry exhausted INTR は Issue Monitor へ failure signal として伝播し、completion signal として扱わない。この failure class の UI finalize は current app session の window を自動 Close せず、transcript（input 有効）、detail、manual recovery affordance を保持する。
- **FR-017**: UI 変更は Operator Design System tokens と既存 window primitives を使用し、stopped/interrupted state の contrast、focus、reduced-motion、English-only copy を満たす。
- **FR-018**: Shell と non-Agent process restore、Work Done/Discarded、Close Guard、existing error recovery を本変更で退行させない。
- **FR-019**（#3504 addendum）: backend-owned の provider-aware classifier は高信頼な Claude Code と Codex の tool-approval screen structures のみを認識する。Frontend、PM guidance、`pane.list` は terminal text を独立に parse しない。
- **FR-020**（#3504 addendum）: classifier は positive result を既存の Agent runtime `Waiting` state へ合成する。PTY terminal evidence が最優先、positive live approval overlay は Running/Idle hook evidence より優先、それ以外は既存の合成を変更しない。
- **FR-021**（#3504 addendum）: Detection と clearing は transition-idempotent かつ process-local である。Repeated redraw output は status transitions を繰り返し発せず、clearing は最新の underlying hook/lifecycle state を復元する。
- **FR-022**（#3504 addendum）: 一つの合成値が既存の window-state/status broadcasts、workspace projection、project-scoped `pane.list`、Operator WAITING surfaces、attention toaster を通じて全 client へ流れる。
- **FR-023**（#3504 addendum）: PM supervision は `pane.list` を project-wide の manual/Monitor pane projection として扱い、`pane.read` は bounded diagnosis のみに使い、Issue Monitor lifecycle/slot state は変更しない。
- **FR-024**（#3504 addendum）: Tests は supported provider prompts の sanitized positive fixtures と、prose、partial frames、shell panes、unsupported providers、navigation input、duplicate redraws、clear/re-entry、hook progress、terminal exit の negative fixtures をカバーする。Unknown または ambiguous なケースは prior state を保持する。
- **FR-030**（2026-08-15 addendum）: Agent window の自動 Close は Work outcome が Done かつ delivery settlement が clear（`ecr_status=completed` / `binding_state=terminal` / `settlement_severity=clear` / `open_obligations=[]`）であることを唯一のトリガーとする。runtime state（Idle / Stopped）や PTY 終了を単独のトリガーにしてはならない（FR-001 の分離を維持する）。
- **FR-031**（2026-08-15 addendum）: 自動 Close は「session の graceful 終了 → window Close」の順で行い、Close 後に同一 Session が input-triggered resume で復活してはならない。Close は `persist=false` と `restore_window_on_startup=false` を一つの durable update 境界で確定する。
- **FR-032**（2026-08-15 addendum）: Error / Interrupted / Blocked / open obligation が残る Agent は自動 Close の対象外とする（FR-016 と診断保持方針を維持する）。自動 Close 対象外である理由は window 上で判別可能にする。
- **FR-033**（2026-08-15 addendum）: 自動 Close の直前に短い猶予（既定 10 秒）と取り消し導線を提示する。猶予中にユーザーが操作した場合は Close を中止し、以後その window では自動 Close を再試行しない。（後述 FR-045 / #3927 successor addendum により猶予既定 60 秒・取消し不可へ supersede された。）
- **FR-034**（2026-08-15 addendum）: 自動 Close は設定で無効化できる（既定は有効）。無効時は現行どおり手動 Close とし、完了済みであることを window 上で明示する。（#3927 successor addendum により supersede された。）
- **FR-035**（2026-08-15 addendum）: 自動 Close された Work の transcript・summary・verification 記録は Close 後も Work 側から参照可能でなければならない。window 除去が唯一の保管場所であってはならない。
- **FR-036**（#3756、durable failure before cleanup）: Issue Monitor-owned pre-PTY launch failure は、owner Issue と failure reason の durable LaunchFailed commit を close の必須前提とする。runtime-local Error status、terminal output、Board post のいずれか単独を acknowledgement としない。
- **FR-037**（#3756、exact post-finalize cleanup）: durable commit 成功後、同じ launch flow が保持する exact window identity を既存 post-finalize close primitive へ渡す。close は persisted canvas/session restore state を除去するが、別の live target を再解決しない。
- **FR-038**（#3756、fail-closed retention boundary）: Monitor context または durable acknowledgement が無い failure、manual launch、post-PTY Error / Interrupted / Blocked / open obligation、`needs_human` evidence source は自動 close しない。commit と close の間で対象 identity が一致しない場合も保持側へ倒す。
- **FR-039**（#3756、single control transition and durable diagnostics）: post-finalize close は LaunchFailed commit 後の local teardown であり、同じ failure を WindowClosed として再度 Monitor control transition へ送らない。failure reason と recovery/disposition は pane 消滅後も Issue Monitor / Work evidence から参照可能でなければならない。
- **FR-040**（#3756 Phase 10 audit correction、admission-time lifecycle identity）: 非同期 launch work 開始前に process-local lifecycle generation を捕捉し、`LaunchComplete`、pending launch context、durable delivery state、timeout/restart replay、post-ack cleanup を通じて伝播する。Raw window id 単独では mutation や close を授権せず、generation の欠落や不一致は fail closed とする。
- **FR-041**（#3756、shared detached cleanup）: durable LaunchFailed acknowledgement 後、exact target を Issue #3783 の generation-fenced detached finalizer へ enqueue する。GUI event thread 上で durable workspace projection を同期的に待たず、#3756 専用の並行 finalizer を作らない。
- **FR-042**（#3756、retryable durability boundary）: durable absence write の失敗または outcome unknown は exact retry obligation または inspectable pane を保持する。durable cleanup が settle する前に delivery state を不可逆に破棄しない。Restart replay は具体的 failure reason を保持し、証拠の欠落を close の許可へ変換しない。
- **FR-043**（#3756、post-PTY retention authority）: 既存の autonomous `agent_failed` handling は post-PTY Error / Interrupted / Blocked / `needs_human` panes を close してはならない。durable failure acknowledgement と durable pane disposition は別個の事実である。
- **FR-044**（#3927、canonical terminal predicate）: Terminal cleanup は Issue-linked Session と、(a) ECR Completed + Terminal binding + clear settlement + settlement obligation なし + open action obligation なし、(b) durable な current-generation closed-Issue record、(c) durable Monitor launch revocation のいずれかを要求する。欠落、stale、corrupt、unreadable な事実は fail closed とする。（2026-11-13 #7016 により明確化: terminal convergence は Monitor ownership を canonical physical owner pane identity で評価しなければならない。GUI projection alias は同一 Session でも異なり得て、それ単独では ownership 喪失の証明にならない。GUI alias は canvas、close target、lifecycle generation の識別には引き続き使われる。timeout、orphan cleanup rule、upstream claim authority は変更しない。）
- **FR-045**（#3927、runtime-owned bounded convergence）: bounded な off-event-loop scan が terminal facts を観測し、Tao thread が grace candidates を追跡する。既定 grace は 60 秒で Agent settings で設定可能である。Activity は authoritative terminal cleanup を取り消さず、eligibility 喪失で candidate は reset される。
- **FR-046**（#3927、exact shared finalization）: close 前に raw window id、linked Session id、process-local lifecycle generation を再検証する。Session を Stopped かつ restore-disabled とし、persisted canvas entry を除去し、既存の generation-fenced detached finalizer へ enqueue する。第二の teardown substrate や重複する Monitor transition を追加しない。（#7016 の明確化は FR-044 と同じ。）
- **FR-047**（#3927、restore admission fence、#4143 reopen amendment を含む）: Automatic startup と project-open restore は terminal cleanup と canonical Work facts を共有するが、spawn-admission decision は別に行う。local HEAD が origin/develop に既に含まれる場合は spawn しない。closed/merged owner は、診断 window を AS-42 の下で保持すべき場合でも spawn しない。Restore は active、queued、in-flight launches を通じて worktree あたり最大 1 Session を admit する。pending window の close は reservation を解放する。Manual Restart は明示的な user action のままで、automatic suppression は保持された診断を破棄しない。（v5 で例外を追加：「worktree あたり最大 1 Session」は既定として残す。PM の有効な割当を持つ同居の席は、割当ごとに 1 Session まで、同じ予約のまま復元する。割当のない窓は、この例外の対象にしない。上記のほかの条件は、同居の席にもそのまま適用する。根拠：2026-12-23 に承認された追補案、Issue #8144、段0 の反例 9）（v8 で明確化：未コミットの変更がある場所は、HEAD が origin/develop に含まれていても、取り込み済みとみなさない。gwt 自身が書く記録（`.gwt/` の下）だけの変更は、変更に数えない）
- **FR-048**（#3927、failure disposition ordering）: Pre-PTY Monitor failure は具体的 error を log し、exact close の前に LaunchFailed を durably commit する。admission-time lifecycle generation は LaunchComplete と acknowledgement を通じて運ばれる。Post-PTY failure、NeedsHuman、acknowledgement failure、persistence failure、identity mismatch は pane と evidence を保持する。
- **FR-049**（#3927、fallback-only PM contract）: gwt-pm は設定された runtime grace 経過後にのみ window を inventory でき、canonical owner/settlement/diagnostic state を再読し、runtime convergence が demonstrably missed した場合に限り exact inert target を close できる。AGENTS.md は本機能の execution contract ではない。
- **FR-050**（転記時付番、原典 #4131 第 1 項）: 実行中の判定は exact child/process group の実在に基づく。Host の生存だけで消失した child を live としない。起動途中・他の生存 runtime・不確かな identity の保護は維持する。終了していて、親の回収を待つだけの process は、実在に数えない。
- **FR-051**（転記時付番、原典 #4131 第 2 項）: 正確な child 消失は既存の owner/Session lease と generation 再検証を経て回収する。manual handoff の証拠を捏造せず、既存 reaper と次回 launch の経路を使用する。unique commit の継承も同じ実体判定で保全する。
- **FR-052**（転記時付番、原典 #4131 第 3 項）: Open の Launched 行が active/window/delivery に追跡されず、live pane もなく、ECR が Active または reaper Interrupted の場合、scan と JSON reconcile は再候補化する。Completed/明示 Blocked/Unknown は再 queue しない。
- **FR-053**（転記時付番、原典 #4131 第 4 項）: Closed Issue の残存 launch binding は除去し、古い pane の再観測で readopt しない。正常な追跡復元は維持する。
- **FR-4783-1**（2026-10-15）: Automatic startup/project-open restore は Completed および Blocked execution generations（interrupted diagnostic sessions を含む）を、ledger を変更せずに拒否しなければならない。既存規則が要求する診断は保持する。
- **FR-4783-2**（2026-10-15）: Completed execution evidence が automatic window cleanup を授権するのは execution writer Session が current window Session と一致する場合のみである。前任者の completion が fresh な linked-owner launch を settle したり kill したりしてはならない。Unreadable identity は fail closed とする。
- **FR-4783-3**（2026-10-15）: exact terminal delivery は retry を消費せず slot を解放する。次の candidate scan が owner open、unchecked acceptance criteria、active launch / hold なしを観測したら、その row を即座に queue へ戻す。Completed/closed owners と fully checked criteria は terminal protections を保持する。
- **FR-4783-4**（2026-10-15）: Status は durable identity が除去されても daemon lifecycle state を保持する。tracking の欠落が queued daemon row を捏造してはならない。
- **FR-054**（転記時付番、原典 #5495）: Clarifies AS-09/AS-11: pane.close and GUI Close must durably disable startup restore for the same explicitly closed unbound Session even when normal hook metadata changed after its in-memory cache snapshot. A Session without an Issue or execution binding is covered. Preserve newer metadata and reject a replacement Session or newly acquired execution binding. App shutdown without explicit Close preserves existing restore eligibility. AC-1..4 remain owned by Issue #5495; do not close this broader SPEC.
- **FR-055**（転記時付番、原典 #6955）: terminal status event が explicit Close の dispatch 前に pane の physical writer を除去する場合がある。Writer の不在は captured runtime の exact teardown を妨げてはならない。既存の permission と lifecycle identity checks が権威であり続け、生存する replacement writer を revoke してはならない。既存の owner reconciliation が genuine teardown failures を扱い、第二の Close は不要である。
- **FR-056**（転記時付番、原典 #7968「精算済み実行の PTY 後始末」）: gwt の後始末が終了させた対象 PTY は Stopped として投影し、エラーのトースト・デスクトップ通知および Monitor の AgentFailed を発生させない。自然な非ゼロ終了はエラーの詳細と末尾出力を保持する。

### #4143 empty placeholder boundary（PM ruling 2026-09-15）

landed な automatic restore が linked Work を持たない場合、その placeholder を除去し将来の restore を無効化できるのは、placeholder に runtime、diagnostic text、failure status/exit signal、nonterminal/unknown Execution のいずれもない場合に限る。不確かなケースは spawn せず window を保持する。persisted Agent Error status は restore normalization を通じて保持し、診断が次世代で見かけ上空の Stopped window になってはならない。Shell restore の振る舞いは変更しない。

### #4783 AC-R8: orphan Work visibility after restart

restart 後、agents が去った active Issue-linked Work が不可視で close 不能になってはならない。canonical persistent Work rows を保持しつつ Session actions を重複排除する。Issue Related Work surface では、current active projection が manual close を授権する場合に限り、その exact child Work に対してのみ既存の Done/Discard actions を公開する。Unknown、live、terminal targets は既存の close protections を保持する。branch fallback から close authority を推論したり、departed work が完了したと自動で主張したりしてはならない。Other は non-Issue Work に制限される。Issue #4783 が本 repair を所有し、#4249 が既存の guarded close operation を供給する。

## 受け入れ基準

- **AC-001**（原典 AS-01）: Agent process が Stopped であるとき、window、tab、Fleet Minimap、toast を確認すると、window chip は Stopped、tab cue は STOP となり、DONE、done telemetry、Agent finished は表示されない。（読み替え、2026-12-25：自由配置キャンバスと窓の自由配置は廃止し、画面の固定レイアウトに置き換えた（設計正本 #7007 の決定。docs/design/issue-7007/spec-coverage.md 第4部）。窓、窓のタブ、Fleet Minimap は無い。確かめる場所は、セッションの一覧、端末の表示、知らせと読む。DONE、done telemetry、Agent finished を出さないことは有効）
- **AC-002**（原典 AS-02）: Work が明示的に Done へ遷移したとき、Work surface を確認すると、Work の Done 表示と既存操作は維持され、Agent runtime state とは独立している。
- **AC-003**（原典 AS-03）: Agent windows が存在するとき、Status Strip を確認すると、stopped/total を完了率として示す MISSION cell は存在しない。
- **AC-004**（原典 AS-04）: provider Stop hook が正常完了したとき、runtime state を合成すると、Agent は Idle となり、Stopped、Interrupted、Done のいずれにもならない。
- **AC-005**（原典 AS-05）: 稼働中の Work-backed Agent window で user が STOP を実行すると、PTY は停止し、Work は Paused、window と既存出力は現在の app session 内で保持される。
- **AC-006**（原典 AS-06）: current-session stopped window で user が scroll、copy、move、resize、tab activate、Close、および terminal への入力を行うと、すべて成功する。gwt は stopped を理由に input を拒否しない。window 全体は減光または pointer-disabled にならない。（一部置き換え、2026-12-27 に明記：止まった担当の端末に打った文が、そのまま入力になる部分と、窓を動かす・大きさを変える部分は廃止。打った文はそのタスクの会話の入力欄に入り、続けて書ける。自由に置ける窓は無い。止まっていることを理由に操作を拒まず、読む・写すができることは有効。FR-073）
- **AC-007**（原典 AS-06b）: stopped window で exact resume prerequisites が揃うとき、user が terminal へ入力すると、Restart を明示的に押さなくても同一 window / 同一 conversation で exact resume が開始し、入力された文字列は resume 後の agent へ最初の入力として届く。取りこぼしてはならない。（一部置き換え、2026-12-27 に明記：端末に打っただけで再開する部分は廃止。打った文は会話の入力欄に入り、送った時に再開する。書いた文が、再開した担当の最初の入力として欠けずに届くことは有効。FR-065・FR-073）
- **AC-008**（原典 AS-06c）: stopped window で exact resume prerequisites が欠けているとき、user が terminal へ入力すると、入力は破棄されず、resume できない具体的理由と代替導線が同じ window 内に即時表示される。無反応にしてはならない。
- **AC-009**（原典 AS-07）: exact restart prerequisites が揃う stopped window で Restart を実行すると、同じ window id と geometry で同一 conversation が再開し、既存 transcript に新しい出力が続き、window は `persist=true`、Session は startup restore eligible に戻る。
- **AC-010**（原典 AS-08）: restart prerequisites が不足または起動直前に失効した stopped window では、UI を確認または Restart を実行すると、Restart は利用不能として表示され、具体的理由と Work から Resume する代替導線が常時見え、失敗は silent にならない。
- **AC-011**（原典 AS-09）: stopped window で Close を承認すると、window は即時に canvas から除去され、Work は明示的に閉じない限り Done にならない。
- **AC-012**（原典 AS-10）: explicit STOP または terminal stop が確定した Session では、gwt を再起動すると、停止 window は復元も auto-resume もされず、Work の Paused state、Session history、logs は保持される。
- **AC-013**（原典 AS-11）: app shutdown 時に Running / Idle / Waiting で、exact resume prerequisites を満たす未 Close Session は、gwt を再起動すると既存の exact restore 契約どおり同一 conversation が復元される。
- **AC-014**（原典 AS-12）: legacy Stopped Session、missing Session file、missing exact provider id、missing worktree のいずれかを持つ Agent placeholder は、startup recovery を行うと fail-safe で agent を自動実行せず placeholder を canvas から除去する。
- **AC-015**（原典 AS-13）: Shell など non-Agent process window は、gwt を再起動しても本 SPEC の Agent pruning は適用されず既存 restore 契約を維持する。
- **AC-016**（原典 AS-14）: last hook event が PostToolUse で completed Stop boundary がない状態で PTY が exit code 0 で終了すると、Session と window は Interrupted、tab cue は INTR となり、終了直前の screen tail と理由が detail に残る。
- **AC-017**（原典 AS-15）: 最初の連続 interruption で exact resume prerequisites が揃うとき、Interrupted を確定すると同一 window / conversation を一度 auto-resume する。
- **AC-018**（原典 AS-16）: auto-resume 後に二度目の連続 interruption が発生し連続回数が 2 に達すると、それ以上 auto-resume せず INTR と detail を保持し、manual Resume 導線を示す。
- **AC-019**（原典 AS-17）: exact provider id がない、worktree がない、または duplicate live conversation があるとき、Interrupted を確定しても auto-resume を試行せず、理由を表示して別 conversation を起動しない。
- **AC-020**（原典 AS-18）: Given completed provider Stop boundary または user の manual Restart / Resume が成功する、When interruption counter を更新する、Then連続 interruption count は 0 に reset される。
- **AC-021**（原典 AS-19）: Issue Monitor 対象 Agent が interruption retry を使い切ると、terminal INTR が確定したとき Issue Monitor は agent failure として扱い、Issue / Work の完了にはせず、current app session では INTR window（input は有効のまま）、detail、Restart / Work Resume 導線を保持して自動 Close しない。
- **AC-022**（原典 AS-20）: user が明示 STOP または Close を行った後に late PTY status event が到着しても、explicit intent が優先され、Interrupted auto-resume は発動しない。
- **AC-023**（原典 AS-21、#3504）: Given a live Claude Code or Codex Agent pane, When a supported tool-approval prompt is fully rendered, Then the backend classifies the window as `Waiting` within the same rendered-output update and project-scoped `pane.list` reports `waiting` for either a manual or Issue Monitor-launched pane.
- **AC-024**（原典 AS-22、#3504）: 分類された approval wait があるとき、operator が prompt を submit / cancel する、trusted provider progress hook が到着する、または PTY が terminal state に達すると、approval overlay は消去され、window は lifecycle と hook evidence が示す state へ戻る。
- **AC-025**（原典 AS-23、#3504）: 一つの approval-wait episode で provider が同じ prompt を繰り返し再描画しても、clients は一つの effective transition を受け取り、既存の attention toast は繰り返されない。window が approval wait を離れて再び入った場合は新しい attention toast が許される。
- **AC-026**（原典 AS-24、#3504）: 通常の長時間出力、approval 文言に言及する prose、部分的に描画された prompt、unsupported provider、non-Agent pane の出力は分類されても window を `Waiting` に変更しない。
- **AC-027**（原典 AS-25、#3504）: PM が project を監督し `pane.list` が `waiting` を報告するとき、PM はそれを即時の human-attention signal として扱い、bounded context のために `pane.read` を使ってよい。manual pane に対して `issue.monitor.status=needs_human` を捏造しない。
- **AC-028**（原典 AS-26、#3504）: Given an approval wait, When gwt reports or displays it, Then gwt neither approves nor rejects the request, does not change the self-only `pane.send` authority, and does not persist or post raw command or prompt text to Board/Work history.（2026-12-26 追記）許可に限らず、画面が選ぶ答えを待っている間、会話から送る文は届けずに理由を返す。答えるのは端末からの入力だけとする。
- **AC-029**（原典 AS-27、#3756 addendum）: Work Done、delivery settlement clear、open obligations なしの Agent window だけが grace 後に自動 close される。
- **AC-030**（原典 AS-28）: Error / Interrupted / Blocked / open obligation がある window は settlement auto-close されない。
- **AC-031**（原典 AS-29）: grace 中の user interaction または設定無効化は settlement auto-close を取り消す。（#3927 successor addendum により supersede された。）（廃止、2026-12-27 に明記：利用者の操作では、終わった担当の片付けを取り消さない。片付けまでの猶予は初めは 60 秒で、設定で変えられる。FR-045、#3927）
- **AC-032**（原典 AS-30）: settlement auto-close は session 終了と persist/restore 無効化を durable に確定し、同一 window を復活させない。
- **AC-033**（原典 AS-31）: close 後も summary、verification、診断 evidence を Work 側から参照できる。
- **AC-034**（原典 AS-32、#3756）: Issue Monitor が exact Agent window を起動し、PTY/session identity 確立前に launch が失敗したとき、failure reason と owner Issue が Issue Monitor へ durable に commit され、その acknowledgement 後に同じ window だけが close される。restart 後に同 window を復元しない。
- **AC-035**（原典 AS-33、#3756）: Issue Monitor failure commit が拒否、失敗、または outcome unknown のとき、window は Error と診断を保持し、自動 close されない。
- **AC-036**（原典 AS-34、#3756）: manual/non-Monitor launch error、または PTY 確立後の Error / Interrupted / Blocked / open obligation のとき、本 addendum の cleanup は発火せず、既存の診断・recovery policy が保持される。
- **AC-037**（原典 AS-35、#3756）: durable LaunchFailed acknowledgement が重複 delivery されるか、対象 window が既に absent のとき、cleanup は exact window identity に限定され、replacement / foreign window を閉じず、二重の Monitor control transition を生成しない。
- **AC-038**（原典 AS-36、#3756 Phase 10 audit correction）: 非同期 Monitor launch が raw window id W で admit され、launch 完了前に W が close され successor が W を再利用したとき、旧 completion/failure は successor を mutate も close もしない。exact lifecycle generation は admission 時に捕捉され、pending context、completion delivery、timeout/restart replay、acknowledgement、cleanup を通じて付随する。
- **AC-039**（原典 AS-37）: LaunchFailed acknowledgement が成功したが durable absence persistence/finalization が失敗または outcome unknown のとき、runtime は retryable な exact-generation cleanup obligation を保持するか pane を保持し、唯一の retry signal を消費しない。Restart recovery は元の具体的 failure reason を保持する。その reason を証明できない場合、pane は generic diagnostic へ置換されて close されるのではなく保持される。
- **AC-040**（原典 AS-38）: Given autonomous `agent_failed` is acknowledged after PTY/session establishment, or the pane is Error / Interrupted / Blocked / `needs_human`, then the acknowledgement does not auto-close the pane. Only a later authoritative disposition satisfying the existing settlement/diagnostic contract may make it eligible for exact cleanup.
- **AC-041**（原典 AS-39）: pre-PTY cleanup が eligible になったとき、PTY termination、projection persistence、durable absence work は Tao event thread 上の同期 wait ではなく shared detached finalizer を通じて実行される。Late completion は捕捉された lifecycle generation へ fenced されたままである。
- **AC-042**（原典 AS-40、#3927）: Issue-linked Agent window の ECR が Completed、binding が Terminal、settlement が clear、settlement/action obligation が open でないとき、configurable grace（既定 60 秒）経過後に runtime は PM や agent の協力なしにその exact window を close する。user interaction は取り消さない。
- **AC-043**（原典 AS-41、#3927）: Issue-linked Agent window の Issue に durable Closed record がある、または durable Monitor launch tracking が failure/needs-human hold なしに revoked されたとき、grace 経過後に runtime は捕捉された window/session/lifecycle generation のみを close する。
- **AC-044**（原典 AS-42、#3927）: active Monitor tracking（settlement なし）、linked Issue なし、NeedsHuman、Error / Interrupted / Blocked、open obligation、unreadable canonical state、uncommitted diagnostic のいずれかがある場合、automatic terminal cleanup は window を close しない。
- **AC-045**（原典 AS-43、#3927）: persisted Agent window が AS-40 / AS-41 の下で既に eligible なとき、startup bootstrap、Open Project、Reopen Recent restore が評価すると、Session は restore-disabled とされ placeholder は spawn 前に除去される。late state change は attach/completion 時に再検証され、同じ exact close path へ収束する。
- **AC-046**（原典 AS-44、#3927）: Issue Monitor-owned restore または launch が PTY/session attachment 前に失敗したとき、具体的 failure reason が gwt.log に書かれ owning Issue Monitor error として durably acknowledged されると、同じ launch generation が shared detached finalizer を通じて close される。acknowledgement の欠落、persistence failure、generation mismatch は diagnostic pane を保持する。
- **AC-047**（原典 AS-45、#3927）: Issue link のない manual window、post-PTY agent failure、NeedsHuman evidence のいずれでも、failure acknowledgement や stopped/idle badge はそれを close しない。Transcript と recovery evidence は inspectable なまま保持される。
- **AC-048**（原典 AC-4131）: Host のみ生存する exact child 消失ケースの診断と実際の回収、unique commit 継承、Open orphan の再候補化、Closed binding の除去が回帰テストで確認できる。正常な live holder と明示終端の保護を維持する。
- **AC-049**（原典 AC-4143-5）: Automatic restore は HEAD が locally recorded origin/develop の ancestor または equal である worktree を拒否する。Startup は network fetch を行わない。利用不能な ref は landing の証明を与えない。resident PM は durable PM registration が Session と project の canonical PM worktree の双方に一致する場合に限り既存の automatic-resume contract を保持する。Path shape や detached HEAD 単独では不十分である。通常の Issue/manual worktrees は ancestry refusal の対象であり続ける。（v8 で追加：未コミットの変更（未追跡のファイルを含む）がある場所は、取り込み済みとみなさない。gwt 自身が書く記録（`.gwt/` の下）だけの変更は、変更に数えない。変更の有無を読めない場所も、取り込み済みの証明が無いものとして扱う。変更の確認は、HEAD が含まれると分かった時だけ 1 回行う。検証方法：自動テスト）
- **AC-050**（原典 AC-4143-6）: Automatic restore は startup queue、project-open restore、既存の active/in-flight windows を通じて worktree あたり最大 1 Session を開始する。（v5 で例外を追加：PM の有効な割当を持つ同居の席は、割当ごとに 1 Session まで開始する。AC-059 を参照）（一部置き換え、2026-12-27 に明記：人が始めた担当は、同じ作業場所に別の担当がいても、同じ会話がもう開いている時を除いて、どれも復元する。スケジューラーが始めた古い起動の重なりを 1 つにまとめることは有効。specs/core/execution-gate-removal.md FR-006）
- **AC-051**（原典 AC-4143-7）: Regression tests は landed branch 上の settled Work、unlanded commits を持つ branch、closed owner の diagnostic retention、duplicate reservation/release を含む。
- **AC-052**（原典 AC-4143-8）: Restore logs は suppressed counts と reasons（landed worktrees と duplicate worktrees を含む）を報告する。
- **AC-053**（原典 Interrupted ownership retention AC-1）: WindowState::Interrupted は Issue Monitor terminal classification から除外される。
- **AC-054**（原典 AC-2）: Interrupted window は占有する Issue Monitor slot を保持し、interruption の観測はその slot を解放しない。
- **AC-055**（原典 AC-3）: Regression tests が Interrupted の non-terminal classification と occupied-slot retention の双方を検証する。
- **AC-056**（原典 #4783 acceptance scenarios）: restart 時に Completed/Blocked sessions はいずれも spawn されない。前任者の Completed record を持つ reopened owner は convergence grace の間その新しい window を保持し fresh generation を開始する。settled open/unfinished delivery は次の scan で戻る。inactive daemon Launched は daemon が遷移させるまで visibly Launched のままである。
- **AC-057**（原典 #6955 AC-6955）: writer removal 後に captured runtime を Close すると成功し、その process/output/status resources を drain し、別の pane は responsive なままである。owner shutdown は第二の Close なしに drain する。
- **AC-058**（原典 #4783 AC-R8 の Acceptance、転記時付番）: after cold intake, an orphan Issue-linked Work remains visible, its permitted Done action targets its exact Work id, and a live child is not closable. Existing backend close validation remains authoritative.
- **AC-059**（2026-12-23、Issue #8144）: 同じ worktree に PM の有効な割当を持つ 2 席があり、どちらも FR-047 のほかの復元条件を満たす状態で gwt を再起動すると、2 席とも同じ会話が同じ予約で復元され、二重起動は 0 回である。同じ worktree または同じ Issue に割当のない過去の窓が複数残っていても、同居の席を理由には復元されない（検証方法：2 席と過去の窓を持つ状態からの再起動の自動テスト。FR-047。過去の窓まで復元された #4441 の再発防止を含む）。
- **AC-060**（2026-12-25）: 窓を閉じて終わった担当を ID で読むと、会話の最後の返答と、終わった時の端末の出力が返る。ほかのプロジェクトの担当と、記録の無い ID は、同じ「読めない」になる。
- **AC-061**（2026-12-25）: 止まった担当に文を書くと、再開した担当の起動の最後の引数がその文になる。新しい会話で続ける時は、引き継ぎの文の後ろにその文が付く。
- **AC-062**（2026-12-25）: 動いている担当、場所の無くなった担当、会話の記録の無い担当に文を書くと、何も起動せず、理由が返る。その文が後の起動に混ざることは無い。
- **AC-063**（2026-12-25）: Claude Code と Codex の記録から、言葉だけが順に返り、その間の作業は件数と失敗の数と最後の題名を持つ 1 つのまとめになる。命令の出力は、まとめには含まれず、そのまとめを開いた時にだけ返る（検証方法：自動テスト）。
- **AC-064**（2026-12-25）: 記録に作業が足されると、まとめの ID は変わらずに件数が増え、前に読んだ記録は読み直さない（検証方法：自動テスト）。
- **AC-065**（2026-12-25）: ほかの場所の会話、ほかのプロジェクトの Session、無いまとめの ID では、中身が返らず、読めないことが返る。PM の会話には作業が付かない（検証方法：自動テスト）。
- **AC-066**: Grok Build の Session を開くと、細かく分かれた言葉が 1 つにまとまり、道具の呼び出しが言葉の間に畳まれ、失敗と結果を開いて読める。途中まで書かれた言葉は、次に読んだ時に続きが足される。別の作業の場所の会話は出ない（FR-072。検証方法：自動テスト）。
- **AC-067**: 終わった担当の端末で打った文字が、会話の入力欄に残り、続きもそこに入る。前から書いてあった文は消えない。貼った複数行の文は、改行のまま入る。途中で落ちた担当の窓に `Restart agent` が出て、押すと同じ窓で始まる（検証方法：自動テスト）（FR-073）
- **AC-068**（2026-12-26）: 止めてある課題の席を人が開くと、猶予の時間を過ぎても残る。止める前からあった席は、猶予のあとに閉じる（検証方法：自動テスト）。
- **AC-069**（2026-12-27）: 課題の作業の途中で gwt を終えて起動すると、PM が何も言わなくても、同じ会話の担当が続きを始める。文は 1 回だけ届く。答えを待っていた担当、止めた課題の担当には届かない。どのアカウントも上限で待つ間に gwt が終わっても、機械ごと落ちても、枠が戻ると誰も何もしなくても同じ会話で続く。待つ間に、起動の時の片付けがその作業を「持ち主がいない」として閉じることはない。（検証方法：自動テスト、本物の gwt を使った通し）（FR-076）
- **AC-070**（2026-12-27、AC-049 の続き）: まだ何もコミットしていない担当（読んでいる間、最初の変更の前に答えを待つ間）は、HEAD がベースの上にあっても「取り込み済み」としない。その Session が課題の終わっていない作業を今も持ち、HEAD がベース自身のコミットなら、次の起動で同じ会話を開き直す。（検証方法：自動テスト、本物の gwt を使った通し）
- **AC-071**（2026-12-29）: PM への質問が上限で断られ、別のアカウントで続ける時、gwt が PM を起こす準備で端末を押さえていても、質問は 1 回だけ届き、答えが返る。始まりのフックが遅い PC でも、始まりの言葉の番が始まった後に渡り、答えが 1 つだけ残る。書き込みが途中で失敗した時に、2 回目は送らず、人に知らせる。待つ間に送った次の質問も届く。（検証方法：自動テスト、本物の gwt を使った通し）（FR-077）
- **AC-072**: 動いている担当を Stop すると、「Resize failed」の知らせが出ない。同じ端末へ打った文は、断った事が分かる。（検証方法：Rust unit）（FR-078）
- **AC-073**（2026-12-29）: 質問に番号だけで答えた後、打ちかけの文は無いと数える。自分の言葉を打っている間と、選択の無い入力欄に数字を打った時は、打ちかけとする。（検証方法：自動テスト）（FR-079）
- **AC-074**（2026-12-30）: 「Resuming with another account」と出ている PM に送ると、送れたと返り、言葉が預かられる。（検証方法：自動テスト）（FR-080）
- **AC-075**（2026-12-30）: Codex が始まりに「このフォルダーを信頼するか」と聞いている間に会話から文を送り、すぐ端末で Enter を押すと、文は「送れなかった」と返り、Enter は質問に届いて Codex が始まる。（検証方法：自動テスト、本物の gwt を使った通し）（FR-081）
- **AC-076**（2026-12-30）: gwt が PM への知らせを書いている間に会話から送ると、送れたと返り、文は知らせの後に 1 回だけ届く。待つ間に質問が開くと、文も、待つ間に押したキーも質問に入らない。待った文の直後に上限になっても、次のアカウントの会話に渡る。（検証方法：自動テスト）（FR-082）
- **AC-077**（2026-12-30）: 上限の選択画面が、gwt が文を打った後、または 1 回目の Enter の後に開く。どの項目が先にあっても、gwt の Enter、文、数字は 1 つも届かない。人の Enter は届く。文が入力欄に残っている時の 2 回目の Enter は、今までどおり届く。断られた文が残っていても、次の文だけが届き、その後の送りは止まらない。そこに人が書き足すか貼り付けた時は、消えも送られもせず、人が送るか消した後に、次の文が届く。（検証方法：自動テスト、本物の gwt を使った通し）（FR-083）
- **AC-078**（2026-12-30）: 上限の選択画面が出た直後に会話から送ると、送れたと返り、文は次のアカウントの会話に 1 回だけ届く。上限にならない選択画面と、ほかに使えるアカウントが無い時は、3 秒以内に断られ、画面には何も書かれない。（検証方法：自動テスト）（FR-084）
- **AC-079**（2026-12-30）: 人が送った文を Esc で止めて入力欄に戻った後、PM への知らせは打たれず、止めた文も送られない。人が消した後の知らせは届く。戻ったのが gwt の知らせなら、消えて次の知らせだけが届く。入力欄が空か、ツールの提案だけなら、Esc の後も今までどおり届く。（検証方法：自動テスト、本物の Claude Code と Grok Build での手での確かめ）（FR-085）
- **AC-080**（2026-12-30）: 人が PM の端末で「a」「b」と打ち、Backspace を 2 回か、それより多く押すと、次の見回りが届く。1 字でも残っている間は届かない。gwt の文が残っている入力欄で、人がその終わりを Backspace で消した時は、欠けた文に Enter は押されない。（検証方法：自動テスト、本物の Claude Code での手での確かめ）（FR-086）
- **AC-081**（2026-12-30）: 2 つのアカウントが両方とも上限の時、2 つ目で質問の本文だけが打たれ、Enter が押されずに終わっても、質問は残り、空いた後に 1 回だけ届く。Enter を押した後に書き込みが失敗した時は、2 回目は届かない。（検証方法：自動テスト、本物の gwt を使った通し）（FR-087）
- **AC-082**（2026-12-30）: 起動の切り替わりと重なって断られた名前は、頼み直しで付く。断られ続ける時は 4 回で終わり、わけを返す。名前そのものが断られた時は、1 回で返る。（検証方法：自動テスト、本物の gwt を使った通し）（FR-088）
- **AC-083**（2026-12-30）: 長い知らせが、一部だけ見える形で入力欄に残る。次の質問も見回りも止まらない。知らせが先に 1 回、次の質問がその後に 1 回届く。次も知らせの時は、残った方だけが送られる。人が書き足した時は、何も消えず、何も送られない。書き足した後に Ctrl+C で PM を止めた時も、2 行書いて Ctrl+U を 1 回押した時も、残りの書きかけは送られない。（検証方法：自動テスト、本物の gwt を使った通し）（FR-089）
- **AC-084**（2026-12-30）: 2 つのアカウントが両方とも上限で、PM が断られた時に、終わる時刻がまだ画面に出ていない。先に空いたアカウントで PM が戻り、待っていた質問に 1 回だけ答える。時刻がどこからも分からない時も、30 分後に戻ろうとする。人の質問を打ってから Enter を押すまでの間に選択画面が開いた時も、その質問は断られずに同じ道で届く。
- **AC-085**（2026-12-30）: PM が仕事中に、人が文を書いて Ctrl+C を押す。仕事は止まり、書きかけが入力欄に残る。gwt の次の知らせは送られず、書きかけは人の画面に残ったままになる。人が送るか消すと、知らせが届く。
- **AC-086**（2026-12-31）: 上下に線のある入力欄と、線の無い入力欄で、仕事中も止まっている時も、「OK」のような短い文、日本語の文、何行もの文が 1 回で送られる。まわりの見た目が gwt の知らない物でも、カーソルが文の後ろにあれば同じ。同じ文をもう一度送っても、後ろに重ならない。番号の無い項目が線の間に並ぶ画面と、質問に書き添える欄では、押されない。会話の題が打った文と同じでも、入力欄に別の文があれば押されない。（検証方法：自動テスト。入力欄は本物の Codex 0.180.0 の画面の記録でも確かめた。番号の無い項目と、書き添える欄は、作った画面だけ）（FR-083、FR-092）
- **AC-087**（2026-12-31）: 送っていない文が入力欄に残ったまま gwt を開き直し、その後にスマートフォンから短い文と長い文を送る。どちらも残った文と混ざらず、残った文は消えず、送られない。「Clear them and send」を押すと、残った文だけが消え、送りたい文が 1 回届く。PM が仕事中でも、残った文が何行でも同じで、仕事は止まらない。続けて何件も送る時は、止まらずに全部届く。人が端末で書きかけの時も、書きかけは送られない。断られて何度送り直しても、入力欄の文は増えない。（検証方法：自動テスト。入力欄は、本物の Codex 0.180.0 と Claude Code 2.1.358 を、幅 120、46、34 の端末で動かしても確かめた。本物のスマートフォンでは、まだ見ていない）（FR-093）
- **AC-088**（2026-12-31）: 担当を 1 つ動かし、完了した後に `execution.continue` で次の世代に移す。その担当に文が届き、停止も窓を閉じる操作も効いて、枠が空く。（検証方法：自動テスト、本物の端末とプロセスを使った通し）（FR-094）
- **AC-089**（2026-12-31）: 完了、失敗、途中で終わった、強制終了、窓を閉じた、の 5 つの終わり方を、世代を移る前と後の両方で行う。どれでも、枠が空いた時には、担当は動いていないと記録され、動いている窓も残らない。（検証方法：自動テスト、本物の端末とプロセスを使った通し）（FR-095）

## 非機能要件

- **NF-001**: startup pruning と capability classification は event loop 上で新しい unbounded I/O を導入しない。
- **NF-002**: Session field は serde default により旧 TOML を読み取れる。
- **NF-003**: state transition と startup cleanup は idempotent で、同じ event の再送で window、Work marker、retry count を重複生成しない。
- **NF-004**: auto-resume は exact identity を持たない conversation を作成しない。
- **NF-005**: frontend は state 名や human-readable reason の文字列 parse に依存して制御判断しない。
- **NF-006**（#3504 addendum）: Deterministic な Claude Code と Codex fixtures が duplicate notification transitions なしに `waiting` へ入り、また離れる。manual Agent pane と Issue Monitor-launched Agent pane は新しい wire enum、Board post、Monitor state なしに同じ `pane.list` state を公開する。既存の WAITING strip/tab/minimap/toast の振る舞いが再利用され、English-only copy を示し、dark / light themes の headed Chromium checks を console / page errors なしで通過する。
- **NF-007**（#3756）: Monitor-owned pre-PTY launch failure の positive test は durable commit event が exact close より先に並び、window が persisted workspace から消えることを固定する。durable commit 不成立、manual/non-Monitor、post-PTY failure の negative tests は window と診断を保持する。
- **NF-008**（#3927）: Runtime scanning と ECR/prefs/session reads は GUI event loop を block しない。repeated observations と late completions は idempotent である。Pure and integration tests が ECR settlement、closed Issue、launch revocation、全 fail-closed exclusions、60 秒 default/config roundtrip、grace reset、exact generation、restore suppression、pre-PTY ordering、post-PTY retention をカバーする。
- **NF-009**（#3504 addendum、原典 Success criteria 第 4 項、転記時付番）: Focused and full Rust/frontend tests, format, lint, build, and pre-PR verification pass, followed by confirmed user verification.
- **NF-010**（#3927、原典 Success criteria 第 3 項、転記時付番）: Focused/full Rust tests, format, strict clippy, coverage gate, isolated headed Chromium in dark/light themes, and user verification pass before delivery.

## 依存仕様

- issue-monitor-autonomous-mode（#3200）: global failure policy と Monitor contract。本仕様の INTR failure 伝播と #4783 の Monitor 側契約（FR-4783-R5/R6）が依存する。
- session-assignment-authority：有効な割当と予約、復元後のセッションの引き継ぎ（FR-008・FR-009）。FR-047 の同居の例外が前提にする。
- 食い違いの所在（v5 で記録、未解決）：specs/core/execution-gate-removal.md の FR-006・AC-005 は、重複を理由に窓を除去せず、復元できる窓はすべて復元すると定める。FR-047 の「worktree あたり最大 1 Session」とは v4 以前から食い違う。どちらを残すかの裁定は無く、v5 は同居の例外だけを加えた。
- 参照のみ（原典の Related Artifacts / Owner Classification）: SPEC #1921（exact Agent Session restore）、SPEC #2020（workspace persistence / restore）、SPEC #2077（provider hook lifecycle）、SPEC #2356（Operator telemetry vocabulary / Stop controls。本仕様は #2356 の stopped→done / MISSION clauses を Agent runtime に限って supersede する）、SPEC #2359（Paused Work projection）、SPEC #3038（Agent tab cues。本仕様は DONE tab cue を Agent runtime に限って supersede する）、SPEC #3200（Issue Monitor fail-closed）、Issue #3274（error screen tail）、Issue #3341（provider exit observability / file logging。dependent follow-up であり completion blocker ではない）、SPEC #3431（PM supervision semantics / PM triage policy / PM fallback wording）、Issue #3478（autonomous durable human handoff）、SPEC #3165 / #3200（autonomous permission avoidance と timeout recovery）、SPEC #4249（guarded close operation）。
- Primary Execution Owner は SPEC #3340 本体、#3756 slice は Issue #3756（#3927 が未完了分を吸収）、Phase 10 完了 slice は Issue #3927、#4131 / #4143 / #4783 / #5495 / #6955 は各 Issue が owner である。Issue #3783 / PR #3787 は generation-fenced detached finalizer（共有基盤）を供給する。

## 設計

成功基準（原典）:

- fake Agent の mid-turn exit 0 が INTR、completed Stop boundary が Idle、explicit STOP が STOP として自動テストで区別される。
- Agent runtime surface から DONE / done telemetry / Agent finished / MISSION が除去され、Work Done surface は維持される。
- STOP 後の window interaction、stopped window への入力が exact resume を開始すること、in-place Restart、restart unavailable reason、次回起動時の placeholder pruning が browser test で確認される。
- exact running-session restore、legacy compatibility、Interrupted retry、Shell restore に回帰がない。
- retry exhaustion が Issue Monitor failure へ伝播し、Work Done を生成しない。
- Rust tests、frontend unit/contract tests、embedded web tests、Playwright、clippy、fmt、build が成功し、browser-check で user verification が confirmed になる。

2026-08-14 addendum の設計原則（原典）:

- **gwt の責務は transport・永続化・調整であり、対話の取り締まりではない。**
- **gwt のモデルと端末の実際が食い違った場合、端末を正とする。** 分類が古い / 誤っている可能性を、利用者の操作を止める理由にしてはならない。
- 状態表示は**助言的**であり、**強制的であってはならない**。Stopped の表示は「gwt はこう見ている」であって「あなたは操作できない」ではない。

2026-08-14 addendum の実装上の論点（要設計、原典）: 入力バッファリング（resume 完了前に打鍵された文字列を失わずに resume 後の agent へ届ける）、二重 conversation 防止（AS-17）との整合（input-triggered resume も exact identity を要求し、identity が無い場合に別 conversation を新規作成してはならない）、explicit STOP intent との整合（現時点の解釈は「入力は明確な再開意図なので resume してよい」）、Issue Monitor 起動 pane での input-triggered resume が claim/slot 契約を迂回しないこと（runtime の resume であって Monitor の launch ではない、という境界を保つ）。

2026-08-14 addendum が変えないもの: AS-10 / AS-12 の startup pruning と非復元方針、`pane.send` の self-only 権限、Work outcome と runtime state の分離（FR-001）。背景となった観測は Issue #3522 の Agent window が `Stopped` 表示・ペイン本体が空・Restart 導線も理由表示も無い状態で放置された件（issues/3340#issuecomment-5290938416）で、AS-08 の未実装であると同時に AS-06 の read-only 契約そのものが体験を袋小路にしていた。

2026-08-15 addendum の成功基準（追加、原典）: delivery settlement が clear になった Agent window が、ユーザー操作なしに 30 秒以内へ収束して canvas から消える（#3927 により grace 既定 60 秒＋ scan interval へ supersede）。Error / Interrupted / open obligation ありの window は自動 Close されず残る。自動 Close 後に startup restore・input-triggered resume のいずれでも同一 window が復活しない。自動 Close された Work の summary と verification 記録を Work 側から参照できる。

検証（原典の各 addendum）: #4131 は関連回帰テスト、`cargo test -p gwt-core -p gwt --all-features`、`cargo clippy --all-targets --all-features -- -D warnings`。実機証拠は Issue #4131 / 既存 PR #4139 に記録する。#4143 は focused restore regressions、full gwt tests、strict clippy、format、isolated headed browser verification。#4783 は Issue #4783 AC-1〜AC-3 と AC-R1〜AC-R4、focused Rust restore/convergence/Monitor/status regressions、fmt、changed-crate clippy、isolated headed Chromium dark/light window-lifecycle evidence、required CI。#6955 は focused project_runtime dispatch/owner regressions、formatting、strict clippy、canonical verify.run、required CI、origin/main への source inclusion。CPU causes は本件と無関係で既存 Issues が所有する。

## 変更履歴

- 2026-12-04: Issue #3340 から転記（version 1, revision 1）
- v2 r1（2026-12-08、#8149）：機能要件 0 行・受け入れ基準 2 行（計 2 行）の文面を、原典（Issue #3340 の spec コメント）の同じ ID の定義の全文に差し替えた。v1 の当該行は、ID は原典と同じだが文面が原典の切り詰め・要約になっていた（条件・識別子・後続の文の欠落）。ID・行末の注記・ほかの節は変更なし。
- v3 r1（2026-12-08、#8149）：原典に同じ ID の無い行を原典（Issue #3340 のコメント 5173567134）と照合し、翻訳で句・参照が落ちていた 3 行（AC-028＝AS-26、AC-040＝AS-38、FR-054＝#5495）を原典の全文に差し替えた。原典にあって仕様に無かった 3 件（#4783 AC-R8 の Acceptance を AC-058、#3504 addendum と #3927 の Success criteria の検証項目を NF-009・NF-010）と、#3756 addendum の Out of scope の 1 項目（#3758 / #3752 は独立 owner）を対象外へ、原文のまま追加した。既存 ID の付け替えはない。
- v4 r1（2026-12-10、#8149）：設計正本 #7007 で廃止・不採用と決まった機能に関わる要件 1 行に「廃止済み」と明記した（行の全体ではなく、当該の機能に関わる部分が対象）（オーナー裁定 2026-12-10「削除も履歴への分離もせず、廃止済みと明記して仕様に残す」）。対象：FR-007。文面は変えていない。
- v5 r1（2026-12-23、#8144）：段0 の反例 9 の結果（<https://github.com/akiojin/gwt/issues/8144#issuecomment-7980268655>）を受け、FR-047・AC-050 に、PM の有効な割当を持つ同居の席の例外を加え、AC-059 を追加した。1 Session の既定は残した。execution-gate-removal との既存の食い違いは、所在だけを依存仕様の節に記録した。根拠：追補案（<https://github.com/akiojin/gwt/issues/8144#issuecomment-7980410038>、同日承認）。
- v6 r1（2026-12-25、#3340）：FR-004 の回数を、実際に数えて使うようにした。あわせて、何を 1 回と数えるか（FR-061）と、2 回目に止めた後の扱い（FR-062）を足した。任された範囲での決定であり、後から変えられる。
- v7 r1（2026-12-25、#3340）：FR-013 と FR-035 を、作れる形に具体化した。終わった担当の会話と出力の読み方と残し方（FR-063、FR-064）、文を書いて続ける時の渡し方と返事（FR-065、FR-066）、受け入れ基準 AC-060〜AC-062 を足した。任された範囲での決定であり、後から変えられる。
- v8 r1（2026-12-25、#3340）：自動の復元で、未コミットの変更がある場所を、取り込み済みとみなさないようにした（FR-047、AC-049）。gwt 自身が書く記録だけの変更は数えない。HEAD だけで判断すると、まだコミットしていない作業の会話が、次の起動で戻らなくなるためである。任された範囲での決定であり、後から変えられる。
- v9 r1（2026-12-25、#7007）：意味変更。無くなった窓・タブ・ミニマップの表示を指す部分を、FR-013・FR-014・AC-001 に明記した。元の文面は変えていない。
- v10 r1（2026-12-25、#7007、オーナー決定）：意味変更。Session の会話を、言葉と、1 つにまとめた作業に分けて渡すようにした（FR-067〜FR-071、AC-063〜AC-065）。画面の形は、直した全体のモックが決まってから agent-windows-tabs-split に書く。件数と量の上限は、任された範囲での決定であり、後から変えられる。
- v10 r2（2026-12-26、#8149）：意味を変えない明確化。FR-050 の実在に、終了して回収を待つだけの process を数えないことを書いた。PID 1 の回収が遅いコンテナで、閉じた担当の席が空かなかった。
- v11 r1（2026-12-26、#7007）：Grok Build の Session の会話と作業を読めるようにした（FR-072、AC-066）。
- v12 r1（2026-12-26、#7007、#3340）：意味変更。終わった担当の端末に打った文の行き先と、途中で落ちた担当の `Restart agent` を FR-073・AC-067 に足した。
- v13 r1（2026-12-26、#8121）：意味変更。止めてある課題の席を人が開いた時は、自動で閉じないことにした（FR-074、AC-068）。指示を書いて送る前の約 1 分で、席が閉じていた。
- v13 r2（2026-12-26、#3504）：意味は変えていない。AC-028 に、会話から送る文の扱いを明記した。
- v14 r1（2026-12-27、#8149）：意味変更。動いている間に担当が作業の途中で正常終了した時の、残し方と続け方を定めた（FR-075）。AC-016 を満たす形を決めた。
- v14 r2（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 4 件に、置き換えの印を付けた（AC-006、AC-007、AC-031、AC-050）。元の文面は変えていない。
- v15 r1（2026-12-27、オーナー決定「Homeでも始める」の続き）：意味変更。gwt が終わった時に作業の途中だった担当へ、続ける文を渡す FR-076、AC-069 と、まだ何もコミットしていない担当を開き直す AC-070 を足した。
- v16 r1（2026-12-29）：意味変更。上限で待っていた担当にも、gwt が終わった後の起動で続ける文を渡す（FR-076、AC-069）。前は、開き直した会話が何も聞かずに止まり、枠が戻っても誰も続けなかった。起動の時の片付けも、待っている担当の作業は閉じない。前は、起動の約 1 分後に閉じ、続きの作業の記録が断られた。
- v17 r1（2026-12-29）：意味変更。上限で断られた人の言葉を、次のアカウントの会話に届くまで持つことを定めた（FR-077、AC-071）。前は、PM の新しい会話の始まりの言葉より先に渡すことがあり、答えが残らなかった。端末がほかの書き込みに使われている瞬間に送ると、知らせずに捨ててもいた。
- v18 r1（2026-12-29、#7007）：意味変更。止めるたびに「Resize failed」の知らせが出ていたのを、出さないようにした（FR-078、AC-072）。閉じている途中の端末の大きさを変えようとして断られていただけで、人にできる事は無かった。
- v19 r1（2026-12-29）：意味変更。選択に答えた番号を、打ちかけの文と数えないことを定めた（FR-079、AC-073）。質問の答え待ちの間に頼んだ手での移しが、答えた後も動かなかった。PM がアカウントを移る途中に送った言葉を預かることも定めた（FR-080、AC-074）。前は「送れなかった」と返していた。
- v20 r1（2026-12-30）：意味変更。質問の画面で断った文の後ろで待っていた人のキーを、捨てないことを定めた（FR-081、AC-075）。前は「Queued input was discarded」と出て消え、Codex の始まりの質問が閉じないままになった。gwt が知らせを書いている間に人が送った文を、断らずに待たせることも定めた（FR-082、AC-076）。知らせの直後の約 1 秒は、送っても断られていた。
- v21 r1（2026-12-30）：意味変更。gwt が自分で選択画面の項目を選ばないことを、不変条件として定めた（FR-083、AC-077）。前は、受け取りを確かめられない時の 2 回目の Enter が、開いたばかりの上限の選択画面に入る事があった。そこには、お金のかかる項目が並ぶ。
- v22 r1（2026-12-30）：意味変更。人のキーで入力欄に戻った文の後ろに、gwt の文を続けないことを定めた（FR-085、AC-079）。前は、送ってすぐ Esc で止めた文が入力欄に戻り、次の知らせと一緒に送られていた。
- v23 r1（2026-12-30）：意味変更。上限の選択画面へ人が送った文を、断らずに次のアカウントへ渡すことを定めた（FR-084、AC-078）。前は、gwt が別のアカウントへ移る直前に送った文が「端末で答えて」と断られ、移った後にも残らなかった。
- v24 r1（2026-12-30）：意味変更。打った文を Backspace で全部消した時に、送っていない文があると数え続けないことを定めた（FR-086、AC-080）。前は、消した後も PM への見回りが止まったままだった。
- v25 r1（2026-12-30）：意味変更。Enter を押していない文は、届いていないと数えることを定めた（FR-087、AC-081）。前は、2 つ目のアカウントも上限だった時に、打ちかけの質問が失われる事があった。新しい担当の最初の名前付けが、起動の切り替わりと重なって断られた時に、頼み直すことも定めた（FR-088、AC-082）。Enter の前で止まった gwt の知らせが、窓より長くて全部見えない時に、その後の質問と見回りを止め続けないことも定めた（FR-089、AC-083）。
- v26 r1（2026-12-30）：意味変更。上限がいつ終わるか分からないアカウントも、時刻を覚え直すか、間を空けて必ずもう一度試すことを定めた（FR-090、AC-084）。前は、時刻を読みそこねると、gwt を開き直すまで PM が戻らなかった。
- v27 r1（2026-12-30）：意味変更。Ctrl+C や Ctrl+U の後も、書きかけが残っていないかを画面で確かめることを定めた（FR-091、AC-085）。前は、仕事を止めた時に残った書きかけが、次の知らせと一緒に送られる事があった。
- v28 r1（2026-12-31、実機で見つけた不具合）：意味変更。入力欄の上下に線を引く Codex でも、短い文を送れることを定めた（FR-092、AC-086）。前は、入力欄の終わりを見つけられず、16 字より短い文が送られないまま、送り直すたびに後ろへ重なっていた。
- v29 r1（2026-12-31、実機で見つけた不具合）：意味変更。入力欄に残った、gwt の知らない文の後ろに打たないことと、スマートフォンから残った文を消して送れることを定めた（FR-093、AC-087）。前は、短い文が 1 回残ると、その後は長い文も送れなくなった。gwt を開き直した後は、残った文が次の文と一緒に送られる事もあった。
- v30 r1（2026-12-31、#9844）：意味変更。次の世代に移った担当を、同じ担当として扱うことを定めた（FR-094、AC-088）。前は、移った後の文、停止、窓を閉じる操作が「別の担当だ」と断られ、枠も空かなかった。どの終わり方でも、枠、担当の印、窓が一緒に片付くことも定めた（FR-095、AC-089）。
