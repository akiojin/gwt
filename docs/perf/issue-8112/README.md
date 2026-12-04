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

未測定（計測入り build が導入されていないため）。Issue 本文の暫定値は計測追加前の
共有 perf log のもので、原因種別と `verify_members` を含まない。

検索は常駐 query worker が導入済みの runner で処理する。checkout の binary から実環境の
index を検索すると共有 runtime の runner を置き換えるため、この PR では実環境での測定をしていない。

## 3. 計測の自己劣化検証（`docs/perf/README.md` §2）

| 手順 | 結果 |
|---|---|
| 1. 配置 | 検索 1 回につき最大 2 件（`admission.<種別>` と `runner.verify_members`）を追加。rebuild は要求ごとに `total` 1 件と、lease 取得ごとに最大 2 件。poll の loop の中では記録しない |
| 2. GUI thread | 追加したのは記録関数の呼び出しと、断られた取得 1 回につき 1 度の ticket 読み込みだけ。どちらも検索・rebuild を実行する既存の worker thread で走る。lease が空いている取得では ticket を読まない |
| 3. 待機中の記録量 | 未測定（計測入り build の導入後に確認する）。記録は検索と rebuild の実行時だけで、timer や画面更新に連動する箇所は無い |
| 4〜5. 対照測定 | 省略。既存の記録関数を、検索・rebuild 1 回あたり定数回呼ぶだけの変更である。runner 側の追加は `_verified_issue_members` 1 回につき clock の読み取り 2 回 |

## 4. 残りの測定（計測入り build の導入後）

1. 共有 perf log の `perf.summary` で、P08 / P09 について `search.admission.<種別>` と
   `search.runner.verify_members` が route 全体に占める割合（p50 / p95）を本書と Issue に記録する。
2. P11 / P12 について `index.rebuild.<scope>.heavy_wait.<種別>` が `<scope>.total` に占める割合を記録する。
3. 待機中（操作なし 5 分以上）に追加 target の増加数が、背景 rebuild の回数と一致することを確認する。
4. 主要因と確認できた部分を対象に、AC-2 以降の構造変更へ進む。
