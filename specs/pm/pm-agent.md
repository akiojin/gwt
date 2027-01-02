---
id: pm-agent
title: PM エージェント — 常駐プロジェクトマネージャー（唯一の対話窓口・Issue 分解/登録/計画・意味的順序決定・Monitor 経由起動指示）
area: pm
version: 56
revision: 1
status: current
depends_on:
  - issue-monitor-autonomous-mode
issues:
  - 3431
  - 3494
supersedes_issues:
  - 3431
---

# PM エージェント — 常駐プロジェクトマネージャー（唯一の対話窓口・Issue 分解/登録/計画・意味的順序決定・Monitor 経由起動指示）

> 転記注記: 本ファイルは Issue #3431 の 2026-11-25 再投稿コメント 9 件（comment 7172888327、7172888817、7172889257、7172889659、7172890214、7172890904、7172891464、7172891848、7172892268）に格納された spec artifact（全 9 分割）を正本として転記したものである。原典が非常に大きいため、本転記は全 FR ID とその要件文を保持しつつ、各 Addendum の背景・配送証跡・実装証拠は要約形で転記した（原文の規範文は保持し、証跡記録は状態注記へ集約）。原典の FR は FR-001〜FR-171（FR-144 は原典に存在しない）および FR-3431-P1〜P4、FR-3431-R1〜R8、FR-3932-001〜003、FR-CHAT-1 の各系列である。2026-08-07 Addendum の要件は当初 FR-029〜034 と番号衝突していたため Current Baseline の裁定で FR-064〜070 へ採番し直されており、本転記もその番号に従う。受け入れ基準は、原典が traceability の正本と定める Stable Acceptance Index と基礎シナリオ、RPT / RPT-F の AC を AC-001〜AC-060 へ対応付けた。各 Addendum 固有の stable acceptance scenario（AS-PM- 接頭辞、AC-3431- 接頭辞等）は、原典の ID のまま受け入れ基準の節の末尾に収録した（要約の行は索引として残してある。扱いは判断待ち）。原典のチェック欄は持ち越していない。
>
> 束ね注記（#3494）: Issue #3494 は本文で「WITHDRAWN — #3431 へ再集約（2026-08-09 ユーザー裁定）」と宣言され close された re-scope 分割先であり、その内容（FR-001〜098 / Phase 1〜20）は本 SPEC が唯一の正本として保持する。したがって #3494 は独立ファイルを作らず本ファイルへ束ねた（対応表は specs/MIGRATION.md）。
>
> 状態注記: v1（FR-001〜033 / FR-035 + reliability FR-064〜070）は PR #3493（merge commit 133ae0838、v9.75.0 収載）で配信済み。本 Issue は release PR #3495 の `Closes #3431` で 2026-08-09 に自動クローズされたが、残 phase（Phase 10〜20）が open のため reopen して継続中である。Current Baseline（2026-08-07、normative）が後続の歴史的本文・Addendum と矛盾する場合は優先する。#3431 は PM が担う全 capability の Primary Execution Owner であり、別 Issue が implementation を所有しても、要件・acceptance・依存・完了証拠は #3431 から削除しない。FR-018〜022、FR-026、FR-028 は branch-implemented / pushed / not landed の状態が Current Baseline に明記されている。exact claim / delivery / window identity を束ねた Monitor-owned lifecycle operation は引き続き未実装の completion requirement であり、T-080 / T-081 / T-086 / T-087 は open のまま残る。

## 目的と対象範囲

gwt の実行系は Issue Monitor（決定論的 Rust ランタイム）が担っており、open Issue を FIFO キュー + ユーザー手動並べ替えで消化し、SPEC #3200 の autonomous mode（強い自動マージゲート付き無人解決）まで実装済みである。しかし「Issue の内容を意味的に理解して優先順位を決める判断主体」「曖昧な Issue のトリアージ」「ユーザー要望を複数 Issue へ分解・登録し plan/tasks まで策定する計画層」はどの SPEC も owner ではなく、すべてユーザー主導の手作業に依存していた。本 SPEC は、この判断・計画層を常駐の「PM エージェント」として新設する。PM はユーザーの唯一の対話窓口となり、要望の受領から Issue 分解・登録・計画策定・意味的順序決定・起動指示・進捗報告・NeedsHuman 対応までを全自律で担う。実装エージェントの起動は既存 Issue Monitor 機構（claim・スロット会計・resume・多重起動防止）を経由し、実行基盤を二重化しない。

過去に同型の構想「Lead オーケストレーション」（#1549 / #1574）が存在したが、旧スタックの消滅に伴い設計途中で close された（機能として否決された記録はない）。旧 Lead で LLM が担っていた完了判定は、現在は #3200 の決定論的強マージゲートに置き換わっており、本 SPEC はそこへ回帰しない。判断層（LLM）と実行・検証層（決定論機構）を分離したまま、判断層だけを新設する。

ユーザー裁定（2026-08-03 gwt-discussion）: PM は完全全権限とし、無人ループからの autonomous ON 化も許可する。prompt injection 経由の誤操作リスクはユーザーが明示的に受容済みであり、最後の歯止めは #3200 強マージゲート（不変）・PM ペイン閉鎖・GUI 操作の並存に置く。

Normative PM Capability Index（Current Baseline、原典）:

| Capability | PM の機能 | Requirement / dependency |
| --- | --- | --- |
| CAP-PM-01 | ユーザーの唯一の会話窓口。依頼済みの可逆な in-scope 作業に中間確認を挟まない | FR-004 |
| CAP-PM-02 | project 単位 singleton、自動起動/opt-out、意図的 close、crash resume | FR-001〜003/013/022 |
| CAP-PM-03 | PM rail、focus/centering、視覚識別、状態表示、settings | FR-018〜022/026 |
| CAP-PM-04 | search-first intake、Issue 分解/登録、SPEC plan/tasks readiness | FR-004/034 |
| CAP-PM-05 | Issue の更新、duplicate fold、obsolete close、label/hold/auto-merge の lifecycle curation | FR-034/038、#3376/#3391 |
| CAP-PM-06 | semantic priority、説明責任、fresh snapshot、競合検出、readback | FR-005/015/016/035 |
| CAP-PM-07 | enabled/autonomous/max_active、launch_now、implementation profile bootstrap と targeted launch | FR-006/008/009/039 |
| CAP-PM-08 | implementation agent を Monitor claim/slot path だけで起動し、多重起動を防ぐ | FR-006/030/039/040 |
| CAP-PM-09 | Board-first observation、pane diagnostic、agent の ready/blocked/error/quiet/merged/closed 状態を継続監視 | FR-023/036 |
| CAP-PM-10 | NeedsHuman、不可逆判断、user verification を exact session へ非同期 handoff/resume | FR-011/037、#3478 |
| CAP-PM-11 | bounded subscribe → fresh status reconcile。observer は materializer を偽装しない | FR-012/024/025/038、#3432/#3476 |
| CAP-PM-12 | stranded active slot、stale claim/generation、確認待ちを terminal/paused/NeedsHuman へ収束 | FR-036/037、#3473/#3478/#3426/#3340/#3341 |
| CAP-PM-13 | PM 自身の provider/model profile、明示 restart、常時 skip-permissions | FR-026/028 |
| CAP-PM-14 | exact-identity provider failover と safe stop-only（未実装。bounded close は代替ではない） | FR-029〜031/033 |
| CAP-PM-15 | detached PM の Work/Board coordination と resident projection | FR-032/042、#3477 |
| CAP-PM-16 | GUI instance を跨ぐ project-global singleton/claim/launch identity | FR-040、#3466 |
| CAP-PM-17 | crash/provider restart 後も Issue create・priority・reply・report を重複 effect にしない | FR-041 |
| CAP-PM-18 | 強マージゲートを変更せず、risk-sensitive manual review policy を一貫適用 | FR-010/043 |
| CAP-PM-19 | 補助 agent を調査/設計/計画だけに限定し、bounded resource budget で Monitor を飢餓させない | FR-007/014/044 |
| CAP-PM-20 | milestone digest、NeedsHuman/fatal 即時通知、現在状態を求められた時の説明 | FR-017/036/041 |
| CAP-PM-21 | 実行中 owner への仕様差分通知、durable pending handoff、section 再読 ACK | FR-045、#1974/#3248 |
| CAP-PM-22 | project goal・success metric と Issue の outcome trace | FR-046 |
| CAP-PM-23 | Now/Next/Later roadmap、milestone、deadline、exit criteria、health | FR-047 |
| CAP-PM-24 | dependency graph、cycle、bundle、critical path、delay impact | FR-048、#3165 |
| CAP-PM-25 | end-to-end WIP、aging、SLA、starvation、preemption policy | FR-049、#3165/#3200 |
| CAP-PM-26 | capability・quota・token・cost を考慮した adaptive routing | FR-050、#1921/#2970 |
| CAP-PM-27 | risk・assumption・decision・change impact の統制 | FR-051 |
| CAP-PM-28 | CI/review/conflict/AC snapshot/reviewed SHA の delivery convergence | FR-052、#3200/#3248 |
| CAP-PM-29 | DoR/DoD、coverage、flaky、architecture、technical debt の品質統制 | FR-053、#3164 |
| CAP-PM-30 | release readiness と公開後の delivery 監視 | FR-054、#1932 |
| CAP-PM-31 | incident severity、freeze、degraded mode、recovery、postmortem | FR-055 |
| CAP-PM-32 | security・privacy・credential・license・SBOM の fail-closed 統制 | FR-056 |
| CAP-PM-33 | SPEC/Issue/README/Memory の knowledge synchronization | FR-057、#2805 |
| CAP-PM-34 | lead time・queue age・blocked time・failure・budget と confidence forecast | FR-058 |
| CAP-PM-35 | severity/channel/quiet hours/timezone/urgent override の通知 policy | FR-059、#1974/#2963 |
| CAP-PM-36 | protected action の target/revision/reason/risk/outcome/readback audit | FR-060 |
| CAP-PM-37 | maintenance・dependency update・architecture review・release calendar | FR-061 |
| CAP-PM-38 | cross-project portfolio は将来の別 SPEC として境界化 | FR-062 |
| CAP-PM-39 | agent の完了申告を証拠付き達成条件へ照合し、未達を再実行へ戻す | FR-063、#3200/#3248 |
| CAP-PM-40 | PM を実装エージェント向け hook / gate / reminder の対象外にする | FR-064 |
| CAP-PM-41 | launch の終了（異常・正常・レートリミット）を必ずスロット会計へ反映する | FR-065/067/069 |
| CAP-PM-42 | 有界な `pane.close` と、原因を主張しない停滞の観測可能性 | FR-066/068 |
| CAP-PM-43 | Work owner identity を durable binding と同一表記で永続化する | FR-070、#3477 |

## 対象外

- typed-evidence 由来の自動 Issue 化・Improvement Inbox（SPEC #3164 が owner のまま）。
- 完了判定・マージ可否判断の LLM 化（#3200 の決定論的強マージゲートを維持。緩和・置換はしない）。
- 1 つの Issue への複数実装エージェント並行投入（#3200「1 agent : 1 Work」維持）。
- `Blocked-by:` / `Bundle-with:` ready-scan の Monitor 側実装（#3165 FR-085〜093 が owner。未実装の間、PM は priority_order の直接管理で順序を代替する）。
- マルチプロジェクト横断の mutation（FR-062 は要求保持と別 SPEC routing まで。v1 はプロジェクト単位。ただし FR-3431-R8 の peer PM messages は明示的に認可された cross-project communication 例外）。
- 既存 GUI サーフェスの撤去（GUI は観測・手動フォールバックとして残置する）。
- 各 Addendum が定める個別の対象外（例: #3505 の GUI-only scheduled driver の scope boundary、#3492 の Out of Scope、Phase 31 の daemon transport / subscriber RAII / new worker 等）。
- OpenCode / Hermes 等への PM 対応拡張（`PM_SUPPORTED_AGENTS` の claude/codex 制限解除と hook envelope 解釈の検証）は将来課題として tasks に seed のみ置く。（原典「Out of scope」のOut of scope）（2026-12-24 のオーナー決定で置き換え：後継は FR-PM-1224-1〜FR-PM-1224-4。削除せず明記して残す）
- #3492 の endpoint 登録そのものの修正（別 Issue のスコープ）。（原典「Out of scope」のOut of scope）
- #3492 の endpoint scope、GUI が real daemon を起動する lifecycle、T-202、T-206、queue/inbox の一般永続化は本 corrective slice の対象外とする。（原典「Scope boundary」のScope boundary）
- Finder / GUI の project-tab daemon bootstrap、registration、reuse、last-tab close を含む lifecycle。（原典「Out of Scope」のOut of Scope）
- Windows named pipe transport / HKCU autostart（#3526）。（原典「Out of Scope」のOut of Scope）
- PM cwd または `GWT_PROJECT_ROOT` の意味変更、wire protocol 変更、repo-global daemon authority の新設。（原典「Out of Scope」のOut of Scope）
- #3526 and generic Windows daemon hosting are out of scope.（原典「Success criteria and ownership」の成功基準の末尾の文）
- Redesigning the Issue Monitor GUI, weakening `pane.close` self-session protection, automatic timeout-based killing, changing retry/backoff policy, or implementing the complete generic PM command bus.（原典「Out of scope」のOut of scope）
- Changing the Issue Monitor 300-second default scheduled-scan timer or daemon scan scheduling.（原典「Out of scope」のOut of scope）
- Implementing FR-120/FR-121 reasoning-effort or full configured-versus-running profile pending state.（原典「Out of scope」のOut of scope）
- Redesigning PM lifecycle, Stop-hook scheduling, or project preference storage.（原典「Out of scope」のOut of scope）
- Out of scope: daemon transport、subscriber RAII、new worker / queue、runtime state machine、GUI、 loop cadence default/minimum、generic command cancellation。（原典「Out of scope / related artifacts」のOut of scope）
- The generic ignored-file safety policy, Issue Monitor queue state, arbitrary project integration-branch selection and mid-turn worktree updates are out of scope.（原典「Success criteria and scope」の範囲の文）
- 新 finding taxonomy、verdict schema/authority、AC 自動check、品質 veto 緩和、terminal Work/ECR 編集、強制再起動、旧 human park 一括解除は対象外。（原典「独立受入 FAIL の分類と継続（curated 6454356791、2026-10-28）」の本文）
- 一つの巨大PRへの統合、Boardを現在状態の正本にすること、曖昧なdirty/unpublished成果の自動破棄、UI変更のユーザー目視確認の自動skip。（補完 2026-12-10：原典 spec コメント 7172888817 57 行、「Component ownership」の「Out of Scope:」段落）
- Agentの任意shell入力をPMが無監査で注入すること、OS process killをcommand receiptなしで通常経路にすること、BoardをCommand Inboxの正本にすること。（補完 2026-12-10：原典 spec コメント 7172888817 104 行、「Success Criteria」の「Out of Scope:」段落）
- Target ProjectのpolicyをPMが迂回すること、raw shellを無監査のapp control APIにすること、secret valueをPMへreadbackすること、複数projectの事業優先順位を自動最適化するportfolio management。（補完 2026-12-10：原典 spec コメント 7172888817 162 行、「Success Criteria」の「Out of Scope:」段落）
- daemon transport、subscriber RAII、new worker / queue、runtime state machine、GUI、（補完 2026-12-10：原典 spec コメント 7172889659 330 行、「Out of scope / related artifacts」の「Out of scope:」段落）
- timed resume, Monitor configuration changes, stopping Agents, pm.stop semantic changes, PM steering-guidance changes.（補完 2026-12-10：原典 spec コメント 7172889659 524 行、「2026-10-10 Addendum — Resident PM Pause / Resume (Issue #3812)」の「Out of scope:」段落）
- PM report-view redesign, upload authorization relaxation, clipboard format expansion, Monitor/launch fixes, and unrelated diagnostic categories.（補完 2026-12-10：原典 spec コメント 7172889659 536 行、「2026-10-11 Addendum — Clipboard image upload recovery and diagnostics (Issue」の「Out of scope:」段落）
- cadence/cron/timezone policy解釈、scheduler、miss policy適用、実行済み/未実行証明、Issue/launch/priority/ACK、idempotency keyの複製、store/schema/CAS/replay/authority/Monitor/GUI変更。dueは保存時刻がscanで到来したことだけを表し、未実行や重複防止、実行許可を証明しない。親T-133/T-134、FR-061全体、Issue #3431はOPENを維持する。User Verification Result: n/a (autonomous)。Agent Visual Check: n/a (no UI surface)。（補完 2026-12-10：原典 spec コメント 7172890904 82 行、「定期作業の次回実行時刻の観測（2026-10-21、アオイ）」の「Non-goals:」段落。直前の ID は AC-3431-CR4）
- scheduler、cadence/next_run生成、miss policy適用、Issue/launch/priority、重複防止engine、FR-045 ACK。保存schema/CAS/replay/authority/Monitor/GUIを変更しない。分類: 他projectにも必要なgwt機能。可逆なread-only診断追加として自律続行する。（補完 2026-12-10：原典 spec コメント 7172890904 115 行、「Recurring configuration diagnostics acceptance (2026-10-21, テツ)」の「Non-goals:」段落。直前の ID は AC-3431-RCFG4）
- decision metadata、assumption必須化、risk score/threshold/対応判断、通知/ACK、priority/launch、schema/store/CAS/replay/権限/Monitor/GUI変更。親T-119/T-120とIssue #3431はOPEN維持。User Verification Result: n/a (autonomous)。Agent Visual Check: n/a (no UI surface)。（補完 2026-12-10：原典 spec コメント 7172890904 145 行、「T-119/T-120 risk metadata diagnostics (2026-10-21, ウメ)」の「Non-goals:」段落。直前の ID は AC-3431-RM4）
- decision品質/選択/承認、option数やassumptionsの必須化、source_revisionのfreshness、通知/ACK、priority/launch、schema/store/CAS/replay/権限/Monitor/GUI変更。親T-119/T-120とIssue #3431はOPEN維持。User Verification Result: n/a (autonomous)。Agent Visual Check: n/a (no UI surface)。（補完 2026-12-10：原典 spec コメント 7172890904 174 行、「T-119/T-120 decision metadata diagnostics (2026-10-21, ロン)」の「Non-goals:」段落。直前の ID は AC-3431-DMD4）
- whole-project/end-to-end starvation, SLA, priority changes, readiness, launch/preemption, full FR-049 or parent completion. Persisted schema/store/CAS/replay, authority, Monitor accounting/order and GUI remain unchanged. Parent T-115/T-116 and Issue #3431 stay OPEN. PM default ruling (override available): a reversible comparison within existing FR-049 uses the existing policy threshold and pure queue observation; equality means reached, not exceeded. User Verification Result: n/a (autonomous). Agent Visual Check: n/a (no UI surface).（補完 2026-12-10：原典 spec コメント 7172891464 172 行、「FR-049 saved queue age threshold comparison (2026-10-25, ヒナ・ホンダ)」の「Non-goals:」段落。直前の ID は AC-3431-QAGE3）
- Goal/roadmap inverse projections, full graph/critical path/delay forecasts, full FR-048, parent completion. Planning schema/store/CAS, Monitor runtime/accounting, authority and GUI stay untouched. Parent T-115/T-116/Issue #3431 remain OPEN. PM default ruling (override available): this reversible pure projection is within approved FR-048 and reuses both canonical fact sources. User Verification Result: n/a (autonomous). Agent Visual Check: n/a (no UI surface).（補完 2026-12-10：原典 spec コメント 7172891464 269 行、「FR-048 milestone direct dependency impacts (2026-10-25)」の「Non-goals:」段落。直前の ID は AC-3431-MIMPACT3）
- roadmap inverse, complete graph/critical path/delay forecast, full FR-048 or parent completion. Persisted planning schema/store/CAS, Monitor runtime/accounting, authority and GUI remain untouched. Parent T-115/T-116/Issue #3431 stay OPEN. PM default ruling (override available): reversible pure projection within FR-048, reusing existing membership and global facts. User Verification Result: n/a (autonomous). Agent Visual Check: n/a (no UI surface).（補完 2026-12-10：原典 spec コメント 7172891464 305 行、「FR-048 Goal direct dependency impacts (2026-10-25, コウタ・モリ)」の「Non-goals:」段落。直前の ID は AC-3431-GIMPACT3）
- full FR-048 or parent completion, graph reconstruction, forecasts or runtime actions. What stays untouched: planning schema/store/CAS/replay, Monitor runtime/accounting, authority and GUI. Parent T-115/T-116/Issue #3431 stay OPEN. PM default ruling (override available): reversible same-owner pure projection reusing existing row membership and shared filtering. User Verification Result: n/a (autonomous). Agent Visual Check: n/a (no UI surface).（補完 2026-12-10：原典 spec コメント 7172891848 19 行、「FR-048 roadmap direct dependency impacts (2026-10-25, ヒナ・ホンダ)」の「Non-goals:」段落。直前の ID は AC-3431-RIMPACT3）
- new store/router/scheduler/LLM summarization, Reports redesign, reduced supervision, new authority, other slices or historical FAIL settlement.（補完 2026-12-10：原典 spec コメント 7172892268 6 行、「RPT-F finite interface and implementation plan (2026-11-02)」の「Non-goals:」段落）

## 用語

- **PM エージェント**: プロジェクトごとに 1 体常駐する LLM エージェント。ユーザーの唯一の対話窓口であり、Issue の分解・登録・計画・意味的順序決定・起動指示・進捗報告・NeedsHuman 対応を担う。（2026-12-24 補足：この仕様の PM は、2 段の PM のうち「プロジェクトの PM」である。全体を見る PM は specs/pm/common-pm-per-terminal.md が持つ。利用者が話す口は、2 段を通して 1 つ）
- **Issue Monitor**: 既存の決定論的実行ランタイム（`crates/gwt/src/issue_monitor*.rs` + gwtd デーモンスキャン）。claim・スロット会計・実装エージェント起動・強マージゲートを所有する。
- **意味的優先順位**: Issue 本文・ラベル・依存関係・ユーザー方針を LLM が解釈して決める実行順序。決定論的な手動 priority_order と対比される概念。
- **launch_now**: PM の起動指示を Monitor 機構に伝える新設操作。対象 Issue を priority 先頭化し、即時スキャンをトリガーする。起動そのものは Monitor の claim/slot 経路で行われる。
- **補助エージェント**: PM が直接起動できる調査・設計・計画策定用の短命エージェント。production コードの実装変更は行わない。
- **PM 特権セッション**: #3357 の非対称境界（ON 方向は GUI のみ）を適用除外される唯一のエージェントセッション。
- **強マージゲート**: SPEC #3200 の fail-closed 5 条件ゲート（実 CI success・独立レビュー Pass・AC snapshot 不変・reviewed_sha 束縛・branch protection Verified）。本 SPEC では不変。
- **シングルトン強制**: 1 プロジェクトに PM は同時に 1 体のみという gwtd レベルの制約。
- **Completion Certificate**（2026-08-07）: PM が実装 agent を完了扱いにする前に取得する、Target Project、Issue/SPEC、Work、branch/worktree、pushed HEAD、verification receipt、PR、merge、Issue terminal state を同一 Work Item / revision / SHA へ join した durable な証書。
- **standing mandate**（2026-08-10）: ユーザーの個別依頼の有無に関わらず PM が各周回で実行する常設職務（優先順位検査・是正、backlog curation、実行中 launch の supervision、作業の Issue 分解・登録）。

## 振る舞い

Primary User Story（原典）: gwt のユーザーは、GUI の各画面を操作して Issue 登録・優先順位変更・エージェント起動を自分で行う代わりに、常駐する PM エージェントに自然言語で要望・方針を伝えるだけで、分解された Issue 群が登録され、適切な順序で実装エージェントが起動され、進捗や人間判断が必要な事項は PM との会話で報告・解決される。ユーザーのやり取りは PM ペインだけで完結する。

基礎シナリオ（原典）: 要望から登録まで全自律（会話要望 → Issue 分解・登録・plan/tasks 策定・意味的優先順位の反映・会話報告、中間確認なし）。即時起動指示（「#N を今すぐ進めて」→ launch_now で priority 先頭化と即時スキャン、Monitor claim/slot 経由で単一起動）。無人 ON 化と歯止め（無人ループ中の autonomous ON / auto-merge 付与は成功し、以後のマージは #3200 強マージゲート通過時のみ）。シングルトン強制（追加 PM 起動は拒否され既存 PM への resume を案内）。自動復旧（PM プロセス死亡時は resume で自動再開し会話履歴と判断文脈を引き継ぐ）。NeedsHuman ルーティング（Monitor の escalate を PM が会話で提示し、回答を再キュー・hold・クローズ提案等へ反映）。

各 Addendum の要約（原典の規範内容）:

- **2026-08-03 PM 運用ポリシー**（gwt-discussion 確定）: FR-015〜017 を追加（優先順位の完全自律と説明責任、並べ替え裁定は PM 後勝ち、報告粒度は節目 digest）。
- **2026-08-04 PM の GUI サーフェス**（ユーザー裁定）: FR-018〜022 を追加（PM 導線の常設、クリックで中央へ、視覚的識別、状態可視化、閉じる操作の意味の明示）。
- **2026-08-05 PM の実効性**（実機検証で判明した欠落）: FR-023〜028 を追加（観測面、status snapshot の完全性、bounded subscribe、起動プロファイル、契約の SPEC 整合、権限確認を挟まない常時 skip-permissions）。
- **2026-08-06 provider failover**: FR-029〜032 を追加（安全な provider failover、exact launch identity と単一起動、監査可能な失敗処理、detached PM の Work mutation）。
- **2026-08-07 起動後の監督**: launch の終了をスロット会計へ反映する FR-065/067/069、有界な pane.close（FR-066、FR-023 の明示改訂）、停滞の観測可能性（FR-068）、Work owner identity の canonical 表記（FR-070）を追加。
- **2026-08-07 Unified Delivery Lifecycle and Actionable Ownership**: FR-071〜080 を追加（canonical lifecycle aggregate、canonical owner and project store、actionable handoff、execution lifecycle、drive to merge、shared lifecycle projection、safe reconciliation、quarantine migration and cutover、retention and cleanup、backlog convergence）。Component ownership は各 component Issue が独立配信可能な implementation owner として残り、#3431 が end-to-end Acceptance owner である。
- **2026-08-07 PM Agent Command Plane**: FR-081〜086 を追加（command plane、bounded delivery and receipt、exact authority and isolation、protected transition gate、pause/resume/stop/restart/reassign、operator visibility and override）。
- **2026-08-07 Generic PM Application Control Plane**: FR-087〜098 を追加（host application / target project separation、capability catalog、host application operations、settings and profile control、target project operations、project-agnostic execution contract、authority and confirmation policy、preflight/transaction/receipt/rollback、project isolation、operator-visible control state、component-owner adapters、extensible typed operations）。Normative architecture hardening と Additional acceptance matrix（AS-PM-APP-* 系）を伴う。
- **PM Completion Certification and Fenced Close（2026-08-07）**: FR-099〜107 を追加（Completion Certificate、Acceptance ownership、Merge-backed close eligibility、Distinct terminal intents、Fenced peer close、Atomic lifecycle settlement、PM diagnostics and operator visibility、Automatic close policy、Host/Target parity）。Completion Certificate fields は Target Project、Issue/SPEC、Work、branch/worktree、pushed HEAD、verification receipt、PR、merge、Issue terminal state の join である。
- **2026-08-10 Resident-loop continuity**: FR-108〜111 を追加（Periodic wake の runtime 別 2 段構え、wake prompt の submit 保証 FR-108c、Subscribe 不能時の polling fallback、Park 加算の是正、PM 特権の pane メッセージ送達 FR-111＝SPEC-3050 self-only の PM 例外）。
- **2026-08-10 指示待ち退行の観測と訂正**: FR-112〜114 を追加（Standing mandate の無条件実行、自律実行が GUI 操作に依存しないこと、Windows における subscribe 不能の恒常化）。FR-113 の原因同定は同日訂正され、真因は guidance/実装の矛盾ではなく project store 分裂（#3466）であり、FR-115（PM の store identity 一致）と FR-116（PM 操作の既定 project scope）が正本となった。
- **2026-08-10 Corrective（Issue #3505）**: GUI-only scheduled driver authority。FR-108(b) を訂正し、daemon periodic wake の authority 境界を是正した。
- **2026-08-13 Corrective（Issue #3492）**: same-repository daemon subscribe routing。FR-117（Exact-first unique live sibling resolution）と FR-118（Secret-free routing diagnostics and recovery）を追加。
- **2026-08-13 Corrective Traceability（Issue #3550 / #3538）**: Board / PM の通知経路と traceability の是正。Corrective acceptance scenarios を伴う。
- **2026-08-14 Grok Build PM Launch Profile（#3557）**: FR-119〜122 を追加（Grok PM eligibility、Full PM profile fidelity、Pending/restart truthfulness、Managed contract reuse）。
- **2026-08-14 Corrective（Issue #3569）**: Windows launch_now。FR-123（Cross-platform launch_now delivery truthfulness）と FR-124（Windows PM launch continuity）を追加。Delivery verification ruling（2026-08-15）を伴う。
- **2026-08-14 Corrective（Issue #3572）**: PM worktree freshness。FR-125（Safe integration-base refresh）、FR-126（Truthful code-freshness state）、FR-127（External PM scratch and data-safe cleanup）を追加。
- **2026-08-15 Corrective（Issue #3578）**: PM safe stop and stalled recovery。FR-128（Operation-body PM authority and exact target）、FR-129（Durable reason, receipt, and replay）、FR-130（Teardown-fenced stalled recovery）、FR-131（Exact absence reconciliation）を追加。US-53「PM が停滞 launch を安全に収束できる」を伴う。Implementation evidence は Issue #3712（2026-08-21）。Phase 24R Delivery Reconciliation（2026-08-29）は FR-128〜131 と Phase 24 acceptance を normative のまま配送状態を訂正し、Phase 28 audit correction（2026-08-29、Issue #3756）は runtime cleanup authority を是正した。FR-130 は FR-066 を 1 件の exact case（pending Monitor-owned operation と一致する WindowClosed）について狭める。
- **2026-08-15 Settings > Project Manager configuration（Issue #3508）**: FR-132（Project Manager Settings surface）を追加。
- **2026-08-24 Corrective（Issue #3711）**: PM operational responsibility and evidence discipline。FR-133（PM responsibility boundary）、FR-134（fresh evidence and truthful reporting）、FR-135（every-cycle Board read）、FR-136（close preflight）を追加。
- **2026-08-26 Corrective（Issue #3756 / #3531）**: terminal pane triage and disposition。FR-137（every-cycle terminal inventory）、FR-138（fail-closed diagnostic retention）、FR-139（delivery reconciliation before cleanup）、FR-140（exact cleanup and disposition）を追加。
- **2026-08-26 Corrective（Issue #3596）**: explicit project-scoped daemon subscription。FR-141（explicit project-scoped daemon subscription）、FR-142（server-authoritative project-store provenance）、FR-143（subscribe/status semantic parity）を追加。
- **2026-08-29 Phase 25 safe-boundary clarification（Issue #3572）**: FR-125 の pre-turn boundary clarification（UserPromptSubmit hook の pre-turn refresh phase、turn 開始後の HEAD/index/worktree bytes 不変）。2026-09-10 Phase 25 collision-preservation correction は FR-125 collision preservation、FR-127 durable history preservation、FR-125 transaction outcome、FR-126 classified diagnostics を精密化し、Issue #4346（materializer lock の決定的な回帰確認、final evidence 2026-09-15）を伴う。
- **2026-08-30 Corrective（Issue #3776）**: resident PM gwtd execution isolation。FR-145（bounded foreground execution）、FR-146（detached ownership and notification collection）、FR-147（retry and outcome-unknown discipline）、FR-148（canonical injection parity）を追加。
- **2026-09-01 Phase 30（Issue #3791）**: resident PM reporting and cycle-driving contract。FR-149（window-title concise reporting）、FR-150（unresolved wait recurrence）、FR-151（cycle-driving invariant）、FR-152（registration readiness）、FR-153（canonical guidance ownership）、FR-154（Stop-cycle reminder）を追加。ただし報告頻度については 2026-11-01 RPT が FR-150 / FR-151 / FR-154 と Phase 30 の再掲部分に優先する。
- **2026-09-01 Phase 31（Issue #3825）**: resident PM nonblocking reconcile budget。FR-155（five-second foreground ceiling）、FR-156（cadence/budget separation）、FR-157（nonblocking subscribe and snapshot recovery）、FR-158（canonical injection parity）を追加。Primary execution owner は Issue #3825、Canonical design owner は SPEC #3431 Phase 31、Dependency base は Issue #3791 / Phase 30。
- **2026-09-28 Amendment**: PM runtime へ配る skill を PM 契約の範囲へ絞る。FR-3431-P1〜P4 を追加。
- **2026-10-10 Immediate Agent idle wake（Issue #3932）**: FR-3932-001〜003 を追加。
- **2026-10-10 Resident PM Pause / Resume（Issue #3812）**、**2026-10-11 Clipboard image upload recovery and diagnostics（Issue #5286）**: 各 Issue の AC を本 SPEC の slice として保持する（詳細は原典）。
- **2026-10-12 Issue #5306**: PM ownership, decisions, and reporting の規律（報告は節目・判断・失敗だけ、変化の無いサイクルは黙る等）。
- **2026-10-13 報告・記憶・登録の規律（Issue #5341 / #5342 / #5349）**: FR-3431-R1（Q&A の記録）、R2（指示の記憶）、R3（PM の現在）、R4（登録の規律）、R5（更新待ちの解消）、R6（自律実行の判断境界）を追加。既存 memory 機能とは併存する。着地順の推奨は #5341 → #5349 → #5342。
- FR-3431-R7（2026-10-13 PM 追補）: Codex の停止表示（`■` 行: model at capacity / Conversation interrupted 等）を provider error として検出し、Waiting の窓でも PM へ「[gwt] Agent stalled: <title> (#N) — <理由>」を 1 回通知する。FR-068 / FR-069 に従い事実の通知に留め slot の自動解放はしない。AC-R7-1〜3 を伴う。
- **Issue #4975 群（2026-10-14）**: async PM/reaper directive（AC-A1..A4）、shared Git configuration protection（AC-A9）、broken Git metadata diagnosis（AC-A5..A7）、restart scan recovery（AC-A10/A11）を採用する。
- **Issue #4357 completed launch recovery**: FR-033 の refinement。trusted canonical ECR が Completed な exact launch の停止は needs_human ではなく durable released terminal row を記録する。Requeue は completion warning 付きで拒否し、force:true 明示時のみ許可する（live-launch / closed-Issue protection は迂回しない）。Acceptance は Issue #4357 AC-1〜AC-4。
- **Issue #5349 Reports layout and English GUI addendum（2026-10-14）**: AC-L1..L5 と AC-EN1..EN4 を採用（Reports の 1 垂直スクロール、current card の要約表示、全 GUI 固定文言の English 化と CJK literal の source regression gate）。T-109/T-110 corruption classification clarification（Malformed JSON は forensic backup 付きで保持、Valid JSON の unknown fields 等は InvalidData として backup を作らず拒否）を伴う。
- FR-3431-R8 Direct peer PM messages（2026-10-15）: PM Board proposal を supersede する direct peer PM messages。AC-X1a/X2a/X5a/X6a と AC-X1b を伴う。AC-X3 / X4 は後続 slice。
- **Issue #5541**: 自動指示を人間の Q&A として報告しない。FR-3431-R1 の「ユーザー」は人間の発話を指し、gwt 定期 tick、Monitor 差分、escalation 付き通知、provider の task 完了通知、PM skill 起動は Q&A 義務を作らない。受け入れは owner Issue #5541 AC-1〜5。
- FR-064 clarification（Issue #5790）: canonical PM worktree では prompt-to-action obligation の implementation / verification / pr を生成せず Stop をブロックしない（詳細は hooks-redesign-gate-triage の #5790 節）。2026-10-20 に PR #5796 で配信済み。
- **pm.plan.status read-only 観測 slice 群（2026-10-20〜26）**: FR-046 / FR-047 / FR-048 / FR-049 / FR-051 / FR-058 / FR-061 の限定 read-only slice として、`pm.plan.status` の policy 配下に goals / milestones / roadmap_items / issue_traces / capacity（claim-block deadline、retry deadline、idle window aging、terminal_queue、saved queue age threshold）/ review_dates / risks / decisions / decision_revisions / recurring_runs の観測投影が多数追加された。いずれも供給された Monitor inbox / 保存 policy の観測であり、状態の推定や verdict の証明はしない（各 slice の詳細と配送証跡は原典）。あわせて FR-035 の CAS slice 群（priority.set/move の expected_priority_order CAS、queue.move/remove の expected_queue_order、individual tier configuration、profiles.set observation guard、launch_now terminal queue observation、priority rationale note）、FR-044 の限定 guidance slice（補助 agent の明示上限、既定同時 1 件）、FR-006/FR-039 clarification（scan acknowledgement は launch 可能性の証明ではない）、FR-111 / FR-147 の ACK 規律（UserPromptSubmit ACK 欠落は到達・喪失の証明ではない）が記録されている。
- **User Tasks（FR-159〜171）**: authenticated human PM turn の要望/変更/不具合を自動 capture し、PM 主画面を Tasks 中心とする user task system。FR-159〜171 と前提の pending source 読取契約（登録済み PM が native reader の bounded window から人間入力を読み pending source へ保存する契約）、FR-064 の実装ギャップ修復（PM pane の SessionStart / Stop が実装 agent 形式の Board status を生成しないこと等）を含む。
- **PM Chat（FR-CHAT-1）**: PM ウィンドウは Issue #7007 FR-001 に従い Home を既定とし、Home からツールバーの Chat または Home の作成入口を 1 操作で選ぶとチャット形式へ到達できる。PM セッション再束縛時も Home 既定を維持し、新しいセッションの会話へ切り替える。ユーザー発言は右寄せ、PM 応答は左寄せの会話バブルで時系列に並べ、PM 応答の Markdown を整形して描画する。AC-3431-CHAT-1〜6 を伴う。
- **Grok adapter の FR-111 / FR-147 適用**: Grok UserPromptSubmit hook は accepted-turn proof ではなく observation であり、exact protected operation と native sessionId/promptId を receipt ledger に記録し、一致する通常 turn Stop event でのみ検証する（原典の clarification）。

原典のユーザーストーリーとエッジケースのうち、上の要約に無かったもの（原典の文面）:

- 常駐 PM として、実行中 Agent へ追加指示、優先度変更、一時停止、再開、停止、restart / failover、再割当を発行し、受領結果と次の担当を確認したい。これにより、Agent が古い計画のまま完了・PR・merge に進まず、ユーザー確認が必要な場合も責任主体と再開条件が明確になる。（原典「User story」のUser story）
- gwtを使うoperatorとして、PMとの会話からAgentだけでなく、gwt applicationのproject、window、runtime、Issue Monitor、Work、Issue / SPEC、PR、設定 / profile、診断 / 修復を操作したい。どのprojectを開いていても同じ操作contractを使い、gwt自身の開発でも他projectの開発でも、対象・権限・確認・結果が曖昧にならないようにしたい。（原典「User story」のUser story）
- As the registered project PM, I want explicit stop, failover, and recovery operations that are authorized, generation-safe, auditable, and crash durable, so that I can free a stalled active slot without stopping a successor, silently losing the reason, or running two agents for the same Issue.（原典「User story US-53 — PM が停滞 launch を安全に収束できる」のUser story）
- **US-59**: ユーザーとして、Monitor が静かなときも常駐 PM が購読待ちで会話を占有せず、 新しい発言へ即応しながらイベントを次周回までに確実に status snapshot へ収束させることを 期待する。（原典「User story」のUser story）
- A resident PM whose old detached commit predates tracked gwt assets must reach the current integration commit without losing local Work history or user content, so its code and hooks represent the current project. The same rule applies at each already-authorized safe boundary.（原典「User story and acceptance」のUser story）
- US-UTASK-1: ユーザーとして、受理された依頼を失わず原文付きの親子タスクで追い、過去の未完了/完了不明も引き継ぎたい。（原典「User Stories」のUser Stories）
- US-UTASK-2: ユーザーとして、PMの完了確認を見て訂正・取消・check解除でき、誰がいつ何故変更したかを確かめたい。（原典「User Stories」のUser Stories）
- US-UTASK-3: ユーザーとして、PM主画面で短い依頼一覧と継続方針を見ながら会話し、詳細・Reports・関連Issueへ辿りたい。（原典「User Stories」のUser Stories）
- US-UTASK-4: ユーザーとして、PM/provider/model変更・再起動・通信再接続・古い画面や保存失敗があっても目的と未完了状態を保持したい。（原典「User Stories」のUser Stories）
- Authorization refusal and target mismatch do not write audit receipts because zero mutation is part of the security boundary; the caller receives a stable typed diagnostic.（原典「Edge cases and failure policy」のEdge cases）
- A recovery whose pane close cannot be acknowledged remains visibly recovery pending with its slot free and its Issue non-runnable. It never times out into a duplicate launch. The PM may retry teardown or invoke exact absence reconciliation using the same receipt.（原典「Edge cases and failure policy」のEdge cases）
- While teardown is pending, claim heartbeat/renewal is allowed only for the retained exact old claim; it does not restore a local active slot or authorize old agent effects. Release is not prepared until teardown settles.（原典「Edge cases and failure policy」のEdge cases）
- A legacy generation-0 launch whose claim is not proven cannot assume release. Stop remains held; failover remains cleanup-pending until canonical claim readback proves absence/expiry; recover refuses when its source profile snapshot is unavailable.（原典「Edge cases and failure policy」のEdge cases）
- A release-claim effect that is pre-submit failed remains durably retryable. A remote-outcome- unknown release is reconciled by exact claim readback before settlement; neither case queues a successor merely because the local slot is free.（原典「Edge cases and failure policy」のEdge cases）
- A duplicate delayed close after settlement cannot affect a newer window because the pending old-window identity has already been consumed and the successor has a different exact target.（原典「Edge cases and failure policy」のEdge cases）
- A stale daemon or GUI snapshot at generation N cannot reinsert a launch after disk records a revocation watermark at N or greater. Only a durably admitted generation above that watermark may become active.（原典「Edge cases and failure policy」のEdge cases）
- The existing Issue-number-only `already_stopped` shortcut is not an authorization or replay mechanism. Idempotence comes only from an exact retained PM-control receipt; otherwise a non-live target is refused rather than being treated as a successful stop.（原典「Edge cases and failure policy」のEdge cases）
- Receipt history is bounded deterministically. Eviction removes only the oldest terminal audit row and never an active recovery-pending record. If no row can be evicted at the fixed bound, a new control request is refused before authority or queue mutation.（原典「Edge cases and failure policy」のEdge cases）
- A prefs write error before rename leaves the old state. A failure after rename but before parent directory sync is `outcome_unknown`, because the new receipt/state may be visible without being crash-durable. The response MUST include the operation ID; replay of that exact ID MUST read back, re-persist, and sync the same state before returning a terminal success. It MUST NOT claim that the complete pre-operation state remains observable.（原典「Edge cases and failure policy」のEdge cases）
- Authority/generation exhaustion or receipt conflict is fail closed with the complete pre-operation state observable. Persistence failures follow the pre-rename versus post-rename-outcome-unknown policy above.（原典「Edge cases and failure policy」のEdge cases）
- Background task capability が無い場合、subscribe を省略して fresh snapshot へ進む。（原典「Edge cases」のEdge cases）
- Subscribe が5秒後に timeout / transport error になっても current cycle の snapshot と会話を gate しない。結果通知を受けた後も fresh readback と突合する。（原典「Edge cases」のEdge cases）
- Stream event が coalesce / overflow しても durable issue-monitor / PR / inbox snapshot が authority であり、次 cycle で回収する。（原典「Edge cases」のEdge cases）
- Loop cadence が minimum 10秒、default 60秒、またはそれ以上に設定されても operation budget は 常に5秒以下のままである。（原典「Edge cases」のEdge cases）
- Snapshot read 自体が5秒 deadline に達した場合、その read を foreground retry せず既存の detached retry / dedupe disciplineへ渡す。（原典「Edge cases」のEdge cases）

## 機能要件

- **FR-001**: PM はプロジェクトごとに 1 体の常駐エージェントペインとして動作し、gwtd がシングルトンを強制する。既存 PM 生存中の新規起動要求は拒否し、既存セッションへの resume に誘導する。
- **FR-002**: プロジェクトを開くと PM ペインを自動起動する。自動起動の有無、巡回間隔、起動プロファイルは端末共通とし、一時停止、登録、会話と worktree はプロジェクト単位で保持する。既存設定の移行では最後に PM の活動を記録したプロジェクトの値を採用し、他の異なる値は移行記録に残して画面に一度だけ通知する（#8541 D-2・D-8、#8552）。
- **FR-003**: PM の死亡・クラッシュは既存 resume 機構で自動復旧し、会話履歴と判断文脈を引き継ぐ。Claude Code の会話は作成時のアカウントと構成フォルダーを確認できる場合にだけ再開する。PM 席がアカウント確認ダイアログで入力を待ち、5 秒後の再確認でも同じ待ち状態が続く場合に限り、PM 席を維持して Board に理由付きの Blocked を投稿し、オペレーターに判断を求める（#8552）。Board への追記中に入力待ちが解消した場合は、その回の投稿だけを解決し、未解決のエスカレーションとして残さない（#8575）。
- **FR-004**: PM はユーザー要望を会話で受領し、複数 Issue への分解・登録・依存/バンドルマーカー付与・plan/tasks 策定（readiness ゲート充足）までをユーザーの中間確認なしで完遂できる。
- **FR-005**: PM は open Issue 群を読み、意味的優先順位を決定し、#3357 の priority 操作（priority.set / priority.move）で Monitor のキュー順に反映する。
- **FR-006**: PM の起動指示は新設 launch_now 操作で行う。launch_now は対象 Issue の priority 先頭化と即時スキャントリガーのみを行い、実装エージェントの materialization・claim・スロット会計・resume は既存 Monitor 機構を経由する。PM 独自の実装エージェント起動経路を持たない。（Clarification、原典「Issue #3852 — truthful launch admission and recovery verification (2026-10-22)」の文面: FR-006/FR-039 clarification within the existing owner scope: scan acknowledgement is not proof that a target can launch. launch_now preserves its durable queue/priority update and Monitor-owned materialization, but returns a non-success result with existing diagnostics when current authoritative configuration or a known runtime/host/GitHub admission blocker prevents the target launch. Evaluate profiles through canonical Auto/pool/legacy semantics. An outdated queue membership/inbox snapshot is observation-only and must not reject an otherwise admissible request. Existing active/pending ownership of the requested Issue is not spare-capacity failure caused by that Issue itself. No authority bypass, launch path, configuration layer or global policy is introduced.）
- **FR-007**: PM は調査・設計・計画策定用の補助エージェントを直接起動できる。補助エージェントは production working tree への実装変更を行わない。
- **FR-008**: PM は全権限を持つ: enabled / autonomous_mode の ON・OFF、auto-merge / hold ラベルの付与・除去、priority 操作、max_active を減らすこと、launch_now。無人ループからの ON 方向操作も許可する。（2026-12-26 補足：人が画面で止めた物は、PM は ON にできない。FR-216）（2026-12-27 補足：max_active を増やす時は、人の承認が要る。[[gui-gwtd-operation-parity]] FR-021）
- **FR-009**: PM セッションを特権主体として識別する仕組みを提供し、#3357 の非対称境界（ON 方向は GUI のみ）は PM 特権セッションに限り適用除外、他のすべてのエージェントセッションには引き続き適用する。
- **FR-010**: #3200 の強マージゲートは本 SPEC 導入後も不変とする。PM はゲート判定・`skipped(autonomous-mode)` 特権値・AC snapshot を改変できない。
- **FR-011**: Monitor が NeedsHuman へ escalate した Issue は PM の会話へルーティングし、PM がユーザーへ提示し回答を状態へ反映する。
- **FR-012**: PM は新 Issue 到着・NeedsHuman・PR イベント等の通知を購読し、ユーザー発話がなくても定常的に順序再評価・トリアージ・起動指示を行える。
- **FR-013**: PM の停止手段として、PM ペイン閉鎖と GUI からの Monitor 操作（OFF 方向・手動 reorder を含む既存操作面）を常に併存させる。
- **FR-014**: PM 自身は Issue Monitor の実装 agent slot を消費しない。PM が起動する補助エージェントは harness capacity 内で明示的に上限を持ち、Monitor の実装 agent を飢餓させない。project-wide global resource cap engine の実装は #3200 が owner だが、#3431 は PM/補助 agent の bucket 可視化・上限・非飢餓 acceptance を保持する。
- **FR-015（優先順位の完全自律と説明責任）**: PM は実行順序の判断基準を固定ルールとせず、Issue 内容・リポジトリ状態・依存関係・ユーザーとの会話文脈から自律的に決定する。ただし PM は現在の並び順の理由を、ユーザーに問われたら会話で説明できなければならない（説明不能な並べ替えの禁止）。
- **FR-016（並べ替え裁定は PM 後勝ち）**: PM の自律並べ替えは GUI の手動 reorder より優先される（後勝ち）。ユーザーの順序意思は PM への会話で伝えることを正とし、GUI は観測・非常用操作面とする。PM 有効時、#3165 FR-054「手動 reorder 最優先」は適用除外とする（#3165 側の文言改訂は reconciliation フェーズで実施）。（2026-12-27 のオーナー決定で置き換え：人が画面で動かしたタスクの順は、PM が勝手に変えない。(1) 人が動かしたタスクに、だれが動かしたかと時刻の印を付ける。(2) PM の操作（順番の変更、待ち行列への追加）が、そのタスクとほかのタスクの前後を入れ替える時は、何も変えずに、判断待ちで人に聞く。追加したタスクは最後に並ぶ。(3) 人が「変えてよい」と答えた変更だけが、PM がもう一度送った時に通る。人が後で動かし直した時は、また聞く。(4) 人が動かしていないタスクどうしの順と、もう始まったタスクは、今までどおり PM が並べる。(5) PM が「今すぐ始める」と指示した起動は、利用者の指示として扱い、対象にしない。担当を別のタスクへ切り替える指示も、切り替え先をすぐ始める指示なので同じ。取り込んだ後の確かめが足りずに続ける作業は、もう始まったタスクなので(4)と同じ。(6) 人が動かしたタスクを待ち行列から外す PM の操作（テーマを止める時も）も、(2)と同じように先に人に聞く。タスクが待ち行列から外れたら印は消え、足し直しても戻らない。前のコンピューター名の列に残っている間は、外れたと数えない。(7) 印を付けるのは、人が動かした時だけ。gwt が自分から先頭に戻した時（いっぱいになった会話を新しくする時など）は付けず、始まる前の印も消す。#3165 FR-007 の「利用者の並べ替えを保存する」と、この行はもう食い違わない。元の文面は削除せず明記して残す）
- **FR-017（報告粒度は節目 digest）**: PM の自発的報告は節目（Issue 登録完了・実装エージェント起動・PR 作成・マージ・NeedsHuman・致命的失敗）に限定し、連続イベントはまとめて 1 回の digest で報告する。NeedsHuman と致命的失敗はいかなる場合も即時提示する。細粒度の進捗はユーザーが尋ねたときに回答する。（報告形式・頻度の後続是正は FR-149〜154 と 2026-11-01 RPT / RPT-F を参照。）
- **FR-018（PM 導線の常設）**: PM ウィンドウを開く専用の操作面を GUI に常設する。op-rail の Navigate グループ先頭に PM ボタンを置き、PM ウィンドウが存在しない・または現在のビューポート外にある場合に限り、キャンバス上にもフローティングボタンを一時的に表示する。フローティングは PM が可視のとき出さない（常時 2 箇所に出して視界を占有しない）。（置き換え、2026-12-25 に明記：PM だけの窓と浮きボタンは持たず、PM とはホームで話す（オーナー決定 2026-12-24）。後継は specs/gui/pm-conversation-home.md FR-023。削除せず明記して残す）
- **FR-019（クリックで中央へ）**: PM ボタン押下時、PM ウィンドウが既に存在すれば focus してビューポート中央へフレーミングする（既存の camera-focus 経路を再利用）。存在しなければ ensure して起動し、起動完了後に同じくフレーミングする。ユーザーは常に 1 クリックで PM に到達できる。（置き換え、2026-12-25 に明記：PM だけの窓と浮きボタンは持たず、PM とはホームで話す（オーナー決定 2026-12-24）。後継は specs/gui/pm-conversation-home.md FR-023。削除せず明記して残す）
- **FR-020（PM ウィンドウの視覚的識別）**: PM ウィンドウは通常のエージェントウィンドウと視覚的に区別できなければならない。左端のアクセント帯と、タイトルバーの塗りつぶし PM バッジで表現する。色は Operator Design System に PM 専用トークンを 1 つ追加して用い、light / dark 双方でコントラストを満たす（light の active 表現を surface 差だけに頼らない既存の禁則を踏襲）。エージェント色分け（claude / codex 等）とは競合させない。（置き換え、2026-12-25 に明記：PM だけの窓と浮きボタンは持たず、PM とはホームで話す（オーナー決定 2026-12-24）。後継は specs/gui/pm-conversation-home.md FR-023。削除せず明記して残す）
- **FR-021（PM 導線の状態可視化）**: PM ボタンは PM の状態（稼働中 / 停止中 / 未起動）を示す。停止中・未起動でもボタンは押下可能で、押下すると起動（または resume）する。（一部置き換え、2026-12-25 に明記：PM だけの窓と浮きボタンは持たず、PM とはホームで話す（オーナー決定 2026-12-24）。後継は specs/gui/pm-conversation-home.md FR-023。PM が動いているか止まっているかが分かることは有効。削除せず明記して残す）
- **FR-022（閉じる操作の意味の明示）**: PM ウィンドウを閉じる操作は「次にプロジェクトを開くまで PM を止める」意味であることを、閉じる確認 UI で明示する（FR-013 の停止手段を、誤操作と区別できる形で提示する）。（置き換え、2026-12-25 に明記：PM だけの窓と浮きボタンは持たず、PM とはホームで話す（オーナー決定 2026-12-24）。後継は specs/gui/pm-conversation-home.md FR-023。閉じると PM が止まる窓が無い。削除せず明記して残す）
- **FR-023（PM の観測面）**: PM は Monitor が起動した実装エージェントを読み取り専用操作（`pane.list` / `pane.read` / `board.show`）で観測し、`board.post` で連絡する。raw `pane.send` は使用しない。identity 照合を伴う停止・再起動は FR-029〜031 / FR-033 の Monitor-owned canonical lifecycle operation を使用する。**改訂（FR-066、2026-08-07）**: 当初あった raw `pane.close` の禁止は FR-066 が明示的に撤回した。`requeue_window` の有界化により close ループが機構側で塞がれたため、`pane.close` は診断・非常用の停止手段として PM に解禁されている。Board delivery は pull-based であるため、投稿を即時割り込みや起動証明として扱わず、状態確認は fresh Monitor snapshot と exact launch identity で行う。
- **FR-024（status snapshot の完全性）**: `issue.monitor.status` は reconcile に必要な事実を 1 つの snapshot で返す（per-issue `needs_human`、inbox 行の state / `blocked_by_owner` / `launched_window_id` / `error_message`、`last_error` / `last_scan_at`）。lossy な broadcast ring が唯一の情報源であってはならない。
- **FR-025（bounded subscribe）**: （2027-01-02、FR-230 で改訂。操作は残るが、PM の周回では使わない。）`daemon.subscribe` は呼び出し側指定の timeout を受け取り、無人エージェントが外部スーパーバイザ無しで subscribe → reconcile を回せる。
- **FR-026（PM 起動プロファイル）**: PM のエージェントとモデルは端末単位で選択・永続化でき、未設定でも決定的な既定で必ず起動する（FR-002 を壊さない）。選択肢は `$gwt-pm` を解決できるエージェント、すなわち skills ミラーを持つものに限る。稼働中の設定変更は走っている pane に触れず、明示的な再起動でのみ適用する。Restart では古い予約を解除し、新しい予約で同じエージェントの直前の会話を既定で再開する。履歴を引き継がない新しい会話も明示的な確認を経て選べる。起動準備中に再起動が重ねて要求された場合は、後からの要求を拒否したことを操作元に知らせる。再開できない場合は理由を表示し、後始末の完了後に、復帰可能な登録があればその会話を再開し、なければ新しい会話で起動する。後始末が未完了なら再試行せず起動失敗を表示する（#8535、#8552）。resume は記録された session のエージェントを維持し、生きた会話を別プロバイダへ切り替えない。（2026-12-10 のオーナー裁定で置き換え：PM は専用に固定し、選択式にしない。PM は端末に 1 人で、設定はプロジェクト単位にしない。PM のモデルは熟練度で持つ。この行のうち食い違う部分は廃止済み。後継は agent-presets FR-021〜FR-024。削除せず明記して残す）（2026-12-24 補足：「端末に 1 人」は common-pm-per-terminal FR-014 の 2 段に置き換わった。設定が端末に 1 つであることは変わらず、2 段のどの PM も同じ設定を使う）（一部置き換え、2026-12-25 に明記：PM のモデルと推論は gwt が決め、人は選ばず、いつも Level 3 で動く（オーナー決定 2026-12-25）。後継は specs/pm/common-pm-per-terminal.md FR-032 と specs/monitor/launch-resolver.md FR-025。削除せず明記して残す）
- **FR-027（PM 契約の SPEC 整合）**: gwt-pm guidance は SPEC の FR と矛盾してはならない。特に FR-016（PM 後勝ち）、FR-015（並び順の説明責任）、FR-017（節目 digest）を契約本文に反映し、否定 assertion で回帰を固定する。（2026-12-27：FR-016 は「PM 後勝ち」から「人が並べた順は、人に聞いてから変える」に変わった）
- **FR-028（PM は権限確認を挟まない）**: PM は常に skip-permissions で起動する（Claude Code は `--dangerously-skip-permissions`、Codex は `--yolo`）。FR-012 のとおり PM はユーザー発話が無い状態で購読・照合・Issue 登録・起動指示を行うため、そのループ中の権限プロンプトは誰も見ていないデッドロックになる。Issue Monitor の無人起動が `force_skip_permissions_for_autonomous` で同じ扱いをしているのと同一の理由による。プロジェクト単位の選択肢にはしない（ハングするよう設定できる PM は、いずれハングするため）。ユーザー裁定 2026-08-06。
- **FR-029（実装エージェントの安全な provider failover）**: PM は Issue 番号を指定し、Issue Monitor が所有する canonical lifecycle operation を通じて、現在の実装エージェントを停止・requeue・保存済み launch profile で再起動できる。raw `pane.close`、pane input、Issue Monitor state file 編集は使用しない。（補足、原典「2026-08-15 Corrective Addendum: Issue #3578 — PM safe stop and stalled recovery」の「Classification and decision」の文面: This addendum explicitly supersedes only the restart timing and legacy idempotence details of FR-029–031 / AS-PM-LC-001 and T-080/T-081/T-092: failover is no longer runnable immediately after local revocation. It waits for exact old-pane/materializer teardown and old-claim release. It also supersedes T-086/T-087b's Issue-number-only repeated-stop shortcut with receipt-bound replay. FR-033 / AS-PM-LC-002 remain authoritative for stop's held/non-requeue outcome. The existing `pane.close`/`WindowClosed` path is the teardown acknowledgement; no second GUI destruction channel or new daemon-to-GUI close handshake is introduced.）
- **FR-030（exact launch identity と単一起動）**: failover は Issue 番号だけでなく現在の claim / delivery / launched window identity を照合し、古い通知や並行 scan を fail closed にする。成功後に active pane は対象 Issue ごとに 1 つだけで、旧 provider の session は再利用せず、新 provider の新規 conversation とする。（2026-12-31、#9844：failover が成功した時、元の担当のプロセスがまだ動いていれば、それを持つ gwt が、控えておいたそのプロセスだけを終わらせ、枠を空ける。PM が窓を閉じるのを待たない。起動がまだ済んでいない担当など、どのプロセスか確かめられない時は、交代は進め、そのわけと、窓を閉じるまで枠が埋まったままな事を返す）
- **FR-031（監査可能な失敗処理）**: rate limit、provider unavailable、operator-requested switch を理由として記録し、停止不能・identity 不一致・再起動失敗は `needs_human` または診断可能な inbox error として可視化する。途中状態で無限 retry しない。
- **FR-032（detached PM の Work mutation）**: PM 専用 detached worktree からの `workspace.update` は、branch 名ではなく生存 PM registration・Session ledger・repo/project/worktree identity で canonical Work を一意に解決する。foreign / stale / ambiguous identity は引き続き fail closed とする（Issue #3477）。
- **FR-033（PM-owned safe stop-only lifecycle）**: PM は Issue 番号を指定し、Monitor-owned canonical lifecycle operation の stop_only mode で実装 agent を停止できる。operation は issue / active claim / delivery / launched window identity の完全一致を必須とし、不一致は何も閉じず fail closed。成功時は effect authority と active slot を失効し、terminal/held を永続化し、requeue/relaunch しない。他 Issue/pane に触れない。stop failure、delayed window_closed、stale/foreign identity は bounded failure として NeedsHuman/inbox error に出す。operation 自身の実装に raw pane.close を用いない（identity 照合を迂回するため）。failover_restart は FR-029〜031 の stop→requeue→saved-profile restart で、同じ identity boundary を共有しても lifecycle result を混同しない。FR-066 の bounded `pane.close` は本要件を満たさず、診断・非常用の停止手段として併存させるが、stop_only の実装・受け入れの代替にはしない。（Refinement、Issue #4357: trusted canonical ECR が Completed な exact launch の停止は durable released terminal row を記録し、requeue は completion warning 付きで拒否され force:true 明示時のみ許可される。）
- **FR-034（search-first backlog lifecycle）**: PM は新規登録前に日英を含む 2〜3 query で既存 owner を検索し、Issue の作成後も scope correction、AC 追加、dependency/bundle marker、duplicate fold、obsolete close、label/hold/auto-merge を管理する。不可逆または queue に影響する mutation 前には remote state / labels / linked PR / active claim を fresh read し、canonical operation を reason と expected revision 相当の競合検出付きで実行し、readback する。stale cache を不可逆判断の根拠にしない。
- **FR-035（revision-bound priority/state mutation）**: priority.set/move、config、queue mutation は直前の fresh status/revision を基準にし、concurrent write を検知して再評価する。full order を stale active snapshot から再構築せず、write 後に readback し、順序理由を durable note に残す。max_active は target reservation の代替にしない。（後続 slice: priority.set/move は status の priority_order を expected_priority_order として渡し prefs writer lock 内で完全一致比較する値 CAS を用いる。queue.move/remove も expected_queue_order で同様。新しい revision store は作らない。individual tier configuration、profiles.set observation guard、launch_now terminal queue observation、priority rationale note の各 slice を含む。）
- **FR-036（continuous execution supervision and convergence）**: resident loop は毎 cycle、Board(all)→Monitor snapshot→異常 pane read の順で running/ready/blocked/error/quiet/merged/closed/crashed/human-wait を分類する。active_launches、claim、delivery、pane、execution generation の不一致を exact identity で settle し、放置 pane/slot を残さない。Board mention は pull-based であり、応答や起動の証明として待たない。
- **FR-037（human decision and user verification brokerage）**: 人間だけが判断できる質問、不可逆操作、security/credential、visual verification は provider-neutral な exact Issue/session/question/options/reason/resumability を持つ NeedsHuman/Paused handoff へ変換し、active slot を解放する。回答は同じ execution を重複なしで resume し、user verification / PR / merge gate を迂回しない。可逆で owner scope 内の判断は PM/implementation agent が安全な既定で進める。（2026-12-25 追記）質問の種類の見分けは日本語の質問にも同じように働く。種類は表示のための印で、これによって自動で進めるものは無い。回答で消えるのは、その Issue の失敗の表示だけとする。
- **FR-038（subscriber principal separation）**: daemon subscriber は observer と GUI/materializer principal を区別する。PM observer の接続は gui_connected として数えず、launch request/NeedsHuman notice/claim preparation を drain または所有しない。disconnect/reconnect と lossy ring は fresh snapshot reconcile で回復する。
- **FR-039（targeted launch reservation and implementation profile bootstrap）**: implementation-agent launch profile は headless PM から決定・診断でき、GUI 設定を必須 bootstrap にしない。launch_now(issue) は launchability preflight と target-bound reservation を持ち、対象が materialize 不能なら無関係な Issue に slot を譲らず diagnostic NeedsHuman/error または明示 policy を返す。起動報告は active launch / claim / launched window の一致後だけ行う。
- **FR-040（cross-instance project-global identity）**: PM singleton、active execution claim、delivery、launch identity は GUI instance や fresh HOME ではなく canonical repo/project identity に束縛する。registry/status は instance identity も返し、nested gwt や foreign instance の active PM/agent を検出して重複起動を fail closed にする。pane.list の instance-local absence は global absence の証拠にしない。
- **FR-041（durable reconciliation cursor and idempotency）**: PM loop は monotonic event cursor または同等の durable reconciliation state と effect idempotency key を持つ。Issue create、priority/config mutation、NeedsHuman reply、milestone delivery は crash/provider restart/at-least-once delivery 後も重複 effect にならない。session notes は説明用であり effect dedupe の SOT にしない。
- **FR-042（resident PM Work/coordination projection）**: resident PM の Work は source-delivery Work と別の非 producing projection とし、detached PM から purpose/current_focus/summary を更新できる。generic coordination の final Work→commit/push→verify→PR terminal ordering は PM 自身には適用せず、shutdown/crash/resume の projection retention と Board history を定義する。
- **FR-043（risk-sensitive merge policy）**: auto-merge は既定でも、security、credential、authority、IPC endpoint、破壊的 data migration、不可逆 external effect を含む Issue は manual human review を既定とする。risk classification と opt-out 理由を Issue に記録し、#3200 strong gate を緩和しない。（状態、2026-12-26 に明記：課題の種類で人の確認を必須にする仕組みは作っていない。今、取り込んでよいかは、リポジトリの検査と独立レビューが決める（specs/monitor/issue-monitor-autonomous-mode.md の FR-018）。この行の確認を作るか、やめるかは決まっていない。削除せず明記して残す）
- **FR-044（auxiliary agent boundary and resource budget）**: 補助 agent は調査/設計/計画の独立 subtask に限定し、production tree を変更せず、PM harness の bounded capacity と明示的 fan-out 上限に従う。PM/補助 bucket は pm.status で観測でき、Issue Monitor implementation slots を飢餓させない。global cap engine は #3200 dependency とする。（限定 guidance slice: 補助 agent の明示上限は既定同時 1 件。空き枠 0 なら委譲保留、不明時は自 session の補助枠が空と確認できる場合に 1 回だけ native admission を試し拒否なら packet を保留して即時再試行しない。満杯なら既存 task の完了を待って次 packet を委譲し、nested delegation で上限を迂回しない。）
- **FR-045（active-owner notification and durable handoff）**: #3431 の spec/plan/tasks または linked dependency が実装中に更新された場合、PM は Monitor の canonical project identity と exact claim/delivery/window/session registration から正規 implementation owner を解決し、対象 session 宛の targeted Board handoff に変更 section、section hash、decision delta、required action を記録する。Board post は persistent history だが pull-based であり、投稿だけを delivery 成功と見なさない。runtime は owner Issue + required section hashes + intended session（または next exact launch）を持つ durable pending handoff を保存し、次の intent boundary / resume / materialization で注入する。実装 agent は spec/plan/tasks を再読して hash/受入差分を ACK するまで production 変更を継続しない。stale/duplicate/foreign/nested instance 宛は fail closed、状態は pending / delivered / acknowledged / superseded として PM status から監査できる。（置き換え、2026-12-26、#9153：「ACK するまで production 変更を継続しない」は廃止した。担当の書き込みと終了は止めない（specs/core/execution-gate-removal.md）。今は、作業中の課題の受け入れ基準が変わると、担当に 1 度だけ知らせ、`scheduler.status` の `criteria_change` に、変わった番号、渡した時刻、今の担当が読んだ時刻を出す。写しを新しくする時を含む形は、specs/skills/managed-hooks-v2.md の FR-058〜FR-066 の「今の形」が持つ。文面は原典の記録として残す）
- **FR-046（goal / outcome management）**: PM は project goal、期待 outcome、success metric、target horizon、owner を durable project state として管理し、各 queued/active Issue を goal または maintenance/compliance category へ trace する。goal に紐づかない work は理由を明示し、優先順位を自動で正当化しない。（補足、原典「T-113/T-114 Goal Issue observations slice (2026-10-20, キョウカ)」の文面: FR-046 read-only partial acceptance: pm.plan.status.policy.goals exposes each saved Goal's id, explicitly referencing roadmap_item_ids, sorted/deduplicated issues, observed_issue_states and unobserved_issues. Only a unique nonempty exact goal ID resolves roadmap references, including structurally invalid links as reference facts. Milestone-only/category-only/other-goal Issues do not expand Goal membership. Duplicate/empty Goal IDs expose no resolved members and name the missing identity input. Monitor states remain typed observations, never outcome achievement or metric evidence.）（補足、2026-12-26 に明記：利用者に見せる目的のまとまりはテーマである（specs/gui/theme-management.md）。ここの目標と節目は PM の計画の記録で、テーマの代わりにしない。削除せず明記して残す）
- **FR-047（roadmap / milestone management）**: PM は Now/Next/Later、milestone、target date、exit criteria、health、confidence を管理する。予測と確約を区別し、期限・scope・health の変更は理由と下流影響を記録する。（補足、原典「T-113/T-114 milestone Issue observations slice (2026-10-20, ヒロ)」の文面: FR-047 read-only diagnostic acceptance: `pm.plan.status.policy.milestones` exposes the supplied Monitor inbox states for directly referenced Issues as `observed_issue_states` (Issue number plus distinct typed `states`) and `unobserved_issues`. The member set is milestone.issues plus roadmap-item Issues explicitly referencing the same unique, nonempty milestone ID. Empty/ambiguous IDs do not expand roadmap membership. Membership is a reference fact, not goal alignment. Keep the original authored `issues` field unchanged.）（補足、2026-12-26 に明記：利用者に見せる目的のまとまりはテーマである（specs/gui/theme-management.md）。ここの目標と節目は PM の計画の記録で、テーマの代わりにしない。削除せず明記して残す）
- **FR-048（dependency / critical path management）**: PM は Issue の Blocked-by/Bundle-with と実行状態から dependency graph を構築し、cycle、critical path、blocked owner、bundle completeness、delay impact を検出して priority と milestone health へ反映する。ready 判定・claim engine は #3165 を再利用し複製しない。
- **FR-049（capacity / WIP / SLA management）**: PM は implementation、review、verification、NeedsHuman を含む end-to-end WIP、queue aging、blocked duration、SLA、starvation、preemption policy を管理する。max_active は target reservation の代替にせず、preemption は exact execution identity と再開可能性を確認して行う。
- **FR-050（adaptive execution routing）**: PM は Issue ごとに必要 capability、agent/model/runtime compatibility、provider quota/rate limit、token/cost budget、reasoning requirement を起動前に評価し、適合 profile を選ぶ。不能または policy 超過時は代替 profile、defer、NeedsHuman のいずれかへ fail closed に収束し、選択理由を残す。
- **FR-051（risk / decision / change control）**: PM は risk、assumption、option、decision、rationale、owner、review date を管理し、scope/acceptance/dependency/policy change の impact を active owner、roadmap、budget、release gate へ伝播する。不可逆 decision は human authority を保持する。
- **FR-052（delivery convergence）**: PM は CI failure、review finding、merge conflict、branch drift、acceptance snapshot drift、reviewed SHA drift、dependency landing を継続照合する。stale PASS や別 SHA の証拠を再利用せず、修正・再レビュー・再検証・requeue を exact owner へ割り当てる。
- **FR-053（quality governance）**: PM は scope 別の Definition of Ready/Done、test/lint/type/doc/coverage gate、flaky test、architecture finding、technical debt、waiver を追跡する。waiver は reason/owner/expiry を必須とし、#3248 verification と #3164 improvement owner を迂回しない。
- **FR-054（release readiness and delivery）**: PM は dependency landing、quality gate、verification、review、user confirmation、migration/rollback readiness を release candidate 単位で集約し、未達なら release を block する。release mechanics は refresh 済み owner contract を使用し、launch、artifact/publication、post-release health を監視する。
- **FR-055（incident / degraded mode）**: PM は incident severity、affected scope、freeze policy、safe degraded mode、recovery owner、communication cadence、exit criteria、postmortem action を管理する。authority/credential/data integrity の疑いでは destructive effect と release を fail closed に停止する。
- **FR-056（security / privacy / compliance）**: PM は vulnerability、secret/credential exposure、privacy、dependency license、SBOM/provenance の signal を専用 scanner/owner から受け、severity と policy に従い triage、manual review、release block を行う。secret 値は Board/Issue/audit へ保存せず redaction と retention policy を適用する。
- **FR-057（knowledge synchronization）**: PM は SPEC、Issue、plan/tasks、README.md/README.ja.md、PR、release note、work-notes Memory の required linkage と freshness を検査し、実装や policy と矛盾する artifact を owner task へ戻す。Memory は product requirement の正本にしない。
- **FR-058（metrics / forecasting）**: PM は lead time、cycle time、queue age、blocked time、failure/retry rate、WIP、provider/token/cost budget を revision-aware に集計し、milestone forecast と confidence を提示する。標本不足・欠測・外れ値では精度を偽らず low confidence と根拠を示す。（補足、2026-12-26、Issue #9161：課題ごとの時刻は `work-results.jsonl` に残す。gwt が課題を足した時、始めた時（順番に入れた時刻も同じ行に）、PR を出した時、取り込んだ時に1行足し、認定の時刻は認定の記録から読む。読み取りの操作 `scheduler.timing` は、足してから認定まで、始めてから取り込みまで、順番待ちの中央値と件数、取り込んだ課題のうちやり直した件数と割合、最後に動いた20件の時刻を返す。始まりの時刻が無い課題は計算から外し、外した件数を出す。GitHub で直接作った課題は、作成の時刻が残らないので外れる。終わりまで進んでいない課題は、まだ数えない。1件も無ければ値は無しで、0 とは出さない。計算した値はどこにも保存せず、予測は出さない）
- **FR-059（notification policy）**: PM は event severity、audience、channel、quiet hours、timezone、digest cadence、dedupe key を管理する。critical incident/credential exposure の urgent override は理由と受信者を監査可能にし、それ以外は quiet hours と通知集約を尊重する。
- **FR-060（protected-action audit）**: PM が行う privileged mutation は exact target、expected/current revision、reason、risk class、policy version、requested/acting identity、outcome、readback、correlation/idempotency key を残す。audit retention と redaction を定義し、secret/raw credential/prompt 内 private data を保存しない。（後続 slice: 既存 pm.plan.apply の Recurring upsert へ protected-action audit を拡張し、cadence、owner、next_run、miss_policy と冪等キーの変更事実を同一 lock/revision の change_impact receipt へ保存する。）
- **FR-061（recurring work management）**: PM は dependency update、maintenance、architecture review、security review、release calendar 等を cadence、owner、next run、miss policy、idempotency key 付きで管理し、重複 Issue/launch を作らず priority と capacity へ統合する。（2026-12-26 追加：`next_run` の時刻が来たら、gwt がその予定の名前を付けて PM を 1 回起こす。PM は、何の日が来たかと、これから何をするかを利用者に伝え、次の `next_run` を保存する。止めているプロジェクトでは起こさず、動かした後に起こす。同じ時刻のままの予定では、2 回目は起こさない）
- **FR-062（portfolio boundary / future）**: cross-project goal、dependency、capacity、release coordination は v1 の mutation scope 外とする。要求を失わず別の portfolio SPEC 候補として記録し、明示的な multi-project authority と isolation が定義されるまで単一 project の外へ effect を出さない。
- **FR-063（PM completion controller）**: implementation agent の完了申告は provisional とする。PM は最新 SPEC/Issue revision の全 stable acceptance criterion を、実装 SHA に束縛された test/CI/review/verify.run/必要な user verification evidence へ対応付け、#3200 の決定論的強ゲートを実行・照合する。全条件 PASS の時だけ Issue/Work を Done に確定し、未達・証拠不足・stale SHA・仕様更新後未検証なら閉じずに同じ execution を resume または再キューする。human-only acceptance は NeedsHuman に送り、PM/LLM が代替承認しない。
- **FR-064（PM を実装エージェント向け hook の対象外とする）**: PM は実装成果物を持たず PR にも触れないため、実装セッション向けの gate と reminder を適用しない。対象は prompt-to-action gate、title-summary 要求、progress summary 要求、作業 phase の Board 投稿促進、Work/Git guidance。判定は canonical PM worktree の構造判定で行い、ambient 値で他セッションが巻き込まれないようにする。Board reminder は抑止ではなく PM 専用文面へ差し替え、`board.show` / `board.post` は他 agent とのやり取りに必要なので残す。（Clarification、原典「FR-064 clarification: Issue #5790」の文面: prompt-to-action 除外は、PM が成果物を作れない implementation / verification / pr に適用する。PM が実行できる issue_update は維持し、issue.comment / issue.spec.edit の成功で settle する。旧 producing obligation の Stop 誤爆も防ぐ。既知の自動 prompt は既存の完全形式識別で除外し、似た人間の明示依頼は除外しない。実装 owner Issue #5790 と親 Hooks SPEC Issue #3393 の AC-5790/T-5790 が受け入れ・計画・対象ファイルを管理する。その他の FR-064 対象は変更しない。 実装ギャップ修復: PM pane の SessionStart / Stop は実装 agent 形式の Board status を生成しない。automatic_restore の Issue 帰属は復元元 Session に対応する現在の Monitor launch と inbox から再解決し、一致がなければ Issue なしとして扱う。）
- **FR-065（異常終了時のスロット解放）**: エージェント窓が Error になったら、診断のためにペインを残す場合でも Issue Monitor へ通知する。Error は `try_wait` 由来でプロセスは確実に終了しており、表示の判断とスロット会計は独立である。
- **FR-066（ウィンドウを閉じる操作を有界なリトライにする / FR-023 の明示改訂）**: `requeue_window` は attempt を消費し backoff を設定し、budget 枯渇で `NeedsHuman` に落とす。既存の autonomous failure 用の ladder を共有し、budget を 2 つ持たない。これにより「閉じると即再起動」の無限ループが機構側で塞がれる。**この有界化を根拠に、FR-023 の raw `pane.close` 禁止を本要件で明示的に改訂し、PM にも人間にも `pane.close` を解禁する**（旧禁止は人間の手動クローズを守っておらず、PM を弱くしていただけだった。ユーザー裁定 2026-08-07）。改訂範囲は `pane.close` のみで、FR-023 の `pane.send` 禁止・Board の pull-based 性質・fresh snapshot による状態確認は維持する。bounded close は診断・非常用の停止手段であり、exact claim / delivery / window identity を照合する FR-029〜031（failover_restart）/ FR-033（stop_only）の代替ではない。両者は併存し、PM は identity 照合が必要な停止・再起動には canonical lifecycle operation を用いる。（FR-130 による narrowing: pending Monitor-owned operation と一致する exact な `WindowClosed` の 1 ケースでは FR-066 の bounded retry ではなく teardown fence が適用される。）
- **FR-067（正常終了時のスロット解放）**: `exit 0` でも Monitor へ通知しスロットを解放する。完了判定は PR の有無で行われるので、ここで主張するのは「この launch は終わった」ことのみとする。停止したエージェント窓を残す挙動（最終出力を読めるようにする）は維持し、可視性と会計を独立に決める。
- **FR-068（停滞の観測可能性）**: inbox 行に `last_activity_at` を持つ。判定はせず事実のみを載せ、閾値は読み手が決める。時計は hook 到達（`PreToolUse` / `PostToolUse` / `UserPromptSubmit`）で進める。PTY status は生存中に通知を出さないため使えない。時計は 1 つだけ持ち、読み手と stuck 検出が食い違わないようにする。
- **FR-069（停滞時の処置分担）**: 機構は停滞の事実を通知するに留め、自動でスロットを解放しない。原因が確実に判定できないため（承認待ち・レートリミット・ハングが区別できない）、健全だが長時間考えているエージェントを誤って終端させない。ただしレートリミットは provider usage で確実に判定できるため例外とし、スロットを解放して Issue をキューへ戻し、reset 時刻を backoff の floor にする。レートリミットは attempt を消費しない（作業にもエージェントにも問題は無くアカウントが尽きただけであり、retry budget を食わせると健全な作業が他人の課金サイクルで `needs_human` に落ちるため）。判定は当該 agent の provider に限定し、別 provider で動くエージェントを巻き込まない。
- **FR-070（Work owner identity の canonical 表記）**: Work の owner 文字列は表示ラベルではなく identity であり、durable execution binding が出す綴り（SPEC は `SPEC-<n>`、Issue は `Issue #<n>`）と逐語一致しなければならない。`workspace.ensure` はこの 2 つを逐語比較するため、どの resolver も出さない綴りを materialization 時に書き込むと、その Work は生涯 owner mismatch で弾かれ、担当エージェントは title-summary を一度も永続化できない。既に非 canonical な綴りで記録された Work は一方向の upgrade path で吸収し、桁揃えの差・余分な空白・番号不一致・逆方向（canonical からの downgrade）は引き続き fail closed とする。
- **FR-071（canonical lifecycle aggregate）**: GitHub Issue を scope/Acceptance、Git を branch/worktree/HEAD/dirty、ECR を execution authority、session/pane registry を process liveness、GitHub PR を delivery の正本とする。Board は履歴、Work と Monitor は再構築可能な projection とし、いずれも他の正本を上書きしない。
- **FR-072（canonical owner and project store）**: Issue 番号を唯一の logical owner とし、SPEC/Issue の表示表記差を identity に使用しない。layout root、linked worktree、PM detached worktree、fresh HOME は同じ repository identity と project store へ解決する。managed session は canonical store root を session/ECR identity へ結合し、不一致は fail closed にする。
- **FR-073（actionable handoff）**: 非終端 Lifecycle は必ず単一の responsible party と次操作を持つ。Stop gate は文章だけの未達報告を拒否し、継続、再試行可能 Blocked、NeedsHuman のいずれかの durable transition を要求する。正規 transition と回復操作、診断表示、invalid-state rejection test、legitimate-state negative test を対で提供する。
- **FR-074（execution lifecycle）**: execution phase は Queued、Launching、Running、Paused、NeedsHuman、Blocked、Verifying、InReview、Delivered、Archived を区別する。不整合は phase へ混在させず Consistent、Converging、NeedsRepair、NeedsHuman の consistency として表す。NeedsHuman は active slot を解放し、回答後は同じ Issue、generation、checkpoint から再開する。
- **FR-075（drive to merge）**: Acceptance と verification が揃った agent は PR 作成、CI/review 修正、auto-merge、merged readback まで継続する。Ready PR Gate 未達時は不足を自律解消し、自力解消不能な一つの判断だけを NeedsHuman へ送る。merged PR、exact branch に未配信 commit なし、ECR 終端、Monitor slot 解放を満たして Delivered とする。Issue は親 SPEC または release 都合で open のままでもよい。
- **FR-076（shared lifecycle projection）**: Work と Issue Monitor は同一 revision の LifecycleSnapshot を消費し、phase、consistency、責任主体、次操作、各正本 revision、anomaly、修復候補を同じ値で表示する。Monitor の active launch index は authority ではなく制御索引とし、active 数は ECR と exact live binding から派生する。
- **FR-077（safe reconciliation）**: revision-bound dry-run と safe-apply を提供する。停止 process に残る Active ECR、terminal ECR に残る Monitor index、exact merged PR の Delivered 化、owner/PR link/Work projection 再構築は自動修復できる。dirty、unpublished commit、複数 live execution、複数 PR、履歴競合、diff が変わる base 修正、remote/cache 不明は NeedsHuman にする。
- **FR-078（quarantine migration and cutover）**: 分裂した project store や旧 Work snapshot を直接 patch せず、source manifest と hash を付けて read-only quarantine へ退避し、durable event、Git、GitHub、ECR から projection を再構築する。shadow read、短時間 Monitor 停止、single-writer migration、readback、再開の順で切替し、dual-write しない。
- **FR-079（retention and cleanup）**: resource はまず inactive/archive 化し、7 日の audit grace 後、integrated、clean、live session なしをすべて満たす場合だけ自動整理する。dirty、unpublished、unknown identity は保持し NeedsHuman へ送る。通常 worktree と intake は同じ eligibility 判定を共有する。【改訂（v11、2026-12-24 オーナー発言）：タスク（Issue）の worktree（`work/issue-*`）の自動整理は specs/workspace/worktree-cleanup.md が正本で、本項の 7 日の猶予と NeedsHuman への送付は適用しない。完了の後に、同仕様の条件をすべて満たすものだけを片付け、残したものは理由を記録する。本項は intake とそれ以外の resource に残る】
- **FR-080（backlog convergence）**: #3431 を end-to-end Acceptance owner とし、component Issue は独立配信可能な implementation owner として残す。重複 Issue は Acceptance を survivor へ移し、実装・検証証拠を確認後にだけ duplicate として閉じる。別 Issue の merge だけで #3431 の Acceptance を自動完了しない。
- **FR-081（PM command plane）**: 登録済み project PM または user は、instruction、reprioritize、pause、resume、stop、restart / failover、reassign、pending command cancel / replace を canonical operation として発行できる。各 command は command id、Issue、claim / delivery、window / session、execution generation、expected SPEC revision、reason、priority / deadline、body、idempotency key を持つ。
- **FR-082（bounded delivery and receipt）**: command は永続化後、hook、tool、phase transition の安全境界で bounded latency 内に対象 Agent へ提示される。Agent は accepted / refused / completed を理由、current phase、safe checkpoint、next action 付きで永続応答する。長時間 tool は cancellable / pausable checkpoint を提供するか、non-interruptible reason と最遅再確認時刻を公開する。
- **FR-083（exact authority and isolation）**: command は登録済み live project PM または user から exact Issue / claim / delivery / window / generation にだけ適用する。stale、foreign、ambiguous、identity 不明は fail closed とし、無関係な Agent、Work、pane を変更しない。発行・配送・receipt・取消・完了は readback 可能な監査履歴を残す。
- **FR-084（protected transition gate）**: Agent は done、verify、PR create / edit / ready、merge、execution complete の直前に Command Inbox と SPEC revision を refresh する。未読 blocker、pending pause / stop、stale plan、未 ACK の高優先度 instruction があれば遷移を拒否し、responsible party、blocked reason、required next operation を構造化して返す。Board 投稿だけではこの gate を解除できない。（状態、2026-12-26 に明記：完了の前に未読の指示で止める関門は、この形では作っていない。PM の伝言の返事と期限は FR-211、完了してよいかの判断は specs/core/issue-completion-settlement.md が持つ。削除せず明記して残す）
- **FR-085（pause, resume, stop, restart and reassign）**: pause / stop は変更内容、検証結果、未完了 Acceptance、次操作を safe checkpoint に保存し、必要に応じて active slot を解放する。resume は同一 generation または明示的 successor generation に checkpoint を一度だけ引き継ぐ。restart / failover / reassign は旧 owner を terminal 化してから新 owner を登録し、command history と Issue ownership を保持する。
- **FR-086（operator visibility and override）**: PM と user は command の発行者、対象 identity、状態、deadline、receipt、reason、safe checkpoint、responsible party、next action を同じ snapshot revision で確認できる。PM は pending command の取消・置換、timeout escalation、NeedsHuman 化を行える。Board は監査履歴を mirror できるが、配送・ACK・gate 状態の正本にはしない。
- **FR-087（host application / target project separation）**: PM runtime は Host Application に属し、各 mutation は app-global / project / work・issue / session・agent の scope と exact identity を必須にする。gwt 以外の Target Project を通常ケースとして扱い、Target Project 固有の instruction、skill、build / test manifest、branch / worktree policy を gwt repository のものと混同しない。self-hosted case でも同じ分離を維持する。
- **FR-088（capability catalog）**: PM は利用可能な全 canonical operation を Capability Descriptor として列挙・検索・説明できる。descriptor は operation 名、owner subsystem / SPEC、scope、input / output schema、read-only / reversible / protected / destructive effect class、必要 authority、confirmation policy、idempotency、preflight、receipt、rollback、restart impact を含む。未登録の raw shell や UI event を通常 control API として扱わない。
- **FR-089（host application operations）**: app control は project catalog の list / open / focus / close、window / browser client / tab の inspect / focus / detach / close、Host Application と gwtd の status / reconnect / restart / shutdown、log / health / version / update status、safe repair、および app settings / profile の操作を提供する。各操作は既存 runtime / project owner へ delegate し、project を閉じることと view detach、daemon restart と Agent stop を区別する。
- **FR-090（settings and profile control）**: PM は General、Worktree、Agent、CustomAgents、Environment、AI、System、Issue Monitor、PM の設定を scope 付きで read / effective-preview / diff / validate / apply / rollback できる。設定 schema・persistence・active profile semantics は #1933 を正本とし、PM は typed adapter を使う。secret value は readback / Board / receipt へ出さず、secret reference と redacted change だけを扱う。変更後は effective config と restart impact を readback する。（廃止済み：設計正本 #7007 項目 13 の決定「Custom Agents と Backends は廃止する」により、この行のうち「Custom Agents」に関わる部分は廃止・不採用。2026-12-10 のオーナー裁定で、削除せず明記して残す）
- **FR-091（target project operations）**: project control は既存 canonical operation を通じて Issue / SPEC の検索・登録・更新、Work、dependency / priority、Issue Monitor、Agent / pane、Board、build / verify、PR / review / merge、release、diagnostics / repair を操作できる。PM は既存 owner の gate を迂回せず、複数操作を一つの intent / receipt へ関連付ける。
- **FR-092（project-agnostic execution contract）**: PM は Target Project の repository identity、project-local instructions、available skills、test runner manifests、release / PR policy を実行前に解決し、gwt 固有の Cargo、GitHub、branch、README、coverage policy を他 project へ持ち込まない。Target Project が gwt の場合のみ gwt repository の rules が自然に適用される。
- **FR-093（authority and confirmation policy）**: registered live PM / user だけが control を発行できる。read-only と明示依頼内の可逆操作は policy に従い自律実行できる。credential、不可逆削除、外部公開、app update apply、全 project へ影響する変更は、durable pre-authorization または just-in-time user confirmation を必要とする。confirmation 待ちは NeedsHuman へ handoff して slot を解放し、回答後に同じ checkpoint から一度だけ再開する。
- **FR-094（preflight, transaction, receipt and rollback）**: protected / batch operation は plan / dry-run、exact target / revision、影響範囲、restart / downtime、rollback plan を提示してから apply する。実行は idempotency key を持ち、Action Receipt に result と readback を保存する。部分失敗は atomic rollback または structured partial state / responsible party / next safe operation へ収束し、成功を装わない。
- **FR-095（project isolation and explicit cross-project scope）**: project PM の default mutation scope は自身の Target Project に限定する。他 project への mutation または app-global 変更は explicit target と authority を要求し、同名 branch、同じ path 表記、複数 browser tab、複数 GUI instance でも repo identity で分離する。cross-project portfolio optimization は FR-062 の別 SPEC 境界を維持する。
- **FR-096（operator-visible control state）**: PM と user は capability、現在 scope、planned action、confirmation 待ち、実行中 phase、receipt、restart impact、rollback availability、last readback、responsible party、next action を同じ snapshot revision で確認できる。UI 操作と JSON operation は同じ domain service を使用する。
- **FR-097（component-owner adapters）**: 共通 control / authority / audit / confirmation / receipt は #3431 が owner となる。設定 schema は #1933、Agent provider / launch は #1921、runtime daemon は #2077、Work / project state は #2359、project / client scope は #3287、Monitor policy は #3165、merge gate は #3200、hook / protected transition は #3248 を owner として維持し、adapter contract で統合する。
- **FR-098（extensible typed operations）**: 新しい app 機能または Target Project integration は Capability Descriptor と typed adapter を追加して拡張できる。schema version negotiation、unsupported operation refusal、feature detection を備え、PM prompt や UI selector へ operation 名を hard-code しない。
- **FR-099（PM Completion Certificate）**: 実装 agent を完了扱いにする前に、PM は Target Project、Issue/SPEC、Work、branch/worktree、pushed HEAD、verification receipt、PR、merge、Issue terminal state を同一 Work Item / revision / SHA へ join した durable Completion Certificate を取得する。agent の自己申告は evidence の入力に過ぎず、certificate を生成しない。（状態、2026-12-26 に明記：「Completion Certificate」というひとまとまりの証明書は作っていない。課題を閉じてよいかの判断と記録は specs/core/issue-completion-settlement.md が持つ。削除せず明記して残す）
- **FR-100（Acceptance ownership）**: Completion Certificate は Issue/SPEC の全 acceptance criteria と tasks が satisfied / explicitly superseded / out-of-scope-follow-up のいずれかに分類され、未達項目には owner と next action があることを要求する。delivery blocker を follow-up 扱いして close してはならない。（状態、2026-12-26 に明記：「Completion Certificate」というひとまとまりの証明書は作っていない。課題を閉じてよいかの判断と記録は specs/core/issue-completion-settlement.md が持つ。削除せず明記して残す）
- **FR-101（Merge-backed close eligibility）**: 通常の producing Work は、対象 PR が expected base へ merged、merge commit が観測可能、reviewed SHA と verification SHA が対象 lineage に含まれ、Issue/Monitor が terminal へ収束した場合だけ `close_eligible` になる。Draft/open/closed-unmerged/PR なし、dirty worktree、unpushed commit、stale verification、pending review、NeedsHuman は fail-closed である。（状態、2026-12-26 に明記：「Completion Certificate」というひとまとまりの証明書は作っていない。課題を閉じてよいかの判断と記録は specs/core/issue-completion-settlement.md が持つ。削除せず明記して残す）
- **FR-102（Distinct terminal intents）**: `complete-and-close`、`cancel-and-preserve`、`stop-for-retry`、`supersede-and-reassign` を別 operation / receipt とする。未完了 pane を閉じる必要がある場合は明示的な cancel/stop として扱い、完了や merge を偽装しない。
- **FR-103（Fenced peer close）**: PM による peer pane close は CAP-PM-43 の protected command とし、current PmPrincipal、TargetEnvelope、agent session generation、window identity、Completion Certificate revision、Issue Monitor launch identity を mutation 直前に再検証する。stale/foreign/active-tab/cwd/raw-pane-only target は zero-mutation で拒否する。（状態、2026-12-26 に明記：「Completion Certificate」というひとまとまりの証明書は作っていない。課題を閉じてよいかの判断と記録は specs/core/issue-completion-settlement.md が持つ。削除せず明記して残す）
- **FR-104（Atomic lifecycle settlement）**: close acceptance、PTY/session termination、pane removal、Issue Monitor slot release、Work terminal projection、audit receipt は同一 idempotency key で収束する。部分成功時は re-read/reconcile 可能で、同じ close の再送が retry budget 消費、再 queue、二重 terminalization を起こさない。（状態、2026-12-26 に明記：「Completion Certificate」というひとまとまりの証明書は作っていない。課題を閉じてよいかの判断と記録は specs/core/issue-completion-settlement.md が持つ。削除せず明記して残す）
- **FR-105（PM diagnostics and operator visibility）**: PM と user は各 pane について `working` / `handoff_pending` / `verification_pending` / `pr_pending` / `merge_pending` / `close_eligible` / `close_failed` と、未達 gate・evidence URI・next owner を一覧できる。単なる `idle` を完了表示に使わない。（状態、2026-12-26 に明記：「Completion Certificate」というひとまとまりの証明書は作っていない。課題を閉じてよいかの判断と記録は specs/core/issue-completion-settlement.md が持つ。削除せず明記して残す）
- **FR-106（Automatic close policy）**: 自動 close は project policy が明示的に有効で、Completion Certificate が current かつ close gate が全件 PASS の場合だけ許可する。既定は PM が certificate を確認して close を発行する。user confirmation が必要な product/destructive decision は NeedsHuman へ送るが、通常の merge 後 cleanup は確認待ちにしない。（状態、2026-12-26 に明記：「Completion Certificate」というひとまとまりの証明書は作っていない。課題を閉じてよいかの判断と記録は specs/core/issue-completion-settlement.md が持つ。削除せず明記して残す）
- **FR-107（Host/Target parity）**: non-gwt Target Project と gwt self-hosted Target は同じ Completion Certificate / close transaction を使う。gwt repo 固有の branch、test、release rule は Target adapter が提供し、Host control plane に埋め込まない。（状態、2026-12-26 に明記：「Completion Certificate」というひとまとまりの証明書は作っていない。課題を閉じてよいかの判断と記録は specs/core/issue-completion-settlement.md が持つ。削除せず明記して残す）
- **FR-108（Periodic wake、runtime 別 2 段構え）**: （2027-01-02、v53 で (a) を置き換え：PM はどのツールでも、自分では起こす予定を登録しない。gwt が起こす。）周期的な PM 再武装を runtime ごとに提供する。(a) Claude Code PM は harness native スケジューラ（定期 wakeup ジョブ）の登録・失効前再登録を `$gwt-pm` guidance の契約に含める。(b) Codex およびスケジューラを持たない runtime の PM には、gwt daemon が periodic wake を提供する: Monitor enabled かつ（live agent pane が存在 or キューが非空）かつ loop が quiet のとき、signal 差分がなくても daemon の scan tick に同期して既存の PM wake prompt 注入経路（`write_pm_wake_prompt`）を周期発火し、`PmLoopState` を再武装する。wake 後の周回内容（subscribe → reconcile → supervision）は両経路で同一契約とする。（FR-108(b) correction、Issue #3505: GUI-only scheduled driver authority の境界で daemon periodic wake の authority を是正した。）（2026-12-24 補足：common-pm-per-terminal FR-015 のスイッチがオンのときは、signal 差分が無い定期の起こしを行わず、同 FR-026 のとおり、出来事があるときと、課題が動かないまま時間がたったときに起こす）
- **FR-108c（wake prompt の submit 保証）**: periodic wake / signal wake の prompt 注入は、注入で終わらせず **実際に turn が開始されるまでを責務とする**。Claude Code pane ではテキスト直後の CR が改行として扱われ送信されない実測があるため（2026-08-11、gwt 注入の supervision tick がプロンプト行に滞留）、書き込みと submit の間隔確保または submit 確定検知、pane scrollback による送達検証、未送信時の CR 再送（at-least-once）を実装する。送達に失敗した wake は観測可能とし、次 tick で再試行する。runtime 別 submit 意味論は FR-111 と同一契約を用いる。
- **FR-109（Subscribe 不能時の polling fallback）**: （2027-01-02、FR-230 で廃止。PM の周回は購読しない。）`daemon.subscribe` が endpoint 未登録等で失敗しても、PM ループは fresh `issue.monitor.status` による polling で周回契約を継続する。degraded（push 購読不能）であることを PM が観測可能な形で明示し、fallback は #3492 修正後も防御として残す。subscribe 失敗は周回の失敗・park 加速の理由にしない。
- **FR-110（Park 加算の是正）**: （2027-01-02、FR-226 で廃止。ターンの終わりは周回を始めないので、数える物が無い。）park 計数は「未消化の観測が存在しない空周回」のみ加算する。live pane の error / 停滞 / 入力待ち（承認プロンプト等）、needs_human、未報告の milestone が残っている間は park に到達しない。ユーザー発話による全リセットは維持する。Stop hook の継続文言と park 実装の判定基準を一致させる。
- **FR-111（PM 特権の pane メッセージ送達、SPEC-3050 self-only の PM 例外）**: 登録済み PM principal に限り、同一 canonical project 内の agent pane へ TUI 入力としてメッセージを送達できる。SPEC-3050 FR-002/FR-013 の self-only は一般 agent には維持し、PM 送達は FR-081〜086 の Command Plane 経路（protected gate: PmPrincipal / project / session generation / window identity の mutation 直前再検証、bounded delivery + receipt、audit）に載せる。idle pane への指示・Board handoff の告知・停止勧告を人手の代打ちなしで届けることが目的。生の pane.send 開放ではなく、受け手 runtime を選ばない（Claude Code / Codex 両対応の）送達 operation として実装する。送達は runtime 別の submit 意味論を実装しなければならない: **Claude Code TUI はテキスト直後に CR を送ると改行として扱われ submit されない**（2026-08-10 実測）ため、テキスト書き込みと submit の間に十分な間隔を置くか submit 確定を検知し、pane scrollback の確認により送達を検証して未 submit なら CR を再送する at-least-once delivery + 送達 receipt を要求する。Codex TUI はテキストと CR の同時投入で CR が落ちるため、CR は独立した入力として送る。（後続の ACK 規律: Missing UserPromptSubmit ACK は prompt が到着したことも喪失したことも証明しない。delivered は exact receipt でのみ報告し、unconfirmed、unavailable target、no-write refusal を区別する。late exact ACK は target loss 後でも権威を持つ。operation_id による same-operation readback と body を書き換えない bounded submit-only recovery を公開する。Grok adapter へも同じ規律を適用し folder trust は付与しない。）
- **FR-112（Standing mandate の無条件実行、cold start を含む）**: PM は、ユーザーからの個別依頼の有無に関わらず、各周回で standing mandate を実行する。standing mandate は少なくとも (a) queue の意味的優先順位が現状の理解と一致しているかの検査と、不一致なら `issue.monitor.priority.set` / `priority.move` による是正、(b) backlog curation（duplicate fold、obsolete close、scope/AC 補正、label 整合）、(c) 実行中 launch の supervision、(d) 会話で判明した作業の Issue 分解・登録を含む。**PM は standing mandate に属する作業について、実行するかどうかをユーザーに問うてはならない。** ユーザーに提示してよいのは、不可逆な判断、product 判断、NeedsHuman、および実行済み作業の報告に限る。初回周回（signal 差分ゼロの cold start）でも standing mandate は同一に適用され、「差分が無い」は待機の理由にならない。選択肢メニューを提示して停止する応答は本要件の違反として扱う。
- **FR-113**: （2026-08-10 訂正により置き換え）当初「PM の自律実行が GUI 操作に依存しない」として guidance と gwtd 実装の矛盾を同定したが、これは古い checkout と installed binary での観測に基づく誤った同定だった。真因は project store 分裂（#3466）であり、正本は FR-115 / FR-116 である。
- **FR-114（Windows における subscribe 不能の恒常化）**: 実測（2026-08-10、Windows 11 / gwtd 9.75.1）で `daemon.subscribe` は `not implemented on this platform; subscribe support requires Unix domain sockets.` を返す。これは #3492（endpoint が worktree-hash 単位で PM worktree から不達）とは別原因の**プラットフォーム未実装**であり、#3492 を修正しても Windows PM は push 購読を得られない。したがって FR-109 の polling fallback は Windows では暫定回避ではなく**恒常的な主経路**であり、FR-108(b) の daemon periodic wake も Unix domain socket に依存しない経路で成立させる必要がある。Windows PM が degraded 表示のまま周回契約を完全に履行できることを受け入れ条件に含める。（2026-12-26 置き換え）Windows でも named pipe で購読できるようになり、「購読できない」という前提は無くなった。後継は specs/core/runtime-daemon.md。購読が切れた時に polling で周回を続けることは、どの OS でも今も求める。
- **FR-115（PM の store identity 一致、#3466 の PM 面）**: PM worktree（`<project-dir>/pm/worktree`）を cwd として解決される project store は、その PM worktree を materialize した GUI project の store と一致しなければならない。一致しない限り、PM の `issue.monitor.*` 書き込みは phantom store に落ちて **`ok: true` を返しながら no-op** になり、`pm.status` は登録済み PM を未登録と判定し、FR-008/FR-009 の PM 特権と FR-035 の priority mutation が原理的に成立しない。実測（2026-08-10）: GUI project `E:\gwt` は store `b8d5d05785b7db64`、PM worktree cwd 解決は store `99a8660247f5bc49`。前者は `enabled: true` / `autonomous_mode: true` / `has_launch_profile: true` / queue 66、後者は `enabled: false` / queue 79。PM はこの分裂に気づかず「Monitor 無効のため 1 件も起動できない」と誤報告した。store 同定の不一致は成功応答を返さず fail closed にするか、canonical store へ正規化すること。（補足、原典「2026-08-13 Corrective Traceability — Issue #3550 / #3538」の文面: This is an implementation correction to the existing FR-081–086, FR-108c, FR-111, FR-115, and FR-116 contracts, not a new product requirement:）
- **FR-116（PM 操作の既定 project scope）**: PM は `project_root` を省略した場合でも常に GUI project の canonical store を対象にしなければならない。cwd 由来の暗黙解決に依存する現状は、PM が毎回 `project_root` を明示しない限り silent no-op を生む。PM guidance 側にも「`project_root` を明示する」暫定契約を記述し、FR-115 解消後に不要化する。
- **FR-117（Exact-first unique live sibling resolution）**: Unix の `daemon.subscribe` は caller scope の exact endpoint を最優先する。exact endpoint が存在しない、または endpoint の owner process が明確に dead である場合に限り、同じ `repo_hash` の daemon directory を探索してよい。candidate は同じ target、現行 protocol、整合する metadata path、live owner process、および Unix socket transport を満たすものだけとし、利用可能 candidate がちょうど 1 件の場合だけその endpoint 自身の scope / auth token で接続する。0 件または複数件なら fail closed とし、timestamp、PID の大小、directory order などで任意選択してはならない。exact endpoint の live protocol mismatch、live scope mismatch、malformed / unreadable metadata、または unsupported transport は sibling fallback で隠さず fail closed にする。dead / incompatible sibling metadata は candidate から除外し、unreadable sibling evidence は安全側に失敗させる。cross-repository / cross-target routing は禁止する。
- **FR-118（Secret-free routing diagnostics and recovery）**: 解決失敗は requested exact scope / endpoint path、exact 判定、same-repository scan の candidate count と rejection category、次の安全な操作を secret-free に表示する。no-daemon は caller scope で daemon を起動するか daemon owner worktree から再実行できること、ambiguity は診断に示した owner worktree のいずれかから exact subscribe を再実行できることを案内する。既存の endpoint JSON や無関係な sibling registration を resolver が削除・上書きしてはならない。
- **FR-119（Grok PM eligibility）**: `grok` は既存の Claude-compatible managed asset target を解決できる場合、PM launch agent として許可されなければならない（MUST）。既定は `claude` のままで、unsupported agents は引き続き fail closed または既存の corrupted/newer-profile recovery contract の下でのみ fallback する。
- **FR-120（Full PM profile fidelity）**: PM settings は agent、free-text model、reasoning effort を一緒に公開・永続化しなければならない（MUST）。Grok PM launch は non-empty model/reasoning を generic launch builder へ map し、最終的に Grok `--model` / `--effort` へ渡さなければならない。Empty values は provider defaults を保持する。
- **FR-121（Pending/restart truthfulness）**: PM status は configured と running の agent/model/reasoning を区別し、pending-restart indicator が全ての profile delta をカバーしなければならない（MUST）。profile の編集は live PM を mutate してはならず、明示的に確認された restart だけが apply boundary である。
- **FR-122（Managed contract reuse）**: Grok 向け PM worktree refresh は既存の `.claude/skills/gwt-pm/SKILL.md`、coordination guidance、Claude-compatible hook/settings files を preserve-tracked semantics で materialize しなければならない（MUST）。duplicate `.grok` PM skill body、implicit `--trust`、provider-specific PM operating contract を導入してはならない。
- **FR-123（Cross-platform launch_now delivery truthfulness）**: Priority persistence と immediate scan delivery は別々の outcome として報告しなければならない（MUST）。`scan_requested: true` と `scan_delivery: "immediate"` は、live Monitor authority が新しい project-scoped scan を受理したことを意味する。受理する authority が無い場合、operation は `scan_requested: false`、`scan_delivery: "unavailable"`、stable diagnostic を返さなければならない。acknowledged scheduler reservation なしに `next-scheduled-scan` を返してはならない（MUST NOT）。
- **FR-124（Windows PM launch continuity）**: Windows で live gwt GUI と valid pane capability がある場合、PM `issue.monitor.launch_now` は Unix daemon なしに GUI-owned Monitor worker へ到達しなければならない（MUST）。request は server-derived project identity を使い、既存 authority fence と project single-flight invariant を保持し、claim/slot/materialization/deduplication は SPEC #3165 に委ねる。GUI absence、invalid/stale capability、disabled Monitor、missing project tab、already in-flight scan、enqueue failure は typed unavailable として fail closed し、将来の delivery を含意してはならない。
- **FR-125（Safe integration-base refresh）**: canonical PM detached worktree は、fresh spawn、resume、explicit restart が process を開始する前に `origin/develop` から refresh しなければならない（MUST）。resident-loop の completed-turn → next-turn と quiet-periodic-wake boundaries でも同様である。各 attempt は `origin` を fetch し、その fetch の後に target commit を解決し、PM worktree が detached で安全に置換可能であることを検証し、branch ref を動かさず detached HEAD を re-point し、次の turn の前に managed hooks と `gwt-pm` guidance を再 materialize しなければならない。以前の attempt が観測した SHA を後の fetch/CAS expectation として再利用してはならない。UserPromptSubmit からその turn が Stop に達するまで、tool execution 中、および live PM pane を merely focusing している間は、HEAD/index/worktree bytes を変更してはならない。（Pre-turn boundary clarification、2026-08-29、原典の文面: A gwt-managed `UserPromptSubmit` hook has a pre-turn refresh phase. The active PM turn begins only after that phase returns. Human prompts and gwt-injected quiet/periodic wake prompts MUST pass through the same pre-turn refresh phase. From completion of that phase through the corresponding `Stop`, and while merely focusing a live PM pane, HEAD, index, and worktree bytes MUST NOT change. A completed `Stop` MAY refresh after the active turn has ended and before it returns a resident-loop continuation. Process start, resume, and explicit restart MUST refresh before spawning the PM process. These process, completed-Stop, and pre-turn phases are the only refresh authorities. `pm_wake_loop_is_quiet` and timestamp heuristics are prompt-eligibility signals only. They MUST NOT authorize fetch, re-point, or managed-asset mutation. AppRuntime wake handling MUST only select/inject the next prompt; it MUST NOT synchronously fetch on the GUI event thread. Detached re-point MUST be non-forcing. Unknown tracked/index changes and detached-only commits MUST be rejected before mutation; untracked or ignored output MAY remain when Git can safely preserve it, and a target collision MUST fail without discarding bytes. A legacy allowlist name is not sufficient proof of PM scratch. A clean tracked file at the same path MUST remain in the worktree. Migration is limited to a locally changed, untracked, or ignored legacy scratch instance and removes the source only after durable preservation. Collision preservation、2026-09-10、原典の文面: Before re-pointing, identify incoming tracked paths that collide with existing local gwt-owned skills/commands or Work history. Ignore/exclude status alone is not ownership proof. Serialize preservation, displacement, re-point, and managed regeneration with the existing managed-assets writer lock, inside the PM refresh boundary. Reuse the canonical managed namespace definition. Keep non-forcing Git checkout and all branch, tracked-user-change, detached-only-commit, and unknown-file protections. Transaction outcome、2026-09-10、原典の文面: Successful refresh regenerates managed assets before the next turn and retains any displaced original evidence under project-state. A failed re-point restores displaced files; regeneration failure restores the prior HEAD/assets where safely possible. Never overwrite a concurrent unexpected file during recovery; retain the backup and report the recovery location if restoration cannot safely complete.）
- **FR-126（Truthful code-freshness state）**: 全ての refresh attempt は、既存 session-record `stale_hint` とは独立に、typed PM code-freshness snapshot を project-state の下へ durably 記録しなければならない（MUST）。snapshot は `fresh`、`stale`、`unknown` を区別し、base ref、observed HEAD と target SHA（利用可能な場合）、optional behind count、target observation が fresh / cached / unavailable のいずれか、check time、stable failure stage/reason を記録する。fetch、inspect、re-point、managed assets refresh ができない場合、PM は prior/local HEAD で継続してよいが、`pm.status`、launch/intent context、resident-loop instructions は同じ snapshot を公開しなければならない。PM は stale/unknown state を直ちに報告し、freshness が戻るまで code-derived behavior を current と表現してはならない。cached tracking ref 由来の behind count は cached と label し、利用不能な evidence は unknown と報告する。（Classified diagnostics、2026-09-10、原典の文面: Freshness failure reasons distinguish gwt-managed artifacts, durable Work history and user-owned/unknown changes, with bounded examples and counts instead of the complete Git collision-path dump. Ignored status may annotate the diagnosis but must not grant permission to discard bytes. Existing pm.status and retry-at-safe-boundary operations remain the observation and recovery route.）
- **FR-127（External PM scratch and data-safe cleanup）**: The canonical PM scratch root MUST be `<gwt-project-dir>/project-state/pm-scratch/`, exposed to the PM launch as `GWT_PM_SCRATCH_DIR` and required by the generated `gwt-pm` guidance. PM-specific instructions override generic `tasks/todo.md` tracking for the resident PM; the PM MUST NOT write session notes under its worktree. At a safe boundary, known legacy scratch (`tasks/todo.md`, `tasks/pm-notes.md`, and root `pm-notes.md`) MUST be copied or moved to the external root and removed from the worktree only after durable preservation. Destination conflict or migration failure MUST preserve the source and produce typed stale state. PM cleanup MAY treat successfully migrated scratch and proven user-free generated hook configs as disposable, but unknown tracked/untracked/ignored files, user-edited hook configs, and detached-only commits MUST remain fail-closed local work and block destructive refresh/removal.（Durable history preservation、2026-09-10、原典の文面: Work event logs and shards are durable evidence, never disposable generated files. Preserve complete original bytes outside the worktree; preserve local event records in the existing reader-visible immutable bucket shard store before displacing a colliding legacy source. Preserve unknown event kinds and additive fields without typed reserialization. Validate identity, file shape and symlink boundaries. A conflicting payload for the same event ID, failed backup, malformed source, or unsafe target must leave the old source and HEAD intact and report a recoverable stale state.）
- **FR-128（Operation-body PM authority and exact target）**: `issue.monitor.stop`, `issue.monitor.failover`, and `issue.monitor.recover` MUST resolve the canonical project root first and MUST authorize only the ambient Session that exactly matches that project's durable PM registration. Authorization MUST hold a durable PM-registration generation stable under the PM prefs lock while acquiring the Issue Monitor prefs lock; the global lock order is PM prefs → Issue Monitor prefs. An ordinary agent, missing Session, replaced registration, foreign project, ambiguous root, or lock-order/race failure MUST be rejected before Issue Monitor state changes. Receipts MUST bind both Session and registration generation. Authorized callers MUST still supply the exact control target, including launch generation. Claim, claim owner, delivery, materializer window, launched window, generation, and launch-profile snapshot MUST be persisted across the delivery ACK so a short-lived `gwtd` process and daemon status expose the same actionable identity. Missing or stale generation, claim, delivery, or required window is a mismatch, not a wildcard, and MUST produce zero Issue Monitor mutation. Control-window comparison MUST be byte-exact; the general bare/qualified compatibility matcher MUST NOT make a bare target equal a qualified persisted window. Legacy launched prefs map to generation 0 and expose only proven fields. Stop/failover MAY control generation 0 under the same exact-window and cleanup-proof rules; recover without a proven source profile MUST fail `source_profile_unavailable`. Status MUST report per-action `control_ready` and a stable degraded reason instead of fabricating missing identity/profile facts.（2026-12-26 置き換え）`issue.monitor.recover` は作らず、起動の無い行は `scheduler.requeue`、起動の残っている行は `scheduler.stop` か `scheduler.failover` で戻す。停止と移し替えは、窓を理由に断らない。断るのは、起動がもう無い時、違う占有を名指した時、違う配達を名指したか、まだ受け取りの無い配達を書かなかった時だけとする。後継は specs/core/execution-gate-removal.md の FR-005。登録済みの PM だけが行えること、断った時に何も変えないことは今も同じ。
- **FR-129（Durable reason, receipt, and replay）**: 全ての authorized successful control request は、operation ID、action、actor Session、Issue number、target fingerprint、non-empty reason、timestamps、outcome を持つ bounded PM control receipt を atomic に永続化しなければならない（MUST）。同じ operation ID と同じ fingerprint の replay は、bounded receipt が保持されている間、transition を二重適用せず prior result を返さなければならない。保持中の ID を異なる input で再利用すると fail closed。Eviction が明示的な replay horizon を定義するが、evicted request は exact target identity が live でないため旧 generation を mutate できない。新しい PM guidance は operation IDs を送らなければならない。省略した既存 stop/failover callers は生成された non-replayable legacy receipt ID を受け取り wire-compatible のままである。receipts のない旧 prefs は変更なく load される。`issue.monitor.status` は最新 receipt/reason を audit projection と、存在する場合は affected inbox row の双方へ公開しなければならない。Receipt storage は fixed maximum を持ち、bound が non-evictable pending records だけで占有されている場合、admission は mutation なしに fail する。
- **FR-130（Teardown-fenced stalled recovery）**: `issue.monitor.recover` は effect authority を revoke し、launch-generation watermark を進め、local active slot を解放し、fresh Session を要求し、retry budget を保持し、recovery pending を atomic に記録しなければならない（MUST）。exact old GitHub claim は process teardown が pending の間 owned / renewed のままで、旧 pane が生きている間に別 host が takeover できないようにする。exact teardown settlement の後にのみ、Monitor は durable exact-claim ReleaseClaim effect を準備できる。launched または claimed-materializing な Issue は、exact old window close/materializer failure と exact old-claim release の双方が pending record を settle するまで runnable queue へ再入してはならない。materializer に未 claim の durable delivery は teardown settled を直ちに mark してよいが、confirmed remote claim は queueing の前に解放されなければならない。claimed delivery は常に pane/materializer fenced である。durable materializer/claim proof のない generation-0 direct launch は identity-incomplete であり immediate fast path ではない。status target は存在する場合に exact materializer window と settlement prerequisites を公開しなければならない。Late Launched/LaunchFailed/AgentFailed/Heartbeat/WindowClosed messages は generation と exact source identity を運ばなければならない。durable per-Issue `revoked_through_generation` 以下の messages は一致する prerequisite を settle するか無視されるだけで、active authority や successor liveness を復元してはならない。Per-Issue generation counters と revocation watermarks は receipt eviction から独立し、stale daemon/GUI rebase を永久に dominate する。Settlement は Issue を priority head に置き immediate scan を要求しなければならず、その scan の delivery failure は durable queued state を intact に残さなければならない。`failover` は request 時点で選択された saved provider/profile を snapshot して同じ teardown fence を使わなければならない。`recover` は old launch profile を snapshot しなければならない。per-Issue snapshot は pending→queue→delivery を生き延びて正確に 1 回だけ消費され、concurrent global profile edit が受理済み restart intent を変えることはない。全ての成功した revocation（`stop` を含む）は teardown の間 old claim を保持し、その後 exact old-claim release を journal しなければならない。`stop` は直ちに terminal/held となり、遅延した old-window close を non-requeueing にし、その receipt は release が settle するまで teardown/claim-cleanup prerequisites を公開する。Recovery pending は queue quarantine であり、ordinary scans、priority changes、launch-now requests、stale-launch expiry、daemon/GUI rebases は exact settlement の前に Issue を runnable にしてはならない。（補足、原典「2026-08-15 Corrective Addendum: Issue #3578 — PM safe stop and stalled recovery」の「Classification and decision」の文面: FR-130 also narrows FR-066 for one exact case: `WindowClosed` matching a pending Monitor-owned control is teardown acknowledgement and consumes no attempt/backoff; all unrelated closes retain FR-066 bounded-retry behavior. A returned exact `pane.close` target is valid only after the control transaction revoked that generation. Raw close remains invalid as a substitute for stop/failover/recover. T-080/T-081/T-092 remain historical evidence for parsing, exact refusal, and fresh-session behavior, but not current evidence for the single-live-agent invariant. Phase 9 traceability therefore uses T251/T255/T257 for current failover generation/fence evidence; T-084 remains an optional live smoke only when it exercises the Phase 24 settlement contract.）（2026-12-26 置き換え）`issue.monitor.recover` は作らない。後継は `scheduler.requeue`、`scheduler.stop`、`scheduler.failover` と、窓を理由に断らない specs/core/execution-gate-removal.md の FR-005。同じ課題を 2 つ動かさないことは今も求める。
- **FR-131（Exact absence reconciliation）**: `issue.monitor.control.reconcile` は、pending operation ID + revoked generation について registered PM が利用できなければならない（MUST）。canonical project tab を所有する AppRuntime から server-authored runtime-inventory proof を取得しなければならない。その proof は project key、monotonic inventory revision、exact source window/materializer identity、observed presence/absence、observation time を bind する。失われた close/failure acknowledgement を settle してよいのは、その proof が control admission revision より新しい revision で absence を示す場合のみである。Caller-supplied absence、persisted workspace file 単独、generic `pane.list` rendering は proof ではない。Runtime inventory が unavailable、ambiguous、stale、または exact source の存在を示す場合、pending state は変更しない。同じ proof path は通常の AppRuntime reconciliation 中にも走るべきで（SHOULD）、失われた event が manual polling を要求しないようにする。Timeout inference 単独では teardown を settle してはならない（MUST never）。（2026-12-26 置き換え）`issue.monitor.control.reconcile` は作らない。窓が消えた起動の枠は、gwt が決まった間隔の照らし合わせで返す。PM が手で返す時は `scheduler.release_idle` を使う。時間が過ぎただけで片付いたとしないことは今も同じ。
- **FR-132（Project Manager Settings surface）**: GUI は active project について English `Project Manager` tab を Settings に提供しなければならない（MUST）。既存の project-scoped PM snapshot と mutation path を通じて `auto_start`、agent、model、`loop_interval_secs` を編集しなければならない。欠けた interval は effective default 60 秒として表示・永続化し、受理値は 10 秒以上の整数でなければならない。10 未満の値は `pm-settings.json` を mutate せずに拒否し、shared editor は English inline error を表示しなければならない。有効な interval write は atomic で、稼働中 PM を restart も unregister もせず、その次の Stop-gate / quiet-wake eligibility evaluation に影響しなければならない。rail gear と command-palette entry はこの Settings tab へ route し、第二の editing overlay を残してはならない。Settings は全 PM entry point と同じ PM editor controller、status snapshot、validation、event construction を再利用しなければならない。UI は dark / light 両 themes で Operator Design System tokens と共有 Settings primitives を使わなければならない。
- **FR-133（PM responsibility boundary）**: guidance は次の3分類を明示する。 1. PM が単独実行できる standing mandate は Issue の検索・登録・curation、semantic priority、Monitor 経由の launch 指示、Board 応答、pane の read-only 観測、NeedsHuman 提示である。 2. installed binary の差し替え、他 PR に影響する CI cancel/rerun、user environment file の移動・削除、PM の no-code boundary を変更する例外は、対象と効果を特定した explicit user approval を要する。approval は既存 gate を迂回せず、production/test code の実編集は引き続き execution owner へ委譲する。 3. raw `pane.send`、Issue Monitor state file の直接編集、review verdict、acceptance snapshot 改変、scrollback を指示チャネルとして使うことは常に禁止する。 Blocked agent の deputy PR/ref 操作は、fresh owner/target/revision、releasable slice、verification/user-verification gate、canonical typed operation、before/after の Board audit が揃う場合だけ許可する。raw `git` / `gh` で authority を迂回しない。（原典 FR-133 の分類本文どおり。PM が自律実行するもの、ユーザー判断を求めるもの、機構側に委ねるものの境界）。
- **FR-134（fresh evidence and truthful reporting）**: branch、PR、process、Monitor 状態の停滞・完了・close 判断は当該 reconcile cycle で取得した値だけを根拠にする。過去値は cached/stale と明示し、Observed / Inferred / Unknown を区別する。観測していない因果を断定せず、誤報告が判明した場合は次の発言で元の主張と訂正内容を明示する。
- **FR-135（every-cycle Board read）**: 毎 cycle、`board.show` の project-wide snapshot を scrollback より先に読み、前回 cursor 後の `blocked` / `handoff` / `decision` は全文、active owner の `status` は本文まで読む。件数確認や grep だけを読了としない。cursor は全文読了後だけ PM session notes または外部 scratch に observation-only watermark として保存し、FR-041 の effect idempotency SOT にしない。cursor が欠落または保持窓外なら可視 Board 全体を読み、fresh Monitor snapshot と突合する。
- **FR-136（close preflight）**: live Monitor launch に対する bare `pane.close`、`issue.monitor.stop`、`issue.monitor.failover` の直前に、同一周回の exact Monitor control target と owner の最新 Board 本文を確認する。直近の生存・approval wait・CI wait・provider wait を「残置」と推測して bare close しない。successful canonical lifecycle operation が `stopped_window_id` / `stale_window_id` などの inert pane ID を返した場合は、operation result と fresh `pane.list` で exact pane の存在を照合してから close し、remove / replace 済みの Monitor target を再解決して replacement launch を誤選択しない。stop / failover preflight で同一周回に読んだ Board 本文は再利用できるが、requeue 後など未読の場合は close 前に owner の最新 Board 本文を全文読了し、liveness guard を維持する。explicit stop intent または FR-066 の診断・非常用 close を行う場合は、理由、Observed evidence、operation identity、結果を Board に記録する。Board 投稿は mutation authority ではなく、exact typed operation の authority 検証を維持する。
- **FR-137（every-cycle terminal inventory）**: resident loop は毎周回 terminal pane candidate を列挙し、exact pane identity を owner Work と相関する。`stopped` / `error` は調査候補、delivery-settled `idle` は収束候補であり、runtime state 単独で close を許可しない。
- **FR-138（fail-closed diagnostic retention）**: 未読 error、未記録の失敗理由、未確定 recovery、`needs_human` 裁定に必要な evidence、または owner identity が不明な pane は保持する。close eligibility は診断と disposition が durable に記録された後にのみ成立する。
- **FR-139（delivery reconciliation before cleanup）**: close 前に fresh Issue / ECR と authoritative delivery evidence を照合し、未配信または不明な作業は recovery / requeue へ接続する。delivery settlement が clear でない pane を残骸として扱わない。
- **FR-140（exact cleanup and disposition）**: close は FR-136 の preflight を継承し、canonical lifecycle operation が返した target または fresh inventory で inert/unbound と確認した exact pane に限定する。各周回は pane、owner、delivery/diagnostic state、disposition と operation receipt を digest へ残す。
- **FR-141（explicit project-scoped daemon subscription）**: `daemon.subscribe` は optional `params.project_root` を command model と runtime scope resolution に保持する。明示時は canonical existing directory を requested root とし、省略時だけ caller cwd を使う。requested scope 以降は FR-117 / Issue #3492 の exact-first、unique live same-repo sibling、multiple-candidate fail-closed、endpoint scope/token handshake を再利用する。invalid root または未知 parameter を cwd fallback で成功させない。
- **FR-142（server-authoritative project-store provenance）**: Issue Monitor daemon event は既存 `{source_pid,event,payload}` と同じ outer payload 階層に additive な `project_store` を含める。`project_store` は既存 operation envelope schema を再利用し、request text ではなく actual publishing daemon scope から構築する。legacy payload の decode compatibility は維持し、新 provenance を runtime consumer まで透過する。
- **FR-143（subscribe/status semantic parity）**: status event は actual source store の atomic live projection を表し、同じ project root の fresh `issue.monitor.status` と AS-PM-SUBSCRIBE-SCOPE-001 の field mapping で意味的一致する。broadcast が lossy であるため、PM の subscribe 後 fresh reconcile 契約は変更しない。
- **FR-145（bounded foreground execution）**: resident PM は short read 以外の gwtd operation を foreground 実行しない。short read には operation 内部 timeout とは別の外側 wall-clock deadline 10 秒以下を必須とし、PM 本体の turn を 10 秒超占有させない。read-only でも既知の遅延、複数 target の反復、または一度 deadline 到達済みなら short read に戻さない。（FR-155 により外側上限は 5 秒へ改訂された。）
- **FR-146（detached ownership and notification collection）**: 長時間・hang-risk operation は background job または 1 体の in-session subagent task が所有する。PM は pending operation key を外部 scratch に記録し、同期 poll や同一操作の直接再実行を行わず、harness の task-completion notification から結果を回収する。通知受信後は fresh status / receipt / target readback と突合し、stale task result 単独で mutation や完了を主張しない。background / subagent capability が無い場合は長時間操作を foreground 化せず、bounded polling fallback で cycle を継続する。
- **FR-147（retry and outcome-unknown discipline）**: read の retry は 5 秒以上の backoff 後、同一 cycle で最大 1 回かつ detached path に限定する。mutation の timeout、transport loss、unverified receipt は outcome unknown として blind retry を禁止し、authoritative readback で未適用を確認する。operation ID / receipt がある操作は同じ identity を維持し、新しい effect として再発行しない。pending key は通知と readback が収束した時だけ解放する。delegated subagent は PM の production / Work lifecycle boundary を継承し、`workspace.*`、`build.*`、`execution.*`、`verify.*`、`pr.*` を root PM の Session authority で代行しない。
- **FR-148（canonical injection parity）**: full policy は `crates/gwt-skills/src/pm_guidance.rs` の canonical English guidance が所有する。delta wake、periodic wake、Stop-gate continuation は `pm_registry` の単一 shared clause を verbatim に使い、個別の timeout / retry 文言を複製しない。section-local contract tests、wake/Stop tests、generated materialization parity test が 4 経路を固定する。
- **FR-149（window-title concise reporting）**: PM の user-facing report は window title を対象 identity とし、pane/window ID 単独の言及を禁止する。既定 3〜6 行とし、追加証拠は durable artifact へ分離する。
- **FR-150（unresolved wait recurrence）**: 未解消待ちは毎 resident cycle 再掲する。`waiting` episode の bounded read / secret redaction / human-only resolution は保持するが、report-once suppression は廃止する。判断待ちは question / recommendation with rationale / copy-paste answer の 3 点セットを必須とする。（報告頻度については 2026-11-01 RPT が本要件に優先する範囲がある。振る舞い節の RPT 要約を参照。）
- **FR-151（cycle-driving invariant）**: resident cycle は stalled-item inventory を作り、最低 1 件を前進させる。全カテゴリが空のときだけ conditional-reporting clause に従い無出力終了できる。（同上、RPT の優先範囲あり。）
- **FR-152（registration readiness）**: 新規 work intake は registration 前に primary implementation research、duplicate search、verifiable AC、decision branch と推奨 default を揃える。既存 Issue #3796 の bounded sub-agent intake contract を再利用し、別経路を作らない。
- **FR-153（canonical guidance ownership）**: full policy は `crates/gwt-skills/src/pm_guidance.rs` の English guidance が所有し、既存 generator で Claude/Codex mirror を同一生成する。
- **FR-154（Stop-cycle reminder）**: （2027-01-02、FR-226 で改訂。Stop ではなく、周回を頼む呼びかけと一緒に渡す。）`crates/gwt/src/cli/hook/pm_loop_stop_check.rs` の continuation は stalled-item inventory、最低 1 件の前進、未解消待ちの再掲要点を毎 cycle 注入する。`PM_CYCLE_REPORTING_CLAUSE` と `PM_GWTD_EXECUTION_CLAUSE` は変更・複製しない。（FR-158 が 5 秒 corrective update に限り本要件の非変更制約を改訂する。）
- **FR-155（five-second foreground ceiling）**: FR-145 と AS-PM-GWTD-FOREGROUND-001 の 10 秒上限を 5 秒上限へ改訂する。resident PM が直接所有する short read はすべて外側 5 秒 deadline を持ち、既知の long/hang-risk operation は direct path に戻さない。（2027-01-02、FR-230 で一部改訂：`pm.round` だけは 30 秒を上限とする。）
- **FR-156（cadence/budget separation）**: `PmSettings.loop_interval_secs` は wake / Stop floor の scheduling cadence だけを表す。operation timeout、foreground deadline、retry backoff の authority として再利用してはならない。resident subscribe timeout は独立した 5 秒上限を持つ。
- **FR-157（nonblocking subscribe and snapshot recovery）**: （2027-01-02、FR-230 で廃止。取りこぼしは次の周回の読み取りに出る。）resident cycle は bounded `daemon.subscribe` を background で最大 5 秒起動できるが、その完了を await / synchronous poll してはならない。起動直後に fresh authoritative snapshots を読み、stream event の欠落・遅延は current/next cycle の snapshot で回収する。background capability が無い場合は subscribe を foreground 化せず snapshot path を続行する。
- **FR-158（canonical injection parity）**: full policy は `crates/gwt-skills/src/pm_guidance.rs`、短い wake policy は `pm_registry` の shared clause、Stop-specific command は `pm_loop_stop_check` が所有する。Phase 30 FR-154 の `PM_GWTD_EXECUTION_CLAUSE` 非変更制約は、5 秒への corrective update に限り本要件が改訂する。個別経路へ別の deadline policy を複製せず、section-local / wake / Stop / materialization tests で parity を固定する。
- **FR-159**: authenticated human PM turn の既判定・source id を再利用して要望/変更/不具合を自動 capture する。質問/雑談/自動 tick は実行 Task へ変換しない。PM 回答/Reports 投稿前の capacity・停止でも受理済み入力が失われないよう、原文 source と pending intake を先に永続化し、次の PM で冪等に Task 化を再開する。未処理/失敗を Task 0 件と偽らない。（前提契約: 登録済み PM は現在の登録 Session の既 native reader が Ready として識別した bounded window の人間入力を ID 一覧・指定単件で読み、会話 ID・メッセージ ID・本文 SHA256 を指定して未分類 pending source へ保存できる。本文・provider・actor・source id・authority・path は server 側で解決し、caller が原文や権限を指定しない。provider/native 会話/message 由来の stable identity で、同文別 turn は別 source、resume/再試行は同 source となり、分類済み source を再 pending へ戻さない。選択後の別会話・同 ID 本文変更・未到着/表示 window 外・non-Ready/foreign/交代 PM は拒否し、既状態を変更しない。内部通知/tool/明示非 human origin は人間入力にしない。保存不明/CAS は既 typed 診断と read/同 request 再試行を保持する。）
- **FR-160**: 原依頼/source id・原文は不変。Task は stable id、parent、短い title、purpose、完了条件、状態、関連 source/goal/Issue、担当/待ち理由と次 action を持つ。1 依頼対多 task、多 task 対同 Issue、Issue 未登録を許容し、リンクは実行権限と区別する。（2026-12-25 補足：Task は PM の手元の依頼の記録であり、作業の単位でもテーマでもない。作業の単位は GitHub の Issue、それを束ねるテーマも GitHub の Issue である（specs/gui/theme-management.md））
- **FR-161**: 必要に応じて子 Task を作る。親の完了は子の完了だけで自動成立せず、元の依頼の達成確認・完了理由/根拠を必要とする。子追加/条件訂正後の旧完了判定は新 revision へ自動転用しない。取り消した子は、親の完了を止めない。親は、取消の後の再評価と新しい根拠があれば完了にできる。
- **FR-162**: PM は完了条件を確認して check でき、ユーザーも保存された Task 状態を変更/訂正できる。完了・解除・訂正・取消・関連変更は actor/time/reason と適用対象 revision、参照根拠を保持する。取消は達成完了ではない。
- **FR-163**: check 解除は未完了＋PM 再評価待ちへ移し、PM が新しい確認結果と必要作業の判断を保存するまで再 check しない。旧 completion evidence は履歴として残し、そのまま現在の完了認定へ使わない。必要作業判断だけでは Issue を自動再起動しない。
- **FR-164**: PM 主画面を Tasks 中心とし、会話と同時に確認できる。短い title/checkbox/子進捗/担当/状態/待ちを一覧へ、原文/条件/証拠/変更履歴を詳細へ置く。Reports は履歴として到達可能なまま残す。未完了が既定、完了/取消は参照できる。（一部置き換え、2026-12-25 に明記：PM の専用の画面は、ホームに替わった。ホームは「すべて」（全体の PM との会話）、「チャンネル」（プロジェクト）、「セッション」（作業）の 3 つからなる（オーナー決定 2026-12-24。specs/gui/pm-conversation-home.md。2026-12-25 の決定で、ホームは全体の PM との 1 本のチャットになり、プロジェクトとタスクは左の案内に移った。同 FR-023）。依頼の記録（Task）を主の画面の中心に置く部分は廃止済み。記録そのもの（FR-159〜FR-163・FR-165〜FR-171）は、PM が頼まれたことを忘れないための記録として有効。削除せず明記して残す）（2026-12-27 補足：記録を見て直す所は、プロジェクトの「タスク」の画面。specs/gui/issue-window-sole-work-surface.md FR-083〜FR-085）
- **FR-165**: 過去の未完了・完了未確認依頼だけをPMが整理して取り込む。MVVM/Agent改善等の目的、既sourceid・原文・goal/Issueリンクを保ち、同じ取込みを再実行しても重複しない。取込みpolicy版や再試行keyが変わってもsourceid↔Taskのstable関係を維持し、同sourceを再作成しない。完了不明を完了扱いせず、根拠付き既完了は対象外。元履歴は変更/削除しない。
- **FR-166**: Task/pending intake/audit は端末内 project に永続保存し、PM 再起動・モデル/provider 変更・再接続でも保持する。project 境界を越えた読書きや共有は行わない。端末間共有は v2 以降の独立拡張。
- **FR-167**: revision/CAS、idempotency と typed refusal を用い、古い操作/遅延応答・重複 capture/取込み・並行更新で最新条件や check 解除を上書きしない。保存失敗は成功 ACK/表示にせず、既知の旧状態と未適用/再試行方法を正直に示す。recoverable pending から再処理可能にする。
- **FR-168**: PMが実際に継続方針と分類した有効な指示だけを（日本語、性能別端末等）同一覧に「継続方針」badge付きで表示し、達成Taskのcheckbox/完了率とは分離する。Task操作で方針を無効化/完了しない。superseded_by=nullやkind=standingだけを判定に用いず、PMの継続方針分類と理由auditを必要とする。終わりのある要望は原recordがstandingでもTaskへ分類し、原文と分類理由を保持する。superseded/取消済み方針の表示は既instruction規則に従う。（2026-12-26 補足：人が設定の画面で指示を足す・取り下げる操作と、すべてのプロジェクトに効く指示は、specs/core/settings-and-profiles.md の FR-040）
- **FR-169**: checkbox は Task 追跡状態だけを変更する。Issue/PR/Work/Monitor/CI/承認/permission を変更しない。PM mutation は既 registered PM、UI は対象 project の authenticated human 操作として actor をサーバーが確定し、caller 申告 actor で権限を作らない。
- **FR-170**: MVVM 共有 model/versioned projection・selector/差分/再同期・既 bounded 読取/描画 pattern を再利用する。新外部依存、独自全件 polling、巨大原文の毎 frame 再描画、新 GC 重作業を追加しない。既 project の性能/容量予算と品質 gate を維持し、新しい緩い閾値を仮定しない。
- **FR-171**: PM は起動・新しい人間依頼・各 resident cycle で未完 Task/再評価待ち/継続方針を照合し、目的・優先度・関連 Issue から次 action/owner 進捗/待ち理由を更新する。一時復旧を原目的達成へ置換しない。Task 読取不能は degraded として未解決/回復対象を保持し、0 件/完了としない。checkbox から Monitor 起動や gate 変更は行わず、既権限による判断へ接続する。
- **FR-3431-P1**: PM runtime へ materialize する skill を、PM 契約が実行しうるものに限定する。共有 skill（`gwt-search` / `gwt-coordination` 等）は両方へ配る。
- **FR-3431-P2**: 配布集合を 1 箇所で定義し、PM 用と実装用の差分がコードから読めるようにする。2 箇所に書いて drift させない。
- **FR-3431-P3**: 実装エージェント側の skill セットを変更しない。
- **FR-3431-P4**: PM が実行を許されていない skill を呼んだ場合の挙動を決める（配らない以上、呼べない状態になることの確認）。
- **FR-3431-R1（Q&A の記録、#5341）**: ユーザーの質問・指示に答えたら、同じターンのうちに Reports へ `kind:"qa"` を 1 件投稿する。本文は、質問の要約・答え・取った行動と結果。（Issue #5541 による明確化: 「ユーザー」は人間の発話を指す。gwt 定期 tick、Monitor 差分、escalation 付き通知、provider の task 完了通知、PM skill 起動は Q&A 義務を作らず、自動 prompt を含む qa 投稿は保存前に明確に拒否する。自動 turn は行動・決定・ユーザーへの依頼があったときだけ progress / decision / blocker で結果を報告し、無変化なら投稿しない。）
- **FR-3431-R2（指示の記憶、#5342）**: ユーザーの質問・指示を、原文・日時・答え・結果とともに machine-local に保存し、Chroma の index で意味検索できるようにする。常設の指示は PM の文脈に毎ターン載せる。矛盾する新しい指示が来たら、古い指示に `superseded_by` を記録する。
- **FR-3431-R3（PM の現在、#5349）**: Reports の先頭に、PM の現在状態を置く。中身は、作業・待ち・次の契機・ユーザーへの依頼。Monitor 由来の事実は自動で埋める。15 分更新が無ければ停止として表示する。状態が変わったときにだけ更新する。プロジェクトの「PM」のタブにも出す（specs/gui/pm-conversation-home の FR-050）。
- **FR-3431-R4（登録の規律、#5349 で guidance に反映）**: PM はユーザーの要望を Issue にする前に、次の順で進める。 1. **探す**: `issue.spec.list` と意味検索（日本語・英語、症状側と原因側の語彙）で、その領域の owner SPEC と関連 Issue（closed を含む）を洗い出す。 2. **読む**: owner SPEC は冒頭だけでなく、後の追補・訂正・PM 裁定・コメントまで読む。後から追加された追補が前の FR を改訂していることがあるので、最新の記述を正とする。 3. **鮮度を確かめる**: SPEC の FR・AC は古くなっている可能性がある（長期運用のプロジェクトでは特に）。該当する FR・AC を、現在の develop のコード・テスト・着地済み PR・closed Issue と突き合わせる。すでに実装されて契約が変わっているもの、後の修正で上書きされたもの、取り下げられたものを特定する。古い FR は、根拠（commit・PR・ファイルと行番号）を添えて改訂するか取り下げる。 4. **決める**: owner があり、要望がその範囲に入る場合は、owner SPEC の FR・AC を更新する（追補するか、既存の FR を改訂する）。配送単位が必要なときだけ、その追補を正本とする子 Issue を作る。owner が無いときだけ、新しい Issue または SPEC を作る。既存の FR と矛盾したまま 2 つの要件を並べてはならない。 5. **記録する**: 新規か更新かの判断と、その根拠を、追補または Issue 本文に 1〜3 行で残す。根拠とは、探した語彙、見つけた owner、鮮度の確認結果、改訂・取り下げた FR のこと。（原典 FR-3431-R4 の手順本文どおり）。
- **FR-3431-R5（更新待ちの解消、2026-10-13 ユーザー指摘）**: #3906 の設計では、更新待ち（update drain）の間は新しい起動と claim が止まり、稼働中の窓は強制終了しない（#3906 AC-9）。そのため、窓が動き続ける限り更新は適用されない。PM は `issue.monitor.status.update_drain` に `blocking` があれば、その窓ごとに指示を出す。指示の内容は、実行中の検証を完走させること、新しい検証を始めないこと、記録と push をしてターンを終えること。更新が適用されたら、PM は止めた窓を起動し直す。PM は更新待ちを「ユーザーが手動で適用すべき」と取り違えない（自動適用が有効かどうかは `auto_apply_updates_effective` で確かめる）。（2026-12-26：PM への案内に入れた）
- **FR-3431-R6（自律実行の判断境界、2026-10-13 ユーザー指示）**: ユーザーの指示（逐語）:「gwt の自律実行ですが、PM が推奨の方法があればそれで実行すれば良いと思います。推奨がない、例えば仕様変更とか仕様の新規追加、破壊的な変更などが PM が判断できないものかと。」 PM に推奨案がある判断は、ユーザーに聞かずにその推奨で実行する。実行した結果は Reports と回答で報告する。 PM が決めずにユーザーへ回すのは、次の 3 類だけとする。 (a) 仕様の変更（既存 SPEC の FR・AC の意味を変える改訂、取り下げ） (b) 仕様の新規追加（ユーザーが求めていない新しい FR・AC・SPEC） (c) 破壊的な変更（データ・設定・履歴の削除や上書き、互換性を壊す変更）これ以外にユーザーへ回すのは、ユーザーにしかできない操作だけとする。ユーザーの要望を受けて PM が FR・AC に書き起こすことは、ユーザーが求めた範囲の中であれば (b) に当たらない。 (a)〜(c) を回すときは、質問、PM の推奨とその理由、そのまま貼れる回答例をつける。既存の Phase 30 / #5306 の「判断は PM が下す」と同じ向きで、この FR はその境界を明文化するもの。（原典はこの逐語指示を判断境界の正本とする。）
- **FR-3431-R7（2026-10-13 PM 追補）**: Codex の `■` 行（model at capacity / Conversation interrupted / 同族の provider 停止表示）を provider error として検出し、Waiting の窓でも PM へ「[gwt] Agent stalled: <title> (#N) — <理由>」を 1 回通知する。FR-068 / FR-069 に従い、事実の通知に留め、slot の自動解放はしない。観測: 2026-10-13、Codex 窓が「■ Selected model is at capacity. Please try a different model.」や「■ Conversation interrupted - use /feedback if something went wrong」を表示したまま idle で止まっていた。gwt はどちらも通知せず、PM は自作スクリプトと手作業の pane.read でしか気づけず、30 分以上見逃した例が複数あった。 根拠: `crates/gwt-core/src/usage/api_error.rs:53` の `detect_provider_api_error` は行頭が `API Error` の行だけを拾い（:120）、記号の除去一覧（:114）に `■` が無い。さらに FR-3932-002 は Waiting を idle 通知の対象外にしている。（2026-12-27 補足、オーナーの発言「止まった時に、理由をもとに適切な処理を流す感じ」：画面を持つ側が分かれた後、この知らせは PM に届いていなかった。画面を持つ側が、止まった理由を状態と一緒に渡す。知らせるのは、ツール自身が言った終わり方に限る：Codex の `■` 行、Claude Code の `StopFailure` と `Interrupt`（specs/skills/skill-system-and-hooks.md FR-237）、使用量に余りがあるのに断られた時（specs/usage/provider-usage-and-rate-limits.md FR-054）。30 分は待たない。gwt が 1 回だけ続けさせる失敗は、それでもまた止まった時に知らせる。契約の上限、許可の待ち、サインインの待ちは、それぞれの決まりで扱い、ここでは知らせない）
- **FR-3431-R8（Direct peer PM messages、2026-10-15、PM Board proposal を supersede）**: 登録済み PM は `pm.peer.send {project,kind,text,reply_to?}` の 1 operation で他 project の live registered PM へ request/reply/notice を送れる。project は明示的な project path で、pane/session selector ではない。未読 message は recipient の次の PM prompt に届き、exact reply が成功するまで残る。各 message は同じ durable record から両 project の Reports に 1 行として自動表示される。Board、thread/list/search API、専用 GUI はない。送信できるのは caller project の登録済み PM だけであり、実装 agent と未認証 CLI は送信できない。Replies は addressed peer から受信した message への acknowledgement のみ。Missing、stopped、stale、ambiguous な recipient PM は structured unavailable diagnostics を返し、sender Reports に waiting for the peer project として現れる。未回答 request の expiry は sender Reports に waiting for a PM response として現れる。既定 request deadline は 15 分、optional timeout_seconds は 1..86400。FR-062 の single-project mutation boundary は agent/execution operations について継続し、peer messages は明示的に認可された cross-project communication 例外であり、foreign agent control では決してない。AC-X3 drain checkpoint orchestration と AC-X4 resource negotiation は後続 slice。（2026-12-24 補足：common-pm-per-terminal FR-015 のスイッチがオンのときは、届いた伝言で相手の PM を起こす。全体の PM も、この伝言で頼みごとを送り、受け取る。同 FR-029）
- **FR-3431-R9（AI に任せる範囲のルール、2026-12-30 オーナー決定）**: 人は、AI に任せる範囲をルールで決める。gwt を使う人は、良い品質と早い結果を gwt に任せたい。だから、決めるのは範囲だけでよい形にする。
  1. **形**: ルールは、種類と、1 行の文（300 文字まで）からなる。種類は「しない」（`never`）、「先に聞く」（`ask_first`）、「聞かずに進める」（`go_ahead`）の 3 つ。1 つのプロジェクトのルールと、すべてのプロジェクトのルールがある。ずっと続ける指示（FR-3431-R2）と同じ記録に置き、指示とは分けて見せる。
  2. **決まり方**: ルールは、本人が gwt の画面で押した時だけ、足され、変わり、外れる。道は 2 つ。PM がカードで提案し、本人がカードの 1 つ目の選択肢を押す。または、本人が設定に書く（specs/core/settings-and-profiles の FR-047）。PM の提案（`pm.rule.propose`）は、その時のターンを始めた本人の発言と一字一句同じ `original` がある時だけ通る。Issue、PR、ページ、ほかの担当の言葉からは提案できない。PM と gwtd の答え、自由に書いた答え、もう 1 つの選択肢では、何も変わらない。PM は、Q&A の記録の `supersedes` でルールを終わらせられない。担当は、記録のファイルを直接書き換えられない。
  3. **カード**: 種類、文、効く範囲、本人の発言をそのまま出す。変える時は、会話の中の表示でも、前のルールも出す。変えるか外すかで gwt が自分では止めなくなる操作は、必ず出す。提案で `stops` が書き落とされても、本人が知らずに止めを外さないためである。「聞かずに進める」と、止める側のルールが両方ある時は、どちらが勝つかを 1 行で出す。
  4. **届き方**: ルールは、PM とすべての担当に、セッションの始まりと、毎回の指示で届く。作業の途中で変わった時は、次の道具の呼び出しで 1 回だけ届く。届く一覧は全部で、前の一覧を置き換える。毎回の指示では、長い文の後ろが読まれないことがあるので、ルールを先頭に置く。ふだんの手順（コミット、自分の枝への push、PR、検査を通った取り込み）は、ルールが名指しするか、その変更の中身がルールに当たる時だけ、ルールの対象とする。重なる時は、しない、先に聞く、聞かずに進める、の順に強い。
  5. **gwt が自分で止める操作**: 「しない」と「先に聞く」のルールは、gwt の操作を名指しできる（`stops`）。名指しした操作と、同じ結果になる操作を PM か担当が呼んだ時、「しない」は断り、「先に聞く」は、その操作とその中身だけの 1 回の承認のカードを出して断る。承認の後の同じ呼び出しは 1 回だけ通り、その操作がもともと持つ条件はそのまま確かめる。もともと 1 回ごとの承認が要る操作では、カードを二重に出さない。自分の端末から呼ぶ本人は止めない。本人の設定で gwt や GitHub が自動で行うこと（取り込まれた PR の Issue を閉じるなど）は、AI の手ではないので止めない。gwt が検査の後に自分で始める取り込みも同じで、取り込みの前に聞いてほしいと言われた時は、止まらないことを PM がその返事で伝える。
  6. **名指しは狭く**: PM が操作を名指しするのは、ルールの文がその手順を言っている時だけとする。費用や安全のような広い文のルールは、文だけで効かせる。ふだんの手順まで止めると、聞かずに進めてよいと言われた仕事が止まるからである。
  7. **緩めない**: 「聞かずに進める」は、gwt の承認、検査、条件のどれの代わりにもならない。gwt のどこも、これを許可として読まない。
  8. **読めない時**: ルールの記録を読めない時は、ルールが無いとはみなさない。使っているルールがあった記録のファイルが無くなった時も、読めない時とする。ルールを使ったことが無い人と、ルールを全部外した人には、何も起きない。ルールが名指しできる操作を止め、PM と担当に読めないことを伝え、直し方を設定の画面に出す（specs/core/settings-and-profiles の FR-047）。
- **FR-3932-001**: composed Running → Idle transition は Monitor scan tick を待たずに登録済み quiet PM を wake しなければならない（MUST）。prompt は `[gwt] Agent idle: <window title> (#N)`（unlinked manual pane では Issue suffix を省略）とし、既存 protected submit path を使い、960 UTF-8 bytes に bounded な単一 physical line とする。
- **FR-3932-002**: Dedupe は pane-scoped でなければならない（MUST）。連続する Idle observations は再通知せず、新しい Running → Idle edge がその pane を rearm する。Waiting（quota または human prompt）、PM 自身の pane、non-Agent panes は idle notification を作ってはならない（MUST NOT）。
- **FR-3932-003**: Pending idle edges は busy PM、recent loop clocks、unsent composer input を生き延び、別 pane の notification を失わずに coalesce しなければならない（MUST）。Monitor tick から独立に再評価し、最初の quiet eligibility で 1 回配送する。既存 quiet timestamps と permission/submit boundaries は権威のままである。
- **FR-CHAT-1**: PM ウィンドウは Issue #7007 FR-001 に従い Home を既定とし、Home からツールバーの Chat または Home の作成入口を 1 操作で選ぶとチャット形式へ到達できる。PM セッション再束縛時も Home 既定を維持し、新しいセッションの会話へ切り替える。ユーザー発言は右寄せ、PM 応答は左寄せの会話バブルで時系列に並べ、PM 応答の Markdown（見出し・箇条書き・表・コード・リンク）を整形して描画する。（一部置き換え、2026-12-25 に明記：PM の専用の画面は、ホームに替わった。ホームは「すべて」（全体の PM との会話）、「チャンネル」（プロジェクト）、「セッション」（作業）の 3 つからなる（オーナー決定 2026-12-24。specs/gui/pm-conversation-home.md。2026-12-25 の決定で、ホームは全体の PM との 1 本のチャットになり、プロジェクトとタスクは左の案内に移った。同 FR-023）。PM ウィンドウの Home と Chat を切り替える部分、Tasks 欄を同じ画面に置く部分は廃止済み。会話の並べ方と Markdown の表示は有効。削除せず明記して残す）
- **FR-CHAT-2**: チャット表示には provider のターミナル出力（ANSI 制御列、スピナー、ツール呼び出しの `⏺ Bash(...)` / `⎿` 行、hook 注入文、Stop hook の feedback、自動 tick のプロンプト）を出さない。会話は構造化された会話記録（ユーザー発言と、ユーザー向けの PM 応答本文）から描画する。
- **FR-CHAT-3**: 入力欄（下部固定）から送信したテキストと添付画像は PM に届く。添付画像はユーザー側のバブルにサムネイルで表示する。
- **FR-CHAT-4**: 生のターミナル表示は Works 側の PM 行から開ける（#4777 の Works / タブ面）。PM ウィンドウのチャット表示とは別の面とする。
- **FR-CHAT-5**: チャット形式の PM 主画面は、既承認の「ユーザー依頼タスク / 継続追跡（2026-11-02 interview）」の Tasks 中心表示と一体とする。会話中に受理した依頼は同じ画面の Tasks 欄（状態・担当・完了チェック）に反映し、Task から該当する会話へ戻れる。PM 主画面を 2 つ作らない。（一部置き換え、2026-12-25 に明記：PM の専用の画面は、ホームに替わった。ホームは「すべて」（全体の PM との会話）、「チャンネル」（プロジェクト）、「セッション」（作業）の 3 つからなる（オーナー決定 2026-12-24。specs/gui/pm-conversation-home.md。2026-12-25 の決定で、ホームは全体の PM との 1 本のチャットになり、プロジェクトとタスクは左の案内に移った。同 FR-023）。PM ウィンドウの Home と Chat を切り替える部分、Tasks 欄を同じ画面に置く部分は廃止済み。会話の並べ方と Markdown の表示は有効。削除せず明記して残す）
- **FR-CHAT-6**: 判断依頼（kind decision）は AC-3431-ASK-3 の選択ボタンとしてチャット内に描画する。

### #7007 設計項目からの統合（2026-12-05、バッチ B11）

\#7007 の PM まわりの決定（項目62・68・124）を統合する。項目68は項目169による一部置き換え後の形で取り込み、あわせて項目69の申し送り（PM の出力画面の戻り先）を FR-177 で消化した。

- **FR-172**: Issue Monitor と PM の連携は、役割分担を「1事項1決定者」とする。起動できるのは Issue Monitor だけとし、人に上げるのは PM だけとする。状態の正本は Monitor の状態1つに寄せ、派生した数値は正本の側で1回だけ計算し、判断待ち件数は正本のフィールドとして持つ（#7007 項目62）
  - ステータスストリップと、設定の「PM」のタブ（specs/core/settings-and-profiles.md FR-037）の PM の状態は、同じ読み取り専用の表示用スナップショットを参照する（#8521）。PM・Monitor・プロジェクト実行状態のいずれが更新されても再判定し、PM のプロセスの稼働と巡回の可否を区別する。
  - プロジェクトの停止・停止中または巡回の一時停止を優先し、次に監視停止、PM の起動不能・停止・利用不可、プロジェクトの状態不明・待機、監視の異常や保留を反映する。PM が稼働していない場合は巡回中と表示しない。必要な状態が未受信でも巡回中と断定しない。稼働数や判断待ち件数はこの表示判定で書き換えない。
- **FR-173**: 出来事は型付きの遷移として1回だけ流す。判断待ちは単一のキューに束ね、その正本は新設する単一の判断待ちキューとし、decision もそこに載せる。steering は型付きの遷移に再定義し、判断待ちキュー経由に寄せる（#7007 項目62）
- **FR-174**: PM から Monitor への指示は型付き＋CAS ガードを必須とし、会話と実行の境界を契約として明示し、仕組みで強制する（#7007 項目62）
- **FR-175**: プロジェクト単位の開始・停止（#7007 項目56）は人の操作のみとし、PM は報告と提案までとする（#7007 項目62）
- **FR-176**: PM は特定のプロジェクトのものではなく端末全体を見る立場とする。PM のターミナルはプロジェクト単位のページから外し、導線はホームとエージェント画面（台帳）に置く。作業（Works）の一覧に PM を混ぜず、PM は作業の担当エージェントとして現れない。担当予定にも、作業の担当として PM を並べない。担当エージェント名の表示（#7007 項目61）も PM は対象にしない（#7007 項目68）（2026-12-24 のオーナー決定で置き換え：端末全体を見るのは全体の PM であり、プロジェクトの PM はそのプロジェクトを受け持つ（common-pm-per-terminal FR-014）。PM のターミナルの導線をホームとエージェント画面に置くこと、作業の一覧と担当予定に PM を混ぜないことは変わらない。削除せず明記して残す）
- **FR-177**: プロジェクト内のエージェント画面の PM の行自体は残し、「このプロジェクトも見ています」という立場の表示と、ホームへの遷移リンクのみとする。判断待ちの byline、掲示板の PM の投稿、ステータスバーの PM 表示も、立場の表示として残す。エージェント履歴には PM の行を含める（#7007 項目169による置き換え後の形。項目68当初の「エージェント履歴から PM の行を外す」は置き換わる）。PM の出力（ターミナル表示）画面の戻り先は、来た場所であるホーム／エージェントのみとし、「作業へ戻る」は置かない（#7007 項目68・169、項目69の申し送り）（2026-12-24 のオーナー決定で置き換え：プロジェクト内の PM の行は、「このプロジェクトも見ています」という立場ではなく、そのプロジェクトの PM として示す。PM の状態を出す場所は「ステータスバー」ではなく、gui-full-refresh FR-009 の稼働指標の帯とヘッダーにする（裁定39）。ほかは変わらない。削除せず明記して残す）
- **FR-178**: 「止まった作業は、理由と次の手つきで知らせる」は設定トグルではなく、PM の標準の振る舞いとする。止まった作業の通知には、理由と次の手つきを必ず添える（#7007 項目124）

### #7007 設計項目からの統合（2026-12-05、バッチ B18）

\#7007 の項目123・176・194を統合する。項目123は本バッチでは項目本文どおりに取り込み、項目123と「指定なし＝全体」との関係は意味変更表 D3 としてバッチ B30 で確定した（FR-179 を確定形に書き換え。変更履歴 v2 r1 を参照）。

- **FR-179**: ホームの会話の内容から担当プロジェクトを自動で決めることは、設定トグルではなく PM の標準の振る舞いとする。発話の範囲タグは送信時に次の手順で確定する：(1) プロジェクトの明示指定（プロジェクトの選択、またはホームのチャット入力での @プロジェクト名 のメンション）があれば、その範囲とする。メンションした場合は、その話題カードの所属プロジェクト表示（プロジェクトタグ）になる。(2) 明示指定が無ければ、PM が会話の内容から担当プロジェクトを自動判定し、1つに定まればそのプロジェクトの範囲とする。(3) 自動判定でも定まらない場合は、範囲は「全体（この端末の全プロジェクト）」として確定し、送信を止めない（「指定なし＝全体」。範囲の解釈の正本は specs/pm/common-pm-per-terminal.md）。項目123本文の「判定できないときは PM が聞き返す」フォールバックは、範囲確定の手続きとしては (3) の全体フォールバックに置き換える（送信を止めて聞き返すことはしない）。確定した範囲タグは送信後に変わらない（#7007 項目123。意味変更表 D3 として確定）（2026-12-24 のオーナー決定で置き換え：何の話かは、全体の PM が common-pm-per-terminal FR-018 に従って決める。「確定した範囲タグは送信後に変わらない」は、同 FR-022 の直し方に替わる。決めきれないときは、送信は止めずに、候補から選んでもらう。削除せず明記して残す）
- **FR-180**: PM が課題の優先度を変えるときは、待ち行列を直接書き換えず、型つきの指示と CAS（compare-and-swap）ガードを通す。ユーザーの固定指定とぶつかる変更は、ユーザーの固定指定の保護（#7007 項目159、specs/core/frontend-protocol.md）により判断待ちへ回す（#7007 項目176）
- **FR-181**: PM のセッションが使う実行環境は、プロジェクト側の優先度リストとは別に、端末設定（アプリ設定の「あなたの PM」）に PM 専用の実行環境リストとして持つ。作法はプロジェクト側と同じとし、並び順＝優先度として、使えないものを飛ばして最初に使えるものを選ぶ。初期値は、初回セットアップで登録したアカウントから自動で作る。プロジェクトが無い・開いていない状態でも PM が動けることが、この置き場の理由である（#7007 項目194）（置き換え、2026-12-25 に明記：実行環境の並びは端末に 1 つで、PM だけのリストは持たない。PM は同じ並びを上から使う（オーナー決定 2026-12-25）。後継は specs/monitor/launch-resolver.md FR-025 と specs/gui/agents-and-environments-screens.md FR-003。削除せず明記して残す）
- **FR-182**: PM 専用の実行環境リストにも、最後の1件では「外す」を無効にし理由を出すガードを適用する（プロジェクト側の項目220と同じ）。候補の試行はリストの先頭から順に行い、制限中などのフラグで候補を事前に除外しない（#7007 項目194への項目233・243の補足）（一部置き換え、2026-12-25 に明記：実行環境の並びは端末に 1 つで、PM だけのリストは持たない。PM は同じ並びを上から使う（オーナー決定 2026-12-25）。後継は specs/monitor/launch-resolver.md FR-025 と specs/gui/agents-and-environments-screens.md FR-003。最後の 1 件を外せないことは有効。削除せず明記して残す）

### 2026-11-09 追記: ユーザーへの質問は選択形式を既定にする（FR-ASK-CHOICE）（原典）

- **FR-ASK-CHOICE**: PM がユーザーに判断・確認を求めるときは、選べる答えが列挙できる限り、provider ネイティブの選択 UI（Claude Code の AskUserQuestion 等、gwt の PM チャット/Reports の選択ボタン）で 2〜4 個の選択肢を提示する。推奨案を先頭に置いて「(推奨)」と明示し、各選択肢には結果の違いを 1 行で書く。自由入力は「その他」として常に残す。選択 UI の無い provider/面では、番号付き選択肢と、番号だけで答えられる回答方法を示す。（2026-12-25 置き換え：選択肢は、PM の端末の中だけに出る選択画面ではなく、判断として登録し、ホームの判断カードで出す。FR-215・AC-136）

### Issue #3823: PM title activity isolation（原典）

- **FR-PM-TITLE-3823**: PM window titles must always retain `Project Manager` alongside any assigned name. Their changing activity must come only from a closed mapping of canonical operations executed by the registered PM, never from Board bodies, conversation text, generic worker purpose/title fields, or free-text PM reports. Running/Idle/Error stay in the existing status badge. Activities from a previous Session or before the current runtime started must be ignored at launch and restore; the safe initial activity is Starting. Both legacy and project-owner workspace projections must apply this contract.

### 原典の ID なしの規範的な箇条（2026-12-09 照合、転記時に付番）

- **FR-183**: Caller authority comes only from the authenticated agent capability principal. `project_root` selects the intended project view with the same meaning as `pm.status`, but ambient cwd, `GWT_PROJECT_ROOT`, or a payload session claim must never independently authorize delivery. The server rechecks the registered PM, exact project, live PM pane, and exact live target immediately before mutation.（元は ID なし、転記時に付番。原典「2026-08-13 Corrective Traceability — Issue #3550 / #3538」の箇条）
- **FR-184**: A WebSocket frame receipt or a successful PTY body write is not a delivery finalizer. `delivered` requires a durable terminal receipt correlated by operation ID to the exact target Session and to evidence that the submitted prompt started a new turn. `queued` may be returned only after the full payload is durably stored for later drain. Otherwise the terminal state is `failed` with a stable refusal or ambiguous-delivery reason.（元は ID なし、転記時に付番。原典「2026-08-13 Corrective Traceability — Issue #3550 / #3538」の箇条）
- **FR-185**: The body is written at most once. Runtime-specific recovery may retry only the submit action, and must verify the exact operation/session/body digest before reporting success. Response-loss replay reuses the same operation ID and returns the durable terminal receipt without injecting the body again.（元は ID なし、転記時に付番。原典「2026-08-13 Corrective Traceability — Issue #3550 / #3538」の箇条）
- **FR-186**: Ordinary `pane.send` remains self-only. Foreign, stale, cross-project, sessionless, non-agent, and ambiguous targets fail closed without revealing a broader pane inventory and without writing target input.（元は ID なし、転記時に付番。原典「2026-08-13 Corrective Traceability — Issue #3550 / #3538」の箇条）
- **FR-187**: Persist a project-scoped paused flag in PM settings. Legacy preferences default to active. Explicit idempotent pm.pause / pm.resume operations and the GUI use the same writer. Registration, repository singleton checks, auto_start, and pm.stop retain their semantics. Auto-start and direct user messages never clear pause.（元は ID なし、転記時に付番。原典「2026-10-10 Addendum — Resident PM Pause / Resume (Issue #3812)」の箇条）
- **FR-188**: While paused, suppress periodic and delta wakes, Stop-hook autonomous reconciliation, and pending/queued autonomous prompt delivery. Direct user input remains available. Read failures fail closed for autonomous scheduling.（元は ID なし、転記時に付番。原典「2026-10-10 Addendum — Resident PM Pause / Resume (Issue #3812)」の箇条）
- **FR-189**: Resume re-arms the existing loop budget/clocks only on the paused-to-active transition. The next eligible quiet cycle reads a fresh Monitor status, includes accumulated needs_human and fatal failures, and preserves the existing busy/composer/submit guards and duplicate-wake suppression. Monitor failures alone must count as standing work.（元は ID なし、転記時に付番。原典「2026-10-10 Addendum — Resident PM Pause / Resume (Issue #3812)」の箇条）
- **FR-190**: GUI Settings offers Pause/Resume and visible loop status; the PM residency indicator agrees with that status. Reuse existing Operator components and tokens.（元は ID なし、転記時に付番。原典「2026-10-10 Addendum — Resident PM Pause / Resume (Issue #3812)」の箇条）
- **FR-191**: Clipboard images must upload, save under the target Agent worktree's `.gwt/drop-files`, and inject the image path through the existing terminal input path. The PM Execution log uses the same pipeline as implementation Agent terminals.（元は ID なし、転記時に付番。原典「2026-10-11 Addendum — Clipboard image upload recovery and diagnostics (Issue #5286)」の箇条）
- **FR-192**: A failed token request must not poison subsequent user paste attempts. Preserve existing same-origin and upload-token authorization; do not add automatic retries of image bytes or duplicate prompt injection.（元は ID なし、転記時に付番。原典「2026-10-11 Addendum — Clipboard image upload recovery and diagnostics (Issue #5286)」の箇条）
- **FR-193**: Upload and staging failures must expose the concrete reason (including HTTP status/response or destination path when applicable) in the target window and the canonical `errors.list` ledger, with server-derived project/window/session identity. Do not turn an attachment failure into an Agent process failure.（元は ID なし、転記時に付番。原典「2026-10-11 Addendum — Clipboard image upload recovery and diagnostics (Issue #5286)」の箇条）
- **FR-194**: Regression coverage must exercise PM and implementation Agent image paste, failure diagnosis, and a successful user retry after a transient failure. Headed Chromium must exercise both themes with zero console/page errors in an isolated checkout/fresh HOME.（元は ID なし、転記時に付番。原典「2026-10-11 Addendum — Clipboard image upload recovery and diagnostics (Issue #5286)」の箇条）
- **FR-195**: Host PM providers run from the isolated PM instruction runtime while pasted images are stored in the PM worktree. The injected image reference must resolve to the saved file from the actual provider cwd. Use the absolute storage path for canonical Host PM worktrees; preserve ordinary Agent and Docker relative references. If the terminal runtime disappears before asynchronous prompt injection, report Failed and record the cause instead of claiming Attached.（元は ID なし、転記時に付番。原典「Issue #5286 live-path finding」の本文）
- **FR-196**: The PM weighs quality first (correctness, verification, acceptance criteria, and gates); only among equal-quality options does it prefer the option needing no user action. Tests, acceptance criteria, gates, and root-cause fixes cannot be traded for fewer questions. User-facing milestone digests, decisions, and blockers also go to the Reports surface via pm.report.post in the user's language.（元は ID なし、転記時に付番。原典「2026-10-12 Issue #5306 — PM ownership, decisions, and reporting」の本文）
- **FR-197**: FR-111 and FR-147 remain authoritative. Missing UserPromptSubmit ACK is not proof that a prompt arrived or was lost. Report delivered only on the exact receipt; distinguish unconfirmed, unavailable target, and no-write refusal. Keep late exact ACK authoritative, including after target loss. Expose operation_id for same-operation readback and bounded submit-only recovery without rewriting the body.（元は ID なし、転記時に付番。原典「Issue #3897 corrective delivery slice (2026-10-22)」の本文）
- **FR-198**: Recovery may write only when the full original body write succeeded, the exact target session and PTY generation are still current, no ordinary input or other protected input transaction intervened, and the input surface still accepts prompts. Keep a generation-local latest-operation guard; legacy receipts, partial writes, restart, changed input, or absent guard are readback-only and must explain why submit recovery is unavailable. Preserve bracketed paste, Find/Transcript refusal, PM principal and mutation-time fencing. New message delivery is not authorized by an unconfirmed outcome.（元は ID なし、転記時に付番。原典「Issue #3897 corrective delivery slice (2026-10-22)」の本文）
- **FR-199**: Functional requirements: retain the Reports scroll intent across DOM updates and zero-size hidden layouts; retain the xterm viewport across asynchronous replacement snapshots while preserving existing write ordering and live terminal input.（元は ID なし、転記時に付番。原典「Issue #6235 — Reports / Execution Log scroll continuity (2026-10-26)」の「Functional requirements:」の段落）
- **FR-200**: 自律駆動が ON の間も、どの課題をどの担当が、どの順で行うかは、そのプロジェクトの PM が決めて登録する。PM は課題を積み（`issue.monitor.queue.push`）、担当を割り当て（`issue.monitor.schedule.assign`、または積むときの `agent_member_id`）、順序を変える（`issue.monitor.priority.move`。inbox の行ができる前でもよい）。担当の無い課題は起動しない。順序は起動の資格を与えず、緊急の優先・準備の状態・占有・動いている起動の規則はそのまま効く。（2026-12-10 オーナー裁定「割当は PM が課題ごとに決める」。v12 で、旧 FR-200「自律駆動の間は Monitor が投入を持つ」（原典「Issue #7508: autonomous PM queue contract (2026-11-18)」）を置き換えた）（2026-12-25 のオーナー決定で一部置き換え：担当を割り当てる操作は使わない。PM が課題を積むことが、始めてよい決定である。後継は specs/core/work-slots.md の FR-009・FR-015）
- **FR-201**: 自律駆動が ON の間、登録済みの PM の `queue.push` のうち `force:true`（ほかの持ち主の占有を奪うもの）は、GitHub の占有と設定を変える前に、理由を付けて拒否する。`queue.remove` は、直前に読んだ順序（`expected_queue_order`）があるときだけ受け付け、ほかの端末の待ち行列（`all_terminals`）は外せない。拒否したものは人が GUI から行える。自律駆動が OFF の間は従来の動きを保つ。（v12 で、旧 FR-201「PM の push と remove を拒否する」（原典は FR-200 と同じ）を置き換えた）
- **FR-202**: Automatic refill uses saved priority order for candidate selection and stored normal queue order. open_pr_pending_delivery entries do not consume refill capacity; active/pending ownership still does. Closed/completed terminal entries follow the existing retirement contract. No labels/readiness eligibility or PM priority decision policy is changed.（元は ID なし、転記時に付番。原典「Issue #7508: autonomous PM queue contract (2026-11-18)」の本文）

### PM の報告の原則（2026-12-10、オーナー明言）

specs/core/scheduler.md のドラフトにあった 5 条（同仕様 FR-026〜FR-030）を、置き場の決定（2026-12-10 オーナー承認「PM 報告の 5 条は本仕様へ」）で移した。主語は PM である。スケジューラーが持つのは報告の材料（同仕様 FR-022）だけで、画面に何を出すかは specs/pm/pm-window-chat-only.md（FR-003）が定める。本節は報告の中身の規則を定める。

- **FR-203**: PM の定期の報告は、対象の課題が 1 つでも開いている限り、「何が動いたか」「何が詰まっているか」「次に何が起きるか」の 3 つを必ず含む。（根拠：2026-12-10 00:43 オーナー明言。2026-12-10 のオーナー裁定の要点 (8)）
- **FR-204**: 「変化なし」だけの報告は、報告として扱わない。PM はそれを出さない。（根拠：2026-12-10 00:43 オーナー明言「変化なしは報告ではない」。裁定の要点 (8)「変化なしとだけ言う報告は不可」）
- **FR-205**: 変化が無いと述べるときは、何について変化が無いのかを示す。対象を示さない「変化なし」は無効とする。（根拠：2026-12-10 00:48 オーナー追加明言）
- **FR-206**: 課題が開いているのに変化が無い状態は、中立の状態ではなく問題として扱う。PM は、止まっている理由と次の一手を添えて、問題として報告する。（根拠：2026-12-10 00:48 オーナー追加明言。裁定の要点 (8)「変化の無い open な Issue は問題として理由と次手を添える」）
- **FR-207**: 全体として「変化なし」と報告してよいのは、対象の課題がすべて閉じているときだけとする。（根拠：2026-12-10 00:43 オーナー明言「変化なしの報告を PM がするのは、全ての Issue が無くなったときぐらい」）

### 計画の記録と、読めない報告の行（2026-12-24、決定済みで仕様に無かった分）

- **FR-208（計画の記録の正本）**: 計画の記録の正本は、プロジェクトごとの `project-state/pm-planning.json` とする。優先順位、依存、担当の正本は Issue とする。予測と、同時に進めている数の実測は保存せず、都度計算して出す。（設計者合意 裁定28、2026-12-13 のオーナー指示「推奨案がある項目は全て推奨案で確定する」に従って確定）
- **FR-209（読めない報告の行）**: PM の報告の記録で、中身が検査の値と合わない行は読み飛ばす。それに続いて再生できない行も、行番号つきで「読めない行」として示し、残りの行を取り込む。書き込む側も同じ扱いとし、問題の行は隔離して見える形で残し、新しい追記は続けられるようにする。書き換えられた中身を信じて取り込まない。（オーナー裁定 裁定54、2026-12-14、#8602）書き込みの途中で止まり、行の終わりが無い最後の行は、受け付けたと答えていない行なので「読めない行」として示し、次の書き込みの時に、記録の隣のファイルへ移して残す。いまの状況の記録でも同じ扱いとする。（2026-12-25 追加）
- **FR-210（計画の記録の削除と、変更の控え）**: 計画の記録の7種類は、足す・上書きと同じ条件（登録済み PM、版の比較、理由、同じ要求の再送は1回だけ）で消せる。つなぎの行（link）が指している目標と節目は、何も変えずに、指している行を示して断る。消した事実は、いつ、誰が、なぜ、消す前の中身とともに変更の控えに残る。計画の記録は直近5件の控えだけを持ち、古い控えは同じ場所の別の記録へ移す。`pm.plan.status` は直近の控えだけを返し、全部は `pm.plan.receipts` で新しい順に読む。移す途中で止まっても、控えは失われず、二重にもならない。（2026-12-25、#9154。FR-060 の保存期間の部分を具体化）
- **FR-218（計画とテーマ）**: 目標、節目、つなぎの行（link）に、テーマの番号を1つ付けられる。そのテーマの下の Issue は、計画を書き直さなくても、その行の所属になる。手で書いた所属も残る。`pm.plan.status` の `progress` は、節目ごとと、テーマを付けた目標とつなぎの行ごとに、所属の Issue の数を、認定で完了したもの、閉じたが認定の記録が無いもの、取りやめたもの、取り込んだ後の確認待ち、作業中、手が付いていないもの、読めなかったものに分けて出す。取りやめで閉じた Issue は、完了にも残りにも数えない。目標日を過ぎて、開いたままの Issue が1件以上ある節目だけを `late` とする。日付が無い時、GitHub を読めない時、所属の全部を読めない時は `unknown` とし、理由を付ける。数と状態は保存せず、読むたびに出す。テーマを付けた記録が無ければ、GitHub へは問い合わせない。順番、割り当て、起動は変えない。（2026-12-26、#9155。FR-046・FR-047 の進みの部分を具体化）
- **FR-219（待っている Issue の見通し）**: `pm.plan.status` の `waiting` は、順番待ちのうち始まれない Issue を1行ずつ、待ちの長い順に出す。各行に、理由（specs/core/scheduler.md FR-072 と同じもの）とその始まり、待っている秒数、関わる目標と節目、束の中で足並みがそろわない Issue（閉じている、別の担当が作業中、ほかの束にいる）、計画の方針に保存した上限（`sla_seconds`・`starvation_after_seconds`）のうち越えたものを付ける。理由ごとの始まりは、走査のたびにプロジェクトの別のファイルへ控え、gwt を起動し直しても変えない。理由が消えれば控えも消し、同じ理由がまた起きた時は、その時から数える。上限を保存していなければ判定しない。順番、割り当て、起動は変えない。（2026-12-26、#9157。FR-048・FR-049 の待ちの部分を具体化）
- **FR-220（伝言を受け取ったと確かめられないツール）**: `pm.message.send` が端末に伝言を入れるのは、始まった会話の回をフックで確かめられるツール（Claude Code、Codex、Grok Build）だけとする。送る前の検査と、送る処理は、同じ 1 つの判定を使う。ほかのツールの担当が動いている時は、何も入れずに、ツールの名前、確かめられないこと、代わりの手（`board.post` の名指し、課題へのコメント）を返す。止まっている担当や、担当でない窓への返事は変えない。
- **FR-211（PM の伝言の返事、期限、取り消し）**: PM は `pm.message.send` で返事の要・不要と期限（既定 15 分）を付けられる。宛先の担当だけが、受ける・断る（理由つき）・終わったを `pm.message.reply` で返せる。PM は `pm.message.read` で、届いていないもの、返事の無いもの、期限を過ぎたものと、1件の状態を読める。担当がまだ受け取っていない伝言は、取り消しと、新しい伝言への差し替えができる。すでに入力欄に入っていても、担当に渡る前なら渡さない。渡った後の取り消しは「もう届いた」と断る。期限を過ぎたことは、PM の次のターンに1回だけ伝え、gwt の再起動や PM の交代の後も繰り返さない。返事が無くても、担当の作業、PR、完了は止めない。伝言の本文の全文は記録せず、鍵を伏せた先頭の部分だけを残す。（2026-12-25、#9152。FR-081・FR-082・FR-086 の伝言の部分を具体化）伝言の記録に、前の版が残した古い形の行や、壊れて読めない行があっても、送る・読む・返事・取り消しは動く。読めない行は伝言として数えず、書き換えず元のまま残し、一覧で行番号を示す。（2026-12-25 追加、#3431）
- **FR-221（障害の間は新しい開始を止める）**: PM は、プロジェクトを使う人に障害が出ている時、`scheduler.incident.open` で障害を1件開く。重さ（`critical` は使えない、またはデータ・鍵・権限が危ないおそれ、`major` は大事な部分が動かない、`minor` は記録だけ）、何が壊れているか、戻す担当、終わりの条件を必ず書き、次に見る時刻と、直すための課題の番号を足せる。もう一度開くと、開いている障害の内容を書き換え、始まりの時刻は変えない。`critical` と `major` の間は、新しい開始を止める。直すための課題と、もう始まっている課題と、レビューは止めない。GitHub の占有の途中だった開始は、行わない。閉じる時（`scheduler.incident.close`）は、どう戻したかと、くり返さないための課題の番号（または要らない理由）を必ず残す。次に見る時刻が来ても、ひとりでには閉じない。閉じても、止めてある設定（FR-216 の物も）は戻さない。開閉は、登録済みの PM と人だけができ、読むのはだれでもできる。開いている障害は `scheduler.status` の `incident` に、始まらない理由は specs/core/scheduler.md FR-072 の形で、PM と画面に同じ文で出る。プロジェクトが止まって見える警告は、障害で止めている間は出さない。取り込みとリリースは gwt では止めない。PM が案内に従って止める。（2026-12-27、#3431。FR-055 のうち、開始を止める部分と、担当・終わりの条件・後の課題の部分を具体化）（2026-12-27 追加）もう始まっている課題には、担当が今は動いていない課題も入る。途中で終わった担当のやり直し、別のツールへの移動、質問の答えを受けた続きは止めない。止めたままにした課題を戻す時は、新しい開始として待つ。障害で待ったまま 10 分で切れた追加の起動は、その障害を理由に書く。
- **FR-222（見回りが届かないわけを見出しに出す）**: 定期の見回りが何回か続けて PM に届かない時、PM の見出しは届いていない事を出す。その理由が、PM の端末に人が打って送っていない文がある事なら、見出しは、端末の文を送るか消すよう促す文にする。人が少し前に打っただけで、送るか消した後の時は、これに当たらない。理由が変われば見出しも変わり、見回りが届けば元の見出しに戻る。gwt は、その文を消しも送りもしない（specs/core/agent-interruption-lifecycle.md FR-083）
- **FR-217（動いていない担当あての伝言を預かる）**: PM は `pm.message.send` の宛先に、担当の窓の代わりに課題の番号（`issue`）を書ける。その課題で動いている担当（審査役を除く）が1つなら、いつもの通り届ける。動いている担当が無ければ伝言を預かり、その課題を受け持つ次の担当（再開した担当を含む）に、最初の入力と一緒に1回だけ渡す。渡した記録を先に残すので、gwt を起動し直しても、担当が代わっても、二重に届かない。渡すのは、その課題を今受け持つ Session だけで、別の課題、別のプロジェクト、審査役、前の担当には渡さない。渡す直前にもう一度確かめる。道具を使う時や始まる時に足した文を見せないツールの担当には、次の指示と一緒に渡す。始まる時に足す文が長く、担当のツールが後ろを切るおそれがある時も、次の指示と一緒に渡す。担当が中で使う手伝い（サブエージェント）の道具では渡さない。預かる前に、送り手がこのプロジェクトの PM であることを、動いている gwt が接続から確かめる。返事の期限は、渡した時から数える。預かった伝言は取り消せて、差し替えられる。課題が閉じた時は、渡さずに `not_needed` と記録する。閉じた課題と、gwt が読んだことの無い課題あては、預からずに断る。預かっても担当は起動しない。（2026-12-26、#9163。FR-081・FR-082・FR-084 の、止まっている担当への配達の部分を具体化）預かっている間だけ、本文（6,000 文字まで）を伝言の記録の隣のファイルに置き、渡す、取り消す、要らなくなる、のどれかで消す。
- **FR-223（いつも持つ短い核と、必要な時だけ読む手順）**: PM への案内は、いつも効く短い核と、その行動の時だけ読む手順に分ける。(1) 核は、話し方（答えから、普段の言葉で、短く。警告、失敗、質問、頼まれた一覧は省かない）、自分で決める事と利用者に聞く事、止まった担当をそのターンで動かす事、例外なく守る境界、ターンの終わり方だけを書き、3,500 バイトに収める。利用者に聞く事の一覧は核だけに置き、ほかの所と監査はそこを読む。費用、安全を弱める事、非公開の物を公開する事は、聞く事に入る。(2) 核は、起動の時に読むスキルと、毎回の心得（specs/pm/common-pm-per-terminal.md FR-036 の全文）で、同じ文を使う。会話が縮められた後も、核は全文で渡る。会話の始まりに入り切らない時は、利用者の指示を先に残し、核は名前だけにして、次の発言で全文を渡す。(3) 最初のターンの前に読む物は、スキルと `startup.md` だけとし、合わせて 9,500 バイトに収める。(4) 手順は、1 つの種類の行動ごとに 1 つのファイルに置き、スキルの一覧に、いつ読むかを書く。どの節も、ちょうど 1 つのファイルに入る。権限と安全の決まりの意味は、分ける前から変えない。（根拠：2026-12-31 と 2027-01-02 のオーナーの指摘。それまで、起動の時に読ませる 1 つのファイルが約 80 KB あり、3 割強は計画の記録の項目の説明で、話し方と、止まった担当を動かす決まりが埋もれていた）
- **FR-224（止まったままの担当を gwt が覚え、PM に言い直す）**: 担当が止まった事を PM へ 1 回伝えても（FR-3932-001〜003）、PM が何もしなければ、担当は止まったままになる。gwt は、止まった担当を、また動くか、待つ理由が分かるまで覚えておく。(1) 対象は、Issue に結び付き、プロセスがあり、ターンの無い担当とする。PM 自身、レビューの担当、Issue の無い窓は入れない。(2) 理由は、gwt が既に知っている物（レビュー、マージ、利用者の返事、同じ作業のほかの担当、終わった作業）と、担当か PM が `scheduler.wait` で残した待ちとする。理由のある間は言わない。理由が無くなってもまだ止まっていれば、新しい停止として数え直す。(3) PM が最後に聞いてから 10 分、30 分、2 時間たった時に、担当の名前、Issue の番号、止まっている時間、何回目かを付けて言い直す。3 回言ったら、その停止についてはもう言わない。複数の担当は 1 つの知らせにまとめる。(4) gwt は、見回りのたびに自分で見る。言い直す担当が無ければ、PM を起こさない。PM が止めてある間と、知らせがまだ届いていない間は、数えない。(5) 言い直しの文は、そのターンで動かす、列に戻す、理由を残す、のどれかを求める。（根拠：2027-01-02 のオーナーの指摘。7 人の担当が、利用者が PM に言うまで全員止まっていた。文の決まりではなく仕組みで防ぐ）
- **FR-225（見回りの途中に届いた利用者の言葉へ、先に答える）**: 利用者に見えるのは、ターンを終える言葉だけである。見回りの途中に利用者の言葉が届くと、PM は頼まれた事をすぐ始めても、見回りを最後まで終えるまで答えが見えない。(1) 核は、利用者の言葉を見回りより先にし、途中でも、頼まれた事をするか始めて、答えでターンを終える事を求める。残りの見回りは、gwt が起こした時に続ける。(2) gwt は、利用者の言葉が届いてからターンが終わるまでの時間を数える。見回りなど、ほかの事をしているターンの途中に届いた言葉では、その言葉と一緒に伝える。ツールがその時フックを呼ばなければ、次の道具の所ですぐに伝える。それ以外は 1 分たったら伝える。どちらも、1 分、その後は 2 分ごとに、待たせている時間と、答えでターンを終える事を言い直す。gwt がターンの終わりを止めた時は、利用者に見える答えを書いていれば、そこで数え終える。何も答えていなければ、数え続ける。(3) gwt からの言葉と、サブエージェントの道具では数えない。断られた道具には伝えた事が出ないので、次の道具で伝える。途中の言葉をフックで知らせない版のツールもあるので、ツールの会話の記録の終わりも読む。(4) 割り込まれて終わりの無いターンの言葉は、30 分までしか数えに入れない。(5) Codex は、動いているコマンドの様子を 1 回で 5 分まで待ち、その間は届いた言葉を読まない。PM の Codex は、project の checkout で動く古い PM の再開も含めて、1 回の待ちを 30 秒までにして起動する。コマンドはそのまま動く。(6) gwt に起こされた時の言葉は、終わった事、決める事、直っていない失敗だけとする。自分で越えた失敗と、いつもの見直しは知らせない。直っていない失敗は、自分でやり直すつもりでも知らせる。（根拠：2027-01-02 の実機の観察。v10.0.0-rc.9 の PM は、見回りの途中に届いた指示を数分で始めたが、答えが見えたのは約 9 分後だった。別の PM は、取り直せた読み取りの失敗を 2 回知らせていた）
- **FR-226（終わったターンは、次の周回を始めない）**: ターンが終わるたびに gwt がもう 1 周の見回りを始めさせると、利用者に答えた直後も、報告する事の無い時も、PM は読み取りと記録を続け、次に届いた言葉への答えが遅れる。(1) 見回りは、gwt の呼びかけ 1 つにつき 1 周とする。全体の PM がオンでもオフでも、ターンの終わりは次の周回を始めない。呼びかけは、変化があった時と、変化の無い間は間隔を延ばしながら届く（common-pm-per-terminal FR-026）。(2) 周回の決まりは、周回を頼む呼びかけと一緒に渡す。会話の中では 1 回だけ全文とし、その後は名前で指す（common-pm-per-terminal FR-036）。利用者の言葉と、そのほかの知らせには付けない。(3) 利用者の言葉で途中で終わった周回は、gwt が次の見回りでもう一度頼む。(4) PM の作業場所の更新は、これまでどおりターンの終わりに行う。FR-110 の park 計数、FR-154 の Stop での注入、ターンの終わりの間隔（FR-035）は、この要件で無くなる。
- **FR-227（答えた後の記録は 1 回の命令で済ませる）**: 利用者の言葉 1 つごとに、Q&A の報告、テーマの判断、依頼の仕分け、状態カードを別々の命令で残すと、PM は原文や一覧を読み直し、引用のための仕掛けを毎回書く。(1) `pm.turn.record` は、これらを 1 回で残す。PM は、種類、した事、課題の番号、テーマの判断、続ける仕事だけを渡す。利用者の原文、利用者が読んだ答え、保存済みの依頼は gwt が入れる。(2) 1 つの判断は、そのターンに届いた言葉すべてに効く。別の用件なら、言葉ごとに 1 つずつ渡せる。1 つの判断でテーマを作る時、テーマは 1 つだけできる。(3) 中身は、これまでの命令（`pm.report.post`、`pm.theme.record`、`pm.request_tasks.apply`、`pm.status.set`）が書く。それぞれの検査と権限は変わらない。書けなかった部分は名前を返し、同じ命令をもう一度送ると、残りだけを書く。(4) 答えの無いうちは残さない。(5) ターンの終わりの催促は 1 つの文にまとめ、答えの後に 1 回だけ出す。開いているテーマと依頼の名前を、この機械にある分だけ添えるので、PM は一覧を読まなくてよい。(6) 核は、答えに要る物だけを調べて先に答え、検索、課題の登録、順番、記録はその後にする事を求める。
- **FR-228（PM は、開発のスキルも利用者自身のスキルも読まない）**: PM は作業を渡す側で、自分では調べて作らない。スキルの一覧に開発の手順が並ぶと、PM はそれを使い始め、会話も長くなる。PM に配るスキルは、PM の手順、調整、担当の画面を読む物、gwt への要望、検索だけとする。計画、議論、課題の登録のスキルは配らない（FR-229）。Codex と Claude Code が自分で足すスキル（利用者のホームにある物と、ツールに付いてくる物）は、PM の起動の時だけ、名前で外す。利用者の設定とファイルは変えず、ほかの担当の起動も変えない。一覧が読めない時は、外さずに起動する。利用者がどの会話にも書いた決まり（`~/.codex/AGENTS.md`、`~/.claude/CLAUDE.md`）は外さない。
- **FR-229（仕様と計画は、専用の担当が、テーマの中のタスクとして書く）**: 取り回しをする PM が、仕様や計画まで自分で書くと、その間は利用者にも担当にも応えられない。オーナーの決定（2027-01-02）により、仕様と計画は専用の担当が書き、その作業も同じテーマの中の 1 つのタスクとする。
  - PM が自分で登録するのは、受け入れ基準がはっきりした小さな課題 1 件だけとする。それより大きい物、分ける必要のある物、今どうなっているか分からない物は、`pm.planning_task.create` の 1 回で計画のタスクにする。PM が書くのは、題、目的、材料、守ること、まだ決まっていないこと、テーマである。gwt が課題を作り、テーマの下に置き、種類「設計」で待ち行列に入れる。持ち主の仕様の確認も検索も、先に求めない（計画の担当の仕事）。同じ呼び出しを繰り返しても 2 件目は作らない。
  - 計画の担当への最初の指示は、実装の指示ではなく、計画の終わらせ方を示す。仕様と計画を書いて `design.check` を `ready` にし、作る作業を課題として登録し、それを計画の課題に一覧で残し、製品のソースを変えずに終える。仕様のファイルを変えた時だけ PR を出す。
  - 計画の担当が登録した課題は、gwt が、計画の課題と同じテーマの下に置く（theme-management FR-012）。待ち行列に入れる順は PM が決める。
  - 利用者にしか決められない事は、担当が自分で尋ねる（`decision.register`）。答えの前にできる事が無くなったら、担当は実行を「止まった」として終え、場所を空ける。答えが出たら gwt が PM を起こし、PM が同じ強さで待ち行列に戻すと、同じ会話の続きから進む。
  - PM は結果を確かめて計画の課題を認定し（根拠は `design.check`）、実装の順を決める。計画の会話の中の段取りは、PM の会話には入れない。
- **FR-230（周回の読み取りは 1 回の命令で済ませる）**: 1 周に 9 つの読み取りを別々に行うと、PM は大きい答えから要る所だけを拾うために、gwtd を包むスクリプトを毎回書く。読む量も呼び出しの数も増え、利用者への答えが遅れる。
  - `pm.round` は、`pm.status`、`scheduler.status`、`pane.health`、Board の全部、`decision.list`、`errors.list`、`concern.list`、`pm.request_tasks.read`、`pr.list` を gwt の中で読み、手を打つ必要のある所だけを返す。登録された PM だけが使える。
  - 同じ会話の 2 回目からは、前の周回と違う所だけを返す。増えた行と変わった行は中身を、消えた行は番号を、変わらなかった部分と、何も無い部分は名前を返す。会話が変わった時、会話が短くまとめ直された時、`full:true` の時は、全部を返す。待ち行列は並び順に意味があるので、変わったら全部を返す。
  - 伝えたと数えるのは、答えが PM に届いた時だけにする。届かなかった答えは、次の周回がもう一度返す。一度に出す行は 60 件までで、残りは `more_rows` に件数を出し、次の周回で返す。
  - 読めなかった部分は `could_not_read` に理由と一緒に出す。「何も無い」とは言わない。Board と失敗の記録は、読めなかった間の物を、次に読めた時に出す。
  - Board と失敗の記録は、書き込みが周回の読み取りより後になった物も、後の周回で必ず 1 回だけ返す。新しい会話の 1 回目は、新しい 60 件と、まだ解けていない停止の知らせを返し、それより古い物は件数を `older_rows` に出す。
  - Board の言葉は全文で返す。ほかの長い文は切って、切ったと書く。比べるのは切る前の文で行う。Concern の測り方は、そのまま実行する物なので切らない。利用者だけが決める質問は、待っている事だけを返し、問いの文は返さない。
  - 読み取りは 9 つ合わせて 25 秒で打ち切り、読めなかった部分を `could_not_read` に出す。PM が待つ上限は 30 秒とし、FR-155 の 5 秒の唯一の例外にする。5 秒の読み取り 9 回の代わりだからである。
  - 5 分より長く動きの無い担当は `quiet_since` で、追っている数より多いセッションは `session_gap` で、gwt が先に見分ける。
  - 周回を頼む呼びかけと周回の決まりは、この命令を 1 回読むよう求める。PM は購読をせず、gwtd を包むスクリプトを書かない。変化は gwt が呼びかけで知らせ、取りこぼしは次の周回に出る。前の版の呼びかけの文は、会話の表示では今までどおり gwt の言葉として扱う。
- **FR-231（欠陥や改善案は、報告で終わらせず作業にする）**: PM が「区別できません」「こうまとめる形が適切だと思います」と答えて終わると、直す仕事は利用者の手に残る。決まりの文だけでは止まらなかったので、gwt が確かめる（オーナー指摘、2027-01-03）。
  - 利用者の言葉への記録（`pm.turn.record`）は、見つけた物を `findings` に並べるか、`nothing_to_change` に直す物が無い理由を書く。どちらも無い記録は断る。見つけた物とは、PM の答えが欠陥、不足、分かりにくさ、よりよい形として挙げた物と、利用者がわざわざ聞いた裏にある不満や使いにくさである。意味を聞かれただけの時も含む。
  - 1 つの物には、直す課題、利用者に聞いた判断、PM が自分で済ませた事のどれか 1 つを付ける。課題は、開いていて、待ち行列にあるか動いている事を gwt が確かめる。まだ並べられない時は `waits_for` に何を待つかを書く。閉じた課題、無い判断は断る。
  - `nothing_to_change` なのに、答えか質問に、直す物がありそうな文がある時は、その文を読み返させて 1 ターンに 1 回だけ聞き直す。言葉の一致で決めはしない。同じ命令をもう一度送れば通る。
  - 直す課題の番号が最初の答えに無い時は、何を直すかと番号を、利用者への 1 文でターンを終わらせる。無ければ 1 回だけ求める。
  - 見回りなど、利用者の言葉で始まっていないターンでも、直す物がありそうな事を課題の番号なしで利用者に言った時は、1 ターンに 1 回、作業にするよう戻す。別の命令で記録を済ませた時も同じにする。
  - 先に答える事（FR-227）は変えない。求めるのは答えが利用者に届いた後である。事実、予定、状況を聞いただけの質問では、課題を作らない。
- **FR-212（発言の自動の受付）**: 人が PM に書いた発言は、PM が何の操作もしなくても受付待ち（未分類の pending source）に入る。原文の控えを PM の答えより先に残し、ターンの終わり、次の発言、PM の起動の時に、ツール自身の会話の記録にある同じ発言と照らして、一致した1件だけを FR-159 の stable identity で保存する。質問や雑談も入り、分けるのは PM がする。保存した依頼を読み直して確かめた控えだけを片付ける。照らせない控えと、保存に失敗した控えは残して次の機会にやり直し、件数を PM への要約に出す。読めない時は不明と出し、0件とは出さない。控えの文面だけでは、指示の権限も native identity も決めない。自動の通知、別のプロジェクト、登録済み PM ではない Session の発言では増えない。（2026-12-26 追記、#9172）判断待ちの列が PM の窓へ送る知らせ（取り下げ、戻した、答えが出た）も自動の通知とする。PM の問いへの利用者の答えは、人の言葉のままで、指示の根拠にできるが、判断待ちの列に残っているので、受付待ちには入れず、Q&A とテーマの記録も催促しない。知らせに人が書き足した文は、人の発言として受け付ける。
- **FR-213（案内の対象の分け）**: 生成する PM への案内のうち、gwt 自身の開発だけの決まり（外からの報告の受付、取り込みの列が使えないこと、取り込み後の検査の Issue、リリースの2段階、gwt のビルドの手順）は、`origin` が gwt 本体のリポジトリの PM だけに渡す。共通の決まりの統合先のブランチは、そのプロジェクトの統合先（FR-092 の repository identity）で書く。

### PM の書き込みと質問の線引き（2026-12-25、#9150・#9174）

- **FR-214（製品のコードは書き換えない）**: PM のセッションが、ファイルを書く道具（Edit、Write、apply_patch など）で、担当するプロジェクトの作業コピーの中のファイルを指したら、gwt は書く前に断る。断る文には、課題にして担当へ渡す手順を書く。PM 自身のチェックアウトも、担当の worktree も作業コピーに数える。全体の PM では、開いているすべてのプロジェクトの作業コピーが対象になる。PM の実行用ディレクトリ、メモの場所、一時フォルダー、ほかのリポジトリ、git が無視するファイルは通す。担当のセッションの動きは変えない。（根拠：FR-007 の境界と「production コードを直接書かない」という PM の決まりを、案内の文だけでなく仕組みで守る。#9150）
- **FR-215（質問は判断カードで出す）**: 登録済みの PM（全体の PM も）が、提供元の選択画面を開く道具を呼んだら、gwt は開く前に断り、判断として登録する呼び出しを、質問と選択肢を写した形で返す。登録した判断は、選択肢、おすすめ、選ぶと何が変わるかを付けて判断待ちに入り、答えは PM の会話へ届く（specs/pm/decision-queue.md FR-026）。名前や数字のように、選択肢で答えられない質問は、今までどおり会話で聞く。担当の無人の作業には specs/monitor/issue-monitor-autonomous-mode.md の仕組みが働き、人が始めた作業の選択画面は変えない。（根拠：specs/gui/pm-conversation-home.md FR-024、オーナー決定 2026-12-24。端末の中だけの質問には、利用者が気づかない。#9174）
- **FR-216（人が止めた物は人だけが戻す）**: 人が画面でプロジェクトを止めたとき、または自動の作業を切ったときは、いつ止めたかを、その設定と同じ保存で残す。残っている間、PM を含む画面の外からの ON は、何も変えずに `person_stopped` で断る。人が画面で戻すと記録は消える。PM が自分で切った物、障害などでひとりでに止まった物、この記録が無い前の版の設定は、FR-008 のとおり PM が戻せる。`scheduler.status` の `person_stops` で PM に見せ、PM は、動かしたほうがよい理由を人に伝えるところまでとする。（FR-175 の具体化、2026-12-26）

新しい停止なので、3 問（specs/skills/hooks-redesign-gate-triage.md、specs/core/execution-gate-removal.md FR-034）の答えを記録する。

| 停止 | 満たせるか | 見えるか | 誤って当たらないか |
|---|---|---|---|
| FR-214 | 満たせる。PM は課題の作成と順番待ちへの追加をいつでもでき、書き換えは担当が行う | 見える。断る文に、対象のファイル、理由、渡す手順、書いてよい場所がある | 当たらない。作業コピーかどうかは git の共通の置き場所で決め、git が無視するファイル、実行用ディレクトリ、メモ、一時フォルダー、ほかのリポジトリは通す。PM でないセッションには働かない |
| FR-215 | 満たせる。PM の質問は課題が無くても登録できる（decision-queue FR-026） | 見える。断る文に、そのまま使える登録の呼び出しがある | 当たらない。働くのは、登録済みの PM のセッションが選択画面の道具を呼んだ時だけ。道具の名前は完全に一致するものだけを見る |
| FR-216 | 満たせる。人が画面の Start か設定で戻せば、その場で通る | 見える。断る文に、人が止めたこと、何も変わっていないこと、戻す場所がある | 当たらない。人の操作の時だけ記録し、PM が切った物とひとりでに止まった物には残さない |
| FR-221 | 満たせる。PM か人が障害を閉じるか、直すための課題に番号を足せば、次の走査で始まる | 見える。待っている課題の理由に、何が壊れているか、終わりの条件、戻す担当が出て、`scheduler.status` の `incident` にも出る | 当たらない。PM か人が開いた時だけ働き、ひとりでには開かない。直すための課題、始まっている課題、レビュー、`minor` には当たらない |

決定（2026-12-26、実装時）：課題が「止まっている」と見なすまでの時間（FR-206）は 30 分とする。PM が見ても変化が無ければ、次は 1 時間、その後は 2 時間ごとにする。変化があれば 30 分に戻る。人の答えを待っている課題と、終わった課題は数えない。数え方は specs/pm/common-pm-per-terminal.md の FR-026 に置く。

既存の規則との関係（解決はしない。所在だけを挙げる）：

- 「変化の無いサイクルは黙る」（Issue #5306 の規律）、FR-151 の「全カテゴリが空のときだけ無出力終了できる」、AC-047 の「状態・影響・要求 action が同じ次 tick は Reports を新規投稿しない」、specs/pm/pm-window-chat-only.md FR-003 の「報告しないサイクルは画面に何も増やさない」は、「変化なし」という報告を出さない点で FR-204 と同じ向きである。
- 開いている課題に動きが無いことを問題として報告する（FR-206）と、同じ状態の次のサイクルは投稿しない（AC-047）のあいだで、止まったままの課題をどの頻度で報告し直すかは、どちらにも定めが無い。FR-150（未解消待ちは毎サイクル再掲する）と RPT（報告頻度）の優先関係も含めて、裁定が無い。
- FR-178（止まった作業は、理由と次の手つきで知らせる）は FR-206 と同じ向きである。

### PM になれるツール（オーナー決定 2026-12-24）

- **FR-PM-1224-1**: Hermes Agent、OpenClaw、OpenCode も、Claude Code、Codex、Grok Build と同じように PM になれる。gwt のスキルを読み、フックを受け、ターンの終わりに自分で続けられるツールだけを PM の候補にする。（根拠：オーナーの発言 2026-12-24「HermesもClaudeなどと同じ使い方にする」「PMにもなれる」）（2026-12-25 のオーナー決定で廃止：3 つのツールは対応から外した。PM になれるのは Claude Code、Codex、Grok Build。後継は specs/core/tools-and-accounts.md の FR-055）
- **FR-PM-1224-2**: gwt は、PM のスキル、協調のスキル、共有のスキルを、そのツールが読む場所へ PM の実行用ディレクトリの中で書き出す。設定の置き場所を示す環境変数も、同じ実行用ディレクトリを指す。利用者のホームの設定やスキルは変えない。（導出。根拠にした決定：FR-PM-1224-1）（2026-12-25 のオーナー決定で一部置き換え：対象は PM になれる Claude Code、Codex、Grok Build）
- **FR-PM-1224-3**: PM を始める最初の指示は、そのツールが対話のまま受け取れる形で渡す。1 回だけ答えて終わる起動の仕方は使わない。gwt が渡した最初の指示は、利用者の発言として会話にも報告にも出さない。（導出。根拠にした決定：FR-PM-1224-1）（2026-12-25 のオーナー決定で一部置き換え：対象は PM になれる Claude Code、Codex、Grok Build）
- **FR-PM-1224-4**: 会話の保存形式を gwt が読めないツールでは、gwt が PM の会話（利用者の言葉とターンごとの答え）を端末の中に記録し、ホームの会話に使う。担当の会話は記録しない。（導出。根拠にした決定：FR-PM-1224-1、specs/gui/pm-conversation-home.md）（2026-12-25 のオーナー決定で廃止：対象だった 3 つのツールを対応から外した。後継は specs/core/tools-and-accounts.md の FR-055）

### 2026-12-10 のオーナー裁定・明言（原典 Issue には無い。出所は共有ボードのアビサル連絡 2026-12-10 01:55。報告の原則は FR-203〜FR-207 が持つ）

- **FR-PM-1210-1（割当は PM が決める）**: 割当は PM が Issue ごとに決める。スケジューラーは自動で割当を決めず、PM の決定の実行（起動・枠・依存待ち）だけを持つ。種類と並びは PM への推奨候補の提示として使う。割当はコストの判断でもある。（オーナー裁定 2026-12-10「前提変更」。理由のオーナー明言：PM にコスト感も持たせたい）
- **FR-PM-1210-2（積むときに判断する）**: PM は決めた割当をスケジューラーへ積む。判断の時点は積むときである。スケジューラーは積まれた順に持ち、枠が空いたら次を起動する。（オーナーのモデル 2026-12-10）
- **FR-PM-1210-3（Issue ごとの決定と、その材料）**: PM は Issue ごとに、種類、熟練度（Level 1〜3）、推論、順番を決め、割当と一緒に渡す。決めていない推論は種類から出す（設計、照合・検証、バグ修正は高い、実装は標準）。決めた値は Issue に付き、担当を替えても残る。担当は空いている者に付け、急ぎの Issue は速さの設定が速い担当に回す。PM には担当の速さを見せる。担当の名前、アイコン、性格は割当の材料にしない。熟練度は、Issue の内容と、種類・熟練度・モデルごとの実績（件数、1 回で通った件数、差し戻し、所要）を見て選ぶ。熟練度は低い所から始める。小さく明確なものは Level 1、普通の作業は Level 2、設計だけは最初から Level 3 とする。検証で差し戻されたら、PM が 1 つ上げてやり直しを決める。自動では上がらない。差し戻しの多い種類は、次から始めの熟練度を上げる。実行環境の残り枠も材料として見せる。実績は担当の単位では集計しない。実行環境は、作業を始める時に gwt が選ぶ。実績で差が出ている種類などでは、PM がツールを指定できる。指定は優先であり、そのツールが上限なら同じ熟練度の別のツールで進める。人がモデル、熟練度、推論を選ぶ必要は無く、画面にも選ぶ所を置かない。人が操作で値を渡した時は、人の決定として記録する。（オーナー裁定 2026-12-24、2026-12-25。2026-12-10 の「着地率は担当単位」を置き換える。小さいものを 1、普通の作業を 2 とすることは設計者の決定）（2026-12-25 のオーナー決定で一部置き換え：担当の選び方と、担当の速さに関わる部分をなくす。値は、課題を積む時に渡し、積み直しても残る。後継は specs/core/work-slots.md の FR-009・FR-016）
- **FR-PM-1210-4（失敗後の扱い）**: 失敗した課題をやり直すか、別の担当へ回すかは PM が決める。試行予算（やり直しの上限）は残し、上限に達したら対応待ちにする。失敗の 4 分類は PM への報告の区分として使う。推論は自動で上がらない。（オーナー裁定 2026-12-10）（2026-12-25 のオーナー決定で一部置き換え：「別の担当へ回すか」をなくす。PM は、失敗した課題を積み直すか、課題を直すか、待ち行列から外すかを決める。後継は specs/core/work-slots.md の FR-012）
- **FR-PM-1210-5（PM が応答できないとき）**: PM が応答できない間、新規の割当は進めない。推奨候補で先に進める逃げ道は作らない。待ちの件数と時間を下部の帯に出す。すでに PM が決定した Issue の起動は、決定どおりに進めてよい。（オーナー裁定 2026-12-10）
- **FR-PM-1210-6（復元時の起動順序）**: 再起動などの復元では、PM とエージェントを同時に起動しない。PM を先に起動し、エージェントは PM の立ち上がりの後に起動する。（オーナー指示 2026-12-10。実行側の規則はスケジューラーの仕様が持つ）
- **FR-PM-1210-7（PM は専用に固定する）**: PM は専用に固定し、登録済みのエージェントから選ぶ形にしない。PM は設定（ツール・モデル・推論）を持ち、設定画面はエージェント設定と共通にする。PM は端末に 1 人であり、設定はプロジェクト単位にしない。PM のモデルは熟練度で持ち、PM の実行環境が使えないときは並びの次へ進める。（オーナー裁定 2026-12-10。詳細は agent-presets FR-021〜FR-024、launch-resolver FR-013）（2026-12-24 のオーナー決定で置き換え：「PM は端末に 1 人」は common-pm-per-terminal FR-014 の 2 段に替わった。PM を専用に固定すること、設定をプロジェクト単位にしないこと、熟練度で持つことは変わらない。削除せず明記して残す）（一部置き換え、2026-12-25 に明記：PM のモデルと推論は gwt が決め、人は選ばず、いつも Level 3 で動く（オーナー決定 2026-12-25）。後継は specs/pm/common-pm-per-terminal.md FR-032 と specs/monitor/launch-resolver.md FR-025。削除せず明記して残す）
- **FR-PM-1210-8（完了の認定）**: 完了の認定は PM が持つ（基準が証拠で満たされたか）。マージの観測は GitHub 連携、永続化と close／reopen は gwtd の精算処理が持つ。照合検証の結果は PM の認定の材料として扱う。（オーナー裁定 2026-12-10。詳細は issue-completion-settlement）

## 受け入れ基準

- **AC-001**（原典 Acceptance Scenario 1 / AS-PM-001）: PM ペインが常駐しているとき、ユーザーが会話で機能要望を伝えると、PM は要望を複数 Issue に分解し、登録テンプレート（AC checkbox・auto-merge ラベル既定付与）に準拠して登録し、gwt-spec 対象には plan/tasks を策定して readiness を満たし、意味的優先順位を priority に反映し、結果を会話で報告する。ユーザーの中間確認は発生しない。
- **AC-002**（原典 AS-PM-002）: キューに複数 Issue が並んでいるとき、ユーザーが「#N を今すぐ進めて」と伝えると、PM は launch_now で #N を priority 先頭化し即時スキャンをトリガーし、実装エージェントは Monitor の claim/slot 経由で起動され、同一 Issue への多重起動は発生しない。
- **AC-003**（原典 AS-PM-003）: ユーザー発話のない無人ループ中、PM が自律判断で autonomous_mode ON / auto-merge 付与を行うと、操作は成功し、以後のマージは #3200 強マージゲートを通過した場合のみ発生する。
- **AC-004**（原典 AS-PM-004）: PM が既に稼働しているとき、追加の PM 起動が要求されると、gwtd は新規起動を拒否し、既存 PM への resume を案内する。
- **AC-005**（原典 AS-PM-005）: PM プロセスが死亡したとき、次の復旧契機で PM は resume で自動再開し、会話履歴と判断文脈を引き継ぐ。
- **AS-PM-STALE-RESTORE**（FR-002・003、#8121）: 自動復元中に旧セッションの登録が失われ、所有者が未登録として復元を拒否した場合は、そのセッションに権限を与えず、現行の登録と自動起動設定で起動を再判定する。新しい登録を解除せず、自動起動が無効なら新規起動しない。
- **AS-PM-RESTART-RESTORE-FAILURE**（#8623、FR-026）: 保存 Session が自動復元対象外でも、設定の「PM」のタブの、新しい会話で始める操作で古い登録を解除し、新しい Session の起動を要求できる。保存 Session にネイティブ会話 ID がなければ、通常の Restart は理由を通知して新しい会話を要求する。保存済みの起動失敗を表示するときも、失敗理由と初回観測時刻を保持し、再開できない場合の次の操作として、新しい会話で始める操作を示す。
- **AS-PM-RESTART-FAST-EXIT**（#8121、FR-003）: 会話を記録する前に終わった PM は再開できないので、gwt は登録を解除して新しい Session を起動する。10 分以内にこれが続いたら、連続クラッシュと同じ間隔（0 秒、30 秒、120 秒、以後 300 秒）を空けて自動で起動し直す。待った後の起動も、会話が残っていればその会話を再開する。待っている間は起動の失敗として表示し、オペレーターの明示的な Restart は待たずに実行する。gwt が落ちた直後で、前の PM の動かした物がまだ残っているかもしれない時は、二重に動かさないように始めず、同じ間隔で確かめ直して、無くなっていれば続きから始める。全体の PM の場所を別の gwt が持っている時も、同じ間隔にする。
  - 会話がツールの側に残っていない時（Claude Code は古い会話を消す。Codex の記録も人が消せる）は、どちらのツールでも、その会話を開き直さない。登録を解除し、gwt の側の記録を引き継ぐ新しい会話で起動する。これが続く時も、同じ間隔を空ける。
  - 起動し直すたびに Session は新しくなるが、連続クラッシュの数は引き継ぐ。10 分以上動いたら、数え直す。待ちが終わったら、人が何もしなくても起動し直す。
- **AC-006**（原典 AS-PM-006）: Monitor がある Issue を NeedsHuman へ escalate したとき、PM がイベントを受信すると、PM は会話でユーザーに状況と選択肢を提示し、回答を反映（再キュー・hold・クローズ提案等）する。
- **AC-007**（原典 AS-PM-GUI-001）: rail/floating launcher から 1 click で PM を ensure/focus/center でき、PM badge/token と running/stopped/not-started が判別できる。（一部置き換え、2026-12-27 に明記：PM の専用の窓と、窓を開くボタンは無い。PM とはホームとプロジェクトの「PM」のタブで話す。PM が動いているか止まっているかが分かることは有効で、設定の「PM」のタブに出す。FR-018〜FR-021、specs/core/settings-and-profiles.md FR-037）
- **AC-008**（原典 AS-PM-GUI-002）: close confirmation が「次回 project open まで停止」を示し、profile 変更は pending restart と新規 conversation を示す。（一部置き換え、2026-12-27 に明記：PM の窓が無いので、閉じる時の確認も無い。設定を変えた後に起動し直しを待っていることと、新しい会話で始まることを示すことは有効で、設定の「PM」のタブに出す。FR-022、specs/core/settings-and-profiles.md FR-037）
- **AC-009**（原典 AS-PM-OPS-001）: fresh remote state に対する search→read→mutation→readback で duplicate/obsolete/labels を安全に curate できる。
- **AC-010**（原典 AS-PM-OPS-002）: priority write は fresh revision を基準に conflict を検知し、他者の順序を stale snapshot で消さず、理由を説明できる。
- **AC-011**（原典 AS-PM-OPS-003）: registered live PM だけが privileged direction を使え、stale/foreign PM は全操作 matrix で fail closed、merge gate は変更不能。
- **AC-012**（原典 AS-PM-RUN-001）: 各 reconcile cycle で Board/status/pane evidence を統合し、ready/blocked/error/quiet/merged/closed/crashed の slot/claim を矛盾なく settle する。
- **AC-013**（原典 AS-PM-RUN-002）: human-only question/visual verification は exact Issue/session の NeedsHuman/Paused item になり、slot を解放し、回答後に重複なしで resume する。
- **AC-014**（原典 AS-PM-RUN-003）: PM observer subscribe は GUI/materializer と区別され、launch request/notice を drain しない。
- **AC-015**（原典 AS-PM-RUN-004）: launch_now は target reservation と launchability preflight を持ち、対象不能時に無関係な Issue を起動しない。
- **AC-016**（原典 AS-PM-LC-001）: failover_restart は exact claim/delivery/window を stop→requeue→saved profile launch へ一体化し、active pane は 1 つだけ。元の担当のプロセスが動いたままでも、failover の後に枠が空く（2026-12-31、#9844。検証方法：自動テスト）。
- **AC-017**（原典 AS-PM-LC-002）: stop_only は exact target の authority/slot を revoke して terminal/held にし、requeue/relaunch せず repeated request は idempotent。
- **AC-018**（原典 AS-PM-SCOPE-001）: nested/fresh-home/別 GUI instance でも同じ project の既存 PM/agent/claim を検出し、pane 非表示を不在と誤認しない。
- **AC-019**（原典 AS-PM-IDEMP-001）: at-least-once event と crash resume でも Issue create、priority、NeedsHuman reply、milestone report の effect は at-most-once または同値である。
- **AC-020**（原典 AS-PM-COORD-001）: detached PM から purpose/current_focus/progress を更新でき、resident PM は source-delivery の commit/PR terminal contract と混同されない。
- **AC-021**（原典 AS-PM-DEP-001）: 長い HOME で daemon start/status/subscribe/launch_now が成立し、cache・subscriber・issue mutation 依存が live smoke 前に GREEN である。
- **AC-022**（原典 AS-PM-HANDOFF-001）: spec/plan/tasks 更新時、project-global exact implementation session に差分・section hash・required action が届き、不在/不達なら次回 resume/materialize まで durable pending、再読 ACK 後だけ実装継続となる。
- **AC-023**（原典 AS-PM-GOAL-001）: queued/active Issue が project goal と success metric、または明示的な maintenance/compliance category に trace され、孤立 work が説明可能になる。
- **AC-024**（原典 AS-PM-ROADMAP-001）: Now/Next/Later と milestone の target/exit criteria/health が fresh evidence で更新され、期限変更の理由と影響が残る。
- **AC-025**（原典 AS-PM-DEP-002）: dependency cycle、bundle、critical path、blocked owner、delay impact を検出し、#3165 の readiness を複製せず優先順へ反映する。
- **AC-026**（原典 AS-PM-CAPACITY-001）: WIP/aging/SLA/starvation/preemption が project 全体で可視化され、上限超過または starvation を policy に従って是正する。
- **AC-027**（原典 AS-PM-ROUTE-001）: 起動前に agent/model/runtime の capability・quota・token・cost を評価し、不能 profile を起動せず代替または NeedsHuman に収束する。
- **AC-028**（原典 AS-PM-GOV-001）: risk/assumption/options/decision rationale/change impact が revision と owner に束縛され、scope change が active work へ通知される。
- **AC-029**（原典 AS-PM-DELIVERY-001）: CI failure、review finding、merge conflict、acceptance snapshot/reviewed SHA drift を検知し、stale PASS を完了証拠に使わない。
- **AC-030**（原典 AS-PM-QUALITY-001）: DoR/DoD、coverage、flaky、architecture/debt gate が対象 scope に適用され、waiver は理由・期限・owner を持つ。
- **AC-031**（原典 AS-PM-RELEASE-001）: dependency/quality/verification/review/user confirmation を集約して release readiness を fail closed に判定し、公開結果を監視する。
- **AC-032**（原典 AS-PM-INCIDENT-001）: incident severity に応じて launch/merge/release を freeze または安全縮退し、recovery owner と postmortem follow-up を残す。（2026-12-27：新しい開始を止める部分と、担当と後の課題を残す部分は FR-221・AC-145 で満たす。取り込みとリリースを gwt が止める部分は、まだ無い）
- **AC-033**（原典 AS-PM-SEC-001）: vulnerability/secret/credential/license/SBOM signal を redaction 付きで triage し、critical 未解決時は release を block する。
- **AC-034**（原典 AS-PM-KNOW-001）: SPEC/Issue/README EN・JA/Memory の相互参照と freshness を検査し、stale artifact を owner task へ戻す。
- **AC-035**（原典 AS-PM-METRIC-001）: lead time/queue age/blocked time/failure rate/budget を revision-aware に集計し、不十分な標本では low confidence を明示する。
- **AC-036**（原典 AS-PM-NOTIFY-001）: severity・audience・channel・quiet hours・timezone を尊重し、critical のみ監査可能な urgent override を使う。
- **AC-037**（原典 AS-PM-AUDIT-001）: protected action が exact target/revision/reason/risk/policy version/outcome/readback を残し、secret を保存しない。
- **AC-038**（原典 AS-PM-RECUR-001）: recurring work が cadence/owner/next run/idempotency を持ち、重複 Issue や同時起動を作らない。
- **AC-039**（原典 AS-PM-PORTFOLIO-001）: v1 は単一 project から外へ mutation せず、portfolio 要求は依存と権限を持つ別 SPEC へ route される。
- **AC-040**（原典 AS-PM-COMPLETE-001）: agent 完了申告後、最新 SPEC revision と実装 SHA に対して全 acceptance criterion の証拠が揃い、#3200 強ゲートと必要な user verification が PASS した時だけ Done になる。
- **AC-041**（原典 AS-PM-HOOK-001）: PM session は実装向け gate / title-summary / progress / Work-Git reminder を受けず PM 専用文面のみ受け取り、同条件の非 PM session は従来どおり全て受ける。
- **AC-042**（原典 AS-PM-SLOT-001）: Error 終了・`exit 0`・レートリミットのいずれで終わった launch もスロットを解放し、原因不明の停滞ではスロットを保持する。
- **AC-043**（原典 AS-PM-STOP-001）: `pane.close` は 1 attempt を消費して backoff を設定し、budget 枯渇で `needs_human` に落ちる。close を繰り返しても同一 Issue を無限に再起動できない。
- **AC-044**（原典 AS-PM-STALL-001）: inbox 行の `last_activity_at` が hook 到達で進み、単一の時計として stuck 判定と読み手に同じ事実を返す。機構は原因を主張しない。
- **AC-045**（原典 AS-PM-OWNER-001）: SPEC 起点で起動した Work の owner が durable execution binding と同一表記で永続化され、その session の `workspace.ensure` / `workspace.update` が成立する。
- **AC-046**（原典 AC-3431-RPT-1）: 自発 Reports の既定を 3〜6 論理行の短い要約に統一し、結論・影響/担当・次の対応・必要な判断を、あるものだけ明確に示す。詳細は既存 Issue/Board/evidence へ分離し、内部 48 項目を全件転記しない。ユーザーが明示した詳細説明/Q&A は必要な情報量を保ち、黙って truncate しない。
- **AC-047**（原典 AC-3431-RPT-2）: 報告済みの同一 project/episode で状態・影響・要求 action が同じ次 tick は Reports を新規投稿しない。一方全件監督・元 ID/担当/再開条件/最終確認/未解消は既存 status/内部台帳に残る。内部記録をユーザー向け長文へ押し出さない。
- **AC-048**（原典 AC-3431-RPT-3）: 完了/重要な進展・影響や severity の変化・再発・新たな期限/必要 action を報告契機にする。新しい判断依頼は短く即時に、質問/推奨と理由/簡潔な選択肢または回答例を含める。未変更の同じ未回答全文を毎周期再掲しない。
- **AC-049**（原典 AC-3431-RPT-4）: 新 fatal/blackout/needsHuman/新 stale-unknown 等の重要な障害を digest 待ちで遅延させず、過去 FAIL/unknown/未解消を解決扱いしない。変更なしを理由に新しい重大事象や別 episode を抑制しない。
- **AC-050**（原典 AC-3431-RPT-5）: Claude/Codex と異なる 2 project の PM 生成物・通常報告経路へ同じ規則が適用される。project を跨いだ重複判定の混同 0、旧 Reports/正規 instruction と Session/turn の identity・既 durability・peer 分離を保持する。
- **AC-051**（原典 AC-3431-RPT-6）: 自動 prompt を人間 Q&A へ誤登録しない既契約と、人間の質問/依頼を正規 Q&A へ保存する既契約・同 caller/turn/instruction 認可を維持する。#5541 の負例と人間による通知引用の対照を保持し、Q&A gate 撤去や分類 prefix 拡大で本物の質問を落とさない。
- **AC-052**（原典 AC-3431-RPT-7）: 既存 hook/report の再現可能な trace/fixture で、多数未解消の初回は短報＋詳細参照、同状態の次 tick 投稿 0、新 fatal/新判断は即時各 1、解決は短報 1、別 project/episode・明示詳細要求を誤抑制しない正負対照を検証する。矛盾する旧生成句/test だけを新契約へ更新し、文字列存在だけで全受入としない。
- **AC-053**（原典 AC-3431-RPT-8）: current claim/既 Board/必要な shared hunk を通常 preflight して単一 writer で実装し、新 HEAD の正規検証/独立受入/必要 CI・scoped coverage/Ready・通常 auto-merge/fetched base 包含と、2 project の実生成/報告確認を保存してから RPT だけを精算する。親 #3431 と他 slice/旧 FAIL は未達のまま保持する。
- **AC-054**（原典 AC-3431-RPT-F1）: gwt native が typed summary/details を入力検査して永続化し、共通 Reports view で概要＋展開詳細を表示する。18k 字/48 項目の詳細、旧 body/legacy/peer/明示詳細 QA が欠落せず、guidance/CSS だけの修正では通らない。（一部置き換え、2026-12-27 に明記：共通の Reports の画面は無い。PM の報告は、ホームの会話とプロジェクトのログで読む。概要と詳細を検査して保存すること、長い詳細が欠けないことは有効。specs/pm/pm-report-window.md FR-002、specs/gui/logs-window.md FR-025）
- **AC-055**（原典 AC-3431-RPT-F2）: 同 material state の新 request/別 provider/再起動で visible report が増えず、request retry は同 receipt を返す。異 project/episode/新重大変化/再発を誤抑制せず、同 ID 別 payload・stale revision を拒否する。
- **AC-056**（原典 AC-3431-RPT-F3）: gwt 自身の decision 関数と通常 operation で、新 fatal/新判断は即時、routine 複数は 1 digest、不変 clock/文面変更だけは投稿 0、解決/訂正は短報 1 になる。decision reason/receipt を正に読戻せる。
- **AC-057**（原典 AC-3431-RPT-F4）: 同時 post、commit 前後 crash、response loss、partial append/fsync 失敗、旧新 record 破損、reader 互換/移行/更新境界の負例で重複・片書き・履歴欠落を防ぎ、unknown を成功扱いしない。
- **AC-058**（原典 AC-3431-RPT-F5）: 既 PM/foreign-project/Session/turn/instruction 認可、自動 prompt の QA 拒否、human joined capture 一回と成功保存後 ack、peer 分離を維持し、抑制 receipt や別 turn で QA 義務を満たさない。
- **AC-059**（原典 AC-3431-RPT-F6）: Claude/Codex の異なる 2 project で、実 `pm.report.post`→journal/decision receipt→`PmReportView`→実 Reports 表示を同一製品 code で確認する。source/header/served asset を確認し、generated phrase test だけや CSS ellipsis だけでは完了にしない。
- **AC-060**（原典 AC-3431-RPT-F7）: single writer/共有 hunk 調整、独立 source/移行/受入 review、通常 fresh final HEAD tests と実 headed dark/light、required CI/scoped coverage、Ready/通常 auto-merge/fetched base 包含を保存してから RPT/RPT-F だけを精算する。既 P0/正常 matrix を止めず、親 #3431/他 slice/旧 FAIL は保持する。

### #7007 設計項目からの統合（2026-12-05、バッチ B11）

- **AC-061**: Issue Monitor と PM の連携で、起動は Monitor だけが行い、人への提示は PM だけが行う。判断待ちは単一のキューに集約され、PM から Monitor への指示は型付き＋CAS ガード付きで行われ、プロジェクトの開始・停止は人の操作でのみ行われる（PM は報告と提案まで）。（検証方法：連携まわりの操作と判断待ちキューの確認）（#7007 項目62）（一部置き換え、2026-12-27 に明記：プロジェクトの開始と停止を人の操作だけに限る部分は廃止。PM も自動の作業を入れ切りできる。ただし、人が画面で止めた物を戻せるのは人だけである。ほかの分担は有効。FR-008・FR-216）
- **AC-062**: プロジェクト単位のページに PM のターミナルが無く、作業の一覧・担当予定に PM が作業の担当として現れない。PM のターミナルへの導線はホームとエージェント画面にあり、PM の出力画面からはホーム／エージェントへだけ戻れる（「作業へ戻る」が無い）。エージェント履歴には PM の行が含まれる。（検証方法：各画面の表示確認）（#7007 項目68・169）
- **AC-063**: 作業が止まったとき、設定のオン／オフによらず、PM が理由と次の手つきを添えて知らせる。（検証方法：止まった作業の通知の確認）（#7007 項目124）

### #7007 設計項目からの統合（2026-12-05、バッチ B18）

- **AC-064**: ホームの会話で PM が担当プロジェクトを自動決定し、定まらない場合は発話が「全体」の範囲タグで送信され、ブロックされない。@プロジェクト名 のメンションで明示した場合は、そのプロジェクトが話題カードのプロジェクトタグになる。（検証方法：ホームの会話での確認）（#7007 項目123。意味変更表 D3 として確定）（一部置き換え、2026-12-27 に明記：決まらない時に「全体」の印を付けて確定する部分と、話題のカードに出す部分は廃止。何の話かは全体の PM が決め、決めきれない時は候補を並べて選んでもらう。送信を止めないことは有効。FR-179、specs/pm/common-pm-per-terminal.md FR-018・FR-022、specs/gui/pm-conversation-home.md FR-016）
- **AC-065**: PM の優先度変更が型つき指示＋CAS ガードを通り、ユーザーの固定指定とぶつかる変更は直接変更されず判断待ちへ回る。（検証方法：優先度変更の操作確認）（#7007 項目176）（2026-12-27：「固定指定」は、人が画面で動かした順のこと。FR-016。検証方法：自動テスト）
- **AC-066**: アプリ設定の「あなたの PM」に PM 専用の実行環境リストがあり、並べ替え・追加・外すができる。最後の1件は「外す」が無効で理由が表示される。プロジェクトが無い・開いていない状態でも PM が動ける。（検証方法：設定画面の表示と操作の確認）（#7007 項目194）（一部置き換え、2026-12-25 に明記：実行環境の並びは端末に 1 つで、PM だけのリストは持たない。PM は同じ並びを上から使う（オーナー決定 2026-12-25）。後継は specs/monitor/launch-resolver.md FR-025 と specs/gui/agents-and-environments-screens.md FR-003。最後の 1 件を外せないことと、プロジェクトを開いていなくても PM が動けることは有効。削除せず明記して残す）

### 2026-08-07 Addendum: Unified Delivery Lifecycle and Actionable Ownership ＞ Stable Acceptance Scenarios（原典）

- **AS-PM-LIFECYCLE-IDENTITY**: layout root、linked worktree、detached PM、fresh HOMEから同一Issueを観測すると、同じproject store、Issue owner、logical Workへ解決し、active Workは一つだけである。
- **AS-PM-LIFECYCLE-ACTION**: agentがReady PR Gate未達で停止しようとすると、次操作のない終了は拒否される。自力解消可能なら同じagentが継続し、UI目視または不可逆判断だけがNeedsHumanとなる。
- **AS-PM-LIFECYCLE-DELIVERY**: 全Gate通過後、PR作成、CI/review対応、auto-merge、merged readback、Delivered化まで追加のユーザー指示なしで進む。Issue openは許容するがmerge後ahead commitはNeedsHumanとなる。
- **AS-PM-LIFECYCLE-RECOVERY**: rate limit、agent crash、pane停止、question waitの各経路でECR、Monitor、slotが一度だけ収束し、NeedsHuman回答後は同じexecution checkpointから再開する。
- **AS-PM-LIFECYCLE-RECONCILE**: stale Active、terminal launch index、PR link欠落、owner表記差はdry-runで同じrepair planを返し、安全条件を満たす場合だけ冪等に修復する。dirtyまたは競合状態は変更しない。
- **AS-PM-LIFECYCLE-MIGRATE**: 旧storeをhash付きquarantineへ退避し、projection再構築を再実行しても同じ結果になる。破損入力、writer競合、readback不一致はfail closedとなる。
- **AS-PM-LIFECYCLE-CLEANUP**: 7日未満、dirty、unpublished、live sessionありのresourceは削除されず、全条件を満たすresourceだけが整理される。
- **AS-PM-LIFECYCLE-VIEW**: WorkとMonitorは同じLifecycleSnapshot revisionから同一phase、consistency、responsible party、next actionを表示する。

### 2026-08-07 Addendum — PM Agent Command Plane ＞ Stable Acceptance Scenarios（原典）

- **AS-PM-CONTROL-INSTRUCT**: PM が実行中 Agent に追加指示を発行すると、command idが永続化され、安全境界で対象 Agent だけに提示され、Agent はaccepted receiptと反映予定checkpointを返す。
- **AS-PM-CONTROL-ACK**: Agent がcommandを拒否または完了すると、理由、current phase、safe checkpoint、responsible party、next actionがPMからreadbackでき、receiptの重複送信は一つへ収束する。
- **AS-PM-CONTROL-LIFECYCLE**: PM がpause → resume、stop → restart、reassignを実行すると、対象executionだけが安全に遷移し、無関係なpane / Workは継続し、同一作業の二重実行は発生しない。
- **AS-PM-CONTROL-GATE**: 未読 blockerまたはpending stopがあるAgentがdone、verify、PR、merge、execution completeへ進もうとすると、遷移はfail closedとなり、必要なcommand receiptまたはPM操作が構造化される。
- **AS-PM-CONTROL-RECOVERY**: Agent crash、rate limit、runtime socket障害、PM再起動後もpending commandとreceiptは失われず、exact successor generationがsafe checkpointから一度だけ再開する。
- **AS-PM-CONTROL-AUTH**: stale / foreign / ambiguous identityへのcommandは拒否され、対象外Agentに副作用がなく、拒否理由と監査履歴が残る。
- **AS-PM-CONTROL-VIEW**: PM画面とcanonical status operationは同じrevisionからcommand状態、ACK、deadline、responsible party、next actionを表示し、cancel / replace / escalateの操作結果をreadbackできる。

### 2026-08-07 Addendum — Generic PM Application Control Plane ＞ Stable Acceptance Scenarios（原典）

- **AS-PM-APP-NON-GWT**: gwt以外のrepositoryを開いてPMへ操作を依頼すると、Target Project自身のinstructions / skills / manifestsが使われ、gwt repository固有rulesやpathへアクセスせず、Agent・Issue・Work・PR操作がexact projectへ作用する。
- **AS-PM-APP-SELF-HOSTED**: gwt repositoryをTarget Projectとして開くと、Host ApplicationとTarget Projectのidentityは分離されたまま、同じcapability / receipt contractでgwt自身を開発できる。
- **AS-PM-APP-CATALOG**: PMが「何を操作できるか」を照会すると、利用可能operation、scope、effect、confirmation、restart impact、owner、input schemaがcurrent versionから返り、unsupported operationは候補と理由付きで拒否される。
- **AS-PM-APP-SETTINGS**: PMがproject-scopedの可逆設定を変更すると、effective preview→validate→apply→readbackが一つのreceiptに残る。validationまたはpersistが失敗すると旧設定へ戻り、secretはどの出力にも現れない。
- **AS-PM-APP-RUNTIME**: PMがproject focus、view detach、project close、daemon reconnect / restartを実行すると、各意味論が区別され、対象外project / Agentは継続し、restart impactと復旧結果がreadbackされる。
- **AS-PM-APP-SAFETY**: protectedまたはdestructive操作に有効なpre-authorizationもuser confirmationも無い場合、mutationは0件でNeedsHumanとなりslotを解放する。回答後は同じplanned actionが一度だけ実行される。
- **AS-PM-APP-ISOLATION**: 同じ名前のbranch / windowを持つ複数projectと複数clientが存在しても、explicit repo / project / session identityに一致する対象だけが変更され、app-global actionは明示scope無しでは拒否される。
- **AS-PM-APP-TRANSACTION**: 複数subsystemを跨ぐ操作が途中で失敗すると、rollback可能なeffectは復元され、復元不能なeffectはstructured partial receipt、responsible party、next safe operationを返す。再送は同じreceiptへ収束する。
- **AS-PM-APP-OWNER-INTEGRATION**: PM経由とGUI / CLI直接操作が同じdomain service、gate、revision、auditを通り、設定・Monitor・Agent・PRにPM専用の別正本を作らない。
- **AS-PM-APP-RECOVERY**: PM、gwtd、GUI、Agentのいずれかがcrash / restartしてもplanned actionとreceiptは復元され、stale ownerや別projectがoperationを継続できない。

### 2026-08-07 Addendum — Generic PM Application Control Plane ＞ Additional acceptance matrix（原典）

- **AS-PM-APP-ACTIVE-TAB-RACE**: project Aのclient / PM requestを受付後にprocess-global active tabがBへ切り替わっても、status / settings / restart / priority / launch / notificationはAだけへ作用する。
- **AS-PM-APP-STALE-PRINCIPAL**: stale registration、foreign root / symlink alias / session / worktree / host instance、古いruntime generation / capability epochでmutationすると、全component stateはbyte-identicalのままrefusal receiptが返る。
- **AS-PM-APP-DAEMON-DEGRADED**: daemon不在時はreadがdegradedであることを明示し、protected mutationはlocal fallbackせず、responsible ownerとreconnect / retry導線を返す。
- **AS-PM-APP-POLICY-RESOLUTION**: non-gwt Target Projectではそのprojectのinstructions / skills / runner / PR policy revisionがreceiptに残り、gwt固有policyが混入しない。

### PM Completion Certification and Fenced Close (2026-08-07) ＞ Acceptance scenarios — PM verified close（原典）

- **AS-PM-CLOSE-MERGED**: Given a producing agent whose acceptance checks pass and whose PR is merged into the expected base, when PM resolves a current Completion Certificate and requests close, then the peer pane, session, Monitor slot, and Work projection converge to one terminal receipt without user intervention.
- **AS-PM-CLOSE-OPEN-PR**: Given an idle agent with a Draft/open/closed-unmerged PR or no PR, when PM evaluates close, then close is refused without mutation and diagnostics name the missing owner/action; idle alone never grants eligibility.
- **AS-PM-CLOSE-STALE-EVIDENCE**: Given HEAD, verification, PR, target revision, PM registration generation, or agent session generation changed after certification, when close is attempted, then the certificate is stale, no pane or Monitor state changes, and PM must re-resolve evidence.
- **AS-PM-CLOSE-CANCEL**: Given unfinished work must stop, when PM selects cancel/stop rather than complete, then code and logs are preserved, the reason and next owner are durable, and no completion/merge claim is produced.
- **AS-PM-CLOSE-RECONCILE**: Given close acknowledgement times out after a partial effect, when PM retries with the same idempotency key, then Host re-reads canonical state and returns the existing receipt or finishes missing projections without requeue or duplicate terminalization.
- **AS-PM-CLOSE-PARITY**: The merged-close, refusal, stale-evidence, and reconcile scenarios pass against both a non-gwt fixture repository and the gwt self-hosted repository using only Target adapters for project-specific rules.

### 2026-08-10 Addendum — Resident-loop continuity（定期 wake・subscribe fallback・park 判定是正） ＞ Stable Acceptance Scenarios（原典）

- **AS-PM-WAKE-PERIODIC**: Given Monitor enabled・キュー非空・PM が park 済み・新規 signal 差分なし, when daemon scan tick が経過する, then PM pane に wake prompt が注入され、次周回で supervision（Board/pane 照合）が実行される。
- **AS-PM-WAKE-RUNTIME**: Claude Code PM / Codex PM のどちらで起動しても、外部手作業なしに periodic wake が成立する（Claude は harness ジョブ、Codex は daemon 経路）。
- **AS-PM-SUBSCRIBE-FALLBACK**: （2027-01-02、FR-230 で廃止）Given daemon endpoint 未登録, when 周回が daemon.subscribe に失敗する, then 同一周回内で polling reconcile が完了し、degraded 表示を伴って周回が成功として記録される。
- **AS-PM-PARK-HELD**: （2027-01-02、FR-226 で廃止）Given error pane または承認待ち pane が存続, when 空周回が連続する, then park 計数は上限に達せず、PM は周回を継続する。

### 2026-08-10 Addendum: PM が自律主体でなく指示待ち窓口に退行する（実測） ＞ Stable Acceptance Scenarios（原典）

- **AS-PM-AUTONOMY-001**: Given PM が起動し queue に意味的優先順位が未設定, when 1 周目の reconcile が完了する, then PM はユーザーへ選択肢を問わずに priority を決定・書き込み・readback し、順序理由を durable note に残した上で、実行結果として報告する。
- **AS-PM-AUTONOMY-002**: Given signal 差分ゼロの cold start 周回, when PM が周回する, then standing mandate（priority 検査・curation・supervision）が実行され、「差分なし」を理由にした待機応答は発生しない。
- **AS-PM-AUTONOMY-003**: Given PM が可逆かつ owner scope 内の作業を検出, when その作業が standing mandate に属する, then PM は実行してから報告し、事前の可否確認を行わない。不可逆・product 判断・NeedsHuman のみが事前提示の対象になる。
- **AS-PM-CONFIG-001**: `issue.monitor.config.set` の `enabled` / `autonomous_mode` を ON にする権限について、guidance 文面と gwtd 実装の判定が一致し、PM から ON にできない場合は Monitor 無効状態が NeedsHuman として提示される。
- **AS-PM-SUBSCRIBE-WIN**: （2027-01-02、FR-230 で廃止）Given Windows の PM session, when `daemon.subscribe` が platform 未実装で失敗する, then 同一周回内で polling reconcile が完了し、periodic wake も成立して、PM は degraded 明示のまま無人周回を継続する。

### 2026-08-10 Addendum: PM が自律主体でなく指示待ち窓口に退行する（実測） ＞ 訂正後の Stable Acceptance Scenarios（原典）

- **AS-PM-CONFIG-001（改訂）**: Given GUI が登録した PM セッション, when `issue.monitor.config.set` で `enabled` / `autonomous_mode` を ON にする, then PM 特権判定が成立して受理される。Monitor が無効かつ PM が ON にできない構成では、その状態が NeedsHuman として提示される。
- **AS-PM-STORE-001**: Given GUI が project を開き PM worktree を materialize した状態, when PM が `project_root` を省略して `issue.monitor.status` / `priority.set` / `pm.status` を実行する, then 参照・書き込み先は GUI project と同一 store になり、`pm.status` は `registered: true` を返す。
- **AS-PM-STORE-002**: Given store 同定が一致しない状態, when PM が `issue.monitor.*` の書き込みを行う, then 操作は成功応答を返さず、取り違えを PM が観測できる形で失敗する。（2026-12-26 置き換え）FR-115 の 2 つの形のうち、正しい置き場にそろえる形を採った。PM の作業フォルダーからの操作は、いつもその PM のプロジェクトの置き場に届くので、食い違ったまま断る場面は無い。後継は AS-PM-STORE-001。

### 2026-08-10 Corrective Addendum — GUI-only scheduled driver authority（Issue #3505） ＞ Corrected acceptance scenarios（原典）

- **AS-PM-WAKE-PERIODIC-GUI**: Given Monitor enabled・autonomous mode・launch profile・launchable queue item・daemon authority 不在, when GUI scheduled tick が経過する, then tao event loop を block せず single-flight worker が claim / delivery / launch progress を生成し、queue-only の quiet PM も同じ snapshot で wake される。
- **AS-PM-WAKE-PERIODIC-FENCED**: Given live daemon authority fence, when GUI scheduled tick が経過する, then GUI は remote scan / claim / launch effect を生成せず daemon に退避する。worker 開始後に fence が現れた場合も commit 前の再確認により二重 effect は発生しない。
- **AS-PM-WAKE-PERIODIC-BOUNDED**: Given scan が interval より長い, when tick が重複する, then project ごとの in-flight は 1 件に制限され、GUI event loop は応答可能なままで backlog を連続実行しない。

### 2026-08-13 Corrective Addendum — same-repository daemon subscribe routing (Issue #3492) ＞ Stable Acceptance Scenarios（原典）

- **AS-PM-SUBSCRIBE-SIBLING-001**: Given project worktree の connectable Unix daemon endpoint が同じ repository に 1 件だけ存在し PM worktree の exact endpoint は存在しない, when PM worktree から `daemon.subscribe` を実行する, then sibling endpoint 自身の scope / token で handshake と Subscribe ACK が成立し、bounded timeout 後に exit 0 になる。
- **AS-PM-SUBSCRIBE-EXACT-001**: Given caller exact endpoint と sibling endpoint がともに存在する, when `daemon.subscribe` を実行する, then exact endpoint だけを選択し sibling scan の結果で authority を置き換えない。
- **AS-PM-SUBSCRIBE-AMBIGUOUS-001**: Given caller exact endpoint がなく同じ repository に利用可能 sibling endpoint が 2 件以上存在する, when `daemon.subscribe` を実行する, then 任意の daemon へ接続せず fail closed になり、candidate count と exact recovery guidance を表示する。
- **AS-PM-SUBSCRIBE-EVIDENCE-001**: Given live な malformed / scope-mismatched exact metadata または unreadable sibling evidence が存在する, when resolver が評価する, then sibling fallback で隠さず診断付きで拒否し、endpoint metadata を削除しない。dead exact endpoint と stale / unsupported sibling endpoint は live candidate として数えない。
- **AS-PM-SUBSCRIBE-NONE-001**: Given exact endpoint も利用可能 sibling endpoint も存在しない, when `daemon.subscribe` を実行する, then exit 2 になり、requested scope / path と daemon start / exact-worktree retry の recovery guidance を表示する。

### 2026-08-14 Addendum: Grok Build PM Launch Profile (#3557) ＞ Acceptance scenarios（原典）

- **AS-PM-GROK-SELECT**: Given `grok` is installed, when PM settings open, then Grok Build appears with canonical display name and can be saved with optional Model/Effort values.
- **AS-PM-GROK-CONFIGURED-MISSING**: Given a project already configures `grok` and the command is temporarily missing from PATH, when settings render, then the configured choice remains visible and no silent profile rewrite occurs.
- **AS-PM-GROK-LAUNCH**: Given a Grok PM profile with model and effort, when PM is started or explicitly restarted, then the process argv contains the requested values and `$gwt-pm` resolves from the Claude-compatible mirror.
- **AS-PM-GROK-PENDING**: Given a live PM and a configured agent/model/effort change, when the status refreshes, then Pending is visible until restart and the running profile remains unchanged.
- **AS-PM-GROK-COMPAT**: Given legacy PM prefs/registration records without model/reasoning projection, when loaded, then they remain valid and missing values mean provider default.

### 2026-08-14 Corrective Addendum: Issue #3569 — Windows launch_now ＞ Acceptance scenarios（原典）

- **AS-PM-LAUNCH-WIN-001**: Given Windows, no runtime daemon, a live GUI project tab, an enabled Monitor, and a valid pane capability, when the PM requests `launch_now`, then priority is persisted, the GUI accepts one immediate project scan, and the command reports immediate delivery.
- **AS-PM-LAUNCH-UNAVAILABLE-001**: Given no reachable GUI/daemon authority or a rejected request, when `launch_now` persists priority but cannot hand off the scan, then it reports the partial result and typed unavailable diagnostic, never `next-scheduled-scan`.
- **AS-PM-LAUNCH-RACE-001**: Given a scheduled scan is already in flight, when an immediate request arrives, then no parallel project scan or duplicate claim is created; the request returns a retryable unavailable result unless a distinct rerun reservation is durably accepted.
- **AS-PM-LAUNCH-SCOPE-001**: Given a stale/invalid capability, foreign project identity, missing project tab, or disabled Monitor, when the command plane receives a request, then no project scan is enqueued and the result identifies the rejected boundary without exposing secrets.
- **AS-PM-LAUNCH-RESULT-001**: Given any delivery outcome, then tests can distinguish priority persistence from immediate handoff, and a platform-stub failure cannot silently degrade into a claimed scheduled delivery.

### 2026-08-14 Corrective Addendum: Issue #3572 — PM worktree freshness ＞ Stable acceptance scenarios（原典）

- **AS-PM-WORKTREE-FOLLOW-001**: Given an existing PM worktree at commit A and `origin/develop` advanced to B, when the PM is restarted or reaches the next safe resident-loop boundary, then the same canonical worktree path has detached HEAD B before the next PM turn and no branch ref is moved.（一部置き換え、2026-12-27 に明記：枝から離れた HEAD（detached HEAD）にする部分は廃止。PM の作業場所は PM 専用の枝を持ち、失うコミットが無い時だけ、その枝を `origin/develop` まで進める。次の番の前に最新へ追いつくことは有効。specs/pm/resident-pm-project-config-isolation.md の対象外の節が挙げる #4448）
- **AS-PM-WORKTREE-SCRATCH-001**: Given legacy PM scratch under `tasks/` or root `pm-notes.md`, when the integration ref advances and refresh runs, then note contents are preserved under project-state, the legacy files no longer dirty the PM worktree, and refresh/cleanup proceeds. Unknown user work or migration collision is preserved and blocks mutation with a visible reason.
- **AS-PM-WORKTREE-STALE-001**: Given fetch, inspection, re-point, or managed-asset refresh fails, when the PM remains available, then `pm.status` and the next PM context expose typed stale/unknown state, the optional behind count and its observation basis, and the PM includes the degradation in its first report instead of silently claiming current behavior.
- **AS-PM-WORKTREE-TURN-001**: Given the remote ref advances during an active PM turn, then HEAD/index/worktree remain unchanged through that turn; refresh occurs only after Stop or before a quiet wake/fresh process boundary.
- **AS-PM-WORKTREE-ASSETS-001**: Given a successful re-point, when the next PM turn starts, then runtime-specific managed hooks and both applicable `gwt-pm` mirrors have been regenerated at the new HEAD boundary.

### 2026-08-15 Corrective Addendum: Issue #3578 — PM safe stop and stalled recovery ＞ Stable acceptance scenarios（原典）

- **AS-PM-CONTROL-AUTH-001**: Given identical exact target input, the registered PM succeeds, while an ordinary agent, stale/replaced PM, missing Session, and foreign-project caller are refused with byte-identical Issue Monitor prefs. Concurrent PM replacement cannot pass between authorization and the Issue prefs commit.
- **AS-PM-CONTROL-TARGET-001**: Given a registered PM but a missing/stale claim, delivery, or window/generation component, the operation returns the matching typed mismatch and changes no launch, queue, receipt, or authority state.（一部置き換え、2026-12-27 に明記：窓の名前の違いや抜けで拒む部分は廃止。PM の停止と引き継ぎは窓を照合せず、gwt が持っている窓を返す。占有や配達の違いを拒み、何も変えないことは有効。specs/core/execution-gate-removal.md FR-005）
- **AS-PM-CONTROL-STATUS-001**: Given a launched or materializing Issue, daemon and offline status return the same complete control target (generation, claim/owner, delivery, teardown window, and profile fingerprint), plus the authoritative pane state, a typed runtime-consistency result, and a structured wait reason. Explicit provider-limit and approval signals remain distinct; an unresponsive reason is reported only when the canonical stuck predicate is satisfied, never from elapsed time alone. Legacy generation 0 exposes only proven fields and per-action readiness; source-profile absence refuses recover rather than being synthesized. A resident daemon status older than the disk control-state revision is merged/rebased before the CLI returns it.
- **AS-PM-CONTROL-REPLAY-001**: Given a committed control receipt, replaying its operation ID and fingerprint returns the same receipt without a second authority advance, queue insertion, or notice; conflicting reuse is refused.
- **AS-PM-STOP-HELD-001**: Given an exact active launch, stop frees its slot, durably records the reason, moves it to held/NeedsHuman, does not queue it, and treats the later old-window close as inert. Its old claim is released through the durable effect journal, and cleanup failure remains visible without reviving or queueing the held Issue.
- **AS-PM-RECOVER-PENDING-001**: Given an exact launched window, recover frees the slot and records a visible recovery-pending receipt, but the Issue is not runnable and no successor can launch before the exact old-window close. Its exact old claim remains renewed across TTL while teardown is pending, so another host cannot acquire the Issue.
- **AS-PM-RECOVER-QUEUE-001**: Given the exact old-window close for recovery pending, the Issue remains quarantined until its exact old GitHub claim release also settles; after both, it moves once to the priority head with a fresh-Session requirement, keeps its retry budget, and becomes a next-scan candidate. Both daemon delivery and GUI local fallback persist the same settlement and report whether an immediate scan is required. A duplicate or foreign close changes nothing.
- **AS-PM-RECOVER-CLOSE-001**: A `WindowClosed` matching pending control settles teardown without attempt/backoff and never directly queues held stop. A close not matching pending control keeps FR-066's bounded retry semantics unchanged.
- **AS-PM-RECOVER-QUARANTINE-001**: Given recovery pending, ordinary candidate reconciliation, priority changes, launch-now, stale-launch expiry, restart, and cross-process rebase leave the Issue outside every runnable queue until the exact old-window close settles it.
- **AS-PM-RECOVER-MATERIALIZING-001**: Given an exact durable delivery not yet claimed by a materializer, recover may skip pane teardown but stays claim-release-pending until the confirmed claim is gone. Given a claimed delivery, recover records pending against its exact materializer identity and cannot prepare claim release until exact close/failure/absence proof. A legacy direct launch without durable proof cannot use either fast path.
- **AS-PM-RECOVER-DURABLE-001**: Given process restart, daemon rebase, or immediate-scan publish failure, pending/queued recovery state and its reason/receipt survive without resurrecting the old launch or fabricating delivery success.
- **AS-PM-RECOVER-GENERATION-001**: Given revocation at generation N, stale/legacy Launched, LaunchFailed, AgentFailed, Heartbeat, WindowClosed, scan completion, and rebase inputs at or below N cannot restore authority, terminalize/update a successor, or bypass pending—even after receipt eviction. The first admitted successor is strictly above N.
- **AS-PM-RECOVER-RECONCILE-001**: Given an exact pane already disappeared but its close event was lost, authoritative absence reconciliation records its inventory revision and settles teardown once. Unavailable/ambiguous/still-present inventory leaves pending byte-identical.
- **AS-PM-FAILOVER-FENCE-001**: Given failover of a launched window, the same teardown fence prevents a successor until pane and claim settlement; after settlement the request-time saved profile snapshot is used exactly once even if the global profile changed meanwhile.
- **AS-PM-CONTROL-AMBIGUOUS-001**: Given atomic rename became visible but parent sync failed, the first response is outcome-unknown with its operation ID. Replaying that ID converges and syncs the exact receipt/state without a second authority advance, release effect, or queue mutation.
- **AS-PM-CONTROL-COMPAT-001**: Given legacy prefs and legacy stop/failover payloads without operation IDs, loading and execution remain compatible, while every new response returns a receipt ID and PM guidance uses the replay-safe form.

### 2026-08-15 Addendum: Settings > Project Manager configuration（Issue #3508） ＞ Stable acceptance scenarios（原典）

- **AS-PM-SETTINGS-SURFACE-001**: Given an active project, when Settings opens the `Project Manager` tab, then auto-start, agent, model, and loop interval controls render in English from that project's latest `PmStatus`; a missing interval renders as 60 seconds.（一部置き換え、2026-12-27 に明記：エージェントとモデルを選ぶ部分は廃止。PM のモデルは gwt が決め、設定の「PM」のタブには、使うアカウントへの入口、自動で始めるか、見に行く間隔を置く。設定のタブで、今の状態に合わせて英語で出すことは有効。specs/core/settings-and-profiles.md FR-037、specs/monitor/launch-resolver.md FR-025）
- **AS-PM-LOOP-INTERVAL-001**: Given interval 60 and a running PM, when the user enters 9, then no frontend mutation event is emitted, `pm-settings.json` remains byte-identical, and an English minimum-10 error appears. When the user enters a valid integer, then the backend atomically persists it, returns it in `PmStatus`, keeps the running PM registration unchanged, and the next Stop-gate / quiet-wake eligibility evaluation reads the new value without restart.
- **AS-PM-SETTINGS-SINGLE-SOURCE-001**: Given either the rail gear or command-palette PM settings command, when it is activated, then Settings opens directly on the `Project Manager` tab and no standalone PM settings overlay or duplicate PM state/event/persistence path exists.
- **AS-PM-SETTINGS-PROJECT-SCOPE-001**: Given multiple open projects or Settings windows, when the active project changes or a PM setting is updated, then every mounted shared editor refreshes from the newly active project's `PmStatus` and no value leaks across project scope.
- **AS-PM-SETTINGS-VISUAL-001**: Given dark and light themes in headed Chromium, the PM Settings tab, controls, validation, focus states, and help text use Operator tokens and shared primitives with zero console or page errors.

### 2026-08-24 Corrective Addendum — PM operational responsibility and evidence discipline（Issue #3711） ＞ 受け入れシナリオ（原典）

- **AS-PM-BOUNDARY-001**: PM guidance が standing mandate、explicit user approval、always prohibited を区別し、code ownership、installed binary、cross-PR CI、user environment、deputy delivery の境界と監査記録を明記する。
- **AS-PM-EVIDENCE-001**: branch、PR、process、Monitor 状態の判断が同一周回の観測値に基づき、Observed / Inferred / Unknown を区別し、誤り判明時に次の発言で訂正する。
- **AS-PM-BOARD-READ-001**: 毎 reconcile cycle、前回 cursor 後の `blocked` / `handoff` / `decision` と active owner の `status` を本文まで読み、全文読了後だけ observation cursor を進める。
- **AS-PM-CLOSE-PREFLIGHT-001**: live Monitor launch への bare pane close または Monitor lifecycle mutation の直前に fresh exact target と owner の最新 Board 本文を確認し、直近の生存・待機報告を stale pane として閉じない。successful canonical lifecycle operation が返す inert pane は operation result と fresh `pane.list` で照合し、既に remove / replace された Monitor target を再解決しない。この teardown でも current-cycle Board read と liveness guard を継承し、実行理由と結果を Board に残す。

### 2026-08-26 Corrective Addendum — terminal pane triage and disposition（Issue #3756 / #3531） ＞ 受け入れシナリオ（原典）

- **AS-PM-TERMINAL-INVENTORY-001**: 毎 reconcile cycle、PM は `pane.list` から `stopped` / `error` / delivery-settled `idle` の候補を列挙し、pane/session/Issue/Work identity を fresh Monitor・Work evidence と相関する。idle だけを理由に terminal と判定しない。
- **AS-PM-TERMINAL-RECOVERY-001**: 候補 pane の delivery が未確定または未配信なら、PM は最新 Issue / ECR と authoritative merge・release evidence を照合し、必要な recovery Issue または requeue を durable に確定してから cleanup を検討する。cached `linked_prs`、Board 投稿、scrollback のいずれか単独を delivery 証拠にしない。
- **AS-PM-TERMINAL-RETENTION-001**: 未読・未記録 error、未起票の失敗、`needs_human` 裁定に必要な pane、未settled idle は保持される。失敗理由と recovery/disposition が canonical Issue Monitor / Issue / Board 記録へ残り、pane が exact inert target と再確認された場合だけ close できる。
- **AS-PM-TERMINAL-DISPOSITION-001**: 周回の最後に pane / owner / delivery・diagnostic state / disposition を含む digest を出し、keep・recover・close の理由と close receipt を報告する。

### 2026-08-26 Corrective Addendum — explicit project-scoped daemon subscription（Issue #3596） ＞ 受け入れシナリオ（原典）

- **AS-PM-SUBSCRIBE-SCOPE-001**: caller cwd と `params.project_root` が異なる時、`daemon.subscribe` は明示 root から requested scope を解決し、その scope に対する #3492 endpoint resolver と authenticated handshake を使う。同じ明示 root の `issue.monitor.status` と status event は `enabled`、`autonomous_mode`、`max_active_agents ↔ max_active`、`queue_len ↔ queue.length`、`active_count ↔ active_launches.length` が意味的一致する。
- **AS-PM-SUBSCRIBE-OMISSION-001**: `params.project_root` を省略した時、subscribe は caller cwd を requested root とし、既存の exact-first / unique live same-repo sibling / ambiguity fail-closed behavior を変更しない。
- **AS-PM-SUBSCRIBE-INVALID-001**: 明示 root が存在しない、directory でない、または canonicalize 不能な時、subscribe は cwd へ fallback せず診断付きで fail closed する。未知または typo parameter も黙って無視しない。
- **AS-PM-SUBSCRIBE-PROVENANCE-001**: 各 `issue_monitor` event の outer payload は additive な `project_store` を持つ。その shape は既存 operation envelope と同一で、`project_store.project_root` は actual selected daemon scope の canonical readable path、`hash` / `source` / `identity_resolved` / `store_path` は同じ actual store を表す。decoder はこの provenance を失わない。
- **AS-PM-SUBSCRIBE-OBSERVER-001**: 明示 root の有無や sibling routing にかかわらず subscriber は read-only observer のままであり、GUI/materializer を偽装せず launch request、NeedsHuman notice、claim preparation を drain しない。

### 2026-08-29 Phase 25 safe-boundary clarification（Issue #3572）（原典）

- **AS-PM-WORKTREE-TURN-001 clarification**: if `origin/develop` advances during an active turn, the checkout remains byte-stable through `Stop`. A completed-Stop continuation refreshes before continuing; a later human or injected wake prompt refreshes in its managed pre-turn hook before the model observes repository files. A malformed or old quiet timestamp never grants mutation authority.

### 2026-08-29 Delivery Reconciliation Addendum — Issue #3578 Phase 24R ＞ Additional stable acceptance scenarios（原典）

- **AS-PM-CONTROL-REOPEN-001**: Given the partial #3578 checkout and the completed reference commit, when Phase 24R is implemented, then only behavior required by T250–T258 and the current review findings is ported; focused tests compile and pass before full verification.
- **AS-PM-CONTROL-INVENTORY-REVISION-001**: A periodic vanished-window observation cannot settle teardown unless the server-authored inventory revision is newer than control admission and the exact source identity is absent.
- **AS-PM-CONTROL-EXECUTION-SETTLEMENT-001**: Ordinary pane close and exact absence settlement must settle or fence the matching execution generation before they requeue, delete, or replace Monitor identity. Late events cannot affect a successor.
- **AS-PM-CONTROL-RENEW-CROSS-PLATFORM-001**: Every local claim-effect driver, including non-Unix implementations, handles `RenewClaim` with the same retained-claim invariant or fails closed; it cannot silently omit renewal.
- **AS-PM-CONTROL-REVIEW-CONSISTENCY-001**: Pinned-profile fallback uses launched control identity; explicit-null source identity is not reinterpreted as a fallback; RFC3339 expiry comparison is chronological; execution-state publication repair holds global-to-owner leases; and runtime inventory connection failures preserve their typed error code.
- **AS-PM-CONTROL-DELIVERY-STATE-001**: Work-event artifacts contain no checkout-absolute path, CI and strict clippy are green, all review threads for the delivery slice are resolved or explicitly superseded, and the final Draft PR reports the actual current verification state.

### 2026-08-30 Corrective Addendum — resident PM gwtd execution isolation（Issue #3776） ＞ 受け入れシナリオ（原典）

- **AS-PM-GWTD-FOREGROUND-001**: PM が短時間 read を直接実行する場合、execution tool の外側 wall-clock deadline は10秒以下である。10秒以内に完了しない操作は foreground で待ち続けず、以後は detached operation として扱い、PM 本体は利用可能な fresh snapshot で同じ cycle を継続する。
- **AS-PM-GWTD-DELEGATE-001**: `daemon.subscribe` のように10秒を超える timeout を持つ操作、batch requeue、反復 `pane.read`、または一度 deadline に達した操作は、background job または単一の in-session subagent task に委任される。PM は task-completion notification を待つ間も別の reconcile / conversation を進め、通知受信後に fresh authoritative snapshot と突合して結果を採用する。
- **AS-PM-GWTD-RETRY-001**: 同じ pending operation key が存在する間、PM は同じ logical operation を foreground / background / 別 subagent へ重複発行しない。read failure は5秒以上の backoff 後に1回だけ detached retry できる。mutation の timeout / outcome unknown は blind retry せず、fresh readback で effect 不在を確認し、operation が idempotency ID を持つ場合は同じ ID を再利用してからだけ retry できる。
- **AS-PM-GWTD-INJECTION-001**: canonical generated `gwt-pm` guidance は分類・10秒 budget・委任・notification 回収・retry / dedupe を完全に説明し、delta wake、periodic wake、Stop-gate continuation は同じ短い execution-isolation clause を含む。Claude / Codex の generated mirror は同一内容を materialize する。

### 2026-09-01 Phase 30 — resident PM reporting and cycle-driving contract（Issue #3791） ＞ 受け入れシナリオ（原典）

- **AS-PM-REPORT-IDENTITY-001**: ユーザー向け報告は対象を window title で示し、pane/window ID 単独で識別しない。既定の報告は3〜6行で、長い診断は Issue / Board 等の durable artifact へ分離する。（一部置き換え、2026-12-27 に明記：窓の題名で呼ぶ部分は廃止。作業は Issue の題と番号で呼ぶ。窓の ID だけで呼ばないこと、報告を短くすることは有効。specs/pm/common-pm-per-terminal.md FR-035）
- **AS-PM-WAIT-REPEAT-001**: user input、`waiting`、裁定中継を含む未解消待ちは、同じ episode でも解消まで毎周回、window title と要求 action 付きで再掲する。これは旧 one-report-per-episode 抑制より優先する。（一部置き換え、2026-12-27 に明記：変わらない待ちを毎周回くり返す部分は廃止。初めて見つけた時と、中身が大きく変わった時に報告し、同じままなら報告しない。待ちを見続け、記録に残すことは有効。AC-047・AC-048）
- **AS-PM-DECISION-PACKET-001**: 判断待ちの再掲は質問内容、PM 推奨と理由、ユーザーがそのまま返せる回答例を同時に含み、「対象 window に一言を」だけで監視責務を転嫁しない。
- **AS-PM-CYCLE-DRIVE-001**: 毎周回 stalled-item inventory を作成し、最低1件を launch / requeue / priority correction / escalation resolution / concrete user handoff 等で前進させる。inventory が空と確認できた場合だけ無報告で終了できる。
- **AS-PM-REGISTRATION-READY-001**: Issue 登録・更新前の bounded intake は既存実装と duplicate owner を一次調査し、検証可能 AC と decision branches を作成する。可逆な branch は PM 推奨を適用し、不可逆または core specification choice だけをユーザーへまとめて提示する。
- **AS-PM-REPORT-INJECTION-001**: canonical English guidance、required-phrase/section contract、Claude/Codex mirror parity、Stop continuation test が上記規範を固定し、既存 PR inventory、gwtd isolation、conditional-reporting 契約を保持する。

### 2026-09-01 Phase 31 — resident PM nonblocking reconcile budget（Issue #3825） ＞ Acceptance scenarios（原典）

- **AS-PM-RESPONSIVE-FOREGROUND-001**: PM が direct `gwtd` read を実行するとき、operation 内部 timeout と別の outer wall-clock deadline は5秒以下である。5秒以内に完了しない read は foreground で待ち続けない。
- **AS-PM-RESPONSIVE-SUBSCRIBE-001**: （2027-01-02、FR-230 で廃止）`loop_interval_secs=60` の既定設定でも Stop continuation は `daemon.subscribe` を background で `timeout_seconds:5` として起動し、完了を待たず同じ cycle の fresh status snapshot reconciliation へ進む。
- **AS-PM-RESPONSIVE-QUIET-001**: Monitor に新規 event が無いとき、PM は subscribe timeout まで foreground turn を保持せず、直ちに cycle を完了してユーザー入力へ応答できる。
- **AS-PM-RESPONSIVE-RECOVERY-001**: subscribe observer が timeout、失敗、coalescing、または ring loss で event を返さなくても、PM は current/next cycle の durable fresh snapshot を authority として状態変化を観測する。stream result 単独を完了根拠にしない。
- **AS-PM-RESPONSIVE-INJECTION-001**: canonical English guidance、shared wake clause、Stop continuation、Claude/Codex generated mirror は同じ5秒・background・do-not-wait・fresh snapshot contract を持ち、unit tests が1 cycle の最大 blocking budget を固定する。

### 2026-09-10 Phase 25 collision-preservation correction (Issue #3572) ＞ User story and acceptance（原典）

- **AS-PM-WORKTREE-COLLISION-001**: Old commit A has generated Claude/Codex managed skill/command files; B tracks those paths. A safe refresh reaches B, leaves branch refs unchanged, regenerates the expected managed guidance/hooks and succeeds again at C.
- **AS-PM-WORKTREE-HISTORY-001**: A colliding legacy Work log contains local-only known records, unknown fields and a future event kind. After refresh, original bytes remain preserved and records remain available through the existing immutable-shard reader. Malformed or same-ID divergent payloads fail before source displacement.
- **AS-PM-WORKTREE-TRANSACTION-001**: A concurrent materializer cannot recreate displaced files before re-point completes. Re-point/materialization failure preserves original bytes; user, symlink and unexpected concurrent replacements remain protected.
- **AS-PM-WORKTREE-DIAG-001**: Managed/history/user collision failures expose stable categories and bounded examples through freshness. Ordinary user-file collisions keep the old HEAD and file bytes; managed-only collisions do not become permanent staleness.

### Issue #4346 — materializer lock の決定的な回帰確認（原典）

- **AC-4346-1**: callback 中の排他と終了後の解放を状態で確認し、早期解放 mutation を検出する。
- **AC-4346-2**: 同ファイルの timeout 排他確認を棚卸しし、他3つの cargo test と同時実行する条件で対象テスト10回連続成功を回帰シナリオに固定する。
- **AC-4346-3**: Issue #4346 指定の gwt/gwt-core all-features tests と strict workspace Clippy が成功する。

### 2026-09-28 Amendment: PM runtime へ配る skill を PM 契約の範囲へ絞る ＞ ユーザーシナリオと受け入れシナリオ（原典）

- **AS-3431-P1 — PM が実行できない skill を積まない**: Given PM session を起動する When PM runtime の skills を列挙する Then PM 契約が実行を許していない skill が含まれていない
- **AS-3431-P2 — 実装エージェント側は影響を受けない**: Given gwt-managed worktree で実装エージェントを起動する When skills を列挙する Then 従来どおりの実装 skill セットが揃っている

### 2026-09-28 Amendment: PM runtime へ配る skill を PM 契約の範囲へ絞る ＞ Acceptance Criteria（原典）

- **AC-3431-P1**: PM runtime へ配る skill が PM 契約の範囲に限定され、その集合がテストで固定されている（FR-3431-P1）
- **AC-3431-P2**: 配布集合が 1 箇所で定義され、PM 用と実装用の差分がコードから読める（FR-3431-P2）
- **AC-3431-P3**: 実装エージェント側の skill セットが変わっていないことをテストで固定している（FR-3431-P3）
- **AC-3431-P4**: `cargo test -p gwt-core -p gwt --all-features` と `cargo clippy --workspace --all-targets --all-features -- -D warnings` が PASS する

### FR-3431-R7（2026-10-13 PM 追補）: Codex の停止表示を provider error として検出し PM へ通知する（原典）

- **AC-R7-1**: 2 つの文言それぞれについて、表示から 1 scan 以内に PM が通知を受け取る（fixture テストと実 pane の回帰）。
- **AC-R7-2**: 同じ停止表示について、通知は 1 回だけ届く。窓が Working に戻った後に再発したら、再び通知する。
- **AC-R7-3**: 通知の本文に窓の題名、Issue 番号、表示文言を含み、PM が pane.read せずに対応（続行の指示）を判断できる。

### FR-3431-R9（2026-12-30 オーナー決定）: AI に任せる範囲のルール

- **AC-R9-1**: 提案のカードがあるだけでは、ルールは誰にも届かず、何も止まらない。PM と gwtd の答えは断られ、自由に書いた答えともう 1 つの選択肢では何も変わらない。本人が 1 つ目の選択肢を押すと、文がそのまま効く。変える、外すも同じ形で、記録には前のルールが残る。カードには、これから止める操作と、止めなくなる操作が出る。（検証方法：`user_rule` のテスト）
- **AC-R9-2**: `original` が今のターンの本人の発言と違う提案、登録された PM でない呼び手の提案は断られ、カードは出ない。Q&A の記録の `supersedes` でルールを名指しすると断られ、ルールは残る。担当のファイルを書く道具で、ルール、指示、答えの記録を書こうとすると断られる。（検証方法：`pm_reporting`、`user_rule`、`workflow_policy` のテスト）
- **AC-R9-3**: PM と担当のどちらも、始まりと毎回の指示でルールの一覧を受け取る。ずっと続ける指示が多くても、毎回の指示の先頭にルールがある。途中で変わったルールは、次の道具の呼び出しで 1 回だけ届く。全部が外れた時は、そのことが 1 回届く。（検証方法：`user_rules` と `event_dispatcher` のテスト）
- **AC-R9-4**: 名指しされた操作は、別の書き方の名前でも、同じ結果になる別の操作でも、`pm.operation.execute` ごしでも、別のプロジェクトからでも止まる。「先に聞く」の承認は、同じ中身の 1 回だけに効く。「聞かずに進める」のルールがあっても、もともと断られる操作は同じ理由で断られる。記録が読めない時と、ルールがあった記録のファイルが無くなった時は、名指しできる操作が止まり、ルールの無い新しい記録が知らないうちに始まることも無い。ルールが無かった時と、全部外した後は止まらない。（検証方法：`rule_gate` と `user_rule` のテスト）
- **AC-R9-5**: 設定で足す、変える、外すができる。変える時に、gwt が止める操作は減らせるが、増えない。（検証方法：`standing_instructions` のテスト）
- **AC-R9-6**: 「聞かずに進める」と止める側のルールが両方ある時、カードにどちらが勝つかが出る。（検証方法：`user_rule` のテスト）

### FR-3431-R8 — Direct peer PM messages (2026-10-15, superseding PM Board proposal)（原典）

- **AC-X1a**: A registered PM sends request/reply/notice to another project's live registered PM with one pm.peer.send {project,kind,text,reply_to?} operation. project is an explicit project path, not a pane/session selector. Unread messages reach the recipient's next PM prompt and remain until an exact reply succeeds. Each message automatically appears as one line in both projects' Reports from the same durable record. No Board, thread/list/search API, or dedicated GUI.
- **AC-X2a**: Only the caller project's registered PM can send. Implementation agents and direct unauthenticated CLI cannot. Replies may only acknowledge a message received by this project from the addressed peer. Existing same-project pane/agent controls remain unchanged.
- **AC-X5a**: Missing, stopped, stale, or ambiguous recipient PM returns structured unavailable diagnostics and appears in sender Reports as waiting for the peer project. Expired unanswered requests appear in sender Reports as waiting for a PM response. Default request deadline is 15 minutes; optional timeout_seconds is 1..86400. No host process or foreign capacity is changed.
- **AC-X6a**: Two isolated project fixtures prove send → next prompt → reply/read settlement, absent/stale/stopped peer response, sender and receiver Reports, expiry without wall-clock sleeps, foreign reply refusal, and implementation-agent/foreign-pane steer refusal.

### Peer Reports source isolation (PR #5463 review)（原典）

- **AC-X1b**: An unreadable, malformed or unsupported shared peer store does not prevent listing a project's existing native/Q&A Reports or capturing an instruction-backed Q&A. Peer Reports degrade with a sanitized warning; the PM prompt retains its existing unavailable warning. Reads do not repair or modify peer bytes. Peer writes and damaged native report/instruction history remain fail closed.

### T-113/T-114 milestone Issue observations slice (2026-10-20, ヒロ)（原典）

- **AC-3431-MO1**: Explicit milestone and unambiguous roadmap references produce a sorted, deduplicated member set; unrelated and ambiguous/empty-ID roadmap references are excluded. Supplied inbox states are returned without turning claim contention, hold, skip, Merged or Released into health/completion judgments.
- **AC-3431-MO2**: Members with no inbox row are explicitly unobserved, including when Monitor is absent. Cache/partial/old observations retain source/time/coverage limitations; no observation list proves a healthy or complete milestone. Authored health/confidence stay reported values and derived health/confidence stay unknown.
- **AC-3431-MO3**: Existing read-only status adapter exposes the new fields without changing planning bytes, PM registration, Monitor accounting or execution effects. Raw error/reason/credential strings are not copied.
- **AC-3431-MO4**: English canonical PM guidance, actual byte-identical generated Claude/Codex mirrors and equivalent README EN/JA explain these reference/provenance/unknown boundaries. Scoped acceptance and canonical pre-pr pass; mandatory CI and configured-base containment establish delivery.

### T-113/T-114 Goal Issue observations slice (2026-10-20, キョウカ)（原典）

- **AC-3431-GO1**: Unique exact Goal references produce sorted unique Issue membership and roadmap item IDs in saved order. Unrelated, milestone-only, category-only and ambiguous/empty-ID references are excluded. Invalid links explicitly naming the Goal remain reference facts without proving alignment.
- **AC-3431-GO2**: Return each member's distinct supplied inbox states and explicitly unobserved members. Queue/active membership alone is not an inbox observation. Absent/degraded/old Monitor snapshots retain independent source/time/coverage limits; metric_evidence remains missing and no Goal progress/health/completion verdict is introduced. Freeform reasons/errors are not copied.
- **AC-3431-GO3**: Existing read-only adapter exposes additive fields while planning bytes, registration, Monitor accounting, milestone observations and execution effects remain unchanged. English canonical PM guidance and actual equal generated mirrors plus matching EN/JA usage explain reference/provenance/metric boundaries.
- **AC-3431-GO4**: Scoped canonical pre-pr verification, independent review, normal commit/push, Ready Refs PR, mandatory CI/auto-merge and configured-base containment establish this slice's delivery.

### T-119/T-120 governance change evidence acceptance (2026-10-20, ヒトミ)（原典）

- **AC-3431-GV1**: Capture only changed Risk/Decision/Policy fields before/after within the same lock/revision, including decision source_revision and policy version/budgets.
- **AC-3431-GV2**: Creation uses before=null; identical upserts have empty changes; exact retry returns the original receipt after later writes. Preserve existing CAS, authority and atomic persistence; redact captured legacy credentials with the existing redactor.
- **AC-3431-GV3**: Explicitly name the absent direct Issue mapping and never infer affected Issues from unrelated roadmap/milestone records. English canonical PM guidance, actual equal generated Claude/Codex mirrors and matching EN/JA usage explain the audit and propagation/notification boundaries.
- **AC-3431-GV4**: Independent review, canonical pre-pr and fresh post-push verification, normal commit/push, Ready Refs PR, mandatory CI/auto-merge and configured-base containment establish delivery.

### T-119/T-120 定期作業の変更監査スライス（2026-10-20、ウララ）（原典）

- **AC-3431-RC1**: 定期作業の新規作成・設定更新で、変更フィールドだけの正確な before/after、reason/revision と atomic receipt が残る。同値更新は空 changes、exact retry は後続更新後も元 receipt と bytes を維持する。
- **AC-3431-RC2**: 設定の冪等キーは raw 変更を検出して既存 digest の before/after として保存し、キーのみの変更も記録する。request と設定の raw キーを receipt へ保存しない。作成時 before=null、旧値の credential は再複製せず、従来の省略可能な receipt は読み取り・再送契約を維持する。
- **AC-3431-RC3**: 直接 Issue mapping 等の不足と scheduler/通知の未実装境界を、既存 receipt、English PM guidance と実生成 Claude/Codex mirrors、同等の README EN/JA で説明する。schema/store/CAS/PM authority/Monitor/GUI の既存契約は変更しない。
- **AC-3431-RC4**: 独立レビュー、fresh canonical pre-pr PASS、通常 commit/push、Ready Refs PR、必須 CI/scoped coverage、auto-merge と origin/develop 包含を記録する。親 T-119/T-120、FR-060 全体、T-133/T-134、FR-045 は open のまま維持する。

### T-113/T-114 Goal metadata diagnostics acceptance (2026-10-21, メイ)（原典）

- **AC-3431-GM1**: pm.plan.status reports missing outcome/metric/target/horizon/owner/status per Goal, including unlinked Goals and whitespace-only values. Nonempty values are preserved and not reported missing; a complete Goal still lacks metric_evidence.
- **AC-3431-GM2**: Roadmap incomplete_goal uses the same six-field completeness rule. Existing Goal identity isolation, membership/typed observations, Monitor provenance, planning/store bytes and authority remain unchanged. No health/completion/priority/launch or notification effect.
- **AC-3431-GM3**: Actual generated Claude/Codex PM guidance explains missing metadata versus evidence; mirrors match. README EN/JA describe the same usage. Focused acceptance, strict changed-crate Clippy/fmt and canonical pre-pr pass.
- **AC-3431-GM4**: Independent review, final Work/normal commitlint/commit/push, fresh post-push canonical verification, Ready Refs PR/auto-merge, exact-head required CI/scoped coverage and configured-base containment are recorded. Parent T-113/T-114, metric evidence ingestion/derived health and FR-045 remain open.

### T-113/T-114 Issue trace の inbox 状態観測（2026-10-21、コウヘイ）（原典）

- **AC-3431-IT1**: 既存 trace 対象の orphan / maintenance / invalid link Issue にも正確な typed state を表示し、同じ状態を重複しない。無関係な Issue と freeform error/reason はコピーしない。
- **AC-3431-IT2**: queue-only と Monitor 不在時は空配列。複数状態は観測順で保持し、degraded/cache の provenance と coverage 制約、既存対象集合・alignment・Goal/Milestone 観測を維持する。状態は priority/readiness/health/completion の判定根拠に自動昇格しない。
- **AC-3431-IT3**: 既存 read-only adapter、英語 canonical PM guidance と実生成 Claude/Codex mirror、README EN/JA が同じ境界を示す。planning/registration/Monitor の保存 bytes と実行 effect を変えない。
- **AC-3431-IT4**: 関連受入・canonical pre-pr・独立レビュー、通常 commit/push、Ready Refs PR/auto-merge、exact-head 必須 CI と scoped coverage、configured-base 包含を確認する。

### FR-049 Monitor capacity observations (2026-10-21, ユウナ)（原典）

- **AC-3431-CP1**: Preserve physical launch/review multiplicity and optional canonical slot/pending values; deduplicate only NeedsHuman/observed Issue sets. Overlapping owners count once in observed_work_issues. Never recompute occupancy or available capacity from Issue sets or max_active.
- **AC-3431-CP2**: Missing Monitor is distinct from an observed empty snapshot. Degraded/incomplete/untimed evidence retains existing provenance and missing inputs. Missing pending/occupancy fields remain unknown. verification_observation and end_to_end_wip remain missing even for a complete empty Monitor snapshot; no WIP/readiness/priority/completion verdict or side effect.
- **AC-3431-CP3**: Existing read-only adapter and actual generated English Claude/Codex PM guidance expose/explain the same contract, with matching EN/JA README usage. Planning/Monitor/registration bytes and all existing policy results stay unchanged. Focused TDD, strict changed-crate lint/fmt and complete canonical pre-pr matrix pass.
- **AC-3431-CP4**: Independent review, final Work/normal commitlint/commit/push, fresh post-push canonical PASS, Ready Refs PR/auto-merge, exact-head mandatory CI/scoped coverage and configured-base containment are recorded.

### T-115/T-116 Launch activity observation acceptance (2026-10-21, アスカ)（原典）

- **AC-3431-LA1**: Launching/Launched rows retain order/multiplicity and typed identity; other inbox states and freeform reasons/errors are excluded. Valid offset/subsecond timestamps produce exact nonnegative whole seconds at scan; equal timestamps produce zero.
- **AC-3431-LA2**: Missing Monitor yields null launch_activity; an observed empty snapshot yields []. Missing/invalid scan or activity and activity after scan yield null elapsed with monitor_scan_time/last_activity_at/activity_after_scan diagnostics. Invalid activity strings are not copied. Degraded provenance remains explicit; planning/Monitor bytes, accounting and existing assessment results do not change.
- **AC-3431-LA3**: Existing read-only CLI adapter and actual equal generated English Claude/Codex guidance plus README EN/JA explain snapshot-relative timing and unknown boundaries. Existing/focused acceptance, fmt and strict changed-crate lint pass through canonical pre-pr.
- **AC-3431-LA4**: Independent review, normal final Work/commit/push, fresh canonical evidence, Ready Refs PR/auto-merge, mandatory CI/scoped coverage and configured-base containment establish delivery. Parent T-115/T-116/full FR-049 remain open.

### FR-048/049 claim-block deadline observations (2026-10-21, アイ)（原典）

- **AC-3431-CB1**: Only claim-block rows appear, retaining source order/multiplicity; future, offset, fractional, equal and elapsed deadlines produce exact nonnegative seconds without consulting the wall clock. Other states/freeform fields are excluded.
- **AC-3431-CB2**: Missing Monitor yields null, an observed empty result yields []; invalid/absent timestamps yield named missing inputs, invalid expiration text is not copied, and blocked duration remains explicitly unknown. Degraded provenance and planning/Monitor bytes remain unchanged.
- **AC-3431-CB3**: Existing CLI adapter and actual equal generated Claude/Codex English guidance plus README EN/JA document the limits. Focused acceptance, fmt, strict changed-crate lint and canonical pre-pr pass, with independent review.
- **AC-3431-CB4**: Final Work, normal commit/push, fresh canonical verification, Ready Refs PR/auto-merge, mandatory CI/scoped coverage and origin/develop containment prove this slice delivered. Parent T-115/T-116/full FR-048/049 and Issue #3431 stay open.

### T-115/T-116 declared-wait observations (2026-10-21, ショウ)（原典）

- **AC-3431-WA1**: `policy.capacity.declared_waits` includes only Launching/Launched inbox rows with a waiting declaration, preserving order and repeated owners. Copy canonical `in_force`; do not recompute protection from deadlines. Compute elapsed/remaining whole seconds against `last_scan_at`, respecting RFC3339 offsets and flooring nonnegative fractions. Expired deadlines yield zero without authorizing any action.
- **AC-3431-WA2**: Absent Monitor yields null, observed empty yields []; invalid/missing scan or declaration timestamps yield unknown affected durations and named missing inputs. A start after the scan cannot produce elapsed time; an expiry before start cannot produce remaining time. Preserve Monitor provenance/degraded coverage, omit free-text reason/resume/invalid raw timestamps, and leave both input snapshots unchanged. Wait time does not establish queue/claim-block age, SLA, liveness or full WIP.
- **AC-3431-WA3**: Existing CLI adapter and actual generated Claude/Codex PM guidance retain these semantics; English canonical guidance and README EN/JA explain use and authority boundaries. No planning store/schema, Monitor accounting, authority or browser changes.
- **AC-3431-WA4**: Focused RED/GREEN, fresh canonical pre-pr PASS, independent review, normal commit/push, Ready Refs PR with auto-merge, required CI/scoped coverage and configured-base containment prove this slice. Parent T-115/T-116, full FR-049 and Issue #3431 remain open. User Verification Result: n/a (autonomous). Agent Visual Check: n/a (no UI surface).

### FR-049 retry deadline observations (2026-10-21, アサヒ)（原典）

- **AC-3431-RD1**（FR-049 retry deadline observations）: Pure projection preserves row order/multiplicity/states and valid timestamps, measures snapshot-relative remaining whole seconds with offset/subsecond/elapsed behavior, without mutating planning or Monitor inputs.
- **AC-3431-RD2**（FR-049 retry deadline observations）: Missing/invalid/unknown timing is explicitly unknown, hold-start is missing, absent/empty/degraded inputs remain distinct, and invalid timestamp/free text is not copied.
- **AC-3431-RD3**（FR-049 retry deadline observations）: Existing CLI adapter, actual generated Claude/Codex PM guidance mirrors and README EN/JA explain observation limits without adding authority, stores, schemas or browser UI.
- **AC-3431-RD4**（FR-049 retry deadline observations）: RED/GREEN, fresh canonical pre-pr PASS, independent review, normal final Work/commit/push, Ready Refs PR/auto-merge, exact-head mandatory CI/scoped coverage and configured-base containment prove delivery. ParentT-115/T-116/fullFR-049/Issue #3431 remain OPEN. User Verification Result: n/a (autonomous). Agent Visual Check: n/a (no UI surface).

### T-115/T-116 保存 WIP 上限と観測件数の照合（2026-10-21、ヒサコ）（原典）

- **AC-3431-WL1**: 一意かつ空でないpolicy ID・設定済みlimit・daemon由来で既存complete_monitor_coverage要件を満たすMonitor・valid RFC3339 last_scan_atがそろい、既存重複排除owner数が保存limitより厳密に大きいときだけobserved_exceededを返す。これは供給snapshotの数値比較であり、canonical全工程WIPの数学的下界・現在の超過・操作権限を証明しない。queue-onlyとslot使用数は比較に含めない。
- **AC-3431-WL2**: 等値/下回る/limit未設定/空又は重複ID/Monitor不在・degraded・incomplete/欠落又は不正scanはunknown。limit既定値・最新版選択・within-limit PASSを作らない。各行にverification_observation/end_to_end_wipと該当するpolicy/Monitor不足を明示し、既存入力・観測・provenanceを変更しない。policy不在は[]、Monitor不在でも保存policy行は残す。
- **AC-3431-WL3**: 既存CLI read-only adapter・実生成equal Claude/Codex English guidance・README EN/JAが意味と限界を説明する。既存baseline→期待RED→最小GREEN、focused受入、fmt/strict lint/canonical pre-prと独立reviewが通る。store/schema/authority/Monitor/gate/GUI変更なし。
- **AC-3431-WL4**: 通常final Work/commit/push、fresh canonical全matrix、Ready Refs PR/auto-merge、exact-head必須CI/scoped coverageとorigin/develop包含で限定slice配送を証明する。親T-115/T-116/full FR-049/Issue #3431はopen。User Verification Result: n/a (autonomous)。Agent Visual Check: n/a (no UI surface)。

### T-115/T-116 idle window aging observation slice (2026-10-21, マサキ)（原典）

- **AC-3431-IW1**: supplied scan と idle_since の有効な RFC3339 差分のみから非負の経過秒を求め、offset を反映し端数秒を切り捨てる。現在時計は使わない。scan 欠落/不正、idle_since 不正、開始がscanより未来なら該当durationはnullとし、monitor_scan_time / idle_since / idle_after_scan を示す。不正な idle_since 文字列は追加projectionへ出力しない。enclosing scan は既存provenanceを維持する。
- **AC-3431-IW2**: Monitor 不在はnull、観測済み該当なしは[]。全idle_windowsの順序・重複window/owner・不明owner・canonical kind/bound/pane_presentを保持し、enclosing source/scan/coverageを失わない。degraded snapshotはその時点の観測として扱い、SLA/queue age/liveness/全WIP/操作可否の判定をしない。入力state/Monitor、store/schema/claim/slot/起動は不変。
- **AC-3431-IW3**: 既存CLI adapter受入と実際に生成・読み出すClaude/Codex guidance両mirrorで追加fieldとunknown/read-only契約を証明し、README EN/JAも同じ利用契約を説明する。
- **AC-3431-IW4**: focused baseline→expected RED→GREEN、独立review、fresh canonical pre-pr全matrix、通常commit/push、Ready Refs PR/auto-merge、exact-head必須CI/scoped coverage、configured base包含を確認する。親T-115/T-116、FR-049全体とIssue #3431はOPENのまま。

### T-113/T-114 milestone target-date observation slice (2026-10-21, スズネ)（原典）

- **AC-3431-MD1**: target_date_observation は scan_date_utc、days_past_target_at_scan、missing_inputs を返す。valid RFC3339 scanのUTC暦日から厳密なYYYY-MM-DD targetを引き、正の暦日数のみ返す（target当日/未来は0）。offset/UTC日付境界/閏日を扱い、現在時計を読まない。target欠落/空白/不正やscan欠落/不正ではdurationはnull、target_date / monitor_scan_time を示す。
- **AC-3431-MD2**: 全保存milestoneの順序・重複IDを保持し、各行のtargetを独立比較する。Monitor不在でも保存targetは保持しscan/durationはnull。degradedは記録scan時点の観測であり、enclosing source/scan/coverageと既存missing evidenceを保持する。reported health/confidenceとderived unknownは不変、completed/overdue/SLA/priority/launch verdictや書込を発生させない。
- **AC-3431-MD3**: 既存CLI adapter受入と実際に生成するClaude/Codex guidance両mirrorでfieldとUTC/unknown/read-only境界を証明し、README EN/JAを同じ利用契約へ揃える。
- **AC-3431-MD4**: baseline→expected RED→GREEN、独立review、fresh canonical pre-pr matrix、通常commit/push、Ready Refs PR/auto-merge、exact-head必須CI/scoped coverage、configured-base包含を確認する。親T-113/T-114、FR-047全体とIssue #3431はOPEN。

### T-119/T-120 risk/decision review-date observation slice (2026-10-21, ムツミ)（原典）

- **AC-3431-RD1**（T-119/T-120 risk/decision review-date observation slice）: review_dateは厳密YYYY-MM-DD暦日、supplied Monitor last_scan_atはRFC3339からUTC暦日へ変換する。正の暦日差のみ返し当日/未来は0。欠落/空白/不正reviewでは日数nullとreview_date、不在/不正scanでは日数nullとmonitor_scan_timeを示す。現在時計を読まない。
- **AC-3431-RD2**（T-119/T-120 risk/decision review-date observation slice）: 全Risk→全Decisionの保存順・kind/id/raw review_date・重複行を保持する。Monitor不在でも保存行を返し、空storeは空配列。degraded/古いscanではその観測時点の計算と既存source/coverage制約を保持する。日数はreview実施状況/リスクseverity/承認/priorityの証跡ではなく、store/Monitor/実行を変更しない。既存milestone観測を保持する。
- **AC-3431-RD3**（T-119/T-120 risk/decision review-date observation slice）: 既存CLI read-only adapter受入、実生成Claude/Codex guidance両mirror、README日英で新fieldとUTC/欠測/非実行境界を検証する。
- **AC-3431-RD4**（T-119/T-120 risk/decision review-date observation slice）: baseline→expected RED→GREEN、独立review、fresh canonical pre-pr、通常commit/push、Ready Refs PR/auto-merge、exact-head必須CI/scoped coverage、configured-base包含を確認する。親T-119/T-120、FR-051/FR-045、Issue #3431はOPEN。

### 定期作業の次回実行時刻の観測（2026-10-21、アオイ）（原典）

- **AC-3431-CR1**: 保存行の順序・重複ID・authored next_runを維持し、過去/同時刻/未来、時差/9桁以下の小数秒精度を含むRFC3339比較のdue_at_scanを正しく返す。
- **AC-3431-CR2**: absent/invalidまたは小数秒9桁超過のnext_runとscanはnullおよびnamed missing_inputs。Monitor absentでも保存行を保持し、空保存は空配列。degraded provenanceと入力state/Monitor不変を検証する。
- **AC-3431-CR3**: 既存CLI read-only adapterと実生成Claude/Codex mirrorで新field/English guidanceを確認し、README日英に同等の利用説明を加える。
- **AC-3431-CR4**: canonical pre-pr、独立review、通常commit/push、Ready Refs PR/auto-merge、exact-head必須CI/scoped coverage、configured-base包含を記録する。

### Recurring configuration diagnostics acceptance (2026-10-21, テツ)（原典）

- **AC-3431-RCFG1**: 保存順・重複行・ID/next_runを保持し、id/cadence/owner/miss_policy/idempotency_key の空または空白のみの値をその名前で configuration_missing_inputs に示す。非空文字列のcadence文法・owner解決・miss policy意味は判定しない。
- **AC-3431-RCFG2**: 非空の完全一致IDが複数行にあれば全該当行へ unique_recurring_id、非空の完全一致idempotency_keyが複数行にあれば全該当行へ unique_idempotency_key を示す。空白trimは不足判定だけに用い、識別値を正規化しない。診断順は id, unique_recurring_id, cadence, owner, miss_policy, idempotency_key, unique_idempotency_key のうち該当項目だけ。
- **AC-3431-RCFG3**: 不足・重複診断はMonitor有無/取得元に依存せず、時刻観測とprovenanceを維持。実pm.plan.status adapterは保存bytes/Monitor設定を変更しない。canonical English guidanceの生成Claude/Codex実ファイルとREADME日英に同等説明を含める。空診断を実行許可・意味検証成功・重複防止保証として扱わない。
- **AC-3431-RCFG4**: fresh canonical pre-pr、Ready Refs PR/auto-merge、exact-head必須CI/scoped coverage、configured-base包含を確認する。親T-133/T-134/FR-061/Issue #3431はOPENのまま。

### T-119/T-120 risk metadata diagnostics (2026-10-21, ウメ)（原典）

- **AC-3431-RM1**: risksは保存行数・順序・IDを保持し、空白metadataと空/完全一致重複IDを明示する。非空の値は不足扱いせず、IDのtrim/case foldで同一化しない。
- **AC-3431-RM2**: 空registerは空配列。Monitor不在/degradedでも同じ保存metadata診断を返し、独立provenanceとstate/Monitor入力、review_datesを維持する。risk判定/priority/launch/notificationを追加しない。
- **AC-3431-RM3**: 既存CLI adapterと実生成PM guidance両mirrorへ同じ契約を固定し、README EN/JAを整合する。
- **AC-3431-RM4**: baseline→expected RED→GREEN、独立review、fresh canonical pre-pr、通常commit/push、Ready Refs PR/auto-merge、exact-head必須CI/scoped coverage、configured-base包含を確認する。

### T-119/T-120 decision metadata diagnostics (2026-10-21, ロン)（原典）

- **AC-3431-DMD1**: 保存順・空ID・完全一致重複を保持し、id/options/rationale/ownerの不足だけを安定順で示す。大小文字・前後空白の異なる非空IDは統合せず、optionsに非空要素が一つあれば不足としない。
- **AC-3431-DMD2**: Monitorなし/degradedで同じmetadata診断を返す。空registerは空配列、入力state/Monitor/store bytesと既存review_datesは不変。記入済みmetadataをdecisionの妥当性/承認/操作許可に昇格しない。
- **AC-3431-DMD3**: CLI adapter、実生成PM guidance両mirror、README日英が不足と限界を説明する。baseline→expected RED→最小GREEN、独立review、canonical derived pre-pr全matrixを通す。
- **AC-3431-DMD4**: 通常commit/push、fresh canonical pre-pr、Ready Refs PR/auto-merge、exact-head必須CI/scoped coverage、configured-base包含を確認する。

### T-119/T-120 decision source revision observation (2026-10-21, カナ)（原典）

- **AC-3431-DRV1**: 保存source_revisionが現在planning_revision以下ならrevisions_since_sourceはcheckedな非負差分（0を含む）。未設定はnullとsource_revision、未来revisionはnullとsource_revision_ahead_of_planningを返す。u64範囲でwrap/panicせず、保存値を保持する。
- **AC-3431-DRV2**: 保存順・空/完全一致重複ID・空registerを保持し、Monitor不在/degradedでも同じ数値観測を返す。planning/Monitorを変更せず、既存decisions/review_dates/provenanceを維持する。数値差は変更内容・判断の鮮度/品質/承認を証明せず、priority/launchを許可しない。
- **AC-3431-DRV3**: 既存PlanStatus adapterで保存データ・空配列とread-onlyを検証する。canonical English PM guidanceの実生成Claude/Codex両mirrorとREADME日英に解釈・欠測・限界を同等に記載する。
- **AC-3431-DRV4**: baseline→expected RED→GREEN、独立review、fresh canonical pre-pr、通常commit/push、Ready Refs PR/auto-merge、exact-head必須CI/scoped coverage、configured-base包含を確認する。

### T-129/T-130 saved forecast evidence diagnostics (2026-10-21, スズカ)（原典）

- **AC-3431-FOBS1**: 保存行の順序・空/完全一致重複ID・全記入値を保持する。missing_inputsはforecast_evidenceを常に含み、空白IDはid、非空完全一致重複IDはunique_forecast_id、標本数0はsample_history、未来revisionはsource_revision_ahead_of_planningをこの順で示す。差分はu64でwrap/panicしない。
- **AC-3431-FOBS2**: 空保存は空配列。Monitorなし/degradedでも同じ診断を返し、state/Monitorと既存診断は不変。authored missing_inputsをreported_missing_inputsとして別に保持し、非空estimate/confidence・標本数や同値revisionを根拠充足・承認・操作許可へ昇格しない。
- **AC-3431-FOBS3**: 既存CLI adapter、実生成Claude/Codex PM guidance両mirror、README日英で同じ説明を確認し、baseline→expected RED→GREEN・独立review・canonical pre-prを実測する。
- **AC-3431-FOBS4**: 通常commit/push、fresh canonical、Ready Refs PR/auto-merge、最終head必須CI/scoped coverage、configured-base包含を確認する。

### T-113/T-114 roadmap Issue observations (2026-10-22, ヤスヒロ)（原典）

- **AC-3431-RIO1**: Now/Next/Later・空/重複ID・invalid traceの各保存行を保持し、直接 issues と supplied Monitor typed states / 未観測 Issue を行単位で説明できる。保存 issues の順序/重複と既存 diagnostics は不変。
- **AC-3431-RIO2**: Monitor 不在/degraded/queue-only を完全観測や完了へ昇格しない。空所属は空配列、planning input は不変。health/priority/launch 判定を追加しない。
- **AC-3431-RIO3**: pm.plan.status の既存 read-only adapter と実生成 Claude/Codex PM skill mirror を回帰検証し、English guidance と README 日英に同じ説明を記す。
- **AC-3431-RIO4**: expected RED→GREEN、独立review、fresh canonical pre-pr、通常 commit/push、Ready Refs PR/auto-merge、必須CI/scoped coverage、configured-base包含を確認する。

### Terminal queue residency acceptance (2026-10-22, キララ)（原典）

- **AC-3431-QRES1**: 供給順・重複行・Issue番号・raw queued_atを保持し、root Monitor.last_scan_atからqueued_atを引いた非負の完全秒をage_seconds_at_scanで返す。RFC3339 offsetを比較し同時刻は0。9桁超の小数秒は丸めず不明。現在時計・別status取得を使わない。
- **AC-3431-QRES2**: Monitorまたはgui_status不在はterminal_queue:null、存在する供給空配列は[]。queued_at/scan時刻が不正・欠測ならage:nullとqueued_at/monitor_scan_timeを安定順で示す。queued_atがscanより未来ならnullとqueued_after_scan。degraded snapshotも供給観測とprovenanceを保ち、state/Monitor/store bytesを変更しない。[]は全project queue不在を証明しない。
- **AC-3431-QRES3**: 既存CLI adapterと実生成Claude/Codex PM guidance、README日英で同じ値/欠測/意味の限界を固定する。SLA/starvation/priority/launch、実行待ち時間や全queue coverageを推定しない。
- **AC-3431-QRES4**: baseline→expected RED→GREEN、独立review、fresh canonical pre-pr、通常commit/push、Ready Refs PR/auto-merge、最終head必須CI/scoped coverage、configured-base包含を確認する。

### T-092 auxiliary delegation budget acceptance (2026-10-22, アユミ)（原典）

- **AC-3431-AUX1**: 実生成Claude/Codex guidanceのauxiliary契約に共通上限1・既知harness枯渇時の保留・capacity不明時の単発native admission・拒否後保留・終端証拠まで枠保持・完了後intake優先の再開・production変更禁止を記し、intake/subscribeの各入口から同じ契約を参照する。
- **AC-3431-AUX2**: baseline→実生成fileのexpected RED→最小GREEN、両mirrorのintake/subscribe/auxiliary一貫性と既存guidance回帰、独立review、fresh canonical pre-prを確認する。
- **AC-3431-AUX3**: 通常commit/push、fresh canonical、Ready Refs PR/auto-merge、最終head必須CI/scoped coverage、origin/develop包含を確認する。

### T-094b priority order compare-and-set slice (2026-10-22, ミズキ)（原典）

- **AC-3431-PCAS1**: issue.monitor.statusは保存priority_order全体（queue外番号を含む）を順序を保って返す。set/moveはexpected_priority_orderが一致した場合だけ従来の更新を行い、新しいorderを返す。不一致はprefs/terminal queueを保存せず、status再読と再判断を案内する。
- **AC-3431-PCAS2**: guard省略時は従来互換。明示[]は現在空のときだけ一致し、nullや不正型は拒否する。canonical operationと既存aliasの双方に適用し、max_active/launch/権限/保存schemaを変えない。
- **AC-3431-PCAS3**: PM guidance実生成Claude/Codex両mirrorはfresh status.priority_orderをguardへ渡し、競合後は再読・再判断しblind retryしない。README日英に利用方法と互換性を同等に記載する。
- **AC-3431-PCAS4**: baseline→expected RED→GREEN、独立review、fresh canonical pre-pr、通常commit/push、Ready Refs PR/auto-merge、最終head必須CI/scoped coverage、configured-base包含を確認する。

### T-094b queue CAS acceptance (2026-10-22, ヤス)（原典）

- **AC-3431-QCAS1**: queue.listは選択terminalの全保存queue_orderを返す。urgent表示からtokenを再構成しない。不存在queueは[]。
- **AC-3431-QCAS2**: queue.move/removeのexpected_queue_order不一致はpriority/queue/exclusion/reviewを含むprefs全byte不変で拒否。fresh guardでは既存変更が成立。
- **AC-3431-QCAS3**: guard省略は従来互換、明示[]は空queueだけ一致、null/異型は拒否。English canonical guidanceと実生成Claude/Codex mirrorはfresh list→guard→再考→readbackを要求。README日英は同等の説明。

### Issue #3852 — truthful launch admission and recovery verification (2026-10-22)（原典）

- **AC-3852-admission**: regression tests distinguish known blockers from accepted scan requests and legitimate Auto/pool/target reservation states.
- **AC-3852-recovery**: isolated real pane/Session/ledger data demonstrates stop, pane close, requeue, launch_now and subsequent fixture-agent materialization with the exact successor Active; ordinary scan and explicit launch retain the shared authority path.

### FR-048 canonical dependency observations (2026-10-24, ミノリ・ホンダ)（原典）

- **AC-3431-DEP1**: Preserve canonical dependency values and source row order/repeats, distinguish absent dependency from explicit empty status, and report dependency_status when unknown. Cover cycle/blockers/bundle and a blocked row lacking legacy dependency evidence.
- **AC-3431-DEP2**: Absent/empty/degraded Monitor inputs preserve null/[]/provenance semantics; planning and Monitor inputs stay unchanged. Existing CLI adapter and actual generated Claude/Codex PM guidance expose and explain the additive contract. English/Japanese usage stays aligned.
- **AC-3431-DEP3**: Independent review, normal final Work/commit/push, fresh canonical pre-pr verification, Ready Refs PR/auto-merge, mandatory CI/scoped coverage and fetched configured-base containment prove delivery.

### FR-048 milestone member dependency observations (2026-10-24, ロミ・キムラ)（原典）

- **AC-3431-MDEP1**: Each saved milestone exposes dependency_observations for its effective members only. Preserve canonical blockers/cycle/bundle, explicit empty versus absent dependency status, source order and repeated rows. Unrelated rows and ambiguous-ID roadmap expansion are excluded; direct membership remains row-specific.
- **AC-3431-MDEP2**: Absent Monitor yields null; supplied Monitor with no matching rows yields []. Preserve missing member diagnostics, enclosing source/scan/coverage limits, planning and Monitor inputs and health/confidence unknown. Existing CLI status, actual generated English Claude/Codex guidance and README EN/JA explain the additive field and limits.
- **AC-3431-MDEP3**: Baseline, expected RED, GREEN, independent review, fresh canonical pre-pr, normal final Work/commit/push, Ready Refs PR/auto-merge, exact-head mandatory CI/scoped coverage and fetched origin/develop inclusion prove delivery.

### FR-048 Goal member dependency observations (2026-10-24, テルミ・アサノ)（原典）

- **AC-3431-GDEP1**: Each Goal exposes dependency_observations for existing effective member Issues only. Preserve source order, repeated rows, canonical blockers/cycle/bundle, and absent versus explicit empty dependency status. Exclude unrelated and ambiguous-ID references.
- **AC-3431-GDEP2**: Absent Monitor yields null; supplied Monitor without matching rows yields []. Preserve unobserved_issues, enclosing source/scan/coverage limits, input immutability and metric_evidence missingness. Existing CLI status, actual generated English Claude/Codex guidance and README EN/JA explain the field and limits. Infer no Goal achievement, critical path, readiness or priority.
- **AC-3431-GDEP3**: Baseline, expected RED, GREEN, independent review, fresh canonical pre-pr, final Work/normal commit/push, Ready Refs PR/auto-merge, exact-head mandatory CI/scoped coverage and fetched origin/develop inclusion prove this slice delivered.

### FR-048 roadmap item dependency observations (2026-10-24, セナ・ワタナベ)（原典）

- **AC-3431-RDEP1**: Preserve source order and repeated inbox rows, typed blocker/cycle/bundle diagnostics, absent versus explicit empty dependency status, and each row's direct membership including ambiguous IDs. Unrelated rows are excluded.
- **AC-3431-RDEP2**: Absent Monitor yields null; supplied Monitor with no matching rows yields []. Preserve unobserved_issues, source/scan/coverage limits and input immutability. Existing CLI and actual generated English Claude/Codex PM guidance and README EN/JA expose and explain the field. Infer no complete graph, critical path, readiness, priority or health.
- **AC-3431-RDEP3**: Baseline, expected RED, GREEN, independent review, final Work/normal commit/push, fresh canonical pre-pr, Ready Refs PR/auto-merge, exact-head mandatory CI/scoped coverage and fetched configured-base inclusion prove delivery.

### FR-049 saved queue age threshold comparison (2026-10-25, ヒナ・ホンダ)（原典）

- **AC-3431-QAGE1**: Each supplied queue row retains its original fields, source order and repeats, and exposes age_limits for all saved policies. A unique nonempty policy ID, configured threshold, complete daemon Monitor coverage and valid existing age are required for observed_age_threshold_reached. Compare age >= threshold, including equality and zero; other cases are unknown, never a within-limit PASS. Echo id/version/starvation_after_seconds and name missing inputs for absent thresholds, invalid/duplicate IDs, degraded or incomplete Monitor evidence and invalid/future timestamps.
- **AC-3431-QAGE2**: Reuse existing strict scan-relative timestamp observation without the wall clock. No policies yields age_limits:[]; absent Monitor/gui_status remains terminal_queue:null and an available empty queue remains []. Inputs remain unchanged. Existing CLI status, actual generated English Claude/Codex PM guidance and README EN/JA expose and explain the additive comparison and host-only limits.
- **AC-3431-QAGE3**: Existing baseline, expected RED, minimal GREEN, independent review, fresh canonical pre-pr, normal final Work/commit/push, Ready Refs PR/auto-merge, exact-head mandatory CI/scoped coverage and fetched configured-base inclusion prove this slice delivered.

### T-115/T-116 aborted Monitor scan evidence (2026-10-25)（原典）

- **AC-3431-SCAN1**: Explicit scan_aborted=true is visible in Monitor provenance and prevents observed_exceeded/observed_age_threshold_reached, naming successful_monitor_scan at the assessment/capacity/comparison boundaries. Preserve owner/queue facts, age, supplied timestamps, ordering and immutable inputs.
- **AC-3431-SCAN2**: Normal scans preserve positive comparisons even with unrelated last_error text; absent Monitor exposes scan_aborted=null. Existing degraded/missing coverage behavior remains. Existing real CLI serialization and actual generated Claude/Codex guidance plus README EN/JA explain that aborted scans retain older observations and do not prove current threshold results.
- **AC-3431-SCAN3**: Baseline, expected RED/GREEN, independent review, fresh canonical pre-pr, ordinary final Work/commit/push, Ready Refs PR/auto-merge, exact-head required CI/scoped coverage and fetched configured-base inclusion prove this limited slice. Parent T-115/T-116/full FR-049/Issue #3431 remain OPEN.

### T-115/T-116 WIP scan timestamp precision (2026-10-25)（原典）

- **AC-3431-WTIME1**: A supplied scan with more than nine fractional-second digits yields unknown for saved WIP comparisons and names monitor_scan_time. Valid nine-digit fractional scans retain the existing observed_exceeded behavior; missing/invalid/degraded/aborted observations remain covered. Preserve raw scan text, owner counts and immutable inputs.
- **AC-3431-WTIME2**: Reuse the existing strict parser, without another validator, type/store/schema or CLI adapter. Existing real generated Claude/Codex guidance and README EN/JA state the WIP precision limit and diagnostic. No new test functions are required.
- **AC-3431-WTIME3**: Existing baseline, expected RED, minimum GREEN, independent source/SPEC review, fresh canonical pre-pr, final Work/normal commit/push, Ready Refs PR/auto-merge, exact-head mandatory CI/scoped coverage and fetched configured-base inclusion prove this limited slice delivered.

### FR-048 observed direct dependency impacts (2026-10-25, ヒナ・ホンダ)（原典）

- **AC-3431-DIMPACT1**: Reverse multiple supplied blocker edges, with deterministic numeric order and distinct dependent Issues; preserve original observations and inputs. Missing/empty dependency adds no edge. Chained dependencies add only direct dependents; cycle and bundle data alone add none.
- **AC-3431-DIMPACT2**: Absent Monitor yields null; supplied snapshots without blocker edges yield []. Degraded/aborted observations retain the same inverse facts and existing enclosing source/scan/coverage/missing inputs. Existing CLI, actual generated English Claude/Codex PM guidance and README EN/JA expose the field and limits. No readiness, priority or health inference.
- **AC-3431-DIMPACT3**: Expected RED/GREEN, independent review, fresh canonical pre-pr, ordinary final Work/commit/push, Ready Refs PR/auto-merge, exact-head mandatory CI/scoped coverage and fetched configured-base containment prove this slice delivered.

### FR-048 milestone direct dependency impacts (2026-10-25)（原典）

- **AC-3431-MIMPACT1**: A milestone retains external blockers for its direct and resolved-roadmap member dependents, excludes other dependents and empty blocker rows, and inherits deterministic numeric order, deduplication and direct-only edges from global dependency_impacts. Duplicate/blank milestone IDs retain only their own direct membership under the existing rule. Preserve original dependency observations and both inputs.
- **AC-3431-MIMPACT2**: Absent Monitor yields null; supplied snapshots with no member blocker edge yield []. Degraded/aborted snapshots retain facts and enclosing provenance/missing inputs. Existing CLI serialization, actual generated English Claude/Codex PM guidance and README EN/JA expose the field and its limits. Health/confidence stay unknown; no readiness/priority/launch or transitive inference.
- **AC-3431-MIMPACT3**: Existing baseline, expected RED/GREEN, independent review, fresh entire canonical pre-pr, final Work/normal commit/push, Ready Refs PR/auto-merge, exact-head mandatory CI/scoped coverage and fetched configured-base containment prove this limited delivery.

### FR-048 Goal direct dependency impacts (2026-10-25, コウタ・モリ)（原典）

- **AC-3431-GIMPACT1**: Each Goal exposes dependency_impacts for dependents in its existing exact unique nonempty Goal-ID roadmap membership. Keep external blockers; exclude nonmember dependents and empty blocker rows. Inherit numeric order, distinct dependents and direct-only edges from the global inverse. Duplicate/blank Goal IDs add no members; invalid explicit Goal links remain reference facts. Original observations, missing inputs and both source inputs stay intact.
- **AC-3431-GIMPACT2**: Absent Monitor yields null; supplied snapshots with no member blocker edge yield []. Degraded/aborted snapshots retain facts and enclosing provenance. Existing CLI serialization, real generated English Claude/Codex PM guidance and README EN/JA expose the field and limits. No Goal achievement, metric attainment, priority/readiness/launch or transitive inference.
- **AC-3431-GIMPACT3**: Existing baseline, expected RED/GREEN, independent review, fresh entire canonical pre-pr, final Work/normal commit/push, Ready Refs PR/auto-merge, exact-head mandatory CI/scoped coverage and fetched configured-base inclusion prove this limited delivery.

### FR-048 roadmap direct dependency impacts (2026-10-25, ヒナ・ホンダ)（原典）

- **AC-3431-RIMPACT1**: Each roadmap diagnostic exposes dependency_impacts by filtering the existing global direct inverse to that row's directly saved Issue dependents. Keep external/shared blockers, numeric order and distinct direct dependents; exclude nonmembers and empty blocker rows. Duplicate/blank row IDs and invalid links retain independent membership without Goal/milestone/other-row expansion. Preserve authored Issue order/repeats, existing observations, missingness and both inputs.
- **AC-3431-RIMPACT2**: Absent Monitor yields null even for empty membership; supplied snapshots without member blocker edges yield []. Degraded/aborted snapshots retain facts and enclosing provenance. Existing CLI JSON, real generated English Claude/Codex PM guidance and README EN/JA expose the field and limits. No complete graph, transitive delay/critical path, health/priority/readiness or launch authority is inferred.
- **AC-3431-RIMPACT3**: Existing baseline, expected RED/GREEN, independent review, entire fresh canonical pre-pr, final Work/normal commit/push, Ready Refs PR/auto-merge, exact-head mandatory CI/scoped coverage and fetched configured-base containment prove this limited delivery.

### Issue #6235 — Reports / Execution Log scroll continuity (2026-10-26)（原典）

- **AC-6235-1**: Reports initially opens at the tail and preserves reading position on redraw (Issue #6235 AC-1).（廃止、2026-12-27 に明記：Reports の画面は無い。PM の報告は、ホームの会話とプロジェクトのログで読む。specs/pm/pm-report-window.md FR-002、specs/gui/logs-window.md FR-025）
- **AC-6235-2**: Execution Log initially opens at the tail and preserves reading position across replacement snapshots (Issue #6235 AC-2).
- **AC-6235-3**: Both views follow appended content at the tail and hold position while reading history (Issue #6235 AC-3).
- **AC-6235-4**: Frontend behavior tests and headed Chromium dark/light cover tab switches and PM hide/reveal with zero console/page errors (Issue #6235 AC-4).

### FR-048 供給済み依存辺の到達可能性（2026-10-26、ルミ・ハヤシ）（原典）

- **AC-3431-REACH1**: `policy.dependency_reachability` は供給済み canonical `blocked_by` 辺の逆引きから直接・間接の到達先を番号順・重複なしで表示する（各行 `issue_number`, `dependent_issues`）。繰返し/矛盾する入力行の辺は既存直接逆引きと同じく併合する。循環/self-loopでも停止し根自身を結果から除外する。cycle/bundle宣言だけから辺を作らない。既存直接逆引き・raw観測・両入力は不変。
- **AC-3431-REACH2**: Goal/milestone/roadmap各診断も同fieldを持つ。まずglobal全供給辺を辿り、その後に既存membership helperで終点dependentのみを絞る。外部blocker/外部中間nodeを失わず空rowを除去し、既存の重複/空ID・不正linkの所属定義を変更しない。Monitor不在はnull（空所属も同じ）、供給辺または該当到達先なしは[]。degraded/abortedの事実と enclosing provenance/欠測を保つ。既存CLI JSON・実生成English Claude/Codex guidance・README EN/JAが範囲と制約を説明する。
- **AC-3431-REACH3**: baseline→期待RED→最小GREEN、独立review、fresh canonical pre-pr、通常commit/push、Ready Refs PR/auto-merge、exact-head必須CI/scoped coverageとfetched configured-base包含により限定配信を証明する。

### 2026-10-26 共通PM入力と周期tick: 破棄＋満額quiet interval（原典）

- **AS-PM-PERIODIC-INPUT-DROP**: 人間が入力中に到来した周期supervision tickは破棄し、pendingとして送信/clear後にcatch-up配送しない。
- **AS-PM-PERIODIC-QUIET**: 最新の人間の通常入力/送信/clearを起点に現設定loop_interval_secsの満額intervalを待つ。継続入力は起点をreset。残り時間だけの待機や即時追送をしない。自動tick等の機械入力を人間入力と混同しない。
- **AS-PM-PERIODIC-COMMIT-GUARD**: decision後queued/prepared workerの物理配送直前にも、現在のexact Session/runtime incarnation・human input revision・empty composer・満額quietを再評価する。途中入力や旧Sessionは送らず、同じ保留tickを復活させない。
- **AS-PM-PERIODIC-BOUNDARY**: Monitor内部scanは継続。明示ユーザー入力/pm.messageと重要delta/idle/escalationの保持・配送を周期tickと区別し、既存busy/pause/authority/semantic ACK/同一operationの保護を維持する。重要eventを捨てる仕様ではない。
- **AS-PM-PERIODIC-CLOCK**: deterministic clockで入力直前/入力中/submit/clear/継続入力/複数skip/満額境界/decision→worker race/旧incarnationと、重要event非喪失を固定する。実装前の期待RED、最小GREEN、独立review・既存Windows実PM証跡/通常delivery gatesを保持。

### 独立受入 FAIL の分類と継続（curated 6454356791、2026-10-28）（原典）

- **AC-3431-FRROUTE1**: autonomous の merge と pending Close で FAIL が生じても false/SHA/AC snapshot/review attempts と Close veto を保存し、FAIL 単独の terminal human 分類・claim/window/slot 解放を起こさない。既存 steering の同理由 dedup と prefs restart を検証する。
- **AC-3431-FRROUTE2**: live partial writer はその ownership と max_active を保持する。Complete/no-live/unknown は完了も無条件 requeue/clear も許可しない。真の human kind と manual handoff、SHA-bound reviewer gate、既存 exact-owner remediation/terminal successor の専用証明境界を保持する。FAIL 詳細を親未達だけと断定しない。
- **AC-3431-FRROUTE3**: 期待 RED→最小 GREEN、関連回帰/独立 review、fresh canonical pre-pr、通常 commit/hooks/push、Ready Refs PR/auto-merge、exact-head 必須 CI/scoped coverage と fetched configured-base 包含を記録する。

### T235 配送観測のpure分類（2026-10-28、ユズ・アサノ）（原典）

- **AC-3431-DCLASS1**: typed MERGED/CLOSED-unmerged、既知CI failure（cancelled/timed-outを含む）/changes requested/unresolved threads/conflict/同期が必要なBEHINDを分類する。既知blockerは他dimensionのpending/unknownに隠さない。CI pendingとgreenは観測が揃えば保持となり、未取得checks/threads/mergeabilityはUNKNOWNとして保持する。
- **AC-3431-DCLASS2**: strict=falseと既存非Draft merge queueのBEHINDは同期理由にしない。strict=true/不明は従来境界を維持。既head/check/review/threadのraw事実から派生し、inventoryのderived lifecycleやcompletionのbody/CodeRabbit/承認条件を新watch品質gateへ流用しない。入力・既API・Monitor/quality/authority/terminal履歴を変更しない。
- **AC-3431-DCLASS3**: 既関連test→期待RED→最小GREEN、独立review、fresh全canonical pre-pr、通常commit/hooks/push、Ready Refs PR/auto-merge、exact-head必須CI/scoped coverageとfetched configured-base包含を記録する。 新しいremote取得・schema/store・GUIは対象外。

### Failed genesis member settlement (2026-10-28)（原典）

- **AC-3431-FGR1**: A failed pre-readiness genesis launch with a bound member removes its proven absent assignment through the existing canonical roster recovery, while retaining terminal generation evidence and allowing the ordinary fresh successor path.
- **AC-3431-FGR2**: Existing Session path leases, all runtime/handshake absence checks, local scope, exact assignment CAS and switch pins continue to fence recovery. Live, uncertain, foreign, changed, manual and post-readiness state retain their existing semantics. No release guard is weakened or public recovery operation added.
- **AC-3431-FGR3**: Expected RED, minimum GREEN, independent review, fresh full canonical pre-pr matrix, ordinary commit/hooks/push, Ready Refs PR/auto-merge, exact-head mandatory CI/scoped coverage and fetched configured-base inclusion are recorded. Existing real headed dark/light launch/roster regression checks console/page errors.

### ユーザー依頼タスク/継続追跡（2026-11-02 interview） ＞ 受け入れ条件（原典）

- **AC-UTASK-001**: [US-UTASK-1 / FR-159] Given authenticated humanの要望・変更・不具合、When PMが取り込む、Then 原文へ戻れる親Taskと必要な子Taskが自動登録される。質問/雑談/自動tick/foreign turnではTaskを作らない。
- **AC-UTASK-002**: [US-UTASK-1/4 / FR-159/FR-167] Given 依頼受理後にPM回答/Reports成功前のcapacity・停止、When 同projectでPMを再開/変更する、Then pending intake/sourceidから同じ依頼を1回だけTask化する。重複turn replay・crash境界・保存失敗を注入し、未captureを0件/完了としない。
- **AC-UTASK-003**: [US-UTASK-1 / FR-160/FR-161] Given 1親/複数子/関連Issue、When Issue登録・PR作成・一部子完了、Then 親checkは付かず残作業/原目的が見える。子全完了でも原依頼達成確認前は未完了。
- **AC-UTASK-004**: [US-UTASK-2 / FR-162] Given 最新条件を満たす根拠、When PMが完了確認してcheck、Then 原文不変でactor/time/reason/evidenceと対象revisionを保存し、ユーザーの変更と区別できる。
- **AC-UTASK-005**: [US-UTASK-2/4 / FR-163/FR-167] Given 完了Task、When ユーザーがcheck解除、Then 未完了＋fresh再評価待ちとなる。旧証拠/遅延responseでは再checkされず、新しい確認/次actionを保存する。元Issue requeue/launchは0。
- **AC-UTASK-006**: [US-UTASK-2 / FR-162] Given 誤分類/訂正/取消、When ユーザーが修正、Then 原文と過去auditを保ち、目的/条件/分類の変更と取消を記録する。取消に達成完了checkboxを付けない。
- **AC-UTASK-007**: [US-UTASK-1 / FR-165] Given 過去の未完了/完了不明/根拠付き完了、When PMが取込みを2回行う、Then 未完了/不明だけがsourceidを保って各1件入り、不明は未完了。policy版/再試行key変更後も同sourceのTaskは増殖しない。MVVM/Agent改善の元目的と関連Issueを確認できる。
- **AC-UTASK-008**: [US-UTASK-4 / FR-166] Given 保存済み親子/解除/待ち/pending intake、When PM restart/model/provider変更・UI再接続、Then 同projectで状態/原文/audit/再評価対象を保持し、別projectへ混在しない。
- **AC-UTASK-009**: [US-UTASK-4 / FR-167] Given 同revisionから2操作と重複operation id、When CAS競合・同一retry・異内容id再利用、Then 正規1更新だけ適用し、残りは既receiptまたは明確な拒否となる。旧条件/旧checkの上書き0。
- **AC-UTASK-010**: [US-UTASK-4 / FR-167] Given 書込/rename/readback失敗または応答喪失、When 更新する、Then 旧確定状態と失敗/未確認を表示し成功を捏造しない。read/reconcile後の同id再処理で欠落/重複/完了巻戻りなし。
- **AC-UTASK-011**: (visual) [US-UTASK-3 / FR-164] Given PM画面、When 一覧/親子/詳細/会話/Reportsへ移る、Then Tasksを主表示に原依頼/条件/担当/待ち/証拠へ辿れる。既PM会話・Reports・Execution log・同terminal runtime/scrollを壊さない。（一部置き換え、2026-12-25 に明記：PM の専用の画面は、ホームに替わった。ホームは「すべて」（全体の PM との会話）、「チャンネル」（プロジェクト）、「セッション」（作業）の 3 つからなる（オーナー決定 2026-12-24。specs/gui/pm-conversation-home.md。2026-12-25 の決定で、ホームは全体の PM との 1 本のチャットになり、プロジェクトとタスクは左の案内に移った。同 FR-023）。依頼の記録（Task）を主の画面の中心に置く部分は廃止済み。記録そのもの（FR-159〜FR-163・FR-165〜FR-171）は、PM が頼まれたことを忘れないための記録として有効。削除せず明記して残す）
- **AC-UTASK-012**: (visual) [US-UTASK-3 / FR-168] Given 有効/無効の常設方針と達成Task、When 一覧表示・Task checkを操作、Then 有効方針をbadge/checkboxなしで区別し、方針のsupersessionや権限をTask操作で変えない。
- **AC-UTASK-013**: [US-UTASK-3/4 / FR-167/FR-170] Given 多窓/遅延/欠落revision/断線、When task projectionを更新/再同期、Then 同project最新版のみ表示し、focus/draft/scroll/selectionを同identityで維持。旧ACKを新Taskへ流用しない。
- **AC-UTASK-014**: (visual) [US-UTASK-3 / FR-164/FR-170] Given 実Chromium dark/light・既狭幅profile、When keyboard/checkbox/詳細/子進捗を操作、Then 到達性・label/focus/状態を実測しconsole/page error0、Agent Visual Checkを保存する。fixtureと実PM/consumer受入を区別する。
- **AC-UTASK-015**: [US-UTASK-4 / FR-169] Given Task mutationとinvalid/foreign actor、When check/cancel/reopenを要求、Then Task正規権限のみ適用しIssue/PR/Monitor/CI/approvalへの副作用0。正当なPM/userは誤拒否せず、拒否時は現在状態と回復操作を提示する。
- **AC-UTASK-016**: [US-UTASK-1..4 / FR-170] Given 同final HEAD、When 既derived全matrix/required CI/独立review/通常配送とfetched base包含を確認、Then 全対象ACの実証済み分だけ精算する。親Issue #3431全体/別owner/性能比較を完了扱いせず、旧FAIL/閾値/予算を保持する。
- **AC-UTASK-017**: [US-UTASK-1/4 / FR-171] Given 元MVVM/Agent改善Taskが未完のまま一時復旧を処理、When PM再起動・新しい人間依頼・resident cycle、Then 元Taskを未完のまま次action/owner進捗/待ち理由へ戻し、旧完了根拠で閉じない。正常なTask読取とmissing/unreadableの対照で、欠測はdegraded/回復対象として保持し0件/完了を返さない。Task照合だけによるMonitor起動/CI等gate変更0。

### Issue #6691: host failure during PM wake delivery (2026-11-03)（原典）

- **AC-6691-1**: A failing host command gets one external-event retry, then one cause-bearing diagnostic and no repeated submissions or warnings.
- **AC-6691-2**: A transient failure reuses the same wake ID at the next opportunity and successful delivery clears it exactly once.
- **AC-6691-3**: Host failure/recovery regressions are demonstrated RED then GREEN, and a changed owner generation can recover.

### Issue #6722 — bounded Q&A Stop and independent PM periodic wake (2026-11-04)（原典）

- **AC-6722-1**: Automatic/tool-answer/mid-turn cases cannot trap Stop, and native-human instruction authority remains strict.
- **AC-6722-2**: An unresolved Q&A Stop obligation releases in a finite number of attempts.
- **AC-6722-3**: Periodic wake follows PM pause/interval/quiet state independently of Monitor enabled and queue contents.（2026-12-26 補足：全体の PM がオフの時の決まり。オンの時は common-pm-per-terminal の FR-026 に従い、変化があった時と、開いている課題が動かないまま時間がたった時だけ起こす）
- **AC-6722-4**: Regression tests deliver wake after Monitor Off and after an automatic turn.

### Issue #6890 — PM lifecycle Board status と復元 Issue 帰属（原典）

- **AC-6890-1**: PM の直接 Issue link と過去 branch link の両方で SessionStart / Stop の Board status が生成されない。
- **AC-6890-2**: automatic_restore は現在の Monitor launch / inbox が証明する owner だけを採用し、不在・無関係な旧 Issue を継承しない。
- **AC-6890-3**: 通常の実装 agent の開始・ready status を維持し、fresh verify.run と必須 CI、develop への配信を確認する。

### UTASK overview — finite acceptance (2026-11-09, チアキ・ウエダ)（原典）

- **AC-UTASK-OV1**: 保存済みTaskをPM既定Tasks表示から確認。未完了が既定、title/状態/親子/担当/待ち/次action/再評価待ちを表示、完了/取消は任意表示。最大50件の境界・全件数・未分類pending数を明示し、省略を全件/0件と偽らない。（一部置き換え、2026-12-25 に明記：PM の専用の画面は、ホームに替わった。ホームは「すべて」（全体の PM との会話）、「チャンネル」（プロジェクト）、「セッション」（作業）の 3 つからなる（オーナー決定 2026-12-24。specs/gui/pm-conversation-home.md。2026-12-25 の決定で、ホームは全体の PM との 1 本のチャットになり、プロジェクトとタスクは左の案内に移った。同 FR-023）。依頼の記録（Task）を主の画面の中心に置く部分は廃止済み。記録そのもの（FR-159〜FR-163・FR-165〜FR-171）は、PM が頼まれたことを忘れないための記録として有効。削除せず明記して残す）
- **AC-UTASK-OV2**: TaskStore変更だけでも既Reports versionが進み、同内容pollは再描画しない。missingと破損/initialized後欠落を区別。失敗で既知Taskを消さずstale/回復案内を示す。旧Session/epoch/requestは既modelで拒否。
- **AC-UTASK-OV3**: Reports/log/同terminal runtime/scrollを保持。実Chromium headed dark/light・狭幅/keyboardでTasks切替・子/待ち/再評価/完了filter・保存変更/失敗、console/page error0を検証。Operator tokens/共有model使用。
- **AC-UTASK-OV4**: baseline/期待RED/最小GREEN/独立review/fresh canonical pre-pr/通常commit/push/Ready Refs PR/requiredCI/scoped coverage/auto-merge/fetched develop包含後、この有限ACのみ精算。親OPEN/元tasks/旧FAIL保持。

### 2026-11-09 追記: ユーザーへの質問は選択形式を既定にする（FR-ASK-CHOICE） ＞ Acceptance Criteria（原典）

- **AC-3431-ASK-1**: 生成される `$gwt-pm` guidance（canonical source と Claude/Codex 両 mirror）に、判断・確認依頼は選択形式を既定とすること（2〜4 選択肢、推奨を先頭に明示、各選択肢の結果を 1 行、自由入力の余地を残す）が記載され、guidance 回帰テストで固定される。
- **AC-3431-ASK-2**: Claude Code PM では判断依頼がネイティブ選択 UI（AskUserQuestion）で提示され、選んだ回答がそのまま Q&A として Reports に保存される。保存できない場合は失敗として見える。（2026-12-25 置き換え：選択肢は、PM の端末の中だけに出る選択画面ではなく、判断として登録し、ホームの判断カードで出す。FR-215・AC-136）
- **AC-3431-ASK-3**: Codex PM と GUI の PM チャット/Reports の判断依頼（kind decision）は、選択肢を構造化データとして持ち、GUI では選択ボタンとして描画され、押した選択が PM への回答として届く。選択 UI の無い面では番号付きの選択肢として表示される。
- **AC-3431-ASK-4**: 選択肢にできる質問を自由文だけで出した場合を負例とし、選択肢にできない自由記述の質問は自由文を許す正例とする対照を、既存の report/guidance 試験に追加する。

### 2026-11-10 追記: PM チャット UI（ユーザー指示 2026-11-08 / 2026-11-10）（原典）

- **AC-3431-CHAT-1**: PM ウィンドウは Home を既定とし、Home から 1 操作で Chat に到達できる。PM セッションを再束縛しても Home 既定と同じ導線を保ち、新しいセッションの会話を表示し、古いセッションの応答を表示しない。ユーザー発言（右）と PM 応答（左）がバブルで時系列に並び、PM 応答の Markdown（見出し・箇条書き・表・コード）が整形されて描画される。（原典の注記〔PM ruling: Home entry / Chat access (2026-11-11 UTC)〕：Board decision `1a718c7f-4b54-4b2c-8b9e-2374679ce020` supersedes only the Chat-default part of FR-CHAT-1 and AC-3431-CHAT-1. Issue #7007 FR-001 and the shipped Home default remain authoritative.）
- **AC-3431-CHAT-2**: ツール呼び出し行、ANSI 制御列、スピナー、hook 注入文、Stop hook feedback、自動 tick のプロンプトが、チャット表示に 1 件も出ない。これを、それらを含む実セッションの記録を入力にした回帰テストで検証する。
- **AC-3431-CHAT-3**: 入力欄から送ったテキストと画像添付が PM に届き、画像はユーザーのバブルにサムネイルで出る。
- **AC-3431-CHAT-4**: 同じ PM セッションの生ターミナルを Works 側から開ける。チャット表示から生ターミナルへ切り替える導線がある。
- **AC-3431-CHAT-5**: 会話中に受理した依頼が同じ画面の Tasks 欄に親子 Task として現れ、Task から該当する会話位置へ戻れる。
- **AC-3431-CHAT-6**: 実 headed の dark / light で、上記 1〜5 を満たす画面の証跡を残す。ユーザーの画面確認を受けて完了とする。

### 原典の ID なしの規範的な箇条（2026-12-09 照合、転記時に付番）

- **AC-067**: 1. #3476 / #3477 の Codex pane が rate limit で実行不能になる。 2. ユーザーが Issue Monitor profile を Claude Code に変更し、PM が canonical failover operation を指示する。 3. Monitor は旧 launch identity を exact-match で終端化し、claim/slot 経路から Claude Code を 1 体だけ起動する。 4. 旧 Codex pane の遅延 close / scan が到着しても、Claude Code pane は requeue または重複起動されない。 5. detached PM から title-summary / current_focus / progress_summary を更新でき、長い fresh HOME でも bounded subscribe と immediate launch が動作する。（元は ID なし、転記時に付番。原典「追加受け入れシナリオ」のシナリオ）
- **AC-068**: 1. Given a registered PM launched from its dedicated PM worktree, when it invokes `pm.message.send` with either the default scope or the canonical project root, then both paths resolve the same registration and the authenticated server owns the final authorization decision.（元は ID なし、転記時に付番。原典「Corrective acceptance scenarios」のシナリオ）
- **AC-069**: 2. Given an idle Claude Code or Codex target in the same project, when the registered PM sends one instruction, then the instruction does not remain in the composer, a new target turn begins, and the command returns a correlated `delivered` result.（元は ID なし、転記時に付番。原典「Corrective acceptance scenarios」のシナリオ）
- **AC-070**: 3. Given an ordinary agent, stale PM registration, foreign project, or unauthorized target, when the command is attempted, then no target bytes are written and the command returns `failed` with a reason.（元は ID なし、転記時に付番。原典「Corrective acceptance scenarios」のシナリオ）
- **AC-071**: 4. Given loss of the origin response after acceptance, when the caller retries the same operation once, then the prior durable result is returned and the target receives no duplicate body.（元は ID なし、転記時に付番。原典「Corrective acceptance scenarios」のシナリオ）
- **AC-072**: 実行中 Agent への追加指示が Board の次turn依存ではなく、bounded delivery と receipt で確認できる。（元は ID なし、転記時に付番。原典「Success Criteria」の成功基準）
- **AC-073**: PM の pause / resume / stop / restart / reassign が exact identity にだけ作用し、二重実行や無関係pane停止を起こさない。（元は ID なし、転記時に付番。原典「Success Criteria」の成功基準）
- **AC-074**: 未読 blockerやstale planがある状態では done / verify / PR / merge / execution complete が成立しない。（元は ID なし、転記時に付番。原典「Success Criteria」の成功基準）（状態、2026-12-26 に明記：完了の前に未読の指示で止める関門は、この形では作っていない。PM の伝言の返事と期限は FR-211、完了してよいかの判断は specs/core/issue-completion-settlement.md が持つ。削除せず明記して残す）
- **AC-075**: command と lifecycle の状態はPM再起動やAgent異常終了後も復元され、responsible partyと次操作が常に一意に表示される。（元は ID なし、転記時に付番。原典「Success Criteria」の成功基準）
- **AC-076**: gwt以外のsample repositoryとgwt self-hosted repositoryの両方で、同じPM control matrixがPASSする。（元は ID なし、転記時に付番。原典「Success Criteria」の成功基準）
- **AC-077**: PMが操作可能なsurfaceはcapability catalogから列挙でき、全mutationがscope / authority / confirmation / receipt / readbackを持つ。（元は ID なし、転記時に付番。原典「Success Criteria」の成功基準）
- **AC-078**: app settings、project、runtime、Agent、Issue / Work / Monitor、PR / releaseの代表操作が既存domain ownerを通してend-to-endで実行できる。（元は ID なし、転記時に付番。原典「Success Criteria」の成功基準）
- **AC-079**: secret漏えい、cross-project collateral、confirmation待ちによるactive slot占有、partial successの完了扱いが0件である。（元は ID なし、転記時に付番。原典「Success Criteria」の成功基準）
- **AC-080**: PM registry/app runtime/frontend contract tests, managed-assets integration tests, and Grok launch tests cover FR-119–FR-122.（元は ID なし、転記時に付番。原典「Success criteria and ownership」の成功基準）
- **AC-081**: Isolated headed Chromium verifies Grok PM selection and Model/Effort controls in dark/light themes with no app console/page errors.（元は ID なし、転記時に付番。原典「Success criteria and ownership」の成功基準）
- **AC-082**: Windows topology contract tests reproduce the former compile-time stub no-op and prove truthful unavailable output.（元は ID なし、転記時に付番。原典「Success criteria and ownership」の成功基準）
- **AC-083**: Authenticated command-plane tests prove server-derived project scope, valid acceptance, invalid/stale rejection, single-flight behavior, and no unrelated-project scan.（元は ID なし、転記時に付番。原典「Success criteria and ownership」の成功基準）
- **AC-084**: Focused and full verification preserve Unix daemon behavior and the existing scheduled recovery path.（元は ID なし、転記時に付番。原典「Success criteria and ownership」の成功基準）
- **AC-085**: Authority, target mismatch, replay, durable launch identity, stop-held, recovery-pending, queue quarantine, pane/claim settlement, materializing recovery, profile pinning, failover fencing, ambiguous persistence, restart/rebase, and legacy compatibility matrices pass with zero false-positive authorization.（元は ID なし、転記時に付番。原典「Success criteria and ownership」の成功基準）
- **AC-086**: `reason` and receipt identity remain visible after prefs roundtrip and daemon reconciliation.（元は ID なし、転記時に付番。原典「Success criteria and ownership」の成功基準）
- **AC-087**: A launched Issue never has both an old live pane and a runnable successor due to stop, failover, or recover.（元は ID なし、転記時に付番。原典「Success criteria and ownership」の成功基準）
- **AC-088**: canonical guidance と section-local contract tests が4契約を固定する。（元は ID なし、転記時に付番。原典「成功基準」の成功基準）
- **AC-089**: Claude/Codex の generated `gwt-pm` mirror が byte-identical で、実ファイルに4セクションが materialize される。（元は ID なし、転記時に付番。原典「成功基準」の成功基準）
- **AC-090**: 既存 Hard limits、FR-066、FR-111、FR-041、FR-112 と矛盾せず、focused/full verification が PASS する。（元は ID なし、転記時に付番。原典「成功基準」の成功基準）
- **AC-091**: canonical `gwt-pm` guidance と contract tests が inventory → identify → delivery reconciliation → recovery/diagnostic record → exact close → disposition digest の順序を固定する。（元は ID なし、転記時に付番。原典「成功基準」の成功基準）
- **AC-092**: error / needs_human / unsettled idle の保持テストと、settled・diagnostically valueless pane の cleanup 契約テストが共に PASS する。（元は ID なし、転記時に付番。原典「成功基準」の成功基準）
- **AC-093**: generated Claude/Codex mirror が同じ契約を materialize し、runtime state と Work outcome の分離を維持する。（元は ID なし、転記時に付番。原典「成功基準」の成功基準）
- **AC-094**: parser/model、explicit-root scope selection、omission/invalid-root、actual-source provenance の focused contract tests が PASS する。（元は ID なし、転記時に付番。原典「成功基準」の成功基準）
- **AC-095**: distinct caller cwd / target project / isolated HOME を使う real-binary E2E で status 5 項目の semantic parity と `project_store` identity を確認する。（元は ID なし、転記時に付番。原典「成功基準」の成功基準）
- **AC-096**: #3492 の exact/sibling/ambiguity matrix、PM observer non-drain、full Rust verification が退行しない。（元は ID なし、転記時に付番。原典「成功基準」の成功基準）
- **AC-097**: The #3578 checkout passes the focused Phase 24 matrices, full Cargo tests, repository coverage of at least 90 percent, fmt, strict clippy, build, commitlint, and canonical `verify.plan` / `verify.run`.（元は ID なし、転記時に付番。原典「Success criteria」の成功基準）
- **AC-098**: The final evidence names the exact pushed SHA and does not reuse verification recorded for `09303269`.（元は ID なし、転記時に付番。原典「Success criteria」の成功基準）
- **AC-099**: No browser-visible surface is changed; User Verification Result may be `n/a` only after the final changed-surface classification proves that boundary.（元は ID なし、転記時に付番。原典「Success criteria」の成功基準）
- **AC-100**: PM の foreground gwtd 占有上限が10秒として全 canonical surface に現れ、長時間操作の detached ownership が明示される。（元は ID なし、転記時に付番。原典「成功基準」の成功基準）（一部置き換え、2026-12-27 に明記：上限は 10 秒でなく 5 秒である。すべての案内に上限を示すことと、長い操作を裏で持つことは有効。FR-155、AC-108）
- **AC-101**: notification 回収、pending dedupe、read retry 上限、mutation readback が contract tests で固定される。（元は ID なし、転記時に付番。原典「成功基準」の成功基準）
- **AC-102**: shared clause が delta wake、periodic wake、Stop continuation に verbatim で入り、generated Claude / Codex mirror parity が PASS する。（元は ID なし、転記時に付番。原典「成功基準」の成功基準）
- **AC-103**: focused / full Rust tests、fmt、strict clippy、90%以上の coverage、tool-recorded verification が PASS する。（元は ID なし、転記時に付番。原典「成功基準」の成功基準）
- **AC-104**: AC-1〜AC-7 に対応する section-local tests と Stop continuation test が RED→GREEN で通る。（元は ID なし、転記時に付番。原典「成功基準」の成功基準）
- **AC-105**: `cargo test -p gwt-skills`、focused gwt test、managed asset parity、full Rust matrix、fmt、strict clippy、90%以上の coverage、canonical `verify.plan` / `verify.run` が PASS する。（元は ID なし、転記時に付番。原典「成功基準」の成功基準）
- **AC-106**: browser-visible / TUI surface を変更せず、最終 changed-surface classification で User Verification Result `n/a` を確認する。（元は ID なし、転記時に付番。原典「成功基準」の成功基準）
- **AC-107**: Issue #3825 の AC-1〜6を focused contract tests で検証できる。（元は ID なし、転記時に付番。原典「Success criteria」の成功基準）
- **AC-108**: 既定60秒 cadence を render した Stop test が subscribe timeout 5秒と non-wait ordering を固定する。（元は ID なし、転記時に付番。原典「Success criteria」の成功基準）
- **AC-109**: Generated Claude/Codex mirror と runtime wake/Stop injection が canonical wording と一致する。（元は ID なし、転記時に付番。原典「Success criteria」の成功基準）
- **AC-110**: Existing reporting、stalled inventory、PR inventory、retry/dedupe tests が回帰しない。（元は ID なし、転記時に付番。原典「Success criteria」の成功基準）
- **AC-111**: UI / TUI / WebView、daemon protocol、persistent stateへの変更が無い。（元は ID なし、転記時に付番。原典「Success criteria」の成功基準）
- **AC-112**: PM runtime の skill 数が PM 契約の範囲まで減り、その集合がテストで固定されている。（元は ID なし、転記時に付番。原典「成功基準」の成功基準）
- **AC-113**: 実装エージェント側の skill セットが不変であることがテストで固定されている。（元は ID なし、転記時に付番。原典「成功基準」の成功基準）
- **AC-114**: 配布集合の定義が 1 箇所にあり、PM 用と実装用の差分がそこだけを読めば分かる。（元は ID なし、転記時に付番。原典「成功基準」の成功基準）
- **AC-115**: All four scenarios have focused regression evidence, followed by package tests, strict clippy, formatting, coverage and canonical verification. No browser-visible surface changes.（元は ID なし、転記時に付番。原典「Success criteria and scope」の成功基準）
- **AC-116**: Success criteria: `cargo test -p gwt --bin gwt pm_wake_tests -- --test-threads=1` includes the Issue #3932 regressions and passes.（元は ID なし、転記時に付番。原典「2026-10-10 Addendum — Immediate Agent idle wake (Issue #3932)」の「Success criteria:」の文）
- **AC-117**: Success criteria: focused Rust acceptance tests and frontend contracts pass; an isolated checkout with fresh HOME passes real headed Chromium dark/light tests with zero console/page errors. Use canonical pre-pr verification and required CI before delivery. User Verification Result: n/a (autonomous).（元は ID なし、転記時に付番。原典「2026-10-10 Addendum — Resident PM Pause / Resume (Issue #3812)」の「Success criteria:」の段落）
- **AC-118**: User scenario: opening Reports or Execution Log shows the latest content initially. New content follows the tail while the reader is at the bottom; a reader reviewing history keeps their position, including tab switches and PM window hide/reveal.（元は ID なし、転記時に付番。原典「Issue #6235 — Reports / Execution Log scroll continuity (2026-10-26)」の「User scenario:」の段落）
- **AC-119**: Success criteria: focused pm-chat / terminal-viewport-reflow Node tests and pm-chat-live headed cases pass, fresh canonical pre-pr verification passes, and the Ready PR merges into develop.（元は ID なし、転記時に付番。原典「Issue #6235 — Reports / Execution Log scroll continuity (2026-10-26)」の「Success criteria:」の文）

### PM の報告の原則（2026-12-10、オーナー明言）

- **AC-120**: 開いている課題がある状態の定期の報告に、動いたこと・詰まっていること・次に起きることの 3 つがある。（検証方法：報告の内容の確認）（FR-203）
- **AC-121**: 開いている課題がある状態で、「変化なし」だけの報告が出ない。変化が無いと述べる報告には、対象が示されている。（検証方法：動きの無い時間帯の報告の確認）（FR-204、FR-205）
- **AC-122**: 開いている課題に動きが無いとき、報告がそれを問題として挙げ、止まっている理由と次の一手を含む。（検証方法：課題を止めた状態での報告の確認）（FR-206）
- **AC-123**: 対象の課題がすべて閉じているときにだけ、全体としての「変化なし」が報告される。（検証方法：課題が残っている状態と、すべて閉じた状態の報告の比較）（FR-207）
- **AC-129**: 報告の記録の途中の 1 行を書き換えても、前後の読める行が取り込まれ、読めない行が行番号つきで示され、新しい報告を追記できる。書き換えた中身は、読める報告として出ない。（検証方法：記録の行を書き換えるテスト）（FR-209）最後の行が書きかけでも、前の行が読め、新しい報告といまの状況を書き込め、書きかけの中身は隣のファイルに残る。（検証方法：書きかけの行を足すテスト）（FR-209、2026-12-25 追加）
- **AC-130**: 計画の記録に、優先順位、依存、担当、予測、進行中の数の写しが無い。（検証方法：記録の中身の確認）（FR-208）
- **AC-131**: 目標を消すと、`pm.plan.status` と記録から消え、`pm.plan.receipts` に、いつ、誰が、なぜ消したかが残る。指されている行は、何も変えずに相手を示して断る。1,000 回変えた後も `pm.plan.status` の大きさは増え続けず、古い要求の再送は1回だけ効く。（検証方法：テスト）（FR-210）
- **AC-132**: 宛先以外の返事は断られ、同じ返事は1つの記録になる。取り消した伝言は担当に渡らず、渡った後の取り消しは断られる。期限切れは PM の交代の後も1回だけ伝わる。返事が無くても `pr.create` と完了の操作は通る。（検証方法：テスト）（FR-211）
- **AC-133**: 人の発言の後、PM が何もしなくても受付待ちがちょうど1件増え、同じ文を2回書けば2件になる。答える前に PM が止まり、別のツールの PM に替わっても、同じ発言は1件のままである。保存に失敗した控えは残り、要約に件数が出て、直った後に1件になる。自動の通知、別のプロジェクト、登録済み PM ではない Session では増えない。全体の PM が渡した発言も、渡した先で1件になる。（検証方法：テスト）（FR-212）
- **AC-134**: gwt 以外のプロジェクトの案内には、gwt 本体のリポジトリ名、取り込み後の検査の設定名、gwt のビルドの手順、別のブランチ名が出ず、統合先はそのプロジェクトのブランチになる。gwt 本体の案内には、全部の決まりが残る。（検証方法：テスト）（FR-213）
- **AC-135**: PM のセッションから、プロジェクトのソースへの Edit、Write、NotebookEdit、apply_patch が、PM 自身のチェックアウトでも担当の worktree でも断られ、断る文に課題の作成と順番待ちへの追加がある。メモ、実行用ディレクトリ、一時フォルダー、ほかのリポジトリ、git が無視するファイルへの書き込みは通る。PM でないセッションの動きは変わらない。（検証方法：自動テスト）（FR-214）
- **AC-136**: 登録済みの PM が選択画面の道具を呼ぶと、開かずに断られ、登録の呼び出しが返る。同じ worktree の PM でないセッションでは今までどおり開く。登録した判断は選択肢つきで 1 件だけ待ち、PM が入れ替わっても、答えがその時の PM に届いて残る。全体の PM の質問もホームに出る。生成される案内に、端末の選択画面を使う指示が無い。（検証方法：自動テスト）（FR-215）
- **AC-137**: 伝言の記録に、古い形の行、壊れた行、送った行を失った返事の行があっても、送る・読む・返事・取り消しが動く。一覧の件数に読めない行は入らず、行番号が出る。新しい伝言を足した後も、読めない行の中身は変わらない。（検証方法：古い形の行を置いたテスト）（FR-211）
- **AC-141**: 担当が止まっている課題あての伝言は `held` になり、次の担当の最初の入力と一緒に1回だけ渡る。読み直した後も、代わった担当にも、もう一度は渡らない。別の課題の担当と、別のプロジェクトの席には渡らない。閉じた課題あての預かりは `not_needed` と記録されて渡らず、取り消したものも渡らない。担当の手伝いの道具では渡らず、始まる時の文が長い担当には、最初の指示と一緒に渡る。（検証方法：自動テスト。FR-217、#9163）
- **AC-138**: 人が画面で止めたプロジェクトと、切った自動の作業は、登録済みの PM の `scheduler.config.set` で ON にできず、設定は1バイトも変わらない。確かめた後に人が止めても、常駐側が保存の直前に断る。PM が自分で切った物は、PM が戻せる。人が画面で始めると、その後は PM の操作が通る。（検証方法：設定の変更と常駐側の試験）（FR-216）
- **AC-139**: 予定の `next_run` が来ると、その予定の名前を付けた起こしが 1 回だけ PM に届き、次の日時を保存するとその日にまた 1 回届く。届かなかった起こしは、次の機会に届く。（検証方法：時計を進める試験）（FR-061）
- **AC-142**: テーマの下に Issue を足すと、計画を書き直さずに、その行の所属に入り、残りの数が増える。取りやめで閉じた Issue は完了に数えない。目標日を過ぎて残りがあれば `late`、GitHub を読めない時は `unknown` と理由が出る。テーマの無い前からの記録はそのまま読める。（検証方法：自動テスト。FR-218、#9155）
- **AC-143**: 依存待ちの Issue に、待ち始めと経過が出て、読み直した後も始まりは変わらない。束の子が閉じている、別の担当が作業中、ほかの束にいる時は、その番号と理由が出る。上限を越えた待ちが長い順に出て、上限が無ければ判定しない。表示しても、順番と割り当ては変わらない。（検証方法：自動テスト。FR-219、#9157）
- **AC-144**: 届いたことを確かめられないツールの、動いている担当への `pm.message.send` は、端末に何も入れずに断られ、理由にツールの名前と `board.post` が入る。止まっている時は、今までと同じ理由になる。課題の番号で送った時も同じで、伝言は預からない。（検証方法：テスト）（FR-220）
- **AC-145**: `critical` か `major` の障害を開くと、待っている課題は始まらず、壊れている物、終わりの条件、戻す担当が理由に出る。直すための課題は始まり、動いている課題とレビューは続く。`minor` では何も止まらない。書くことが欠けた頼みと、PM でないエージェントの頼みは、何も変えずに断られる。閉じると次の走査から始まり、切ってあるプロジェクトは切れたままになる。閉じた記録には、戻し方と、後の課題か要らない理由が残る。（検証方法：自動テスト）（FR-221）（2026-12-27 追加）始まっていた課題は、担当の画面が作業の途中で閉じても、障害の間に続きが始まる。
- **AC-146**: PM の端末に送っていない文がある間に見回りが続けて届かないと、見出しが、その文を送るか消すよう促す。文を送った直後の間など、別の理由で届かない時は、今までの見出しのまま。見回りが届くと、どちらも消える（検証方法：自動テスト）（FR-222）
- **AC-147**: スキルの先頭と毎回の心得に、同じ核が入る。スキルと `startup.md` の合計が 9,500 バイト以下で、核が 3,500 バイト以下になる。共通の案内のどの節も、ちょうど 1 つの参照ファイルに 1 回だけあり、参照どうしのリンクは、ある節を指す。監査が使う「利用者に聞く事」は、核の文と同じになる。（検証方法：`pm_guidance`、`board_reminder`、`pm_audit` のテスト）（FR-223）
- **AC-148**: PM が聞いた後に誰も動かさない担当は、10 分後、その 30 分後、その 2 時間後に 1 回ずつ言い直され、その後は言われない。その間の見回りでは PM が起きない。担当が動くか、`scheduler.wait` で理由が残ると、言い直しは止まり、次の停止は 1 回目から数える。PM を止めてある間は言わない。言い直しの文は、利用者の質問として扱われない。（検証方法：`idle_watch` の単体テスト、`pm_wake_tests`、`pm_reporting` のテスト）（FR-224）
- **AC-149**: ほかの事をしている途中に届いた利用者の言葉では、その言葉と一緒に、答えでターンを終える事が伝わる。利用者の言葉から 1 分たつと、待たせている時間と、答えでターンを終える事が伝わり、その後は 2 分ごとに伝わる。PM の Codex は、1 回の待ちを 30 秒までにして起動する（開き直した時も同じ）。ターンが終わると止まる。gwt の言葉だけのターン、PM ではない Session、サブエージェントには伝わらない。Claude Code と Codex の会話の記録に残った途中の言葉も数える。核は 3,500 バイト以下のままで、利用者の言葉を見回りより先にする事を含む。（検証方法：`pm_answer_due`、`event_dispatcher`、`pm_guidance` のテスト）（FR-225）
- **AC-150**: 全体の PM がオンでもオフでも、PM のターンの終わりは次の周回を始めない。周回を頼む呼びかけには決まりが付き、2 回目からは全文の 3 分の 1 より短い。利用者の言葉、担当の知らせ、終わった裏の作業の知らせには付かない。変化の無い周回では、GitHub を読み直さない事が伝わる。利用者の言葉が周回に割り込むと、その周回は次の見回りで 1 回だけ頼み直され、最後まで終わった周回は頼み直されない。登録から外れた PM、止めてある PM、監視を切ってある project では、ターンの終わりに作業場所を変えない。（検証方法：`pm_loop_stop_check` と `pm_wake_tests` のテスト）（FR-226）
- **AC-151**: 1 ターンに 2 つの言葉と gwt の知らせが届いた時、`pm.turn.record` の 1 回で、利用者が読んだ答えの入った Q&A、言葉ごとのテーマの判断（作るテーマは 1 つ）、続ける依頼が残る。答えの無いうちは断る。足りない部分は名前が返り、同じ命令の 2 回目は残りだけを書く。催促は 1 ターンに 1 回、1 つの文で出る。利用者の言葉が無いターンでは断る。（検証方法：`pm_reporting` と `pm_at_hand` のテスト）（FR-227）
- **AC-152**: 利用者のホームとツールにスキルがある時、PM の起動にはその名前を外す指定が付き、PM のスキルの名前は付かない。実装の担当の起動には付かない。PM に配るスキルに、計画、議論、登録の物が無い。（自動テスト。Codex と Claude Code の本物で、外した名前が最初の依頼に出ないことを、代役のモデルで確かめる）（FR-228）
- **AC-153**: `pm.planning_task.create` の 1 回で、テーマの下に、種類「設計」で待ち行列に入った課題が 1 件でき、繰り返しても増えない。その担当が登録した課題は同じテーマの下に並び、ほかの担当の課題は並ばない。計画の担当の最初の指示に、実装の指示が無い。終わった担当への答えは、PM を起こす理由になる。（自動テスト）（FR-229）
- **AC-154**: 登録された PM の `pm.round` は、1 回目に手を打つ必要のある所を全部、2 回目に変わった行と消えた行だけを返し、変わらない部分は名前で並べる。Board に 1 件増えた次の周回は、その 1 件だけを全文で返す。`full:true` は全部を返す。届かなかった答えと、1 回で出しきれなかった行は、次の周回に出る。会話が短くまとめ直された後は、全部を返す。登録されていないセッションには断る。周回の呼びかけと決まりに `daemon.subscribe` が無く、`pm.round` がある。前の版の呼びかけは、人の言葉として数えない。（検証方法：`pm_round`、`pm_reporting`、`pm_conversation`、`pm_loop_stop_check` のテスト）（FR-230）
- **AC-155**: 「同じラベルが並んで区別できない」「この表示では判断できない」と答えただけのターンは、`findings` が無いと記録できず、gwt がその文を読み返させる。閉じた課題、待ち行列に無い課題、無い判断の番号は断られる。直す課題が付いた後、利用者には、何を直すかと番号が 1 回届く。「日本語対応はいつ入る？」のような質問は、課題を作らずに 1 回の記録で終わる。（検証方法：`pm_reporting` と `pm_findings` のテスト、本物の Codex を使う `real-tools.test.mjs`）（FR-231）
- **AC-140**: 決まった時刻の記録から、中央値と件数がいつも同じに出る。始まりの時刻が欠けた課題は計算から外れ、外れた件数が出る。1件も無い時は値が無く、0 とは出ない。読んだ後に、計画と設定の記録は変わらない。（検証方法：自動テスト）（FR-058）
- **AC-PM-1224-1**: Hermes Agent、OpenClaw、OpenCode のどれを選んでも、PM の実行用ディレクトリの、そのツールが読む場所に PM のスキルがあり、最初の指示がそのツールの受け取り方で渡る。（検証方法：起動の設定と書き出したファイルの確認）（FR-PM-1224-2、FR-PM-1224-3）（2026-12-25 のオーナー決定で廃止：3 つのツールは対応から外した。PM になれるのは Claude Code、Codex、Grok Build。後継は specs/core/tools-and-accounts.md の FR-055）
- **AC-PM-1224-2**: その 3 つのツールの PM と話した内容が、gwt が渡した最初の指示を除いて、順番どおりにホームの会話に出る。同じターンの終わりが 2 回届いても、答えは 1 つだけ出る。（検証方法：フックの記録と会話の読み取りの確認）（FR-PM-1224-4）（2026-12-25 のオーナー決定で廃止：3 つのツールは対応から外した。PM になれるのは Claude Code、Codex、Grok Build。後継は specs/core/tools-and-accounts.md の FR-055）

### 段落単位の欠けの補完（2026-12-10、原典の「Acceptance:」段落、補完時に付番）

- **AC-124**: persistence/reload and auto_start preservation; no autonomous wake/reconcile/delivery while paused; registration and singleton preserved; Monitor scan/claim/launch and live Agents unaffected; GUI roundtrip and both themes; accumulated needs_human/fatal reconciliation exactly once; direct-user input does not unpause; repeated pause/resume does not create duplicate loops.（補完 2026-12-10：原典 spec コメント 7172889659 520 行、「2026-10-10 Addendum — Resident PM Pause / Resume (Issue #3812)」の「Acceptance:」段落。元は ID なし、補完時に付番）
- **AC-125**: Issue #5286 AC-1 (saved image and injected path), AC-2 (matching user/ledger cause), AC-3 (PM-inclusive regression), and AC-4 (this spec/tasks registration). Historical v9.115.0 failure must be distinguished from any independently reproduced failure when the original trace lacks its cause.（補完 2026-12-10：原典 spec コメント 7172889659 534 行、「2026-10-11 Addendum — Clipboard image upload recovery and diagnostics (Issue」の「Acceptance:」段落。元は ID なし、補完時に付番）
- **AC-126**: #5341 / #5342 / #5349 の各 AC。着地順の推奨は #5341 → #5349 → #5342。（補完 2026-12-10：原典 spec コメント 7172889659 582 行、「整合（既存規範との関係）」の「Acceptance:」段落。元は ID なし、補完時に付番）
- **AC-127**: production-unchanged retained-receipt RED -> related genesis41 GREEN; independent review Critical0/Important0/Minor0. Fresh full canonical vrr-ace143ad922c49ce8799deaff2216438 at final head is10/10PASS: genesis28+safety3+manual1+hygiene36=68 Rust PASS, one maintenance helper ignored, fmt/strict changed-crate Clippy/build/default gwtd restoration PASS. Isolated checkout/fresh-HOME real headed Chromium dark1/light1/failed0 checks launch/roster/restart/requeue and zero console/page errors. All15 output stream bytes/SHA256 and both trace ZIP CRCs match. Ordinary source and immutable PR-reference Work commits/hooks/push passed; original final Work was not rewritten. The exact original PR #6514 review thread was replied to and resolved with verified follow-up evidence; PR #6516 has no outstanding review threads.（補完 2026-12-10：原典 spec コメント 7172891848 259 行、「FGR bounded delivery and retry correction (2026-10-29)」の「Acceptance:」段落。元は ID なし、補完時に付番）
- **AC-128**: RPT-F1..7 and RPT1..8 remain unchecked until their actual evidence exists. User Verification Result: n/a (autonomous). Agent Visual Check is separate measured evidence. Parent Issue #3431 stays open.（補完 2026-12-10：原典 spec コメント 7172892268 34 行、「Implementation and verification order」の「Acceptance:」段落。元は ID なし、補完時に付番）
- **AC-PM-1210-1**: PM が応答できない間に新規の割当が進まず、待ちの件数と時間が下部の帯に出る。（検証方法：PM を止めた状態での確認）（FR-PM-1210-5）
- **AC-PM-1210-2**: 復元時に、PM の立ち上がりより前にエージェントが起動しない。（検証方法：再起動後の起動時刻の突き合わせ）（FR-PM-1210-6）

## 非機能要件

FR-046〜063 cross-cutting completion criteria（原典）:

- **NF-001**: 全 FR は durable state、canonical owner、stable acceptance ID、task/evidence link を持ち、PM の会話履歴だけに依存しない。
- **NF-002**: restart、provider failover、stale snapshot、concurrent scope change、dependency cycle、missing metric、quiet hours、security redaction の各 edge case で fail closed または明示的 degraded state へ収束する。
- **NF-003**: PM は semantic judgment と orchestration を担うが、Issue Monitor claim/readiness、#3200 strong gate、#3248 verification、release/security scanner 等の決定論 engine を複製・緩和しない。
- **NF-004**: completion evidence は current spec revision と reviewed implementation SHA に束縛され、agent の prose、Board status、古い test result だけでは達成扱いにしない。

## 依存仕様

- issue-monitor-autonomous-mode（#3200）: 強マージゲートと autonomous mode の所有者。本 SPEC はゲートを不変とし、PM の完了確定（FR-063）も #3200 の決定論 gate の照合を前提とする。
- Owner Bundle / Dependencies（Current Baseline、原典）: Primary Execution Owner は #3431（FR-033〜063 と stable Acceptance Index は #3431 の completion requirement）。dependent-follow-up: #3376 canonical issue.close/reopen/label、#3391 fresh issue cache、#3432 subscriber principal、#3476 long-path daemon、#3477 detached PM workspace authority、#3478 human-wait handoff、#3466 project identity、#3426/#3473/#3340/#3341 execution/interrupt convergence、#2970 usage/quota、#1932 release contract refresh、#2805 Memory、#2963 remote delivery。security/license/SBOM scanner、generic rollback、portfolio は新しい owner SPEC/Issue を登録して dependency evidence を接続する。reference-only: #3200 strong gate/global cap、#3214 Monitor execution model、#3165 dependency-ready scan、#3164 Improvement Inbox、#2359 generic Work、#1921 provider/session model、#2077 daemon architecture、#1974 Board history/delivery、#3248 verification/intent-boundary hook injection、#3245 lane retirement、#3357 queue operations baseline。separately deliverable Issue が後から作られても、#3431 の requirement/acceptance は消さず dependency と evidence link に置換する。
- Component-owner adapters（FR-097）: 設定 schema は #1933、Agent provider / launch は #1921、runtime daemon は #2077、Work / project state は #2359、project / client scope は #3287（project-per-browser-tab）、Monitor policy は #3165、merge gate は #3200、hook / protected transition は #3248（managed-hooks-v2）を owner として維持する。

## 設計

Normative Completion Gates（Current Baseline、原典）:

1. branch を current develop に reconcile する。FR 番号誤用は T-085 で解消済み（2026-08-07 Addendum → FR-064〜069、新規 FR-070）。raw `pane.close` 解禁は FR-066 として正式採用済みであり、除去対象ではない。
2. FR-001〜063 の consolidated traceability が spec/plan/tasks で一致し、superseded task を active evidence に使わない。
3. frontend contract、embedded E2E、provider argv、authority negative、observer/materializer、target reservation、cross-instance、idempotency、stop/failover race matrix が GREEN。
4. goal/roadmap/dependency/capacity/routing/risk/delivery/quality/release/incident/security/knowledge/metrics/notification/audit/recurring/completion-controller の stable Acceptance matrix が current spec revision と reviewed SHA に対して GREEN。
5. T-062 intake E2E、T-078 PM 実効性、T-084 combined lifecycle、full cargo/frontend/clippy/fmt/doc/coverage gate を fresh HEAD で完了する。
6. user verification が confirmed または UI 影響なしの n/a になるまで PR create/update/ready を行わない。

初期成功基準（原典）: `cargo test -p gwt --all-features` が新規テスト（シングルトン強制、launch_now の priority 先頭化 + 即時スキャン、PM 特権境界の適用/除外、NeedsHuman ルーティング）を含めて GREEN。`cargo clippy --all-targets --all-features -- -D warnings` が通過。受け入れシナリオ 2 の経路（launch_now → claim → 単一実装エージェント起動）が統合テストで検証され、同一 Issue の多重起動 0 件をアサートする。opt-in の live smoke（実 GitHub）で、会話要望 → Issue 登録 → priority 反映 → launch_now → 実装エージェント起動の無人経路が 1 回以上 PASS する。PM 二重起動要求が拒否され resume に誘導されることをテストでアサートする。

RPT-F finite interface（2026-11-02、原典要約）: Goal は、既存 project report journal において gwt native posting が compact summaries、complete expandable details、durable material-change decisions、request replay を強制すること。Non-goals は new store/router/scheduler/LLM summarization、Reports redesign、reduced supervision、new authority、other slices、historical FAIL settlement。Decision は既存 locked JSONL journal の拡張であり、`pm.report.post` に autonomous/non-Q&A reporting 用の exclusive `submission` object（schema_version=1、request_id、events、optional digest）を追加する。各 event は episode_id、event_id、expected_revision、kind（progress/decision/blocker）、state、summary、details、refs を持つ。Material state は typed（status、severity、impact、optional milestone_id、optional action）で、summary は各 string が 1 論理行・240 Unicode characters 以下、gwt が最大 6 論理行を deterministic に render する。Details は event あたり 64KiB 以下で完全なまま保持し truncation はしない。Routine changed events は 1 digest card を形成し、urgent events（fatal/blackout/needs_human/stale_unknown、decisions、新しい human required actions）は即時に個別 card になる。永続化は既存 pm-reports.jsonl への 1 v2 envelope line で、validated submission、deterministic decision receipt、complete projected reports を原子的に bind する。pre-feature binaries は fail closed する forward-only format boundary であり、rollback には feature-capable binary が必要。Q&A と peer sources は従来どおり分離される。実装・検証順序の詳細は原典コメントを正本とする。

## 変更履歴

- v56 r1（2027-01-02、#8121）：意味変更。AS-PM-RESTART-FAST-EXIT の、会話が残っていない時の起動に、Codex を足した。前は、Codex では無い会話を、間を空けながら開き直し続けていた。前の PM の動かした物が残っているかもしれない時と、全体の PM の場所を別の gwt が持っている時に、間を空けて確かめ直すことも足した。前は、プロジェクトの PM は手で起動し直すまでいないままで、全体の PM は 1 分ごとに始め直し続けていた。
- v55 r1（2027-01-03、#9895）：意味変更。PM が見つけた欠陥や改善案は、作業が付くまで記録を終えられない（FR-231、AC-155）。
- v54 r1（2027-01-02、#9895）：意味変更。周回の読み取りを `pm.round` の 1 回にまとめ、前の周回と違う所だけを返すことにした（FR-230、AC-154）。PM の周回は購読をしない（FR-025 を改訂、FR-109 と FR-157 を廃止）。
- v53 r1（2027-01-02、#9895、オーナー決定）：意味変更。仕様と計画は、専用の担当が、テーマの中のタスクとして書くことにした（FR-229、AC-153）。PM に配るスキルを減らし、ツールが足すスキルを PM の起動だけ外す（FR-228、AC-152）。定期の起こしは、どのツールでも gwt が行う（FR-108(a) に置き換えを明記）。
- v52 r1（2027-01-02、#9895）：意味変更。ターンの終わりに次の周回を始めるのをやめ（FR-226、AC-150）、利用者の言葉についての記録を 1 回の命令にまとめた（FR-227、AC-151）。FR-110 の park 計数と FR-154 の Stop での注入は無くなった。
- v51 r1（2027-01-02、#9895）：意味変更。FR-225 の待ちの上限を、project の checkout で動く古い PM の再開にも広げ、直っていない失敗は、やり直すつもりでも知らせると明らかにした。
- v50 r1（2027-01-02、#9895）：意味変更。見回りの途中に届いた利用者の言葉へ先に答える事と、待たせている時に gwt が PM に伝える事を足した（FR-225、AC-149）。
- v49 r1（2027-01-02、#9844）：意味変更。FR-030 と AC-016 に、failover が元の担当のプロセスを終わらせて枠を空けることを足した。前は、成功と返っても、PM が窓を閉じるまで枠が埋まったままだった。
- v48 r1（2027-01-02、#9895）：意味変更。止まったままの担当を gwt が覚え、PM に 3 回まで言い直す FR-224、AC-148 を足した。
- v47 r1（2027-01-02、#9895）：意味変更。PM への案内を、いつも持つ短い核と、必要な時だけ読む手順に分けた（FR-223、AC-147）。利用者に聞く事に、費用、安全を弱める事、非公開の物を公開する事を足した。
- v46 r1（2026-12-31、#8121）：意味変更。AS-PM-RESTART-FAST-EXIT に、会話がツールの側に残っていない時の起動と、連続クラッシュの数の引き継ぎを足した。前は、無い会話を約 1 秒ごとに開き直し続けていた。
- v45 r1（2026-12-30、#3431）：意味変更。定期の見回りが届かない理由が、端末の送っていない文である時に、PM の見出しで分かるようにした（FR-222、AC-146）。
- v44 r1（2026-12-29、オーナー決定 2026-12-25）：意味変更。PM になれるツールから Hermes Agent、OpenClaw、OpenCode を外した（FR-PM-1224-1〜FR-PM-1224-4、AC-PM-1224-1・AC-PM-1224-2）。
- v43 r1（2026-12-30、オーナー決定）：意味変更。AI に任せる範囲を、しない・先に聞く・聞かずに進めるのルールで決め、本人の承認だけで効くことにした（FR-3431-R9、AC-R9-1〜AC-R9-6）。
- v42 r1（2026-12-27、#7007）：意味変更。人が置いた印は、前のコンピューター名の列に残っている間は消さず、始まったタスクを gwt が戻した時は消す。PM がテーマを止めて外す時も先に聞く（FR-016）。障害の間に、止めたままにした課題を戻すと待つことを明記した（FR-221、動きは同じ）。
- v41 r1（2026-12-27、#3431）：意味変更。障害の間も、始まっていた課題のやり直しと、質問の答えの後の続きは止めないこと、切れた追加の起動の理由に障害を書くことを明記した（FR-221、AC-145）。
- v40 r1（2026-12-27、#7007）：意味変更。人が動かしたタスクを PM が待ち行列から外す時も先に聞き、外れたら印を消す。印は人が動かした時だけ付ける。対象にしない起動を明記した（FR-016）。
- v39 r1（2026-12-27、#7007、オーナー決定）：意味変更。人が画面で並べた順を、PM が勝手に変えず、変えたい時は人に聞くことにした（FR-016、AC-065）。
- v38 r1（2026-12-27、オーナーの発言）：意味変更。担当のターンが途中で終わった理由を、すぐ PM に知らせる範囲を決めた（FR-3431-R7）。Codex の停止の知らせも、画面を持つ側が分かれた後は届いていなかった。
- v37 r1（2026-12-27、#8149）：意味変更。PM が確認なしでできるのは、同時に動かす数を減らすことだけにした（FR-008）。
- v36 r1（2026-12-27、#9163、#9164）：意味変更。預かった伝言を、手伝いの道具と、長くて後ろが切れる始まりの文では渡さないこと（FR-217・AC-141）、確かめられないツールの担当が動いている課題あてを預からないこと（AC-144）を足した。
- v35 r3（2026-12-27）：意味を変えない整理。今の決定で古くなった受け入れ基準 12 件に、置き換えの印を付けた（AC-007、AC-008、AC-054、AC-061、AC-064、AS-PM-WORKTREE-FOLLOW-001、AS-PM-CONTROL-TARGET-001、AS-PM-SETTINGS-SURFACE-001、AS-PM-REPORT-IDENTITY-001、AS-PM-WAIT-REPEAT-001、AC-6235-1、AC-100）。元の文面は変えていない。
- v35 r2（2026-12-27、#7007）：意味変更なし。依頼の記録を見て直す所が「タスク」の画面に移ったことを、FR-164 に書いた。
- v35 r1（2026-12-27、#3431）：意味変更。障害の間は新しい開始を止め、担当と終わりの条件と後の課題を残す FR-221・AC-145 を足し、停止の3問の答えを記録した。AC-032 のうち、まだ無い部分を明記した。
- v34 r1（2026-12-27、#9164）：意味変更。伝言を受け取ったと確かめられないツールの担当への答え方を定めた（FR-220・AC-144）。
- v33 r1（2026-12-26、#9157）：意味変更。待っている Issue の理由と待ち時間を、計画の見通しに出すことを定めた（FR-219・AC-143）。
- v32 r1（2026-12-26、#9155）：意味変更。計画の目標、節目、つなぎの行にテーマの番号を付けられるようにし、進みと「遅れ」の出し方を定めた（FR-218・AC-142）。


- v31 r1（2026-12-26、#9163）：意味変更。動いていない担当あての伝言を預かり、次の担当に1回だけ渡す形を定めた（FR-217・AC-141）。送り手の確かめ方と、渡す時を選ぶ決まりを含む。
- v29 r1（2026-12-26、#9153）：意味変更。FR-045 の、担当が確かめるまで変更を止める部分を、止めずに「渡した」と「読んだ」を分けて出す今の形に置き換えた。
- v28 r1（2026-12-26、#9161）：意味変更。課題ごとの時刻の残し方と、中央値と件数を返す `scheduler.timing` を FR-058 と AC-140 に足した。
- v24 r2（2026-12-26、#5349）：意味変更なし。FR-3431-R3 に、プロジェクトの「PM」のタブにも出すことを足した。
- v27 r1（2026-12-26、#8149）：意味変更。確かめる場面、完了の証明書、テーマとの関係、今のホームの形に、今の状態と後継を明記した。文面は変えていない。
- v27 r1（2026-12-26、#3431、#8152）：意味変更。予定の日に PM を起こすことを FR-061 と AC-139 に、止まっていると見なす時間を FR-206 の決定に足した。AC-6722-3 に、全体の PM がオンの時は FR-026 に従うことを明記した。前は、2 つの仕様が食い違っていた。
- v30 r1（2026-12-26、#9172、#9176）：意味変更。FR-212 に、判断待ちの列からの知らせと、利用者の答えの扱いを足した。FR-114、FR-128、FR-130、FR-131、AS-PM-STORE-002 に、置き換えと後継を書いた。前の文面は消していない。
- v24 r1（2026-12-26、#3431）：意味変更。人が画面で止めた物を PM が ON に戻せないようにする FR-216 と AC-138 を足し、停止の3問の答えを記録した。FR-008 に補足を付けた。前は、FR-175 で「開始・停止は人の操作のみ」と決めていたのに、PM が止めた物を戻せた。
- v23 r3（2026-12-26、#7007）：意味変更なし。FR-168 に、設定の画面からの指示の追加と取り下げ（specs/core/settings-and-profiles.md FR-040）への参照を足した。
- v23 r2（2026-12-25、#7007）：意味変更なし。PM の状態と操作の置き場を、エージェントの台帳から設定の「PM」のタブ（specs/core/settings-and-profiles.md FR-037）に書き直した。
- v23 r1（2026-12-25、#3431）：意味変更。PM の伝言の記録に読めない行がある時の扱いを FR-211 に足し、AC-137 を加えた。前は、古い形の1行で伝言の操作の全部が止まった。
- v22 r1（2026-12-25、#8526）：意味変更。FR-200、FR-PM-1210-3、FR-PM-1210-4 の、担当を選ぶ部分に置き換えの印を付けた。PM への案内からも、担当の選び方を外した。
- v21 r1（2026-12-25、#9150・#9174）：意味変更。PM が製品のコードを書き換えようとしたら断る FR-214・AC-135 と、PM の質問を判断カードで出す FR-215・AC-136 を足し、2 つの停止の 3 問の答えを記録した。FR-ASK-CHOICE と AC-3431-ASK-2 に置き換えを明記した。元の文面は変えていない。
- v20 r1（2026-12-25、#9152、#9154、#9171、#9172）：意味変更。計画の記録の削除と変更の控えの置き場（FR-210、AC-131）、PM の伝言の返事・期限・一覧・取り消し（FR-211、AC-132）、発言の自動の受付（FR-212、AC-133）、PM への案内のうち gwt だけの決まりの分け（FR-213、AC-134）を足した。FR-159 と FR-092 の決まりを満たすための追加で、既存の文面は変えていない。
- v19 r1（2026-12-25、#8526）：意味変更。FR-037 に、日本語の質問の種類分けと、回答で消える失敗の表示の範囲を足した。
- v18 r1（2026-12-25、#8152、#9052）：意味変更。PM の窓と浮きボタン（FR-018〜FR-022）、PM 専用の実行環境リスト（FR-181・FR-182・AC-066）、PM のモデルを人が選ぶ部分（FR-026・FR-PM-1210-7）が、オーナー決定（2026-12-24、2026-12-25）で置き換わったことを明記した。元の文面は変えていない。
- v17 r2（2026-12-25、#8526）：意味を変えない明確化。FR-PM-1210-3 の「人は選ばない」は、人に選ばせないことではなく、選ぶ必要が無いことだと書いた。
- v17 r1（2026-12-25、#8526）：意味変更。FR-PM-1210-3 を、PM が Issue ごとに種類、熟練度、推論、順番を決める形に置き換え、材料を担当ごとの着地率から種類・熟練度・モデルごとの実績に替え、低い熟練度から始めて差し戻しで上げる選び方を入れた（2026-12-24、2026-12-25 オーナー裁定）。
- v16 r1（2026-12-25、#8602）：意味変更。書き込みの途中で止まった最後の行の扱いを FR-209 と AC-129 に足した。前は、その1行で報告といまの状況の全部が読めなくなり、直す操作も無かった。
- v15 r1（2026-12-24、#8526）：意味変更。割当と順序を PM が決めて登録する形（2026-12-10 オーナー裁定）に合わせ、FR-200・FR-201 を置き換えた。自律駆動の間も PM が積む・外す・割り当てることができ、占有を奪う積み方だけを拒否する。
- 2026-12-04: Issue #3431 から転記（version 1, revision 1）。Issue #3494 は再集約の裁定により本ファイルへ束ねた。
- v1 r2（2026-12-05）：#7007 設計項目の変換バッチ B11 として、項目62・68・124 を統合し、FR-172〜FR-178・AC-061〜AC-063 を追記した。項目68は項目169による一部置き換え後の形で取り込み、項目69の申し送り（PM の出力画面の戻り先）を消化した。対応表は specs/MIGRATION.md を参照。
- v1 r3（2026-12-05）：#7007 設計項目の変換バッチ B18 として、項目123・176・194 を統合し、FR-179〜FR-182・AC-064〜AC-066 を追記した。項目123と「指定なし＝全体」との関係（意味変更表 D3）の確定はバッチ B30 が持つ。対応表は specs/MIGRATION.md を参照。
- v2 r1（2026-12-05）：意味変更（変換計画の別表 D3）。#7007 設計項目の変換バッチ B30 として、項目123と「指定なし＝全体」の関係を確定した。FR-179 を、範囲タグの確定手順（明示指定→自動判定→全体フォールバック。判定できない場合も送信を止めない）として書き換え、項目123本文の「聞き返す」フォールバックを範囲確定の手続きとしては全体フォールバックに置き換えた。AC-064 も確定形に合わせた。根拠はオーナー決定（2026-12-04 17:45、DECISIONS.md「スコープ指定なし＝全体」：指定なしの発言は全体として扱い、送信をブロックしない）と、範囲タグは送信時に固定するという共通 PM の設計（再構築計画 §5.5）。範囲の解釈の正本は specs/pm/common-pm-per-terminal.md（同バッチで v2 へ版上げ）。対応表は specs/MIGRATION.md を参照。
- v3 r1（2026-12-08、#8149）：機能要件 25 行・受け入れ基準 0 行（計 25 行）の文面を、原典（Issue #3431 の spec コメント）の同じ ID の定義の全文に差し替えた。v2 の当該行は、ID は原典と同じだが文面が原典の切り詰め・要約になっていた（条件・識別子・後続の文の欠落）。ID・行末の注記・ほかの節は変更なし。
- v3 r2（2026-12-08、#8149）：原典（Issue #3431 の spec コメント）に ID つきの定義行があるのに仕様に ID も文面も無かった 機能要件 7 行・受け入れ基準 346 行（計 353 行：AS-PM- 系 135、AC-4346- 系 3、AS-3431-P 系 2、AC-3431- 系 161、AC-R7- 系 3、AC-X 系 5、AC-3852- 系 2、AC-6235- 系 4、AC-UTASK- 系 21、AC-6691- 系 3、AC-6722- 系 4、AC-6890- 系 3、FR-ASK- 系 1、FR-CHAT- 系 5、FR-PM- 系 1）を、原典の ID のまま・原典の文面のまま追記した。同じ系列の並びがあるものはその並びへ、無いものは各節の末尾に原典の節名を小見出しにして置いた。既存の行と ID は変更なし。原典で同じ ID が別の内容で 2 度定義されている AC-3431-RD1〜AC-3431-RD4 は改番せず原典の節名を併記して区別し、AS-PM-CONFIG-001 は当初の文と「（改訂）」の文の両方を、AS-PM-WORKTREE-TURN-001 は定義と clarification の両方を収録した。AC-3431-CHAT-1 には原典の supersede の注記を添えた。見出し型の AS-3431-P1／AS-3431-P2 は Given／When／Then を 1 行につないだ。原典のチェック欄は持ち越していない（追記分のうち原典で未チェックのものは AC-UTASK-001〜AC-UTASK-017、AC-3431-ASK-2、AC-3431-ASK-3、AC-3431-CHAT-3〜AC-3431-CHAT-6）。転記注記の「各節の要約内に保持した」を、収録の事実に合わせて直した。
- v4 r1（2026-12-09、#8149）：原典（Issue #3431 の spec コメント 7172891848、「T235 配送観測のpure分類」）で AC-3431-DCLASS3 の直後に続く行のうち、仕様のどこにも無かった対象外の 1 文（「新しいremote取得・schema/store・GUIは対象外。」）を、AC-3431-DCLASS3 の行の末尾へ原文のまま戻した。同じ行の残り（T235〜T238 と親 SPEC の未完了の状態、User Verification Result、Agent Visual Check）は状態と配送の記録であり転記していない。ID・既存の文面・ほかの行は変えていない。
- v5 r1（2026-12-09、#8149）：原典に同じ ID の無い行と、要件 10 件（FR-006／029／046／047／064／115／125／126／127／130）に原典が後から足した補足を、原典（Issue #3431 の spec コメント 9 件、7172888327〜7172892268）と照合した。補足は 10 件すべてで欠落または要約があり、原典の文面で補った（差し替え 5 件：FR-006・FR-064・FR-125・FR-126・FR-127 の括弧書き。追記 5 件：FR-029・FR-046・FR-047・FR-115・FR-130）。原典に同じ ID の無い行では FR-3431-R7 の「根拠」の言い換えを原典の「観測」「根拠」の 2 箇条に差し替えた（1 件）。原典の ID なしの規範的な箇条で仕様に無かった 112 件を、原典の文面のまま追加した（機能要件 FR-183〜FR-202 の 20 件：Issue #3550／#3538 の是正 4 箇条、Issue #3812・#5286・#5306・#3897・#6235・#7508 の節の本文。受け入れ基準 AC-067〜AC-119 の 53 件：2026-08-06 の追加受け入れシナリオ、Issue #3550／#3538 の Corrective acceptance scenarios、各 Addendum の成功基準、Issue #6235 の User scenario。「対象外」へ見出しが Out of scope の節の 14 項目、「振る舞い」へユーザーストーリー 9 件とエッジケース 16 件）。原典に同じ ID の無いほかの行（AC-001〜AC-060 の集約の行を含む）は変更していない。既存の ID の付け替えはない。原典で要件の群の後ろに空行をはさんで付く「Acceptance:」「Out of scope:」「Non-goals:」の段落は、付け先が未決のため追加していない。
- v6 r1（2026-12-10、#8149）：設計正本 #7007 で廃止・不採用と決まった機能に関わる要件 1 行に「廃止済み」と明記した（行の全体ではなく、当該の機能に関わる部分が対象）（オーナー裁定 2026-12-10「削除も履歴への分離もせず、廃止済みと明記して仕様に残す」）。対象：FR-090。文面は変えていない。
- v7 r1（2026-12-10、#8149）：意味変更。PM の報告の原則（FR-203〜FR-207、AC-120〜AC-123）を追加した。specs/core/scheduler.md のドラフトにあった 5 条（同仕様 FR-026〜FR-030、AC-018〜AC-021）を、置き場の決定（2026-12-10 オーナー承認）で移したもので、文面は移す前と同じ。根拠は 2026-12-10 00:43・00:48 のオーナー明言と、2026-12-10 のオーナー裁定の要点 (8)。既存の報告の規則（Issue #5306、FR-150・FR-151、AC-047、RPT）との関係は節の末尾に所在だけを挙げ、既存の行は変えていない。「止まっている」と見なすまでの時間は未決。
- v8 r1（2026-12-10、#8149）：段落単位の欠け 20 件を原典（Issue の spec コメント）から補った（オーナー裁定 2026-12-10「原典から補って着地させる。補った箇所が分かる形で」）。対象外に 15 行（「Out of scope:」「Non-goals:」の段落）、受け入れ基準に AC-124〜AC-128 の 5 行（「Acceptance:」の段落。元は ID なし、補完時に付番）。文面は原典のまま、補った行は行末に「補完 2026-12-10」と出所を付けた。既存の行は変更なし。
- v9 r1（2026-12-10、#8149）：2026-12-10 のオーナー裁定・明言を反映し、FR-PM-1210-1〜FR-PM-1210-8 と AC-PM-1210-1・AC-PM-1210-2 を追加した（割当は PM が決める、コスト判断の材料、失敗後の扱い、応答できないときは待つ、復元時は PM を先に起動、PM は専用に固定、完了の認定）。FR-026 に「置き換え」を明記した。 既存の文面は変えていない。
- v10 r1（2026-12-14、#8576） FR-132・AS-PM-LOOP-INTERVAL-001 で、PM の実行間隔を端末共通の `pm-settings.json` に保存し、不正な値を拒否したときは同ファイルの内容を変えないことを明記した。
- v11 r1（2026-12-24、#5767）：意味変更。FR-079 のうち、タスクの worktree の自動整理を specs/workspace/worktree-cleanup.md へ移した。根拠：オーナーの発言（2026-12-24）「タスクが完了したらworktreeを削除するとか」。
- v12 r1（2026-12-25、#8149）：意味変更。ホームを 3 つの場所に分けるオーナー決定（2026-12-24）に合わせ、Task を PM の画面の中心に置く FR-164・FR-CHAT-1・FR-CHAT-5、AC-UTASK-011・AC-UTASK-OV1 に一部の置き換えを、FR-160 にテーマとの関係の補足を明記した。文面は変えていない。
- v13 r1（2026-12-24、#8152）：意味変更。PM を 2 段にするオーナー決定（2026-12-24）を反映した。FR-176・FR-177・FR-179・FR-PM-1210-7 に置き換えを、用語・FR-026・FR-108・FR-3431-R8 に補足を明記した。あわせて、決定済みで仕様に無かった計画の記録の正本（FR-208）と、読めない報告の行の扱い（FR-209）を追加した。元の文面は変えていない。
- v14 r1（2026-12-24、#8152）：意味変更。PM になれるツールに Hermes Agent、OpenClaw、OpenCode を加えた（FR-PM-1224-1〜FR-PM-1224-4、AC-PM-1224-1・AC-PM-1224-2）。根拠：オーナーの発言（2026-12-24）「HermesもClaudeなどと同じ使い方にする」「PMにもなれる」。対象外の行は、後継を示して残した。v12 は全体の PM の変更（PR #9068）が使う。
- v15 r1（2026-12-25、#8121）：意味変更。AS-PM-RESTART-FAST-EXIT を追加した。会話を記録する前に終わる PM の自動の起動し直しも、連続クラッシュと同じ間隔を空ける。
- v16 r1（2026-12-25、#3431）：意味変更。FR-161 に、取り消した子が親の完了を止めないことを足した。
