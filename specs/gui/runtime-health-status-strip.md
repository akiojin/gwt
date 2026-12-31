---
id: runtime-health-status-strip
title: Runtime Health Status Strip — gwt/gwtd CPU/RSS KPI
area: gui
version: 2
revision: 1
status: current
depends_on: []
issues:
  - 3107
supersedes_issues:
  - 3107
---

# Runtime Health Status Strip — gwt/gwtd CPU/RSS KPI

> 転記注記：出典は Issue #3107 のコメントに格納された SPEC 本体（`artifact:spec`、コメント ID 4752777208、2026-06-19。データモデルは同日コメント ID 4752777643、イベント契約は本文の contracts 節。2026-08-29 Amendment を含む）。原典に ID 付きの受け入れ基準はないため、受け入れシナリオ 1〜11 を AC-001〜AC-011 へ、Amendment のシナリオ 12〜15 を AC-012〜AC-015 へ、成功基準（基底 13 件＋Amendment 4 件）を AC-016〜AC-032 へ対応づけた。FR-001〜FR-017 と Amendment の FR-018〜FR-022 は原典 ID を保持する。原典に独立の非機能要件の節はないため、非機能要件は「なし」と明記する（severity しきい値は FR-005 が保持する）。原典の plan / tasks / research / quickstart 節は転記対象外だが、イベント契約とデータモデルの要約は設計節へ収めた。data-model の不変条件と FR-003 の差異は差異注記として記録し、本文は原文どおり転記した。本 SPEC は 2026-06-20 に完全検証マトリクス green で Done クローズされた。

## 目的と対象範囲

gwt の GUI は複数の terminal pane、agent process、index runner、gwtd 連携を同じ作業体験の中で扱う。端末が重いとき、ユーザーは「どの agent が詰まっているか」だけでなく、現在開いている gwt runtime 自体が CPU、RSS、child process、WebSocket queue のどこで負荷を持っているかを即座に知る必要がある。

既存の status strip には ONLINE、ACTIVE、IDLE、BLOCKED、WORK、USAGE などの運用状態があるが、端末性能に直接効く runtime health は見えない。Provider Usage は token/rate limit の話であり、端末の CPU/RSS や queue pressure とは別の KPI である。

過去 memory では、CPU% だけでは GUI hot path の同期 process spawn や power 問題を見落とすこと、startup CPU / power では process count と payload size も合わせて見ることが再発防止策として記録されている。したがって v1 は CPU/RSS の合算値だけでなく、runner count、child process detail、WebSocket queue/drop の軽量 indicator も同じ runtime health snapshot に含める。

sysinfo 0.38.4 は CPU 計測が差分ベースであり、正確な process CPU には同一 `System` instance の継続利用と refresh 間隔が必要である。v1 の poller は status strip 用の軽量 sampling とし、GUI client が接続している間だけ 5 秒間隔で動作する。

2026-08-29 Amendment：Issue #3775 の調査で、sysinfo の process CPU は 1 logical CPU を 100% とするため multi-core host では 100% を超え得る一方、合算 CPU と severity も同じ core-relative 合算値を使っていることを確認した。合算 PERF と severity の CPU 入力だけを、選択 runtime process の raw CPU 合計を logical CPU 数で除算した host-share へ変更し、0〜100% に制限する。process detail row は診断用途として従来どおり 1 core = 100% の core-relative 値を維持する。

## 対象外

原典の Out of Scope (v1) をそのまま保持する：

- Settings 画面の toggle や user-configurable thresholds。
- gwt/gwtd/runner tree の外にある任意 host process の横断 monitoring。
- OS ごとの power / energy impact 推定。
- 5 秒ごとの log file scan や trace file parsing。
- runtime daemon が親子関係で確認できない場合の daemon ownership 推定。
- gwt/gwtd の process tree に属さない独立 Codex / Claude Code / external tool process の端末全体 monitoring。
- Docker container 内部の process CPU/RSS attribution を `docker stats` / `docker top` 等で取得して host-side runtime health に統合すること。
- metrics の永続保存、履歴 graph、外部 observability export。
- `PERF` detail の sort mode preference を session / settings に永続化すること。

Amendment の範囲外：process row の host-share 化、threshold 設定 UI、履歴 graph。

## 用語

- **Runtime Health**: 現在の gwt GUI runtime が端末性能に与える負荷を表す CPU/RSS/process/queue の snapshot。
- **Runtime Boundary**: ホスト上で起動している `gwt` process、daemon/service として独立起動している `gwtd` process、gwt/gwtd が利用する runner process を runtime seed として扱い、その子孫まで含める範囲。Codex / Claude Code は選択済み gwt/gwtd/runner process の descendant の場合だけ process detail に含め、gwt/gwtd/runner tree の外で独立して動く Agent process は含めない。
- **Docker Host Representative**: Docker 経由で gwt-managed agent を起動している場合に、host 側で観測できる PTY / `docker` / `docker-compose` / `com.docker.cli` process を focus 可能な代表 process row として扱うもの。container 内 PID が host process tree に現れない場合、v1 は container 内部の CPU/RSS を host process metrics として推測しない。
- **Status Strip PERF Cell**: status strip に追加する compact な runtime health 表示セル。通常時は `WARN 42% 768M` のように severity / CPU / memory を短く表示する。
- **Structured Runtime Detail**: `PERF` cell の hover/focus で出す診断 popover。summary / queue / scrollable runtime process list を分離し、process row を role / name / pid / CPU / memory の列として読めるようにする。
- **Runtime Process Group**: Codex / Claude Code / Docker などが launcher wrapper と native child process の親子で起動している場合に、ユーザーが見る agent 数と一致するよう frontend detail 上で 1 行へ集約する表示単位。group row は CPU/RSS を合算し、`codex (2 proc)` のように process 数を明示する。
- **Runtime Process Pressure**: Structured Runtime Detail でユーザーが最初に見る原因候補の優先度。CPU spike と memory-heavy process の両方を拾う frontend-only の表示順であり、backend payload の wire order は変更しない。
- **Focusable Runtime Process Row**: Structured Runtime Detail のうち、現在の gwt window / PTY に対応付けられる process row。クリックまたは keyboard activation で既存の `focus_window` 経路を使い、該当 window にフォーカスする。process 停止や kill は行わない。
- **Runtime Health Snapshot**: backend から frontend へ送る idempotent latest-wins event payload。合算 CPU/RSS、process detail、runner count、queue/drop indicator、severity を含む。
- **Sustained Severity**: 1 回の spike ではなく、連続 sample でしきい値を超えたときだけ WARN/HOT と扱う severity 判定。
- **Queue Pressure**: WebSocket client queue の pending entries、dirty panes、dropped lossy event が示す UI delivery 側の詰まり。
- **Aggregate Runtime CPU**（Amendment 追補）：選択 runtime process の CPU 合計を host の logical CPU 数で正規化した host-share。表示・severity とも 0〜100%。
- **Process CPU**（Amendment 追補）：個別 process の core-relative CPU。1 logical CPU を完全利用すると 100% で、multi-thread process は 100% を超え得る。
- **CPU Basis Disclosure**（Amendment 追補）：Aggregate Runtime CPU と Process CPU の単位差を PERF の tooltip / focus detail / accessible label から確認できる説明。

## 振る舞い

gwt を使って複数 agent や terminal を動かしているユーザーとして、端末が重くなった瞬間に status strip だけで現在の gwt runtime の CPU/RSS と負荷の種類を把握し、hover detail でどの process や queue が原因候補かを確認したい。

1. **Compact KPI display**: Given GUI WebSocket client が接続されている状態で runtime health sample が生成される、When frontend が `runtime_health` event を受け取る、Then status strip に `PERF` cell が表示され、CPU% と memory が compact に更新される。
2. **Runtime boundary**: Given 複数の gwt が同時に起動し、gwtd が daemon/service として gwt とは独立に動き、runner が gwt/gwtd の補助 process として動いていて、別の terminal で独立した Codex / Claude Code が動いている、When runtime health poller が process を集計する、Then 全 gwt、daemon/service gwtd、runner とその子孫だけを合算し、gwt/gwtd/runner tree の外にある独立 Agent process とその子孫は除外する。
3. **Sustained severity**: Given CPU または RSS が一時的に 1 sample だけしきい値を超える、When 連続 3 sample には達しない、Then status strip は WARN/HOT に昇格せず、短期 spike として軽く扱う。
4. **Hover detail**: Given runtime health snapshot に複数 process と queue indicator が含まれる、When ユーザーが `PERF` cell に hover または focus する、Then process 別 CPU/RSS、runner count、queue/drop 状態が確認できる。
5. **Client-gated polling**: Given GUI WebSocket client が接続されていない、When poller の tick が来る、Then poller は expensive refresh と event dispatch を行わない。
6. **Latest-wins delivery**: Given runtime health event が短時間に複数生成される、When WebSocket queue が coalescing する、Then frontend には最新 snapshot だけが残り、古い runtime health snapshot は捨てられる。
7. **Readable performance diagnosis**: Given runtime health が WARN/HOT の状態で複数 process を含む、When ユーザーが status strip と detail を見る、Then compact cell は severity / CPU / memory を短く表示し、detail は summary、queue、scrollable process rows を構造化して表示し、CPU が高い row と Agent/Docker row を視覚的に識別できるため、原因候補を生ログ風テキストより速く読み取れる。
8. **Focusable agent process row**: Given `PERF` detail に gwt-managed agent process row が表示され、その process が現在の gwt window / PTY に対応付けられる、When ユーザーがその row をクリックする、Then 既存の `focus_window` 経路で該当 window にフォーカスし、process 停止や kill などの破壊的操作は実行しない。
9. **Docker-launched agent focus**: Given gwt-managed agent が Docker 経由で起動し、container 内 process が host process tree に直接現れない、When `PERF` detail を表示する、Then host 側の PTY / Docker representative row が focus target を持つ場合は低 CPU でも scrollable detail に表示されクリック可能であり、container 内部 CPU/RSS は host process metrics として推測表示しない。
10. **Agent process grouping**: Given Codex / Claude Code が `node .../.bin/<agent>` launcher と native child process の親子で起動している、When `PERF` detail を表示する、Then frontend は同一 role の親子 process を 1 つの Runtime Process Group row として表示し、CPU/RSS を合算して process 数を明示するため、5 つの Codex agent が 10 個起動しているようには見えない。
11. **Heavy process discovery sort**: Given `PERF` detail に CPU-heavy process と memory-heavy process が混在する、When detail を表示する、Then 初期表示は CPU と memory の両方を考慮した `Load` 順で原因候補を並べ、ユーザーは `CPU` または `Mem` sort に切り替えて単一 metric の降順でも確認できる。
12. **Aggregate normalization**（Amendment）：Given 選択 runtime process の raw CPU 合計が 8 logical CPU host で 400% である、When runtime health snapshot を生成する、Then aggregate CPU は 50% になり、severity も 50% を入力として判定する。
13. **Aggregate upper bound**（Amendment）：Given raw CPU 合計が logical CPU capacity を超える sample または legacy payload がある、When aggregate PERF を生成または表示する、Then aggregate CPU は 100% を超えて表示されない。
14. **Process diagnostic continuity**（Amendment）：Given process row が 1 logical CPU を完全利用する、When PERF detail を表示する、Then process CPU は 100% と表示し、multi-thread process の core-relative 値は 100% を超え得る。
15. **CPU basis disclosure**（Amendment）：Given ユーザーが PERF cell を hover または focus する、When tooltip / detail / accessible label を確認する、Then aggregate は logical-core-normalized host share、process row は 1 core = 100% であることが英語で確認できる。

## 機能要件

- **FR-001**: backend は `runtime_health` event を `IdempotentLatest` かつ `LatestWins` の delivery policy で定義し、frontend coalescing 対象に含めなければならない。
- **FR-002**: backend は GUI WebSocket client が存在する場合だけ 5 秒間隔で runtime health を sampling し、client 不在時は expensive process refresh と dispatch を抑止しなければならない。
- **FR-003**: runtime health sampling はホスト上で起動している `gwt` process、daemon/service として独立起動している `gwtd` process、gwt/gwtd が利用する runner を runtime seed として含め、その子孫 process も合算しなければならない。Codex / Claude Code は選択済み gwt/gwtd/runner process の子孫である場合だけ含め、gwt/gwtd/runner tree の外にある独立 Agent process は含めてはならない。
- **FR-004**: runtime health snapshot は合算 CPU%、合算 RSS、process count、runner count、queue pressure、severity、process detail を含めなければならない。
- **FR-005**: severity は CPU WARN 50%、CPU HOT 100%、RSS WARN 1 GiB、RSS HOT 2 GiB を既定値とし、WARN/HOT 昇格は 3 連続 sample 以上の sustained condition に限定しなければならない。
- **FR-006**: frontend は status strip に `PERF` cell を追加し、`runtime_health` event から CPU% と memory を compact に表示しなければならない。
- **FR-007**: frontend は `PERF` cell の hover/focus detail で process 別 CPU/RSS、runner count、queue/drop indicator を表示しなければならない。詳細は、cell を押しても開く（指で使う画面には hover が無い。v2）。
- **FR-008**: v1 は log file を 5 秒ごとに scan してはならず、in-memory queue/process stats と sysinfo process refresh に限定しなければならない。
- **FR-009**: runtime health payload と UI は不完全な process 情報や初回 CPU warmup sample でも壊れず、unknown / warming 状態を表示できなければならない。
- **FR-010**: `PERF` compact cell は `HOT 108% 8.6G` のように severity を先頭に置き、CPU と memory を label なしで短く表示しなければならない。
- **FR-011**: hover/focus detail は summary chips、queue indicator、scrollable process rows を視覚的に分離し、process rows は role / name / pid / CPU / memory を列として読める構造にしなければならない。
- **FR-012**: runtime health UI は診断専用とし、process 停止、kill、production GWT.app 制御などの破壊的操作導線を追加してはならない。
- **FR-013**: backend は現在の gwt window / PTY に対応付けられる runtime health process row にだけ focus target を付与しなければならない。frontend は focus target を持つ row だけを click / keyboard activation 可能にし、既存の `focus_window` 経路へ渡さなければならない。
- **FR-014**: backend は Docker 経由で起動した gwt-managed agent について、host 側の PTY / Docker representative process row を focus 可能な診断行として保持しなければならない。container 内部 CPU/RSS は host process metrics として推測してはならない。
- **FR-015**: backend は選択済みの gwt/gwtd/runner runtime boundary process detail を診断目的の上位件数で切り捨ててはならず、CPU 降順で frontend に渡さなければならない。frontend は row 数が多い場合に `PERF` detail 内で scroll 可能にし、backend-provided process rows を TOP10 などの固定上限で隠してはならない。
- **FR-016**: frontend は Codex / Claude Code / Docker の同一 role 親子 process を Runtime Process Group として 1 行に集約し、group row の CPU/RSS は member process の合算値を表示し、process 数を `(<n> proc)` として明示しなければならない。focus target を持つ member が含まれる場合、group row は既存の `focus_window` 経路で focus 可能でなければならない。
- **FR-017**: frontend は `PERF` detail の表示順を `Load` / `CPU` / `Mem` で切り替え可能にしなければならない。初期表示は `Load` とし、`Load` は CPU percent と RSS-like memory bytes の両方を正規化した Runtime Process Pressure の降順でなければならない。sort mode は v1 では永続化せず、detail 内に現在の sort mode を明示しなければならない。
- **FR-018**（Amendment）：backend は Aggregate Runtime CPU を raw selected-process CPU 合計 ÷ logical CPU 数で算出し、0〜100% に制限しなければならない。
- **FR-019**（Amendment）：sustained severity の CPU 判定は FR-018 の Aggregate Runtime CPU を使用しなければならない。既存 WARN 50% / HOT 100% は host-share threshold として再定義する。
- **FR-020**（Amendment）：process detail の CPU 値は 1 core = 100% の core-relative contract を維持し、aggregate normalization を適用してはならない。
- **FR-021**（Amendment）：frontend は aggregate CPU に 0〜100% の防御的上限を適用し、tooltip / focus detail / accessible label で aggregate と process detail の単位差を明示しなければならない。
- **FR-022**（Amendment）：logical CPU 数を取得できない、または 0 と評価された場合も denominator は最低 1 とし、aggregate display は 0〜100% を維持しなければならない。

差異注記（data-model と FR-003 の境界定義）：原典 data-model（コメント ID 4752777643）の `RuntimeHealthProcess` の不変条件は「A process is included only when it is the current process or its parent chain reaches the current process」と、包含範囲を現在のプロセスへの親チェーンに限定していた。この定義は FR-003 / 受け入れシナリオ 2（US6 multi-gwt visibility）の「全 gwt プロセスを runtime seed とする」契約で置き換え済みであり、現行の正本は FR-003 側である。

## 受け入れ基準

- **AC-001**: 受け入れシナリオ 1（Compact KPI display）の期待結果を満たす。
- **AC-002**: 受け入れシナリオ 2（Runtime boundary）の期待結果を満たす。
- **AC-003**: 受け入れシナリオ 3（Sustained severity）の期待結果を満たす。
- **AC-004**: 受け入れシナリオ 4（Hover detail）の期待結果を満たす。
- **AC-005**: 受け入れシナリオ 5（Client-gated polling）の期待結果を満たす。
- **AC-006**: 受け入れシナリオ 6（Latest-wins delivery）の期待結果を満たす。
- **AC-007**: 受け入れシナリオ 7（Readable performance diagnosis）の期待結果を満たす。
- **AC-008**: 受け入れシナリオ 8（Focusable agent process row）の期待結果を満たす。
- **AC-009**: 受け入れシナリオ 9（Docker-launched agent focus）の期待結果を満たす。
- **AC-010**: 受け入れシナリオ 10（Agent process grouping）の期待結果を満たす。
- **AC-011**: 受け入れシナリオ 11（Heavy process discovery sort）の期待結果を満たす。
- **AC-012**: 受け入れシナリオ 12（Aggregate normalization、Amendment）の期待結果を満たす。
- **AC-013**: 受け入れシナリオ 13（Aggregate upper bound、Amendment）の期待結果を満たす。
- **AC-014**: 受け入れシナリオ 14（Process diagnostic continuity、Amendment）の期待結果を満たす。
- **AC-015**: 受け入れシナリオ 15（CPU basis disclosure、Amendment）の期待結果を満たす。
- **AC-016**: `cargo test -p gwt runtime_health --all-features` が成功する（原典 成功基準）。
- **AC-017**: `cargo test -p gwt embedded_server::tests::client_hub_health_stats --all-features` または同等の queue stats test が成功する（原典 成功基準）。
- **AC-018**: frontend test runner で `runtime_health` status strip update と coalescing の test が成功する（原典 成功基準）。
- **AC-019**: frontend test runner で severity-first compact display と structured hover/focus detail の test が成功する（原典 成功基準）。
- **AC-020**: frontend test runner で focus target 付き process row の click が既存 window focus callback を呼び、focus target のない row は clickable にならないことを確認できる（原典 成功基準）。
- **AC-021**: frontend test runner で `PERF` detail が 10 件を超える backend-provided process rows を scrollable list として全件 render し、CPU が高い Agent row と focus target 付き row を識別できることを確認できる（原典 成功基準）。
- **AC-022**: frontend test runner で Codex launcher/native child process pair が 1 つの Runtime Process Group row として表示され、CPU/RSS 合算値と focus callback が維持されることを確認できる（原典 成功基準）。
- **AC-023**: frontend test runner で `PERF` detail の初期 `Load` sort が CPU-heavy と memory-heavy の両方を上位に出し、`CPU` / `Mem` sort 切替が表示順と sort label を更新することを確認できる（原典 成功基準）。
- **AC-024**: Rust test で runtime boundary に含まれる選択済み process detail が切り捨てられず、低 CPU の Docker host representative row も focus target 付きで残ることを確認できる（原典 成功基準）。
- **AC-025**: `cargo fmt` が差分なしで成功する（原典 成功基準）。
- **AC-026**: `cargo clippy --all-targets --all-features -- -D warnings` が成功する（原典 成功基準）。
- **AC-027**: GUI を起動し、status strip の `PERF` cell が CPU/RSS を表示し、hover/focus detail が確認できる（原典 成功基準）。
- **AC-028**: GUI を起動し、`PERF` detail の gwt-managed agent process row をクリックすると該当 agent window にフォーカスする（原典 成功基準）。
- **AC-029**: Rust test で raw 400% / 8 logical CPUs が aggregate 50%、raw capacity 超過が 100% clamp、process 不在が unknown を維持する（Amendment 成功基準）。
- **AC-030**: Frontend contract test で legacy aggregate 501.2% が compact/detail とも 100% になり、CPU basis disclosure が title / detail / aria-label に現れる（Amendment 成功基準）。
- **AC-031**: Process row の 1 core = 100% contract、grouping、Load / CPU / Mem sort の既存挙動が維持される（Amendment 成功基準）。
- **AC-032**: 隔離された実 Chromium で dark / light 両テーマの PERF compact/detail、hover/focus、console/page error が確認される（Amendment 成功基準）。

## 非機能要件

なし（原典に独立の非機能要件の節はない。severity しきい値は FR-005、Amendment で host-share として再定義された）。

## 依存仕様

なし。その他の参照（front matter の depends_on には入れない）：provider-usage-rate-limits（#2970、隣接する status strip KPI）、runtime-daemon（#2077、runtime daemon 側の所有推定は本仕様の対象外）、server-url-surface（#2785）、error-bus（#1924）、Issue #3775（Amendment の出自）、SPEC #3700（未転記。Runtime Health snapshot の再利用時に Amendment の単位定義を参照する）。

## 設計

### runtime_health イベント契約（原典 contracts 節の要約）

- Producer: `runtime_health_poller`（`crates/gwt`）。Delivery layer: `BackendEvent` の serialization と WebSocket client queues。Consumer: frontend socket dispatcher と `operator-shell`。
- Event kind: `runtime_health`。Delivery class: idempotent latest state。Coalescing rule: 複数の `runtime_health` event が queue された場合、最新が勝つ。Persistence: なし。
- Snapshot fields: `generated_at`（backend timestamp）、`state`（`warming` / `ok` / `warn` / `hot`）、`cpu_percent`（nullable number）、`memory_bytes`、`process_count`、`runner_count`、`queue`（client count、queued entries、dirty panes、dropped lossy total / delta、dead client count）、`processes`（pid、optional parent pid、role、name、optional CPU percent、memory bytes のリスト）。
- Preconditions: poller は GUI WebSocket client が 1 つ以上接続している場合だけ sampling する。CPU refresh は保持した poller state を使い、初回 sample は warming になり得る。
- Postconditions: frontend は追加データを要求せず単一 snapshot から status strip を更新できる。欠けた optional CPU 値で rendering が壊れてはならない。delivery は古い snapshot を落としてよいが最新は保持しなければならない。
- Error cases: refresh 中に消えた process は snapshot から省略され得る。process data が無い場合も snapshot は有効で `process_count` は 0、`state` は warming または ok。queue stats がテストで利用できない場合、0 値は有効な既定値。
- Versioning: optional field の追加は後方互換。既存 field 名と event kind は frontend 互換のため安定でなければならない。Amendment により wire field 名は変更せず、aggregate `cpu_percent` の意味だけを host share へ訂正し、process `cpu_percent` は core-relative のまま維持する。

### データモデル（原典 data-model の要約）

- **RuntimeHealthSnapshot**: `generated_at`（RFC3339 timestamp）、`state`、`cpu_percent`（optional）、`memory_bytes`、`process_count`、`runner_count`、`queue`（RuntimeHealthQueue）、`processes`（RuntimeHealthProcess のリスト、backend transport では CPU 降順→memory 順。frontend 表示順は Load / CPU / Mem で再ソート可）。Lifecycle: client 接続中の各 poller tick で生成され、latest-wins で配送され、永続化されない。不変条件：`process_count` は合計に含まれる選択 process 数と等しい、`runner_count` は `process_count` 以下、未知の CPU は文字列ではなく absent/nullable、`state` は sustained threshold sample の後にだけ warn / hot へ昇格する、frontend の `Load` sort は表示専用で backend snapshot を変更・永続化しない。
- **RuntimeProcessPressure**: `sort_mode`（`load` / `cpu` / `mem`、frontend-only）、`load_score`。Lifecycle: PERF detail の render のたびに現在の行から計算され、WebSocket へ送られず永続化されない。不変条件：`load` は CPU percent と RSS-like memory bytes の両方を使う降順、`cpu` は CPU 降順、`mem` は memory 降順。Runtime Process Group 行は member の合算後に全モードへ参加する。
- **RuntimeHealthProcess**: `pid`、`parent_pid`（optional）、`role`（`gwt` / `gwtd` / `runner` / `child`）、`name`、`cpu_percent`（optional）、`memory_bytes`。Lifecycle: 各 sampling tick で sysinfo から導出され、保存されない。不変条件：現在の gwt process は sysinfo から見える限り常に含まれる。包含範囲の不変条件は FR-003 により置き換え済み（差異注記を参照）。Role 分類は表示メタデータであり、runtime の所有は名前ではなく boundary 選択で決まる。
- **RuntimeHealthQueue**: `client_count`、`queued_entries`、`dirty_panes`、`dropped_lossy`、`dropped_lossy_delta`、`dead_clients`。Lifecycle: sampling 時に ClientHub から読み取り、永続化されない。不変条件：queue stats は read-only snapshot で queue 内容を変更しない。`dropped_lossy_delta` は ClientHub ではなく poller state で計算する。

## 変更履歴

- v1（2026-12-04、#8148）：Issue #3107 から転記。受け入れシナリオ・成功基準へ AC 番号を付番した。
- v2 r1（2026-12-26、#7007）：意味変更。負荷の詳細は、押しても開くことを足した（FR-007）。
