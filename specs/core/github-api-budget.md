---
id: github-api-budget
title: GitHub API 予算の徹底改善 — ポイントコスト会計・hot path の REST 化・差分取得・単一ゲート収束
area: core
version: 12
revision: 1
status: current
depends_on: []
issues:
  - 4093
supersedes_issues:
  - 4093
---

# GitHub API 予算の徹底改善 — ポイントコスト会計・hot path の REST 化・差分取得・単一ゲート収束

> 転記注記: 原典は Issue #4093 のコメント格納型 SPEC（spec=コメント ID 6206262278、2026-10-16。plan=コメント ID 5565047929、tasks=コメント ID 6283091442）。基底の FR-001〜FR-008 と AC-1〜AC-12 に、原典内の子 Issue 節（#4308・#5603・#5730・#5737・#5738・#6746・#6877・#6954）の FR・受け入れ参照を含む統合状態を転記する。Issue 番号付き FR（FR-4308-1〜3、FR-5603-1〜4、FR-6877-2〜8）と AC-4308-1〜3 は原典 ID を保持し、原典 AC-1〜AC-12 を AC-001〜AC-012 へ対応づけた（原典のチェック欄は持ち越さない）。#5730・#5737・#5738・#6746・#6954 の各節は FR 番号を持たない散文要件のため、振る舞いと設計へ出典付きで要約し、受け入れは各 owner Issue が保持する。原典の成功基準は設計節へ要約転記した。原典に独立した非機能要件の節はないため「なし」と明記する。状態注記: Issue は open。子 Issue 節のうち #4308・#5603・#5738 は配信済み、#6954 は実装配信済みだが運用受け入れ（AC-1／AC-2）が未完、#6877 は各 FR が順次配信され owner の運用受け入れは未完。

## 目的と対象範囲

Issue #3891 / #3928 / #3933 / #3963 で「観測と抑制の骨格」は着地したが、消費の根本原因（#3821 = `--limit 999` の毎 scan 実行）は未着地で、予算ゲートを完全にバイパスする経路が残る。2026-09-06 だけで GraphQL spawn 2,682 回、`remaining=0` の拒否 31 件を error ledger に記録した。本仕様は、GitHub API 消費をポイントコストで会計し、hot path を REST へ移し、差分取得と条件付きリクエストで消費を定数上限化し、全経路を単一の予算ゲートへ収束させる。

## 対象外

- provider（Codex / Claude）側の usage / rate limit（#3914 / #3721 / #2970）
- Issue cache の full refresh 停止そのものの修正（#4087 が単独 fix として先行。本仕様は FR-007 の status 露出で整合を取る）
- 非 gwt リポジトリ向け `gh` 許可（#2896）
- timeout extension, new cache/setting layer, changes to claim/queue policy, relaxing prelaunch confirmation, or changing UI.（補完 2026-12-10：原典 spec コメント 6206262278 141 行、「Issue #5603: Merge reconciliation failure continuation (02:42Z follow-up)」の「Non-goals:」段落。直前の ID は FR-5603-4）
- UI, new configuration, changing scan cadence, timeouts, queue completeness, launch authority, and unrelated SPEC backlog.（補完 2026-12-10：原典 spec コメント 6206262278 150 行、「Issue #5730: Repeated full-refresh reads and caller attribution」の「Non-goals:」段落）
- API request frequency, new settings, UI, reserve allocation, and unrelated SPEC backlog.（補完 2026-12-10：原典 spec コメント 6206262278 158 行、「Issue #5737: GraphQL observations across REST probes」の「Non-goals:」段落）
- deadline lengths, launch/claim/permission policy, UI, Issue #6877's automatic-retry ownership (PR #6928), Issue #6932's notification aggregation, and unrelated SPEC backlog.（補完 2026-12-10：原典 spec コメント 6206262278 190 行、「Issue #6954 — Incremental open-PR readback」の「Non-goals / untouched:」段落）

## 用語

- **GitHub 予算（github budget）**: `crates/gwt-core/src/github_budget.rs`（#3891 / #3928）。`~/.gwt/github-budget/` の `spawns.jsonl`（消費 spawn の台帳）/ `probe.json`（`gh api rate_limit` の最新値）/ `block.json`（refusal window）をマシン内の全プロセス（GUI / gwtd / 全 worktree）で共有する。
- **GraphQL ポイントコスト**: GitHub GraphQL の 5000/h は呼び出し回数ではなくポイント課金。`--limit 999` のような大ページは 1 呼び出しで数百点を消費する。REST core は独立した 5000 req/h で、1 ページ = 1 リクエスト（コスト固定）。
- **choke point**: `crates/gwt-core/src/process_console/spawn.rs` の `ProcessKind::Gh` spawn 前ゲート（`suppressed_spawn_detail` → `record_spawn_from`）と spawn 後の refusal 検知。
- **ThrottlePolicy**: `reserve_fraction 0.2` / `burst_calls_per_minute 60` / `probe_max_age_secs 900`（ハードコード。FR-007 で settings 化する）。
- **merge reconciliation**: Monitor scan の `reconcile_issue_monitor_merges` が毎 scan `gh pr list --state merged --limit 999` を撃つ経路。
- **completion probe**: gwt-spec Issue ごとに `fetch_linked_prs_via_gh` で 1 GraphQL timeline query を撃つ経路（N+1）。
- **条件付きリクエスト**: ETag / `If-None-Match` / 304。GitHub REST の 304 応答は rate limit を消費しない。

## 振る舞い

- US-1: オーナーとして、Monitor scan / PM 周回 / agent の PR 操作が同時に走っても GitHub GraphQL が 1 時間の途中で枯渇せず、Monitor が止まらないでほしい。
- US-2: PM として、`issue.monitor.status` から「今どの経路が何ポイント消費しているか」「backoff 中ならいつ明けるか」を読めてほしい。
- US-3: 実装 agent として、SPEC の読み書き（`issue.spec.*`）が backoff window 中に他プロセスの予算を食い潰さないでほしい。
- US-4308（Issue #4308 節）: PM は、変化しない Draft/CI 未起動 PR の周期読みで不要な per-PR API 消費を避けたい。
- シナリオ 1（AS-1、大ページクエリの検知）: 1 呼び出しで 500 点以上消費する GraphQL クエリを scan が発行したとき、台帳が cost を記録し、reserve をポイント基準で評価する。残ポイントが reserve を下回る前に後続の非本質読みが抑止され、`issue.monitor.status` の `github_budget` に cost 内訳が出る。
- シナリオ 2（AS-2、merged PR の差分取得）: merged PR が 1,500 件あるリポジトリで Monitor scan が 5 分ごとに走るとき、reconciliation が最後に観測した merge 以降だけを取得し、1 scan あたりの GitHub 消費が merged PR 総数に比例せず、上限が定数で固定される。
- シナリオ 3（AS-3、単一ゲート）: `block.json` に GraphQL の refusal window が開いているとき、agent が `issue.spec.section` を呼ぶ（`gwt-github` の reqwest 経路）と、window 中は抑止（または cache 応答）され、その消費と refusal が台帳と window に反映される。
- シナリオ 4（Issue #4308 節。元は ID なし、転記時に付番）: Given Draft30件・空rollup・updatedAt/SHA不変、When TTL後の通常読み、Then bulk list 1回、view 0回。更新時は対象PRのみ再取得する。
- 子 Issue 節の振る舞い要約: #5730（失敗した Issue cache refresh は成功取得済みの一般 REST ページを 15 分 freshness 内で再利用し、成功 freshness は最古の寄与ページ取得時刻とする。予算の source 内訳は issue-cache.refresh / issue-monitor.open-issues / issue-monitor.queued-issues / Monitor PR inventories を区別する）。#5737（GraphQL 応答が示した低い remaining を、同一 reset window 内の REST rate_limit 観測で上書きしない。観測順序で window を再開しない）。#6746（completion readback は既存の per-readback 予算を使い launch reserve を保持する。bulk timeline の timeout では完了済みの timeline を保持し、未確認候補だけを遅延する）。

## 機能要件

- **FR-001**: ポイントコスト会計: gwt が発行する全 GraphQL クエリに `rateLimit { cost remaining resetAt nodeCount }` を含め、`SpawnRecord` に `cost` を追加して台帳を「呼び出し回数」から「消費ポイント」へ切り替える。`ThrottlePolicy` の burst / reserve をポイント基準で再定義する。`gh` CLI 経由で cost を得られない経路は FR-002 / FR-004 で段階的に置換する。（2026-12-25 補足：予算を数える単位は FR-009 による）
- **FR-002**: hot path の REST 化: `pr list --state merged`（→ `GET /repos/{o}/{r}/pulls?state=closed&per_page=100`）、`issue list --state all`（→ `GET /repos/{o}/{r}/issues?state=all&since=`）、open PR inventory を REST core 予算へ移す。`classify_gh_args` に REST 経路の選択肢を実装し、`pr` / `issue` / `search` / `project` を無条件 GraphQL に倒す分類を解く。
- **FR-003**: 差分取得と条件付きリクエスト: ETag / `If-None-Match` を `~/.gwt/github-budget/` 隣に永続化し 304 を無課金として扱う。merged PR は最後に見た merge 以降の差分取得（`since` / cursor 前進）に置き換え、`--limit 999` の全件再取得を廃止する（#3821 の恒久解）。 控えは `~/.gwt/cache/rest-conditional/` に置き、課題の一覧、起動待ちの課題の一覧、閉じた PR の一覧に使う。失敗は控えで隠さない。
- **FR-004**: 全経路を単一ゲートへ収束: `gwt-github` の `HttpIssueClient`（`client/http.rs` の reqwest 直叩き）を `github_budget` に接続する（spawn 前 `suppressed_spawn_detail` 相当 / 成功時 `record_spawn` + cost / 失敗時 `record_block`）。agent pane が撃つ `gh` を hook 経由で少なくとも台帳に計上する（抑止は段階導入）。（2026-12-25 補足：単一ゲートの台帳は、FR-010 により gwtd が 1 つ持つ）
- **FR-005**: N+1 の除去: completion probe を Issue ごとの timeline query から 1 回の bulk query（GraphQL alias 束ね、または merged PR 側 `closingIssuesReferences` の再利用）へ置き換え、候補数に対してクエリ数が線形に増えない契約をテストで固定する。
- **FR-006**: backoff 解除と復帰の保証: `reset_at` 経過後の最初の tick で scan が自動再開する。backoff 中の `launch_now` は黙殺せず「backoff 中・再開予定時刻」を返す。backoff 中は、積まれた課題の始まらない理由（specs/core/scheduler.md FR-072）にも、上限に達したことと再開予定時刻を出す。画面の「今すぐ始める」にも、上限で始まらないことがあると返す。復帰時に `last_error` をクリアする（#3737）。
- **FR-007**: 予算の可観測性と可変性: 拒否の間は、この端末の全部のページに、上限に達したことと再開予定時刻を 1 度だけ送り、終わったら終わったことを送る（`hub_state` の `github_limit`）。知らせのための定期の問い合わせは足さない。settings の値を読めないときは既定の値で動き、読めなかったことを `github.budget` と記録に出す。cost / 呼び出し回数 / `sources_last_minute` の内訳を `issue.monitor.status` と GUI に出す。GUI では、gwt の設定の「What gwt uses」に、この端末が直近の1時間に使ったポイントを REST と GraphQL に分けて出し、多く使った順に5つの使い道と残りの合計を開いて見られる。待っている間は、いつまで待つかも出す。値を届けるのは開いているプロジェクトなので、Home だけの時は出さない。`ThrottlePolicy`（reserve_fraction / burst / probe_max_age）を settings で調整可能にする。Issue cache の full refresh 停滞（`last_full_refresh` / `stale_by_secs`）を status に出す（#4087 AC-1 と整合）。
- **FR-008**: 非本質読みの抑止: `pr.list` / `issue.view` の `refresh:true` にも reserve / backoff を効かせる（明示 override は理由付きで 1 段階のみ、open window 中は不可）。変化ゼロの PM 周回は park する（#3879）。`verify.run` が `GWT_ALLOW_REAL_GH` を child test に継承しない（#3850）。
- **FR-009**: GitHub の予算は、「認証の主体 × API の種類」ごとに数える。認証の主体は、GitHub App の installation と、オーナーの認証とを別に数える。残りの量の正は、GitHub の応答の値とする。gwt の計算と食い違ったら、応答の値に合わせる。（設計者議論の結論の採用、2026-12-13、裁定30）
- **FR-010**: 予算の台帳は、gwtd が 1 つだけ持つ。画面、担当のセッション、フックは、それぞれの台帳を持たず、gwtd の台帳を読み書きする。（同上）
- **FR-011**: GitHub Discussions との同期は、1 つの認証の主体に集約する。（同上）
- **FR-012**: 利用者の GitHub のサインインが切れたこと（GitHub が受け付けない、または無い）と、gwt が要る権限（`repo`、`workflow`）が足りないことを、gwt がどのみち送った呼び出しの応答だけから知り、この端末に 1 つの記録として残す。このための問い合わせや定期の読み取りは足さない。GitHub App のトークンと、環境変数で渡されたトークンでの応答は、利用者のサインインについて何も言わないので数えない。上限に達した拒否も数えない。全部のページに、変わった時に 1 度だけ送る（`hub_state` の `github_sign_in`）。切れた記録は、利用者のサインインでの呼び出しが 1 つ通れば消える。足りない権限の記録は、読む呼び出しが通っても消えず、最初の設定と同じ確かめ（specs/gui/first-run-setup.md FR-015）でそろっていると分かった時に消える。記録に、トークンとアカウントの名前は置かない。
- **FR-013**（自分で作った PR）: gwt の操作で PR を作ったら、開いている PR の一覧の写しを1つ捨て、次の見回りで読み直す。写しは定期の見回りで最大600秒使われるので、捨てないと、PR を出した後のレビューが最大10分始まらない。増える読み取りは、PR を1つ作るたびに1回だけとする。
- **FR-4308-1**: （#4308）snapshot TTL 経過後も updatedAt と head SHA が一致する空 rollup を再利用する。変更と未取得の要求フィールドは再 hydration する。
- **FR-4308-2**: （#4308）実行中 CI のみ checks_refresh_secs（既定600秒）で再取得する。cache_ttl_secs（既定300秒）とは独立して [pr_inventory] settings で調整する。呼び出し側が明示して取り直す時（`pr.list` の `refresh:true`）だけは、失敗と読んだ CI も取り直す。失敗した検査のやり直しは、updatedAt も head SHA も変えないため（2026-12-25 追加）。
- **FR-4308-3**: （#4308）hydration は最大30件/読み、同時最大5件とし、hydrated / skipped_unchanged を応答に含める。
- **FR-5603-1**: （#5603）Resource reserve の判定は reset_at > now を要求する。GraphQL 向けの応答で core の枯渇を延長しない。期限切れの観測は unknown として fresh な無料 probe の対象にする。復旧のために operator cache ファイルを削除しない。
- **FR-5603-2**: （#5603）候補の読み込みは既存の scan deadline と request/page 上限の範囲内に収める。有効な cache／条件付き REST 読みを再利用して未変更のネットワーク取得の繰り返しを避けつつ、完全性と起動前の live 確認は保持する。
- **FR-5603-3**: （#5603）CLI と GUI は同じ budget 理由と判明している解放時刻を出す。Reserve による一時停止は resource reset を報告し、budget payload が消えた・無い場合は GUI の一時停止表示を消す。既存の Monitor pill と Operator design token を再利用する。
- **FR-5603-4**: （#5603、02:42Z follow-up）merge reconciliation は既存の bounded readback 予算内で実行し、既存の launch reserve をそのまま残す。読み取り失敗や deadline 到達時は、その stage の以前の Monitor 状態を保持し、型付きの劣化を既存の continued_with_previous_candidates 診断で出す。scan は同じパスで fresh に独立確認できた候補を評価し続ける。reconciliation の変更は成功完了後にだけ取り込む。未知の active slot を解放したり、未確認の merged/completion 結果を記録したりしない。最終 scan deadline と live prelaunch guard は引き続き強制する。
- **FR-6877-2**: （#6877）成功した current-authority claim renewal は通常保守であり、同じ bounded periodic scan read policy を使う。失われた claim（NotRenewed）、stale receipt、明示制御、その他の mutation settlement は fresh readback を保持する。
- **FR-6877-3**: （#6877）Shared REST page reclamation uses the maximum existing consumer retention of 900 seconds rather than the triggering reader freshness. Per-call 120/600/900-second freshness checks, acquisition timestamps, failed-fetch propagation and known-format/regular-file/key-hash/lock protections remain unchanged. No new cache schema or namespace is required. Acceptance remains owner AC-2 with deterministic mixed-reader and actual-worker regressions plus separately measured fleet thresholds.
- **FR-6877-4**: （#6877）GUI/indexer/knowledge stale-only Issue refreshes reuse successfully acquired general REST pages within the existing 900-second limit, sharing the existing repository cache with Monitor retries. Explicit forced refreshes and the complete queue overlay stay live. Preserve oldest acquisition timestamps, newer targeted snapshots, failure propagation and full-refresh error-ledger reporting. This is the same owner AC-2; fleet gh-count and CPU thresholds require separate deployed measurements.
- **FR-6877-5**: （#6877）A periodic scan awaiting a corrected review head must reuse head.sha from the existing bounded open-pulls REST cache instead of spawning per-PR headRefOid reads. Explicit scans and actual review dispatch keep fresh head evidence; missing or malformed discovery evidence cannot authorize dispatch. Preserve review ladder, slot admission and dispatch authority checks. Acceptance remains owner AC-2; deployed gh and CPU thresholds are separate measured criteria.
- **FR-6877-6**: （#6877）While Reviewing has no reviewed SHA or no independent review verdict, skip the GitHub branch-protection/CI/head/mergeability gate readback whose inputs cannot yet be assembled. Some(false) is a completed rejecting verdict, not pending. Once both local fields exist, retain the current fresh gate reads, CI hold, acceptance/head comparison, permission checks and prepared effects. This preserves the existing autonomous_gate_inputs readiness contract without a new cache, TTL, deadline or state schema. Acceptance remains owner AC-2; deployed gh and CPU thresholds remain separate measured criteria.
- **FR-6877-7**: （#6877）再開可能な linked-PR timeline reader は、各ページを alias 上限まで同じ種別の queued Issue で埋め、深い timeline の継続が 1 回の GraphQL 呼び出しを共有する。継続は first page と同じページを共有しない（失敗した深い履歴が first page を飢えさせないという #6954 の規則を保持）。complete-history の公開、cursor 検証、retry 意味論は変更しない。
- **FR-6877-8**: （#6877、2026-11-13）Restrict optional open-PR association discovery to open Issues that can enter this terminal: stored local queue members, urgent labels or saved present urgent grants, saved merged settlements that may restore retired membership, and all open candidates while terminal auto-refill is enabled. A global gwt-queued label alone grants no local admission and must not trigger timeline/lifecycle reads. Keep a safe superset before urgent/refill reconciliation; retain existing complete-history publication, unknown/prior hold preservation, periodic freshness, explicit scans, live prelaunch confirmation and all authority checks. This addresses owner AC-2 without changing its measured thresholds. AC-4/5 still require matching six-agent and five-minute/sixty-minute runtime evidence.（v7 で一部を置き換え、2026-12-25：読む対象は、この端末の投入待ちの課題と、所属を戻し得る精算の記録がある課題だけとする。urgent の印と自動補充は投入待ちに課題を入れなくなったので、対象から外れた。後継は specs/gui/issue-kanban-queue-surface.md FR-018 と specs/monitor/urgent-self-improvement-fast-lane.md FR-009）

## 受け入れ基準

- **AC-001**: `spawns.jsonl` の各レコードに `cost` が記録され、`issue.monitor.status` の `github_budget` に `points_last_hour` / `cost` 内訳（source 別）が出る。`reserve` 判定がポイント基準で行われることを 500 点クエリの fixture で検証する（検証方法：原典 AC-1）。
- **AC-002**: merged PR reconciliation が `--limit 999` の全件取得ではなく最後に観測した merge 以降の差分取得になり、merged PR 1,500 件の fixture で 1 scan の消費が定数上限（PR 本文に明記）を超えない（検証方法：原典 AC-2）。
- **AC-003**: `gh pr list --state merged` / `gh issue list --state all` / open PR inventory が REST core 経路で取得でき、`classify_gh_args` が REST 経路を返す。GraphQL 予算が 0 でも scan が完走する統合テストが GREEN（検証方法：原典 AC-3）。
- **AC-004**: REST 読み取りが ETag / `If-None-Match` を送り、304 応答が台帳で無課金として扱われる（304 fixture テスト）（検証方法：原典 AC-4）。
- **AC-005**: `gwt-github` の `HttpIssueClient` が `github_budget` の window / 台帳に接続され、open window 中の `issue.spec.section` が抑止（または cache 応答）され、その refusal が `block.json` に反映される（検証方法：原典 AC-5）。
- **AC-006**: agent pane の `gh` 実行が hook 経由で台帳に計上され、`sources_last_minute` に agent 由来の source が現れる（検証方法：原典 AC-6）。
- **AC-007**: completion probe が bulk query になり、候補 N 件に対する GraphQL 呼び出し数が定数（PR 本文に明記）で固定されるテストが GREEN（検証方法：原典 AC-7）。
- **AC-008**: backoff の `reset_at` 経過後の最初の tick で scan が再開し、backoff 中の `launch_now` が再開予定時刻を返し、復帰時に `last_error` がクリアされる（#3737 の再現テスト）（検証方法：原典 AC-8）。
- **AC-009**: `ThrottlePolicy` の 3 値が settings で変更でき、変更が次の spawn から効く（検証方法：原典 AC-9）。
- **AC-010**: `pr.list` / `issue.view` の `refresh:true` が open window 中は抑止され、window 外でも reserve を尊重する（2026-09-06 の 31 件拒否シナリオの回帰テスト）（検証方法：原典 AC-10）。
- **AC-011**: `verify.run` が child `cargo test` に `GWT_ALLOW_REAL_GH` を継承しない（#3850 の再現テスト）（検証方法：原典 AC-11）。
- **AC-012**: 変化ゼロの PM 周回が park し、同一スナップショットで live read を繰り返さない（#3879 の再現テスト）（検証方法：原典 AC-12）。
- **AC-4308-1**: #4308 AC-1〜AC-3 の fixture、設定反映、実行中 CI 間隔が回帰テストで成功する（検証方法：原典 AC-4308-1）。
- **AC-4308-2**: #4308 AC-4〜AC-5 の 5 並列・35 件中 5 変更・件数出力を検証し、perf.summary の計測結果を記録する（検証方法：原典 AC-4308-2）。
- **AC-4308-3**: #4308 AC-6のCargo tests/clippy/fmtを検証。source bdd65eb66のLinux Test (Rust) attempt4 SUCCESS (run34858413721/job104039059584)、ローカル対象回帰・gwt-git351件・config99件・Clippy/fmt成功。PM裁定でcoverageはCI-anchored、ローカル90%は未確認。base取り込み後daf30d63dのLinux失敗は#4227へtriageを引き継ぎ、短い最終matrix vrr-9680124015534304afc8435870c3bfcc PASSによりDraft PR #4335を引き渡し、execution/build complete済み。Ready/merge判断はオーナーに残す。（検証方法：原典 AC-4308-3）。

子 Issue 節（#5603・#5730・#5737・#5738・#6746・#6954・#6877）の受け入れ基準の本体は各 owner Issue が保持する。原典の「Acceptance:」段落（owner Issue の基準への参照と、その検証の条件）は、下の「段落単位の欠けの補完」に AC-013〜AC-019 として取り込んだ（2026-12-10）。

### 段落単位の欠けの補完（2026-12-10、原典の「Acceptance:」段落、補完時に付番）

- **AC-013**: Issue #5603 AC-1 through AC-4. Deterministic reset-crossing regression, candidate scan/launch regression, measured one-hour request reduction fixture, and isolated headed Chromium dark/light with zero console/page errors.（補完 2026-12-10：原典 spec コメント 6206262278 129 行、「Issue #5603: Resource reset recovery and bounded Monitor reads」の「Acceptance:」段落。直前の ID は FR-5603-3。元は ID なし、補完時に付番）
- **AC-014**: Issue #5603 AC-5. A deterministic failure/timeout regression must preserve active Issue 43 and permit the live queued Issue 44 to reach AcquireClaim in the same scan; the timeout must leave launch budget available. Existing successful reconciliation and rate-limit paths remain covered.（補完 2026-12-10：原典 spec コメント 6206262278 139 行、「Issue #5603: Merge reconciliation failure continuation (02:42Z follow-up)」の「Acceptance:」段落。直前の ID は FR-5603-4。元は ID なし、補完時に付番）
- **AC-015**: Issue #5730 AC-1..4. Record observed sources and retry failure evidence; use a one-hour/two-reader retry workload to measure actual fetch counts and retain the exact live-measurement limitation. Keep existing Issue/PR tracking regressions passing. Do not check the operational 2-window/hour AC merely from a synthetic estimate.（補完 2026-12-10：原典 spec コメント 6206262278 148 行、「Issue #5730: Repeated full-refresh reads and caller attribution」の「Acceptance:」段落。元は ID なし、補完時に付番）
- **AC-016**: deterministic cross-ledger tests cover both observation orders, retained GraphQL reserve throttling, and recovery in the next reset window. Existing reserve, cost accounting, and reset recovery regressions pass. Delivery is proven only after the source reaches origin/develop.（補完 2026-12-10：原典 spec コメント 6206262278 156 行、「Issue #5737: GraphQL observations across REST probes」の「Acceptance:」段落。元は ID なし、補完時に付番）
- **AC-017**: Issue #5738 AC-1..3. Deterministic expired cursor fixtures must be removed while valid TTL pages, unknown formats, unrelated files and nested directories remain. Existing expired-refresh failure and queue tracking regressions stay green.（補完 2026-12-10：原典 spec コメント 6206262278 164 行、「Issue #5738: Expired REST page cache reclamation」の「Acceptance:」段落。元は ID なし、補完時に付番）
- **AC-018**: Issue #6746 AC-1 through AC-3. A 201-candidate regression must retain the confirmed queue head through a later timeout and reach AcquireClaim without increasing any deadline. Unconfirmed candidates remain queued.（補完 2026-12-10：原典 spec コメント 6206262278 172 行、「Issue #6746: Bounded completion probes preserve launch progress」の「Acceptance:」段落。元は ID なし、補完時に付番）
- **AC-019**: Issue #6954 AC-1..AC-4 remain authoritative. Native deterministic regressions cover bounded pages, pagination/retry progress, preserved holds/launch continuation, and ledger distinction. The one-hour machine measurements must be reported with the running binary and observation window; unmeasured or old-binary results do not satisfy AC-1/AC-2.（補完 2026-12-10：原典 spec コメント 6206262278 192 行、「Issue #6954 — Incremental open-PR readback」の「Acceptance:」段落。元は ID なし、補完時に付番）
- **AC-020**: GitHub App とオーナーの認証の両方で GitHub を呼ぶと、台帳に 2 つの主体の残りが別に出て、片方を使い切っても、もう片方の残りは減らない（検証方法：自動テスト。FR-009）。
- **AC-021**: 画面とエージェントのフックから同時に GitHub を呼んでも、台帳は 1 つで、両方の消費が載る。残りの量は、最後の GitHub の応答の値と一致する（検証方法：自動テスト。FR-009・FR-010）。
- **AC-022**: 上限に達している間は、積まれた課題の始まらない理由に上限と再開予定時刻が出て、時刻を過ぎると消える（検証方法：自動テスト。FR-006）。
- **AC-023**: 上限に達すると、全部のページに知らせと再開予定時刻が 1 度だけ届き、終わると 1 度だけ消える知らせが届く。上限の間の「今すぐ始める」には、始まらないことがあると返る（検証方法：自動テスト。FR-006・FR-007）。
- **AC-024**: 利用者のサインインでの呼び出しが拒まれると、全部のページに 1 度だけ届き、呼び出しが 1 つ通ると、終わったことが 1 度だけ届く。App のトークンでの拒否と、404、つながらない、上限、足りない権限の名前が gwt の要るものでない拒否では、何も届かない。足りない権限は、確かめでそろうまで残る（検証方法：自動テスト。FR-012）。
- **AC-026**: 設定の「What gwt uses」に、直近の1時間のポイントが API ごとに出て、使い道は多い順に5つと残りの合計になる。gwt がまだ何も知らせていない時は、行が無い（検証方法：自動テスト。FR-007）。
- **AC-025**: 一覧の写しが新しくても、gwt の操作で PR を作った後の最初の見回りは GitHub に聞き直し、その PR を見つける。（検証方法：自動テスト、本物の gwt を通す試験 `crates/gwt/tests/rehearsal`。FR-013）

## 非機能要件

なし（原典に独立した非機能要件の節はない。計測可能な目標は設計節の成功基準に記録する）。

## 依存仕様

なし。関連する既存 Issue: 折り込み（本仕様着地で close）#3821（+ #3818）、#3737、#3879、#3850。先行して着地済み #3604・#3675・#3891・#3928・#3933・#3963・#4041。並走 #4087（cache full refresh 停止）、#4086（index job の lease 先取り）。子 Issue 節の owner: #4308・#5603・#5730・#5737・#5738・#6746・#6877・#6954。

## 設計

原典の成功基準: 通常運用（Monitor 5 分 scan + PM 周回 + 3 agent）で GraphQL の `remaining=0` 拒否が 1 日 0 件になる（error ledger で計測）。1 scan あたりの GitHub 消費（ポイント + REST リクエスト）が merged PR 数 / queue 長に比例せず定数上限を持つ。全 GraphQL / REST 消費が 1 つの台帳に載り、`issue.monitor.status` から内訳と backoff 残時間が読める。

原典の調査事実（要約）: 台帳 `SpawnRecord` は `at` / `resource` / `source` のみで、`rateLimit { cost }` を要求するクエリはコード中に 0 件だった。`crates/gwt-github/` は `github_budget` / `github_quota` を 1 箇所も import しておらず、`HttpIssueClient` は GraphQL を reqwest で直叩きしていた。ETag / `If-None-Match` / 304 は GitHub 文脈でヒット 0。`ThrottlePolicy` の非デフォルト構築は 0 件で settings に knob が無かった。

PM default ruling（原典 Notes）: 実装順は FR-003（差分取得）→ FR-002（REST 化）→ FR-001（cost 会計）→ FR-004（単一ゲート）→ FR-005 → FR-006 → FR-007 → FR-008。agent pane の `gh` は Phase 1 では「計上のみ」とし抑止しない。折り込み Issue（#3821 / #3737 / #3879 / #3850）は起票時に pointer コメント付きで close し queue から外す。stale branch は削除しない。実装 agent は Codex を優先する（ユーザー指示）。

Issue #5738 の契約（原典節の要約）: 専用 REST list-page cache への通常アクセス時に、期限切れの既知形式エントリだけを回収する。fresh/future エントリ、未知形式、非通常ファイルは保持する。cleanup は best-effort で、取得失敗を隠したり queue の live read を変えたりしない。PR #5746 で配信済み。

Issue #6954 の契約（原典節の要約）: launch-discovery の timeline 取得を scan あたり 1 小 GraphQL ページに bound し、完了した観測と pending pagination を scan を跨いで保持し、readback が劣化しても launch admission と既知の PR hold を保持する。budget により遅延した任意 readback は error ledger 行ではなく logs/metrics で観測可能にし、劣化が 3 回連続したら 1 回だけ warn し、復旧でリセットする。実装は PR #6973 で配信済み。運用受け入れ AC-1/AC-2 は稼働中バイナリでの 1 時間計測が未完のため owner Issue は open のまま。

Issue #6877 の契約（原典「Issue #6877: automatic scan retries retain bounded cached reads」節の冒頭にある ID なしの要件。原文のまま）: The current periodic scan TTL is already delivered by PR #6889. Automatic retries after rejected or failed scan proposals must use that same bounded read policy rather than promote themselves to explicit fresh-read requests. Explicit controls, ScanNow, live prelaunch confirmation, authority fences and deadlines remain unchanged. Preserve successfully acquired cache entries across proposal rejection; failed reads are not cached.

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #4093 から転記（#8148 第11弾）。子 Issue 節（#4308・#5603・#5730・#5737・#5738・#6746・#6877・#6954）を含む統合状態を転記。
- v2 r1（2026-12-08、#8149）：機能要件 6 行・受け入れ基準 1 行（計 7 行）の文面を、原典（Issue #4093 の spec コメント）の同じ ID の定義の全文に差し替えた。v1 の当該行は、ID は原典と同じだが文面が原典の切り詰め・要約になっていた（条件・識別子・後続の文の欠落）。ID・行末の注記・ほかの節は変更なし。
- v3 r1（2026-12-09、#8149）：原典に同じ ID の無い行（AC-001〜AC-012）を原典（Issue #4093 の spec コメント 6206262278、2026-11-13 更新）と照合し、いずれも原典と同文であることを確かめた（差し替えなし）。原典にあって本ファイルに無かった ID なしの箇条 3 件を原文のまま追加した（「振る舞い」へ Issue #4308 節のユーザーストーリー US-4308 と Given／When／Then のシナリオ、「設計」へ Issue #6877 節の冒頭にある ID なしの要件）。子 Issue の節の「Acceptance:」「Non-goals:」の段落は、受け入れ基準の節の方針（各 owner Issue が保持する）に従い収録していない。既存の行は変更なし。
- v4 r1（2026-12-10、#8149）：段落単位の欠け 11 件を原典（Issue の spec コメント）から補った（オーナー裁定 2026-12-10「原典から補って着地させる。補った箇所が分かる形で」）。対象外に 4 行（「Out of scope:」「Non-goals:」の段落）、受け入れ基準に AC-013〜AC-019 の 7 行（「Acceptance:」の段落。元は ID なし、補完時に付番）。文面は原典のまま、補った行は行末に「補完 2026-12-10」と出所を付けた。既存の行は変更なし。
- v5 r1（2026-12-25、#8149）：意味変更。裁定30（2026-12-13、設計者議論の結論の採用）の、予算の単位、台帳の置き場、Discussions の同期の主体を FR-009〜FR-011・AC-020・AC-021 として足した。
- v5 r2（2026-12-25）：FR-003 の条件付きリクエストの控えの置き場と、使う一覧を書いた。
- v6 r1（2026-12-25、#4308）：意味変更。FR-4308-2 に、明示した取り直しでは失敗と読んだ CI も読み直すことを足した。
- v7 r1（2026-12-25、#8526）：意味変更。FR-6877-8 の読む対象から、urgent の印と自動補充を外した。
- v8 r1（2026-12-25）：意味変更。始まらない理由に上限を出すこと（FR-006・AC-022）と、読めない設定の扱い（FR-007）を足した。
- v9 r1（2026-12-25）：意味変更。上限の知らせを画面へ送る形（FR-006・FR-007・AC-023）を足した。
- v10 r1（2026-12-26、#7007、全体のモックの反映）：意味変更。利用者のサインインが切れたことを、送った呼び出しの応答から知って画面へ送る形（FR-012・AC-024）を足した。
- v11 r1（2026-12-26、#7007）：意味変更。gwt が PR を作った時に、開いている PR の一覧の写しを捨てること（FR-013、AC-025）を足した。レビューが始まるまで最大10分待っていたため。
- v12 r1（2026-12-27、#8149）：意味変更。使ったポイントと使い道を出す画面の場所と形（FR-007、AC-026）を足した。
