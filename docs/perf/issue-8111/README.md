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

この節は 2026-12-04 時点の gwtd 側だけの値である。Host・起動・取込の配分は §4 に記録した。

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

手順 3 の周期的な取込については、§4 の測定で確認した。完了した取込 pass 2 回それぞれに
`phase:work_events.ingest.projection_*` が 1 組（`lock_wait` / `load` / `save` の 3 件）記録され、
途中で停止した pass には記録が無かった。起動 1 回あたりの記録は 2 件（`load` と `lock_wait`）だった。
増加数は pass と起動の回数に一致し、時間には比例しない。

## 4. 配分の実測（2026-12-05、AC-1）

導入済みの Host は計測を含まない version のままだったため、計測入りの checkout build を
隔離した HOME で動かして測った。P14 の Host 側だけは、Host の認証が process 内の grant に
依存し隔離 Host では実経路を通せないので、Host が呼ぶ適用処理を直接実行して測った。

共通条件:

- 対象 SHA: origin/develop `7c0d728329` 相当（作業ブランチ `5ca9132aba`）、release build
- host・OS: Apple M5 Max（18 core）、macOS 27.2.1。他 agent と本測定の build が同時に稼働（負荷は未統制）
- fixture: 実データの複製（APFS clone）。`works.json` 52.9 MB（2,735 item / 47,567 event）、
  `works.close-proofs.json` 151.9 MB、`work-events-closed.jsonl` 340.5 MB、取込 state 約 3.0 GB
- p50 / p95 は nearest-rank

### P01 起動

隔離 Host を 6 回起動した（復元する window なし、GitHub token なし）。

| target | n | p50 ms | p95 ms | 最悪 ms |
|---|---:|---:|---:|---:|
| `startup:project_state_load` | 6 | 377.0 | 550.2 | 550.2 |
| `phase:startup.projection_load` | 6 | 285.0 | 368.4 | 368.4 |
| `phase:startup.projection_lock_wait` | 6 | 0.6 | 1.3 | 1.3 |

- `projection_load` は `project_state_load` の 66〜77%（各回の比）。負荷が軽い時間帯の別 3 回は 112〜120 ms だった。
- 本番の `route:startup` は直近 2 回が 119,642 ms と 138,700 ms（共有 perf log、2026-12-04 以降）。
  同じ起動の `project_state_load` は 1,775 ms と 508 ms で、route の 1.5% と 0.4% だった。
  projection の読み込みはその内側なので、**起動全体に占める割合は 1.5% 以下**である。
- 同じ 2 回の起動で、first frame の到達は 119,619 ms と 138,732 ms だった。記録された Git 起動は
  1,168 回と 743 回（累計 78.1 s と 52.7 s、first frame 以降の分を含む）。first frame を待たせている
  処理は本測定では特定していないが、projection I/O は P01 の主要因ではない。
- 隔離 Host では browser を接続しないため `route:startup` は記録されない。route の値は本番の記録を使った。

### P14 Work 更新

Host 側は、実データの projection に検証用の Work を 1 件加え、Host の `workspace.update` 適用処理を
10 回実行した（status を変えない summary の更新）。gwtd 側は §2 の値を使う。

| 区間 | n | p50 ms | p95 ms | 最悪 ms |
|---|---:|---:|---:|---:|
| Host の適用全体（`host_apply` 相当） | 10 | 1203.3 | 1482.6 | 1482.6 |
| `projection_save` | 10 | 734.9 | 912.5 | 912.5 |
| `projection_load`（1 回の適用で 3 回読む合計） | 10 | 142.9 | 176.9 | 176.9 |
| `projection_marker` | 10 | 77.1 | 85.5 | 85.5 |
| `projection_lock_wait` | 10 | 0.1 | 0.2 | 0.2 |

- projection I/O は Host の適用の **約 79%**（保存 61%、読み込み 12%、marker 6%。p50 比、各回の比も 79%）。
- gwtd 側でも `works.json` を 1 回読み、operation 全体の約 12% を占める（§2）。
- 保存だけでバジェット（500 ms）を超える。**P14 は projection I/O が主要因**である。
- `projection_close_stream_load` は記録されなかった。Done への更新は測っていない。
- この表は実経路（bridge 経由）の値ではない。Host に計測入りの version が導入された後、
  共有 perf log の `phase:gwtd:workspace.update.host_*` で照合する。

### P15 Work event 取込

隔離 Host の起動時の取込 pass を 2 回完了させた。1 回目は複製直後の state に対する pass、
2 回目はその直後の再起動での pass である。

| target | 1 回目 ms | 2 回目 ms |
|---|---:|---:|
| `route:work_events.ingest` | 952,954.8 | 121,792.3 |
| `phase:work_events.ingest.worktree_scan` | 200,587.8 | 102,929.8 |
| `phase:work_events.ingest.ref_scan` | 31,680.5 | 212.2 |
| `phase:work_events.ingest.intake` | 708,227.9 | 15,310.8 |
| `phase:work_events.ingest.state_save` | 11,953.9 | 3,143.0 |
| `phase:work_events.ingest.projection_save` | 1,686.2 | 1,215.3 |
| `phase:work_events.ingest.projection_load` | 262.5 | 170.5 |
| `phase:work_events.ingest.projection_lock_wait` | 0.6 | 0.4 |

- projection I/O の合計は 1,949 ms と 1,386 ms で、**route の 0.2% と 1.1%** だった。
  `projection_*` は `intake` の内側の時間である。
- 時間の大半は worktree の走査（2 回目で route の 85%）と、`intake` のうち projection I/O 以外の部分
  （1 回目で route の 74%）にある。同じ pass で再導出した source は 704 万件と 525 万件、
  取込 state は約 2.5 GB だった。projection I/O は P15 の主要因ではない。
- 本番の取込も同じ傾向で、直近の pass は route 158,460 ms のうち `intake` が 131,240 ms だった。
- projection I/O だけでバジェット（5,000 ms）の 28〜39% を使う。主要因を除いた後には残る。
- `works.lock` の待ちは 3 経路とも 1.3 ms 以下で、今回の測定では遅延の要因ではなかった。
  隔離 Host には `workspace.update` の書き手がいないため、取込 pass が更新で無効化される仮説は測っていない。

### 結論

| 経路 | projection I/O が区間に占める割合 | 主要因か |
|---|---|---|
| P01 起動 | route の 1.5% 以下 | いいえ（主要因は未特定） |
| P14 Work 更新 | Host の適用の約 79%、gwtd 側で約 12% | はい（保存が最大） |
| P15 Work event 取込 | route の 0.2〜1.1% | いいえ（worktree の走査と intake の再導出） |

## 5. P14 の保存: 置き換える publication の decode を 1 回にする（AC-2 の一部）

§4 で主要因と確認した P14 の保存を、段階ごとに測り直した。保存の時間の大半は
ディスクへの書き込みではなく、置き換える publication の decode だった。

改善前の保存 1 回の内訳（下の fixture、release build、各 1 回の代表値）:

| 段階 | ms | 内容 |
|---|---:|---|
| 旧 `works.json` の検証 | 38 | 全体を decode して捨てる |
| 引き継ぐ close identity の算出 | 602 | 旧 `works.json` を再 decode、close proof の両 snapshot を decode |
| 新 `works.json` の serialize | 42 | |
| close proof の組み立て | 891 | 旧 `works.json` を 3 回目の decode、close proof の両 snapshot を再 decode、serialize |
| 2 ファイルの書き込み（fsync 込み） | 63 | 約 230 MB |

1 回の保存で旧 `works.json` を 3 回、close proof を 2 回 decode していた。close proof は
2 つの projection の snapshot を持つが、保存が使うのは旧 `works.json` に一致する 1 つだけである。

変更: 旧 `works.json` の decode を検証と兼ねて 1 回にし、close proof は一致する snapshot だけを
実体化する（もう一方は型の検査だけを行う）。ファイルの形式、書き込む内容、拒否する条件は変えていない。

### 実測（control / treatment）

- 経路の区間: P14 のうち `projection_save` に当たる保存 1 回（`works.json` と close proof の publish）。
  P14 全体（`gwtd:workspace.update` の起点から終点まで）の値ではない。
- fixture: `crates/gwt-core/examples/work_items_save_probe.rs` の `generate` が作る合成 projection。
  2,700 Work、inline event 約 44,000 件（各約 1 KB）、close identity 約 64 万件。
  `works.json` 70.0 MB、`works.close-proofs.json` 80.7 MB（保存後は 2 snapshot で 161 MB）。
  §4 の実データ（52.9 MB / 151.9 MB、close identity 約 64 万件 × 2 snapshot）と同じ規模にした。
  本 slice の実行環境では実データの複製が許可されなかったため、実データでは測っていない。
- 負荷: 1 回ごとに 1 つの Work の summary を変えて保存する。control と treatment は
  同じ内容の fixture を別々に持ち、control → treatment の順で 2 巡した。
- host・OS: Apple M5 Max（18 core）、macOS 27.2.1。他 agent が同時に稼働（load average 3.9〜5.4、未統制）。
- p50 / p95 は nearest-rank。

| 条件 | 対象 SHA / version | host・OS | fixture・負荷 | n | p50 ms | p95 ms | 最悪 ms | 成功/失敗の内訳 | 外部 API 消費量 |
|---|---|---|---|---:|---:|---:|---:|---|---|
| control（1 巡目） | origin/develop `6a0c7bf712` 相当、release | 上記 | 上記 | 20 | 1522.0 | 1721.7 | 1724.8 | 20/0 | なし |
| treatment（1 巡目） | control + 本変更、release | 上記 | 上記 | 20 | 817.8 | 836.8 | 845.5 | 20/0 | なし |
| control（2 巡目） | 同上 | 上記 | 上記 | 20 | 1513.9 | 1551.2 | 1557.7 | 20/0 | なし |
| treatment（2 巡目） | 同上 | 上記 | 上記 | 20 | 816.5 | 844.0 | 859.3 | 20/0 | なし |

- 保存は p50 で約 46% 短くなった（1,518 ms → 817 ms、2 巡の平均）。読み込みは変わらない
  （p50 32 ms 前後）。
- **バジェットは未達**である。保存だけで P14 のバジェット（500 ms）を超えたままで、
  AC-3 の経路全体の測定と AC-4 は未チェックのまま残す。
- 合成 fixture の control（1,518 ms）は §4 の実データの保存（735 ms）より遅い。
  fixture の `works.json` が実データより 32% 大きいことが一因だが、差の全体は説明していない。
  短縮率が実データでも同じになるかは未測定である。

### 残る時間の所在

改善後の内訳（代表値）は、置き換える publication の読み込みと decode が約 590〜660 ms、
引き継ぐ identity の算出が約 190〜300 ms、serialize と close proof の組み立てが約 440 ms だった
（測定時の負荷が高く、合計は上の表の値より大きい）。いずれも close proof が持つ約 64 万件の
identity を decode・複製・serialize する時間で、書き込みそのものは 65 ms 前後である。

close proof は、compaction で inline から落ちた close identity を Work ごとに持ち続ける。
件数は machine-local の close stream（`work-events-closed.jsonl`）の行数に比例し、保存のたびに
全件を書き直す。これが保存時間を Work 履歴の量に比例させている。形式を変えない範囲の
削減は本節の変更までで、履歴の量に比例しない保存（AC-2）には close proof の持ち方の変更が要る。

### 再現手順

```text
cargo build --release -p gwt-core --example work_items_save_probe
target/release/examples/work_items_save_probe generate <dir>/project-state/works.json
target/release/examples/work_items_save_probe measure  <dir>/project-state/works.json 20
```

control は、変更前の source で同じ example を build した binary を使う。

## 6. close proof の base store（AC-2、SPEC #2359 FR-8111）

§5 で残った時間の所在は、保存のたびに全件を書き直す close proof だった。compaction で inline から
落ちた close identity を Work 単位の追記 file（base store、`works.close-proofs.base/`）へ移し、
root proof（従来の `works.close-proofs.json`、version 1 のまま）には Work ごとに base store の状態を
束縛する entry を 1 件だけ持たせる。設計と受け入れシナリオは SPEC #2359 の「Issue #8111: close proof
base store」にある。

配送は 2 段階に分ける。版の違う binary が同じ project-state を読み書きするためである
（単体の gwtd も `workspace.ensure` や PR の metadata 同期で `works.json` と close proof を自分で書く）。

| 段階 | root proof に書く内容 | base store より古い binary への影響 |
|---|---|---|
| 1 | 従来どおり全件（加えて base store と束縛） | なし |
| 2 | inline の identity、未昇格の identity、束縛だけ | compaction 済みの close を持つ Work の Done 確認が失敗する |

段階 2 は、段階 1 を含む最初のリリースを対応 version の下限とし、その次以降のリリースにだけ載せる
（PM 裁定、2026-12-05）。下限未満の binary は base store を読まないので、段階 2 が書いた root proof
だけでは完了確認が成立せず、`unprojected machine-local close event` で拒否する（誤って完了扱いしない）。

### 実測（保存 1 回）

条件は §5 と同じ（同じ合成 fixture を条件ごとに複製、Apple M5 Max、macOS 27.2.1、release build、
load average 3.9〜4.6、未統制）。各条件とも、移行を含む最初の 2 回を測定から除いた。
段階 2 の値は、段階を選ぶ定数を一時的に反転した build で測った参考値で、配送する挙動ではない。

| 条件 | 対象 SHA / version | host・OS | fixture・負荷 | n | p50 ms | p95 ms | 最悪 ms | 成功/失敗の内訳 | 外部 API 消費量 |
|---|---|---|---|---:|---:|---:|---:|---|---|
| control（1 巡目） | origin/develop `6a0c7bf712` 相当 | 上記 | §5 と同じ | 20 | 1657.7 | 2181.0 | 2314.6 | 20/0 | なし |
| §5 の変更（1 巡目） | control + §5 | 上記 | 同上 | 20 | 876.7 | 912.8 | 927.4 | 20/0 | なし |
| 段階 1（1 巡目） | control + §5 + base store | 上記 | 同上 | 20 | 865.9 | 897.6 | 917.1 | 20/0 | なし |
| 段階 2（1 巡目、参考） | 段階 1 の定数を反転 | 上記 | 同上 | 20 | 539.4 | 552.4 | 554.6 | 20/0 | なし |
| control（2 巡目） | 同上 | 上記 | 同上 | 20 | 1496.9 | 1526.3 | 1561.5 | 20/0 | なし |
| §5 の変更（2 巡目） | 同上 | 上記 | 同上 | 20 | 862.1 | 892.9 | 902.0 | 20/0 | なし |
| 段階 1（2 巡目） | 同上 | 上記 | 同上 | 20 | 865.0 | 894.1 | 898.6 | 20/0 | なし |
| 段階 2（2 巡目、参考） | 同上 | 上記 | 同上 | 20 | 537.6 | 548.9 | 550.8 | 20/0 | なし |

- 段階 1 は §5 の変更と同じ所要時間で、base store の追加による劣化は無い。保存時間は短くならない。
- 段階 2 では `works.close-proofs.json` が 161 MB から 10 MB になり、保存は p50 で約 538 ms になる。
  10 MB は inline event の close identity（約 44,000 件 × 2 snapshot）で、close stream の行数には比例しない。
  base store は 67 MB。内容は追記のみで、identity が増えない Work の file は保存時に読まない。
  identity が増えた Work の file だけを読み、束縛された先頭と新しい行で atomic に書き直す。
- **段階 2 でも保存だけでバジェット（500 ms）を超える**。残りは `works.json`（70 MB）の decode、hash、
  serialize で、Work の件数に比例する。close proof とは別の対象である。

### 段階 2 の実測（保存 1 回、配送する source）

段階を選ぶ定数を反転した source を release build して測った。fixture と手順は上と同じで、段階 2 の
fixture はリリースの順序に合わせて段階 1 の binary で 2 回保存してから使った。load average 3.8〜5.5（未統制）。

| 条件 | 対象 SHA / version | host・OS | fixture・負荷 | n | p50 ms | p95 ms | 最悪 ms | 成功/失敗の内訳 | 外部 API 消費量 |
|---|---|---|---|---:|---:|---:|---:|---|---|
| control（1 巡目） | origin/develop `6a0c7bf712` 相当 | 上記 | §5 と同じ | 20 | 1501.1 | 1548.5 | 1553.1 | 20/0 | なし |
| 段階 1（1 巡目） | `f488fc662f` | 上記 | 同上 | 20 | 860.9 | 892.3 | 898.1 | 20/0 | なし |
| 段階 2（1 巡目） | 段階 1 + 定数の反転 | 上記 | 同上 | 20 | 537.9 | 602.6 | 723.2 | 20/0 | なし |
| control（2 巡目） | 同上 | 上記 | 同上 | 20 | 1504.1 | 1559.3 | 1577.5 | 20/0 | なし |
| 段階 1（2 巡目） | 同上 | 上記 | 同上 | 20 | 863.6 | 890.4 | 903.0 | 20/0 | なし |
| 段階 2（2 巡目） | 同上 | 上記 | 同上 | 20 | 534.7 | 546.2 | 555.1 | 20/0 | なし |

- 保存は control の p50 約 1,500 ms から約 536 ms になる（約 64% 短縮）。`works.close-proofs.json` は 10 MB、
  base store は 67 MB。
- **バジェット（P14、500 ms）は未達**。保存 1 回だけで p50 が 535〜538 ms、p95 が 546〜603 ms あり、
  経路全体はこれに読み込みと gwtd 側の処理が加わる。残りは `works.json`（70 MB）の全体の読み書きである。

## 7. 次の作業

1. 段階 2（root proof から base identity を落とす）: 実装と測定は済み。段階 1 を含むリリースの後の
   リリースに載せる。
2. `works.json` の全体読み書き: 段階 2 の後に残る保存時間の所在。Work の件数に比例する。未着手。
   AC-2 が未達である根拠で、AC は縮小しない。
3. P14 の他の projection I/O（1 回の適用で 3 回の読み込み、gwtd 側の読み込み、marker）は未着手。
4. P01 と P15 は、projection の読み書きを変えてもバジェットに届かない。主要因は症状側の
   Issue（#8105、#8109）で扱う必要があり、本 Issue の AC-4 の範囲は PM の裁定を要する。
5. Host に計測入りの version が導入された後、P14 の Host 側を共有 perf log で照合する。
