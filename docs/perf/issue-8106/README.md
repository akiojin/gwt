# Issue #8106: プロジェクト switch（P03）の計測証跡

体感経路 P03（`route:project.switch`）の改善前後の実測。完了条件は
[`docs/perf/README.md`](../README.md) §1、経路の定義は SPEC #3820 の `inventory` section に従う。

- 起点: `/p/<A>` から `/p/<B>` へのページ遷移の開始（ブラウザの navigation start）。
- 終点: 遷移先で最初の workspace 描画に続く 2 回目の animation frame。フロントエンドが
  `startup_first_frame`（`project_switch: true`）で報告し、backend が `route:project.switch` に記録する。
- バジェット: `PerfRoute::ProjectSwitch` → `ui_response_ms`（既定 100ms）。値は変えていない。

## 原因

control の 1 回の切替を、ページ内の Resource Timing と WebSocket の時刻で分解した
（空のプロジェクトへの切替、他プロセスの影響が小さいサンプル）。「変更後」の列は
Project 用の接続だけを先に開く形で採取した。Hub 用も先に開く現在の形では分解し直していない。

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

原因は 3 つあった。

1. 全アセットを `Cache-Control: no-store` で配信していた。切替はページ遷移なので、
   毎回 95 リクエスト・3,147,761 バイトを取得し直し、module を解析し直していた。
2. Project 用の WebSocket は `app.js` の評価が終わってから開いていた。
   接続と最初の `workspace_state` の往復（約 45ms）が、アセットの読み込みと直列になっていた。
3. 最初の workspace 描画が、表示されない window も含めて window の数だけ xterm を同期的に
   `open` していた（CPU profile で `createTerminalRuntime` → xterm `open`）。
   Shell 20 個の Project への切替は、空の Project より p50 で約 22ms 遅かった。

## 変更

- アセットに内容由来の ETag を付け、`Cache-Control` を `no-cache` にした。
  一致する `If-None-Match` には本文なしの `304` を返す。ブラウザは毎回再検証するので、
  新しい build の内容は次のリクエストで必ず反映される（`no-store` の目的は保つ）。
- `/p/<key>` では head のインラインスクリプトが `app.js` を `modulepreload` し、
  Hub 用、Project 用の順に WebSocket を開いて、それぞれ `frontend_ready` を送る。
  `app.js` は最初の接続としてそれらを 1 回だけ引き継ぎ、保持されたメッセージを順に処理する。
  閉じている、または別の Project の接続は破棄して従来どおり自分で開く。
  接続の生成順（Hub → Project）と `hub_state` → `workspace_state` の到着順は変更前と同じ。
- ページの最初の workspace 描画では、最前面の window の端末だけを開く。残りの端末は、
  その描画が表示された後に 1 フレームあたり 8ms を上限として順に開く。待っている間の出力と
  スナップショットは、端末がまだ無い window 用の既存のキューに溜まり、開いた時点で反映される。
  フォーカスされた window の端末はその場で開く。2 回目以降の描画と、後から作られた window は
  従来どおり即座に開く。

採用しなかった案:

- 全 module を `Link: rel=modulepreload` で先読みする案は、95 件の再検証が CSS と
  WebSocket の取得を遅らせ、`workspace_state` の受信が 33ms から 55〜70ms に後退したため戻した。
- JS / CSS の再検証を無くす案（有効期限付きの配信）は、実験で P03 が変わらなかった
  （dark / light 4 実行の p95 82.3〜87.2ms。再検証ありの通常の実行と同じ）ため採用していない。
- Project 用の接続だけを先に開く形（r3〜r10 の treatment）は、E2E の fixture が前提とする
  接続の生成順を変えてしまい、PR の WebView E2E が 228 件失敗したため、Hub 用も先に開く形に改めた。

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
- host: macOS 27.2.1、Apple M5 Max、gwt 9.184.0。r3〜r10 は 2026-12-06T01:22Z〜02:02Z、
  r11〜r13 は 03:17Z〜03:30Z、r14〜r16 は 05:43Z〜05:55Z。
- 負荷: 他の agent の build と検証が同じ host で動いていた。各実行の開始時の
  load average（1 分値）は r3 で 12〜21、r4〜r10 で 5〜12、r11〜r13 で 4〜9、
  r14〜r16 で 4〜12（`runs.txt`）。
  1 分値は実行中の短い負荷の山を表さない。
- 値は `route:project.switch` の perf log サンプル。p50 / p95 は nearest-rank。
  集計は `python3 docs/perf/issue-8106/summarize.py`。

### 判定データの決め方

ラウンドごとに p95 が大きく割れるため、都合の良いラウンドを選ばないよう、判定に使う
ラウンドを実行前に Board で宣言した（2026-12-06）。配送する変更の判定データは r14〜r16。
r11〜r13 は端末の遅延 open を入れる前の treatment、r3〜r10 は Project 用の接続だけを先に開く
旧 treatment の計測で、参考として残す（それぞれ当時の判定データとして宣言していた）。

## 結果

### AC-1 の表（判定データ r14〜r16）

| 条件 | 対象 SHA / version | host・OS | fixture・負荷 | n | p50 ms | p95 ms | 最悪 ms | 成功/失敗の内訳 | 外部 API 消費量 |
|---|---|---|---|---:|---:|---:|---:|---|---|
| control | `5ca319b763` / 9.184.0 debug | Apple M5 Max・macOS 27.2.1 | 空 Project ⇄ Shell 20 個、開始時 load average 4〜12 | 120 | 99.0 | 142.2 | 246.6 | 120 操作 / 120 記録 | なし（localhost の 95 リクエスト・3,147,761 バイト / 切替） |
| treatment | `5ca319b763` + 本変更 / 9.184.0 debug | 同上 | 同上 | 120 | 67.2 | 80.0 | 84.8 | 120 操作 / 120 記録 | なし（localhost の再検証 27,600 バイト / 切替） |

### ラウンド別

| 実行 | n | p50 ms | p95 ms | 最悪 ms |
|---|---:|---:|---:|---:|
| control r14 | 40 | 107.0 | 173.6 | 246.6 |
| control r15 | 40 | 91.3 | 112.0 | 120.6 |
| control r16 | 40 | 98.7 | 133.1 | 141.1 |
| treatment r14 | 40 | 65.9 | 77.1 | 83.6 |
| treatment r15 | 40 | 69.1 | 82.5 | 84.8 |
| treatment r16 | 40 | 66.7 | 76.8 | 78.9 |

### 切替先ごとの内訳（判定データ）

| 条件・切替先 | n | p50 ms | p95 ms | 最悪 ms |
|---|---:|---:|---:|---:|
| control、空の Project へ | 60 | 85.7 | 121.5 | 246.6 |
| control、Shell 20 個の Project へ | 60 | 104.9 | 155.5 | 202.8 |
| treatment、空の Project へ | 60 | 63.5 | 76.8 | 82.9 |
| treatment、Shell 20 個の Project へ | 60 | 69.1 | 80.2 | 84.8 |

### 端末の遅延 open を入れる前の treatment（r11〜r13）

| 実行 | n | p50 ms | p95 ms | 最悪 ms |
|---|---:|---:|---:|---:|
| control r11〜r13 | 120 | 99.6 | 131.9 | 161.6 |
| treatment r11〜r13 | 120 | 75.6 | 104.5 | 121.0 |
| treatment r11〜r13、空の Project へ | 60 | 63.1 | 75.6 | 93.3 |
| treatment r11〜r13、Shell 20 個の Project へ | 60 | 84.7 | 108.3 | 121.0 |

### 旧 treatment（Project 用の接続だけを先に開く形、r3〜r10）

| 実行 | n | p50 ms | p95 ms | 最悪 ms |
|---|---:|---:|---:|---:|
| control r8〜r10 | 120 | 113.7 | 153.3 | 163.4 |
| 旧 treatment r8〜r10 | 120 | 69.5 | 99.8 | 111.9 |
| control r3〜r7（負荷が高い） | 200 | 123.7 | 196.2 | 419.3 |
| 旧 treatment r3〜r7（負荷が高い） | 200 | 80.9 | 188.2 | 513.8 |
| control r3〜r10 | 320 | 117.6 | 189.3 | 419.3 |
| 旧 treatment r3〜r10 | 320 | 75.8 | 167.9 | 513.8 |

ラウンド別の値は `summarize.py` の出力にある。

## 判定

- **AC-2: 達成。** 判定データの treatment の pooled p95 は 80.0ms（予算 100ms）。
  3 ラウンドとも単独で予算内（77.1 / 82.5 / 76.8ms）で、120 サンプルの最悪値は 84.8ms。
  control の 142.2ms からは 62.2ms（44%）短い。p50 は 99.0ms → 67.2ms。
- **Shell の数による差がほぼ無くなった。** Shell 20 個の Project への切替は、空の Project より
  p50 で 5.6ms 遅い（遅延 open を入れる前の r11〜r13 では 21.6ms）。
- **負荷への感度。** r14 の light は開始時の load average が 11 で、control は p95 202.8ms まで
  伸びたが、treatment は 70.0ms だった。r3・r4（load average 12〜21）のような高負荷は
  この判定データに含まれておらず、その条件での現在の treatment の値は測っていない。

## 回帰の防止（AC-3）

CI の `SPEC #3820 route budget gate`（`test.yml` の `Gate in-budget perf routes in both themes`）に
P03 の切替 20 回を追加し、遅さの原因だった 3 つの仕組みを毎回判定する。

- 切替 1 回で取得する JS / CSS が 256 KiB 未満であること（control 3,147,761 バイト、変更後 27,600 バイト）。
- Project 用の WebSocket が、文書の解析中（module が動く前）に生成されること。
  当初は「`app.js` の受信完了より前」で判定したが、再検証された `app.js` は接続の生成と
  0.1ms 差で届くことがあり、CI で 1 回逆転して失敗したため、決定的な条件に替えた。
- 最初のフレームを報告するまでに開く端末が 1 個以下であること
  （control は Shell 20 個の Project で 20 個、変更後は 1 個）。
- P03 のサンプルが 18 件以上記録されること。

P03 の所要時間は同じ実行で採取し、CI のログに 1 行出力する
（`P03 route:project.switch <theme> (observed, not judged): …`）。**CI では時間を判定していない。**
共有 CI runner では値が大きく違い（PR #8223 の、遅延 open を入れる前の CI 実行で
p50 338〜340ms、p95 436〜437ms）、#3700 の 100ms をそのまま当てると常に失敗するため。
したがって、上の 3 つ以外の原因で P03 が遅くなる回帰は、この gate では検出できない。
切替ごとの値を含む証跡（`route-budget-gate-<theme>`）はテスト結果に添付されるが、
CI が成果物として保存するのは job が失敗した時だけ。

意図的に劣化させた実装での RED: control のバイナリ（`5ca319b763`）で同じ gate を実行すると、
`switches that downloaded their assets again` で失敗する。r14〜r16 の control 6 実行の
証跡（`r1[4-6]-control-*.json`）には、120 回の切替すべてについて `transferred_bytes` 3,147,761、
`socket_while_parsing` false、Shell 20 個の Project への 60 回すべてについて
`terminals_before_first_frame` 20 が記録されている。treatment 6 実行はすべて PASS。
端末の判定だけを単独で確かめるため、本変更から遅延 open だけを無効にした build でも実行し、
`switches that opened more than the frontmost terminal before their first frame` で
失敗することを確認した（dark、Shell 20 個への 10 回すべてで 20 個。証跡は残していない）。

## ファイル

- `r<N>-<control|treatment>-<dark|light>.json`: gate の証跡。`path: "P03"` の要素が
  `samples_ms`（切替順。偶数番目が空の Project、奇数番目が Shell 20 個の Project）と、
  切替ごとの `transferred_bytes` / `socket_ms` / `app_js_ms` を持つ
  （`socket_while_parsing` / `terminals_before_first_frame` / `first_frame_reported` は r14 から）。
- `runs.txt`: 各実行の開始時刻、load average、gate の結果。
- `summarize.py`: 上の表の集計。
