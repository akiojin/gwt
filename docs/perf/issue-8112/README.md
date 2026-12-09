# Issue #8112 計測証跡

ホスト共有の index heavy lease 待ち（横断原因）の計測証跡を置く。完了条件は
[`docs/perf/README.md`](../README.md) §1、計測追加の検証は同 §2 に従う。

## 1. 追加した phase（AC-1 の計測 source）

### lease 待ちの原因種別

index の heavy lease を取得する側は、最初に取得を断られた時点の保持者を ticket から 1 回だけ読み、
待ち時間をその種別に帰属させる。種別は ticket の priority と target から決まるため、
保持者が runner context を書く前でも判定できる。

| 種別 | 保持者 |
|---|---|
| `manual_rebuild` | 手動 rebuild（lease を譲らない） |
| `background_issue_index` | 背景の Issue index（`issues` scope または `index-issues` action） |
| `background_index` | それ以外の背景 index 構築 |
| `search` | 別の対話的な検索 |
| `other` | ticket が読めない保持者、verification、queue の順番待ちだけの場合 |

待ち時間全体は取得開始から 1 つの種別に計上する。途中で保持者が入れ替わっても分割しない。

### 記録先

| 経路 | target | 記録する条件 |
|---|---|---|
| P08 / P09 検索 | `phase:search.admission`（既存） | 検索 1 回につき 1 件 |
| P08 / P09 検索 | `phase:search.admission.<種別>` | 待たされた検索、または取得に失敗した検索だけ |
| P08 / P09 検索 | `phase:search.runner.verify_members` | runner が値を返した検索 1 回につき 1 件 |
| P11 / P12 index 構築 | `phase:gwtd:index.rebuild.<scope>.total` | rebuild 要求 1 回につき 1 件（失敗・coalesce を含む） |
| P11 / P12 index 構築 | `phase:gwtd:index.rebuild.<scope>.heavy_wait` | lease 取得 1 回につき 1 件 |
| P11 / P12 index 構築 | `phase:gwtd:index.rebuild.<scope>.heavy_wait.<種別>` | 待たされた取得、または失敗した取得だけ |

- `runner.verify_members` は `_verified_issue_members` の所要時間で、`runner.index_read` と
  `runner.query` に含まれる値の再掲である。合計に加算しない。
- `<scope>` は rebuild 対象の scope 名。P12（GitHub 同期）の同期 rebuild は `issues`、
  P11 は対象 scope ごとに分かれる。
- 背景 build は lease を譲るたびに取得し直すため、`heavy_wait` は 1 要求で複数件になる。
  件数は譲った回数に比例し、時間には比例しない。
- `gwt-core` の背景 Issue index（`index/runtime.rs`）自身の lease 待ちは記録しない。
  体感経路の計測区間に含まれないためである。待たせた側としては種別で識別される。

## 2. 実測

### 2.1 共有 perf log からの配分（計測入り build の導入前）

出所は macOS（Apple M5 Max）の共有 perf log、2026-11-21〜2026-12-05、gwtd 9.178.0〜9.181.4。
複数の process・version・負荷が混ざった値で、controlled baseline ではない。p50 / p95 は nearest-rank、
割合は期間内の合計値どうしの比である。

| target | n | 合計 s | p50 ms | p95 ms |
|---|---:|---:|---:|---:|
| `route:search`（P08） | 447 | 5672.3 | 10225.8 | 29007.1 |
| `route:search.warm`（P09） | 305 | 3141.6 | 9942.2 | 18349.0 |
| `phase:search.admission` | 447 | 1480.9 | 5.5 | 10043.4 |
| `phase:search.runner.query` | 305 | 2511.8 | 8420.0 | 13604.7 |
| `phase:search.runner.index_read` | 305 | 261.4 | 688.8 | 1931.9 |
| `phase:search.runner.model_load` | 305 | 537.2 | 0.0 | 6163.0 |
| `phase:search.runner.query_encode` | 305 | 19.8 | 32.8 | 182.4 |

| 経路 | 区間 | 割合 |
|---|---|---:|
| P08 `route:search` | lease 待ち（`search.admission`） | 26.1% |
| P08 `route:search` | `search.runner.query` | 44.3% |
| P09 `route:search.warm` | `search.runner.query` | 80.0% |

lease 待ちの内訳:

- 待ちが 1 秒以上の検索は 447 回中 174 回（合計 1474.6 秒）。うち 113 回が 10 秒の上限で失敗した。
  1 秒未満の 273 回の合計は 6.3 秒である。
- 待ち時間の 70.9% は、別の検索が lease を保持していた区間と重なる。待ちの 90% 以上が別の検索と重なるものが 106 回、
  10% 未満（検索以外の保持者）が 58 回、その中間が 10 回。
- 保持者は記録から推定した。lease を取得した検索の保持区間を `search.runner_transport` の終了時刻と所要時間から求め、
  待ちの区間との重なりを測った。perf log は検索を識別する ID を持たないため、
  種別ごとの値は `search.admission.<種別>` が記録され始めてから確定する。

P11 / P12（`index.rebuild.<scope>.*`）は未測定（計測入り build が導入されていないため）。

### 2.2 `search.runner.query` の内訳（合成 fixture）

実環境の Issue index（member 4093 件）と同じ件数の合成 fixture で、Issue scope の query 1 回
（`_query_active_layers`、`search.runner.query` に相当）を測った。Issue 本文の長さは実 cache の分布
（中央値 1.7KB、平均 2.9KB）に合わせた乱数、vector は 768 次元の fake embedding、fetch 件数は 30。
host は Apple M5 Max / macOS 27.2.1。query worker と同じく reader を保持した状態で、最初の 1 回を除いた値である。

control（`6a0c7bf712`）の 1 回の内訳（各 n=5、p50）:

| 処理 | p50 ms |
|---|---:|
| `_verified_issue_members`（member 4093 件の読み直し） | 163.7 |
| Chroma query: `ids`（全 member）と `where`（`record_kind`）の両方を指定 | 3981.4 |
| Chroma query: `ids` だけを指定 | 3.9 |
| Chroma query: `where` だけを指定 | 16.0 |

- `search.runner.query` の主因は member の読み直しではなく、`ids` と `where` を同時に指定した Chroma query である。
  `_verified_issue_members` が占める割合は 5.5%（n=30）だった。Issue 本文の仮説（member 読み直しが主因）は当たらない。
- `issues` と `specs` を両方引く検索はこの query を 2 回行う。2 回分の約 8 秒は、2.1 の `search.runner.query`
  p50（8420ms）と一致する。
- 検索 1 回が lease を 6〜10 秒保持するため、同時に来た検索が 10 秒の上限まで待って失敗する。
  2.1 の lease 待ちの 7 割はこの連鎖である。

### 2.3 修正と改善前後の値

`record_kind` の絞り込みを、検証済み member の metadata で行うようにした。Chroma には該当する種別の `ids` だけを渡し、
`where` を渡さない。member の検証（`_verified_issue_members` と件数の一致確認）は変えていない。

| 条件 | 対象 SHA / version | host・OS | fixture・負荷 | n | p50 ms | p95 ms | 最悪 ms | 成功/失敗の内訳 | 外部 API 消費量 |
|---|---|---|---|---:|---:|---:|---:|---|---|
| control | `6a0c7bf712` | Apple M5 Max / macOS 27.2.1 | 合成 Issue index（member 4093）、Issue scope の query 1 回、単独実行 | 30 | 3642 | 4831 | 5074 | 30 / 0 | なし |
| treatment | 本 PR | 同上 | 同上 | 30 | 229 | 498 | 573 | 30 / 0 | なし |

- control と treatment が返した上位 30 件は ID・順序とも一致した。
- この表は `search.runner.query` 区間の値で、経路 P08 / P09 の起点から終点までの値ではない。
  経路全体の改善前後の値とバジェット達成（AC-3 / AC-4）は未測定（計測入り build の導入後に共有 perf log で測る）。
- treatment では `_verified_issue_members` が query の 91.6% を占める（p50 209ms）。次に削る候補である。
- 回帰テスト: `test_member_top_k_selects_the_kind_by_ids_without_a_metadata_filter`
  （`crates/gwt-core/runtime/tests/test_issue_ttl.py`）が、query に `where` を渡さないことと、渡す `ids` が該当種別の
  member だけであることを固定する。修正前の実装では `issues` / `specs` の両方で RED になる
  （`'where' unexpectedly found`）。所要時間ではなく query の形を検査するので、runner の負荷に左右されない。

## 3. 計測の自己劣化検証（`docs/perf/README.md` §2）

| 手順 | 結果 |
|---|---|
| 1. 配置 | 検索 1 回につき最大 2 件（`admission.<種別>` と `runner.verify_members`）を追加。rebuild は要求ごとに `total` 1 件と、lease 取得ごとに最大 2 件。poll の loop の中では記録しない |
| 2. GUI thread | 追加したのは記録関数の呼び出しと、断られた取得 1 回につき 1 度の ticket 読み込みだけ。どちらも検索・rebuild を実行する既存の worker thread で走る。lease が空いている取得では ticket を読まない |
| 3. 待機中の記録量 | 未測定（計測入り build の導入後に確認する）。記録は検索と rebuild の実行時だけで、timer や画面更新に連動する箇所は無い |
| 4〜5. 対照測定 | 省略。既存の記録関数を、検索・rebuild 1 回あたり定数回呼ぶだけの変更である。runner 側の追加は `_verified_issue_members` 1 回につき clock の読み取り 2 回 |

## 4. 残りの測定（計測入り build の導入後）

1. 共有 perf log の `perf.summary` で、P08 / P09 の `route:search` / `route:search.warm` の p50 / p95 を
   2.1 と比べ、経路全体の改善前後の値とバジェット達成を判定する。
2. `search.admission.<種別>` で lease 待ちの保持者を確定する。2.1 の推定（7 割が別の検索）と比べ、
   検索以外の保持者（手動 rebuild、背景 Issue index）による待ちが残っていれば、AC-2 の構造変更の対象にする。
3. P11 / P12 について `index.rebuild.<scope>.heavy_wait.<種別>` が `<scope>.total` に占める割合を記録する。
4. 待機中（操作なし 5 分以上）に追加 target の増加数が、背景 rebuild の回数と一致することを確認する。
