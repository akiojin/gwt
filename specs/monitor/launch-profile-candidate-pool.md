---
id: launch-profile-candidate-pool
title: 起動プロファイル候補プール — 起動時に使うプロファイルの候補管理と選択
area: monitor
version: 10
revision: 1
status: current
depends_on:
  - provider-usage-and-rate-limits
  - issue-monitor-autonomous-mode
issues:
  - 8541
  - 8552
  - 3914
supersedes_issues:
  - 3914
---

# 起動プロファイル候補プール — 起動時に使うプロファイルの候補管理と選択

> 転記注記: 原典は Issue #3914 のコメント格納型 SPEC（spec=コメント ID 5956208496、作成 2026-10-02、最終更新 2026-10-23。設計節のみ plan=コメント ID 5506091033 を併用）。FR-001〜FR-014 は原典 ID を保持し、原典の文面のまま転記した。受け入れ基準は、原典の AC-1〜AC-11 と AC-4b を番号順（AC-1, 2, 3, 4, 4b, 5, 6, 7, 8, 9, 10, 11。AC-4b は AC-4 の直後）に AC-001〜AC-012 へ対応づけ、原典の成功基準 SC-1〜SC-7 を AC-013〜AC-019 へ対応づけた。原典での出現順は番号順ではなく、Phase 1 の節に AC-1, 2, 4, 5, 6, 7, 8, 11、Phase 2〜4 の節に AC-4b, 10, 3, 9 の順で並ぶ（Phase 分割に合わせて 2026-09-05 に PM が再構成したもの）。原典のチェック欄は持ち越さない。現在の原典でチェック済みなのは AC-9 の 1 件だけで、ほかの 11 件は未チェック、成功基準 SC-1〜SC-7 はチェック欄を持たない。原典 AC-4 の文面は「toast が出て（FR-007）」で終わっており、そのまま転記した。差異注記: 原典に含まれる追補「Issue #4908 amendment — refusal-based admission (2026-10-03)」は、FR-004・FR-005・FR-007 の使用量しきい値と limit_reached による選択の要件、SC-2、AC-2、Phase 2 の AC-4b を provider 切替について置き換える（使用量は観測専用）。該当する行にその旨を注記し、追補の文面は設計節に原文のまま収めた。追補 FR-4148（Issue #4148、sparse profile 更新）と FR-4153（Issue #4153、Codex config preflight）の受け入れは各 Issue が保持し、本仕様では設計節に原文を収めるに留める。状態注記: Issue は completed でクローズ。

## 目的と対象範囲

Issue Monitor の自動実行は、Issue ウィンドウ「Agent settings」に保存された 1 個の launch profile（agent / model / effort / runtime …）を全 Issue に一律適用している。provider が rate limit（quota hold）に入るとキュー全体が停止し、別 provider に切り替えるにはユーザーが GUI でプロファイルを編集するしかない。Issue ごとの手動設定は運用負荷が高く、ユーザーは「使用率と対応内容で自動的に切り替えたい。rate limit 中の agent を起動する理由はない」と裁定した（2026-09-02）。

本仕様は、launch profile を優先順の候補プールにし、quota hold・使用率・対応内容（Work Kind）で起動する agent を自動選択する仕組みを定める。

## 対象外

- PM pane の `PmLaunchProfile` 統合、Grok の usage telemetry、Issue ごとの手動固定プロファイル、prompt template の変更、autonomous 時の `skip_permissions` 強制ロジック、usage poller 周期や Claude opt-in 既定値、同一 provider 内の複数候補（model 別 sub-limit）、daemon への usage 供給。

## 用語

- **Launch Profile**: `IssueMonitorLaunchProfile`（agent_id / model / reasoning / version / session_mode / skip_permissions / codex_fast_mode / runtime_target / docker_service / docker_lifecycle_intent / windows_shell）。`crates/gwt/src/issue_monitor.rs`。
- **Launch Profile Pool（候補プール）**: 優先順に並んだ Launch Profile の列。1 要素なら固定、2 要素以上なら自動選択。provider（agent_id）単位で一意。
- **Provider**: launch profile の agent_id が指す実行系（claude / codex / grok …）。usage telemetry（`gwt_core::usage::ProviderUsage`）は Codex と Claude Code のみ。
- **Quota Hold**: `provider_quota_holds`（provider → reset_at）。画面テキストの limit notice 検出と usage poller の `limit_reached` で立つ。
- **使用率（used_percent）**: `ProviderUsage.windows[]` の `FiveHour` / `Weekly` 窓の最大値。`state` が Ok でないとき（Disabled / NoData / Unavailable / Stale）は「不明」。
- **しきい値（launch_usage_threshold_percent）**: prefs 単位の 1 つの上限。既定 80。既知の使用率がこれ以上の候補は次の候補へ降格する。使用率不明の候補はしきい値内として扱う（優先順位がそのまま効く）。
- **Work Kind**: Issue から導く内容分類の集合。タイトル先頭の Conventional Commits 種別（fix / feat / perf / refactor / docs / chore …）、`gwt-spec` ラベルの有無（`gwt-spec` / `plain`）、GitHub ラベル名。
- **prefer_for**: 候補が優先的に担当する Work Kind の列。値は `type:<cc種別>` / `kind:spec` / `kind:issue` / `label:<小文字ラベル>` の形式。空は汎用。
- **選択関数**: `select_launch_profile(pool, holds, usage, now, work_kind, avoid_provider)`。GUI 側の materialize 時（`silent_issue_monitor_launch_events_for_project`）に呼ばれる純関数。
- **Gate**: daemon 側の起動可否判定（`next_launch_request` 等）。プールの provider が **全て** hold のときだけキューを止める。

## 振る舞い

- US-1（rate limit 中の provider を避けて起動する）: Given 候補プールが `[codex, claude]` で codex に quota hold（reset 未到達）がある。When Issue Monitor が次の Issue を起動する。Then claude のプロファイルで起動し、Issue ウィンドウに `Held codex → hh:mm` と選択理由の toast が表示される。キューは停止しない。
- US-2（使用率しきい値で次の候補へ）: Given 候補プールが `[codex, claude]`、しきい値 80 で Codex の 5 時間窓が 85%。When 次の Issue を起動する。Then claude で起動する。Codex が 79% なら codex で起動する。
- US-3（使用率が不明でも止まらない）: Given Claude Code の usage 収集が off（`UsageState::Disabled`）で、候補が `[claude, codex]`。When 次の Issue を起動する。Then claude で起動する（不明はしきい値内として扱い、優先順位がそのまま効く）。全候補がしきい値以上のときだけ既知の使用率が最小の候補を選ぶ。
- US-4（全候補が hold のときだけキューが止まる）: Given 候補プールの provider が全て hold。When スキャンする。Then 状態は `quota_hold`、`reset_at` は最も早い解除時刻。1 つでも解除されればキューが再開する。
- US-5（対応内容による割り当て）: Given 候補 `codex` が `prefer_for: ["type:perf","type:fix"]`、`claude` が `prefer_for: ["kind:spec","type:feat"]`。When タイトル `perf(index): …` の plain Issue を起動する。Then codex で起動する。`gwt-spec` ラベル付き Issue なら claude で起動する。hold / しきい値超えは prefer_for より優先して降格する。（#4777 AC-085、2026-12-24 改訂：`prefer_for` は廃止した。保存済みの値は読み込んで保持するが、担当とツールの選択には使わない。）
- US-6（既存設定の互換）: Given 旧形式の issue-monitor.json（`launch_profile` のみ）。When 新バイナリで読む。Then 1 要素プールとして扱われ、挙動は従来と同一。保存時に `launch_profile` が pool[0] に同期され、旧読み手も壊れない。
- US-7（GUI からの候補管理）: Given Issue ウィンドウの Agent settings で claude を保存済み。When 候補プール編集の `Add candidate` で codex を追加する。Then 候補が 2 件（順序 claude → codex）になり `Auto` バッジと候補一覧（順位・summary・held 表示・↑ ↓ / × ボタン）が表示される。Agent Settings 保存は Issue #4079 の裁定に従い先頭候補を置換し、追加操作とは分離する。
- US-8（CLI からの候補管理）: Given PM pane。When `issue.monitor.profiles` を実行する。Then プールと hold が JSON で返る。`issue.monitor.profiles.set` で順序・しきい値・prefer_for を書き換えられ、空配列・重複 agent・未知 agent は拒否される。
- US-9（独立レビュー agent の provider 分離、SPEC #3200）: Given 実装 agent が claude で起動し、候補プールに codex がある。When 独立レビューを dispatch する。Then hold でない限り codex が選ばれる。`review_model` override は review 候補の agent_id が実装 agent と一致するときだけ適用される。
- 差異注記（Issue #4908 追補後の挙動）: rate limit による拒否を最初に観測した時点でその provider を hold にし（最後の、または唯一の provider を含む）、別の適格な候補があれば直ちに起動する。全 provider が hold で、いずれかの reset が既知なら、最早の reset まで待って needs_human なしに自動で再開する。hold 中の全 provider の reset が不明なら needs_human_fleet（kind launch_candidates_exhausted）を出し、時間指定の probe による受付はしない。原文は設計節の追補を参照。

## 機能要件

- **FR-001**: `IssueMonitorPrefs` に `launch_profiles: Vec<IssueMonitorLaunchProfile>` を追加し、`launch_profile` を pool[0] の互換ミラーとして維持する。読み書きは `launch_profile_pool()` / `set_launch_profile_pool()` のみを経由する。（一部置き換え、2026-12-26 に明記：候補の一覧を保存して上から選ぶ形は、設定の画面では廃止した。作業を始めるツールとアカウントは、始める瞬間に gwt が選ぶ。後継は specs/monitor/launch-resolver.md の FR-019。レビューを別の提供元にすることは同 FR-022 が持つ。削除せず明記して残す）
- **FR-002**: `IssueMonitorLaunchProfile` に `prefer_for: Vec<String>` を、`IssueMonitorPrefs` に `launch_usage_threshold_percent: u8`（既定 80）を追加する。他のフィールドは変更しない。（廃止済み、2026-12-25 に明記：`prefer_for` は廃止した（オーナー裁定 2026-12-10。specs/monitor/launch-resolver.md FR-009）。使用率のしきい値は撤去した（ユーザー指示 2026-10-02、#4908。specs/core/usage-threshold-removal.md）。削除せず明記して残す）
- **FR-003**: プールは agent_id 単位で一意。Agent Settings 保存は先頭候補の置換（#4079）。候補プール編集の追加・移動・削除は `profiles.set` と同じ全置換意味論で行い、既存 provider の省略フィールドを保持する。（2026-12-25 追記、#4079）新しい provider が保存済みの先頭から引き継ぐ「動かす場所」は、`runtime_target`・`runtime_inherit`・`docker_service` の 3 つをひと組とする。どれかを要求が指定したら、残りも引き継がない。（一部置き換え、2026-12-26 に明記：候補の一覧を保存して上から選ぶ形は、設定の画面では廃止した。作業を始めるツールとアカウントは、始める瞬間に gwt が選ぶ。後継は specs/monitor/launch-resolver.md の FR-019。レビューを別の提供元にすることは同 FR-022 が持つ。削除せず明記して残す）
- **FR-004**: 純関数 `select_launch_profile(pool, holds, usage, threshold, work_tags, avoid_provider, now)` を実装する。手順: (1) hold 中と `limit_reached` の候補を除外、(2) `work_tags` と `prefer_for` の交差がある候補 → 汎用（`prefer_for` 空）→ 不一致の順に並べ、各群はプール順、(3) `avoid_provider` があればそれ以外で先に試す（soft）、(4) 順に走査し使用率が不明またはしきい値未満の最初の候補を採用、(5) 全候補がしきい値以上なら既知使用率の最小（同率はプール順）。除外で候補が尽きたときだけ None を返し、skip 理由の列を返す。（差異注記: Issue #4908 追補が、使用量しきい値と limit_reached による選択の要件を provider 切替について置き換える。使用量は観測専用。）（#8541 D-4 により候補は同じ担当の実行環境に限る。全候補が使えないときは specs/monitor/launch-resolver.md の FR-014 に従う。）（#4777 AC-085、2026-12-24 改訂：`prefer_for` は廃止した。保存済みの値は読み込んで保持するが、担当とツールの選択には使わない。手順 (2) は行わず、プール順に見る。）
- **FR-005**: hold は `provider_quota_holds` の reset_at が now より後のとき。使用率は `state == Ok` の `ProviderUsage` の FiveHour / Weekly（model 名に opus / sonnet を含むときは対応する weekly 窓も）の最大 used_percent。`Disabled` / `NoData` / `Unavailable` / `Stale` と telemetry の無い provider は不明として起動を止めない。（差異注記: Issue #4908 追補が、使用量しきい値と limit_reached による選択の要件を provider 切替について置き換える。）
- **FR-006**: 純関数 `issue_monitor_work_tags` は `type:<タイトル先頭の Conventional Commits 種別>`、`kind:spec` / `kind:issue`、`label:<小文字ラベル>` の集合を返す。タグは `IssueMonitorLaunchRequest` / delivery に載せて GUI へ届ける。（一部置き換え、2026-12-25 に明記：`prefer_for` は廃止した（オーナー裁定 2026-12-10。specs/monitor/launch-resolver.md FR-009）ので、このタグは担当とツールの選択に使わない。削除せず明記して残す）
- **FR-007**: GUI の materialize（`silent_issue_monitor_launch_events_for_project`）はプールが非空なら選択関数を通し、空なら従来の LastSettings フォールバックを使う。先頭以外を選んだときは info toast と tracing で skip 理由を可視化する。選択関数が None（hold 無しの `limit_reached` のみ）を返したときは、その provider に hold を登録して Issue を再キューし、attempt を消費しない。（差異注記: Issue #4908 追補が、使用量しきい値と limit_reached による選択の要件を provider 切替について置き換える。）（#8541 D-4 により候補は同じ担当の実行環境に限る。全候補が使えないときは specs/monitor/launch-resolver.md の FR-014 に従う。）
- **FR-008**: daemon 側 gate は「プールの provider が全て hold」のときだけ `quota_hold` にする。`reset_at` は最早の解除時刻。`retry_ready_for_saved_profile` は「hold 中の provider 以外に未 hold の候補がある」とき true。`hold_provider_usage_limit_core` の claim 取消は全 hold 時のみ（まだ始まっていないほかの課題の分）。上限で止まった課題自身の claim は、枠が戻った後に同じ担当が続くために残し、更新も続ける。その課題を同じホストが別のツールで新しく始める時だけ、始める claim と同じ保存で、前の claim を先に解放する（2026-12-29）。残したままでは、自分の claim が期限まで新しい起動を断る。（#8541 D-4 により候補は同じ担当の実行環境に限る。全候補が使えないときは specs/monitor/launch-resolver.md の FR-014 に従う。）（一部置き換え、2026-12-26 に明記：候補の一覧を保存して上から選ぶ形は、設定の画面では廃止した。作業を始めるツールとアカウントは、始める瞬間に gwt が選ぶ。後継は specs/monitor/launch-resolver.md の FR-019。レビューを別の提供元にすることは同 FR-022 が持つ。削除せず明記して残す）
- **FR-009**: `IssueMonitorStatusView` と `IssueMonitorAgentStatus` に `launch_profile_candidates[]`（index / agent_id / summary / prefer_for / held_until）と `provider_holds[]`、`usage_threshold_percent` を追加し、`launch_profile_summary` はプール 2 件以上で `auto (2): a / … | b / …` 形式にする。（一部置き換え、2026-12-25 に明記：`prefer_for` は廃止した（オーナー裁定 2026-12-10。specs/monitor/launch-resolver.md FR-009）。使用率のしきい値は撤去した（ユーザー指示 2026-10-02、#4908。specs/core/usage-threshold-removal.md）。`prefer_for` と `usage_threshold_percent` は出さない。候補と hold を出すことは有効。削除せず明記して残す）
- **FR-010**: Issue ウィンドウに開閉できる候補プール設定パネルを設け、候補一覧（順位・summary・held バッジ・↑ ↓ ✕）・`Auto` バッジ・しきい値入力・行ごとの prefer_for 入力・`Add candidate` を描画する。FrontendEvent `issue_monitor_profiles_set` が sparse profile 列としきい値を送り、既存 `merge_issue_monitor_profiles_set` / validation / daemon `profiles_set` と同じ保存契約を使用する。最終候補の削除、重複・未知 agent、不正タグ、範囲外しきい値は拒否する。Agent Settings は既存の先頭置換を維持し、`launch-wizard-surface.js` と `launch_wizard/mod.rs` は変更しない。Operator token と既存 primitive を使う。（#4777 AC-085、2026-12-24 改訂：設定画面の候補欄は廃止した。担当は PM が決め、Agent roster の並び順は推奨候補の順に使う（launch-resolver FR-001・FR-003）。候補プールは PM の JSON 操作で読み書きする。）
- **FR-011**: gwtd JSON operation `issue.monitor.profiles`（read）と `issue.monitor.profiles.set`（write、全置換で冪等、`agent_id` 以外は既定値、`prefer_for` は `^(type|kind|label):[a-z0-9_.-]+$`、しきい値は 1..=100、空 / 重複 / 未知 agent は拒否）を追加する。書き込みは `config.set` と同型（daemon control frame + authority fence 無しの fallback）。`issue.monitor.config.set` は `usage_threshold_percent` も受け付ける。（一部置き換え、2026-12-25 に明記：`prefer_for` は廃止した（オーナー裁定 2026-12-10。specs/monitor/launch-resolver.md FR-009）。使用率のしきい値は撤去した（ユーザー指示 2026-10-02、#4908。specs/core/usage-threshold-removal.md）。しきい値の指定は、理由を付けて断る（usage-threshold-removal FR-002）。候補を読む操作と置き換える操作は有効。削除せず明記して残す）
- **FR-012**: `IssueMonitorState` の `with_prefs` / `prefs()` / `refresh_disk_owned_prefs` で `launch_profiles` を保全し、daemon の書き戻しでプールが消えないことをテストで固定する。（一部置き換え、2026-12-26 に明記：候補の一覧を保存して上から選ぶ形は、設定の画面では廃止した。作業を始めるツールとアカウントは、始める瞬間に gwt が選ぶ。後継は specs/monitor/launch-resolver.md の FR-019。レビューを別の提供元にすることは同 FR-022 が持つ。削除せず明記して残す）
- **FR-013**: 独立レビュー dispatch は `avoid_provider = 実装 agent の provider` で選択関数を通し、`review_model` は agent_id 一致時のみ適用する。`SilentIssueMonitorLaunchRequest` に `avoid_provider` を追加する。（一部置き換え、2026-12-26 に明記：候補の一覧を保存して上から選ぶ形は、設定の画面では廃止した。作業を始めるツールとアカウントは、始める瞬間に gwt が選ぶ。後継は specs/monitor/launch-resolver.md の FR-019。レビューを別の提供元にすることは同 FR-022 が持つ。削除せず明記して残す）
- **FR-014**: `failover_restart`・prompt template・autonomous 時の `skip_permissions` 強制・usage poller の周期は変更しない。

## 受け入れ基準

- **AC-001**: `launch_profiles` を持つ prefs と持たない旧 prefs の両方が往復し、`launch_profile == pool[0]` が保存時に同期される（FR-001 / FR-003 / US-6）（検証方法：原典 AC-1、Phase 1）。
- **AC-002**: `select_launch_profile` の単体テストが、held / 期限切れ hold / limit_reached 除外 / しきい値 85→次・79→先頭 / 先頭不明 + 2 番目 10% → 先頭 / 全員しきい値以上 → 既知最小・同率はプール順 / 全 held → None / 空プール → None / avoid_provider soft / prefer_for 一致 > 汎用 > 不一致で hold は越えない を網羅して GREEN（FR-004 / FR-005）（検証方法：原典 AC-2、Phase 1。差異注記: Issue #4908 追補が provider 切替について置き換える）。（#4777 AC-085、2026-12-24 改訂：`prefer_for` は廃止した。保存済みの値は読み込んで保持するが、担当とツールの選択には使わない。一致による並べ替えは検証の対象にしない。）
- **AC-003**: `issue_monitor_work_tags` が `fix(launch): …` → `type:fix`、gwt-spec Issue → `kind:spec`、ラベル `Bug` → `label:bug` を返し、delivery / request の serde default で旧 JSON と互換（FR-006）（検証方法：原典 AC-3、Phase 3）。（一部置き換え、2026-12-25 に明記：`prefer_for` は廃止した（オーナー裁定 2026-12-10。specs/monitor/launch-resolver.md FR-009）。FR-006 の注記と同じ。削除せず明記して残す）
- **AC-004**: GUI materialize が選択関数を通り、プール空で LastSettings にフォールバックし、先頭以外の選択で toast が出て（FR-007）（検証方法：原典 AC-4、Phase 1）。
- **AC-005**: 選択関数が None を返したとき `hold_issue_for_provider_limit` で hold 登録 + 再キューし attempt を消費しない（FR-007 後半 / plan Phase 2）（検証方法：原典 AC-4b、Phase 2。差異注記: Issue #4908 追補が provider 切替について置き換える）。
- **AC-006**: プール `[codex, claude]` で codex hold 時に `next_launch_request` が Some、両方 hold で None かつ `quota_hold.reset_at` が最早、`retry_ready_for_saved_profile` が true（FR-008 / US-1 / US-4）（検証方法：原典 AC-5、Phase 1）。
- **AC-007**: `launch_profile_summary` が 2 件以上で `auto (N): … | …` 形式、`launch_profile_candidates[]` / `provider_holds[]` / `usage_threshold_percent` が status JSON に出る（FR-009）（検証方法：原典 AC-6、Phase 1）。（一部置き換え、2026-12-25 に明記：使用率のしきい値は撤去した（ユーザー指示 2026-10-02、#4908。specs/core/usage-threshold-removal.md）。`usage_threshold_percent` は出さない（usage-threshold-removal FR-003）。ほかは有効。削除せず明記して残す）
- **AC-008**: daemon の persist 後もプール 2 件が残る保全テストが GREEN（FR-012）（検証方法：原典 AC-7、Phase 1）。
- **AC-009**: `issue.monitor.profiles` / `issue.monitor.profiles.set` が短縮形を受け、空 / 重複 / 未知 agent / 不正な prefer_for / 範囲外しきい値を拒否し、書き込み後の `launch_profile` が pool[0] と同期される（FR-011 / US-8）（検証方法：原典 AC-8、Phase 1）。（一部置き換え、2026-12-25 に明記：`prefer_for` は廃止した（オーナー裁定 2026-12-10。specs/monitor/launch-resolver.md FR-009）。使用率のしきい値は撤去した（ユーザー指示 2026-10-02、#4908。specs/core/usage-threshold-removal.md）。FR-011 の注記のとおりに読む。削除せず明記して残す）
- **AC-010**: Issue ウィンドウで候補一覧・`Auto` バッジ・held 表示・↑ ↓ ✕・しきい値入力・prefer_for 入力が frontend contract テストと Playwright 実 Chromium（dark / light、console error 0）で確認できる（FR-010 / US-7）（検証方法：原典 AC-9、Phase 4）。（#4777 AC-085、2026-12-24 改訂：設定画面の候補欄は廃止した。担当は PM が決め、Agent roster の並び順は推奨候補の順に使う（launch-resolver FR-001・FR-003）。候補プールは PM の JSON 操作で読み書きする。）
- **AC-011**: 独立レビュー dispatch が実装 agent と別 provider を選び、`review_model` は agent_id 一致時のみ適用される（FR-013 / US-9）（検証方法：原典 AC-10、Phase 2）。
- **AC-012**: `failover_restart` の意味と prompt template が変わっていないことを既存テストで確認する（FR-014）（検証方法：原典 AC-11、Phase 1）。
- **AC-013**: codex を hold にした fixture で、Issue が claude で起動し、キューが停止しない（自動テストと実機）（検証方法：原典成功基準 SC-1）。
- **AC-014**: Codex 85% / しきい値 80 で claude、79% で codex が選ばれる（単体テスト）（検証方法：原典成功基準 SC-2。差異注記: Issue #4908 追補が provider 切替について置き換える）。（廃止済み、2026-12-25 に明記：使用率のしきい値は撤去した（ユーザー指示 2026-10-02、#4908。specs/core/usage-threshold-removal.md）。使用率では切り替えず、上限で断られた時に切り替える。削除せず明記して残す）
- **AC-015**: 旧 issue-monitor.json の読み込みで挙動が変わらない（往復テスト）（検証方法：原典成功基準 SC-3）。
- **AC-016**: daemon の persist 後もプールが残る（保全テスト）（検証方法：原典成功基準 SC-4）。
- **AC-017**: Issue ウィンドウで保存済み候補へ `Add candidate` → 一覧2行 + `Auto` バッジ、移動・削除・しきい値・prefer_for が保存され、dark / light で console/page error 0（Playwright 実 Chromium + browser-check）（検証方法：原典成功基準 SC-5）。（#4777 AC-085、2026-12-24 改訂：設定画面の候補欄は廃止した。担当は PM が決め、Agent roster の並び順は推奨候補の順に使う（launch-resolver FR-001・FR-003）。候補プールは PM の JSON 操作で読み書きする。）
- **AC-018**: `issue.monitor.profiles` / `profiles.set` が PM pane から通り、書き込み後 `launch_profile` が pool[0] と一致する（検証方法：原典成功基準 SC-6）。
- **AC-019**: 独立レビューが実装 agent と別 provider で起動する（wizard テスト）（検証方法：原典成功基準 SC-7）。

## 非機能要件

なし（原典に独立した非機能要件の節はない）。

## 依存仕様

- issue-monitor-autonomous-mode: 原典の Related Artifacts と US-9 が Issue #3200（autonomous gate / 独立レビュー）を挙げる。独立レビュー dispatch（FR-013）の利用側。
- provider-usage-and-rate-limits: front matter の依存として保持する。原典はこの仕様の Issue 番号を挙げておらず、参照するのは usage telemetry（`gwt_core::usage::ProviderUsage`）と usage poller である。
- 原典の Related Artifacts が挙げる関連 Issue: Issue #3883（Monitor の追跡脱落）、Issue #3721（PM に launch profile 切替手段が無い）、Issue #3604（API 予算）、Issue #3200（autonomous gate / 独立レビュー）、Issue #3862（usage 窓の表示面）。
- 追補 Issue: Issue #4908（拒否ベースの受付。受け入れは Issue #4908 の AC-1〜AC-8）、Issue #4148（sparse profile 更新。受け入れは Issue #4148 の AC-1〜AC-4）、Issue #4153（Codex config preflight。受け入れは Issue #4153 の AC-1〜AC-7）。

## 設計

Phase 分割（原典 plan、コメント ID 5506091033）。Phase 1 → 2 → 3 → 4 の順。Phase 1 でスキーマ（`launch_profiles` / `prefer_for` / しきい値）を確定し以後変更しない。

- Phase 1（候補プール + hold ベース切替 + gwtd、単独で出荷可）: `IssueMonitorPrefs.launch_profiles` / `launch_usage_threshold_percent`、`IssueMonitorLaunchProfile.prefer_for` を追加し、`launch_profile_pool()` / `set_launch_profile_pool()` を唯一の入口にする（`crates/gwt/src/issue_monitor.rs`）。`IssueMonitorState` の `with_prefs` / `prefs()` / `refresh_disk_owned_prefs` でプールを保全する。純関数 `select_launch_profile` と skip 理由列。gate 一般化（`saved_launch_providers()`、`all_pool_providers_held_at()`、`provider_quota_hold_at()` は全 hold 時のみ最早 reset、`retry_ready_for_saved_profile` の自動切替、`hold_provider_usage_limit_core` の claim 取消は全 hold 時のみ）。status view（`launch_profile_candidates[]` / `provider_holds[]` / `usage_threshold_percent`、summary の `auto (N)` 形式）。GUI materialize（`crates/gwt/src/app_runtime/wizard.rs` の `silent_issue_monitor_launch_events_for_project`）はプール非空なら選択関数、空なら LastSettings フォールバック。gwtd `issue.monitor.profiles` / `issue.monitor.profiles.set`（`crates/gwt/src/cli/json_envelope.rs` / `commands.rs` / `issue.rs`、daemon control デコーダ）。
- Phase 2（usage しきい値 + limit_reached 除外 + review 独立性）: `usage_provider_for_agent` の切り出し、`candidate_used_percent`（FiveHour / Weekly + model 名に応じた opus / sonnet 窓）。`AppRuntime::provider_usage_accounts` を materialize に注入し、None 時は `hold_issue_for_provider_limit` で hold 登録 + 再キュー（attempt 不変）。review dispatch の `avoid_provider`（`prefs.launched_issues` → `pane_agent_id`）と `review_model` の agent_id 一致ガード。`SilentIssueMonitorLaunchRequest.avoid_provider`。`issue.monitor.config.set` に `usage_threshold_percent`。
- Phase 3（内容ベース routing）: `issue_monitor_work_tags`（`type:` / `kind:` / `label:`）、`IssueMonitorLaunchRequest` / delivery / `UserEvent` / `SilentIssueMonitorLaunchRequest` への `work_tags` plumbing（daemon が inbox から計算）。選択関数は変更なし（`work_tags` 空で routing 無効）。
- Phase 4（UI）: FrontendEvent `issue_monitor_profiles_set` とハンドラ（`crates/gwt/src/protocol.rs`、`crates/gwt/src/app_runtime/mod.rs`、`frontend_action_log.rs`）。既存 sparse merge と validation を共有し、daemon control と安全な local fallback で保存する。`crates/gwt/web/knowledge-kanban-surface.js` に候補一覧（順位・summary・held バッジ・↑ ↓ ✕）、`Auto` バッジ、しきい値入力、行ごとの prefer_for 入力、`Add candidate` 表示を置く。Operator token / 共有 primitive 準拠。Agent Settings の先頭置換は変更せず、追加は独立した pool 編集操作にする。

関連コード（原典 Related Artifacts）: `crates/gwt/src/issue_monitor.rs`（:707 / :1117 / :1545 / :4399 / :6074-6100 / :7177 / :8288 / :8695）、`crates/gwt/src/app_runtime/wizard.rs`（:2350 / :2410 / :2521 / :4341）、`crates/gwt-core/src/usage/types.rs:151`、`crates/gwt/src/cli/json_envelope.rs:353`、`crates/gwt/web/knowledge-kanban-surface.js`（:252 / :321 / :2803）。

追補（原典の spec コメント末尾にある 3 件。原文のまま）:

**Issue #4908 amendment — refusal-based admission (2026-10-03)**

This amendment implements the user ruling recorded on #4908 and the PM A/B/C/D clarification in comment 5955642514. It supersedes the usage-threshold and limit_reached selection requirements in FR-004/005/007, SC-2, AC-2 and Phase 2 AC-4b for provider switching; usage remains observation only. It also supersedes #4366 AC-2/4/5 rate-limit retries and periodic probes, and #3165's invented reset timers for unknown resets. Non-rate-limit spawn and launch-gate retries remain unchanged.

- A/D: The first observed rate-limit refusal holds its provider, including the final or only provider; another eligible candidate may immediately launch.
- B: When all providers are held and any reset is known, wait until the earliest reset and resume automatically without needs_human.
- C: When every held provider's reset is unknown, expose needs_human_fleet kind launch_candidates_exhausted and never admit a timed probe（2026-12-26 に一部置き換え：後の決定 specs/core/scheduler.md FR-044 に合わせ、使える候補が 1 つも残っていないときだけ、間隔を延ばしながら 1 つずつ試し直す。表示は続ける）. Missing, invalid or already-past reset information on a new refusal is unknown.
- Refusal provider/time/text and effective fallback remain observable; actual provider usage, freshness and unavailable reasons are telemetry, never refusal overrides. Explicit clear and account replacement retain their existing release contract.

Acceptance for this amendment is #4908 AC-1 through AC-8 with AC-3/4 interpreted by A/B/C/D above. Existing quota/runtime regression tests inject refusal without exhausting real accounts; headed Chromium checks fallback and unknown holds in both themes.

**Issue #4148 amendment — transactional sparse profile updates**

FR-4148: `profiles.set` sends sparse patches with the expected pool and saved head. The daemon and local fallback compare that read set and resolve omitted fields inside the actual locked prefs transaction. A concurrent profile update rejects the stale request without modifying prefs; callers reload profiles before retrying. A successful CLI response describes that request's committed pool and the same merge's `changes`, even if another writer commits before the response is rendered. A separate `profiles_patch` control key makes older daemons refuse the new contract rather than ignore its precondition. Legacy complete-pool controls retain their existing replacement contract. Exact durable control receipts converge without replaying the profile mutation or advancing authority twice.

Issue #4148 AC-1 through AC-4 own acceptance for this amendment. Candidate selection, quotas, UI layout, and Agent Settings head-replacement semantics stay unchanged.

**Issue #4153 amendment — Codex config preflight**

FR-4153: Before a Host Codex candidate launches, invoke that installed CLI's configuration-loading command with the effective child environment. Surface its cause, the selected config path, and one actionable repair line. Skip a failing Host Codex candidate and select another eligible provider without changing quota policy. A host config failure never consumes the owner's attempts or parks the Issue in needs_human. Container Codex is independent of Host configuration. Preserve the final launch check to catch configuration changes after candidate selection.

Issue #4153 AC-1 through AC-7 own acceptance for this amendment. Hook trust, unknown-feature warnings in Codex, and UI layout remain out of scope.

## 変更履歴

- v1 r1（2026-12-04）：初版。Issue #3914 から転記（#8148 第10弾）。#4908 追補による置き換えを差異注記として記録。
- v2 r1（2026-12-08、#8149）：機能要件・受け入れ基準ほかを原典（Issue #3914 のコメント 5956208496）から転記し直した。v1 の文面は、番号は原典と同じだが内容が原典と異なっていた（FR-001〜FR-014、AC-001〜AC-019、目的・対象外・用語・振る舞い。全候補が使えない場合の挙動は原典と逆だった。設計節は v1 に無く、新設した）。
- v2 r2（2026-12-10、#8149）：FR-004・FR-007・FR-008 に、2026-12-10 のオーナー裁定（要点 (1)：割当は PM が決め、自動割当は無い）との関係を注記した。プールの候補を「担当」と読むか「担当の中の実行環境の並び」と読むかが決まっていないため、置き換えとは明記していない（specs/core/scheduler.md の未決事項 9、specs/monitor/launch-resolver.md の未決事項 F16）。文面と意味は変えていない。`prefer_for` の廃止（裁定 F02）に関わる行（FR-002・FR-004・FR-009〜FR-011 ほか）への明記は、この改訂に入れていない。
- v3 r1（2026-12-12、#8541 D-4、#8552）：FR-004・FR-007・FR-008 の候補の意味と全候補が利用できない場合を確定した。
- v4 r1（2026-12-24、#4777）意味変更。`prefer_for` による選択と設定画面の候補欄を廃止した（US-5・FR-004・FR-010・AC-002・AC-010・AC-017）。保存済みの値はエラーにせず無視する。
- v5 r1（2026-12-25、#4777、#4922）：意味変更。撤去した使用率のしきい値と `prefer_for` が残っていた FR-002・FR-006・FR-009・FR-011 と AC-003・AC-007・AC-009・AC-014 に、廃止された部分を明記した。元の文面は変えていない。
- v6 r1（2026-12-25、#8526）：意味変更。FR-003 に、動かす場所の 3 つの値をひと組で引き継ぐことを足した。
- v7 r1（2026-12-26、#8149）：意味変更。候補の一覧から選ぶ形に、launch-resolver の FR-019 への置き換えを明記した。文面は変えていない。
- v8 r1（2026-12-26、#8526）：意味変更。#4908 追補の C（戻る時刻の無い上限は時間では試さない）を、後の決定 specs/core/scheduler.md FR-044 に合わせ、使える候補が残っていないときだけ間隔を延ばして試し直す形に置き換えた。
- v10 r1（2026-12-29）：意味変更。上限で止まった課題の claim を解放する時を、止まった時から、新しく始める直前に直した（FR-008）。止まった時に解放すると、枠が戻って同じ担当が続く時に claim が無く、別のホストが同じ課題を始められた。
- v9 r1（2026-12-29）：意味変更。上限で止まった課題の claim を解放することを FR-008 に足した。前は、別のツールへ移る時に、自分の claim の期限（30 分）まで始まらなかった。
