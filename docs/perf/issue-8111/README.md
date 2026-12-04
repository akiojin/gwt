# Issue #8111 計測証跡

Work projection の全体読み書き（横断原因）の計測証跡を置く。完了条件は
[`docs/perf/README.md`](../README.md) §1、計測追加の検証は同 §2 に従う。

## 1. 追加した phase（AC-1 の計測 source）

projection I/O は、計測区間を持つ呼び出し元の thread ごとに次の 5 phase へ集計する。
入れ子になった処理は最も外側の phase だけに計上するため、phase の合計が区間の実時間を超えることはない。

| phase 名 | 対象 |
|---|---|
| `projection_lock_wait` | `works.lock` の取得待ち |
| `projection_load` | `works.json` と関連ファイルの読み込み・decode |
| `projection_save` | `works.json` と close proof の publish（内部の読み直しを含む） |
| `projection_marker` | transaction marker の書き込み |
| `projection_close_stream_load` | machine-local close stream の読み込み |

記録先の target は次のとおり。その区間で 1 回も走らなかった phase は記録しない。

| 経路 | target | 記録する process |
|---|---|---|
| P01 起動 | `phase:startup.<phase>` | GUI（`ProjectStateLoad` 区間の thread） |
| P14 Work 更新（gwtd 側） | `phase:gwtd:workspace.update.<phase>` | gwtd |
| P14 Work 更新（Host 側） | `phase:gwtd:workspace.update.host_<phase>` と `phase:gwtd:workspace.update.host_apply` | GUI（Host の mutation thread） |
| P15 Work event 取込 | `phase:work_events.ingest.<phase>` | GUI（取込 pass の thread） |

gwtd 側の phase は `workspace.update` 以外の operation でも、projection I/O があれば
`phase:gwtd:<operation>.<phase>` として記録する。

## 2. 暫定実測（2026-12-04、gwtd 側のみ）

Host・起動・取込の phase は、計測入りの GUI が導入されるまで実環境の値が無い。
下表は gwtd process 側だけの値であり、AC-1 の「各区間に占める割合」は未完了である。

- 対象 SHA: `caedfaae68` に本 PR の変更を加えた作業ツリー（release build の gwtd）
- host・OS: macOS（Darwin 27.2.0）、計測ホストと同じ共有環境
- fixture・負荷: 実データの `works.json` 52.8 MB。他 agent が同時に稼働中（負荷は未統制）
- Host: 導入済み 9.182.0（計測なし）
- 方法: `workspace.update` を 1 秒間隔で 10 回実行し、perf log の同一呼び出しの sample を対にした

| target | n | p50 ms | p95 ms | 最悪 ms |
|---|---:|---:|---:|---:|
| `gwtd:workspace.update` | 10 | 1192.2 | 1234.7 | 1234.7 |
| `phase:gwtd:workspace.update.projection_load` | 10 | 144.6 | 156.2 | 156.2 |

p50 / p95 は nearest-rank。gwtd 側の `works.json` 読み込みは operation 全体の約 12%（p50 比）。
残りの約 1,050 ms は Host 側の mutation と bridge の往復で、内訳は未測定。
gwtd 側では他の 4 phase は記録されなかった（走っていない）。

debug build の gwtd では同じ読み込みが 2,785 ms（operation 全体 5,511 ms、n=1）になる。
checkout の debug binary を使う agent はこの分だけ遅くなる。

## 3. 計測の自己劣化検証（`docs/perf/README.md` §2）

| 手順 | 結果 |
|---|---|
| 1. 配置 | 記録は operation・取込 pass・起動の終わりに各 1 回。1 区間あたり最大で phase 5 件（Host の `workspace.update` は `host_apply` を加えた 6 件）。loop の中で記録しない |
| 2. GUI thread | 追加したのは記録関数の呼び出しだけ。計測目的の I/O・lock・thread は無い。起動の記録は 1 回 |
| 3. 待機中の記録量 | 隔離インスタンス（checkout の debug GUI、fresh HOME、操作なし）で 330 秒待機。追加 target の sample 数は 2 件（起動時の `phase:startup.projection_load` と `projection_lock_wait`）のまま増えなかった |
| 4〜5. 対照測定 | 省略。既存の記録経路を区間ごとに定数回呼ぶだけの変更で、`[perf] enabled = false` のときは集計を開始せず clock も読まない |

手順 3 の隔離インスタンスでは取込 pass が完了せず、周期的な取込に対する
「増加数が周期回数と一致する」ことは確認できていない。実環境で次節の測定時に確認する。

## 4. 残りの測定（計測入り build の導入後）

1. 共有 perf log で `perf.summary` を読み、P01 / P14 / P15 それぞれについて
   route 全体に対する各 phase の p50 / p95 と割合を本書と Issue に記録する（AC-1）。
2. 待機中に `phase:work_events.ingest.projection_*` の増加数が取込 pass の回数と一致することを確認する。
3. 主要因と確認できた phase を対象に、履歴量に比例しない読み書きへ変更する（AC-2 以降）。
