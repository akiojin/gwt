# Issue #8106: プロジェクト switch（P03）の計測証跡

体感経路 P03（`route:project.switch`）の改善前後の実測。完了条件は
[`docs/perf/README.md`](../README.md) §1、経路の定義は SPEC #3820 の `inventory` section に従う。

- 起点: `/p/<A>` から `/p/<B>` へのページ遷移の開始（ブラウザの navigation start）。
- 終点: 遷移先で最初の workspace 描画に続く 2 回目の animation frame。フロントエンドが
  `startup_first_frame`（`project_switch: true`）で報告し、backend が `route:project.switch` に記録する。
- バジェット: `PerfRoute::ProjectSwitch` → `ui_response_ms`（既定 100ms）。値は変えていない。

## 原因

control の 1 回の切替を、ページ内の Resource Timing と WebSocket の時刻で分解した
（空のプロジェクトへの切替、他プロセスの影響が小さいサンプル）。

| 時刻 ms | control | 変更後 |
|---:|---|---|
| 0〜25 | HTML と CSS の取得・解析 | 同じ。並行して `app.js` の取得と Project 接続を開始 |
| 16 | — | Project 接続が open、`frontend_ready` を送信 |
| 33 | — | `workspace_state` を受信（ページ側で保持） |
| 30〜57 | `app.js` と依存 module の取得・評価 | 12〜50 に前倒し |
| 57 | Hub / Project の WebSocket を生成 | 保持していた接続を `app.js` が引き継ぐ |
| 70 | Project 接続が open | — |
| 100 | `workspace_state` を受信 | — |
| 110〜130 | 描画と 2 frame | 56〜69 |

原因は 2 つあった。

1. 全アセットを `Cache-Control: no-store` で配信していた。切替はページ遷移なので、
   毎回 95 リクエスト・3,147,761 バイトを取得し直し、module を解析し直していた。
2. Project 用の WebSocket は `app.js` の評価が終わってから開いていた。
   接続と最初の `workspace_state` の往復（約 45ms）が、アセットの読み込みと直列になっていた。

## 変更

- アセットに内容由来の ETag を付け、`Cache-Control` を `no-cache` にした。
  一致する `If-None-Match` には本文なしの `304` を返す。ブラウザは毎回再検証するので、
  新しい build の内容は次のリクエストで必ず反映される（`no-store` の目的は保つ）。
- `/p/<key>` では head のインラインスクリプトが `app.js` を `modulepreload` し、
  Project 用の WebSocket を開いて `frontend_ready` を送る。`app.js` は最初の接続として
  それを 1 回だけ引き継ぎ、保持されたメッセージを順に処理する。
  閉じている、または別の Project の接続は破棄して従来どおり自分で開く。

採用しなかった案: 全 module を `Link: rel=modulepreload` で先読みする案は、
95 件の再検証が CSS と WebSocket の取得を遅らせ、`workspace_state` の受信が 33ms から
55〜70ms に後退したため戻した。

## 計測方法

- driver: `crates/gwt/playwright/tests/route-inventory-live.spec.ts` の
  `SPEC #3820 route budget gate`（`GWT_PLAYWRIGHT_ROUTE_BUDGET_GATE=1`）。fresh HOME の
  隔離インスタンスを起動し、headed Chromium で操作する。
- fixture: 空の Project と、Shell を 20 個開いた Project の 2 つ。両者の間を 20 回切り替える
  （各 Project へ 10 回ずつ）。SPEC #3820 の暫定値（`docs/perf/issue-3820/`）と同じ負荷。
- control: `origin/develop` `5ca319b763` の `target/debug/gwt` / `gwtd`。
  treatment: 同じ commit に本変更を加えた debug build。driver は両者で同一。
- 順序: 1 ラウンドは control dark → treatment dark → control light → treatment light。
  同じ host で交互に実行し、各実行の開始時刻と load average を記録した。
- host: macOS 27.2.1、Apple M5 Max、gwt 9.184.0。2026-12-06T01:22Z〜02:02Z。
- 負荷: 他の agent の build と検証が同じ host で動いていた。各実行の開始時の
  load average（1 分値）は r3 で 12〜21、r4〜r10 で 5〜12（`runs.txt`）。
  1 分値は実行中の短い負荷の山を表さない。
- 値は `route:project.switch` の perf log サンプル。p50 / p95 は nearest-rank。
  集計は `python3 docs/perf/issue-8106/summarize.py`。

### 判定データの決め方

r3〜r7 は負荷の影響を調べるための実行で、ラウンドごとに p95 が大きく割れた
（treatment 86.8〜353.9ms）。都合の良いラウンドを選ばないため、r8〜r10 を
「判定データ」として実行前に宣言し（Board、2026-12-06）、その pooled 値で AC-2 を判定した。
r3〜r7 と全ラウンドの値も下に併記する。

## 結果

### AC-1 の表（判定データ r8〜r10）

| 条件 | 対象 SHA / version | host・OS | fixture・負荷 | n | p50 ms | p95 ms | 最悪 ms | 成功/失敗の内訳 | 外部 API 消費量 |
|---|---|---|---|---:|---:|---:|---:|---|---|
| control | `5ca319b763` / 9.184.0 debug | Apple M5 Max・macOS 27.2.1 | 空 Project ⇄ Shell 20 個、開始時 load average 5〜12 | 120 | 113.7 | 153.3 | 163.4 | 120 操作 / 120 記録 | なし（localhost の 95 リクエスト・3,147,761 バイト / 切替） |
| treatment | `5ca319b763` + 本変更 / 9.184.0 debug | 同上 | 同上 | 120 | 69.5 | 99.8 | 111.9 | 120 操作 / 120 記録 | なし（localhost の再検証 27,600 バイト / 切替） |

### ラウンド別

| 実行 | n | p50 ms | p95 ms | 最悪 ms |
|---|---:|---:|---:|---:|
| control r8 | 40 | 107.3 | 147.2 | 159.2 |
| control r9 | 40 | 120.5 | 146.2 | 161.9 |
| control r10 | 40 | 114.2 | 153.7 | 163.4 |
| treatment r8 | 40 | 70.0 | 98.2 | 102.9 |
| treatment r9 | 40 | 67.0 | 83.7 | 84.2 |
| treatment r10 | 40 | 76.2 | 101.6 | 111.9 |

### 切替先ごとの内訳（判定データ）

| 条件・切替先 | n | p50 ms | p95 ms | 最悪 ms |
|---|---:|---:|---:|---:|
| control、空の Project へ | 60 | 99.3 | 117.7 | 130.8 |
| control、Shell 20 個の Project へ | 60 | 130.7 | 159.1 | 163.4 |
| treatment、空の Project へ | 60 | 56.9 | 70.0 | 76.2 |
| treatment、Shell 20 個の Project へ | 60 | 81.1 | 101.6 | 111.9 |

### 負荷が高かったラウンド（r3〜r7）と全ラウンド

| 実行 | n | p50 ms | p95 ms | 最悪 ms |
|---|---:|---:|---:|---:|
| control r3 | 40 | 133.9 | 196.2 | 419.3 |
| control r4 | 40 | 107.2 | 143.6 | 144.9 |
| control r5 | 40 | 137.1 | 217.0 | 375.4 |
| control r6 | 40 | 132.4 | 200.4 | 269.6 |
| control r7 | 40 | 110.8 | 159.8 | 277.2 |
| treatment r3 | 40 | 89.9 | 353.9 | 513.8 |
| treatment r4 | 40 | 91.4 | 188.2 | 271.9 |
| treatment r5 | 40 | 77.3 | 115.9 | 136.5 |
| treatment r6 | 40 | 78.7 | 99.4 | 104.2 |
| treatment r7 | 40 | 69.9 | 86.8 | 98.3 |
| control r3〜r7 | 200 | 123.7 | 196.2 | 419.3 |
| treatment r3〜r7 | 200 | 80.9 | 188.2 | 513.8 |
| control 全ラウンド | 320 | 117.6 | 189.3 | 419.3 |
| treatment 全ラウンド | 320 | 75.8 | 167.9 | 513.8 |

## 判定

- **AC-2: 判定データでは達成。余裕は 0.2ms。** treatment の pooled p95 は 99.8ms（予算 100ms）。
  ラウンド別では r8 98.2、r9 83.7、r10 101.6 で、r10 は単独では予算を超える。
- **負荷が高い host では超える。** r3・r4 は treatment でも p95 188〜354ms だった。
  同じ時間帯の control も 144〜217ms で、他プロセスとの CPU 競合が支配的。
  常時計測の violation は、負荷の高い host では引き続き記録され得る。
- **残っている時間は Shell の数に比例する部分。** Shell 20 個の Project への切替は、
  空の Project より p50 で約 24ms 遅い。最初の workspace 描画が、表示されない window も含めて
  xterm を 20 個同期的に `open` するためで（CPU profile で `createTerminalRuntime` →
  xterm `open`）、本変更では触れていない。予算に余裕を作るには、この部分の改善が要る。

## 回帰の防止（AC-3）

CI の `SPEC #3820 route budget gate`（`test.yml` の `Gate in-budget perf routes in both themes`）に
P03 の切替 20 回を追加し、遅さの原因だった仕組みを毎回判定する。

- 切替 1 回で取得する JS / CSS が 256 KiB 未満であること（control 3,147,761 バイト、変更後 27,600 バイト）。
- Project 用の WebSocket が `app.js` の受信完了より前に生成されること。

P03 の所要時間は同じ実行で採取して証跡（`route-budget-gate-<theme>`）に残すが、判定には使わない。
判定データでの余裕が 0.2ms しかなく、共有 CI runner の速度で 100ms を安定して判定できないため。
他の gate 対象は backend 側の計測で、予算に対する余裕が大きい。

意図的に劣化させた実装での RED: control のバイナリ（`5ca319b763`）で同じ gate を実行すると、
`switches that downloaded their assets again` で失敗する（20 回すべて 3,147,761 バイト、
接続の生成は `app.js` の受信後）。r3〜r10 の control 16 実行はすべて FAIL、
treatment 16 実行はすべて PASS だった。

## ファイル

- `r<N>-<control|treatment>-<dark|light>.json`: gate の証跡。`path: "P03"` の要素が
  `samples_ms`（切替順。偶数番目が空の Project、奇数番目が Shell 20 個の Project）と、
  切替ごとの `transferred_bytes` / `socket_ms` / `app_js_ms` を持つ。
- `runs.txt`: 各実行の開始時刻、load average、gate の結果。
- `summarize.py`: 上の表の集計。
