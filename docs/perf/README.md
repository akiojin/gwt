# 性能改善の完了契約

gwt 自身の体感経路を速くする改善作業の完了条件と、計測を追加するときの
自己劣化検証の手順、横断原因の集約、PM による定期見直しをまとめる。
SPEC #3820 の AC-5（FR-005）、AC-6（FR-007）、AC-7（FR-008）と FR-010 の
正本であり、`docs/perf/issue-*` には各改善 Issue の計測証跡を置く。

- 体感経路の一覧（経路・起点・終点・現在値・バジェット・担当 Issue）は
  SPEC #3820 の `inventory` section を参照する。
- 常時計測基盤、バジェット値、violation 検出は SPEC #3700 が所有する。
  バジェットの正本は `crates/gwt/src/perf/route.rs`（`PerfRoute::budget_ms`）と
  `crates/gwt/src/perf/budget.rs` であり、本書は値を複製しない。

## 1. 改善 Issue の完了条件テンプレート

体感経路の所要時間や外部 API 消費量を減らすことを目的とする Issue（以下「改善 Issue」）は、
受け入れ基準に次の 3 項目を必ず含める。Issue 登録時に欠けていれば追記してから実装に入る。

```markdown
- [ ] AC-n: 改善前後の実測値を提示する。対象経路 <経路 ID / 名前> の
  起点 <操作> から終点 <画面反映などの条件> までを、同じ fixture・host・負荷で
  改善前（control）と改善後（treatment）の両方について測り、下表を Issue と PR に記録する。
- [ ] AC-n+1: バジェットを達成する。改善後の p95 が #3700 のバジェット
  <`PerfRoute::<Route>` の budget_ms または #3700 で追加された値> 以下である。
  外部 API を消費する経路は、1 回の操作あたりの消費量（GraphQL point、REST call、
  子プロセス起動数など）も予算以下である。
- [ ] AC-n+2: 回帰を防ぐ。バジェットを満たした経路に CI の perf 回帰テストを追加し、
  意図的に劣化させた実装で RED になることを確認した結果を記録する。
```

実測値の表は次の列を持つ。

| 条件 | 対象 SHA / version | host・OS | fixture・負荷 | n | p50 ms | p95 ms | 最悪 ms | 成功/失敗の内訳 | 外部 API 消費量 |
|---|---|---|---|---:|---:|---:|---:|---|---|
| control | | | | | | | | | |
| treatment | | | | | | | | | |

### 完了と見なさない条件

次のいずれかに当てはまる改善は完了と見なさない。該当する AC をチェックせず、
Issue を close せず、PR 本文には「未達」または「未測定（理由）」と書く。

- 改善前または改善後の実測値が無い。改善前の値を測らずに着手した場合も含む（FR-004）。
- 改善後の p95 がバジェットを超えている。平均値や単発の最良値だけで達成を主張している。
- 測定の起点・終点が経路の定義と違う。例: handler の所要時間を描画 frame の値として扱う、
  Monitor status API の所要時間を scan 全体の値として扱う。
- control と treatment で fixture、host、負荷、binary の出自が揃っていない。
- バジェットが #3700 に存在しない。この場合は Issue や本書で独自の値を決めず、
  PM に #3700 へのバジェット追加を依頼し、バジェット達成の AC は未チェックのまま残す。

改善の source だけを先に配送することはできる。その場合も上の AC が揃うまで Issue は open のまま残す。

## 2. 計測を追加するときの自己劣化検証

Issue #3264 では、監視処理そのものが GUI event loop を飽和させた。
新しい route・phase・metric・probe を追加する変更は、計測が経路を遅くしていないことを次の手順で確かめる。

### 現在の収集器の前提

- `crate::perf` の記録関数（`record_route` / `record_route_phase` / `record_route_metric` /
  `record_operation` / `RouteTimer` / `RoutePhaseClock`）は fail-open で、
  `[perf] enabled = false` で無効になる。
- self-budget governor（`crates/gwt/src/perf/self_budget.rs`、既定 CPU 1%）は
  サンプルを間引くだけで、記録 1 回のコストは下げない。
- 記録 1 回ごとに、process 全体で共有する Mutex を取得し、日次 JSONL へ呼び出し元の thread で同期的に追記する。
- 収集器自身のコストは `crates/gwt/tests/perf_regression_test.rs` が CI で検証している。
  呼び出し箇所の頻度と配置はこの test では検出できないため、下の手順で確かめる。

### 手順

1. **配置を確認する。** 記録は経路の境界または phase の区切りで、ユーザー操作 1 回につき
   定数回に収める。frame ごと、PTY 出力の chunk ごと、byte・行・Work 行ごとの loop の中に置かない。
2. **計測のための追加処理を GUI thread に置かない。** 記録関数の呼び出し以外に、
   計測目的の同期 I/O、Git / gh の起動、lock 待ち、timer thread を GUI event loop に追加しない。
   I/O を伴う probe は worker で行い、結果だけを記録する。独自のログファイルや集計 thread は作らず、
   `crate::perf` を経由する。
3. **待機中の記録量を確認する。** 操作をしていない状態で 5 分以上動かし、
   追加した target のサンプルが増えないことを `perf.summary` で確認する。
   周期処理を計測する場合は、増加数が周期回数と一致し、時間や画面更新回数に比例して増えないことを確認する。
4. **対照測定をする。** 同じ binary・fixture・host で、`[perf] enabled = false`（control）と
   `true`（treatment）を各 5 回以上実行し、対象経路の所要時間を perf log の外側から測る
   （headed E2E の timing、既存の nightly fixture など）。control では perf log が出力されないので、
   計測対象自身の記録は比較に使えない。
5. **判定する。** treatment の p95 が control の最悪値以下であれば合格とする。
   超えた場合は記録の頻度か配置を直し、手順 3〜4 をやり直す。同じ条件で再現した超過を
   ばらつきとして扱って配送しない。
6. **記録する。** 手順 3〜5 の条件、n、p50 / p95 / 最悪値、待機中のサンプル増加数を PR 本文に記録する。
   既存の記録関数を同じ頻度で呼ぶだけの変更（例: 既存 route への phase 追加）は手順 4〜5 を省略できるが、
   省略した理由を PR 本文に書く。

## 3. 横断原因の集約

複数の体感経路を同時に遅くしている技術的原因（横断原因）は、症状側の Issue を 1 件ずつ閉じても残る。
SPEC #3820 の inventory を原因軸で読み直し、次の手順で原因側の Issue に集約する（FR-007 / AC-6）。

### 横断原因と認める条件

次をすべて満たすものだけを横断原因とする。満たさない候補は inventory に「未証明」として残し、Issue にしない。

1. inventory の 3 経路以上の計測区間に、その処理が同期的に含まれることをコード（ファイルと行）で示せる。
   非同期の後続処理や、計測区間の外にある処理は数えない。
2. 各経路の値がバジェットを超えている、または予算未定義で判定できない。
   予算内の経路だけで 3 経路を数えない。
3. 時間の配分を phase の実測で示せない場合は、原因の推定であることを Issue に明記し、
   最初の受け入れ基準を「phase 計測を追加して配分を実測する」にする。

### 起票と紐づけ

- 原因側の Issue（以下「横断原因 Issue」）には、原因の説明、該当経路の ID、
  コード上の根拠、上の条件 3 の扱い、本書 §1 の完了条件を含める。
- 症状側の Issue は横断原因 Issue の子として、相互参照で紐づける。横断原因 Issue の本文に
  子 Issue の一覧（経路 ID 付き）を置き、症状側の Issue には `Parent: #<横断原因 Issue>` のコメントを付ける。
  症状側の担当が無い経路は、
  バジェット超過なら §1 に従って起票してから紐づける。予算未定義で判定できない経路は、
  横断原因 Issue の本文に経路 ID を列挙しておき、予算が定義されて超過と判定された時点で起票して紐づける。
- 症状側の Issue を close しても、横断原因 Issue は close しない。横断原因 Issue は、
  紐づいた全経路で改善前後の実測とバジェット達成を確認してから close する。
- 原因が backend の actor 監督構造・資源ライフサイクルにある場合は SPEC #3760 を所有者とし、
  横断原因 Issue から参照する。経路と数値は SPEC #3820 の inventory に残す。
- 判定結果（認めた原因と、認めなかった候補とその理由）は inventory の該当節に記録する。

## 4. PM による定期見直し

PM は inventory と実環境の violation を定期的に見直し、バジェット未達の経路に担当 Issue と
実行順を与える（FR-010）。周期と読み取り方は、生成される `gwt-pm` スキルの
「Performance budget review」が定める（常駐開始時と、その後は 24 時間に 1 回以上）。
本節はこのリポジトリでの手順を定める。violation から Issue を自動で起票する仕組みは無く
（SPEC #3700 FR-011）、起票するかどうかは PM が判断する。

### 入力

- `perf.summary`（`stream` に `ui`、`since` に前回の見直し時刻）。target ごとの
  件数、p50、p95、最悪値、violation 件数、超過判定が 1 行ずつ得られる。
- SPEC #3820 の `inventory` section。経路 ID と `route:` target の対応、バジェット、担当 Issue、状態を持つ。
- 掘り下げが必要な target だけ、`perf.violations` に `target` を指定して読む。
  指定なしの `perf.violations` は期間内の全記録を返すので、定期の読み取りには使わない。

### 手順

1. `perf.summary` の `route:` 行を inventory の経路 ID に対応づける。inventory に無い target は、
   経路の追加候補として inventory に行を起こす。
2. violation が 1 件以上ある行と、超過判定が真の行を、今回の対象とする。
   `missing_routes` と旧検知器のサンプル数は「未測定」として記録し、予算内とは扱わない。
3. 対象の経路ごとに、open の担当 Issue を検索する。
   - 担当がある場合は、数値が前回の記録から大きく変わったときだけ、下の証跡をコメントで追記する。
   - 担当が無い場合は、経路ごとに 1 件を起票する。violation の記録 1 件ごとには起票しない。
     本文に下の証跡と「violation 起点」であることを書き、受け入れ基準に §1 の 3 項目を入れる。
     起票したら inventory の担当 Issue 列を更新する。
4. 3 経路以上が同じ原因で超過している場合は、§3 に従って横断原因 Issue に集約する。
5. 実行順へ反映する。担当 Issue が open で、queue にも実行中にも無い経路は未着手として扱い、
   Issues の priority order に載せる。横断原因 Issue がある経路は、原因側を症状側より先に置く。
   載せない場合は、理由（依存する Issue、バジェット未定義、オーナーの裁定待ち）を担当 Issue に書く。
   バジェットが #3700 に無い経路は、バジェットが定義されるまで超過と判定しない。
6. 見直しの結果を inventory に追記する。日付、対象期間、host、対象にした経路、
   起票または追記した Issue、queue への反映、未測定の経路を書く。

### violation 起点の Issue に書く証跡

| 項目 | 内容 |
|---|---|
| 経路 | inventory の経路 ID と `route:` target |
| 期間・host | `since` から見直し時刻まで、host と OS、gwt の version |
| 数値 | サンプル数、p50、p95、最悪値、バジェット、violation 件数 |
| 負荷 | 重い検証や多数の agent が同時に動いていたか |
| 起点 | ユーザーの報告ではなく、記録された violation を起点とすること |

負荷が高い host の値も violation として扱う。負荷によるばらつきとして除外する場合は、
負荷を下げた同じ host での実測を添える。

### PM 以外が超過を見つけた場合

実装 agent は Issue を起票しない。上の証跡を付けて Board で PM に提案し、PM が検索のうえ起票する。
