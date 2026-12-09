---
id: backend-reliability
title: "Backend Reliability — actor 監督構造・資源ライフサイクル・制御プレーン一貫性・可観測性"
area: core
version: 2
revision: 1
status: current
depends_on: []
issues:
  - 3760
supersedes_issues:
  - 3760
---

## 目的と対象範囲

### 背景 / 出自（一次資料）

2026-08-25〜26 に GUI フリーズで 5 回以上の強制アプリ再起動が発生し、全 agent セッションの孤児化・needs_human の単調増加（30→57）・バックログ全停止に波及した。個別修正は着地済み/進行中だが、根にある設計負債は横断的で、以下を一次資料とする:

- #3755 / #3758: pane mutex blocking wait の実測（read 816ms / close 844ms）、Host bridge が 6 時間無言で不達、メモリ 8〜10GB 肥大、`__wait4` 停滞 reaper
- #3757: requeue 成功後の attempts exhausted 再導出ループ（phantom slot が起動を全停止させた）
- #3759: ledger ownership 確立後の generation pointer 欠落（不変条件違反、self-heal 無し）
- #3625: 再起動復元の全滅（SuccessorCreated の Prepared 誤包装）
- #3602: needs_human へのクローズ済み Issue 残留
- PM 実測: 連続 pane.close 8 窓目で `pane_backend_unresponsive`、GUI CPU 163% / load average 155

### スコープ裁定（ユーザー承認済みの推奨案）

- **個別修正（上記 Issue 群）はこの SPEC の配下に入れない。** 着地後に残る構造改善のみを扱う。
- **計測基盤は SPEC #3700 に委譲。** 本 SPEC は計測値を「使う」側（watchdog 閾値・資源予算）に限定し、計測の実装は持たない。
- kill 方式の現行正本は「即時 SIGKILL + background reap」（#3758 裁定）。staged escalation は graceful shutdown 要件が実証された場合のみ本 SPEC 内で再検討する。

## 対象外

対象外として明記された事項はない。本仕様の Issue #4959 ブロックに置かれた Out of Scope は次のとおり:

- Monitor全面再設計、generation fence の緩和、production Hostでの障害注入、UI/CSS変更。

## 用語

（元の Issue 本文に用語の定義にあたる記述はない）

## 振る舞い

### ユーザーストーリー

- US-1: operator と PM は、live / idle / error の pane を閉じても GUI や共有 pane bridge を停止させず、次の操作を継続できる。
- US-2: 実装者は、close の成功・失敗・再試行と後続の read/list/send/stop を実 WebSocket 経路で自動検証し、lock-order 回帰を CI で検出できる。

### 受け入れシナリオ

- AS-1: pane backend actor が人工的に閉塞された状態で `pane.read` / `pane.close` を発行すると、有限時間内に構造化エラーが返り、watchdog が閉塞を検知してログに記録し、actor が自動再起動されて次の操作は成功する。GUI は一切フリーズしない。
- AS-2: Host bridge が不達になった場合、60 秒以内に health surface（gwtd operation と GUI の両方）へ障害が表出し、依存操作は「bridge 不達」を名指しする構造化エラーを即時返す（無言 timeout 禁止)。
- AS-3: SIGHUP 耐性の child を持つ pane を 50 回連続で開閉しても、PTY fd・スレッド・メモリが単調増加せず、予算超過時は強制回収が走り health surface に記録される。
- AS-4: アプリ強制 kill → 再起動後、実プロセスが存在しない launch 記録（claim / window / generation / delivery）は最初のスキャンで一括 reconcile され、`requeue` は常に 1 回で効く。stale 断片から failure が再導出されない。
- AS-5: operator（PM / GUI）は任意の launch 保持状態を強制解放できる operation を持ち、fail-closed な袋小路（launch_live + 不可視識別子）が構造的に発生しない。
- AS-6: SIGHUP 耐性 child を持つ実 pane を同一 window で 2 つ連続して閉じても、各 close ACK は 400ms 未満で返り、GUI event loop は応答を維持し、stale teardown が successor pane や新しい Work 状態を破壊しない。
- AS-7: peer pane の close 成功、同一 pane の再 close 失敗、その直後の `pane.list` / `pane.read` を実 WebSocket 経路で連続実行すると、各 close は 400ms 未満、読み取りは 1 秒未満で応答し、失敗が共有 bridge の後続 operation を阻害しない。

### Edge Cases

- peer pane が既に閉じられている場合は有限時間で失敗を返し、後続の list/read/send/stop を継続できる。
- 同一 window ID の successor が存在する場合、predecessor の close/finalizer は lifecycle generation が一致しなければ successor を変更しない。
- exact handoff の作成失敗、token revoke、finalizer queue unavailable の各経路でも registry lock を保持したまま待機せず、bridge を再利用可能に保つ。

### Issue #4959: Completed generation requeue / fresh launch lifecycle

- US-3: operator は完了済み generation の Issue を requeue すると、fresh candidate が前世代の完了と混同されず一回で起動し、失敗しても次回 scan に stale launch を持ち越さない。
- AS-8: Completed / host_dead の predecessor から fresh successor を Prepared にし、PTY 起動後の SessionStart 認証待ちを terminal convergence の grace より長く継続しても candidate pane は閉じられない。元の認証 Ready 一回で Active に移り、predecessor の履歴を保持する。
- AS-9: fresh launch の失敗または Prepared pane の close は、同じ失敗・close finalizer 内で exact Prepared successor と candidate Session を解放する。置換された Session / Activated successor は破壊しない。
- AS-10: 隔離した同一 runtime で失敗 launch を五回繰り返し、RSS と保持資源の実測または非増加の根因を記録する。

## 機能要件

- FR-001: gwt GUI 内の全 backend actor（pane websocket backend / Host bridge / Monitor scan driver / PTY runtime）は監督下に置かれ、応答期限超過の検知・診断ログ・自動再起動（または明示エラー化）を備えること
- FR-002: actor 間の要求は全て deadline 付きとし、blocking wait（mutex / join / read の無期限待ち）を GUI event loop および actor dispatch loop から排除すること
- FR-003: PTY fd・detach スレッド・child プロセスは registry で追跡され、上限予算と強制回収（即時 SIGKILL + reap）を持つこと。回収結果は health surface に記録すること
- FR-004: Host bridge の不達は 60 秒以内に検知・表出し、依存 operation は構造化エラーを即時返すこと（fail-silent 禁止）
- FR-005: Issue Monitor の launch 保持状態（claim / delivery / window / generation）は実プロセス生存を正とする単一の真実源に統合され、再起動後の最初のスキャンで dead 記録が一括 reconcile されること
- FR-006: operator 向けに、保持状態の強制解放 operation（監査ログ付き）を提供すること。既存の stop / requeue / failover が拒否する袋小路を残さないこと
- FR-007: health surface（actor 状態・資源水位・bridge 到達性）を gwtd JSON operation と GUI の両方から参照できること（数値の収集は SPEC #3700 の基盤を利用)
- FR-008: 上記の障害注入テスト（actor 閉塞・bridge 切断・kill 耐性 child・中途 ledger）を CI で実行可能な形で備えること
- FR-009: pane.close は in-memory detach と応答確定のみを同期境界とし、PTY kill/reap・durable cleanup・workspace projection 更新を GUI event loop および bridge ACK 経路の外で実行すること
- FR-010: close authority は session identity と lifecycle generation を exact に検証し、同一 ID の successor、newer Resume、後続 PM restart を stale finalizer から保護すること
- FR-011: background cleanup は失敗・panic・queue unavailable を含む全経路で有限時間に収束し、accepted self-close bearer を rollback で再有効化しないこと
- FR-012: pane close に付随する watcher、periodic monitor、frontend ActiveWork projection 更新は bounded patch と off-loop I/O を用い、履歴と authoritative membership を両立すること
- FR-013: capability grant の検証は受付の線形化に限定し、state transition が capability registry を変更する前に read lock を解放すること。close の成功・失敗・再試行はいずれも共有 pane bridge の後続 operation を阻害してはならない

### Issue #4959 の機能要件

- FR-014: Prepared readiness 待ちの pane を Completed predecessor の終端として自動 close しない。generation fence を弱めず fresh coordinator の pending identity を尊重する。
- FR-015: Prepared successor/candidate の回収は exact owner/session authority の既存操作を再利用し、close ACK の同期境界に durable I/O を追加しない。

### Issue #6182 — Linux dead-process observation

FR-003/FR-009 の終了証明では、kill/reapとprocfs観測が競合して state X・session -1 となった消滅済みプロセスを別セッションの生存プロセスと誤判定しない。Zと生存identity検証・観測エラーの拒否は維持する。固定stat入力と元の連続pane close検証で確認する。

## 受け入れ基準

### 成功基準

- 連続 pane 操作・高負荷・強制再起動のいずれでも GUI フリーズと「アプリ再起動でしか直らない状態」が発生しない
- close の成功・失敗・再 close のいずれでも 400ms 未満で結果が返り、直後の pane.list / pane.read が 1 秒未満で応答する
- 障害（閉塞・不達・資源超過）は必ず 60 秒以内に health surface へ表出し、無言の劣化が存在しない
- PM の運用から「反復 requeue」「max_active による迂回」「状態ファイル手編集」が不要になる
- 8 時間の autonomous 連続運転で needs_human への誤流入（自力回復可能な失敗由来）がゼロ

### Issue #4959 の受け入れ基準

- AC-4959-1: AS-8 の RED→GREEN と一回の authenticated activation を確認する。
- AC-4959-2: AS-9 の exact cleanup と replacement/Activated 保護を確認する。
- AC-4959-3: 五回の failed launch のRSS/保持資源を記録する。
- AC-4959-4: spec/plan/tasks と配送・検証証跡を同期する。

### Phase 8 delivery settlement (2026-10-07)

Phase 8 delivery settlement (2026-10-07): PR #5136 merged into develop at 2026-10-07T11:23:32Z, merge commit 0ab91f783befd3516cfc29f7c195d0a73e84e8c2. Verified source HEAD d0b762b18 is contained by origin/develop. Existing 7b16260e3 root fix was preserved; this relaunch added only the upstream asynchronous completion helper in its regression. Fresh derived pre-pr canonical vrr-e9c51a0bdb424205b9b2bb0df2ba4525 passed all6 commands, 35 fresh_execution_ cases, measured headed Chromium dark1/light1, console/pageerror0. User Verification Result: n/a (autonomous). Agent Visual Check: pass.

CI-backed delegated checks are now delivered evidence: all24 checks / live11 required checks passed, including full Rust workspace, Windows Rust and core5-run stability, frontend/WebView E2E, flake detection, strict workspace lint/rustdoc/Markdown, and coverage core/gwt92.37% (271179/293568), domains92.51% (55989/60520), unchanged90/80% floors met. These are CI results, not local coverage claims. No reviews or unresolved threads.

Current five-cleanup Host RSS bytes: dark [78114816,78798848,78102528,78807040,79060992], light [78536704,78897152,78688256,79810560,79974400]; both decrease at round3. Each isolated GUI Host retains no candidate Session/receipt/provider after any failed launch and preserves predecessor binding. GUI uses five independent seeded owners; permanent Rust regression covers same-owner independent requests and baseline pane/PTY release. Do not infer a universal flat RSS or same-generation manual retry fix. Evidence bundle target/canonical-4959-vrr-e9c51a0bdb424205b9b2bb0df2ba4525 includes trusted record/plan, 35 executed cases, 12 trace attachments and delivery/required-CI/coverage evidence. Prior failed/deferred records remain historical and unmodified. T-804 and AC-4959-1..4 are complete for #4959; no product acceptance remains.

## 非機能要件

なし

## 依存仕様

### Issue #4959 の Related Artifacts

- Issue #4959、#4821（修正までhold）、SPEC #2359 execution generation、SPEC #3165 Issue Monitor。

### その他

- 計測基盤は SPEC #3700 に委譲（本 SPEC は計測値を「使う」側に限定）。
- 一次資料: #3755 / #3758、#3757、#3759、#3625、#3602。

## 変更履歴

- v1 r1（2026-12-03）：Issue #3760 から移行（初版）
- v2 r1（2026-12-08、#8149）：原典（Issue #3760 の本文）と箇条単位で照合し、受け入れ基準の節「Phase 8 delivery settlement (2026-10-07)」で 2 箇所とも途中の 8 文字が欠けていた検証記録の識別子を、原典の `vrr-e9c51a0bdb424205b9b2bb0df2ba4525` へ戻した。ID つきの行の差し替え 0 件、追加 0 件。
